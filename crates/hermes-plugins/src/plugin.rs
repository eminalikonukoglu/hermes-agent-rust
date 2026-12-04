//! Plugin sözleşmesi: [`Plugin`] trait'i, çalışma bağlamı
//! ([`PluginContext`]) ve güvenlik kapılı çağrı akışı
//! ([`gated_tool_call`]).
//!
//! Her tool çağrısı üç kapıdan geçer (PLAN §5/§14 disiplini):
//!
//! 1. **Manifest beyanı** — tool, manifest `[tools].enabled` içinde mi?
//! 2. **Kota** — çağrı hızı ve çıktı bütçesi ([`hermes_security::ResourceQuotas`]).
//! 3. **Politika + onay** — [`hermes_security::PolicyEngine`] kararı;
//!    `RequireApproval` ise [`hermes_security::ApprovalHandler`].
//!
//! Sonuç daima [`ToolOutput`] döner: politik ret
//! [`ToolOutput::Denied`], kota/altyapı arızası
//! [`ToolOutput::Err`] — model sonuç gövdesine gider, akış düşmez.

use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use hermes_core::{RiskClass, ToolOutput, ToolSpec};
use hermes_security::{
    ApprovalHandler, ApprovalRequest, ApprovalVerdict, AuditEvent, AuditLog, Decision,
    PolicyEngine, QuotaDecision, ResourceQuotas, redact_secrets,
};
use serde_json::Value;

use crate::manifest::PluginManifest;
use crate::plugin_error::PluginError;

/// Onay/audit özetleri için karakter sınırı.
const SUMMARY_CHARS: usize = 256;

/// Güvenlik kapısına ipucu bağlamı: tool'un erişeceği dosya yolu ve/veya
/// ağ host'u. Plugin'ler bu alanları doldurursa [`PolicyEngine`] ilgili
/// boyutu da değerlendirir.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecurityHints {
    /// Erişilecek dosya yolu (allowlist denetimi).
    pub fs_path: Option<String>,
    /// Erişilecek ağ host'u (egress denetimi).
    pub host: Option<String>,
}

impl SecurityHints {
    /// Yalnızca yol ipucu.
    #[must_use]
    pub fn fs(path: impl Into<String>) -> Self {
        Self {
            fs_path: Some(path.into()),
            host: None,
        }
    }

    /// Yalnızca host ipucu.
    #[must_use]
    pub fn host(host: impl Into<String>) -> Self {
        Self {
            fs_path: None,
            host: Some(host.into()),
        }
    }
}

/// Plugin çalışma bağlamı: politika motoru, kotalar, onay akışı ve
/// audit günlüğü. Çağrı durumu (kota penceresi) bağlamda yaşar.
#[derive(Clone)]
pub struct PluginContext {
    /// Çağrının ait olduğu plugin (audit `action` alanında kullanılır).
    pub plugin_name: String,
    /// Çağrıyı yapan aktör (agent/session kimliği).
    pub actor: String,
    /// Güvenlik politika motoru.
    pub policy: Arc<PolicyEngine>,
    /// Kaynak kotaları.
    pub quotas: Arc<ResourceQuotas>,
    /// Onay akışı (`RequireApproval` kararlarında kullanılır).
    pub approval: Arc<dyn ApprovalHandler>,
    /// Opsiyonel audit günlüğü; `None` ise yazılmaz (testler için).
    pub audit: Option<Arc<AuditLog>>,
    /// Kota penceresi/çıktı birikimi (bağlama özgü).
    quota_state: Arc<tokio::sync::Mutex<hermes_security::QuotaState>>,
}

impl std::fmt::Debug for PluginContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginContext")
            .field("plugin_name", &self.plugin_name)
            .field("actor", &self.actor)
            .finish_non_exhaustive()
    }
}

