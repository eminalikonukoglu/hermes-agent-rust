//! Basit agent loop prototipi (PLAN Gün 4 "agent loop prototipi" maddesi).
//!
//! `run_simple_turn`, streaming yerine `ModelGateway::complete()` kullanarak
//! tam tool döngüsünü yürütür:
//!
//! ```text
//! Idle → Preparing → AwaitingModel
//!   → (tool_calls var) ProcessingToolCalls → ToolRuntime → AwaitingModel → …
//!   → (final yanıt)    Finalizing → Completed
//!   → (iptal)          Cancelled   [TurnCancelled]
//!   → (bütçe/hata)     Failed      [TurnFailed]
//! ```
//!
//! # Sözleşme
//!
//! - Dönüş değeri `Ok(Vec<TurnEvent>)` NEREDEYSE her zaman: hata ve iptal
//!   yolları `TurnFailed`/`TurnCancelled` terminal event'iyle `Ok` içinde
//!   kapanır (caller event'leri kaybetmez). `Err` yalnızca state machine'in
//!   içsel tutarlılık hatalarında (programlama hatası) oluşur.
//! - Model çağrısı başarısız olursa veya tool yürütmesi patlarsa turn
//!   `Failed` ile biter; transcriptte o ana kadarki satırlar korunur.
//! - Iteration sayacı her model çağrısından önce harcanır (`api_call_count`
//!   parity); `max_iterations` model çağrısı sayısının tavanıdır.
//! - Tool çağrısı tetikleyicisi `tool_calls` varlığıdır; `StopReason` yalnızca
//!   usage/bilgi amaçlı taşınır (bazı provider'lar tool çağrılarını `Stop`
//!   ile kapatabilir).
//! - Wrap-up eşiği ([`crate::budget::BudgetLedger::wrapup_threshold_reached`])
//!   aşıldığında TEK SEFERLİK duyuru [`TurnEvent::BudgetWrapup`] olarak
//!   verilir ve kullanıcı-kanalı duyurusu transcript'e yazılır (parity:
//!   `_maybe_inject_run_budget_wrapup`). Duyuru sonrası koşan dalga tamamlanır
//!   (grace round), ondan SONRAKI dalga istekleri çalıştırılmaz: çağrılara
//!   `deferred_until` taşıyan tool-result yazılır (ADR 0007 §1) ve model
//!   kapanışa yönlendirilir.
//! - Steer ([`crate::steer::SteerQueue`]) yalnız güvenli noktalarda boşaltılır:
//!   tool round sınırı ve model dönüş anı; mid-stream kesme yoktur, birden çok
//!   girdi tek user satırında birleştirilir ve en fazla
//!   [`crate::steer::MAX_STEER_ROUNDS`] güvenli nokta kullanılır (ADR 0007 §2).
//! - Phase-1 sınırlamalar: model adı boş bırakılır (router kararı), tool
//!   şemaları isteğe eklenmez, onay (approval) akışı ve streaming tüketimi
//!   sonraki adımlarda gelir.

use std::sync::Arc;

use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

use crate::budget::BudgetLedger;
use crate::core_types::{CompletionRequest, ContentBlock, Message, Role, StopReason, ToolCall};
use crate::error::AgentError;
use crate::events::TurnEvent;
use crate::ports::{ModelGateway, ToolRuntime, ephemeral_tool_exec_context};
use crate::steer::{MAX_STEER_ROUNDS, SteerQueue};
use crate::turn::{TurnPhase, TurnSignal, transition};

/// Wrap-up duyurusundan sonra yine de çalıştırılmasına izin verilen tool
/// dalga sayısı ("koşmakta olan dalga ortadan kesilmez" — docs/05 Q9; ADR
/// 0007 §1). Bu round'dan sonra gelen dalga istekleri ertelenir.
const WRAPUP_GRACE_TOOL_ROUNDS: u32 = 1;

