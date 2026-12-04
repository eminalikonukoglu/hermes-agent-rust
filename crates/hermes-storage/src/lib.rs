//! Kalıcılık adaptörleri: SQLite (local-first), PostgreSQL (merkezi) ve FTS5
//! full-text arama.
//!
//! Phase 1 kapsamı (PLAN Gün 4 "persistence"): **SQLite backend**.
//!
//! # Tasarım (docs/06 §8, docs/03 §7.4)
//!
//! * **Tek yazıcı + WAL**: tek `rusqlite::Connection` mutex arkasında; tüm
//!   sorgular `spawn_blocking` içinde. WAL + `synchronous=NORMAL` crash'te
//!   transcript dayanıklılığı sağlar; persist-before-execute invariant'ının
//!   temeli budur.
//! * **Append-only transcript**: mesajlar asla güncellenmez; kalıcı kimlik
//!   `PRIMARY KEY (session_id, seq)` içindeki `seq`'dir (docs/03 §7.4 turn
//!   receipt `{turn_id, seq}` modeliyle hizalı).
//! * **Migration**: `PRAGMA user_version` tabanlı, idempotent, fail-closed
//!   ([`migrations`]).
//! * **Capability deklarasyonu**: uygulama backend adına değil ilan edilen
//!   yeteneklere göre dallanır ([`caps`]; base-hermes `PersistenceCapabilities`
//!   ilkesi). SQLite Phase 1'de: transactional=true, full_text=false,
//!   vector=false.
//!
//! # hermes-core sözleşmesi
//!
//! `hermes_core::Message` serde türevlidir; alanları (`id`, `role`,
//! `content: Vec<ContentBlock>`, `tool_calls: Vec<ToolCall>`,
//! `tool_call_id`) bu crate'te **sütun projeksiyonları** olarak saklanır:
//!
//! | Message alanı | Kolon |
//! |---|---|
//! | `role` | `messages.role` (serde metni) |
//! | `content` | `messages.content` (JSON) |
//! | `tool_calls` | `messages.tool_calls` (JSON, boşsa NULL) |
//! | `tool_call_id` | `messages.tool_call_id` |
//!
//! `Message.id` kalıcı kimlik değildir; transcript kimliği `seq`'dir. Bir
//! satırı geri `Message`'a çevirmek tüketici işidir (`serde_json::from_value`
//! ve seq'ten kimlik üretimi) — sözleşme kesinleşince bu köprü ortak bir
//! yardımcıya taşınabilir.
//!
//! # Kullanım
//!
//! ```no_run
//! use hermes_storage::{MessageInput, SessionRepo, Storage, StorageConfig};
//! # async fn örnek() -> hermes_storage::StorageResult<()> {
//! let storage = Storage::open(StorageConfig::new("hermes.db")).await?;
//! assert_eq!(storage.capabilities().transactional, true);
//!
//! storage.sessions().create_session("s1", &serde_json::json!({"tenant": "t"})).await?;
//! let seq = storage
//!     .sessions()
//!     .append_message("s1", &MessageInput::new("user", serde_json::json!([{"type": "text", "text": "merhaba"}])))
//!     .await?;
//! assert_eq!(seq, 1);
//! # Ok(())
//! # }
//! ```

pub mod caps;
pub mod config;
pub mod conn;
pub mod error;
pub mod migrations;
pub mod repo_kv;
pub mod repo_sessions;
pub mod timeutil;

pub use caps::PersistenceCapabilities;
pub use config::StorageConfig;
pub use conn::Storage;
pub use error::{StorageError, StorageResult};
pub use repo_kv::{KvRepo, SqliteKv};
pub use repo_sessions::{MessageInput, SessionRecord, SessionRepo, SqliteSessions, StoredMessage};
