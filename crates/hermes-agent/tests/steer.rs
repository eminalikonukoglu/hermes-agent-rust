//! Steer güvenli noktası testleri (ADR 0007 §2): tool round sınırı ve model
//! dönüş anı uygulanması, rol alternasyonu ve round limiti.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use hermes_agent::budget::BudgetLedger;
use hermes_agent::core_types::{
    CompletionRequest, CompletionResponse, EventStream, Message, Role, StopReason, ToolCall, Usage,
};
use hermes_agent::events::TurnEvent;
use hermes_agent::ports::{ModelGateway, ToolCallResult, ToolExecContext, ToolRuntime};
use hermes_agent::run_simple_turn_with_steer;
use hermes_agent::steer::SteerQueue;
use tokio_util::sync::CancellationToken;

/// Script'li fake gateway: hazırlanan yanıtları sırayla döner; her çağrıda
/// görülen transcript boyutunu kaydeder ve opsiyonel olarak kuyruğa steer
/// enjekte eder (girdi üretimini model çağrısı sırasında simüle etmek için).
struct ScriptedGateway {
    responses: Mutex<std::collections::VecDeque<CompletionResponse>>,
    call_count: AtomicUsize,
    seen_lengths: Mutex<Vec<usize>>,
    /// `(hangi çağrı numarası, hangi metin)` — o çağrıda kuyruğa push edilir.
    inject_at: Vec<(usize, String)>,
    queue: Mutex<Option<Arc<SteerQueue>>>,
}

impl ScriptedGateway {
    fn new(responses: Vec<CompletionResponse>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            call_count: AtomicUsize::new(0),
            seen_lengths: Mutex::new(Vec::new()),
            inject_at: Vec::new(),
            queue: Mutex::new(None),
        }
    }

    fn with_injection(mut self, call_index: usize, text: &str, queue: Arc<SteerQueue>) -> Self {
        self.inject_at.push((call_index, text.to_owned()));
        {
            // Kapsam: MutexGuard Drop taşıdığı için borrow blok sonuna dek
            // yaşar; `self` taşınmadan önce guard düşsün.
            let mut slot = match self.queue.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            *slot = Some(queue);
        }
        self
    }

    fn calls(&self) -> usize {
        self.call_count.load(Ordering::SeqCst)
    }

    fn seen_lengths(&self) -> Vec<usize> {
        match self.seen_lengths.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }
}

#[async_trait]
impl ModelGateway for ScriptedGateway {
    async fn complete(&self, request: CompletionRequest) -> anyhow::Result<CompletionResponse> {
        let index = self.call_count.fetch_add(1, Ordering::SeqCst) + 1;
        match self.seen_lengths.lock() {
            Ok(mut guard) => guard.push(request.messages.len()),
            Err(poisoned) => poisoned.into_inner().push(request.messages.len()),
        }
        let queue: Option<Arc<SteerQueue>> = match self.queue.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        if let Some(queue) = queue {
            for (at, text) in &self.inject_at {
                if *at == index {
                    queue.push(text.clone());
                }
            }
        }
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

/// Yürüttüğü tool adlarını kaydeden fake runtime; sonuçlar hep başarıdır.
#[derive(Default)]
struct RecordingTools {
    executed: Mutex<Vec<String>>,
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

fn tool_use_response() -> CompletionResponse {
    CompletionResponse {
        content: String::new(),
        tool_calls: vec![ToolCall::new("call_1", "search", r#"{"q":"hermes"}"#)],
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

fn steer_texts(messages: &[Message]) -> Vec<String> {
    messages
        .iter()
        .filter(|message| message.role == Role::User)
        .map(Message::text)
        .collect()
}

/// Steer girdisi tool round sınırında, tool sonuçlarından sonra AYRI bir
/// user satırı olarak akışa girer: `assistant(tool_calls) → tool → user`.
#[tokio::test]
async fn steer_enters_as_separate_user_line_at_tool_round_boundary() -> anyhow::Result<()> {
    let steer = Arc::new(SteerQueue::new());
    steer.push("yük önceliği değişti: önce A'yı bak");

    let gateway = Arc::new(ScriptedGateway::new(vec![
        tool_use_response(),
        final_response("anladım, A'ya geçtim"),
    ]));
    let tools = Arc::new(RecordingTools::default());

    let mut messages = vec![Message::user("hermes'i araştır")];
    let mut budget = BudgetLedger::new(8, None);
    let events = run_simple_turn_with_steer(
        Arc::clone(&gateway) as Arc<dyn ModelGateway>,
        tools,
        &mut messages,
        &mut budget,
        CancellationToken::new(),
        &steer,
    )
    .await?;

    // Dizilim: user → assistant(tool_calls) → tool → user(steer) → assistant(final)
    assert_eq!(messages.len(), 5);
    assert_eq!(messages[1].role, Role::Assistant);
    assert_eq!(messages[2].role, Role::Tool);
    assert_eq!(messages[3].role, Role::User);
    assert_eq!(messages[3].text(), "yük önceliği değişti: önce A'yı bak");
    assert_eq!(messages[4].text(), "anladım, A'ya geçtim");

    // Model, final çağrısında steer satırını GÖRDÜ: 2. çağrının transcript
    // boyutu steer satırını içerir (1 user + assistant + tool + steer = 4).
    assert_eq!(gateway.seen_lengths(), vec![1, 4]);

    // Steer Applied event'i tek seferlik ve doğru sayıdadır.
    let applied: Vec<u32> = events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::SteerApplied { applied } => Some(*applied),
            _ => None,
        })
        .collect();
    assert_eq!(applied, vec![1]);
    assert!(matches!(events.last(), Some(TurnEvent::TurnCompleted)));
    Ok(())
}

/// Turn'da hiç tool round sınırı yoksa (uzun tek API çağrısı) steer
/// biriktirilir ve model DÖNÜNCE uygulanır; final yanıt turn'i kapatmaz,
/// model steer'i görüp yeniden yanıt verir.
#[tokio::test]
async fn steer_queued_during_final_call_applies_on_return() -> anyhow::Result<()> {
    let steer = Arc::new(SteerQueue::new());
    // 2. model çağrısı (final yanıt) sırasında kuyruğa girdi düşer.
    let gateway = Arc::new(
        ScriptedGateway::new(vec![
            tool_use_response(),
            final_response("hazırım"),
            final_response("peki, yönlendirmeye uydum"),
        ])
        .with_injection(
            2,
            "geç gelen yönlendirme: kısa yanıt ver",
            Arc::clone(&steer),
        ),
    );
    let tools = Arc::new(RecordingTools::default());

    let mut messages = vec![Message::user("başla")];
    let mut budget = BudgetLedger::new(8, None);
    let events = run_simple_turn_with_steer(
        Arc::clone(&gateway) as Arc<dyn ModelGateway>,
        tools,
        &mut messages,
        &mut budget,
        CancellationToken::new(),
        &steer,
    )
    .await?;

    // Dizilim: user → assistant(tc) → tool → assistant(hazırım) → user(steer)
    //          → assistant(final2)
    assert_eq!(messages.len(), 6);
    assert_eq!(messages[3].text(), "hazırım");
    assert_eq!(messages[4].role, Role::User);
    assert_eq!(messages[4].text(), "geç gelen yönlendirme: kısa yanıt ver");
    assert_eq!(messages[5].text(), "peki, yönlendirmeye uydum");
    assert_eq!(gateway_ref_calls(&gateway), 3);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::SteerApplied { applied: 1 }))
    );
    assert!(matches!(events.last(), Some(TurnEvent::TurnCompleted)));
    Ok(())
}

/// Birden çok bekleyen girdi TEK user satırında birleştirilir (katı rol
/// alternasyonu: ardışık user satırı üretilmez).
#[tokio::test]
async fn multiple_queued_steers_merge_into_one_user_line() -> anyhow::Result<()> {
    let steer = Arc::new(SteerQueue::new());
    steer.push("birinci yönlendirme");
    steer.push("ikinci yönlendirme");

    let gateway = Arc::new(ScriptedGateway::new(vec![
        tool_use_response(),
        final_response("tamam"),
    ]));
    let tools = Arc::new(RecordingTools::default());

    let mut messages = vec![Message::user("başla")];
    let mut budget = BudgetLedger::new(8, None);
    let events = run_simple_turn_with_steer(
        gateway,
        tools,
        &mut messages,
        &mut budget,
        CancellationToken::new(),
        &steer,
    )
    .await?;

    let users = steer_texts(&messages);
    assert_eq!(users.len(), 2, "yalnız başlangıç + tek merged steer satırı");
    assert_eq!(users[1], "birinci yönlendirme\n\nikinci yönlendirme");
    let applied: Vec<u32> = events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::SteerApplied { applied } => Some(*applied),
            _ => None,
        })
        .collect();
    assert_eq!(applied, vec![2]);
    Ok(())
}