/// Basit turn döngüsü: model çağır → tool çağrılarını yürüt → sonuçları
/// transcripte yaz → final yanıta dek tekrarla (`max_iterations` korumalı).
///
/// Argümanlar:
///
/// - `gateway`: model erişimi (fallback/kimlik arkada).
/// - `tools`: tool yürütücü (sonuç sırası istek sırasıyla).
/// - `messages`: transcript — assistant/tool satırları buraya eklenir.
/// - `budget`: iteration/duvar saati defteri; usage birikimi güncellenir.
/// - `cancel`: iptal token'ı; her güvenli noktada ve model çağrısı sırasında denetlenir.
pub async fn run_simple_turn(
    gateway: Arc<dyn ModelGateway>,
    tools: Arc<dyn ToolRuntime>,
    messages: &mut Vec<Message>,
    budget: &mut BudgetLedger,
    cancel: CancellationToken,
) -> anyhow::Result<Vec<TurnEvent>> {
    run_turn(gateway, tools, messages, budget, cancel, None).await
}

/// [`run_simple_turn`] ile aynı döngü; ek olarak bir [`SteerQueue`] dinler.
///
/// Kuyruğa alınan kullanıcı yönlendirmeleri yalnız güvenli noktalarda
/// (tool round sınırı ve model dönüş anı) tek user satırı olarak
/// transcript'e eklenir; en fazla [`MAX_STEER_ROUNDS`] kez uygulanır.
/// Limit aşıldığında bekleyen girdiler kuyrukta kalır (kaybolmaz).
pub async fn run_simple_turn_with_steer(
    gateway: Arc<dyn ModelGateway>,
    tools: Arc<dyn ToolRuntime>,
    messages: &mut Vec<Message>,
    budget: &mut BudgetLedger,
    cancel: CancellationToken,
    steer: &SteerQueue,
) -> anyhow::Result<Vec<TurnEvent>> {
    run_turn(gateway, tools, messages, budget, cancel, Some(steer)).await
}

