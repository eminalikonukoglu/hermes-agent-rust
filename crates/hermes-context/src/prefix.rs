//! Donmuş prefix kimliği ve prompt-cache anahtarı (`docs/07-context-engine.md` §4.2, §7.5).
//!
//! KUTSAL KURAL: per-conversation prompt caching. `prefix_version` YALNIZ compression
//! tarafından [`FrozenPrefix::bump_compression`] / [`PromptCacheKey::bump_compression`]
//! ile artırılabilir; alan private'tır, doğrudan alan yazımı derlenmez (API seviyesinde
//! zorlama — `docs/07` §7.5 "visibility" notu).

use hermes_core::Message;
use sha2::{Digest, Sha256};

/// Baytların SHA-256 özetini küçük-harf hex dizgesi olarak döndürür.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// Mesaj dizisinin kanonik bayt temsili — head parmak izinin girdisi.
///
/// Seriştirme başarısız olursa (pratikte imkânsız: `Message` serde-tiplidir) boş dizi
/// döner; boşluklu-kanonik riskini `_version` tabanlı cache epoch'ları absorbe eder.
fn canonical_messages(messages: &[Message]) -> Vec<u8> {
    serde_json::to_vec(messages).unwrap_or_default()
}

/// Oturumun donmuş prefix'i: system + toolset + head satırlarının parmak izleri ve
/// yalnız compression'ın artırdığı sürüm.
///
/// Aynı turn dizisinden üretilen iki [`FrozenPrefix`] birebir aynı parmak izlerine
/// sahiptir (prefix stability testi, `docs/07` §12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrozenPrefix {
    /// System mesajının (prompt + tools[] şema metni) SHA-256 hex özeti.
    pub system_sha256: String,
    /// Toolset parmak izi (enabled tool şemalarının kanonik serileştirmesinin özeti).
    pub toolset_sha256: String,
    /// Head satırlarının (protect_first_n dahil) SHA-256 hex özeti.
    pub head_messages_sha256: String,
    /// Prefix sürümü — YALNIZ compression artırır; doğrudan yazım derlenmez.
    prefix_version: u64,
}

impl FrozenPrefix {
    /// İlk sürüm (v1): oturum başında dondurulan prefix.
    pub const INITIAL_VERSION: u64 = 1;

    /// Verilen parmak izlerinden v1 prefix kurar.
    pub fn new(
        system_sha256: String,
        toolset_sha256: String,
        head_messages_sha256: String,
    ) -> Self {
        Self {
            system_sha256,
            toolset_sha256,
            head_messages_sha256,
            prefix_version: Self::INITIAL_VERSION,
        }
    }

    /// Turn dizisinden prefix'i hesaplar: system + toolset + head satırları hash'lenir.
    ///
    /// Aynı `(system, toolset, head)` girdisi her zaman aynı parmak izlerini üretir
    /// (determinizm — cache istikrarının temeli).
    pub fn compute(
        system_prompt: &str,
        toolset_fingerprint: &str,
        head_messages: &[Message],
    ) -> Self {
        Self::new(
            sha256_hex(system_prompt.as_bytes()),
            sha256_hex(toolset_fingerprint.as_bytes()),
            sha256_hex(&canonical_messages(head_messages)),
        )
    }

    /// Prefix sürümü.
    pub fn prefix_version(&self) -> u64 {
        self.prefix_version
    }

    /// Compression taahhüdünün sürüm artışı — tek onaylı yol.
    ///
    /// Diğer hiçbir kod bu alanı yazamaz (private alan + yalnız bu metot). Yeni sürümü
    /// döndürür; compression sonrası yeni [`PromptCacheKey`] bu değerle kurulur.
    pub fn bump_compression(&mut self) -> u64 {
        self.prefix_version += 1;
        self.prefix_version
    }
}

/// Cache anahtarı: sağlayıcı cache kapsamı (provider + model + hesap) + bizim frozen
/// prefix kimliğimiz (`docs/07` §4.2).
///
/// İki ardışık isteğin aynı anahtara sahip olması, prefix'in byte-birebir aynı olduğu
/// anlamına gelir: suffix ne kadar büyürse büyüsün, prefix pahalı input fiyatından
/// cache-read olarak geçer.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PromptCacheKey {
    /// Sağlayıcı kimliği (örn. `anthropic`).
    pub provider: String,
    /// Model kimliği — cache sağlayıcı tarafında model-kapsamlıdır.
    pub model: String,
    /// Credential/hesap kapsamı — rotasyon anahtarı bilinçli olarak bozar (madde 6).
    pub credential_scope: String,
    /// [`FrozenPrefix::system_sha256`] kopyası.
    pub system_hash: String,
    /// [`FrozenPrefix::toolset_sha256`] kopyası.
    pub toolset_hash: String,
    /// Prefix sürümü — YALNIZ compression artırır; doğrudan yazım derlenmez.
    prefix_version: u64,
}

