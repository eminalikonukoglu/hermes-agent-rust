//! Sıralı tool executor: lookup → doğrulama → politika → onay → çalıştırma
//! → sınırlama/redaction. (docs/05 §6.1 hattının Phase 1 sequential alt
//! kümesi; scheduler'ın DAG kısmı Phase 2'dir.)

use std::time::{Duration, Instant};

use async_trait::async_trait;
use hermes_core::{RiskClass, ToolCall, ToolExecContext, ToolOutput};
use serde_json::Value;
use tokio::time;

use crate::policy::{ApprovalPolicy, ApprovedSet, Decision};
use crate::redaction::redact;
use crate::registry::ToolRegistry;
use crate::validate::validate_input;
use crate::{AUDIT_SUMMARY_CHARS, DEFAULT_TOOL_TIMEOUT, MAX_ERROR_CHARS};

/// Onay istek zarfı. Ham girdi sink'e/Loglara gitmez; maskeli özet taşınır
/// (parity: `args_digest` + maske yapılmış özet, docs/05 §7.4).
#[derive(Debug, Clone)]
pub struct ApprovalRequest {
    /// İsteğin ait olduğu session (kimlik bilinmiyorsa `None`).
    pub session_id: Option<String>,
    /// Onaylanacak tool adı.
    pub tool: String,
    /// Tool'un statik risk sınıfı.
    pub risk_class: RiskClass,
    /// Maskelenmiş, kırpılmış girdi özeti.
    pub input_summary: String,
}

/// Onay verdiği karar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalVerdict {
    /// Onaylandı; çağrı çalışır.
    Approved,
    /// Reddedildi; çağrı `Denied` çıktısıyla sonlanır.
    Denied {
        /// Red nedeni (model-dostu metin).
        reason: String,
    },
}

/// Onay akışının son noktası: CLI prompt, gateway kuyruğu, TUI bildirimi
/// veya otomatik politika (docs/05 §7.4).
#[async_trait]
pub trait ApprovalSink: Send + Sync {
    /// Bloklayan karar noktası; döndüğünde executor devam eder veya ret eder.
    async fn request(&self, request: ApprovalRequest) -> ApprovalVerdict;
}

/// Her isteği onaylayan yerleşik sink (test/otomatik mod).
#[derive(Debug, Clone, Copy, Default)]
pub struct AutoApprove;

#[async_trait]
impl ApprovalSink for AutoApprove {
    async fn request(&self, _request: ApprovalRequest) -> ApprovalVerdict {
        ApprovalVerdict::Approved
    }
}

/// Her isteği reddeden yerleşik sink (güvenli varsayılan).
#[derive(Debug, Clone, Copy, Default)]
pub struct DenyAll;

#[async_trait]
impl ApprovalSink for DenyAll {
    async fn request(&self, _request: ApprovalRequest) -> ApprovalVerdict {
        ApprovalVerdict::Denied {
            reason: "onay akışı reddetti".to_owned(),
        }
    }
}

/// Tek bir tool çağrısının uçtan uca sonucu.
///
/// Çekirdek [`ToolOutput`]'ta truncate varyantı olmadığından kırpılma
/// bilgisi bu katmanda taşınır: [`ExecOutcome::text`] model-dostu metindir
/// (redacted + gerektiğinde head/tail truncate), [`ExecOutcome::truncated`]
/// ve [`ExecOutcome::omitted_bytes`] kırpılma metadata'sıdır.
#[derive(Debug, Clone)]
pub struct ExecOutcome {
    /// Çağrılan tool adı.
    pub tool: String,
    /// Ham girdi (audit/redaction katmanları için saklanır).
    pub input: Value,
    /// Kapı kararı. Politika öncesi arızalar (bilinmeyen tool, doğrulama)
    /// da `Deny` olarak raporlanır; neden alanı aşamayı belirtir.
    pub decision: Decision,
    /// Redaction'dan geçmiş yapısal çıktı (ret dahil).
    pub output: ToolOutput,
    /// Model-dostu metin görünümü (redacted; gerektiğinde truncate edilmiş).
    pub text: String,
    /// `text` `max_result_chars` sınırına takıldıysa true.
    pub truncated: bool,
    /// Truncate ile atlanan bayt sayısı (truncate yoksa 0).
    pub omitted_bytes: u64,
    /// Uçtan uca süre (onay beklemesi dahil).
    pub duration: Duration,
}