impl PluginContext {
    /// Bağlam kurar; audit günlüğü yoktur ([`PluginContext::with_audit`]
    /// ile eklenir).
    #[must_use]
    pub fn new(
        plugin_name: impl Into<String>,
        actor: impl Into<String>,
        policy: Arc<PolicyEngine>,
        quotas: Arc<ResourceQuotas>,
        approval: Arc<dyn ApprovalHandler>,
    ) -> Self {
        Self {
            plugin_name: plugin_name.into(),
            actor: actor.into(),
            policy,
            quotas,
            approval,
            audit: None,
            quota_state: Arc::new(tokio::sync::Mutex::new(hermes_security::QuotaState::new())),
        }
    }

    /// Audit günlüğü ekler.
    #[must_use]
    pub fn with_audit(mut self, audit: Arc<AuditLog>) -> Self {
        self.audit = Some(audit);
        self
    }

    /// Çağrı kotasını denetler ve (izin varsa) kaydeder.
    ///
    /// # Errors
    /// Kota aşımında [`QuotaDecision::Exceeded`] ayrıntısıyla hata döner
    /// (çağıran [`ToolOutput::Err`] üretir).
    pub async fn admit_call(&self) -> Result<(), String> {
        let mut state = self.quota_state.lock().await;
        match self.quotas.check_call(&mut state, Instant::now()) {
            QuotaDecision::Allowed => Ok(()),
            QuotaDecision::Exceeded { quota, detail } => {
                Err(format!("kota aşıldı ({}): {detail}", quota.as_label()))
            }
        }
    }

    /// Çıktı bütçesini denetler ve (izin varsa) biriktirir.
    ///
    /// # Errors
    /// Kota aşımında ayrıntılı hata mesajı.
    pub async fn admit_output(&self, bytes: u64) -> Result<(), String> {
        let mut state = self.quota_state.lock().await;
        match self.quotas.check_output(&mut state, bytes) {
            QuotaDecision::Allowed => Ok(()),
            QuotaDecision::Exceeded { quota, detail } => {
                Err(format!("kota aşıldı ({}): {detail}", quota.as_label()))
            }
        }
    }

    /// Audit olayı yazar; log yoksa veya yazma başarısızsa fail-open
    /// (uyarı log'lanır, akış bozulmaz).
    pub async fn audit_event(&self, action: &str, decision: &Decision, reason: &str) {
        let Some(audit) = &self.audit else {
            return;
        };
        let event = AuditEvent::now(
            self.actor.clone(),
            format!("{}/{}", self.plugin_name, action),
            decision.as_label(),
            reason,
        );
        if let Err(err) = audit.append(&event).await {
            tracing::warn!(error = %err, "plugin audit yazımı başarısız");
        }
    }
}

/// Plugin sözleşmesi: üç tip (native/WASM/remote) aynı yüzeyi sunar
/// (PLAN §12). `on_init`/`on_shutdown` yaşam döngüsü hook'larıdır;
/// varsayılan davranışları no-op'tur.
#[async_trait]
pub trait Plugin: Send + Sync {
    /// Plugin manifest'i (ad/sürüm/izinler/tool listesi).
    fn manifest(&self) -> &PluginManifest;

    /// Modele sunulacak wire spec'leri.
    fn tools(&self) -> Vec<ToolSpec>;

    /// Tek tool çağrısını çalıştırır.
    ///
    /// Politika kapısından GEÇEN çağrılar için çağrılır; altyapı
    /// arızaları `Err` döner, davranışsal ret [`ToolOutput::Err`]/
    /// [`ToolOutput::Denied`] gövdesi döner.
    ///
    /// # Errors
    /// Altyapı arızaları (transport, manifest tutarsızlığı vb.).
    async fn call_tool(
        &self,
        name: &str,
        args: Value,
        ctx: &PluginContext,
    ) -> Result<ToolOutput, PluginError>;

    /// Plugin ilk kez bağlama katıldığında çağrılır.
    ///
    /// # Errors
    /// Başlatma arızaları (bağlantı, yapılandırma doğrulaması vb.).
    async fn on_init(&self, _ctx: &PluginContext) -> Result<(), PluginError> {
        Ok(())
    }

    /// Kapatma sırasında çağrılır (kaynak bırakma).
    ///
    /// # Errors
    /// Kapatma arızaları.
    async fn on_shutdown(&self) -> Result<(), PluginError> {
        Ok(())
    }

