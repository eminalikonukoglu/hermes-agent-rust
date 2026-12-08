//! Crash recovery — yarım-yazma/abort simülasyonu (EKSIKLER G: "transaction
//! ortasında abort → checkpoint/session recovery bütünlüğü").
//!
//! Simülasyon yöntemi (offline, dürüst etiket): **süreç-abort semantiği**.
//! Transaction ortasındaki bağlantı commit'siz bırakılıp düşürülür —
//! SQLite/WAL, sonraki açılışta transaction'ı geri sarar (true power-cut
//! için WAL + `synchronous=NORMAL` dayanıklılığı zaten bağlantı kurulumunda
//! aktiftir; OS-level güç kesintisi testi donanım işidir, burada kapsam
//! dışıdır).
//!
//! Doğrulanan değişmezler:
//! 1. Commit'siz transaction hiçbir iz bırakmaz (satır/updated_at/kv).
//! 2. Yeniden açılış (recovery) tutarlıdır: `integrity_check = ok`,
//!    transcript seq dizisi boşluksuz, checkpoint değeri duruyor.
//! 3. Commit edilmiş veri süreç yeniden başlangıcından sağ çıkar.
//! 4. Recovery sonrası store tam kapasite kullanılabilir (append/liste).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use hermes_storage::{KvRepo as _, MessageInput, SessionRepo as _, Storage, StorageConfig};
use serde_json::json;

fn sample(role: &str, text: &str) -> MessageInput {
    MessageInput::new(role, json!([{ "type": "text", "text": text }]))
}

/// DB bütünlük raporu (çıplak bağlantıyla).
fn integrity_check(db: &std::path::Path) -> String {
    let conn = rusqlite::Connection::open(db).unwrap();
    conn.query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0))
        .unwrap()
}

// ---------------------------------------------------------------------------
// 1) Transcript transaction'ı ortasında abort
// ---------------------------------------------------------------------------

#[tokio::test]
async fn aborted_message_transaction_leaves_no_trace() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("crash-msg.db");

    // Başlangıç: 2 commit edilmiş mesaj.
    {
        let storage = Storage::open_sync(StorageConfig::new(&db)).unwrap();
        storage
            .sessions()
            .create_session("s-crash", &json!({}))
            .await
            .unwrap();
        storage
            .sessions()
            .append_message("s-crash", &sample("user", "m1"))
            .await
            .unwrap();
        storage
            .sessions()
            .append_message("s-crash", &sample("assistant", "m2"))
            .await
            .unwrap();
        // Checkpoint: recovery bütünlüğünün diğer yarısı.
        storage
            .kv()
            .set("checkpoint:s-crash", "turn-2")
            .await
            .unwrap();
    }

    // "Çökme": üçüncü mesaj commit'siz başlar ve bağlantı düşer.
    {
        let mut raw = rusqlite::Connection::open(&db).unwrap();
        let tx = raw
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        tx.execute(
            "INSERT INTO messages
                (session_id, seq, role, content, tool_calls, tool_call_id, created_at)
             VALUES ('s-crash',
                     COALESCE((SELECT MAX(seq) FROM messages WHERE session_id = 's-crash'), 0) + 1,
                     'user', '{\"ghost\":true}', NULL, NULL, 0)",
            [],
        )
        .unwrap();
        tx.execute(
            "UPDATE sessions SET updated_at = 999999 WHERE id = 's-crash'",
            [],
        )
        .unwrap();
        // Commit YOK: drop = rollback (süreç abort semantiği).
        drop(tx);
        drop(raw);
    }

    // Recovery: yeni açılış WAL replay'i tamamlar.
    let storage = Storage::open_sync(StorageConfig::new(&db)).unwrap();

    // Değişmez 1: hayalet satır yok.
    let loaded = storage
        .sessions()
        .load_messages("s-crash", 0)
        .await
        .unwrap();
    assert_eq!(loaded.len(), 2, "commit'siz satır kalmamalı: {loaded:?}");
    assert_eq!(loaded[1].content, json!([{ "type": "text", "text": "m2" }]));

    // Değişmez 2: updated_at rollback oldu (999999 değil).
    let sessions = storage.sessions().list_sessions().await.unwrap();
    assert_ne!(sessions[0].updated_at, 999_999);

    // Değişmez 3: checkpoint değeri duruyor.
    assert_eq!(
        storage
            .kv()
            .get("checkpoint:s-crash")
            .await
            .unwrap()
            .as_deref(),
        Some("turn-2")
    );

    // Değişmez 4: seq dizisi boşluksuz; store tam kapasite.
    let seq = storage
        .sessions()
        .append_message("s-crash", &sample("user", "recovery-sonrası"))
        .await
        .unwrap();
    assert_eq!(seq, 3, "abort seq tüketmemeli");
    assert_eq!(integrity_check(&db), "ok");
}

// ---------------------------------------------------------------------------
// 2) Checkpoint (kv) yazımı ortasında abort
// ---------------------------------------------------------------------------

