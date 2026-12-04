//! PRAGMA `user_version` tabanlı basit migration sistemi.
//!
//! docs/06 §8.2'nin tam `memory_schema_migrations(id, version, applied_at,
//! checksum)` tablosu Phase 2'nin (memory kayıtları) işidir; Phase 1'de
//! agent-session şeması için `user_version` sayaçı yeterlidir:
//!
//! * DB dosyası üstünde tek gerçek kaynak `user_version` integer'idir.
//! * Her migration bir SQL topluğudur; transaction içinde uygulanır ve
//!   başarıda sayaç artırılır (fail-closed: yarı uygulanmış şema yoktur).
//! * `run` idempotent'tir: sürüm hedefin üzerinde/eşitse hiçbir şey yapmaz.
//!   İkinci açılış no-op'tur.

use crate::error::{StorageError, StorageResult};
use rusqlite::Connection;

/// Bu backend'in güncel şema sürümü.
pub const SCHEMA_VERSION: i64 = 1;

/// V1 — agent session transcript taban şeması (docs/06 §4 L2 ham maddesi).
///
/// * `sessions`: bir agent oturumu; `meta` serbest biçimli JSON'dur.
/// * `messages`: append-only transcript. `PRIMARY KEY (session_id, seq)` hem
///   kimlik hem sıra indeksidir; seq, session başına `max+1` ile atomik atanır
///   (docs/03 persist-before-execute: transcript append-only'dir).
///   `content` kolonu mesaj içeriğinin (serde `Vec<ContentBlock>`), `role`
///   serde `Role` metninin, `tool_calls` serde `Vec<ToolCall>` JSON'unun ve
///   `tool_call_id` korelasyon kimliğinin projeksiyonudur — sorgulanabilirlik
///   için denormalize edilmiştir, tek doğruluk kaynağı append çağrısının
///   kendisidir.
/// * `kv`: checkpoint/metadata için genel amaçlı anahtar-değer deposu.
pub const V1_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    meta TEXT NOT NULL DEFAULT '{}'
);

CREATE TABLE IF NOT EXISTS messages (
    session_id TEXT NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    role TEXT NOT NULL,
    content TEXT NOT NULL,
    tool_calls TEXT,
    tool_call_id TEXT,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (session_id, seq)
);

CREATE INDEX IF NOT EXISTS idx_messages_tool_call_id
    ON messages (tool_call_id)
    WHERE tool_call_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_sessions_updated_at
    ON sessions (updated_at);

CREATE TABLE IF NOT EXISTS kv (
    k TEXT PRIMARY KEY,
    v TEXT NOT NULL
);
";

/// Tüm migration toplulukları; `MIGRATIONS[i]` şemayı `i+1` sürümüne taşır.
const MIGRATIONS: &[&str] = &[V1_SCHEMA];

/// DB'yi güncel şema sürümüne taşır (idempotent).
///
/// Sayaç doğrulaması: migration uygulandıktan sonra `user_version` beklenen
/// değere eşit değilse [`StorageError::Migration`] döner (sessiz düzeltme yok).
pub fn run(conn: &mut Connection) -> StorageResult<()> {
    let current: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;

    for (idx, sql) in MIGRATIONS.iter().enumerate() {
        let target = (idx as i64) + 1;
        if current >= target {
            continue;
        }

        tracing::info!(
            from = current,
            to = target,
            "SQLite şema migration uygulanıyor"
        );

        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute_batch(sql)?;
        tx.commit()?;

        // PRAGMA parametre bağlamayı desteklemez; değer bizim ürettiğimiz
        // bir integer olduğu için biçimlendirme güvenlidir.
        conn.execute_batch(&format!("PRAGMA user_version = {target};"))?;
    }

    let final_version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if final_version != SCHEMA_VERSION {
        return Err(StorageError::Migration(format!(
            "user_version beklenen {} değil: {} (bilinmeyen/ileri sürüm DB?)",
            SCHEMA_VERSION, final_version
        )));
    }

    Ok(())
}
