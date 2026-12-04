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
use crate::turn::{TurnPhase, TurnSignal, transition};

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
    let mut events: Vec<TurnEvent> = Vec::new();
    let mut phase = TurnPhase::Idle;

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

        if budget.wrapup_threshold_reached() {
            warn!(
                iteration_count = budget.iteration_count(),
                max_iterations = budget.max_iterations(),
                "wrap-up eşiği aşıldı; kapanış duyurusu Phase 2'de event olarak eklenecek"
            );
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
            apply_transition(&mut events, &mut phase, TurnSignal::ModelResponded)?;
            apply_transition(&mut events, &mut phase, TurnSignal::Finalized)?;
            events.push(TurnEvent::TurnCompleted);
            return Ok(events);
        }

        apply_transition(&mut events, &mut phase, TurnSignal::ToolCallsReceived)?;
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

        apply_transition(&mut events, &mut phase, TurnSignal::ToolRoundCompleted)?;
    }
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