/// Tek bir tool çağrısını çalıştırır.
///
/// Akış: registry lookup → şema-lite doğrulama → politika kararı →
/// (RequireApproval ise onay sink'i) → timeout + cancellation → ToolOutput →
/// redaction + `max_result_chars` truncation.
///
/// Tool-düzeyi arızalar `Err` değil `ToolOutput::Err`/`Denied`/`Skipped`
/// çıktısı olarak döner (model dostu gövde); yalnızca beklenmedik iç arızalar
/// `Err` yayar.
pub async fn execute_call(
    registry: &ToolRegistry,
    policy: &ApprovalPolicy,
    approved: &ApprovedSet,
    approver: &dyn ApprovalSink,
    name: &str,
    input: Value,
    ctx: ToolExecContext,
) -> anyhow::Result<ExecOutcome> {
    let started = Instant::now();

    // 1) Lookup.
    let Some(tool) = registry.get(name) else {
        return Ok(rejected_outcome(
            started,
            name,
            input,
            Decision::Deny {
                reason: format!("bilinmeyen tool: '{name}'"),
            },
            format!("bilinmeyen tool: '{name}'"),
        ));
    };

    // 2) Şema-lite doğrulama.
    let def = tool.definition();
    if let Err(err) = validate_input(&def.parameters, &input) {
        return Ok(rejected_outcome(
            started,
            name,
            input,
            Decision::Deny {
                reason: format!("doğrulama hatası: {err}"),
            },
            format!("doğrulama hatası: {err}"),
        ));
    }

    // 3) Politika kararı.
    let decision = policy.decide(def, &input, approved);
    if let Decision::Deny { reason } = &decision {
        return Ok(rejected_outcome(
            started,
            name,
            input,
            decision.clone(),
            reason.clone(),
        ));
    }

    // 4) Onay akışı (politika onay setini bilir; sink yalnızca yeni onaylar için çağrılır).
    if decision == Decision::RequireApproval {
        let request = ApprovalRequest {
            session_id: ctx.session_id.clone(),
            tool: def.name.clone(),
            risk_class: def.risk,
            input_summary: summarize(&input),
        };
        match approver.request(request).await {
            ApprovalVerdict::Approved => {}
            ApprovalVerdict::Denied { reason } => {
                let reject_reason = format!("onay reddedildi: {reason}");
                return Ok(rejected_outcome(
                    started,
                    name,
                    input,
                    decision,
                    reject_reason,
                ));
            }
        }
    }

    // 5) Çalıştırma: timeout + cancellation yarışı.
    let budget = effective_budget(def.default_timeout, &ctx);
    let call = ToolCall::new(
        ctx.call_id.clone().unwrap_or_default(),
        name,
        input.to_string(),
    );
    let execution = tool.call(&call, &ctx);
    let cancelled = ctx.cancellation.clone();
    let raced = async {
        tokio::select! {
            () = cancelled.cancelled() => None,
            result = execution => Some(result),
        }
    };
    let raw = match time::timeout(budget, raced).await {
        Err(_elapsed) => ToolOutput::Err(format!(
            "zaman aşımı: tool {def_timeout:.0?} içinde tamamlanmadı",
            def_timeout = def.default_timeout.unwrap_or(DEFAULT_TOOL_TIMEOUT)
        )),
        Ok(None) => ToolOutput::Skipped("çalıştırma iptal edildi".to_owned()),
        Ok(Some(result)) => match result {
            Ok(output) => output,
            Err(err) => ToolOutput::Err(cap_error_text(&err.to_string())),
        },
    };

    // 6) Redaction (önce) + karakter sınırı (sonra) — executor'ın zorunlu son filtresi.
    let limited = limit_output(raw, def.max_result_chars);

    tracing::info!(
        tool = %name,
        session = ?ctx.session_id,
        decision = decision_name(&decision),
        truncated = limited.truncated,
        duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        "tool çağrısı tamamlandı"
    );

    Ok(ExecOutcome {
        tool: name.to_owned(),
        input,
        decision,
        output: limited.output,
        text: limited.text,
        truncated: limited.truncated,
        omitted_bytes: limited.omitted_bytes,
        duration: started.elapsed(),
    })
}

