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
use hermes_core::{RiskClass, ToolCall, ToolExecContext, ToolOutput};
use hermes_tools::{
    ApprovalPolicy, ApprovalRequest, ApprovalSink, ApprovalVerdict, ApprovedSet, ToolRegistry,
    execute_call,
};
use serde_json::Value;

/// [`hermes_agent::ToolRuntime`] portunun registry-temelli gerçeklemesi.
///
/// Onay sink'i **açık parametredir**: üretimde [`ConsoleAutoApprove`]
/// (`--approval auto`) veya [`hermes_tools::DenyAll`] (`--approval deny`);
/// sessiz bir `AutoApprove` varsayılanı YOKTUR. Politika/onay ayrıntıları
/// `hermes-tools` katmanında kalır; bu tip yalnızca agent çağrısını
/// executor hattına çevirir.
pub struct RuntimeToolRuntime {
    registry: Arc<ToolRegistry>,
    policy: ApprovalPolicy,
    approved: ApprovedSet,
    approver: Arc<dyn ApprovalSink>,
}

/// [`RiskClass`] değerlerinin konsol/rapor gösterimi (snake_case, serde
/// biçimiyle uyumlu).
#[must_use]
pub fn risk_name(risk: RiskClass) -> &'static str {
    match risk {
        RiskClass::ReadOnly => "read_only",
        RiskClass::Low => "low",
        RiskClass::Medium => "medium",
        RiskClass::High => "high",
        RiskClass::Critical => "critical",
    }
}

/// Auto modda basılacak uyarı metni; çağrı yüksek riskli değilse `None`.
///
/// Saf fonksiyondur: testler uyarı metnini bu yolla doğrular, sink ise
/// metni stderr'a yazar.
#[must_use]
fn auto_approval_warning(request: &ApprovalRequest) -> Option<String> {
    if matches!(request.risk_class, RiskClass::High | RiskClass::Critical) {
        Some(format!(
            "uyarı: '{}' tool'u '{}' risk sınıfında; onay otomatik veriliyor (--approval auto)",
            request.tool,
            risk_name(request.risk_class)
        ))
    } else {
        None
    }
}

/// `--approval auto` (varsayılan) modunun onay sink'i: her isteği onaylar;
/// **yüksek riskli** (High/Critical) çağrılarda operatörü stderr üzerinden
/// uyarır (docs/05 §7.4: otomatik modun bilgilendirme yükümlülüğü).
#[derive(Debug, Clone, Copy, Default)]
pub struct ConsoleAutoApprove;

#[async_trait]
impl ApprovalSink for ConsoleAutoApprove {
    async fn request(&self, request: ApprovalRequest) -> ApprovalVerdict {
        if let Some(warning) = auto_approval_warning(&request) {
            eprintln!("{warning}");
        }
        ApprovalVerdict::Approved
    }
}

impl RuntimeToolRuntime {
    /// Verilen registry ve onay sink'i ile kurar.
    ///
    /// Sink açık parametredir: auto mod için [`ConsoleAutoApprove`], deny
    /// mod için [`hermes_tools::DenyAll`]; testlerde
    /// [`hermes_tools::AutoApprove`]. Onay seti boş, politika boş başlar.
    pub fn new(registry: Arc<ToolRegistry>, approver: Arc<dyn ApprovalSink>) -> Self {
        Self {
            registry,
            policy: ApprovalPolicy::new(),
            approved: ApprovedSet::new(),
            approver,
        }
    }

