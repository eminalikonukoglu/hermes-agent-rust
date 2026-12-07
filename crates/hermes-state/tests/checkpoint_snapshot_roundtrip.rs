//! Checkpoint kalıcılığı sözleşmesinin state-tarafı doğrulaması.
//!
//! Bu dosya yalnızca **checkpoint ile ilgili YENİ test** barındırır (mevcut
//! hermes-state koduna dokunmaz): [`SessionSnapshot`]'ın checkpoint
//! saklayıcılarının (dosya/SQLite) taşıdığı serde JSON biçimiyle kayıpsız
//! gidiş-dönüşü ve tool-round transcript diziliminin korunması.
//!
//! Runtime tarafındaki gerçek gerçeklemeler: `hermes-runtime::checkpoint`
//! (`FileCheckpointStore`, `SqliteCheckpointStore`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use hermes_core::{Message, Role, ToolCall};
use hermes_state::SessionSnapshot;

/// Tool round içeren örnek transcript: user → assistant(tool_calls) → tool.
fn sample_snapshot(session_id: &str) -> SessionSnapshot {
    let mut snapshot = SessionSnapshot::new(session_id);
    snapshot.append_message(Message::user("bildirimi derle"));
    snapshot.append_message(Message::assistant_tool_calls(vec![ToolCall::new(
        "call-1",
        "read_file",
        r#"{"path":"src/lib.rs"}"#,
    )]));
    snapshot.append_message(Message::tool_result("call-1", "dosya içeriği"));
    snapshot.advance_turn();
    snapshot
}

/// Checkpoint saklayıcılarının uyguladığı serde sözleşmesi: JSON'a yazılan
/// snapshot birebir geri yüklenir (alan sırası/rol/metin/tool_call_id dahil).
#[test]
fn snapshot_survives_checkpoint_json_round_trip() {
    let snapshot = sample_snapshot("sess-ckpt-json");

    let json = serde_json::to_string(&snapshot).expect("snapshot serileşmeli");
    let restored: SessionSnapshot = serde_json::from_str(&json).expect("snapshot geri yüklenmeli");

    assert_eq!(restored, snapshot, "JSON gidiş-dönüşü kayıpsız olmalı");
    assert_eq!(restored.session_id, "sess-ckpt-json");
    assert_eq!(restored.messages.len(), 3);
    assert_eq!(restored.turn_count, 1);
    assert_eq!(restored.created_at, snapshot.created_at);
    assert_eq!(restored.updated_at, snapshot.updated_at);
}

/// Persist-before-execute dizilimi checkpoint JSON'unda kalıcıdır:
/// `assistant(tool_calls)` satırındaki çağrı kimliği, `tool` satırının
/// `tool_call_id`'siyle korelasyona girer (docs/03 §7.4).
#[test]
fn tool_round_correlation_survives_serde() {
    let snapshot = sample_snapshot("sess-ckpt-tool");

    let json = serde_json::to_string(&snapshot).expect("snapshot serileşmeli");
    let restored: SessionSnapshot = serde_json::from_str(&json).expect("snapshot geri yüklenmeli");

    let issued = restored
        .messages
        .iter()
        .find(|message| message.role == Role::Assistant)
        .expect("assistant satırı");
    let calls = issued.tool_calls().expect("tool_calls taşınmalı");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].id, "call-1");
    assert_eq!(calls[0].name, "read_file");

    let tool_row = restored
        .messages
        .iter()
        .find(|message| message.role == Role::Tool)
        .expect("tool-result satırı");
    assert_eq!(tool_row.tool_call_id.as_deref(), Some("call-1"));
    assert_eq!(tool_row.text(), "dosya içeriği");
}

/// Boş snapshot ve boş session kimliği de checkpoint sözleşmesine uygundur:
/// boş transcript kayıpsız döner (checkpoint kapalı/boş turn kenar durumu).
#[test]
fn empty_snapshot_round_trip_keeps_fields() {
    let snapshot = SessionSnapshot::new("");

    let json = serde_json::to_string(&snapshot).expect("boş snapshot serileşmeli");
    let restored: SessionSnapshot = serde_json::from_str(&json).expect("geri yüklenmeli");

    assert_eq!(restored, snapshot);
    assert!(restored.messages.is_empty());
    assert_eq!(restored.turn_count, 0);
}
