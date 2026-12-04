//! hermes-storage entegrasyon testleri — geçici DB (tempfile) üzerinde:
//! migration idempotentliği, transcript round-trip, eşzamanlı append
//! seq benzersizliği, WAL dosyası, KV round-trip ve reopen-dayanıklılığı.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use hermes_storage::{
    KvRepo, MessageInput, SessionRepo, Storage, StorageConfig, StorageError, StoredMessage,
};
use serde_json::{Value, json};
use tempfile::TempDir;

/// Verilen dizinde dosya-tabanlı bir storage açar; dizin test sonunda silinir.
fn file_storage(dir: &TempDir, name: &str) -> Storage {
    let config = StorageConfig::new(dir.path().join(name));
    // Açılış dosya IO'su yapar; testlerde bloklayan open_sync makuldur.
    Storage::open_sync(config).expect("storage açılmalı")
}

/// Sözleşme biçiminde örnek mesaj girdisi üretir (hermes_core::Message
/// alan adlarıyla aynı serde şekli; ToolCall.arguments JSON *metnidir*).
fn sample_message(role: &str, text: &str, tool_call_id: Option<&str>) -> MessageInput {
    let mut message = MessageInput::new(role, json!([{ "type": "text", "text": text }]));
    if let Some(call_id) = tool_call_id {
        message.tool_calls = Some(json!([
            { "id": call_id, "name": "read_file", "arguments": "{\"path\":\"src/lib.rs\"}" }
        ]));
        message.tool_call_id = Some(call_id.to_owned());
    }
    message
}

/// Gerçek `hermes_core::Message` köprüsünün (From/TryFrom) çalıştığını
/// kanıtlayan round-trip testi.
#[tokio::test]
async fn core_message_round_trip_via_bridge() {
    use hermes_core::{Message, Role, ToolCall};

    let dir = TempDir::new().unwrap();
    let storage = file_storage(&dir, "core.db");
    let sessions = storage.sessions();

    sessions
        .create_session("sess-core", &json!({}))
        .await
        .unwrap();

    // 1) assistant(tool_calls) mesajı
    let issued = Message::assistant_tool_calls(vec![ToolCall::new(
        "call-1",
        "read_file",
        r#"{"path":"a.txt"}"#,
    )]);
    let seq = sessions
        .append_message("sess-core", &MessageInput::from(&issued))
        .await
        .unwrap();
    assert_eq!(seq, 1);

    // 2) tool-result mesajı (persist-before-execute diziliminin ikinci yarısı)
    let answered = Message::tool_result("call-1", "file content");
    sessions
        .append_message("sess-core", &MessageInput::from(&answered))
        .await
        .unwrap();

    let stored = sessions.load_messages("sess-core", 0).await.unwrap();
    assert_eq!(stored.len(), 2);

    // Kolon projeksiyonları serde karşılıklarıyla dolu.
    assert_eq!(stored[0].role, "assistant");
    assert_eq!(stored[1].role, "tool");
    assert!(stored[0].tool_calls.is_some());
    assert_eq!(stored[1].tool_call_id.as_deref(), Some("call-1"));

    // Geri okuma: Message::try_from(&StoredMessage)
    let back_issued = Message::try_from(&stored[0]).unwrap();
    assert_eq!(back_issued.role, Role::Assistant);
    assert_eq!(back_issued.tool_calls().unwrap()[0].name, "read_file");
    assert!(back_issued.content.is_empty());

    let back_answered = Message::try_from(&stored[1]).unwrap();
    assert_eq!(back_answered.role, Role::Tool);
    assert_eq!(back_answered.tool_call_id.as_deref(), Some("call-1"));
    assert_eq!(back_answered.text(), "file content");

    // Atanan MessageId depoda kalıcı kimlik değildir (seq'dir): geri okumada
    // None gelir — bilinçli V1 kararı.
    assert!(back_issued.id.is_none());
}

