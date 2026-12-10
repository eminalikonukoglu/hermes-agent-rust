//! Fault injection — storage katmanı (EKSIKLER G: "disk dolu, I/O hatası,
//! lock timeout → transaction rollback garantileri, fail-closed").
//!
//! Enjeksiyon yöntemleri (gerçek SQLite üzerinde, sahte store yok):
//! * **Trigger abort**: `RAISE(ABORT)` tetikleyicisi, append transaction'ının
//!   TAM ORTASINDA hata üretir → rollback + seq/yazı-char invariant'ları.
//! * **Lock timeout**: ikinci bağlantı yazma kilidini tutar; kısa
//!   `busy_timeout` ile append ret edilir → kilit bırakılınca toparlanır.
//! * **I/O hatası (açılış)**: salt-okunur DB dosyası ve dizin yolu →
//!   `Storage::open_sync` fail-closed ret verir.
//! * **Disk dolu** ([`conn.rs`] birim testleri): `PRAGMA max_page_count`.
//! * **Zehirlenmiş kilit** ([`conn.rs`] birim testleri): panic →
//!   `PoisonedLock`.
//!
//! Ortak değişmez: **arızalı yazım hiçbir kısmi durum bırakmaz** — satır
//! yok, `updated_at` değişmemiş, `seq` sırası bozulmamış; store sonrasında
//! hâlâ kullanılabilir (fail-closed, kendini kirletmemiş).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use hermes_storage::{MessageInput, SessionRepo as _, Storage, StorageConfig, StorageError};
use serde_json::{Value, json};

fn sample(role: &str, text: &str) -> MessageInput {
    MessageInput::new(role, json!([{ "type": "text", "text": text }]))
}

/// Session kaydının (updated_at, meta) anlık görüntüsü.
async fn session_stamp(storage: &Storage, id: &str) -> (i64, Value) {
    let record = storage
        .sessions()
        .list_sessions()
        .await
        .unwrap()
        .into_iter()
        .find(|record| record.id == id)
        .unwrap_or_else(|| panic!("session yok: {id}"));
    (record.updated_at, record.meta)
}

// ---------------------------------------------------------------------------
// 1) Transaction ortasında abort (trigger enjeksiyonu)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn trigger_abort_rolls_back_append_and_store_stays_usable() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("trigger.db");
    let storage = Storage::open_sync(StorageConfig::new(&db)).unwrap();

    storage
        .sessions()
        .create_session("s-fault", &json!({"kind": "fault-test"}))
        .await
        .unwrap();
    let baseline_seq = storage
        .sessions()
        .append_message("s-fault", &sample("user", "sağlıklı mesaj"))
        .await
        .unwrap();
    assert_eq!(baseline_seq, 1);
    let stamp_before = session_stamp(&storage, "s-fault").await;

    // Enjeksiyon: ikinci bağlantı, FAULT içeren ekleme ABORT tetikler.
    {
        let raw = rusqlite::Connection::open(&db).unwrap();
        raw.execute_batch(
            "CREATE TRIGGER fault_abort BEFORE INSERT ON messages
             WHEN new.content LIKE '%FAULT%'
             BEGIN SELECT RAISE(ABORT, 'fault-injection'); END;",
        )
        .unwrap();
    }

    // Arızalı yazım: transaction ortasında hata.
    let err = storage
        .sessions()
        .append_message("s-fault", &sample("user", "FAULT içeren mesaj"))
        .await
        .unwrap_err();
    match &err {
        StorageError::Sqlite(inner) => assert!(
            inner.to_string().contains("fault-injection"),
            "tetikleyici hatası yükselmeli: {inner}"
        ),
        other => panic!("Sqlite hatası bekleniyordu: {other:?}"),
    }

    // Rollback değişmezleri: satır yok, updated_at değişmemiş.
    let loaded = storage
        .sessions()
        .load_messages("s-fault", 0)
        .await
        .unwrap();
    assert_eq!(loaded.len(), 1, "kısmi satır kalmamalı");
    assert_eq!(loaded[0].seq, 1);
    let stamp_after = session_stamp(&storage, "s-fault").await;
    assert_eq!(
        stamp_before, stamp_after,
        "arızalı append updated_at'e dokunmamalı"
    );

    // Toparlanma: tetikleyici kalkınca store aynen devam eder; seq
    // sırası bozulmamıştır (arızalı hak tüketilmedi).
    {
        let raw = rusqlite::Connection::open(&db).unwrap();
        raw.execute_batch("DROP TRIGGER fault_abort;").unwrap();
    }
    let seq = storage
        .sessions()
        .append_message("s-fault", &sample("assistant", "toparlandı"))
        .await
        .unwrap();
    assert_eq!(seq, 2, "seq arızadan etkilenmemeli");
}

// ---------------------------------------------------------------------------
// 2) Lock timeout: fail-closed + toparlanma
// ---------------------------------------------------------------------------