/// Politikadaki timeout ile çağrı deadline'ının kesişimi.
///
/// Tanım `default_timeout: None` bildiriyorsa [`DEFAULT_TOOL_TIMEOUT`]
/// kullanılır; `ctx.deadline` her zaman daha sıkı olan tarafı kazanır.
fn effective_budget(tool_timeout: Option<Duration>, ctx: &ToolExecContext) -> Duration {
    let tool_timeout = tool_timeout.unwrap_or(DEFAULT_TOOL_TIMEOUT);
    match ctx.deadline {
        Some(deadline) => deadline
            .saturating_duration_since(Instant::now())
            .min(tool_timeout),
        None => tool_timeout,
    }
}

/// Politika öncesi/akış reddi için hazır `ExecOutcome`.
fn rejected_outcome(
    started: Instant,
    name: &str,
    input: Value,
    decision: Decision,
    reason: String,
) -> ExecOutcome {
    let reason = cap_error_text(&redact(&reason));
    ExecOutcome {
        tool: name.to_owned(),
        input,
        decision,
        output: ToolOutput::Denied(reason.clone()),
        text: reason,
        truncated: false,
        omitted_bytes: 0,
        duration: started.elapsed(),
    }
}

/// Girdinin maskeli, kırpılmış özeti (audit ve onay istekleri için).
pub fn summarize(input: &Value) -> String {
    let raw = serde_json::to_string(input).unwrap_or_else(|_| "<serileştirilemedi>".to_owned());
    let masked = redact(&raw);
    truncate_chars(&masked, AUDIT_SUMMARY_CHARS)
}

/// Metni ilk `max_chars` karakterde keser (UTF-8 güvenli).
fn truncate_chars(text: &str, max_chars: usize) -> String {
    head_slice(text, max_chars)
}

/// Baş/kuyruk truncate: %40 baş, %60 kuyruk, tek marker; UTF-8 güvenli
/// (karakter tabanlı). Dönen ikinci değer atlanan bayt sayısıdır.
pub fn truncate_head_tail(text: &str, max_chars: usize) -> (String, u64) {
    let total_chars = char_len(text);
    if total_chars <= max_chars {
        return (text.to_owned(), 0);
    }

    let marker = format!("\n…[{} karakter atlandı]…\n", total_chars - max_chars);
    let usable = max_chars.saturating_sub(char_len(&marker)).max(1);
    let head_chars = usable * 40 / 100;
    let tail_chars = usable - head_chars;

    let head = head_slice(text, head_chars);
    let tail = tail_slice(text, tail_chars);

    let kept = format!("{head}{marker}{tail}");
    let omitted_bytes = u64::try_from(text.len().saturating_sub(kept.len())).unwrap_or(u64::MAX);
    (kept, omitted_bytes)
}

/// `Ok` gövdesinin model-dostu metin görünümü: düz string değeri olduğu
/// gibi, diğer değerler kompakt JSON olarak render edilir.
fn render_ok_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => serde_json::to_string(other).unwrap_or_else(|_| "<serileştirilemedi>".to_owned()),
    }
}