impl PromptCacheKey {
    /// v1 anahtarı kurar (oturum başı dondurma).
    pub fn new(
        provider: impl Into<String>,
        model: impl Into<String>,
        credential_scope: impl Into<String>,
        system_hash: impl Into<String>,
        toolset_hash: impl Into<String>,
    ) -> Self {
        Self {
            provider: provider.into(),
            model: model.into(),
            credential_scope: credential_scope.into(),
            system_hash: system_hash.into(),
            toolset_hash: toolset_hash.into(),
            prefix_version: FrozenPrefix::INITIAL_VERSION,
        }
    }

    /// Prefix sürümü.
    pub fn prefix_version(&self) -> u64 {
        self.prefix_version
    }

    /// Compression taahhüdünün sürüm artışı — tek onaylı yol (`FrozenPrefix` ile aynı kural).
    pub fn bump_compression(&mut self) -> u64 {
        self.prefix_version += 1;
        self.prefix_version
    }
}

impl std::fmt::Display for PromptCacheKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{provider}:{model}:{scope}:sys={system}:tools={tools}:v{version}",
            provider = self.provider,
            model = self.model,
            scope = self.credential_scope,
            system = self.system_hash,
            tools = self.toolset_hash,
            version = self.prefix_version,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hermes_core::{ContentBlock, Role};

    /// Turn dizisi kurucu — deterministik test transkripti.
    fn turn(id: &str, text: &str) -> Message {
        Message {
            id: id.to_owned(),
            role: Role::User,
            content: vec![ContentBlock::Text {
                text: text.to_owned(),
            }],
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }

    fn sample_head() -> Vec<Message> {
        vec![
            turn("t1", "ilk kullanıcı satırı"),
            turn("t2", "ikinci satır"),
        ]
    }

    #[test]
    fn same_turn_sequence_yields_identical_hashes() {
        let head = sample_head();
        let first = FrozenPrefix::compute("SYSTEM PROMPT", "toolset-v1", &head);
        let second = FrozenPrefix::compute("SYSTEM PROMPT", "toolset-v1", &head);
        assert_eq!(first, second);
        assert_eq!(first.head_messages_sha256, second.head_messages_sha256);
    }

    #[test]
    fn different_turn_sequences_yield_different_hashes() {
        let first = FrozenPrefix::compute("SYSTEM PROMPT", "toolset-v1", &sample_head());
        let second =
            FrozenPrefix::compute("SYSTEM PROMPT", "toolset-v1", &[turn("t1", "farklı satır")]);
        assert_ne!(first.head_messages_sha256, second.head_messages_sha256);
    }

    #[test]
    fn system_and_toolset_change_the_fingerprint_but_not_the_version() {
        let head = sample_head();
        let base = FrozenPrefix::compute("SYSTEM PROMPT", "toolset-v1", &head);
        let other_system = FrozenPrefix::compute("BAŞKA SISTEM", "toolset-v1", &head);
        let other_tools = FrozenPrefix::compute("SYSTEM PROMPT", "toolset-v2", &head);
        assert_ne!(base.system_sha256, other_system.system_sha256);
        assert_ne!(base.toolset_sha256, other_tools.toolset_sha256);
        // Hash değişimi sürüm değişimi DEĞİLDİR: sürüm yalnız compression'ın işidir.
        assert_eq!(base.prefix_version(), other_system.prefix_version());
    }

    #[test]
    fn version_starts_at_one_and_only_compression_bumps_it() {
        let mut prefix = FrozenPrefix::compute("S", "T", &sample_head());
        assert_eq!(prefix.prefix_version(), FrozenPrefix::INITIAL_VERSION);
        assert_eq!(prefix.bump_compression(), 2);
        assert_eq!(prefix.bump_compression(), 3);

        let mut key = PromptCacheKey::new("anthropic", "claude-x", "acct-1", "sys", "tools");
        assert_eq!(key.prefix_version(), 1);
        assert_eq!(key.bump_compression(), 2);
        // NOT: `key.prefix_version = 5` derlenmez — alan private'tır (API zorlaması).
    }

    #[test]
    fn cache_keys_with_equal_fields_are_equal_and_hash_equal() {
        use std::collections::HashSet;

        let a = PromptCacheKey::new("anthropic", "claude-x", "acct-1", "sys-hash", "tool-hash");
        let b = PromptCacheKey::new("anthropic", "claude-x", "acct-1", "sys-hash", "tool-hash");
        assert_eq!(a, b);

        let mut set = HashSet::new();
        set.insert(a.clone());
        assert!(set.contains(&b));

        let rotated =
            PromptCacheKey::new("anthropic", "claude-x", "acct-2", "sys-hash", "tool-hash");
        assert_ne!(a, rotated, "credential rotasyonu anahtarı bozar (bilinçli)");
    }

    #[test]
    fn display_is_deterministic_and_component_complete() {
        let mut key =
            PromptCacheKey::new("anthropic", "claude-x", "acct-1", "sys-hash", "tool-hash");
        let rendered = key.to_string();
        assert_eq!(rendered, key.to_string(), "Display deterministiktir");
        for part in ["anthropic", "claude-x", "acct-1", "sys-hash", "tool-hash"] {
            assert!(rendered.contains(part), "{rendered} içinde {part} yok");
        }
        assert!(rendered.ends_with(":v1"));
        key.bump_compression();
        assert!(key.to_string().ends_with(":v2"), "sürüm Display'a yansır");
    }
}