#[tokio::test]
async fn aborted_checkpoint_write_keeps_previous_value() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("crash-kv.db");
    {
        let storage = Storage::open_sync(StorageConfig::new(&db)).unwrap();
        storage
            .sessions()
            .create_session("s-ckpt", &json!({}))
            .await
            .unwrap();
        storage
            .sessions()
            .append_message("s-ckpt", &sample("user", "m1"))
            .await
            .unwrap();
        storage
            .kv()
            .set("checkpoint:s-ckpt", "snapshot-A")
            .await
            .unwrap();
    }

    // Commit'siz checkpoint güncellemesi: snapshot-B yazılmaya çalışılır,
    // bağlantı commit'siz düşer.
    {
        let mut raw = rusqlite::Connection::open(&db).unwrap();
        let tx = raw
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        tx.execute(
            "INSERT INTO kv (k, v) VALUES ('checkpoint:s-ckpt', 'snapshot-B')
             ON CONFLICT (k) DO UPDATE SET v = excluded.v",
            [],
        )
        .unwrap();
        drop(tx);
        drop(raw);
    }

    // Recovery: eski checkpoint değeri sürüyor.
    let storage = Storage::open_sync(StorageConfig::new(&db)).unwrap();
    assert_eq!(
        storage
            .kv()
            .get("checkpoint:s-ckpt")
            .await
            .unwrap()
            .as_deref(),
        Some("snapshot-A"),
        "commit'siz checkpoint üstüne yazmamalı"
    );

    // Transcript değişmedi.
    let loaded = storage.sessions().load_messages("s-ckpt", 0).await.unwrap();
    assert_eq!(loaded.len(), 1);
    assert_eq!(integrity_check(&db), "ok");
}

// ---------------------------------------------------------------------------
// 3) Commit edilmiş veri süreç yeniden başlangıcından sağ çıkar
// ---------------------------------------------------------------------------

#[tokio::test]
async fn committed_data_survives_process_restart_with_index_usable() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("crash-restart.db");

    {
        let storage = Storage::open_sync(StorageConfig::new(&db)).unwrap();
        for s in 0..5 {
            let id = format!("s-restart-{s}");
            storage
                .sessions()
                .create_session(&id, &json!({"index": s}))
                .await
                .unwrap();
            for m in 1..=3 {
                let mut message = sample("user", &format!("m{s}-{m}"));
                if m == 2 {
                    message.tool_calls = Some(json!([
                        { "id": format!("call-{s}-2"), "name": "read_file", "arguments": "{}" }
                    ]));
                    message.tool_call_id = Some(format!("call-{s}-2"));
                }
                storage
                    .sessions()
                    .append_message(&id, &message)
                    .await
                    .unwrap();
            }
            storage
                .kv()
                .set(&format!("checkpoint:s-restart-{s}"), &format!("turn-{s}"))
                .await
                .unwrap();
        }
        // Kapanış = "süreç düzgün çıkışı"; WAL main DB'ye checkpoint'lenir.
    }

    // Yeniden başlangıç: her şey yerinde.
    let storage = Storage::open_sync(StorageConfig::new(&db)).unwrap();
    let sessions = storage.sessions().list_sessions().await.unwrap();
    assert_eq!(sessions.len(), 5, "tüm session'lar recovery edilmeli");

    for s in 0..5 {
        let id = format!("s-restart-{s}");
        let loaded = storage.sessions().load_messages(&id, 0).await.unwrap();
        assert_eq!(loaded.len(), 3);
        let seqs: Vec<i64> = loaded.iter().map(|m| m.seq).collect();
        assert_eq!(seqs, vec![1, 2, 3]);
        assert_eq!(
            loaded[1].tool_call_id.as_deref(),
            Some(&format!("call-{s}-2") as &str),
            "tool korelasyon korunmalı"
        );
        assert_eq!(
            storage
                .kv()
                .get(&format!("checkpoint:{id}"))
                .await
                .unwrap()
                .as_deref(),
            Some(&format!("turn-{s}") as &str)
        );
    }

    // Index canlı: tool_call_id üzerinden doğrudan sorgu (idx_messages_tool_call_id).
    let hits: i64 = {
        let raw = rusqlite::Connection::open(&db).unwrap();
        raw.query_row(
            "SELECT COUNT(*) FROM messages WHERE tool_call_id = 'call-3-2'",
            [],
            |row| row.get(0),
        )
        .unwrap()
    };
    assert_eq!(hits, 1, "tool_call_id index'i recovery sonrası çalışmalı");
    assert_eq!(integrity_check(&db), "ok");
}

// ---------------------------------------------------------------------------
// 4) Üst üste çökme + toparlanma döngüsü (idempotent recovery)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn repeated_abort_cycles_keep_store_consistent() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("crash-loop.db");
    let storage = Storage::open_sync(StorageConfig::new(&db)).unwrap();
    storage
        .sessions()
        .create_session("s-loop", &json!({}))
        .await
        .unwrap();

    // 5 tur: 1 commit + 1 commit'siz abort.
    for cycle in 1..=5i64 {
        storage
            .sessions()
            .append_message("s-loop", &sample("user", &format!("kalıcı-{cycle}")))
            .await
            .unwrap();

        let mut raw = rusqlite::Connection::open(&db).unwrap();
        let tx = raw
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        tx.execute(
            "INSERT INTO messages
                (session_id, seq, role, content, tool_calls, tool_call_id, created_at)
             VALUES ('s-loop',
                     COALESCE((SELECT MAX(seq) FROM messages WHERE session_id = 's-loop'), 0) + 1,
                     'user', '{\"hayalet\":true}', NULL, NULL, 0)",
            [],
        )
        .unwrap();
        drop(tx);
        drop(raw);
    }

    // Recovery: yalnızca 5 kalıcı mesaj; seq 1..=5 boşluksuz.
    let storage = Storage::open_sync(StorageConfig::new(&db)).unwrap();
    let loaded = storage.sessions().load_messages("s-loop", 0).await.unwrap();
    assert_eq!(loaded.len(), 5, "hayaletler toplanmamalı");
    let seqs: Vec<i64> = loaded.iter().map(|m| m.seq).collect();
    assert_eq!(seqs, vec![1, 2, 3, 4, 5]);
    assert!(
        loaded
            .iter()
            .all(|m| !m.content.to_string().contains("hayalet"))
    );
    assert_eq!(integrity_check(&db), "ok");
}
