//! Session/message repo'su: append-only transcript kalıcılığı.
//!
//! docs/03 ile hizalama:
//! * **Append-only**: transcript satırları asla güncellenmez/silinmez;
//!   persist-before-execute buraya yazıldığı anda "kalıcı" sayılır.
//! * **seq = kalıcı kimlik**: `PRIMARY KEY (session_id, seq)`; seq, aynı
//!   transaction içinde `max+1` olarak atomik atanır. docs/03 §7.4'teki
//!   turn receipt `{turn_id, seq}` modelinin saklama tarafıdır.
//! * **Tek yazıcı**: tüm yazmalar [`crate::conn::StorageHandle`] mutex'i
//!   üzerinden serileştirir; eşzamanlı append'lerde seq benzersizliği
//!   PK kısıtıyla da garanti altındadır.
//!
//! hermes-core sözleşmesiyle ilişki: `hermes_core::Message` serde türevlidir
//! ve alanları (`role`, `content`, `tool_calls`, `tool_call_id`) burada
//! sütun projeksiyonlarına eşlenir; `id` kalıcı kimlik yerine `seq`
//! kullanıldığı için ayrıca saklanmaz (bkz. crate seviyesi belge).

use async_trait::async_trait;
use hermes_core::{ContentBlock, Message, Role, ToolCall};
use rusqlite::params;
use serde_json::Value;

use crate::error::{StorageError, StorageResult};
use crate::timeutil;

/// Yeni bir transcript satırının girdisi.
///
/// Alanlar `hermes_core::Message` sözleşme alanlarıyla birebir aynı isim ve
/// serde karşılıklardır:
/// * `role`: serde `Role` metni (ör. `"user"`, `"assistant"`, `"tool"`).
/// * `content`: serde `Vec<ContentBlock>` değeri (JSON dizisi).
/// * `tool_calls`: serde `Vec<ToolCall>`; boşsa `None` (kolon NULL yazılır).
/// * `tool_call_id`: tool-round korelasyon kimliği (docs/03 §5.3 `ToolCallId`).
#[derive(Debug, Clone)]
pub struct MessageInput {
    /// serde `Role` karşılığı metin.
    pub role: String,
    /// serde `Vec<ContentBlock>` karşılığı JSON.
    pub content: Value,
    /// serde `Vec<ToolCall>` karşılığı JSON; boşsa `None`.
    pub tool_calls: Option<Value>,
    /// Tool çağrısı korelasyon kimliği; assistant(tool_calls)/tool satırlarında
    /// kullanılır.
    pub tool_call_id: Option<String>,
}

impl MessageInput {
    /// Temel (tool'suz) mesaj girdisi.
    pub fn new(role: impl Into<String>, content: Value) -> Self {
        Self {
            role: role.into(),
            content,
            tool_calls: None,
            tool_call_id: None,
        }
    }
}

/// Yüklenmiş bir transcript satırı.
///
/// `content`/`tool_calls` alanları depolamada JSON metni olarak durur; burada
/// [`serde_json::Value`] olarak sunulur. Tüketici, `hermes_core::Message`
/// yapısına `serde_json::from_value` ile geri geçebilir.
#[derive(Debug, Clone)]
pub struct StoredMessage {
    /// Session içi sıra numarası (1'den başlar; kalıcı kimlik).
    pub seq: i64,
    /// serde `Role` karşılığı metin.
    pub role: String,
    /// serde `Vec<ContentBlock>` karşılığı JSON.
    pub content: Value,
    /// serde `Vec<ToolCall>` karşılığı JSON (yoksa `None`).
    pub tool_calls: Option<Value>,
    /// Tool çağrısı korelasyon kimliği.
    pub tool_call_id: Option<String>,
    /// Yazım zamanı (UNIX epoch milisaniye).
    pub created_at: i64,
}

/// Session üst-verisi kaydı.
#[derive(Debug, Clone)]
pub struct SessionRecord {
    /// Session kimliği (ör. UUID v7 metni — üretim çağıranın işidir).
    pub id: String,
    /// Oluşturma zamanı (UNIX epoch milisaniye).
    pub created_at: i64,
    /// Son güncelleme zamanı (UNIX epoch milisaniye).
    pub updated_at: i64,
    /// Serbest biçimli JSON üst-veri.
    pub meta: Value,
}