    /// Güvenlik kapısı için bağlam ipuçları (yol/host). Varsayılan: yok.
    fn security_hints(&self, _tool: &str) -> SecurityHints {
        SecurityHints::default()
    }

    /// Manifest izinlerinden türetilen statik risk sınıfı: ağ → `High`,
    /// dosya sistemi → `Medium`, ikisi de yoksa `Low`.
    fn permission_risk(&self) -> RiskClass {
        let permissions = &self.manifest().permissions;
        if permissions.network {
            RiskClass::High
        } else if permissions.filesystem {
            RiskClass::Medium
        } else {
            RiskClass::Low
        }
    }
}

/// Güvenlik kapılı tek tool çağrısı: manifest beyanı → kota → politika →
/// onay → çağrı → çıktı kotası → audit.
///
/// Her ret yolu model-dostu [`ToolOutput`] gövdesi döndürür; hiçbir ret
/// sessiz kalmez (audit varsa yazılır).
pub async fn gated_tool_call(
    plugin: &dyn Plugin,
    ctx: &PluginContext,
    name: &str,
    args: Value,
) -> ToolOutput {
    // 1) Manifest beyanı.
    if !plugin.manifest().enables_tool(name) {
        let reason = format!("tool '{name}' plugin manifestinde bildirilmedi");
        ctx.audit_event(
            name,
            &Decision::Deny {
                reason: reason.clone(),
            },
            &reason,
        )
        .await;
        return ToolOutput::Denied(reason);
    }

    // 2) Çağrı kotası.
    if let Err(reason) = ctx.admit_call().await {
        let decision = Decision::Deny {
            reason: reason.clone(),
        };
        ctx.audit_event(name, &decision, &reason).await;
        return ToolOutput::Err(reason);
    }

    // 3) Politika + onay.
    let hints = plugin.security_hints(name);
    let decision = ctx.policy.decide(
        name,
        plugin.permission_risk(),
        hints.fs_path.as_deref(),
        hints.host.as_deref(),
    );
    let mut audit_reason = "politika izin verdi".to_owned();
    match &decision {
        Decision::Deny { reason } => {
            ctx.audit_event(name, &decision.clone(), reason).await;
            return ToolOutput::Denied(reason.clone());
        }
        Decision::RequireApproval => {
            let request = ApprovalRequest {
                actor: ctx.actor.clone(),
                action: format!("{}/{}", ctx.plugin_name, name),
                risk_class: plugin.permission_risk(),
                summary: summarize_args(&args),
            };
            match ctx.approval.request(request).await {
                ApprovalVerdict::Approved => {
                    audit_reason = "onay akışı onayladı".to_owned();
                }
                ApprovalVerdict::Denied { reason } => {
                    let denied = format!("onay reddedildi: {reason}");
                    let decision = Decision::Deny {
                        reason: denied.clone(),
                    };
                    ctx.audit_event(name, &decision, &denied).await;
                    return ToolOutput::Denied(denied);
                }
            }
        }
        Decision::Allow => {}
    }

    // 4) Çağrı.
    let output = match plugin.call_tool(name, args, ctx).await {
        Ok(output) => output,
        Err(err) => ToolOutput::Err(err.to_string()),
    };

    // 5) Çıktı kotası.
    let serialized_len = serde_json::to_vec(&output).map_or(0usize, |bytes| bytes.len());
    let bytes = u64::try_from(serialized_len).unwrap_or(0);
    if let Err(reason) = ctx.admit_output(bytes).await {
        ctx.audit_event(
            name,
            &Decision::Deny {
                reason: reason.clone(),
            },
            &reason,
        )
        .await;
        return ToolOutput::Err(reason);
    }

    // 6) Audit.
    ctx.audit_event(name, &Decision::Allow, &audit_reason).await;
    output
}

