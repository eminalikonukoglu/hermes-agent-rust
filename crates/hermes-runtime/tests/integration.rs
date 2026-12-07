//! hermes-runtime uçtan uca entegrasyon testleri: mock gateway + mock tool
//! ile TAM turn (docs/03 §11.1 "loop deterministik testi" katmanı). Tüm
//! senaryolar offline ve deterministiktir.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::Arc;

use hermes_core::{CompletionResponse, StopReason, ToolCall};
use hermes_planner::StepKind;
use hermes_runtime::{
    ApprovalMode, CheckpointStore, FileCheckpointStore, MOCK_USAGE, MockModelProvider, MockTool,
    Runtime, RuntimeConfig, RuntimeModelGateway, RuntimeToolRuntime, TurnEvent,
};
use hermes_state::SessionSnapshot;
use hermes_tools::{AutoApprove, DenyAll, ToolRegistry};
use serde_json::json;

/// Benzersiz geçici dizin üretir (test sonunda temizlenmez; temp klasörlüdür).
fn temp_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "hermes-int-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn offline_runtime(root: &std::path::Path) -> Runtime {
    let config = RuntimeConfig {
        checkpoint_dir: Some(root.join("ckpt")),
        ..RuntimeConfig::default()
    };
    Runtime::from_config(config).unwrap()
}

/// Mock gateway + mock tool ile tam tool-round senaryosu.
fn tool_round_runtime(root: &std::path::Path) -> Runtime {
    let registry = ToolRegistry::new();
    registry.register(Arc::new(MockTool::echo())).unwrap();
    registry
        .register(Arc::new(
            MockTool::named("ping", "sabit pong döner").with_output("pong"),
        ))
        .unwrap();

    let gateway = RuntimeModelGateway::from_provider(Arc::new(MockModelProvider::scripted(vec![
        // 1. çağrı: iki paralel tool çağrısı
        CompletionResponse {
            usage: MOCK_USAGE,
            ..CompletionResponse::from_tool_calls(vec![
                ToolCall::from_json("call-1", "echo", &json!({"text": "bir"})).unwrap(),
                ToolCall::from_json("call-2", "ping", &json!({})).unwrap(),
            ])
        },
        // 2. çağrı: final yanıt
        CompletionResponse {
            content: "İki tool çağrısı tamamlandı; görev bitti.".to_owned(),
            stop_reason: StopReason::Stop,
            usage: MOCK_USAGE,
            ..CompletionResponse::default()
        },
    ])));

    let config = RuntimeConfig {
        checkpoint_dir: Some(root.join("ckpt")),
        ..RuntimeConfig::default()
    };
    Runtime::from_parts(
        config,
        gateway,
        RuntimeToolRuntime::new(Arc::new(registry), Arc::new(AutoApprove)),
    )
}

