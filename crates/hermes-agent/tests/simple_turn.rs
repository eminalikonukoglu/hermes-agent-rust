//! `run_simple_turn` fonksiyonel loop prototipi testleri: tam akış, bütçe
//! tükenmesi, iptal ve hata yolları (fake gateway + fake tool runtime).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use hermes_agent::budget::BudgetLedger;
use hermes_agent::core_types::{
    CompletionRequest, CompletionResponse, Message, Role, StopReason, StreamEvent, ToolCall, Usage,
};
use hermes_agent::events::TurnEvent;
use hermes_agent::ports::{ModelGateway, ToolCallResult, ToolExecContext, ToolRuntime};
use hermes_agent::run_simple_turn;
use hermes_agent::turn::TurnPhase;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

type StreamRx = mpsc::Receiver<StreamEvent>;

/// Script'li fake gateway: hazırlanan yanıtları sırayla döner, çağrı sayısını tutar.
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

    async fn stream(&self, _request: CompletionRequest) -> anyhow::Result<StreamRx> {
        anyhow::bail!("prototipte stream kullanılmıyor")
    }
}

/// Yürüttüğü tool adlarını kaydeden fake runtime; sonuçlar hep başarıdır.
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
        let names: Vec<String> = calls.iter().map(|call| call.name.clone()).collect();
        let results: Vec<ToolCallResult> = calls
            .into_iter()
            .map(|call| ToolCallResult {
                output_text: format!("{} çalıştı", call.name),
                is_error: false,
                call,
            })
            .collect();
        let mut guard = match self.executed.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.extend(names);
        Ok(results)
    }
}

fn tool_use_response() -> CompletionResponse {
    CompletionResponse::new(
        Message::assistant_with_tool_calls(
            String::new(),
            vec![ToolCall {
                id: "call_1".to_owned(),
                name: "search".to_owned(),
                arguments: serde_json::json!({ "q": "hermes" }),
            }],
        ),
        Usage {
            input: 10,
            output: 5,
            ..Usage::default()
        },
        StopReason::ToolUse,
        "fake-model",
    )
}

fn final_response(text: &str) -> CompletionResponse {
    CompletionResponse::new(
        Message::assistant(text),
        Usage {
            input: 7,
            output: 3,
            ..Usage::default()
        },
        StopReason::EndTurn,
        "fake-model",
    )
}

