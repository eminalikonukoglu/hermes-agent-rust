//! Wrap-up eşiği ve dalga erteleme testleri (ADR 0007 §1, parity
//! `_maybe_inject_run_budget_wrapup`): duyuru event'i tek seferliktir, koşan
//! dalga grace round ile tamamlanır, sonraki dalga istekleri `deferred_until`
//! tool-result'ıyla ertelenir.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use hermes_agent::budget::BudgetLedger;
use hermes_agent::core_types::{
    CompletionRequest, CompletionResponse, EventStream, Message, Role, StopReason, ToolCall, Usage,
};
use hermes_agent::events::TurnEvent;
use hermes_agent::ports::{ModelGateway, ToolCallResult, ToolExecContext, ToolRuntime};
use hermes_agent::run_simple_turn;
use hermes_agent::turn::TurnPhase;
use tokio_util::sync::CancellationToken;

/// Script'li fake gateway (simple_turn.rs üslubu).
struct ScriptedGateway {
    responses: Mutex<std::collections::VecDeque<CompletionResponse>>,
    call_count: AtomicUsize,
}

impl ScriptedGateway {
    fn new(responses: Vec<CompletionResponse>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            call_count: AtomicUsize::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.call_count.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl ModelGateway for ScriptedGateway {
    async fn complete(&self, _request: CompletionRequest) -> anyhow::Result<CompletionResponse> {
        self.call_count.fetch_add(1, Ordering::SeqCst);
        let mut queue = match self.responses.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        match queue.pop_front() {
            Some(response) => Ok(response),
            None => anyhow::bail!("script bitti: beklenmeyen model çağrısı"),
        }
    }

    async fn stream(&self, _request: CompletionRequest) -> anyhow::Result<EventStream> {
        anyhow::bail!("prototipte stream kullanılmıyor")
    }
}

/// Yürüttüğü tool adlarını kaydeden fake runtime.
#[derive(Default)]
struct RecordingTools {
    executed: Mutex<Vec<String>>,
}

impl RecordingTools {
    fn executed(&self) -> Vec<String> {
        match self.executed.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }
}

#[async_trait]
impl ToolRuntime for RecordingTools {
    async fn execute_calls(
        &self,
        calls: Vec<ToolCall>,
        _ctx: ToolExecContext,
    ) -> anyhow::Result<Vec<ToolCallResult>> {
        let results: Vec<ToolCallResult> = calls
            .into_iter()
            .map(|call| ToolCallResult {
                output_text: format!("{} çalıştı", call.name),
                is_error: false,
                call,
            })
            .collect();
        if let Ok(mut guard) = self.executed.lock() {
            guard.extend(results.iter().map(|r| r.call.name.clone()));
        }
        Ok(results)
    }
}

fn tool_use_response(id: &str) -> CompletionResponse {
    CompletionResponse {
        content: String::new(),
        tool_calls: vec![ToolCall::new(id, "search", r#"{"q":"hermes"}"#)],
        stop_reason: StopReason::ToolCalls,
        usage: Usage {
            input_tokens: 10,
            output_tokens: 5,
            ..Usage::default()
        },
        model: Some("fake-model".to_owned()),
    }
}

fn final_response(text: &str) -> CompletionResponse {
    CompletionResponse {
        content: text.to_owned(),
        tool_calls: Vec::new(),
        stop_reason: StopReason::Stop,
        usage: Usage {
            input_tokens: 7,
            output_tokens: 3,
            ..Usage::default()
        },
        model: Some("fake-model".to_owned()),
    }
}

/// Eşik aşıldığında TEK seferlik `BudgetWrapup` event'i verilir ve duyuru
/// kullanıcı kanalına yazılır; model final yanıt verirse turn normal kapanır.
#[tokio::test]
async fn wrapup_threshold_emits_single_announcement_and_notifies() -> anyhow::Result<()> {
    // max_iterations=5 → eşik count>=4'te (4/5=0.8). Script: 4 tool round +
    // final; duyuru 5. çağrıdan önce gelir, model final ile kapanır.
    let gateway = Arc::new(ScriptedGateway::new(vec![
        tool_use_response("c1"),
        tool_use_response("c2"),
        tool_use_response("c3"),
        tool_use_response("c4"),
        final_response("kapanıyorum"),
    ]));
    let gateway_ref = Arc::clone(&gateway);
    let tools = Arc::new(RecordingTools::default());

    let mut messages = vec![Message::user("uzun iş")];
    let mut budget = BudgetLedger::new(5, None);
    let events = run_simple_turn(
        gateway,
        tools,
        &mut messages,
        &mut budget,
        CancellationToken::new(),
    )
    .await?;

    let wrapups: Vec<(u32, u32)> = events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::BudgetWrapup {
                iteration_count,
                max_iterations,
            } => Some((*iteration_count, *max_iterations)),
            _ => None,
        })
        .collect();
    assert_eq!(wrapups, vec![(4, 5)], "tek seferlik duyuru");

    // Duyuru metni transcript'te kullanıcı kanalı olarak taşınır.
    let Some(notice) = messages
        .iter()
        .find(|message| message.role == Role::User && message.text().contains("wrap-up eşiği"))
    else {
        panic!("duyuru transcript'te yok");
    };
    assert!(
        notice.text().contains("4/5"),
        "duyuru sayaçları taşır"
    );

    assert_eq!(gateway_ref.calls(), 5);
    assert!(matches!(events.last(), Some(TurnEvent::TurnCompleted)));
    Ok(())
}

/// Duyuru sonrası koşan dalga (grace round) yürütülür; SONRAKİ dalga isteği
/// çalıştırılmaz — `deferred_until` taşıyan tool-result yazılır ve model
/// kapanmaya yönlendirilir.
#[tokio::test]
async fn post_wrapup_wave_is_deferred_with_feedback() -> anyhow::Result<()> {
    // max_iterations=10 → duyuru count=8'de. Grace: 9. çağrının dalgası
    // yürütülür; 10. çağrının dalga isteği ertelenir; loop is_exhausted ile
    // kapanır (model 10. çağrıda yine tool istedi).
    let gateway = Arc::new(ScriptedGateway::new(vec![
        tool_use_response("c1"),
        tool_use_response("c2"),
        tool_use_response("c3"),
        tool_use_response("c4"),
        tool_use_response("c5"),
        tool_use_response("c6"),
        tool_use_response("c7"),
        tool_use_response("c8"),
        tool_use_response("c9"),
        tool_use_response("c10"),
    ]));
    let gateway_ref = Arc::clone(&gateway);
    let tools = Arc::new(RecordingTools::default());

    let mut messages = vec![Message::user("uzun iş")];
    let mut budget = BudgetLedger::new(10, None);
    let events = run_simple_turn(
        gateway,
        Arc::clone(&tools) as Arc<dyn ToolRuntime>,
        &mut messages,
        &mut budget,
        CancellationToken::new(),
    )
    .await?;

    // Grace dalgası çalıştı: c1..c9 yürütüldü, c10 YÜRÜTÜLMEDİ.
    let executed = tools.executed();
    assert_eq!(executed.len(), 9);
    assert_eq!(executed.last().map(String::as_str), Some("search"));
    assert_eq!(gateway_ref.calls(), 10);

    // Ertelenen dalga: ToolCallsDeferred event'i ve deferred_until satırı.
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::ToolCallsDeferred { count: 1 }))
    );
    let deferred_row = messages
        .iter()
        .find(|message| message.role == Role::Tool && message.text().contains("deferred_until"));
    assert!(deferred_row.is_some(), "deferred_until tool-result yok");

    // Bütçe tükendi: turn TurnFailed ile kapanır (mevcut exhausted semantiği).
    assert!(events.iter().any(|event| matches!(
        event,
        TurnEvent::TurnFailed { reason } if reason.contains("bütçe")
    )));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnCompleted))
    );
    let last_phase = events.iter().rev().find_map(|event| match event {
        TurnEvent::PhaseChanged { to, .. } => Some(*to),
        _ => None,
    });
    assert_eq!(last_phase, Some(TurnPhase::Failed));
    Ok(())
}

/// Duyuru öncesi davranış değişmez: eşiğin altında hiç `BudgetWrapup`
/// üretilmez (regresyon koruması).
#[tokio::test]
async fn no_announcement_below_threshold() -> anyhow::Result<()> {
    let gateway = Arc::new(ScriptedGateway::new(vec![
        tool_use_response("c1"),
        final_response("bitti"),
    ]));
    let tools = Arc::new(RecordingTools::default());

    let mut messages = vec![Message::user("kısa iş")];
    let mut budget = BudgetLedger::new(8, None);
    let events = run_simple_turn(
        gateway,
        tools,
        &mut messages,
        &mut budget,
        CancellationToken::new(),
    )
    .await?;

    assert!(
        !events
            .iter()
            .any(|event| matches!(event, TurnEvent::BudgetWrapup { .. }))
    );
    assert!(matches!(events.last(), Some(TurnEvent::TurnCompleted)));
    Ok(())
}
