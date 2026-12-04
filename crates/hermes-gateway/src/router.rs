//! Oturum yönlendirme: `(kanal, chat/user)` → `session_id`.
//!
//! PLAN §11 "Session routing / Identity resolution": bir kanal mesajı
//! hangi agent session'ına düşecek? Kapsam ([`SessionScope`]) konfigüre
//! edilebilir:
//! * `per_chat` — sohbet başına tek session (grup konuşması ortak bağlam),
//! * `per_user` — kullanıcı başına tek session (kanal içinde kişisel bağlam).
//!
//! Harita iki katmanlıdır: hız yolu in-memory [`std::collections::HashMap`],
//! kalıcılık [`SessionStore`] port'una bağlıdır (merge'li hermes-storage
//! bağlantısı için bkz. [`crate::storage::KvSessionStore`]).
//!
//! v0 sınırlaması: aynı anahtar için ilk eşzamanlı iki `route` çağrısı iki
//! session üretebilir (son kaydedilen kazanır); tek consumer'lı pump modeli
//! için yeterlidir, çoklu consumer çözümü Phase 3 işidir.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::GatewayError;
use crate::message::IncomingMessage;

/// Session kapsamı.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionScope {
    /// Sohbet başına tek session (varsayılan).
    #[default]
    PerChat,
    /// Kullanıcı başına tek session (kanal içinde).
    PerUser,
}

/// Yönlendirme anahtarı.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RoutingKey {
    /// Kanal adı.
    pub channel: String,
    /// Kapsama göre konu: `per_chat` → chat_id, `per_user` → user_id.
    pub subject: String,
}

impl RoutingKey {
    /// Yeni anahtar.
    #[must_use]
    pub fn new(channel: impl Into<String>, subject: impl Into<String>) -> Self {
        Self {
            channel: channel.into(),
            subject: subject.into(),
        }
    }
}

impl std::fmt::Display for RoutingKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.channel, self.subject)
    }
}

/// Router'ın store'a yazdığı bağlam (session meta kalıcılığı için).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoutingContext {
    /// Kanal adı.
    pub channel: String,
    /// Sohbet kimliği.
    pub chat_id: String,
    /// Kullanıcı kimliği.
    pub user_id: String,
}

/// Session haritasının kalıcı deposu.
///
/// Uygulamalar: [`InMemorySessionStore`] (test/yerleşik) ve
/// [`crate::storage::KvSessionStore`] (hermes-storage `kv` + `sessions`).
#[async_trait]
pub trait SessionStore: Send + Sync {
    /// Anahtarın mevcut session'ı (yoksa `None`).
    ///
    /// # Hatalar
    /// Depolama erişim hatası — [`GatewayError::Storage`].
    async fn load(&self, key: &RoutingKey) -> Result<Option<String>, GatewayError>;

    /// Anahtarı session'a yazar (upsert).
    ///
    /// # Hatalar
    /// Depolama erişim hatası — [`GatewayError::Storage`].
    async fn save(
        &self,
        key: &RoutingKey,
        session_id: &str,
        context: &RoutingContext,
    ) -> Result<(), GatewayError>;
}

/// In-memory store (test/yerleşik; süreç yaşıyor iken geçerli).
#[derive(Debug, Default)]
pub struct InMemorySessionStore {
    map: Mutex<HashMap<String, String>>,
}

impl InMemorySessionStore {
    /// Yeni boş store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl SessionStore for InMemorySessionStore {
    async fn load(&self, key: &RoutingKey) -> Result<Option<String>, GatewayError> {
        match self.map.lock() {
            Ok(map) => Ok(map.get(&key.to_string()).cloned()),
            Err(_) => Err(GatewayError::Storage("session map mutex zehirlendi".into())),
        }
    }

    async fn save(
        &self,
        key: &RoutingKey,
        session_id: &str,
        _context: &RoutingContext,
    ) -> Result<(), GatewayError> {
        match self.map.lock() {
            Ok(mut map) => {
                map.insert(key.to_string(), session_id.to_owned());
                Ok(())
            }
            Err(_) => Err(GatewayError::Storage("session map mutex zehirlendi".into())),
        }
    }
}

/// Yönlendirme sonucu.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionRoute {
    /// Session kimliği.
    pub session_id: String,
    /// Bu çağrı yeni session'ı mı oluşturdu (true) yoksa buldu mu (false)?
    pub created: bool,
}

/// `(kanal, konu)` → session yönlendirici.
pub struct SessionRouter {
    scope: SessionScope,
    store: Arc<dyn SessionStore>,
    cache: Mutex<HashMap<RoutingKey, String>>,
}