/// Çıktıyı sınırlar: redaction → metin render → truncate sınıflaması.
///
/// Çekirdek `ToolOutput`'ta `Inline`/`Truncated` varyantları yoktur; metin
/// burada üretilir ve kırpılma metadata'sı [`LimitedOutput`] ile yukarı
/// taşınır (parity: `tools/results.py` baş/kuyruk kuralı).
pub fn limit_output(output: ToolOutput, max_chars: usize) -> LimitedOutput {
    match output {
        ToolOutput::Ok(value) => {
            let text = redact(&render_ok_text(&value));
            if char_len(&text) <= max_chars {
                LimitedOutput {
                    output: ToolOutput::Ok(value),
                    text,
                    truncated: false,
                    omitted_bytes: 0,
                }
            } else {
                let (kept, omitted) = truncate_head_tail(&text, max_chars);
                LimitedOutput {
                    output: ToolOutput::Ok(value),
                    text: kept,
                    truncated: true,
                    omitted_bytes: omitted,
                }
            }
        }
        ToolOutput::Err(reason) => {
            let text = cap_error_text(&redact(&reason));
            LimitedOutput {
                output: ToolOutput::Err(text.clone()),
                text,
                truncated: false,
                omitted_bytes: 0,
            }
        }
        ToolOutput::Skipped(reason) => {
            let text = cap_error_text(&redact(&reason));
            LimitedOutput {
                output: ToolOutput::Skipped(text.clone()),
                text,
                truncated: false,
                omitted_bytes: 0,
            }
        }
        ToolOutput::Denied(reason) => {
            let text = cap_error_text(&redact(&reason));
            LimitedOutput {
                output: ToolOutput::Denied(text.clone()),
                text,
                truncated: false,
                omitted_bytes: 0,
            }
        }
    }
}

/// [`limit_output`]'un sonucu: yapısal çıktı + model-dostu metin + truncate
/// metadata'sı.
#[derive(Debug, Clone)]
pub struct LimitedOutput {
    /// Redaction'dan geçmiş yapısal çıktı.
    pub output: ToolOutput,
    /// Model-dostu metin (redacted; gerektiğinde truncate edilmiş).
    pub text: String,
    /// Metin `max_chars` sınırına takıldıysa true.
    pub truncated: bool,
    /// Truncate ile atlanan bayt sayısı (truncate yoksa 0).
    pub omitted_bytes: u64,
}

fn head_slice(text: &str, chars: usize) -> String {
    match text.char_indices().nth(chars) {
        Some((byte_idx, _)) => text[..byte_idx].to_owned(),
        None => text.to_owned(),
    }
}

fn tail_slice(text: &str, chars: usize) -> String {
    let total = char_len(text);
    if total <= chars {
        return text.to_owned();
    }
    let skip = total - chars;
    match text.char_indices().nth(skip) {
        Some((byte_idx, _)) => text[byte_idx..].to_owned(),
        None => text.to_owned(),
    }
}

fn char_len(text: &str) -> usize {
    text.chars().count()
}

/// Hata gövdesini model-dostu üste sınırla (parity: `_MAX_TOOL_ERROR_CHARS`).
fn cap_error_text(text: &str) -> String {
    if char_len(text) <= MAX_ERROR_CHARS {
        text.to_owned()
    } else {
        let mut cut = head_slice(text, MAX_ERROR_CHARS);
        cut.push('…');
        cut
    }
}

