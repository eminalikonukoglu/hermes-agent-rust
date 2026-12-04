//! [`HermesAgentRunner`]: hermes-agent'ın **public turn API'sini**
//! ([`hermes_agent::turn_loop::run_simple_turn`]) çağıran gerçek adaptör.
//!
//! Adaptasyon haritası:
//!
//! | Multiagent sözleşmesi | hermes-agent karşılığı |
//! | --- | --- |
//! | `spec.system_prompt` | `Message::system` transcript satırı |
//! | `ctx.upstream` | "önceki adım çıktıları" user mesajı |
//! | `spec.max_turns` | [`BudgetLedger`] iteration limiti |
//! | `spec.token_budget` | [`TokenBudgetGateway`] kepengi (model çağrısı başına) |
//! | `spec.tool_allowlist` | [`AllowlistToolRuntime`] kepengi (monotonik restrict) |
//! | `ctx.token` (iptal) | `run_simple_turn`'ün `cancel` token'ı |
//! | `ctx.budget` | aynı kepenk [`BudgetHandle`]ı (bütçe sayacı paylaşılır) |
//!
//! Kapanış anlamları:
//! - `TurnCompleted` → tam `Ok(StepOutcome)`.
//! - Bütçe/turn limiti dolması → **erken duruş**: kısmi çıktı (son assistant
//!   metni) `Ok` içinde `stopped_early` işaretli döner — sonuç çöpe gitmez,
//!   DAG devam eder (docs/09 §7.1 "graceful wrap-up" v0 karşılığı).
//! - `TurnCancelled` → `Err(StepError::Cancelled)`.
//! - Diğer `TurnFailed` → `Err(StepError::Retryable)` (retry politikası
//!   orkestratördedir).
//!
//! v0 sınırlamaları (bilinçli): `provider_hint` yalnızca ipucudur, rota kararı
//! gateway'e aittir; bütçe kepengi streaming (`stream`) tüketimini saymaz;
//! tool şemaları isteğe eklenmez (hermes-agent Phase-1 loop kapsamı); fact
//! çıkarımı yapılmaz (çelişki tespiti runner'ın ürettiği facts üzerinden çalışır).

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use hermes_agent::core_types::{
    CompletionRequest, CompletionResponse, ContentBlock, EventStream, Message, Role, ToolCall,
};
use hermes_agent::ports::{ModelGateway, ToolCallResult, ToolExecContext, ToolRuntime};
use hermes_agent::{BudgetLedger, TurnEvent, run_simple_turn};

use crate::budget::BudgetHandle;
use crate::runner::{AgentRunner, EarlyStop, StepContext, StepError, StepOutcome};
use crate::spec::SubagentSpec;

/// Token bütçesi ihlali sinyali (gateway kepengi → turn hatası).
#[derive(Debug, thiserror::Error)]
#[error("token bütçesi tükendi: harcanan {spent}, limit {limit}")]
struct BudgetGateError {
    /// Harcanan (denenen dahil) token.
    spent: u64,
    /// Token tavanı.
    limit: u64,
}

/// Kepenk tetiklendi mi? Adaptör, turn kapanışında bu bayrağa bakarak
/// bütçe erken duruşunu sıradan hatadan ayırır.
type GateFlag = Arc<std::sync::atomic::AtomicBool>;

/// [`ModelGateway`]'i [`BudgetHandle`] ile kepenkleyen dekoratör.
///
/// Sıra: çağrı öncesi `is_exhausted` kontrolü; yanıt sonrası usage toplamının
/// `try_charge` ile onayı. Onaylanmayan yanıt tüketiciye dönmez — turn hata
/// ile kapanır ve adaptör bunu erken duruşa çevirir.
struct TokenBudgetGateway {
    inner: Arc<dyn ModelGateway>,
    budget: BudgetHandle,
    tripped: GateFlag,
}