impl std::fmt::Debug for SessionRouter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // dyn store Debug olmadığından kapsam ve cache boyutu yazılır.
        let cache_size = self.cache.lock().map(|cache| cache.len()).unwrap_or(0);
        f.debug_struct("SessionRouter")
            .field("scope", &self.scope)
            .field("cache_size", &cache_size)
            .finish()
    }
}

impl SessionRouter {
    /// Yeni router.
    #[must_use]
    pub fn new(scope: SessionScope, store: Arc<dyn SessionStore>) -> Self {
        Self {
            scope,
            store,
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// Kapsam.
    #[must_use]
    pub fn scope(&self) -> SessionScope {
        self.scope
    }

    /// Mesajın yönlendirme anahtarı (kapsama göre).
    #[must_use]
    pub fn key_for(&self, incoming: &IncomingMessage) -> RoutingKey {
        match self.scope {
            SessionScope::PerChat => RoutingKey::new(&incoming.channel, &incoming.chat_id),
            SessionScope::PerUser => RoutingKey::new(&incoming.channel, &incoming.user_id),
        }
    }

    /// Mesajı session'a yönlendirir; gerekiyorsa yeni session açar.
    ///
    /// Sıra: cache → store → yarat. `session_id` UUID v7 (zaman sıralı).
    ///
    /// # Hatalar
    /// Store erişim hataları [`GatewayError::Storage`] ile yükselir.
    pub async fn route(&self, incoming: &IncomingMessage) -> Result<SessionRoute, GatewayError> {
        let key = self.key_for(incoming);

        // Hız yolu: in-memory cache.
        if let Ok(cache) = self.cache.lock()
            && let Some(session_id) = cache.get(&key)
        {
            return Ok(SessionRoute {
                session_id: session_id.clone(),
                created: false,
            });
        }

        // Kalıcı yol.
        if let Some(session_id) = self.store.load(&key).await? {
            if let Ok(mut cache) = self.cache.lock() {
                cache.insert(key, session_id.clone());
            }
            return Ok(SessionRoute {
                session_id,
                created: false,
            });
        }

        // Yarat.
        let session_id = Uuid::now_v7().to_string();
        let context = RoutingContext {
            channel: incoming.channel.clone(),
            chat_id: incoming.chat_id.clone(),
            user_id: incoming.user_id.clone(),
        };
        self.store.save(&key, &session_id, &context).await?;
        if let Ok(mut cache) = self.cache.lock() {
            cache.insert(key, session_id.clone());
        }
        Ok(SessionRoute {
            session_id,
            created: true,
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn incoming(channel: &str, chat: &str, user: &str) -> IncomingMessage {
        IncomingMessage::new(channel, chat, user, "merhaba")
    }

    #[tokio::test]
    async fn per_chat_scope_binds_same_chat_to_one_session() {
        let store = Arc::new(InMemorySessionStore::new());
        let router = SessionRouter::new(SessionScope::PerChat, store);

        let first = router
            .route(&incoming("telegram", "42", "ali"))
            .await
            .unwrap();
        assert!(first.created);

        let second = router
            .route(&incoming("telegram", "42", "veli"))
            .await
            .unwrap();
        assert!(!second.created);
        assert_eq!(first.session_id, second.session_id);

        let other_chat = router
            .route(&incoming("telegram", "43", "ali"))
            .await
            .unwrap();
        assert!(other_chat.created);
        assert_ne!(other_chat.session_id, first.session_id);
    }

    #[tokio::test]
    async fn per_user_scope_binds_same_user_across_chats() {
        let store = Arc::new(InMemorySessionStore::new());
        let router = SessionRouter::new(SessionScope::PerUser, store);

        let dm = router
            .route(&incoming("telegram", "dm1", "ali"))
            .await
            .unwrap();
        let group = router
            .route(&incoming("telegram", "grupX", "ali"))
            .await
            .unwrap();
        assert_eq!(dm.session_id, group.session_id);

        let stranger = router
            .route(&incoming("telegram", "dm1", "veli"))
            .await
            .unwrap();
        assert_ne!(stranger.session_id, dm.session_id);
    }

    #[tokio::test]
    async fn store_persists_across_router_instances() {
        let store = Arc::new(InMemorySessionStore::new());
        let router_a = SessionRouter::new(SessionScope::PerChat, store.clone());
        let first = router_a
            .route(&incoming("discord", "ch1", "u1"))
            .await
            .unwrap();

        // Yeni süreç simülasyonu: boş cache, dolu store.
        let router_b = SessionRouter::new(SessionScope::PerChat, store);
        let again = router_b
            .route(&incoming("discord", "ch1", "u1"))
            .await
            .unwrap();
        assert!(!again.created);
        assert_eq!(again.session_id, first.session_id);
    }

    #[tokio::test]
    async fn routing_key_wire_form() {
        assert_eq!(RoutingKey::new("telegram", "42").to_string(), "telegram:42");
    }
}
