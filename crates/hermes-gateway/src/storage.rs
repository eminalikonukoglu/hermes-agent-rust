//! `hermes-storage` bağlantısı: kalıcı session yönlendirme.
//!
//! Görev kararı: storage WIP değildir; merge'li hermes-storage'ın
//! `repo_kv` + `repo_sessions` reposuna bağlanır:
//! * **Harita** [`KvRepo`] içinde `"<prefix><channel>:<subject>" → session_id`,
//! * **Session satırı** [`SessionRepo::create_session`] ile meta JSON
//!   (`channel`, `chat_id`, `user_id`, `routing_key`) — transcript
//!   persistence'ın FK hedefi olur.
//!
//! `save` idempotenttir: session satırı zaten varsa (`UNIQUE` ihlali) varlık
//! `update_session_ts` ile doğrulanır ve `Ok` döner.

use async_trait::async_trait;
use hermes_storage::{KvRepo, SessionRepo};
use serde_json::json;

use crate::error::GatewayError;
use crate::router::{RoutingContext, RoutingKey, SessionStore};

/// varsayılan kv anahtar öneki.
const DEFAULT_KEY_PREFIX: &str = "gateway:session:";

/// hermes-storage-backed [`SessionStore`].
///
/// Geneldir: `KvRepo`/`SessionRepo` trait'lerinin herhangi bir uygulamasıyla
/// (SQLite, sahte, PostgreSQL ileride) çalışır.
#[derive(Debug, Clone)]
pub struct KvSessionStore<K, S> {
    kv: K,
    sessions: S,
    key_prefix: String,
}

impl<K: KvRepo, S: SessionRepo> KvSessionStore<K, S> {
    /// Varsayılan önekle (`gateway:session:`) store.
    #[must_use]
    pub fn new(kv: K, sessions: S) -> Self {
        Self::with_prefix(kv, sessions, DEFAULT_KEY_PREFIX)
    }

    /// Özel önekle store (çoklu gateway/tenant izolasyonu için).
    #[must_use]
    pub fn with_prefix(kv: K, sessions: S, key_prefix: impl Into<String>) -> Self {
        Self {
            kv,
            sessions,
            key_prefix: key_prefix.into(),
        }
    }

    /// kv anahtarı: `<prefix><channel>:<subject>`.
    fn kv_key(&self, key: &RoutingKey) -> String {
        format!("{}{}", self.key_prefix, key)
    }
}

#[async_trait]
impl<K: KvRepo, S: SessionRepo> SessionStore for KvSessionStore<K, S> {
    async fn load(&self, key: &RoutingKey) -> Result<Option<String>, GatewayError> {
        self.kv
            .get(&self.kv_key(key))
            .await
            .map_err(|err| GatewayError::Storage(err.to_string()))
    }

    async fn save(
        &self,
        key: &RoutingKey,
        session_id: &str,
        context: &RoutingContext,
    ) -> Result<(), GatewayError> {
        // 1) Session satırını oluştur (idempotent).
        let meta = json!({
            "routing_key": key.to_string(),
            "channel": context.channel,
            "chat_id": context.chat_id,
            "user_id": context.user_id,
        });
        if let Err(create_err) = self.sessions.create_session(session_id, &meta).await {
            // UNIQUE ihlali büyük olasılıkla "zaten var" demektir; doğrula:
            match self.sessions.update_session_ts(session_id).await {
                Ok(()) => {
                    tracing::debug!(session = %session_id, "session satırı zaten vardı");
                }
                Err(missing) => {
                    return Err(GatewayError::Storage(format!(
                        "session oluşturulamadı: {create_err}; varlık doğrulaması: {missing}"
                    )));
                }
            }
        }

        // 2) Haritayı yaz.
        self.kv
            .set(&self.kv_key(key), session_id)
            .await
            .map_err(|err| GatewayError::Storage(err.to_string()))
    }
}