/// Girdinin maskeli, kırpılmış özeti (onay istekleri için). Sırlar
/// `redact_secrets` ile maskelenir; ham girdi asla taşınmaz.
#[must_use]
pub fn summarize_args(args: &Value) -> String {
    let raw = serde_json::to_string(args).unwrap_or_else(|_| "<serileştirilemedi>".to_owned());
    let masked = redact_secrets(&raw);
    masked.chars().take(SUMMARY_CHARS).collect()
}

/// Testlerde kullanılan minimal native plugin: manifest'i yankılar.
#[cfg(test)]
pub(crate) mod echo_plugin {
    use async_trait::async_trait;
    use hermes_core::ToolSpec;

    use super::{Plugin, PluginContext, PluginError, SecurityHints, ToolOutput, Value};
    use crate::manifest::PluginManifest;

    /// Davranışı testlerle yorumlanan sahte native plugin.
    pub struct EchoPlugin {
        pub manifest: PluginManifest,
        /// `call_tool`'un döneceği sabit çıktı (None → argüman yankısı).
        pub fixed: Option<ToolOutput>,
        /// Kaydedilen son çağrı (test doğrulaması için).
        pub last_call: std::sync::Mutex<Option<(String, Value)>>,
        /// Host ipucu (egress testleri için).
        pub host_hint: Option<String>,
    }

    impl EchoPlugin {
        pub fn with_manifest(manifest: PluginManifest) -> Self {
            Self {
                manifest,
                fixed: None,
                last_call: std::sync::Mutex::new(None),
                host_hint: None,
            }
        }

        pub fn with_fixed_output(mut self, output: ToolOutput) -> Self {
            self.fixed = Some(output);
            self
        }

        pub fn with_host_hint(mut self, host: &str) -> Self {
            self.host_hint = Some(host.to_owned());
            self
        }
    }

    #[async_trait]
    impl Plugin for EchoPlugin {
        fn manifest(&self) -> &PluginManifest {
            &self.manifest
        }

        fn tools(&self) -> Vec<ToolSpec> {
            self.manifest
                .tools
                .enabled
                .iter()
                .map(|name| ToolSpec::new(name.clone(), "test tool'u", serde_json::json!({})))
                .collect()
        }

        fn security_hints(&self, _tool: &str) -> SecurityHints {
            match &self.host_hint {
                Some(host) => SecurityHints::host(host.clone()),
                None => SecurityHints::default(),
            }
        }