/// Steer round limiti (`MAX_STEER_ROUNDS`) aşıldığında loop drain etmeyi
/// bırakır; kuyruğa alınan girdiler uygulamasız kalır (kaybolmaz).
#[tokio::test]
async fn steer_round_limit_stops_draining() -> anyhow::Result<()> {
    let steer = Arc::new(SteerQueue::new());
    // Her model çağrısında bir steer düşer: her güvenli noktada 1 uygulama.
    let responses: Vec<CompletionResponse> = (0..hermes_agent::steer::MAX_STEER_ROUNDS as usize
        + 3)
        .map(|_| tool_use_response())
        .collect();
    let injects: Vec<(usize, String)> = (1..=responses.len())
        .map(|i| (i, format!("yönlendirme-{i}")))
        .collect();
    let gateway =
        Arc::new(ScriptedGateway::new(responses).with_multi_injection(injects, Arc::clone(&steer)));
    let tools = Arc::new(RecordingTools::default());

    let mut messages = vec![Message::user("döngü")];
    let mut budget = BudgetLedger::new(64, None);
    let events = run_simple_turn_with_steer(
        gateway,
        tools,
        &mut messages,
        &mut budget,
        CancellationToken::new(),
        &steer,
    )
    .await?;

    let applied_events = events
        .iter()
        .filter(|event| matches!(event, TurnEvent::SteerApplied { .. }))
        .count();
    assert_eq!(
        applied_events,
        hermes_agent::steer::MAX_STEER_ROUNDS as usize,
        "limit aşılınca uygulama durmalı"
    );
    // Limit sonrası kuyrukta bekleyen girdi kalır: her çağrıda 1 push,
    // MAX_STEER_ROUNDS uygulama → 3 girdi kuyrukta bekler.
    assert_eq!(steer.len(), 3);
    Ok(())
}

fn gateway_ref_calls(gateway: &Arc<ScriptedGateway>) -> usize {
    gateway.calls()
}

impl ScriptedGateway {
    fn with_multi_injection(
        mut self,
        injects: Vec<(usize, String)>,
        queue: Arc<SteerQueue>,
    ) -> Self {
        self.inject_at = injects;
        {
            // Kapsam: guard, `self` taşınmadan önce düşsün (Drop-taşıyan
            // bağlama fonksiyon sonuna dek borrow tutar).
            let mut slot = match self.queue.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            *slot = Some(queue);
        }
        self
    }
}
