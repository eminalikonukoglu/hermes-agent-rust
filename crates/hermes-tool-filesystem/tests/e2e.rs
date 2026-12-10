//! Uçtan uca akış testi: filesystem tool'ları hermes-tools executor/policy
//! hattından geçer (docs/05 §6.1 hattının Phase 1 sequential doğrulaması).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use hermes_core::{RiskClass, ToolCall, ToolCategory, ToolExecContext, ToolOutput};
use hermes_tool_filesystem::{FsRoot, TOOL_NAMES, register};
use hermes_tools::{
    ApprovalPolicy, ApprovedSet, AuditEvent, AuditSink, AutoApprove, Decision, DenyAll,
    ExecOutcome, MemoryAuditSink, ToolRegistry, execute_call,
};
use serde_json::json;

/// Entegrasyon testi için benzersiz geçici dizin (drop'ta temizlenir).
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Self {
        let base = std::env::temp_dir();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        for attempt in 0..128u32 {
            let candidate = base.join(format!(
                "hermes-e2e-{}-{nanos}-{attempt}",
                std::process::id()
            ));
            match std::fs::create_dir(&candidate) {
                Ok(()) => return Self { path: candidate },
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("geçici dizin üretilemedi: {err}"),
            }
        }
        panic!("geçici dizin adı üretilemedi");
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn ctx() -> ToolExecContext {
    ToolExecContext {
        session_id: Some("sess_e2e".to_owned()),
        ..ToolExecContext::default()
    }
}

/// `ExecOutcome` çıktısından ret/ariza nedenini okur (Err/Skipped/Denied gövdeleri).
fn failure_reason(outcome: &ExecOutcome) -> String {
    match &outcome.output {
        ToolOutput::Err(reason) | ToolOutput::Skipped(reason) | ToolOutput::Denied(reason) => {
            reason.clone()
        }
        ToolOutput::Ok(_) => panic!("hata çıktısı bekleniyordu, Ok geldi: {:?}", outcome.output),
    }
}

fn setup() -> (ToolRegistry, Arc<FsRoot>, TempDir) {
    let dir = TempDir::new();
    let root = match FsRoot::new(dir.path()) {
        Ok(root) => Arc::new(root),
        Err(err) => panic!("FsRoot kurulamadı: {err:?}"),
    };
    let registry = ToolRegistry::new();
    match register(&registry, root.clone()) {
        Ok(()) => (registry, root, dir),
        Err(err) => panic!("kayıt başarısız: {err:?}"),
    }
}

#[tokio::test]
async fn all_tool_names_are_registered_deterministically() {
    let (registry, _root, _dir) = setup();
    let expected: Vec<String> = TOOL_NAMES.iter().map(|name| (*name).to_owned()).collect();
    assert_eq!(registry.names(), expected);
    let definitions = registry.definitions();
    let names: Vec<String> = definitions.iter().map(|d| d.name.clone()).collect();
    assert_eq!(names, expected);
}

#[tokio::test]
async fn write_then_read_roundtrip_through_executor() {
    let (registry, _root, _dir) = setup();
    let policy = ApprovalPolicy::new();
    let approved = ApprovedSet::new();

    // write_file: Medium + read_only=false → RequireApproval; AutoApprove ile geçer.
    let outcome = match execute_call(
        &registry,
        &policy,
        &approved,
        &AutoApprove,
        "write_file",
        json!({"path": "notes/draft.md", "content": "satır bir\nsatır iki"}),
        ctx(),
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(err) => panic!("write_file akışı hatalı: {err:?}"),
    };
    assert_eq!(outcome.decision, Decision::RequireApproval);
    assert!(outcome.text.contains("notes/draft.md"), "{}", outcome.text);
    assert!(matches!(outcome.output, ToolOutput::Ok(_)));

    // read_file: ReadOnly → Allow.
    let outcome = match execute_call(
        &registry,
        &policy,
        &approved,
        &AutoApprove,
        "read_file",
        json!({"path": "notes/draft.md"}),
        ctx(),
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(err) => panic!("read_file akışı hatalı: {err:?}"),
    };
    assert_eq!(outcome.decision, Decision::Allow);
    match &outcome.output {
        ToolOutput::Ok(value) => {
            assert_eq!(value["content"], "satır bir\nsatır iki");
            assert_eq!(value["path"], "notes/draft.md");
        }
        other => panic!("Ok bekleniyordu, geldi: {other:?}"),
    }
}

#[tokio::test]
async fn write_file_requires_approval_and_deny_rejects() {
    let (registry, _root, _dir) = setup();
    let policy = ApprovalPolicy::new();
    let approved = ApprovedSet::new();

    let outcome = match execute_call(
        &registry,
        &policy,
        &approved,
        &DenyAll,
        "write_file",
        json!({"path": "x.txt", "content": "içerik"}),
        ctx(),
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(err) => panic!("akış hatalı: {err:?}"),
    };
    assert_eq!(outcome.decision, Decision::RequireApproval);
    assert!(failure_reason(&outcome).contains("onay reddedildi"));
}

#[tokio::test]
async fn traversal_attempt_is_denied() {
    let (registry, _root, _dir) = setup();
    let policy = ApprovalPolicy::new();
    let approved = ApprovedSet::new();

    let outcome = match execute_call(
        &registry,
        &policy,
        &approved,
        &AutoApprove,
        "read_file",
        json!({"path": "../../../etc/passwd"}),
        ctx(),
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(err) => panic!("akış hatalı: {err:?}"),
    };
    // Doğrulama geçer, tool çalışır ve yol reddi tool hatası olarak döner.
    assert_eq!(outcome.decision, Decision::Allow);
    let reason = failure_reason(&outcome);
    assert!(
        reason.contains("kök dizin dışına çıkış") || reason.contains("mutlak yol"),
        "{reason}"
    );
}

#[tokio::test]
async fn absolute_path_argument_is_rejected() {
    let (registry, _root, _dir) = setup();
    let outcome = match execute_call(
        &registry,
        &ApprovalPolicy::new(),
        &ApprovedSet::new(),
        &AutoApprove,
        "list_dir",
        // Mutlak yol platform semantiğine göredir: POSIX'te sürücü-harfi
        // mutlaklık taşımaz; her platformda gerçekten mutlak bir örnek kullan.
        json!({"path": if cfg!(windows) { "C:\\Windows" } else { "/etc/passwd" }}),
        ctx(),
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(err) => panic!("akış hatalı: {err:?}"),
    };
    let reason = failure_reason(&outcome);
    assert!(reason.contains("mutlak yol"), "{reason}");
}

#[tokio::test]
async fn oversized_read_is_truncated_by_executor() {
    let (registry, _root, dir) = setup();
    let big = "a".repeat(150_000);
    std::fs::write(dir.path().join("büyük.txt"), &big)
        .unwrap_or_else(|err| panic!("yazılamadı: {err:?}"));

    let outcome = match execute_call(
        &registry,
        &ApprovalPolicy::new(),
        &ApprovedSet::new(),
        &AutoApprove,
        "read_file",
        json!({"path": "büyük.txt"}),
        ctx(),
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(err) => panic!("akış hatalı: {err:?}"),
    };
    // Kırpılma bilgisi ExecOutcome katmanında taşınır (core ToolOutput'ta
    // Truncated varyantı yoktur).
    assert!(outcome.truncated, "executor çıktıyı kırpmalıydı");
    assert!(
        outcome.text.contains("karakter atlandı"),
        "{}",
        outcome.text
    );
    assert!(outcome.text.chars().count() <= 100_000);
    assert!(outcome.omitted_bytes > 0);
    assert!(matches!(outcome.output, ToolOutput::Ok(_)));
}

#[tokio::test]
async fn secrets_in_file_output_are_redacted() {
    let (registry, _root, dir) = setup();
    std::fs::write(
        dir.path().join("secret.txt"),
        "token: sk-abcdef0123456789abcdef\nnormal satır\n",
    )
    .unwrap_or_else(|err| panic!("yazılamadı: {err:?}"));

    let outcome = match execute_call(
        &registry,
        &ApprovalPolicy::new(),
        &ApprovedSet::new(),
        &AutoApprove,
        "read_file",
        json!({"path": "secret.txt"}),
        ctx(),
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(err) => panic!("akış hatalı: {err:?}"),
    };
    assert!(outcome.text.contains("***REDACTED***"), "{}", outcome.text);
    assert!(!outcome.text.contains("sk-abcdef0123456789"));
    assert!(outcome.text.contains("normal satır"));
}

#[tokio::test]
async fn search_finds_and_limits_via_executor() {
    let (registry, _root, dir) = setup();
    std::fs::write(
        dir.path().join("kod.rs"),
        "fn evren() {}\nlet patlamış_mısır = 1;\n",
    )
    .unwrap_or_else(|err| panic!("yazılamadı: {err:?}"));

    let outcome = match execute_call(
        &registry,
        &ApprovalPolicy::new(),
        &ApprovedSet::new(),
        &AutoApprove,
        "search",
        json!({"pattern": "evren"}),
        ctx(),
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(err) => panic!("akış hatalı: {err:?}"),
    };
    assert!(outcome.text.contains("kod.rs:1:"), "{}", outcome.text);
    match &outcome.output {
        ToolOutput::Ok(value) => {
            assert_eq!(value.get("matches"), Some(&json!(1)));
        }
        other => panic!("Ok bekleniyordu, geldi: {other:?}"),
    }

    // Geçersiz regex → tool hatası → Err gövdesi.
    let outcome = match execute_call(
        &registry,
        &ApprovalPolicy::new(),
        &ApprovedSet::new(),
        &AutoApprove,
        "search",
        json!({"pattern": "*bozuk"}),
        ctx(),
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(err) => panic!("akış hatalı: {err:?}"),
    };
    assert!(failure_reason(&outcome).contains("geçersiz regex"));
}

#[tokio::test]
async fn audit_event_flow_records_allow_and_deny() {
    let (registry, _root, dir) = setup();
    let policy = ApprovalPolicy::new();
    let approved = ApprovedSet::new();
    let sink = MemoryAuditSink::new();

    let outcome = match execute_call(
        &registry,
        &policy,
        &approved,
        &AutoApprove,
        "write_file",
        json!({"path": "audit.txt", "content": "selam"}),
        ctx(),
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(err) => panic!("akış hatalı: {err:?}"),
    };
    sink.record(AuditEvent::from_outcome(&outcome, "t_e2e"))
        .await;

    let outcome = match execute_call(
        &registry,
        &policy,
        &approved,
        &DenyAll,
        "write_file",
        json!({"path": "audit.txt", "content": "selam"}),
        ctx(),
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(err) => panic!("akış hatalı: {err:?}"),
    };
    sink.record(AuditEvent::from_outcome(&outcome, "t_e2e"))
        .await;

    let events = sink.events().await;
    assert_eq!(events.len(), 2);
    assert!(events[0].ok);
    assert_eq!(events[0].decision, "require_approval");
    assert!(!events[1].ok);
    assert_eq!(events[1].decision, "require_approval");
    assert_eq!(events[0].tenant, "t_e2e");

    // JSONL sink de gerçek dosyaya yazabilmeli.
    let jsonl_path = dir.path().join("audit.jsonl");
    let jsonl = hermes_tools::JsonlAuditSink::new(&jsonl_path);
    jsonl.record(events[0].clone()).await;
    let content = match std::fs::read_to_string(&jsonl_path) {
        Ok(content) => content,
        Err(err) => panic!("audit dosyası okunamadı: {err:?}"),
    };
    assert_eq!(content.lines().count(), 1);
}

#[tokio::test]
async fn policy_table_over_registry_tools() {
    let (registry, _root, _dir) = setup();
    let mut approved = ApprovedSet::new();
    approved.approve_permanent("edit_file");
    let policy = ApprovalPolicy::new();
    let input = json!({"path": "x", "old": "a", "new": "b"});

    // edit_file: Medium, read_only=false → onaylıyken Allow.
    let def = registry.get("edit_file").map(|t| t.definition().clone());
    let def = match def {
        Some(def) => def,
        None => panic!("edit_file kayıtlı olmalıydı"),
    };
    assert_eq!(policy.decide(&def, &input, &approved), Decision::Allow);

    // read_file: ReadOnly → Allow her zaman.
    let def = match registry.get("read_file").map(|t| t.definition().clone()) {
        Some(def) => def,
        None => panic!("read_file kayıtlı olmalıydı"),
    };
    assert_eq!(
        policy.decide(&def, &input, &ApprovedSet::new()),
        Decision::Allow
    );
    assert_eq!(def.risk, RiskClass::ReadOnly);
}

#[tokio::test]
async fn critical_tool_always_requires_approval() {
    // Registry'de Critical tool yok; sentetik Critical tool ekleyip politika
    // tablosunun "onay seti bile bypass etmez" kuralını registry üzerinden
    // doğruluyoruz.
    struct CriticalStub {
        def: hermes_core::ToolDefinition,
    }

    impl CriticalStub {
        fn new() -> Self {
            Self {
                def: hermes_core::ToolDefinition {
                    name: "critical_probe".to_owned(),
                    description: "test".to_owned(),
                    parameters: json!({"type": "object"}),
                    category: ToolCategory::System,
                    risk: RiskClass::Critical,
                    read_only: false,
                    max_result_chars: 100,
                    default_timeout: Some(Duration::from_secs(1)),
                },
            }
        }
    }

    #[async_trait::async_trait]
    impl hermes_core::Tool for CriticalStub {
        fn definition(&self) -> &hermes_core::ToolDefinition {
            &self.def
        }

        async fn call(
            &self,
            _call: &ToolCall,
            _ctx: &ToolExecContext,
        ) -> anyhow::Result<ToolOutput> {
            Ok(ToolOutput::ok_text("kritik iş"))
        }
    }

    let (registry, _root, _dir) = setup();
    match registry.register(Arc::new(CriticalStub::new())) {
        Ok(()) => {}
        Err(err) => panic!("kayıt başarısız: {err:?}"),
    }
    let mut approved = ApprovedSet::new();
    approved.approve_session("critical_probe");
    approved.approve_permanent("critical_probe");

    let outcome = match execute_call(
        &registry,
        &ApprovalPolicy::new(),
        &approved,
        &AutoApprove,
        "critical_probe",
        json!({}),
        ctx(),
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(err) => panic!("akış hatalı: {err:?}"),
    };
    // Onay seti Critical'ı bypass edemez; sink'e gider (AutoApprove onaylar).
    assert_eq!(outcome.decision, Decision::RequireApproval);
    assert_eq!(outcome.text, "kritik iş");
    assert!(matches!(outcome.output, ToolOutput::Ok(_)));
}