#[async_trait]
impl ModelGateway for TokenBudgetGateway {
    async fn complete(&self, request: CompletionRequest) -> anyhow::Result<CompletionResponse> {
        use std::sync::atomic::Ordering;
        if self.budget.is_exhausted() {
            self.tripped.store(true, Ordering::Release);
            return Err(BudgetGateError {
                spent: self.budget.spent(),
                limit: self.budget.limit(),
            }
            .into());
        }
        let response = self.inner.complete(request).await?;
        if let Err(exhausted) = self.budget.try_charge(response.usage.total()) {
            self.tripped.store(true, Ordering::Release);
            return Err(BudgetGateError {
                spent: exhausted.spent,
                limit: exhausted.limit,
            }
            .into());
        }
        Ok(response)
    }

    async fn stream(&self, request: CompletionRequest) -> anyhow::Result<EventStream> {
        // v0: bütçe kepengi yalnız complete yolunu sayar; streaming sayımı
        // StreamNormalizer entegrasyonuyla gelir.
        self.inner.stream(request).await
    }
}

/// [`ToolRuntime`]ı allowlist ile kısıtlayan dekoratör.
///
/// docs/09 §7.2 monotonik restrict ilkesinin uygulanışı: allowlist dışındaki
/// çağrı yürütülmez, modele hata sonucu olarak döner (agent düzeltme şansı
/// bulur; runtime patlamaz). Boş allowlist "kısıt yok" demektir.
struct AllowlistToolRuntime {
    inner: Arc<dyn ToolRuntime>,
    allowed: Arc<HashSet<String>>,
}

#[async_trait]
impl ToolRuntime for AllowlistToolRuntime {
    async fn execute_calls(
        &self,
        calls: Vec<ToolCall>,
        ctx: ToolExecContext,
    ) -> anyhow::Result<Vec<ToolCallResult>> {
        let mut results = Vec::with_capacity(calls.len());
        for call in calls {
            if self.allowed.contains(&call.name) {
                let mut inner_results = self
                    .inner
                    .execute_calls(vec![call.clone()], ctx.clone())
                    .await?;
                results.append(&mut inner_results);
            } else {
                results.push(ToolCallResult {
                    is_error: true,
                    output_text: format!(
                        "tool '{}' bu subagent için izinli değil (allowlist kısıtı)",
                        call.name
                    ),
                    call,
                });
            }
        }
        Ok(results)
    }
}

/// Gerçek agent yürüten adaptör.
///
/// Gateway ve tool runtime dışarıdan enjekte edilir (provider router ve tool
/// scheduler komşu engine'lerin işidir); adaptör yalnızca turn loop'unu,
/// bütçeyi ve izin kepenklerini bağlar.
pub struct HermesAgentRunner {
    gateway: Arc<dyn ModelGateway>,
    tools: Arc<dyn ToolRuntime>,
}

impl std::fmt::Debug for HermesAgentRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HermesAgentRunner").finish_non_exhaustive()
    }
}

impl HermesAgentRunner {
    /// Gateway + tool runtime ile adaptör kurar.
    #[must_use]
    pub fn new(gateway: Arc<dyn ModelGateway>, tools: Arc<dyn ToolRuntime>) -> Self {
        Self { gateway, tools }
    }
}