#[tokio::test]
async fn lock_timeout_fails_closed_then_recovers() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lock.db");
    // Kısa busy_timeout: kilitli DB'de yazma 200 ms sonra ret olur.
    let config = StorageConfig {
        busy_timeout_ms: 200,
        ..StorageConfig::new(&db)
    };
    let storage = Storage::open_sync(config).unwrap();

    storage
        .sessions()
        .create_session("s-lock", &json!({}))
        .await
        .unwrap();
    let stamp_before = session_stamp(&storage, "s-lock").await;

    // Kilit sahibi: ikinci bağlantı IMMEDIATE transaction ile yazma kilidini
    // tutar (aynı süreç içinde "başka yazıcı" simülasyonu).
    let raw = rusqlite::Connection::open(&db).unwrap();
    raw.execute_batch("BEGIN IMMEDIATE;").unwrap();
    raw.execute(
        "INSERT INTO kv (k, v) VALUES ('lock-holder', 'tutuyor')",
        [],
    )
    .unwrap();

    // Kilitli iken append: busy_timeout sonrası ret (fail-closed).
    let err = storage
        .sessions()
        .append_message("s-lock", &sample("user", "kilitliyken"))
        .await
        .unwrap_err();
    assert!(
        err.to_string().to_lowercase().contains("lock")
            || err.to_string().to_lowercase().contains("busy"),
        "kilit hatası bekleniyordu: {err:?}"
    );
    let loaded = storage.sessions().load_messages("s-lock", 0).await.unwrap();
    assert!(loaded.is_empty(), "ret edilen append satır yazmamalı");
    assert_eq!(
        stamp_before,
        session_stamp(&storage, "s-lock").await,
        "ret updated_at'i değiştirmemeli"
    );

    // Kilidi bırak → toparlanma: aynı append şimdi başarılı.
    raw.execute_batch("COMMIT;").unwrap();
    drop(raw);
    let seq = storage
        .sessions()
        .append_message("s-lock", &sample("user", "kilit açıldı"))
        .await
        .unwrap();
    assert_eq!(seq, 1, "arızalı deneme seq tüketmemeli");
}

// ---------------------------------------------------------------------------
// 3) I/O hatası: açılış sınırında fail-closed
// ---------------------------------------------------------------------------

#[tokio::test]
async fn readonly_db_file_fails_closed_at_open() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("readonly.db");

    // Önce sağlıklı DB kur, kapat.
    {
        let storage = Storage::open_sync(StorageConfig::new(&db)).unwrap();
        storage
            .sessions()
            .create_session("s-ro", &json!({}))
            .await
            .unwrap();
    }

    // Dosyayı salt-okunur yap — platform-duyarlı: Windows'ta öznitelik
    // (PowerShell), Unix'te chmod 0444. Amaç aynı: yazma yasaklı dosya.
    // NOT: chmod'un yazı yasağı kök kullanıcıyı da bağlar mı? Bağlamaz —
    // root (ör. yerel docker doğrulaması) izin denetimini atlar; o ortamda
    // sözleşme bu araçla ifade edilemez, test açıkça notla atlanır (CI
    // runner'ları non-root'tur; gerçek sözleşme orada koşar).
    #[cfg(not(windows))]
    {
        let uid_line = std::fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|status| {
                status
                    .lines()
                    .find(|l| l.starts_with("Uid:"))
                    .map(|l| l.to_owned())
            });
        if let Some(line) = uid_line {
            let first_uid = line
                .split_whitespace()
                .nth(1)
                .and_then(|u| u.parse::<u32>().ok())
                .unwrap_or(1);
            if first_uid == 0 {
                eprintln!(
                    "readonly_db_file_fails_closed_at_open: root altında chmod yazı yasağı ifade edilemez; test atlandı"
                );
                return;
            }
        }
    }
    #[cfg(windows)]
    let set_readonly = {
        std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!("(Get-Item '{}').IsReadOnly = $true", db.display()),
            ])
            .output()
            .unwrap()
    };
    #[cfg(windows)]
    assert!(
        set_readonly.status.success(),
        "readonly özniteliği koyulamadı"
    );
    #[cfg(not(windows))]
    {
        std::fs::set_permissions(
            &db,
            <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o444),
        )
        .expect("readonly mod koyulamadı");
    }

    // Açılış fail-closed: ya açılış doğrudan reddedilir ya da SQLite
    // dosyayı salt-okunur bağlantıyla açar — o durumda fail-closed sözleşmesi
    // İLK YAZMAda SQLITE_READONLY ret'i olarak görünür. İki yol da ret'tir;
    // sessiz yazım yasaktır.
    match Storage::open_sync(StorageConfig::new(&db)) {
        Err(err) => assert!(
            matches!(err, StorageError::Sqlite(_) | StorageError::Io(_)),
            "beklenen Sqlite/Io hatası, gelen: {err:?}"
        ),
        Ok(storage) => {
            let err = storage
                .sessions()
                .append_message("s-ro", &sample("user", "yazma denemesi"))
                .await
                .unwrap_err();
            let text = err.to_string().to_lowercase();
            assert!(
                text.contains("readonly") || text.contains("read-only"),
                "salt-okunur dosyada ilk yazma ret edilmeli: {err:?}"
            );
        }
    }

    // Temizlik: özniteliği geri al (tempdir silinebilsin).
    let _ = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            &format!("(Get-Item '{}').IsReadOnly = $false", db.display()),
        ])
        .output();
}

#[tokio::test]
async fn directory_as_db_path_fails_at_open() {
    let dir = tempfile::tempdir().unwrap();
    // DB yolu mevcut bir dizini gösterir: açılış CANTOPEN ile ret olur.
    let err = Storage::open_sync(StorageConfig::new(dir.path())).unwrap_err();
    assert!(
        matches!(err, StorageError::Sqlite(_) | StorageError::Io(_)),
        "beklenen açılış hatası, gelen: {err:?}"
    );
}