    /// [`ConsoleAutoApprove`] sink'iyle kurar (`--approval auto` üretim yolu).
    #[must_use]
    pub fn auto_approving(registry: Arc<ToolRegistry>) -> Self {
        Self::new(registry, Arc::new(ConsoleAutoApprove))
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

    /// Kayıtlı tool tanımları (isme göre sıralı, deterministik yüzey);
    /// [`crate::gateway::StampingGateway`] tool şemalarını buradan alır.
    #[must_use]
    pub fn definitions(&self) -> Vec<hermes_core::ToolDefinition> {
        self.registry.definitions()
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
    use hermes_tools::{AutoApprove, DenyAll};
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
        let runtime = RuntimeToolRuntime::new(registry_with_echo(), Arc::new(AutoApprove));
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
        let runtime = RuntimeToolRuntime::new(Arc::new(ToolRegistry::new()), Arc::new(AutoApprove));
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
        let runtime = RuntimeToolRuntime::new(registry_with_echo(), Arc::new(AutoApprove));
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
        let runtime = RuntimeToolRuntime::new(registry_with_echo(), Arc::new(AutoApprove));
        assert_eq!(runtime.tool_names(), vec!["echo".to_owned()]);
    }

    /// Deny modu: onay gerektiren (High risk) çağrı reddedilir; tool gövdesi
    /// ÇALIŞMAZ ve sonuç model-dostu hata metni taşır.
    #[tokio::test]
    async fn deny_sink_rejects_high_risk_tool_call() {
        let registry = ToolRegistry::new();
        registry
            .register(Arc::new(
                MockTool::high_risk("riskli", "yüksek riskli işlem").with_output("ÇALIŞTI"),
            ))
            .unwrap();
        let runtime = RuntimeToolRuntime::new(Arc::new(registry), Arc::new(DenyAll));

        let results = runtime
            .execute_calls(vec![ToolCall::new("c1", "riskli", "{}")], context())
            .await
            .unwrap();

        assert_eq!(results.len(), 1);
        assert!(results[0].is_error, "reddedilen çağrı hata sonucudur");
        assert!(
            results[0].output_text.contains("onay reddedildi"),
            "ret nedeni raporlanmalı: {}",
            results[0].output_text
        );
        assert!(
            !results[0].output_text.contains("ÇALIŞTI"),
            "reddedilen tool gövdesi çalışmamalı: {}",
            results[0].output_text
        );
    }

    /// Auto mod sink'i: yüksek riskli istekte uyarı üretir, düşük riskte üretmez;
    /// her iki durumda da çağrı onaylanır.
    #[tokio::test]
    async fn auto_sink_warns_only_for_high_risk() {
        let high = ApprovalRequest {
            session_id: Some("sess".to_owned()),
            tool: "shell".to_owned(),
            risk_class: RiskClass::High,
            input_summary: "{}".to_owned(),
        };
        let warning = auto_approval_warning(&high).expect("yüksek risk uyarı üretmeli");
        assert!(warning.contains("shell"));
        assert!(warning.contains("high"));
        assert!(warning.contains("--approval auto"));

        let low = ApprovalRequest {
            risk_class: RiskClass::ReadOnly,
            ..high.clone()
        };
        assert!(auto_approval_warning(&low).is_none());

        // Sink davranışı: iki durumda da onay kararı döner.
        assert_eq!(
            ConsoleAutoApprove.request(high).await,
            ApprovalVerdict::Approved
        );
        assert_eq!(
            ConsoleAutoApprove.request(low).await,
            ApprovalVerdict::Approved
        );
    }

    /// with_approver: sonradan takılan sink, baştan verilenin yerine geçer.
    #[tokio::test]
    async fn with_approver_overrides_initial_sink() {
        let registry = ToolRegistry::new();
        registry
            .register(Arc::new(MockTool::high_risk("riskli", "yüksek riskli")))
            .unwrap();
        let runtime = RuntimeToolRuntime::new(Arc::new(registry), Arc::new(AutoApprove))
            .with_approver(Arc::new(DenyAll));

        let results = runtime
            .execute_calls(vec![ToolCall::new("c1", "riskli", "{}")], context())
            .await
            .unwrap();
        assert!(results[0].is_error);
        assert!(results[0].output_text.contains("onay reddedildi"));
    }

    #[test]
    fn risk_names_match_serde_snake_case() {
        assert_eq!(risk_name(RiskClass::ReadOnly), "read_only");
        assert_eq!(risk_name(RiskClass::Critical), "critical");
    }
}