#[async_trait]
impl AgentRunner for HermesAgentRunner {
    async fn run(
        &self,
        spec: SubagentSpec,
        ctx: &mut StepContext,
    ) -> Result<StepOutcome, StepError> {
        let mut messages = Vec::new();
        if !spec.system_prompt.is_empty() {
            messages.push(Message::system(spec.system_prompt.clone()));
        }
        if !ctx.upstream.is_empty() {
            let mut digest = String::from("Önceki adım çıktıları:");
            for (id, text) in &ctx.upstream {
                digest.push_str("\n\n### ");
                digest.push_str(id);
                digest.push('\n');
                digest.push_str(text);
            }
            messages.push(Message::user(digest));
        }
        messages.push(Message::user(spec.task.clone()));

        let tripped: GateFlag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let gateway: Arc<dyn ModelGateway> = Arc::new(TokenBudgetGateway {
            inner: self.gateway.clone(),
            budget: ctx.budget.clone(),
            tripped: tripped.clone(),
        });
        let tools: Arc<dyn ToolRuntime> = if spec.tool_allowlist.is_empty() {
            self.tools.clone()
        } else {
            Arc::new(AllowlistToolRuntime {
                inner: self.tools.clone(),
                allowed: Arc::new(spec.tool_allowlist.iter().cloned().collect()),
            })
        };

        let mut ledger = BudgetLedger::new(spec.max_turns, None);
        let events = match run_simple_turn(
            gateway,
            tools,
            &mut messages,
            &mut ledger,
            ctx.token.clone(),
        )
        .await
        {
            Ok(events) => events,
            Err(err) => {
                return Err(StepError::Retryable {
                    detail: format!("turn loop hatası: {err:#}"),
                });
            }
        };

        let failed_reason = events.iter().find_map(|event| match event {
            TurnEvent::TurnFailed { reason } => Some(reason.clone()),
            _ => None,
        });
        let cancelled = events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnCancelled));

        let tokens_spent = ledger.usage().total();
        let turns_used = ledger.iteration_count();

        if cancelled {
            return Err(StepError::Cancelled);
        }
        if let Some(reason) = failed_reason {
            use std::sync::atomic::Ordering;
            let gate_tripped = tripped.load(Ordering::Acquire);
            if gate_tripped || ctx.budget.is_exhausted() {
                // Token bütçesi kepenkte kaldı: agent erken durur, kısmi çıktı
                // korunur ve DAG devam eder (docs/09 §7.1 graceful wrap-up).
                return Ok(StepOutcome {
                    output: final_assistant_text(&messages),
                    facts: BTreeMap::new(),
                    tokens_spent,
                    turns_used,
                    stopped_early: Some(EarlyStop::BudgetExhausted),
                });
            }
            if turns_used >= spec.max_turns {
                // Turn (iteration) sınırı doldu: erken duruş, kısmi çıktı korunur.
                return Ok(StepOutcome {
                    output: final_assistant_text(&messages),
                    facts: BTreeMap::new(),
                    tokens_spent,
                    turns_used,
                    stopped_early: Some(EarlyStop::TurnLimit),
                });
            }
            return Err(StepError::Retryable { detail: reason });
        }

        Ok(StepOutcome {
            output: final_assistant_text(&messages),
            facts: BTreeMap::new(),
            tokens_spent,
            turns_used,
            stopped_early: None,
        })
    }
}

