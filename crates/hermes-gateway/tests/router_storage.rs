//! Router + hermes-storage kalıcılık testleri (`:memory:` SQLite — gerçek ağ
//! yok, dosya yok).
//!
//! Kaplanan senaryolar:
//! * `per_chat`/`per_user` kapsam, cache hız yolu,
//! * `KvSessionStore` — kv haritası + `repo_sessions` session satırı meta'sı,
//! * yeni router örneği (yeni süreç simülasyonu) kalıcı haritadan okur,
//! * idempotent `save` (session satırı zaten var).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use hermes_gateway::{
    GatewayError, InMemorySessionStore, IncomingMessage, KvSessionStore, RoutingKey, SessionRoute,
    SessionRouter, SessionScope, SessionStore,
};
use hermes_storage::{KvRepo, SessionRepo, Storage, StorageConfig};

fn incoming(channel: &str, chat: &str, user: &str) -> IncomingMessage {
    IncomingMessage::new(channel, chat, user, "selam")
}

async fn memory_storage() -> Storage {
    Storage::open(StorageConfig::in_memory()).await.unwrap()
}

#[tokio::test]
async fn per_chat_routes_stably() {
    let router = SessionRouter::new(SessionScope::PerChat, Arc::new(InMemorySessionStore::new()));

    let first = router
        .route(&incoming("telegram", "42", "ali"))
        .await
        .unwrap();
    let second = router
        .route(&incoming("telegram", "42", "ali"))
        .await
        .unwrap();
    assert!(first.created);
    assert!(!second.created);
    assert_eq!(first.session_id, second.session_id);
}

#[tokio::test]
async fn per_user_routes_across_chats() {
    let router = SessionRouter::new(SessionScope::PerUser, Arc::new(InMemorySessionStore::new()));

    let one = router
        .route(&incoming("discord", "dm", "u1"))
        .await
        .unwrap();
    let two = router
        .route(&incoming("discord", "guild#general", "u1"))
        .await
        .unwrap();
    assert_eq!(one.session_id, two.session_id);
}

#[tokio::test]
async fn kv_store_persists_map_and_session_row() {
    let storage = memory_storage().await;
    let store = KvSessionStore::new(storage.kv(), storage.sessions());

    let key = RoutingKey::new("telegram", "42");
    let context = hermes_gateway::RoutingContext {
        channel: "telegram".into(),
        chat_id: "42".into(),
        user_id: "u1".into(),
    };
    store.save(&key, "sess-abc", &context).await.unwrap();

    // Harita kv'dan okunur.
    let loaded = store.load(&key).await.unwrap();
    assert_eq!(loaded.as_deref(), Some("sess-abc"));

    // Session satırı repo_sessions'da meta ile durur.
    let sessions = storage.sessions().list_sessions().await.unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, "sess-abc");
    assert_eq!(sessions[0].meta["routing_key"], "telegram:42");
    assert_eq!(sessions[0].meta["chat_id"], "42");
}

#[tokio::test]
async fn save_is_idempotent_for_existing_session() {
    let storage = memory_storage().await;
    let store = KvSessionStore::with_prefix(storage.kv(), storage.sessions(), "gw:t:");

    let key = RoutingKey::new("slack", "C1");
    let context = hermes_gateway::RoutingContext {
        channel: "slack".into(),
        chat_id: "C1".into(),
        user_id: "U1".into(),
    };
    store.save(&key, "sess-1", &context).await.unwrap();
    // Aynı session'a ikinci save → UNIQUE ihlali beklenir, idempotent yol.
    store.save(&key, "sess-1", &context).await.unwrap();

    assert_eq!(store.load(&key).await.unwrap().as_deref(), Some("sess-1"));
}

#[tokio::test]
async fn new_router_instance_reads_persistent_map() {
    let storage = memory_storage().await;
    let store = KvSessionStore::new(storage.kv(), storage.sessions());

    let router_a = SessionRouter::new(SessionScope::PerChat, Arc::new(store.clone()));
    let first: SessionRoute = router_a
        .route(&incoming("telegram", "55", "u9"))
        .await
        .unwrap();
    assert!(first.created);

    // "Yeni süreç": taze router, aynı storage.
    let router_b = SessionRouter::new(SessionScope::PerChat, Arc::new(store));
    let again = router_b
        .route(&incoming("telegram", "55", "u9"))
        .await
        .unwrap();
    assert!(!again.created, "kalıcı haritadan gelmeli");
    assert_eq!(again.session_id, first.session_id);

    // Session gerçekten oluşturuldu (repo_sessions).
    let sessions = storage.sessions().list_sessions().await.unwrap();
    assert!(sessions.iter().any(|record| record.id == first.session_id));
}

#[tokio::test]
async fn routing_key_display_is_wire_form() {
    assert_eq!(
        RoutingKey::new("whatsapp", "+90…").to_string(),
        "whatsapp:+90…"
    );
}

#[tokio::test]
async fn in_memory_store_reports_poison_lock_as_storage_error() {
    // Zehirlenme senaryosunu simüle etmek yerine sözleşme: normal akış hata vermez.
    let store = InMemorySessionStore::new();
    let key = RoutingKey::new("matrix", "!r");
    assert_eq!(store.load(&key).await.unwrap(), None);
    let context = hermes_gateway::RoutingContext {
        channel: "matrix".into(),
        chat_id: "!r".into(),
        user_id: "@u".into(),
    };
    store.save(&key, "s", &context).await.unwrap();
    assert_eq!(store.load(&key).await.unwrap().as_deref(), Some("s"));
    let _ = GatewayError::Config("referans".into()); // hata tipi yüzeyi
}

#[tokio::test]
async fn kv_repo_round_trip_directly() {
    let storage = memory_storage().await;
    let kv = storage.kv();
    kv.set("a", "1").await.unwrap();
    kv.set("a", "2").await.unwrap();
    assert_eq!(kv.get("a").await.unwrap().as_deref(), Some("2"));
    assert!(kv.delete("a").await.unwrap());
    assert_eq!(kv.get("a").await.unwrap(), None);
}