fn decision_name(decision: &Decision) -> &'static str {
    match decision {
        Decision::Allow => "allow",
        Decision::RequireApproval => "require_approval",
        Decision::Deny { .. } => "deny",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::must;
    use hermes_core::{Tool, ToolCategory, ToolDefinition};
    use serde_json::json;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Yorumlanabilir davranışlı sahte tool.
    struct FakeTool {
        def: ToolDefinition,
        /// Çağrıda dönecek çıktı.
        output: Option<ToolOutput>,
        /// Varsa çağrı sırasında uyuma süresi.
        sleep: Option<Duration>,
        /// Varsa çağrıda tetiklenecek iptal.
        cancel_after: Option<Duration>,
        executed: Arc<AtomicBool>,
    }

    impl FakeTool {
        fn echo(name: &str, max_chars: usize) -> Self {
            Self {
                def: ToolDefinition {
                    name: name.to_owned(),
                    description: "fake".to_owned(),
                    parameters: json!({"type": "object"}),
                    category: ToolCategory::System,
                    risk: RiskClass::ReadOnly,
                    read_only: true,
                    max_result_chars: max_chars,
                    default_timeout: Some(Duration::from_secs(5)),
                },
                output: None,
                sleep: None,
                cancel_after: None,
                executed: Arc::new(AtomicBool::new(false)),
            }
        }

        fn with_output(mut self, output: ToolOutput) -> Self {
            self.output = Some(output);
            self
        }

        fn with_timeout(mut self, timeout: Duration) -> Self {
            self.def.default_timeout = Some(timeout);
            self
        }

        fn with_risk(mut self, risk: RiskClass, read_only: bool) -> Self {
            self.def.risk = risk;
            self.def.read_only = read_only;
            self
        }

        fn with_schema(mut self, schema: Value) -> Self {
            self.def.parameters = schema;
            self
        }

        fn with_cancel_after(mut self, delay: Duration) -> Self {
            self.cancel_after = Some(delay);
            self
        }

        fn with_sleep(mut self, delay: Duration) -> Self {
            self.sleep = Some(delay);
            self
        }
    }

    #[async_trait]
    impl Tool for FakeTool {
        fn definition(&self) -> &ToolDefinition {
            &self.def
        }

        async fn call(&self, call: &ToolCall, ctx: &ToolExecContext) -> anyhow::Result<ToolOutput> {
            self.executed.store(true, Ordering::SeqCst);
            if let Some(delay) = self.sleep {
                time::sleep(delay).await;
            }
            if let Some(delay) = self.cancel_after {
                // İptali çağrının ortasında tetikleyen sahne.
                let token = ctx.cancellation.clone();
                tokio::spawn(async move {
                    time::sleep(delay).await;
                    token.cancel();
                });
                time::sleep(Duration::from_secs(30)).await;
            }
            Ok(self
                .output
                .clone()
                .unwrap_or_else(|| ToolOutput::ok_json(json!(format!("echo:{}", call.arguments)))))
        }
    }

    /// Davranışı kapanışta kaydeden sink.
    struct RecordingSink {
        verdict: ApprovalVerdict,
        requests: std::sync::Mutex<Vec<ApprovalRequest>>,
    }

    impl RecordingSink {
        fn approving() -> Self {
            Self {
                verdict: ApprovalVerdict::Approved,
                requests: std::sync::Mutex::new(Vec::new()),
            }
        }

        fn denying() -> Self {
            Self {
                verdict: ApprovalVerdict::Denied {
                    reason: "kullanıcı hayır dedi".to_owned(),
                },
                requests: std::sync::Mutex::new(Vec::new()),
            }
        }

        fn request_count(&self) -> usize {
            self.requests.lock().map(|g| g.len()).unwrap_or(0)
        }
    }

    #[async_trait]
    impl ApprovalSink for RecordingSink {
        async fn request(&self, request: ApprovalRequest) -> ApprovalVerdict {
            if let Ok(mut guard) = self.requests.lock() {
                guard.push(request);
            }
            self.verdict.clone()
        }
    }

    fn ctx() -> ToolExecContext {
        ToolExecContext {
            session_id: Some("sess_test".to_owned()),
            ..ToolExecContext::default()
        }
    }

    fn denied_reason(outcome: &ExecOutcome) -> String {
        match &outcome.decision {
            Decision::Deny { reason } => reason.clone(),
            other => panic!("Deny bekleniyordu, geldi: {other:?}"),
        }
    }

    #[tokio::test]
    async fn unknown_tool_is_rejected_as_deny() {
        let registry = ToolRegistry::new();
        let outcome = must(
            execute_call(
                &registry,
                &ApprovalPolicy::new(),
                &ApprovedSet::new(),
                &AutoApprove,
                "yok_öylesine",
                json!({}),
                ctx(),
            )
            .await,
        );
        assert!(denied_reason(&outcome).contains("bilinmeyen tool"));
        match outcome.output {
            ToolOutput::Denied(_) => {}
            other => panic!("Denied bekleniyordu, geldi: {other:?}"),
        }
    }

    #[tokio::test]
    async fn validation_failure_rejects_before_execution() {
        let registry = ToolRegistry::new();
        let tool = Arc::new(FakeTool::echo("v", 100).with_schema(json!({
            "type": "object",
            "properties": {"path": {"type": "string"}},
            "required": ["path"]
        })));
        must(registry.register(tool.clone()));

        let outcome = must(
            execute_call(
                &registry,
                &ApprovalPolicy::new(),
                &ApprovedSet::new(),
                &AutoApprove,
                "v",
                json!({"path": 42}),
                ctx(),
            )
            .await,
        );
        assert!(denied_reason(&outcome).contains("doğrulama hatası"));
        assert!(!tool.executed.load(Ordering::SeqCst), "tool çalışmamalıydı");
    }

    #[tokio::test]
    async fn allow_flow_executes_tool() {
        let registry = ToolRegistry::new();
        let tool = Arc::new(FakeTool::echo("echo", 1000));
        must(registry.register(tool));

        let outcome = must(
            execute_call(
                &registry,
                &ApprovalPolicy::new(),
                &ApprovedSet::new(),
                &AutoApprove,
                "echo",
                json!({"k": 1}),
                ctx(),
            )
            .await,
        );
        assert_eq!(outcome.decision, Decision::Allow);
        assert_eq!(outcome.text, r#"echo:{"k":1}"#);
        assert!(matches!(outcome.output, ToolOutput::Ok(_)));
        assert!(!outcome.truncated);
        assert!(outcome.duration >= Duration::ZERO);
    }

    #[tokio::test]
    async fn require_approval_asks_sink_and_respects_verdict() {
        let registry = ToolRegistry::new();
        let tool = Arc::new(FakeTool::echo("terminalish", 1000).with_risk(RiskClass::High, false));
        must(registry.register(tool.clone()));

        // Onay veren sink → çalışır.
        let approving = RecordingSink::approving();
        let outcome = must(
            execute_call(
                &registry,
                &ApprovalPolicy::new(),
                &ApprovedSet::new(),
                &approving,
                "terminalish",
                json!({"cmd": "ls"}),
                ctx(),
            )
            .await,
        );
        assert_eq!(outcome.decision, Decision::RequireApproval);
        assert_eq!(approving.request_count(), 1);
        assert!(tool.executed.load(Ordering::SeqCst));

        // Onay vermeyen sink → Denied.
        let denying = RecordingSink::denying();
        let outcome = must(
            execute_call(
                &registry,
                &ApprovalPolicy::new(),
                &ApprovedSet::new(),
                &denying,
                "terminalish",
                json!({"cmd": "ls"}),
                ctx(),
            )
            .await,
        );
        match outcome.output {
            ToolOutput::Denied(reason) => assert!(reason.contains("onay reddedildi")),
            other => panic!("Denied bekleniyordu, geldi: {other:?}"),
        }
        assert_eq!(denying.request_count(), 1);
    }

    #[tokio::test]
    async fn approved_set_bypasses_sink() {
        let registry = ToolRegistry::new();
        let tool = Arc::new(FakeTool::echo("known", 1000).with_risk(RiskClass::High, false));
        must(registry.register(tool));

        let mut approved = ApprovedSet::new();
        approved.approve_session("known");
        let sink = RecordingSink::approving();
        let outcome = must(
            execute_call(
                &registry,
                &ApprovalPolicy::new(),
                &approved,
                &sink,
                "known",
                json!({}),
                ctx(),
            )
            .await,
        );
        assert_eq!(outcome.decision, Decision::Allow);
        assert_eq!(
            sink.request_count(),
            0,
            "onay setindeyken sink çağrılmamalı"
        );
    }

    #[tokio::test]
    async fn policy_deny_short_circuits() {
        let registry = ToolRegistry::new();
        let tool = Arc::new(FakeTool::echo("blocked", 1000));
        must(registry.register(tool.clone()));

        let mut policy = ApprovalPolicy::new();
        policy.deny_tool("blocked", "yasaklı");
        let outcome = must(
            execute_call(
                &registry,
                &policy,
                &ApprovedSet::new(),
                &AutoApprove,
                "blocked",
                json!({}),
                ctx(),
            )
            .await,
        );
        assert_eq!(
            outcome.decision,
            Decision::Deny {
                reason: "yasaklı".to_owned()
            }
        );
        match outcome.output {
            ToolOutput::Denied(reason) => assert!(reason.contains("yasaklı")),
            other => panic!("Denied bekleniyordu, geldi: {other:?}"),
        }
        assert!(!tool.executed.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn tool_timeout_becomes_err_output() {
        let registry = ToolRegistry::new();
        let tool = Arc::new(
            FakeTool::echo("slow", 1000)
                .with_timeout(Duration::from_millis(80))
                .with_sleep(Duration::from_millis(400)),
        );
        must(registry.register(tool));

        let outcome = must(
            execute_call(
                &registry,
                &ApprovalPolicy::new(),
                &ApprovedSet::new(),
                &AutoApprove,
                "slow",
                json!({}),
                ctx(),
            )
            .await,
        );
        match outcome.output {
            ToolOutput::Err(reason) => assert!(reason.contains("zaman aşımı")),
            other => panic!("Err bekleniyordu, geldi: {other:?}"),
        }
        assert!(outcome.duration >= Duration::from_millis(80));
    }

    #[tokio::test]
    async fn ctx_deadline_overrides_tool_timeout() {
        let registry = ToolRegistry::new();
        // Tool'un kendi timeout'u uzun; ctx.deadline kısa.
        let tool = Arc::new(
            FakeTool::echo("slowish", 1000)
                .with_timeout(Duration::from_secs(10))
                .with_sleep(Duration::from_millis(500)),
        );
        must(registry.register(tool));

        let mut context = ctx();
        context.deadline = Some(Instant::now() + Duration::from_millis(100));
        let outcome = must(
            execute_call(
                &registry,
                &ApprovalPolicy::new(),
                &ApprovedSet::new(),
                &AutoApprove,
                "slowish",
                json!({}),
                context,
            )
            .await,
        );
        match outcome.output {
            ToolOutput::Err(reason) => assert!(reason.contains("zaman aşımı")),
            other => panic!("Err bekleniyordu, geldi: {other:?}"),
        }
    }

    #[tokio::test]
    async fn cancellation_short_circuits_execution() {
        let registry = ToolRegistry::new();
        let tool = Arc::new(
            FakeTool::echo("cancellable", 1000).with_cancel_after(Duration::from_millis(60)),
        );
        must(registry.register(tool));

        let outcome = must(
            execute_call(
                &registry,
                &ApprovalPolicy::new(),
                &ApprovedSet::new(),
                &AutoApprove,
                "cancellable",
                json!({}),
                ctx(),
            )
            .await,
        );
        match outcome.output {
            ToolOutput::Skipped(reason) => assert!(reason.contains("iptal")),
            other => panic!("Skipped bekleniyordu, geldi: {other:?}"),
        }
    }

    #[tokio::test]
    async fn oversized_output_is_truncated_with_omitted_bytes() {
        let registry = ToolRegistry::new();
        let big = "a".repeat(1_000);
        let tool = Arc::new(
            FakeTool::echo("big", 100).with_output(ToolOutput::ok_json(json!({
                "body": big
            }))),
        );
        must(registry.register(tool));

        let outcome = must(
            execute_call(
                &registry,
                &ApprovalPolicy::new(),
                &ApprovedSet::new(),
                &AutoApprove,
                "big",
                json!({}),
                ctx(),
            )
            .await,
        );
        assert!(outcome.truncated, "çıktı truncate edilmeliydi");
        assert!(outcome.text.contains("karakter atlandı"));
        assert!(outcome.text.chars().count() <= 100);
        assert!(outcome.omitted_bytes > 0);
        assert!(outcome.omitted_bytes < 1_100);
    }

    #[tokio::test]
    async fn output_redaction_is_mandatory_final_filter() {
        let registry = ToolRegistry::new();
        let secret = "sk-proj-abcdef1234567890abcdef12";
        let tool = Arc::new(
            FakeTool::echo("leaky", 1000)
                .with_output(ToolOutput::ok_text(format!("anahtar {secret} sızdı"))),
        );
        must(registry.register(tool));

        let outcome = must(
            execute_call(
                &registry,
                &ApprovalPolicy::new(),
                &ApprovedSet::new(),
                &AutoApprove,
                "leaky",
                json!({}),
                ctx(),
            )
            .await,
        );
        assert!(outcome.text.contains(crate::redaction::MASK));
        assert!(!outcome.text.contains(secret));
    }

    #[tokio::test]
    async fn tool_error_maps_to_err_output() {
        struct BrokenTool {
            def: ToolDefinition,
        }

        impl BrokenTool {
            fn new() -> Self {
                Self {
                    def: ToolDefinition {
                        name: "broken".to_owned(),
                        description: "patlar".to_owned(),
                        parameters: json!({"type": "object"}),
                        category: ToolCategory::System,
                        risk: RiskClass::ReadOnly,
                        read_only: true,
                        max_result_chars: 100,
                        default_timeout: Some(Duration::from_secs(5)),
                    },
                }
            }
        }

        #[async_trait]
        impl Tool for BrokenTool {
            fn definition(&self) -> &ToolDefinition {
                &self.def
            }

            async fn call(
                &self,
                _call: &ToolCall,
                _ctx: &ToolExecContext,
            ) -> anyhow::Result<ToolOutput> {
                Err(anyhow::anyhow!("arka plan çöktü"))
            }
        }

        let registry = ToolRegistry::new();
        must(registry.register(Arc::new(BrokenTool::new())));
        let outcome = must(
            execute_call(
                &registry,
                &ApprovalPolicy::new(),
                &ApprovedSet::new(),
                &AutoApprove,
                "broken",
                json!({}),
                ctx(),
            )
            .await,
        );
        match outcome.output {
            ToolOutput::Err(reason) => assert!(reason.contains("arka plan çöktü")),
            other => panic!("Err bekleniyordu, geldi: {other:?}"),
        }
    }

    #[test]
    fn truncate_head_tail_keeps_head_and_tail() {
        let text = "x".repeat(300);
        let (kept, omitted) = truncate_head_tail(&text, 100);
        assert!(kept.contains("karakter atlandı"));
        assert!(kept.chars().count() <= 100);
        assert_eq!(omitted, u64::try_from(text.len() - kept.len()).unwrap_or(0));

        // UTF-8 güvenliği: çok baytlı karakterlerin ortasında bölme yok.
        let unicode: String = "ğşçöü".repeat(100);
        let (kept, _) = truncate_head_tail(&unicode, 50);
        assert!(kept.contains('ğ'));
        // Kırpılmış metin her zaman geçerli UTF-8 olmalı (String zaten garanti).
        assert!(kept.chars().count() <= 50);

        // Sınır altı: truncate yok.
        let (kept, omitted) = truncate_head_tail("kısa", 100);
        assert_eq!(kept, "kısa");
        assert_eq!(omitted, 0);
    }

    #[test]
    fn limit_output_renders_plain_strings_directly() {
        let limited = limit_output(ToolOutput::ok_text("düz metin"), 100);
        assert_eq!(limited.text, "düz metin");
        assert!(!limited.truncated);
        assert!(matches!(limited.output, ToolOutput::Ok(_)));

        let structured = limit_output(ToolOutput::ok_json(json!({"a": 1})), 100);
        assert_eq!(structured.text, r#"{"a":1}"#);
    }

    #[test]
    fn summarize_masks_and_limits() {
        let input = json!({"key": "sk-abcdefghij1234567890"});
        let summary = summarize(&input);
        assert!(summary.contains(crate::redaction::MASK));
        assert!(!summary.contains("abcdefghij1234567890"));

        let huge = "z".repeat(10_000);
        let summary = summarize(&json!({"blob": huge}));
        assert!(char_len(&summary) <= AUDIT_SUMMARY_CHARS);
    }

    #[test]
    fn cap_error_text_limits_length() {
        let long = "h".repeat(MAX_ERROR_CHARS + 500);
        let capped = cap_error_text(&long);
        assert!(char_len(&capped) <= MAX_ERROR_CHARS + 1); // +'…'
        assert!(capped.ends_with('…'));
    }
}