fn phase_path(events: &[TurnEvent]) -> Vec<(TurnPhase, TurnPhase)> {
    events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::PhaseChanged { from, to } => Some((*from, *to)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn tam_akis_tool_round_sonrasi_final() -> anyhow::Result<()> {
    let gateway = Arc::new(ScriptedGateway::new(vec![
        tool_use_response(),
        final_response("tamamdır"),
    ]));
    let gateway_ref = Arc::clone(&gateway);
    let tools = Arc::new(RecordingTools::default());
    let tools_ref = Arc::clone(&tools);

    let mut messages = vec![Message::user("hermes'i araştır")];
    let mut budget = BudgetLedger::new(8, None);

    let events = run_simple_turn(
        gateway,
        tools,
        &mut messages,
        &mut budget,
        CancellationToken::new(),
    )
    .await?;

    // Faz yolu: Idle → Preparing → AwaitingModel → ProcessingToolCalls →
    // AwaitingModel → Finalizing → Completed
    assert_eq!(
        phase_path(&events),
        vec![
            (TurnPhase::Idle, TurnPhase::Preparing),
            (TurnPhase::Preparing, TurnPhase::AwaitingModel),
            (TurnPhase::AwaitingModel, TurnPhase::ProcessingToolCalls),
            (TurnPhase::ProcessingToolCalls, TurnPhase::AwaitingModel),
            (TurnPhase::AwaitingModel, TurnPhase::Finalizing),
            (TurnPhase::Finalizing, TurnPhase::Completed),
        ]
    );

    // Transcript: user → assistant(tool_calls) → tool → assistant(final)
    assert_eq!(messages.len(), 4);
    assert_eq!(messages[0].role, Role::User);
    assert_eq!(messages[1].tool_calls.len(), 1);
    assert_eq!(messages[1].tool_calls[0].id, "call_1");
    assert_eq!(messages[1].tool_calls[0].name, "search");
    assert_eq!(messages[2].role, Role::Tool);
    assert_eq!(messages[2].tool_call_id.as_deref(), Some("call_1"));
    assert_eq!(messages[2].text(), "search çalıştı");
    assert_eq!(messages[3].text(), "tamamdır");

    // Tool event'leri istek sırasıyla ve doğru kimlikle.
    assert!(events.iter().any(|event| matches!(
        event,
        TurnEvent::ToolCallStarted { id, name } if id == "call_1" && name == "search"
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        TurnEvent::ToolCallFinished { id, is_error } if id == "call_1" && !*is_error
    )));
    assert!(matches!(events.last(), Some(TurnEvent::TurnCompleted)));

    // Gateway/tool gerçekten tam bir tur attı mı?
    assert_eq!(gateway_ref.calls(), 2);
    assert_eq!(tools_ref.executed(), vec!["search".to_owned()]);

    // Usage birikimi + iteration sayacı (API çağrısı başına 1).
    assert_eq!(budget.usage().input, 17);
    assert_eq!(budget.usage().output, 8);
    assert_eq!(budget.iteration_count(), 2);
    assert!(!budget.is_exhausted());
    Ok(())
}

#[tokio::test]
async fn coklu_tool_cagrilari_sira_korunur() -> anyhow::Result<()> {
    let multi = CompletionResponse::new(
        Message::assistant_with_tool_calls(
            String::new(),
            vec![
                ToolCall {
                    id: "a".to_owned(),
                    name: "read_file".to_owned(),
                    arguments: serde_json::json!({ "path": "x" }),
                },
                ToolCall {
                    id: "b".to_owned(),
                    name: "read_file".to_owned(),
                    arguments: serde_json::json!({ "path": "y" }),
                },
            ],
        ),
        Usage::default(),
        StopReason::ToolUse,
        "fake-model",
    );
    let gateway = Arc::new(ScriptedGateway::new(vec![multi, final_response("bitti")]));
    let tools = Arc::new(RecordingTools::default());

    let mut messages = vec![Message::user("oku")];
    let mut budget = BudgetLedger::new(8, None);
    let events = run_simple_turn(
        gateway,
        tools,
        &mut messages,
        &mut budget,
        CancellationToken::new(),
    )
    .await?;

    assert_eq!(messages.len(), 5); // user + assistant(tool_calls) + 2 tool + final
    assert_eq!(messages[2].tool_call_id.as_deref(), Some("a"));
    assert_eq!(messages[3].tool_call_id.as_deref(), Some("b"));
    assert!(matches!(events.last(), Some(TurnEvent::TurnCompleted)));
    Ok(())
}

#[tokio::test]
async fn butce_tukenince_durur() -> anyhow::Result<()> {
    // Sürekli tool çağıran script; max_iterations=2 olduğundan 2 model çağrısı
    // sonrası loop durmalıdır.
    let gateway = Arc::new(ScriptedGateway::new(vec![
        tool_use_response(),
        tool_use_response(),
        tool_use_response(),
        tool_use_response(),
    ]));
    let gateway_ref = Arc::clone(&gateway);
    let tools = Arc::new(RecordingTools::default());

    let mut messages = vec![Message::user("döngüye gir")];
    let mut budget = BudgetLedger::new(2, None);

    let events = run_simple_turn(
        gateway,
        tools,
        &mut messages,
        &mut budget,
        CancellationToken::new(),
    )
    .await?;

    assert_eq!(gateway_ref.calls(), 2);
    assert_eq!(messages.len(), 1 + 2 * 2); // user + (assistant + tool) × 2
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

#[tokio::test]
async fn sifir_butce_hic_model_cagirmaz() -> anyhow::Result<()> {
    let gateway = Arc::new(ScriptedGateway::new(vec![final_response("gelmez")]));
    let gateway_ref = Arc::clone(&gateway);
    let tools = Arc::new(RecordingTools::default());

    let mut messages = vec![Message::user("selam")];
    let mut budget = BudgetLedger::new(0, None);
    let events = run_simple_turn(
        gateway,
        tools,
        &mut messages,
        &mut budget,
        CancellationToken::new(),
    )
    .await?;

    assert_eq!(gateway_ref.calls(), 0);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnFailed { .. }))
    );
    Ok(())
}

#[tokio::test]
async fn bastan_iptal_edilen_turn_cagri_yapmaz() -> anyhow::Result<()> {
    let gateway = Arc::new(ScriptedGateway::new(vec![final_response("asla gelmez")]));
    let gateway_ref = Arc::clone(&gateway);
    let tools = Arc::new(RecordingTools::default());

    let mut messages = vec![Message::user("selam")];
    let mut budget = BudgetLedger::new(5, None);

    let cancel = CancellationToken::new();
    cancel.cancel();

    let events = run_simple_turn(gateway, tools, &mut messages, &mut budget, cancel).await?;

    assert_eq!(gateway_ref.calls(), 0);
    assert!(matches!(events.last(), Some(TurnEvent::TurnCancelled)));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnCompleted))
    );
    Ok(())
}

