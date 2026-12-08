//! Kimlik çözümleme (PLAN §11 "Identity resolution").
//!
//! Platform-özik kullanıcı kimliği (`user_id`) + ham payload içinden
//! çıkarılabilen profil bilgisi, hub'ın ve yetkilendirmenin kullandığı
//! kurallı kimliğe ([`ResolvedIdentity`]) çevrilir. v0 kapsamı **salt
//! payload-okuma**dır: platform API'sine ek çağrı (Slack `users.info`,
//! Discord member lookup, Matrix profile) gerektiren zenginleştirmeler
//! `IdentityResolver` port'uyla dışarıya bırakılır.
//!
//! Kurallı kullanıcı anahtarı biçimi: `"{kanal}:{kullanıcı_id}"` —
//! kanallar arası çakışmayı engeller (iki platformda "42" aynı kişi
//! değildir) ve [`crate::router::RoutingKey`] gösterimiyle uyumludur.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::message::IncomingMessage;

/// Sohbet türü (grup/DM ayrımı; authz ve routing politikaları için).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatKind {
    /// Bire bir özel mesaj.
    Direct,
    /// Grup/kanal/oda.
    Group,
    /// Belirsiz — payload tür bildirmiyor ya da ek API çağrısı gerekiyor.
    #[default]
    Unknown,
}

/// Çözümlenmiş kimlik.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedIdentity {
    /// Kurallı kullanıcı anahtarı (`"{kanal}:{kullanıcı}"`).
    pub canonical_user: String,
    /// Payload'dan çıkarılabilen görünen ad (yoksa `None`).
    pub display_name: Option<String>,
    /// Sohbet türü.
    pub chat_kind: ChatKind,
}

/// Kimlik çözümleyici sözleşmesi (senkron: yalnız payload okur).
pub trait IdentityResolver: Send + Sync {
    /// Gelen mesajın kurallı kimliğini üretir.
    fn resolve(&self, incoming: &IncomingMessage) -> ResolvedIdentity;
}

/// Yerleşik çözümleyici: kurallı anahtar + payload-özik görünen ad/tür.
///
/// Platform eşlemeleri (bkz. `crate::payload` parser'larının `raw` sözleşmesi):
/// * telegram — `message.from.{first_name,last_name,username}`; `chat.type`
///   `private` → Direct, `group`/`supergroup`/`channel` → Group.
/// * discord — `d.author.{global_name,username}`; DM tespiti ek API ister →
///   Unknown.
/// * slack — `event.channel` öneki `D` → Direct, `C`/`G` → Group; ad için API
///   gerekir → None.
/// * matrix — görünen ad API ister → None; DM/oda ayrımı `m.direct` ister →
///   Unknown.
/// * whatsapp — parser'ın `raw["display_name"]`'a yazdığı profil adı;
///   WhatsApp doğrudan (DM) → Direct.
/// * webhook/ötekiler — `raw["display_name"]` opsiyonel; Unknown.
#[derive(Debug, Clone, Copy, Default)]
pub struct DefaultIdentityResolver;

impl IdentityResolver for DefaultIdentityResolver {
    fn resolve(&self, incoming: &IncomingMessage) -> ResolvedIdentity {
        ResolvedIdentity {
            canonical_user: format!("{}:{}", incoming.channel, incoming.user_id),
            display_name: display_name_from_raw(&incoming.channel, &incoming.raw),
            chat_kind: chat_kind_from_raw(&incoming.channel, &incoming.raw),
        }
    }
}