/// Loop'un ortak gövdesi; `steer` verilirse güvenli noktalarda kuyruk boşaltılır.
async fn run_turn(
    gateway: Arc<dyn ModelGateway>,
    tools: Arc<dyn ToolRuntime>,
    messages: &mut Vec<Message>,
    budget: &mut BudgetLedger,
    cancel: CancellationToken,
    steer: Option<&SteerQueue>,
) -> anyhow::Result<Vec<TurnEvent>> {
    let mut events: Vec<TurnEvent> = Vec::new();
    let mut phase = TurnPhase::Idle;
    let mut steer_rounds_used: u32 = 0;
    let mut wrapup_announced = false;
    let mut post_wrapup_tool_rounds: u32 = 0;

    apply_transition(&mut events, &mut phase, TurnSignal::Start)?;
    apply_transition(&mut events, &mut phase, TurnSignal::ContextReady)?;

    loop {
        if cancel.is_cancelled() {
            debug!("turn iptal sinyali aldı; kapatılıyor");
            apply_transition(&mut events, &mut phase, TurnSignal::Interrupted)?;
            events.push(TurnEvent::TurnCancelled);
            return Ok(events);
        }

        if budget.is_exhausted() {
            fail_turn(
                &mut events,
                &mut phase,
                "turn bütçesi tükendi (iteration/duvar saati sınırı)".to_owned(),
            )?;
            return Ok(events);
        }

        // Wrap-up eşiği: tek seferlik kapanış duyurusu (event + transcript).
        if !wrapup_announced && budget.wrapup_threshold_reached() {
            wrapup_announced = true;
            events.push(TurnEvent::BudgetWrapup {
                iteration_count: budget.iteration_count(),
                max_iterations: budget.max_iterations(),
            });
            messages.push(Message::user(wrapup_notice(
                budget.iteration_count(),
                budget.max_iterations(),
            )));
        }

        budget.charge_iteration();

        let request = build_request(messages);
        let response = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                apply_transition(&mut events, &mut phase, TurnSignal::Interrupted)?;
                events.push(TurnEvent::TurnCancelled);
                return Ok(events);
            }
            result = gateway.complete(request) => match result {
                Ok(response) => response,
                Err(err) => {
                    fail_turn(
                        &mut events,
                        &mut phase,
                        format!("model çağrısı başarısız: {err:#}"),
                    )?;
                    return Ok(events);
                }
            },
        };

        budget.consume_usage(response.usage);
        if matches!(
            response.stop_reason,
            StopReason::Length | StopReason::ContentFilter
        ) {
            debug!(stop_reason = ?response.stop_reason, "model sonlanma sebebi");
        }

        let calls = response.tool_calls.clone();
        let message = assistant_message(&response.content, &calls);
        messages.push(message);

        if calls.is_empty() {
            // Model döndü; steer bekliyorsa "dönen anda uygulanır" (ADR 0007
            // §2: uzun tek API çağrısında round sınırı yoktur, dönüş anı
            // güvenli noktadır) ve model yeniden yanıt verir.
            if apply_pending_steers(steer, messages, &mut events, &mut steer_rounds_used) {
                continue;
            }
            apply_transition(&mut events, &mut phase, TurnSignal::ModelResponded)?;
            apply_transition(&mut events, &mut phase, TurnSignal::Finalized)?;
            events.push(TurnEvent::TurnCompleted);
            return Ok(events);
        }

        apply_transition(&mut events, &mut phase, TurnSignal::ToolCallsReceived)?;

        // Wrap-up sonrası dalga erteleme: grace round tükendiyse çağrılar
        // çalıştırılmaz; model'e `deferred_until` taşıyan tool-result yazılır
        // (ADR 0007 §1 — bütçe aşımı sessiz veri kaybı değil, geri bildirimdir).
        if wrapup_announced && post_wrapup_tool_rounds >= WRAPUP_GRACE_TOOL_ROUNDS {
            for call in &calls {
                messages.push(Message::tool_result(
                    call.id.clone(),
                    deferred_tool_result_text(),
                ));
            }
            events.push(TurnEvent::ToolCallsDeferred {
                count: calls.len() as u32,
            });
            apply_transition(&mut events, &mut phase, TurnSignal::ToolRoundCompleted)?;
            continue;
        }

        for call in &calls {
            events.push(TurnEvent::ToolCallStarted {
                id: call.id.clone(),
                name: call.name.clone(),
            });
        }

        let ctx = ephemeral_tool_exec_context(cancel.clone());
        let results = match tools.execute_calls(calls, ctx).await {
            Ok(results) => results,
            Err(err) => {
                fail_turn(
                    &mut events,
                    &mut phase,
                    format!("tool yürütmesi başarısız: {err:#}"),
                )?;
                return Ok(events);
            }
        };

        for result in results {
            events.push(TurnEvent::ToolCallFinished {
                id: result.call.id.clone(),
                is_error: result.is_error,
            });
            messages.push(Message::tool_result(result.call.id, result.output_text));
        }

        if wrapup_announced {
            post_wrapup_tool_rounds += 1;
        }

        apply_transition(&mut events, &mut phase, TurnSignal::ToolRoundCompleted)?;

        // Tool round sınırı: steer'in birinci sınıf güvenli noktası (ADR 0007
        // §2). Girdiler tool sonuçlarıNDAN sonra ayrı user satırı olarak girer.
        apply_pending_steers(steer, messages, &mut events, &mut steer_rounds_used);
    }
}