fn text_of(message: &StoredMessage) -> String {
    message
        .content
        .as_array()
        .and_then(|blocks| blocks.first())
        .and_then(|block| block.get("text"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

#[tokio::test]
async fn migrations_are_idempotent() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("migrate.db");

    // İlk açılış: V1 uygulanır.
    {
        let _storage = Storage::open_sync(StorageConfig::new(&db_path)).unwrap();
    }
    // İkinci açılış: no-op olmalı (hata yok, sürüm değişmez).
    {
        let _storage = Storage::open_sync(StorageConfig::new(&db_path)).unwrap();
    }
    // Üçüncü açılış + tablolar gerçekten var mı?
    let storage = Storage::open_sync(StorageConfig::new(&db_path)).unwrap();
    let version = user_version(&db_path);
    assert_eq!(version, hermes_storage::migrations::SCHEMA_VERSION);

    // Şema somut: temel tablolar sorgulanabilir.
    storage
        .sessions()
        .create_session("s-schema", &json!({}))
        .await
        .unwrap();
}

#[tokio::test]
async fn session_roundtrip_five_messages() {
    let dir = TempDir::new().unwrap();
    let storage = file_storage(&dir, "roundtrip.db");

    storage
        .sessions()
        .create_session("sess-1", &json!({"title": "demo"}))
        .await
        .unwrap();

    for index in 1..=5 {
        let role = if index % 2 == 1 { "user" } else { "assistant" };
        let tool_call = if index == 3 { Some("call-3") } else { None };
        let seq = storage
            .sessions()
            .append_message(
                "sess-1",
                &sample_message(role, &format!("m{index}"), tool_call),
            )
            .await
            .unwrap();
        assert_eq!(seq, index, "seq 1'den başlayıp artmalı");
    }

    let loaded = storage.sessions().load_messages("sess-1", 0).await.unwrap();
    assert_eq!(loaded.len(), 5);
    let seqs: Vec<i64> = loaded.iter().map(|m| m.seq).collect();
    assert_eq!(seqs, vec![1, 2, 3, 4, 5], "sıralı ve tam");

    assert_eq!(loaded[0].role, "user");
    assert_eq!(text_of(&loaded[0]), "m1");
    assert_eq!(text_of(&loaded[2]), "m3");
    assert_eq!(
        loaded[2].tool_call_id.as_deref(),
        Some("call-3"),
        "tool korelasyon korunmalı"
    );
    assert!(loaded[2].tool_calls.is_some());
    assert!(loaded[1].tool_calls.is_none());
    assert!(loaded[1].tool_call_id.is_none());

    // from_seq dilimi: 3 ve sonrası.
    let tail = storage.sessions().load_messages("sess-1", 3).await.unwrap();
    let tail_seqs: Vec<i64> = tail.iter().map(|m| m.seq).collect();
    assert_eq!(tail_seqs, vec![3, 4, 5]);
}

/// İki eşzamanlı append: seq benzersizliği (multi-thread gerçek paralellik).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_appends_unique_seq() {
    let dir = TempDir::new().unwrap();
    let storage = file_storage(&dir, "concurrent.db");
    storage
        .sessions()
        .create_session("sess-c", &json!({}))
        .await
        .unwrap();

    let repo_a = storage.sessions();
    let repo_b = storage.sessions();
    let message_a = sample_message("user", "a", None);
    let message_b = sample_message("assistant", "b", None);
    let (result_a, result_b) = tokio::join!(
        repo_a.append_message("sess-c", &message_a),
        repo_b.append_message("sess-c", &message_b),
    );

    let seq_a = result_a.unwrap();
    let seq_b = result_b.unwrap();
    assert_ne!(seq_a, seq_b, "seq benzersiz olmalı");
    assert_eq!(seq_a.min(seq_b), 1);
    assert_eq!(seq_a.max(seq_b), 2);

    let loaded = storage.sessions().load_messages("sess-c", 0).await.unwrap();
    assert_eq!(loaded.len(), 2);
    // İlk yazılan (seq=1) hangi metni taşıdıysa onu doğrula.
    let first_text = if seq_a == 1 { "a" } else { "b" };
    assert_eq!(text_of(&loaded[0]), first_text);
    assert_eq!(text_of(&loaded[1]), if seq_a == 1 { "b" } else { "a" });
}

#[tokio::test]
async fn wal_file_is_created() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("wal.db");
    let storage = Storage::open_sync(StorageConfig::new(&db_path)).unwrap();

    storage
        .sessions()
        .create_session("sess-wal", &json!({}))
        .await
        .unwrap();
    storage
        .sessions()
        .append_message("sess-wal", &sample_message("user", "wal", None))
        .await
        .unwrap();

    // WAL modu aktifse -wal yan dosyası yazma anında oluşur.
    let wal_path = wal_companion(&db_path, "-wal");
    assert!(wal_path.exists(), "WAL dosyası yok: {}", wal_path.display());
}