/// Transkriptteki son assistant satırının metin bloklarını birleştirir.
fn final_assistant_text(messages: &[Message]) -> String {
    messages
        .iter()
        .rev()
        .find(|message| message.role == Role::Assistant)
        .map(|message| {
            message
                .content
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("")
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::TaggedEvent;
    use anyhow::anyhow;
    use hermes_agent::core_types::Usage;
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use tokio::sync::mpsc;
    use tokio_util::sync::CancellationToken;

    /// Script'li sahte gateway: her çağrıda sıradaki yanıtı döndürür ve
    /// gelen istekleri kaydeder.
    #[derive(Debug, Default)]
    struct ScriptedGateway {
        responses: Mutex<VecDeque<CompletionResponse>>,
        requests: Mutex<Vec<CompletionRequest>>,
    }

    impl ScriptedGateway {
        /// Sıradaki yanıta ekler (kuyruk: ilk eklenen ilk tüketilir).
        fn push(&self, response: CompletionResponse) {
            self.lock_responses().push_back(response);
        }

        fn lock_responses(&self) -> std::sync::MutexGuard<'_, VecDeque<CompletionResponse>> {
            match self.responses.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            }
        }

        fn lock_requests(&self) -> std::sync::MutexGuard<'_, Vec<CompletionRequest>> {
            match self.requests.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            }
        }

        fn request_snapshot(&self) -> Vec<CompletionRequest> {
            self.lock_requests().clone()
        }
    }

    #[async_trait]
    impl ModelGateway for ScriptedGateway {
        async fn complete(&self, request: CompletionRequest) -> anyhow::Result<CompletionResponse> {
            self.lock_requests().push(request);
            match self.lock_responses().pop_front() {
                Some(response) => Ok(response),
                None => Err(anyhow!("script bitti")),
            }
        }

        async fn stream(&self, _request: CompletionRequest) -> anyhow::Result<EventStream> {
            Err(anyhow!("mock stream desteklemez"))
        }
    }

    /// Sahte tool runtime: çağrıyı yankı sonucuna çevirir.
    #[derive(Debug, Default)]
    struct EchoTools;

    #[async_trait]
    impl ToolRuntime for EchoTools {
        async fn execute_calls(
            &self,
            calls: Vec<ToolCall>,
            _ctx: ToolExecContext,
        ) -> anyhow::Result<Vec<ToolCallResult>> {
            Ok(calls
                .into_iter()
                .map(|call| ToolCallResult {
                    output_text: format!("{} sonucu", call.name),
                    is_error: false,
                    call,
                })
                .collect())
        }
    }

    fn usage(input: u64, output: u64) -> Usage {
        Usage {
            input_tokens: input,
            output_tokens: output,
            ..Usage::default()
        }
    }

    fn response(model_text: &str, usage: Usage, tool_calls: Vec<ToolCall>) -> CompletionResponse {
        let mut completion = if tool_calls.is_empty() {
            CompletionResponse::text(model_text)
        } else {
            CompletionResponse::from_tool_calls(tool_calls)
        };
        completion.usage = usage;
        completion
    }

    fn tool_call(id: &str, name: &str) -> ToolCall {
        ToolCall::new(id, name, "{}")
    }

    /// Test bağlamı: (ctx, ilerleme alıcısı).
    fn test_context(
        spec: &SubagentSpec,
        upstream: BTreeMap<String, String>,
    ) -> (StepContext, mpsc::Receiver<TaggedEvent>) {
        let (progress_tx, progress_rx) = mpsc::channel(16);
        let (_cancel_tx, cancel_rx) = mpsc::channel(4);
        (
            StepContext {
                step_id: spec.id.clone(),
                upstream,
                budget: BudgetHandle::new(spec.token_budget),
                token: CancellationToken::new(),
                progress: progress_tx,
                cancel: cancel_rx,
            },
            progress_rx,
        )
    }

    /// Mutlu yol: tool çağrısı → final metin; token/turn muhasebesi doğru.
    #[tokio::test]
    async fn happy_path_runs_turn_loop_and_extracts_final_text() {
        let gateway = Arc::new(ScriptedGateway::default());
        gateway.push(response("", usage(10, 5), vec![tool_call("c1", "lookup")]));
        gateway.push(response("bitirdim", usage(10, 5), vec![]));
        let runner = HermesAgentRunner::new(gateway.clone(), Arc::new(EchoTools));
        let spec = SubagentSpec::new("a", "research", "görev")
            .with_system_prompt("sen araştırmacısın")
            .with_token_budget(1_000)
            .with_max_turns(5);
        let (mut ctx, _progress_rx) = test_context(&spec, BTreeMap::new());

        let outcome = match runner.run(spec, &mut ctx).await {
            Ok(outcome) => outcome,
            Err(err) => panic!("mutlu yol hataya düşmedi: {err}"),
        };
        assert_eq!(outcome.output, "bitirdim");
        assert_eq!(outcome.stopped_early, None);
        assert_eq!(outcome.tokens_spent, 30);
        assert_eq!(outcome.turns_used, 2);

        let requests = gateway.request_snapshot();
        assert!(requests.len() >= 2);
        assert_eq!(requests[0].messages[0].role, Role::System);
        let has_tool_result = requests
            .iter()
            .flat_map(|request| request.messages.iter())
            .any(|message| message.role == Role::Tool);
        assert!(has_tool_result);
    }

    /// Upstream bağlamı user mesajı olarak transcripte girer.
    #[tokio::test]
    async fn upstream_context_is_injected_into_transcript() {
        let gateway = Arc::new(ScriptedGateway::default());
        gateway.push(response("ok", usage(1, 1), vec![]));
        let runner = HermesAgentRunner::new(gateway.clone(), Arc::new(EchoTools));
        let spec = SubagentSpec::new("b", "coding", "görev");
        let mut upstream = BTreeMap::new();
        upstream.insert("a".to_owned(), "A çıktısı".to_owned());
        let (mut ctx, _progress_rx) = test_context(&spec, upstream);

        if let Err(err) = runner.run(spec, &mut ctx).await {
            panic!("basit turn hataya düşmedi: {err}");
        }
        let requests = gateway.request_snapshot();
        let contains = requests.iter().any(|request| {
            request.messages.iter().any(|message| {
                message.content.iter().any(|block| {
                    block
                        .as_text()
                        .is_some_and(|text| text.contains("A çıktısı"))
                })
            })
        });
        assert!(contains, "upstream metni istekte bulunmalıydı");
    }

    /// Bütçe kepengi: limit aşılınca turn erken durur, kısmi çıktı korunur.
    #[tokio::test]
    async fn token_budget_gate_triggers_early_stop() {
        let gateway = Arc::new(ScriptedGateway::default());
        gateway.push(response("", usage(10, 10), vec![tool_call("c1", "lookup")]));
        gateway.push(response("", usage(10, 10), vec![tool_call("c2", "lookup")]));
        let runner = HermesAgentRunner::new(gateway, Arc::new(EchoTools));
        let spec = SubagentSpec::new("a", "research", "görev")
            .with_token_budget(30)
            .with_max_turns(5);
        let (mut ctx, _progress_rx) = test_context(&spec, BTreeMap::new());

        let outcome = match runner.run(spec, &mut ctx).await {
            Ok(outcome) => outcome,
            Err(err) => panic!("bütçe erken duruşu hataya dönüşmemeliydi: {err}"),
        };
        assert_eq!(outcome.stopped_early, Some(EarlyStop::BudgetExhausted));
        // ilk yanıt onaylandı (20), ikinci (20 → 40 > 30) kepenkte kaldı
        assert_eq!(outcome.tokens_spent, 20);
        assert_eq!(outcome.turns_used, 2);
    }

    /// Turn limiti: max_turns dolunca erken duruş TurnLimit olarak işaretlenir.
    #[tokio::test]
    async fn turn_limit_triggers_early_stop() {
        let gateway = Arc::new(ScriptedGateway::default());
        for index in 0..3 {
            gateway.push(response(
                "",
                usage(1, 1),
                vec![tool_call(&format!("c{index}"), "lookup")],
            ));
        }
        let runner = HermesAgentRunner::new(gateway, Arc::new(EchoTools));
        let spec = SubagentSpec::new("a", "research", "görev")
            .with_token_budget(1_000)
            .with_max_turns(2);
        let (mut ctx, _progress_rx) = test_context(&spec, BTreeMap::new());

        let outcome = match runner.run(spec, &mut ctx).await {
            Ok(outcome) => outcome,
            Err(err) => panic!("turn limiti hataya dönüşmemeliydi: {err}"),
        };
        assert_eq!(outcome.stopped_early, Some(EarlyStop::TurnLimit));
        assert_eq!(outcome.turns_used, 2);
    }

    /// Allowlist dışı tool çağrısı yürütülmez, modele hata metni döner;
    /// izinli tool çalışmaya devam eder.
    #[tokio::test]
    async fn allowlist_blocks_disallowed_tools() {
        let gateway = Arc::new(ScriptedGateway::default());
        gateway.push(response(
            "",
            usage(1, 1),
            vec![tool_call("c1", "write_file")],
        ));
        gateway.push(response(
            "",
            usage(1, 1),
            vec![tool_call("c2", "read_file")],
        ));
        gateway.push(response("bitti", usage(1, 1), vec![]));
        let runner = HermesAgentRunner::new(gateway, Arc::new(EchoTools));
        let spec = SubagentSpec::new("a", "coding", "görev").with_tool_allowlist(["read_file"]);
        let (mut ctx, _progress_rx) = test_context(&spec, BTreeMap::new());

        let outcome = match runner.run(spec, &mut ctx).await {
            Ok(outcome) => outcome,
            Err(err) => panic!("allowlist akışı hataya düşmemeliydi: {err}"),
        };
        assert_eq!(outcome.output, "bitti");
        assert_eq!(outcome.stopped_early, None);
    }
}
