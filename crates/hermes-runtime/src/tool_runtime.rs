//! [`ToolRuntime`] portunun gerçek gerçeklemesi: `hermes-tools` registry +
//! executor hattına delege eder (lookup → doğrulama → politika → onay →
//! çalıştırma → redaction/truncation).
//!
//! Phase-1 sözlü yürütme (docs/05 §6.1): çağrılar sırayla koşar, sonuçlar
//! istek sırasıyla döner (agent loop'unu transcripte strict alternation ile
//! yazması için sözleşme gereği). DAG tabanlı paralel scheduling Phase 2'dir.

use std::sync::Arc;

use async_trait::async_trait;
use hermes_agent::{ToolCallResult, ToolRuntime};
use hermes_core::{ToolCall, ToolExecContext, ToolOutput};
use hermes_tools::{
    ApprovalPolicy, ApprovalSink, ApprovedSet, AutoApprove, ToolRegistry, execute_call,
};
use serde_json::Value;

/// [`hermes_agent::ToolRuntime`] portunun registry-temelli gerçeklemesi.
///
/// Varsayılan kurulum: boş onay seti + `AutoApprove` sink (otomatik mod).
/// Politika/onay ayrıntıları `hermes-tools` katmanında kalır; bu tip yalnızca
/// agent çağrısını executor hattına çevirir.
pub struct RuntimeToolRuntime {
    registry: Arc<ToolRegistry>,
    policy: ApprovalPolicy,
    approved: ApprovedSet,
    approver: Arc<dyn ApprovalSink>,
}

impl RuntimeToolRuntime {
    /// Verilen registry ile kurar; politika boş, onay seti boş, sink
    /// `AutoApprove` (demolar ve testler için).
    #[must_use]
    pub fn new(registry: Arc<ToolRegistry>) -> Self {
        Self {
            registry,
            policy: ApprovalPolicy::new(),
            approved: ApprovedSet::new(),
            approver: Arc::new(AutoApprove),
        }
    }

    /// Onay sink'ini değiştirir (üretimde CLI/TUI/gateway sink'i bağlanır).
    #[must_use]
    pub fn with_approver(mut self, approver: Arc<dyn ApprovalSink>) -> Self {
        self.approver = approver;
        self
    }

    /// Kayıtlı tool adları (isme göre sıralı, deterministik).
    #[must_use]
    pub fn tool_names(&self) -> Vec<String> {
        self.registry.names()
    }
}

impl std::fmt::Debug for RuntimeToolRuntime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeToolRuntime")
            .field("tools", &self.registry.names())
            .finish()
    }
}

#[async_trait]
impl ToolRuntime for RuntimeToolRuntime {
    async fn execute_calls(
        &self,
        calls: Vec<ToolCall>,
        ctx: ToolExecContext,
    ) -> anyhow::Result<Vec<ToolCallResult>> {
        let mut results = Vec::with_capacity(calls.len());
        for call in calls {
            // Argümanlar ham JSON metni taşır; çözülemeyen argüman turn'ü
            // öldürmez — model-dostu hata sonucu yazılır (docs/03 §6.8
            // "unknown name → tool-result hata" yaklaşımının argüman hali).
            let input = match serde_json::from_str::<Value>(&call.arguments) {
                Ok(value) => value,
                Err(err) => {
                    results.push(ToolCallResult {
                        call: call.clone(),
                        output_text: format!("argüman JSON'u çözümlenemedi: {err}"),
                        is_error: true,
                    });
                    continue;
                }
            };

            let mut call_ctx = ctx.clone();
            call_ctx.call_id = Some(call.id.clone());

            let outcome = execute_call(
                &self.registry,
                &self.policy,
                &self.approved,
                self.approver.as_ref(),
                &call.name,
                input,
                call_ctx,
            )
            .await?;

            let is_error = !matches!(outcome.output, ToolOutput::Ok(_));
            results.push(ToolCallResult {
                call,
                output_text: outcome.text,
                is_error,
            });
        }
        Ok(results)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::mock::MockTool;
    use hermes_core::ToolCall;
    use std::sync::Arc;

    fn registry_with_echo() -> Arc<ToolRegistry> {
        let registry = ToolRegistry::new();
        registry.register(Arc::new(MockTool::echo())).unwrap();
        Arc::new(registry)
    }

    fn context() -> ToolExecContext {
        ToolExecContext {
            session_id: Some("sess".to_owned()),
            turn_id: Some("turn".to_owned()),
            ..ToolExecContext::default()
        }
    }

    #[tokio::test]
    async fn executes_calls_in_request_order() {
        let runtime = RuntimeToolRuntime::new(registry_with_echo());
        let results = runtime
            .execute_calls(
                vec![
                    ToolCall::new("c1", "echo", r#"{"n":1}"#),
                    ToolCall::new("c2", "echo", r#"{"n":2}"#),
                ],
                context(),
            )
            .await
            .unwrap();

        assert_eq!(results.len(), 2);
        assert_eq!(results[0].call.id, "c1");
        assert_eq!(results[0].output_text, r#"echo: {"n":1}"#);
        assert!(!results[0].is_error);
        assert_eq!(results[1].output_text, r#"echo: {"n":2}"#);
    }

    #[tokio::test]
    async fn unknown_tool_yields_error_result_not_turn_failure() {
        let runtime = RuntimeToolRuntime::new(Arc::new(ToolRegistry::new()));
        let results = runtime
            .execute_calls(vec![ToolCall::new("c1", "yok", "{}")], context())
            .await
            .unwrap();
        assert_eq!(results.len(), 1);
        assert!(results[0].is_error);
        assert!(results[0].output_text.contains("bilinmeyen tool"));
    }

    #[tokio::test]
    async fn broken_arguments_yield_error_result() {
        let runtime = RuntimeToolRuntime::new(registry_with_echo());
        let results = runtime
            .execute_calls(vec![ToolCall::new("c1", "echo", "{kesik")], context())
            .await
            .unwrap();
        assert!(results[0].is_error);
        assert!(
            results[0]
                .output_text
                .contains("argüman JSON'u çözümlenemedi")
        );
    }

    #[test]
    fn tool_names_lists_registered_tools() {
        let runtime = RuntimeToolRuntime::new(registry_with_echo());
        assert_eq!(runtime.tool_names(), vec!["echo".to_owned()]);
    }
}