        async fn call_tool(
            &self,
            name: &str,
            args: Value,
            _ctx: &PluginContext,
        ) -> Result<ToolOutput, PluginError> {
            if let Ok(mut slot) = self.last_call.lock() {
                *slot = Some((name.to_owned(), args.clone()));
            }
            Ok(self
                .fixed
                .clone()
                .unwrap_or_else(|| ToolOutput::ok_json(args)))
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use hermes_security::{
        ApprovalVerdict, AutoApprove, CallbackBased, DenyAll, EgressDefault, NetworkEgress,
        PolicyEngine,
    };

    use super::*;
    use crate::manifest::PluginManifest;

    fn manifest(name: &str, tools: &[&str], network: bool) -> PluginManifest {
        let text = format!(
            "[plugin]\nname = \"{name}\"\nversion = \"1.0.0\"\napi_version = \"1\"\n\
             [permissions]\nnetwork = {network}\nfilesystem = false\n\
             [tools]\nenabled = [{enabled}]\n",
            enabled = tools
                .iter()
                .map(|t| format!("\"{t}\""))
                .collect::<Vec<_>>()
                .join(", ")
        );
        PluginManifest::from_toml_str(&text).unwrap()
    }

    fn permissive_engine() -> PolicyEngine {
        PolicyEngine::new(
            hermes_security::FsAllowlist::default(),
            NetworkEgress::new(["*"], [], EgressDefault::Allow),
            hermes_security::ExecutionPolicy::new()
                .with_medium(hermes_security::MediumAction::Allow),
        )
    }

    fn context(policy: PolicyEngine, approval: Arc<dyn ApprovalHandler>) -> PluginContext {
        PluginContext::new(
            "test-plugin",
            "agent-1",
            Arc::new(policy),
            Arc::new(ResourceQuotas::default()),
            approval,
        )
    }

    #[tokio::test]
    async fn undeclared_tool_is_denied() {
        let plugin = echo_plugin::EchoPlugin::with_manifest(manifest("p", &["a"], false));
        let ctx = context(permissive_engine(), Arc::new(AutoApprove));

        let out = gated_tool_call(&plugin, &ctx, "b", serde_json::json!({})).await;
        match out {
            ToolOutput::Denied(reason) => assert!(reason.contains("manifestinde bildirilmedi")),
            other => panic!("Denied bekleniyordu, geldi: {other:?}"),
        }
    }

    #[tokio::test]
    async fn allow_flow_executes_and_audits() {
        let plugin = echo_plugin::EchoPlugin::with_manifest(manifest("p", &["echo"], false));
        let dir = crate::test_support::TempDir::new();
        let audit = Arc::new(AuditLog::new(dir.path().join("audit.jsonl")));
        let ctx = context(permissive_engine(), Arc::new(AutoApprove)).with_audit(audit);

        let out = gated_tool_call(&plugin, &ctx, "echo", serde_json::json!({"k": 1})).await;
        assert!(out.is_success(), "çıktı: {out:?}");

        let content = std::fs::read_to_string(dir.path().join("audit.jsonl")).unwrap();
        assert!(content.contains("\"action\":\"test-plugin/echo\""));
        assert!(content.contains("\"decision\":\"allow\""));
        assert!(content.contains("\"actor\":\"agent-1\""));
    }

    #[tokio::test]
    async fn policy_deny_maps_to_tool_output_denied() {
        let plugin = echo_plugin::EchoPlugin::with_manifest(manifest("p", &["fetch"], true))
            .with_host_hint("api.untrusted.dev");
        // Egress tamamen kapalı motor: host ipucu deny üretir.
        let policy = PolicyEngine::new(
            hermes_security::FsAllowlist::default(),
            NetworkEgress::deny_all(),
            hermes_security::ExecutionPolicy::new()
                .with_medium(hermes_security::MediumAction::Allow),
        );
        let ctx = context(policy, Arc::new(AutoApprove));

        let out = gated_tool_call(&plugin, &ctx, "fetch", serde_json::json!({})).await;
        match out {
            ToolOutput::Denied(reason) => assert!(reason.contains("allowlist dışında")),
            other => panic!("Denied bekleniyordu, geldi: {other:?}"),
        }
    }

    #[tokio::test]
    async fn approval_callback_decides_the_flow() {
        let plugin = echo_plugin::EchoPlugin::with_manifest(manifest("p", &["heavy"], true));
        let policy = PolicyEngine::new(
            hermes_security::FsAllowlist::default(),
            NetworkEgress::deny_all(),
            hermes_security::ExecutionPolicy::new(), // High → RequireApproval
        );

        // Onaylayan callback → çağrı çalışır.
        let ctx = context(
            policy.clone(),
            Arc::new(CallbackBased::new(|_req: ApprovalRequest| async {
                ApprovalVerdict::Approved
            })),
        );
        let out = gated_tool_call(&plugin, &ctx, "heavy", serde_json::json!({})).await;
        assert!(out.is_success());

        // Onaylayamayan callback → Denied.
        let ctx = context(
            policy,
            Arc::new(CallbackBased::new(|req: ApprovalRequest| async move {
                ApprovalVerdict::Denied {
                    reason: format!("{} riskli", req.risk_class as u8),
                }
            })),
        );
        let out = gated_tool_call(&plugin, &ctx, "heavy", serde_json::json!({})).await;
        match out {
            ToolOutput::Denied(reason) => assert!(reason.contains("onay reddedildi")),
            other => panic!("Denied bekleniyordu, geldi: {other:?}"),
        }
    }

    #[tokio::test]
    async fn deny_all_handler_blocks_high_risk_calls() {
        let plugin = echo_plugin::EchoPlugin::with_manifest(manifest("p", &["heavy"], true));
        let policy = PolicyEngine::new(
            hermes_security::FsAllowlist::default(),
            NetworkEgress::deny_all(),
            hermes_security::ExecutionPolicy::new(),
        );
        let ctx = context(policy, Arc::new(DenyAll));
        let out = gated_tool_call(&plugin, &ctx, "heavy", serde_json::json!({})).await;
        assert!(matches!(out, ToolOutput::Denied(_)));
    }

    #[tokio::test]
    async fn call_rate_limit_becomes_err_output() {
        let plugin = echo_plugin::EchoPlugin::with_manifest(manifest("p", &["echo"], false));
        let quotas = ResourceQuotas {
            max_calls_per_min: 1,
            ..ResourceQuotas::default()
        };
        let ctx = PluginContext::new(
            "test-plugin",
            "agent-1",
            Arc::new(permissive_engine()),
            Arc::new(quotas),
            Arc::new(AutoApprove),
        );

        assert!(
            gated_tool_call(&plugin, &ctx, "echo", serde_json::json!({}))
                .await
                .is_success()
        );
        let second = gated_tool_call(&plugin, &ctx, "echo", serde_json::json!({})).await;
        match second {
            ToolOutput::Err(reason) => assert!(reason.contains("kota aşıldı")),
            other => panic!("Err bekleniyordu, geldi: {other:?}"),
        }
    }

    #[tokio::test]
    async fn output_quota_becomes_err_output() {
        let big = "x".repeat(4_000);
        let plugin = echo_plugin::EchoPlugin::with_manifest(manifest("p", &["echo"], false))
            .with_fixed_output(ToolOutput::ok_json(serde_json::json!({ "blob": big })));
        let quotas = ResourceQuotas {
            max_output_bytes: 1_000,
            ..ResourceQuotas::default()
        };
        let ctx = PluginContext::new(
            "test-plugin",
            "agent-1",
            Arc::new(permissive_engine()),
            Arc::new(quotas),
            Arc::new(AutoApprove),
        );
        let out = gated_tool_call(&plugin, &ctx, "echo", serde_json::json!({})).await;
        match out {
            ToolOutput::Err(reason) => assert!(reason.contains("kota aşıldı")),
            other => panic!("Err bekleniyordu, geldi: {other:?}"),
        }
    }

    #[tokio::test]
    async fn permission_risk_derives_from_manifest() {
        let networked = echo_plugin::EchoPlugin::with_manifest(manifest("p1", &[], true));
        assert_eq!(networked.permission_risk(), RiskClass::High);

        let fs_only =
            echo_plugin::EchoPlugin::with_manifest(manifest("p2", &[], /* network */ false));
        // filesystem = false olan manifest → Low.
        assert_eq!(fs_only.permission_risk(), RiskClass::Low);
    }

    #[tokio::test]
    async fn approval_request_carries_masked_summary() {
        let secret = "sk-abcdefghijklmnop1234";
        let plugin = echo_plugin::EchoPlugin::with_manifest(manifest("p", &["heavy"], true));
        let policy = PolicyEngine::new(
            hermes_security::FsAllowlist::default(),
            NetworkEgress::deny_all(),
            hermes_security::ExecutionPolicy::new(),
        );
        let seen = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&seen);
        let ctx = context(
            policy,
            Arc::new(CallbackBased::new(move |req: ApprovalRequest| {
                let counter = Arc::clone(&counter);
                let secret = secret.to_owned();
                async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    assert!(
                        !req.summary.contains(&secret),
                        "ham sır sızdı: {}",
                        req.summary
                    );
                    ApprovalVerdict::Approved
                }
            })),
        );
        let out =
            gated_tool_call(&plugin, &ctx, "heavy", serde_json::json!({ "key": secret })).await;
        assert!(out.is_success());
        assert_eq!(seen.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn default_lifecycle_hooks_are_noop() {
        let plugin = echo_plugin::EchoPlugin::with_manifest(manifest("p", &[], false));
        let ctx = context(permissive_engine(), Arc::new(AutoApprove));
        plugin.on_init(&ctx).await.unwrap();
        plugin.on_shutdown().await.unwrap();
    }
}