#[tokio::test]
async fn cagri_sirasinda_iptal_turncancelled_uretir() {
    struct AskiGateway;

    #[async_trait]
    impl ModelGateway for AskiGateway {
        async fn complete(
            &self,
            _request: CompletionRequest,
        ) -> anyhow::Result<CompletionResponse> {
            std::future::pending::<anyhow::Result<CompletionResponse>>().await
        }

        async fn stream(&self, _request: CompletionRequest) -> anyhow::Result<StreamRx> {
            anyhow::bail!("prototipte stream kullanılmıyor")
        }
    }

    let cancel = CancellationToken::new();
    let cancel_for_task = cancel.clone();

    let task = tokio::spawn(async move {
        let mut messages = vec![Message::user("uzun iş")];
        let mut budget = BudgetLedger::new(5, None);
        let events = run_simple_turn(
            Arc::new(AskiGateway),
            Arc::new(RecordingTools::default()),
            &mut messages,
            &mut budget,
            cancel_for_task,
        )
        .await?;
        anyhow::Ok(events)
    });

    cancel.cancel();
    let events = match task.await {
        Ok(Ok(events)) => events,
        Ok(Err(err)) => panic!("loop beklenmedik hata verdi: {err}"),
        Err(err) => panic!("test task'ı panikledi: {err}"),
    };

    assert!(matches!(events.last(), Some(TurnEvent::TurnCancelled)));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnCompleted))
    );
}

#[tokio::test]
async fn model_hatasi_turnfailed_uretir() -> anyhow::Result<()> {
    struct BozukGateway;

    #[async_trait]
    impl ModelGateway for BozukGateway {
        async fn complete(
            &self,
            _request: CompletionRequest,
        ) -> anyhow::Result<CompletionResponse> {
            anyhow::bail!("patlama")
        }

        async fn stream(&self, _request: CompletionRequest) -> anyhow::Result<StreamRx> {
            anyhow::bail!("patlama")
        }
    }

    let mut messages = vec![Message::user("selam")];
    let mut budget = BudgetLedger::new(5, None);

    // Sözleşme: hata yolu Ok(events) ile kapanır, TurnFailed terminal event'tir.
    let events = run_simple_turn(
        Arc::new(BozukGateway),
        Arc::new(RecordingTools::default()),
        &mut messages,
        &mut budget,
        CancellationToken::new(),
    )
    .await?;

    assert!(events.iter().any(|event| matches!(
        event,
        TurnEvent::TurnFailed { reason } if reason.contains("patlama")
    )));
    let last_phase = events.iter().rev().find_map(|event| match event {
        TurnEvent::PhaseChanged { to, .. } => Some(*to),
        _ => None,
    });
    assert_eq!(last_phase, Some(TurnPhase::Failed));
    Ok(())
}

#[tokio::test]
async fn tool_sonucu_hata_olarak_isaretlenebilir() -> anyhow::Result<()> {
    struct HataliTools;

    #[async_trait]
    impl ToolRuntime for HataliTools {
        async fn execute_calls(
            &self,
            calls: Vec<ToolCall>,
            _ctx: ToolExecContext,
        ) -> anyhow::Result<Vec<ToolCallResult>> {
            Ok(calls
                .into_iter()
                .map(|call| ToolCallResult {
                    output_text: "dosya bulunamadı".to_owned(),
                    is_error: true,
                    call,
                })
                .collect())
        }
    }

    let gateway = Arc::new(ScriptedGateway::new(vec![
        tool_use_response(),
        final_response("hatayı gördüm"),
    ]));
    let tools = Arc::new(HataliTools);

    let mut messages = vec![Message::user("oku")];
    let mut budget = BudgetLedger::new(8, None);
    let events = run_simple_turn(
        gateway,
        tools,
        &mut messages,
        &mut budget,
        CancellationToken::new(),
    )
    .await?;

    assert!(events.iter().any(|event| matches!(
        event,
        TurnEvent::ToolCallFinished { id, is_error } if id == "call_1" && *is_error
    )));
    assert!(messages[2].text().contains("hata") || messages[2].text().contains("bulunamadı"));
    assert!(matches!(events.last(), Some(TurnEvent::TurnCompleted)));
    Ok(())
}