#[tokio::test]
async fn full_turn_with_mock_gateway_and_mock_tool_completes() {
    let root = temp_root("full");
    let runtime = tool_round_runtime(&root);

    let report = runtime
        .run_turn("sess-full", "echo ve ping'i çalıştır, sonra yanıtla")
        .await
        .unwrap();

    // Turn tamamlandı.
    assert!(report.is_completed(), "turn tamamlanmalı: {report:?}");
    assert!(!report.is_failed());

    // Event dizisi: her iki tool başladı ve hatasız bitti.
    let started: Vec<&str> = report
        .events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::ToolCallStarted { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    assert!(started.contains(&"echo"), "echo başlamalıydı: {started:?}");
    assert!(started.contains(&"ping"), "ping başlamalıydı: {started:?}");

    let finished_count = report
        .events
        .iter()
        .filter(|event| {
            matches!(
                event,
                TurnEvent::ToolCallFinished {
                    is_error: false,
                    ..
                }
            )
        })
        .count();
    assert_eq!(finished_count, 2, "iki tool hatasız bitmeliydi");

    // Final yanıt senaryodaki ikinci yanıttır.
    assert_eq!(
        report.final_response,
        "İki tool çağrısı tamamlandı; görev bitti."
    );

    // Plan: prompt numarasız → tek adım fallback.
    assert_eq!(report.plan.as_ref().unwrap().step_count(), 1);
    // Usage: iki model çağrısının toplamı (mock usage × 2).
    assert_eq!(report.usage.input_tokens, 20);
    assert_eq!(report.usage.output_tokens, 16);

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn tool_results_are_persisted_in_checkpoint_transcript() {
    let root = temp_root("persist");
    let runtime = tool_round_runtime(&root);

    let report = runtime.run_turn("sess-persist", "görev").await.unwrap();
    assert!(report.is_completed());

    // Checkpoint'i geri yükle: assistant(tool_calls) → tool* dizilimi
    // transcriptte kalıcı olmalı (persist-before-execute'un gözlemlenebilir yüzü).
    let store = FileCheckpointStore::new(root.join("ckpt"));
    let snapshot: SessionSnapshot = store.load("sess-persist").await.unwrap().unwrap();

    let tool_rows: Vec<&hermes_core::Message> = snapshot
        .messages
        .iter()
        .filter(|message| message.role == hermes_core::Role::Tool)
        .collect();
    assert_eq!(
        tool_rows.len(),
        2,
        "iki tool-result satırı transcriptte olmalı: {snapshot:?}"
    );
    assert_eq!(tool_rows[0].tool_call_id.as_deref(), Some("call-1"));
    assert_eq!(tool_rows[1].tool_call_id.as_deref(), Some("call-2"));
    assert!(
        tool_rows[0].text().contains("echo: "),
        "echo çıktısı metin olmalı"
    );
    assert_eq!(tool_rows[1].text(), "pong");

    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn phase_transition_sequence_follows_state_machine() {
    let root = temp_root("phases");
    let runtime = offline_runtime(&root);

    let report = runtime
        .run_turn("sess-phases", "tek cümlelik görev")
        .await
        .unwrap();

    let phases: Vec<hermes_agent::TurnPhase> = report
        .events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::PhaseChanged { to, .. } => Some(*to),
            _ => None,
        })
        .collect();
    assert_eq!(
        phases,
        vec![
            hermes_agent::TurnPhase::Preparing,
            hermes_agent::TurnPhase::AwaitingModel,
            hermes_agent::TurnPhase::Finalizing,
            hermes_agent::TurnPhase::Completed,
        ]
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn multi_step_plan_waves_follow_dependency_chain() {
    let root = temp_root("waves");
    let runtime = offline_runtime(&root);

    let prompt = "1. Veriyi hazırla\n2. Sonra modeli eğit\n3. Ardından metrikleri doğrula";
    let report = runtime.run_turn("sess-waves", prompt).await.unwrap();

    let plan = report.plan.expect("üç adımlı plan üretilmeli");
    assert_eq!(plan.step_count(), 3);
    assert_eq!(plan.steps[1].kind, StepKind::Action);
    assert_eq!(plan.steps[2].kind, StepKind::Verification);

    // Zincir: her dalga tek adım (1 → 2 → 3).
    assert_eq!(report.dag_waves.len(), 3);
    for wave in &report.dag_waves {
        assert_eq!(wave.len(), 1);
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn checkpoint_can_be_disabled_via_config() {
    let root = temp_root("nocheckpoint");
    let config = RuntimeConfig {
        checkpoint_dir: None,
        ..RuntimeConfig::default()
    };
    let runtime = Runtime::from_config(config).unwrap();

    let report = runtime.run_turn("sess-nockpt", "görev").await.unwrap();
    assert!(report.is_completed());
    assert_eq!(report.checkpoint_error, None);
    assert!(!root.join("ckpt").exists(), "checkpoint dizini oluşmamalı");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn tools_enabled_registers_filesystem_tools() {
    let root = temp_root("fstools");
    let workspace = root.join("calisma");
    let config = RuntimeConfig {
        tools_enabled: true,
        workspace_root: workspace.clone(),
        checkpoint_dir: Some(root.join("ckpt")),
        ..RuntimeConfig::default()
    };
    let runtime = Runtime::from_config(config).unwrap();

    assert_eq!(
        runtime.tool_runtime().tool_names(),
        vec![
            "edit_file".to_owned(),
            "list_dir".to_owned(),
            "read_file".to_owned(),
            "search".to_owned(),
            "write_file".to_owned()
        ]
    );
    assert!(workspace.exists(), "izin kökü oluşturulmalı");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn resume_from_checkpoint_restores_transcript() {
    let root = temp_root("resume");
    let runtime = offline_runtime(&root);
    runtime.run_turn("sess-resume", "ilk görev").await.unwrap();

    // Aynı session id ile checkpoint'i geri yükle ve transcriptte ilk görev
    // metninin korunmasını doğrula (SessionManager SQLite'ı gelene dek
    // CheckpointStore tek kalıcılık yüzeyidir).
    let store = FileCheckpointStore::new(root.join("ckpt"));
    let snapshot = store.load("sess-resume").await.unwrap().unwrap();
    assert!(snapshot
        .messages
        .iter()
        .any(|message| message.role == hermes_core::Role::User && message.text() == "ilk görev"));
    assert_eq!(snapshot.turn_count, 1);
    let _ = std::fs::remove_dir_all(&root);
}

/// Deny onay modu uçtan uca: High riskli tool çağrısı reddedilir, tool
/// gövdesi çalışmaz, model hata sonucunu görür ve turn yine tamamlanır.
#[tokio::test]
async fn deny_approval_mode_rejects_high_risk_tool_end_to_end() {
    let root = temp_root("deny-e2e");
    let registry = ToolRegistry::new();
    registry
        .register(Arc::new(
            MockTool::high_risk("riskli", "yüksek riskli işlem").with_output("ÇALIŞTI"),
        ))
        .unwrap();

    let gateway = RuntimeModelGateway::from_provider(Arc::new(MockModelProvider::scripted(vec![
        CompletionResponse {
            usage: MOCK_USAGE,
            ..CompletionResponse::from_tool_calls(vec![ToolCall::new("call-deny", "riskli", "{}")])
        },
        CompletionResponse {
            content: "Ret bildirildi; görev kapandı.".to_owned(),
            stop_reason: StopReason::Stop,
            usage: MOCK_USAGE,
            ..CompletionResponse::default()
        },
    ])));

    let config = RuntimeConfig {
        checkpoint_dir: Some(root.join("ckpt")),
        approval_mode: ApprovalMode::Deny,
        ..RuntimeConfig::default()
    };
    let runtime = Runtime::from_parts(
        config,
        gateway,
        RuntimeToolRuntime::new(Arc::new(registry), Arc::new(DenyAll)),
    );

    let report = runtime
        .run_turn("sess-deny", "riskli komutu çalıştır")
        .await
        .unwrap();

    let finished_error = report
        .events
        .iter()
        .any(|event| matches!(event, TurnEvent::ToolCallFinished { is_error: true, .. }));
    assert!(
        finished_error,
        "reddedilen tool hata event'i üretmeli: {report:?}"
    );
    let succeeded = report.events.iter().any(|event| {
        matches!(
            event,
            TurnEvent::ToolCallFinished {
                is_error: false,
                ..
            }
        )
    });
    assert!(!succeeded, "hiçbir tool hatasız tamamlanmamalı: {report:?}");
    assert!(report.is_completed());

    // Checkpoint transcriptinde ret metni taşınır (persist-before-execute).
    let store = FileCheckpointStore::new(root.join("ckpt"));
    let snapshot = store.load("sess-deny").await.unwrap().expect("snapshot");
    let tool_row = snapshot
        .messages
        .iter()
        .find(|message| message.role == hermes_core::Role::Tool)
        .expect("tool-result satırı");
    assert!(
        tool_row.text().contains("onay reddedildi"),
        "ret nedeni transcriptte: {}",
        tool_row.text()
    );
    let _ = std::fs::remove_dir_all(&root);
}