/// Session/transcript kalıcılık port'u (docs/06 port deseni).
///
/// Uygulama: [`SqliteSessions`]. `hermes-state`, sahte uygulamalarla test
/// etmek için bu trait'i uygulayabilir (dyn-compatible'dır).
#[async_trait]
pub trait SessionRepo: Send + Sync {
    /// Yeni session açar. Aynı id ile ikinci çağrı SQLite PK kısıtı hata
    /// verir (`StorageError::Sqlite`).
    async fn create_session(&self, id: &str, meta: &Value) -> StorageResult<()>;

    /// Append-only mesaj yazımı; atomik olarak atanan `seq` döner.
    ///
    /// * Seq ataması (`max+1`), session `updated_at` güncellemesi ve mesaj
    ///   yazımı TEK transaction'dadır.
    /// * Session yoksa foreign_keys kısıtı [`StorageError::NotFound`] olarak
    ///   raporlanır.
    async fn append_message(&self, session_id: &str, message: &MessageInput) -> StorageResult<i64>;

    /// `from_seq` dahil (>=) itibaren transcript'i seq sırasıyla yükler.
    /// Tüm transcript için `from_seq = 0` verin (seq 1'den başlar).
    async fn load_messages(
        &self,
        session_id: &str,
        from_seq: i64,
    ) -> StorageResult<Vec<StoredMessage>>;

    /// Session'ın `updated_at`'ini şimdiye çeker; session yoksa `NotFound`.
    async fn update_session_ts(&self, session_id: &str) -> StorageResult<()>;

    /// Session'ları en yeni güncellenenden eskiye doğru listeler.
    async fn list_sessions(&self) -> StorageResult<Vec<SessionRecord>>;
}

/// [`SessionRepo`] trait'inin SQLite uygulaması; [`crate::conn::Storage`]
/// üzerinden elde edilir (`storage.sessions()`).
#[derive(Debug, Clone)]
pub struct SqliteSessions {
    pub(crate) handle: std::sync::Arc<crate::conn::StorageHandle>,
}

#[async_trait]
impl SessionRepo for SqliteSessions {
    async fn create_session(&self, id: &str, meta: &Value) -> StorageResult<()> {
        let id = id.to_owned();
        let meta = serde_json::to_string(meta)?;
        let now = timeutil::unix_millis();

        self.handle
            .with(move |conn| {
                // Kısıt ihlali (aynı id) SQLite katmanından hata olarak yükselir.
                conn.execute(
                    "INSERT INTO sessions (id, created_at, updated_at, meta) VALUES (?1, ?2, ?2, ?3)",
                    params![id, now, meta],
                )?;
                Ok(())
            })
            .await
    }

    async fn append_message(&self, session_id: &str, message: &MessageInput) -> StorageResult<i64> {
        let session_id = session_id.to_owned();
        let role = message.role.clone();
        let content = serde_json::to_string(&message.content)?;
        let tool_calls = match &message.tool_calls {
            Some(value) => Some(serde_json::to_string(value)?),
            None => None,
        };
        let tool_call_id = message.tool_call_id.clone();
        let now = timeutil::unix_millis();

        self.handle
            .with(move |conn| {
                let tx =
                    conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;

                // Atomik seq ataması: aynı transaction içinde max+1. Tek
                // yazıcı mutex'i zaten serileştirdiği için yarış beklenmez;
                // PK (session_id, seq) yine de benzersizliği zorunlu kılar.
                tx.execute(
                    "INSERT INTO messages
                        (session_id, seq, role, content, tool_calls, tool_call_id, created_at)
                     VALUES
                        (?1,
                         COALESCE((SELECT MAX(seq) FROM messages WHERE session_id = ?1), 0) + 1,
                         ?2, ?3, ?4, ?5, ?6)",
                    params![session_id, role, content, tool_calls, tool_call_id, now],
                )
                .map_err(|err| foreign_key_to_not_found(err, &session_id))?;

                let seq: i64 = tx.query_row(
                    "SELECT MAX(seq) FROM messages WHERE session_id = ?1",
                    params![session_id],
                    |row| row.get(0),
                )?;

                // Session varlık damgasını aynı transaction'da ilerlet.
                tx.execute(
                    "UPDATE sessions SET updated_at = ?2 WHERE id = ?1",
                    params![session_id, now],
                )?;

                tx.commit()?;
                tracing::debug!(session = %session_id, seq, "mesaj persist edildi");
                Ok(seq)
            })
            .await
    }