/// Bekleyen steer girdilerini güvenli noktada transcript'e ekler.
///
/// Dönüş `true` ise en az bir girdi uygulandı ve modelin yeniden yanıt
/// vermesi gerekir. Limit dolduğunda kuyruk DOKUNULMAZ bırakılır (girdiler
/// sonraki turn'e taşınır); kuyruk boşsa hiçbir şey yapılmaz.
fn apply_pending_steers(
    steer: Option<&SteerQueue>,
    messages: &mut Vec<Message>,
    events: &mut Vec<TurnEvent>,
    rounds_used: &mut u32,
) -> bool {
    let Some(queue) = steer else {
        return false;
    };
    if *rounds_used >= MAX_STEER_ROUNDS {
        return false;
    }
    let drained = queue.drain();
    if drained.is_empty() {
        return false;
    }
    let merged = drained
        .iter()
        .map(|input| input.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    messages.push(Message::user(merged));
    *rounds_used += 1;
    events.push(TurnEvent::SteerApplied {
        applied: drained.len() as u32,
    });
    true
}

/// Wrap-up duyurusunun transcript'e yazılan kullanıcı-kanalı metni.
///
/// Parity notu: agent-arity enjeksiyonlar system prompt'a ASLA yazılmaz;
/// user kanalı taşınır (docs/03 §5.2, `/steer` user satırı modeli).
fn wrapup_notice(iteration_count: u32, max_iterations: u32) -> String {
    format!(
        "[bütçe duyurusu] Turn bütçesinin wrap-up eşiği aşıldı \
         (iteration {iteration_count}/{max_iterations}). Açıkta kalan işi tamamla, \
         YENİ iş başlatma ve sıradaki yanıtta kapan; yeni tool dalgaları \
         ertelenecektir."
    )
}

/// Ertelenen tool çağrısının model-dostu tool-result gövdesi (ADR 0007 §1'in
/// `deferred_until` işareti; tel formatı v1'de provider şemalarıyla sabitlenir).
fn deferred_tool_result_text() -> String {
    "deferred_until: wrap-up-sonrasi-round; neden: turn bütçesi eşiği aşıldı, \
     yeni tool dalgası başlatılmadı. Bu çağrı bir sonraki round/başvuru \
     işaretinde yeniden istenebilir."
        .to_owned()
}

/// Faz geçişini uygular ve `PhaseChanged` event'i üretir.
fn apply_transition(
    events: &mut Vec<TurnEvent>,
    phase: &mut TurnPhase,
    signal: TurnSignal,
) -> Result<(), AgentError> {
    let next = transition(*phase, signal)?;
    events.push(TurnEvent::PhaseChanged {
        from: *phase,
        to: next,
    });
    *phase = next;
    Ok(())
}

/// Turn'ü hata ile kapatır: `TurnFailed` event'i + `Failed` fazına geçiş.
fn fail_turn(
    events: &mut Vec<TurnEvent>,
    phase: &mut TurnPhase,
    reason: String,
) -> Result<(), AgentError> {
    warn!(%reason, "turn hata ile kapanıyor");
    events.push(TurnEvent::TurnFailed {
        reason: reason.clone(),
    });
    apply_transition(events, phase, TurnSignal::Fail { reason })
}

/// Transcript'ten wire-format istek kurar.
///
/// Phase-1 notu: model adı boş (router kararı) ve tool şemaları eklenmez;
/// her ikisi `TurnRequest`/`ContextProvider` entegrasyonuyla gelir.
fn build_request(messages: &[Message]) -> CompletionRequest {
    CompletionRequest::new(String::new(), messages.to_vec())
}

/// Provider yanıtını transcript satırına çevirir: metin varsa [`ContentBlock::Text`]
/// bloğu, tool çağrıları varsa `tool_calls` alanı doldurulur (çekirdek `Message`
/// sözleşmesi: her iki alan da opsiyonel taşınır).
fn assistant_message(content: &str, calls: &[ToolCall]) -> Message {
    let mut message = Message::new(Role::Assistant);
    if !content.is_empty() {
        message.content = vec![ContentBlock::text(content)];
    }
    if !calls.is_empty() {
        message.tool_calls = Some(calls.to_vec());
    }
    message
}