#[tokio::test]
async fn kv_round_trip() {
    let dir = TempDir::new().unwrap();
    let storage = file_storage(&dir, "kv.db");
    let kv = storage.kv();

    assert_eq!(kv.get("checkpoint/latest").await.unwrap(), None);

    kv.set("checkpoint/latest", "turn-42").await.unwrap();
    assert_eq!(
        kv.get("checkpoint/latest").await.unwrap().as_deref(),
        Some("turn-42")
    );

    // Upsert: aynı anahtara ikinci yazma üzerine yazar.
    kv.set("checkpoint/latest", "turn-43").await.unwrap();
    assert_eq!(
        kv.get("checkpoint/latest").await.unwrap().as_deref(),
        Some("turn-43")
    );

    // Önek listesi alfabetik.
    kv.set("checkpoint/older", "turn-7").await.unwrap();
    kv.set(" başka", "değil").await.unwrap();
    let keys = kv.keys("checkpoint/").await.unwrap();
    assert_eq!(keys, vec!["checkpoint/latest", "checkpoint/older"]);

    assert!(kv.delete("checkpoint/older").await.unwrap());
    assert!(!kv.delete("checkpoint/older").await.unwrap());
    assert_eq!(kv.get("checkpoint/older").await.unwrap(), None);
}

#[tokio::test]
async fn data_survives_reopen() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("reopen.db");

    {
        let storage = Storage::open_sync(StorageConfig::new(&db_path)).unwrap();
        storage
            .sessions()
            .create_session("sess-r", &json!({"kind": "persistence"}))
            .await
            .unwrap();
        for index in 1..=5 {
            storage
                .sessions()
                .append_message(
                    "sess-r",
                    &sample_message("user", &format!("r{index}"), None),
                )
                .await
                .unwrap();
        }
        storage.kv().set("state", "kalıcı").await.unwrap();
        // storage düşer (drop) — bağlantı kapanır.
    }

    // Yeniden açılış: veri duruyor.
    let storage = Storage::open_sync(StorageConfig::new(&db_path)).unwrap();
    let loaded = storage.sessions().load_messages("sess-r", 0).await.unwrap();
    assert_eq!(loaded.len(), 5);
    for (index, message) in loaded.iter().enumerate() {
        assert_eq!(message.seq, (index + 1) as i64);
        assert_eq!(text_of(message), format!("r{}", index + 1));
    }

    let sessions = storage.sessions().list_sessions().await.unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, "sess-r");
    assert_eq!(sessions[0].meta, json!({"kind": "persistence"}));

    assert_eq!(
        storage.kv().get("state").await.unwrap().as_deref(),
        Some("kalıcı")
    );
}

#[tokio::test]
async fn append_to_missing_session_is_not_found() {
    let dir = TempDir::new().unwrap();
    let storage = file_storage(&dir, "fk.db");

    let err = storage
        .sessions()
        .append_message("yok", &sample_message("user", "x", None))
        .await
        .unwrap_err();
    assert!(
        matches!(err, StorageError::NotFound(ref what) if what.contains("session")),
        "beklenen NotFound, gelen: {err:?}"
    );
}

/// SQLite `PRAGMA user_version` değerini okumak için çıplak bağlantı.
fn user_version(db_path: &Path) -> i64 {
    let conn = rusqlite::Connection::open(db_path).unwrap();
    conn.query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap()
}

/// Yan dosya adı (WAL/SHM) üretir.
fn wal_companion(db_path: &Path, suffix: &str) -> std::path::PathBuf {
    let mut name = db_path.file_name().unwrap_or_default().to_owned();
    name.push(suffix);
    db_path.with_file_name(name)
}