    async fn load_messages(
        &self,
        session_id: &str,
        from_seq: i64,
    ) -> StorageResult<Vec<StoredMessage>> {
        let session_id = session_id.to_owned();

        self.handle
            .with(move |conn| {
                let mut stmt = conn.prepare(
                    "SELECT seq, role, content, tool_calls, tool_call_id, created_at
                     FROM messages
                     WHERE session_id = ?1 AND seq >= ?2
                     ORDER BY seq ASC",
                )?;
                let rows = stmt.query_map(params![session_id, from_seq], |row| {
                    let content_text: String = row.get(2)?;
                    let tool_calls_text: Option<String> = row.get(3)?;
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        content_text,
                        tool_calls_text,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, i64>(5)?,
                    ))
                })?;

                let mut messages = Vec::new();
                for row in rows {
                    let (seq, role, content_text, tool_calls_text, tool_call_id, created_at) = row?;
                    messages.push(StoredMessage {
                        seq,
                        role,
                        content: serde_json::from_str(&content_text)?,
                        tool_calls: match tool_calls_text {
                            Some(text) => Some(serde_json::from_str(&text)?),
                            None => None,
                        },
                        tool_call_id,
                        created_at,
                    });
                }
                Ok(messages)
            })
            .await
    }

    async fn update_session_ts(&self, session_id: &str) -> StorageResult<()> {
        let session_id = session_id.to_owned();
        let now = timeutil::unix_millis();

        self.handle
            .with(move |conn| {
                let changed = conn.execute(
                    "UPDATE sessions SET updated_at = ?2 WHERE id = ?1",
                    params![session_id, now],
                )?;
                if changed == 0 {
                    return Err(StorageError::NotFound(session_id));
                }
                Ok(())
            })
            .await
    }

    async fn list_sessions(&self) -> StorageResult<Vec<SessionRecord>> {
        self.handle
            .with(move |conn| {
                let mut stmt = conn.prepare(
                    "SELECT id, created_at, updated_at, meta
                     FROM sessions
                     ORDER BY updated_at DESC",
                )?;
                let rows = stmt.query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                })?;

                let mut sessions = Vec::new();
                for row in rows {
                    let (id, created_at, updated_at, meta_text) = row?;
                    sessions.push(SessionRecord {
                        id,
                        created_at,
                        updated_at,
                        meta: serde_json::from_str(&meta_text)?,
                    });
                }
                Ok(sessions)
            })
            .await
    }
}

/// SQLite FK kısıt ihlalini (`session_id` yok) `NotFound`'a çevirir.
fn foreign_key_to_not_found(err: rusqlite::Error, session_id: &str) -> StorageError {
    if let rusqlite::Error::SqliteFailure(failure, _) = &err
        && failure.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY
    {
        return StorageError::NotFound(format!("session: {session_id}"));
    }
    StorageError::Sqlite(err)
}

// ---------------------------------------------------------------------------
// hermes-core köprüsü — docs/06 §4 "L2 Episodic, ham madde = session store"
// hizalaması: agent loop `hermes_core::Message` ile konuşur, depolama
// projeksiyonlarla saklar. Serde yapısal uyum sayesinde kayıp alan yok;
// `name` gibi ilan dışı alanlar content kolonunun JSON'unda kalır.
// ---------------------------------------------------------------------------

/// `hermes_core::Message` → depolama girdisi (rol/icerik/tool projeksiyonları).
impl From<&Message> for MessageInput {
    fn from(message: &Message) -> Self {
        Self {
            role: message.role.as_str().to_owned(),
            content: serde_json::to_value(&message.content).unwrap_or(Value::Null),
            tool_calls: message
                .tool_calls
                .as_ref()
                .map(|calls| serde_json::to_value(calls).unwrap_or(Value::Null)),
            tool_call_id: message.tool_call_id.clone(),
        }
    }
}

/// Depolama satırı → `hermes_core::Message`.
///
/// `Message.id` depolanmadığı için (kalıcı kimlik `seq`'dir) geri yüklemede
/// `None` gelir; `name` alanı bu bakışta da `None`'dur (ilgilenen katman
/// transcript JSON'undan geri okuyabilir — bkz. crate belgesi).
impl TryFrom<&StoredMessage> for Message {
    type Error = serde_json::Error;

    fn try_from(stored: &StoredMessage) -> Result<Self, Self::Error> {
        let role: Role = serde_json::from_value(Value::String(stored.role.clone()))?;
        let content: Vec<ContentBlock> = serde_json::from_value(stored.content.clone())?;
        let tool_calls: Option<Vec<ToolCall>> = match &stored.tool_calls {
            Some(calls) => Some(serde_json::from_value(calls.clone())?),
            None => None,
        };
        Ok(Self {
            id: None,
            role,
            content,
            tool_calls,
            tool_call_id: stored.tool_call_id.clone(),
            name: None,
        })
    }
}