/// Ham payload'dan platform-özik görünen ad çıkarır.
fn display_name_from_raw(channel: &str, raw: &serde_json::Value) -> Option<String> {
    let pick = |pointer: &str| -> Option<String> {
        raw.pointer(pointer)
            .and_then(serde_json::Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    match channel {
        "telegram" => {
            let base = raw.pointer("/message/from")?;
            let first = base.get("first_name").and_then(serde_json::Value::as_str)?;
            let last = base
                .get("last_name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            let name = if last.is_empty() {
                first.to_owned()
            } else {
                format!("{first} {last}")
            };
            Some(name).filter(|value| !value.is_empty())
        }
        "discord" => pick("/d/author/global_name").or_else(|| pick("/d/author/username")),
        "whatsapp" => pick("/display_name"),
        _ => pick("/display_name"),
    }
}

/// Ham payload'dan sohbet türü çıkarır.
fn chat_kind_from_raw(channel: &str, raw: &serde_json::Value) -> ChatKind {
    match channel {
        "telegram" => match raw.pointer("/message/chat/type").and_then(|v| v.as_str()) {
            Some("private") => ChatKind::Direct,
            Some("group") | Some("supergroup") | Some("channel") => ChatKind::Group,
            _ => ChatKind::Unknown,
        },
        // Slack kanal kimlikleri: `D…` bire bir, `C…` kanal, `G…` grup.
        "slack" => match raw.pointer("/event/channel").and_then(|v| v.as_str()) {
            Some(value) if value.starts_with('D') => ChatKind::Direct,
            Some(value) if value.starts_with('C') || value.starts_with('G') => ChatKind::Group,
            _ => ChatKind::Unknown,
        },
        "whatsapp" => ChatKind::Direct,
        _ => ChatKind::Unknown,
    }
}

/// Erişim politikası (PLAN §11 "Authentication/Authorization" v0 yüzeyi).
///
/// Kurallı kullanıcı anahtarları ([`ResolvedIdentity::canonical_user`])
/// üzerinden çalışır. `AllowList` **deny-by-default**tur: listede olmayan
/// herkes sessizce düşürülür (hub `warn` loglar). Kimlik doğrulama
/// (webhook secret/HMAC) alıcı katmanındadır ([`crate::inbound`]); bu
/// politika ondan sonraki **yetkilendirme** kademesidir.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum AccessPolicy {
    /// Herkes konuşabilir (v0 varsayılanı; gözetimli kurulumlar için).
    #[default]
    AllowAll,
    /// Yalnızca kurallı anahtarları listelenen kullanıcılar konuşabilir.
    AllowList(BTreeSet<String>),
}

impl AccessPolicy {
    /// Kurallı anahtar listesinden AllowList politikası kurar.
    pub fn allow_users<I, S>(users: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self::AllowList(users.into_iter().map(Into::into).collect())
    }

    /// Anahtar politikaya göre konuşabilir mi?
    #[must_use]
    pub fn allows(&self, canonical_user: &str) -> bool {
        match self {
            Self::AllowAll => true,
            Self::AllowList(list) => list.contains(canonical_user),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use serde_json::json;

    fn incoming(channel: &str, user: &str, raw: serde_json::Value) -> IncomingMessage {
        IncomingMessage::new(channel, "chat-1", user, "selam").with_raw(raw)
    }

    #[test]
    fn canonical_user_is_channel_scoped() {
        let resolver = DefaultIdentityResolver;
        let telegram = resolver.resolve(&incoming("telegram", "42", json!({})));
        assert_eq!(telegram.canonical_user, "telegram:42");
        let discord = resolver.resolve(&incoming("discord", "42", json!({})));
        assert_ne!(discord.canonical_user, telegram.canonical_user);
    }

    #[test]
    fn telegram_display_name_and_chat_kind() {
        let resolver = DefaultIdentityResolver;
        let group = resolver.resolve(&incoming(
            "telegram",
            "42",
            json!({
                "message": {
                    "from": { "id": 42, "first_name": "Ayşe", "last_name": "Yılmaz" },
                    "chat": { "id": -100, "type": "supergroup" }
                }
            }),
        ));
        assert_eq!(group.display_name.as_deref(), Some("Ayşe Yılmaz"));
        assert_eq!(group.chat_kind, ChatKind::Group);

        let dm = resolver.resolve(&incoming(
            "telegram",
            "42",
            json!({ "message": { "from": { "id": 42, "first_name": "Ayşe" }, "chat": { "id": 42, "type": "private" } } }),
        ));
        assert_eq!(dm.display_name.as_deref(), Some("Ayşe"));
        assert_eq!(dm.chat_kind, ChatKind::Direct);
    }

    #[test]
    fn discord_prefers_global_name_and_is_unknown_kind() {
        let resolver = DefaultIdentityResolver;
        let resolved = resolver.resolve(&incoming(
            "discord",
            "u-5",
            json!({ "d": { "author": { "id": "u-5", "global_name": "kerem", "username": "kerem_dev" } } }),
        ));
        assert_eq!(resolved.display_name.as_deref(), Some("kerem"));
        assert_eq!(resolved.chat_kind, ChatKind::Unknown);

        let fallback = resolver.resolve(&incoming(
            "discord",
            "u-5",
            json!({ "d": { "author": { "id": "u-5", "username": "kerem_dev" } } }),
        ));
        assert_eq!(fallback.display_name.as_deref(), Some("kerem_dev"));
    }

    #[test]
    fn slack_channel_prefixes_split_dm_and_group() {
        let resolver = DefaultIdentityResolver;
        let dm = resolver.resolve(&incoming(
            "slack",
            "U1",
            json!({ "event": { "channel": "D0123" } }),
        ));
        assert_eq!(dm.chat_kind, ChatKind::Direct);
        let channel = resolver.resolve(&incoming(
            "slack",
            "U1",
            json!({ "event": { "channel": "C0123" } }),
        ));
        assert_eq!(channel.chat_kind, ChatKind::Group);
        assert_eq!(channel.display_name, None, "Slack adı API ister");
    }

    #[test]
    fn whatsapp_is_direct_with_profile_name() {
        let resolver = DefaultIdentityResolver;
        let resolved = resolver.resolve(&incoming(
            "whatsapp",
            "90555",
            json!({ "display_name": "Ali" }),
        ));
        assert_eq!(resolved.display_name.as_deref(), Some("Ali"));
        assert_eq!(resolved.chat_kind, ChatKind::Direct);
    }

    #[test]
    fn generic_raw_display_name_optional() {
        let resolver = DefaultIdentityResolver;
        let with_name = resolver.resolve(&incoming(
            "webhook",
            "u",
            json!({ "display_name": "Servis" }),
        ));
        assert_eq!(with_name.display_name.as_deref(), Some("Servis"));
        let without = resolver.resolve(&incoming("webhook", "u", json!({})));
        assert_eq!(without.display_name, None);
        assert_eq!(without.chat_kind, ChatKind::Unknown);
    }

    #[test]
    fn allow_list_policy_denies_by_default() {
        let policy = AccessPolicy::allow_users(["telegram:42"]);
        assert!(policy.allows("telegram:42"));
        assert!(!policy.allows("telegram:43"));
        assert!(!policy.allows("discord:42"), "kanal öneki ayrıştırır");
        assert!(AccessPolicy::AllowAll.allows("kim:olursa"));
    }
}
