//! Sır yönetimi: [`SecretVault`] port'u, env tabanlı somutlaşma ve
//! `redact_secrets` maskelermesi.
//!
//! Redaction, `hermes-tools::redaction`'dan (regex tabanlı, executor çıktı
//! filtresi) **bağımsız olarak burada yeniden yazılmıştır**: bu sürüm
//! regex'siz, salt tarama tabanlıdır ve kural seti genişletilebilirdir
//! ([`SecretRules::with_keyword`] / [`SecretRules::with_prefix`]). Kural
//! mantığı `rust/redactor` README'sindeki "ön ek + değer" modelinden
//! ilham alır; kod paylaşılmaz.
//!
//! Kural seti (varsayılan):
//!
//! - Anahtar-değer biçimi: `password=…`, `api-key: …`, `token …`,
//!   `"api_key": "…"` (JSON tırnaklı anahtar dahil) vb. (büyük/küçük harf
//!   duyarsız; ayraç `=`, `:`, boşluk veya JSON tırnağı; değer tırnak
//!   içinde olabilir).
//! - Taşıma şeması: `Bearer …` / `Authorization: Bearer …` (şema sözcüğü
//!   korunur, değer maskelenir).
//! - Ön ek token'ları: `sk-…` (OpenAI tarzı), `ghp_`/`gho_`/`ghs_`
//!   (GitHub), `xoxb-`/`xoxp-`/`xoxa-`/`xoxs-` (Slack), `AIza…` (Google) —
//!   en az N devam karakteri, kelime sınırı zorunlu (`task-…` eşleşmez).
//! - Webhook: `webhook_url: …` ve `webhooks/…` bölgesini maskeler
//!   (Discord/Slack webhook sızıntı sınıfı; geniş ama fail-safe).
//!
//! Yanlış pozitifleri sınırlandırmak için değerler en az
//! [`MIN_VALUE_CHARS`] karakterdir.

use std::env;

use crate::REDACTED;

/// Maskelenecek bir değerin en az kaç karakter olması gerektiği.
/// Daha kısa değerler (`token: 42` gibi) maskelenmez.
pub const MIN_VALUE_CHARS: usize = 4;

/// `sk-` ön ekli token'larda zorunlu devam karakteri sayısı.
const SK_PREFIX_MIN_CONT: usize = 8;

/// GitHub token ön eklerinde (`ghp_` vb.) zorunlu devam karakteri sayısı.
const GH_PREFIX_MIN_CONT: usize = 8;

/// Slack token ön eklerinde (`xoxb-` vb.) zorunlu devam karakteri sayısı.
const SLACK_PREFIX_MIN_CONT: usize = 6;

/// Google API anahtarı ön ekinde (`AIza…`) zorunlu devam karakteri sayısı.
const GOOGLE_PREFIX_MIN_CONT: usize = 10;

/// Sır okuma port'u: vault arka uçları (env, dosya, OS keyring, bulut
/// secret manager) bu trait'i uygular. Dönen değer **ham**dır; asla
/// log'lanmamalıdır — log'lama yalnızca maskeli ön izleme ile yapılır.
pub trait SecretVault: Send + Sync {
    /// Anahtara karşılık gelen sırrı döndürür; yoksa `None`.
    fn get(&self, key: &str) -> Option<String>;

    /// Vault kaynağının adı (audit/log alanları için).
    fn name(&self) -> &str;
}

/// Test enjeksiyonu için sır okuyucu kapanış imzası.
type SecretLookup = std::sync::Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Ortam değişkeni tabanlı vault.
///
/// Okuma maskeli log'lanır: değerin kendisi değil, [`mask_value`] çıktısı
/// yazılır (`****XY`). Boş/whitespace değerler yok sayılır. Testler arka
/// ucu enjekte edebilir ([`EnvSecretVault::injected`]); üretim yolu
/// `std::env::var` okur.
#[derive(Clone)]
pub struct EnvSecretVault {
    prefix: Option<String>,
    /// Test enjeksiyonu: `Some` ise env yerine bu kapanış okunur.
    lookup: Option<SecretLookup>,
}

impl std::fmt::Debug for EnvSecretVault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Sır içeriği Debug çıktısına sızmamalı; yalnızca yapı bilgisi.
        f.debug_struct("EnvSecretVault")
            .field("prefix", &self.prefix)
            .finish_non_exhaustive()
    }
}

impl EnvSecretVault {
    /// Öneksiz vault: anahtar doğrudan env değişken adına eşlenir.
    #[must_use]
    pub fn new() -> Self {
        Self {
            prefix: None,
            lookup: None,
        }
    }

    /// Önekli vault: `get("API_KEY")` → `HERMES_API_KEY` gibi okur.
    #[must_use]
    pub fn with_prefix(prefix: impl Into<String>) -> Self {
        Self {
            prefix: Some(prefix.into()),
            lookup: None,
        }
    }

    /// Enjekte edilmiş okuyucuyla vault (yalnızca testler; env'e
    /// dokunmadan hit/miss/boş yollarını test etmeye yarar).
    #[cfg(test)]
    fn injected(
        prefix: Option<&str>,
        lookup: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
    ) -> Self {
        Self {
            prefix: prefix.map(str::to_owned),
            lookup: Some(std::sync::Arc::new(lookup)),
        }
    }

    /// Anahtarın çözümlenmiş env değişken adı.
    fn env_key(&self, key: &str) -> String {
        match &self.prefix {
            Some(prefix) => format!("{prefix}{key}"),
            None => key.to_owned(),
        }
    }

    /// Ham okuma: enjekte edilmiş kapanış ya da gerçek env.
    fn read_raw(&self, env_key: &str) -> Option<String> {
        match &self.lookup {
            Some(lookup) => lookup(env_key),
            None => env::var(env_key).ok().filter(|v| !v.trim().is_empty()),
        }
    }
}

impl Default for EnvSecretVault {
    fn default() -> Self {
        Self::new()
    }
}

impl SecretVault for EnvSecretVault {
    fn get(&self, key: &str) -> Option<String> {
        let env_key = self.env_key(key);
        match self.read_raw(&env_key) {
            Some(value) if !value.trim().is_empty() => {
                tracing::debug!(
                    vault = self.name(),
                    env_key = %env_key,
                    masked = %mask_value(&value),
                    "sır okundu (maskeli log)"
                );
                Some(value)
            }
            Some(_) => {
                tracing::debug!(vault = self.name(), env_key = %env_key, "sır boş, yoksayıldı");
                None
            }
            None => None,
        }
    }

    fn name(&self) -> &str {
        "env"
    }
}

/// Sır değerinin maskeli ön izlemesi: uzunluk bilgisi korunur, içerik
/// gizlenir (`****` + varsa son iki karakter). UTF-8 güvenlidir.
#[must_use]
pub fn mask_value(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.chars().count() <= 4 {
        "****".to_owned()
    } else {
        let last_two: Vec<char> = trimmed.chars().rev().take(2).collect();
        let tail: String = last_two.into_iter().rev().collect();
        format!("****{tail}")
    }
}

/// Redaction kural seti: iki liste tutulur — `keywords` (anahtar kelime +
/// değer) ve `prefixes` (ön ek + devam karakteri). [`SecretRules::builtin`]
/// standart kuralları verir; özel kurallar eklenebilir.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretRules {
    /// Uzunluk azalan sırada tutulur (uzun anahtar önce denenir).
    keywords: Vec<String>,
    prefixes: Vec<(String, usize)>,
}

impl SecretRules {
    /// Standart kural seti: bearer/api-key/sk-/password ailesi + gateway
    /// ve sağlayıcı token kalıpları.
    ///
    /// Eklenen kalıplar (Phase 4 G kara-liste taramasının bulguları):
    /// * `ghp_`/`gho_`/`ghs_` — GitHub PAT/bot/server token ön ekleri.
    /// * `xoxb-`/`xoxp-`/`xoxa-`/`xoxs-` — Slack token ailesi.
    /// * `AIza` — Google API anahtarı ön eki.
    /// * `webhook_url` / `webhooks` — Discord/Slack webhook adresleri
    ///   (gövdedeki kimlik + token bölümünü maskeler; geniş, fail-safe).
    #[must_use]
    pub fn builtin() -> Self {
        let keywords = [
            "authorization",
            "access_token",
            "refresh_token",
            "client_secret",
            "auth-token",
            "x-api-key",
            "private_key",
            "webhook_url",
            "api_key",
            "api-key",
            "apikey",
            "password",
            "secret",
            "passwd",
            "bearer",
            "webhooks",
            "token",
            "pwd",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        let prefixes = vec![
            ("sk-".to_owned(), SK_PREFIX_MIN_CONT),
            ("ghp_".to_owned(), GH_PREFIX_MIN_CONT),
            ("gho_".to_owned(), GH_PREFIX_MIN_CONT),
            ("ghs_".to_owned(), GH_PREFIX_MIN_CONT),
            ("xoxb-".to_owned(), SLACK_PREFIX_MIN_CONT),
            ("xoxp-".to_owned(), SLACK_PREFIX_MIN_CONT),
            ("xoxa-".to_owned(), SLACK_PREFIX_MIN_CONT),
            ("xoxs-".to_owned(), SLACK_PREFIX_MIN_CONT),
            // Not: ön ekler eşlemede küçük harfle karşılaştırılır; burada
            // da küçük yazılır (with_prefix normalizasyonuyla tutarlı).
            ("aiza".to_owned(), GOOGLE_PREFIX_MIN_CONT),
        ];
        Self { keywords, prefixes }
    }

    /// Ek anahtar kelime kuralı (`MY_CUSTOM_KEY=…` gibi).
    #[must_use]
    pub fn with_keyword(mut self, keyword: impl Into<String>) -> Self {
        let word = keyword.into().to_ascii_lowercase();
        // Uzun anahtarın önce denenmesi için araya yerleştir.
        let pos = self
            .keywords
            .iter()
            .position(|k| k.len() < word.len())
            .unwrap_or(self.keywords.len());
        self.keywords.insert(pos, word);
        self
    }

    /// Ek ön ek kuralı: ön ek + en az `min_cont` devam karakteri.
    ///
    /// Ön ek, eşleme tutarlılığı için ASCII küçük harfe normalize edilir.
    #[must_use]
    pub fn with_prefix(mut self, prefix: impl Into<String>, min_cont: usize) -> Self {
        self.prefixes
            .push((prefix.into().to_ascii_lowercase(), min_cont));
        self
    }

    /// Metindeki bilinen sırları [`REDACTED`] ile değiştirir.
    ///
    /// Tarama ASCII tabanlıdır; anahtar kelimeler büyük/küçük harf
    /// duyarsız eşlenir ve metindeki çok baytlı karakterler bozulmadan
    /// geçer. Anahtar kelimenin kendisi görünür kalır (audit
    /// okunabilirliği); yalnızca değer bölgesi maskelenir.
    #[must_use]
    pub fn redact(&self, text: &str) -> String {
        // ASCII küçültme bayt uzunluğunu ve indeksleri korur; eşleme
        // `lower` üzerinde, çıktı orijinal metinden üretilir.
        let lower = text.to_ascii_lowercase();
        let mut out = String::with_capacity(text.len());
        let mut i = 0usize;

        while i < text.len() {
            if let Some((start, end)) = self.match_at(&lower, text, i) {
                if start > i {
                    out.push_str(&text[i..start]);
                }
                out.push_str(REDACTED);
                i = end;
            } else {
                let step = text[i..].chars().next().map_or(1, char::len_utf8);
                out.push_str(&text[i..i + step]);
                i += step;
            }
        }
        out
    }

    /// `i` konumunda bir kural eşleşiyor mu? Varsa maskelenecek bölgenin
    /// **başlangıç ve bitiş** bayt indekslerini döndürür.
    fn match_at(&self, lower: &str, text: &str, i: usize) -> Option<(usize, usize)> {
        // Ön ek kuralları önce (kelime sınırı zorunlu); ön ek dahil
        // maskelenir.
        for (prefix, min_cont) in &self.prefixes {
            if lower[i..].starts_with(prefix.as_str()) && has_word_boundary_before(text, i) {
                if let Some(end) = consume_ident_run(text, i + prefix.len(), *min_cont) {
                    return Some((i, end));
                }
            }
        }
        // Anahtar kelime kuralları: kelime korunur, değer maskelenir.
        for keyword in &self.keywords {
            if lower[i..].starts_with(keyword.as_str()) {
                if let Some((start, end)) = consume_keyword_value(lower, i + keyword.len()) {
                    return Some((start, end));
                }
            }
        }
        None
    }
}

/// `i` konumundan önceki karakter kelime sınırı mı (start veya kelime
/// karakteri değil)? Ön ek token'larında yanlış pozitifi engeller
/// (`task-…` içindeki `sk-…`).
fn has_word_boundary_before(text: &str, i: usize) -> bool {
    if i == 0 {
        return true;
    }
    let mut prev = text[..i].chars().rev();
    prev.next()
        .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_')
}

/// `start` konumundan itibaren en az `min_cont` adet tanımlayıcı
/// karakteri (`[A-Za-z0-9_-]`) tüketir; yeterliyse bitiş indeksini döner.
fn consume_ident_run(text: &str, start: usize, min_cont: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut end = start;
    while end < bytes.len() && is_ident_byte(bytes[end]) {
        end += 1;
    }
    if end.saturating_sub(start) >= min_cont {
        Some(end)
    } else {
        None
    }
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

/// Anahtar kelime sonrası ayraç + değer bölgesini tüketir.
///
/// En az bir ayraç (`boşluk`, `=`, `:`) zorunludur; değer tırnaklı olabilir
/// veya boşluk/ayraç sonuna kadar gider. Değer `Bearer `/`Basic ` şema
/// sözcüğüyle başlıyorsa şema korunur ve devamı maskelenir. Değer
/// [`MIN_VALUE_CHARS`]'ten kısaysa eşleşme sayılmaz. Dönüş: maskelenecek
/// bölgenin (başlangıç, bitiş) indeksleri.
fn consume_keyword_value(lower: &str, mut j: usize) -> Option<(usize, usize)> {
    let bytes = lower.as_bytes();
    let mut separators = 0usize;
    // JSON tırnağı ve yol ayracı da ayardır: `"password": "x"` ve
    // `webhooks/123456/…` (çıplak webhook URL'i) biçimlerini kapatır.
    while j < bytes.len() && matches!(bytes[j], b' ' | b'\t' | b'=' | b':' | b'"' | b'/') {
        separators += 1;
        j += 1;
    }
    if separators == 0 {
        return None;
    }

    // Tırnaklı değer: kapanış tırnağına kadar (satır sonu güvenli).
    if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
        let quote = bytes[j];
        let mut end = j + 1;
        while end < bytes.len() && bytes[end] != quote && bytes[end] != b'\n' {
            end += 1;
        }
        if end >= bytes.len() || bytes[end] == b'\n' {
            return None; // kapanış yok — maskeleme yapma (belirsiz bölge)
        }
        let inner = end.saturating_sub(j + 1);
        return (inner >= MIN_VALUE_CHARS).then_some((j, end + 1));
    }

    // "Bearer "/"Basic " şema öneki korunur.
    let mut start = j;
    for scheme in ["bearer ", "basic "] {
        if lower[j..].starts_with(scheme) {
            j += scheme.len();
            start = j;
            break;
        }
    }

    // Düz değer: durma karakterine kadar.
    let mut end = j;
    while end < bytes.len() && is_value_byte(bytes[end]) {
        end += 1;
    }
    (end.saturating_sub(start) >= MIN_VALUE_CHARS).then_some((start, end))
}

/// Düz değer karakterleri: harf/rakam ve `-_.+/:~` (URL/base64 dostu).
fn is_value_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'+' | b'/' | b':' | b'~')
}

/// Standart kural setiyle metni maskeler: tüm bilinen sır kalıpları
/// [`REDACTED`] olur.
///
/// ```rust
/// use hermes_security::redact_secrets;
///
/// let out = redact_secrets("login: password=hunter2 yardımıyla");
/// assert!(out.contains("[REDACTED]"));
/// assert!(out.contains("yardımıyla"));
/// ```
#[must_use]
pub fn redact_secrets(text: &str) -> String {
    static RULES: std::sync::OnceLock<SecretRules> = std::sync::OnceLock::new();
    RULES.get_or_init(SecretRules::builtin).redact(text)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn masks_bearer_tokens_and_keeps_scheme_word() {
        let out = redact_secrets("Authorization: Bearer abc123XYZdefg456");
        assert!(out.contains("Bearer [REDACTED]"), "çıktı: {out}");
        assert!(!out.contains("abc123XYZdefg456"), "çıktı: {out}");

        // Tek başına "Bearer …" da maskelenir.
        let out = redact_secrets("bearer Zz9_8xYtTokenValue");
        assert!(out.contains("[REDACTED]"), "çıktı: {out}");
    }

    #[test]
    fn masks_api_key_variants() {
        for line in [
            "api-key: AbCdEf123456",
            "API_KEY=AbCdEf123456",
            "x-api-key: AbCdEf123456",
            "apikey AbCdEf123456",
        ] {
            let out = redact_secrets(line);
            assert!(!out.contains("AbCdEf123456"), "satır maskelenmedi: {out}");
            assert!(out.contains("[REDACTED]"), "satır: {out}");
        }
    }

    #[test]
    fn masks_sk_prefixed_tokens_with_boundary() {
        let out = redact_secrets("anahtar: sk-proj-abcdef1234567890");
        assert!(!out.contains("abcdef1234567890"), "çıktı: {out}");

        // Kelime sınırı olmadan (`task-…`) eşleşme YOK.
        let keep = redact_secrets("task-description yazıldı");
        assert_eq!(keep, "task-description yazıldı");

        // Kısa devam karakteri eşleşmez (yanlış pozitif koruması).
        let short = redact_secrets("sk-abc");
        assert_eq!(short, "sk-abc");
    }

    #[test]
    fn masks_password_forms_including_quoted_values() {
        let out = redact_secrets("password=hunter2hunter2");
        assert_eq!(out, "password=[REDACTED]");

        let spaced = redact_secrets("db.password = 's3cr3t value'");
        assert!(!spaced.contains("s3cr3t value"), "çıktı: {spaced}");
        assert!(spaced.contains('['), "çıktı: {spaced}");

        // Ayraçsız/çok kısa değer maskelenmez.
        assert_eq!(redact_secrets("tokens: 42"), "tokens: 42");
        assert_eq!(redact_secrets("passwordless login"), "passwordless login");
    }

    #[test]
    fn multibyte_text_passes_through_untouched() {
        let text = "kullanıcı şifresi yok; Türkçe ğşİç karakterler güvende";
        assert_eq!(redact_secrets(text), text);
    }

    #[test]
    fn custom_rules_extend_builtin_set() {
        let rules = SecretRules::builtin()
            .with_keyword("MY_CUSTOM_KEY")
            .with_prefix("xoxb-", 6);
        let out = rules.redact("MY_CUSTOM_KEY: supersecretvalue ve xoxb-123456789 token");
        assert!(!out.contains("supersecretvalue"), "çıktı: {out}");
        assert!(!out.contains("xoxb-123456789"), "çıktı: {out}");

        // Standart set özel kuralı bilmez.
        let plain = redact_secrets("MY_CUSTOM_KEY: supersecretvalue");
        assert!(plain.contains("supersecretvalue"), "çıktı: {plain}");
    }

    #[test]
    fn authorization_basic_masks_credentials() {
        let out = redact_secrets("authorization: Basic dXNlcm5hbWU6cGFzc3dvcmQ=");
        assert!(out.contains("[REDACTED]"), "çıktı: {out}");
        assert!(!out.contains("dXNlcm5hbWU6cGFzc3dvcmQ"), "çıktı: {out}");
    }

    #[test]
    fn unterminated_quote_is_left_alone() {
        // Kapanış tırnağı yoksa bölge belirsizdir; maskeleme yapılmaz.
        let text = "password = \"açık uçlu";
        assert_eq!(redact_secrets(text), text);
    }

    #[test]
    fn env_vault_reads_and_masks_logs() {
        let vault = EnvSecretVault::injected(None, |key| match key {
            "OPENAI_API_KEY" => Some("süper-sır-değer-1234".to_owned()),
            _ => None,
        });
        assert_eq!(
            vault.get("OPENAI_API_KEY").as_deref(),
            Some("süper-sır-değer-1234")
        );
        assert!(vault.get("yok").is_none());
        assert_eq!(vault.name(), "env");

        // Maskeli ön izleme ham değeri göstermez.
        assert_eq!(mask_value("süper-sır-değer-1234"), "****34");
        assert_eq!(mask_value("ab"), "****");
        // UTF-8 güvenli: çok baytlı son karakter bölünmez.
        assert_eq!(mask_value("şifregizli"), "****li");
    }

    #[test]
    fn env_vault_treats_blank_as_missing() {
        let vault = EnvSecretVault::injected(Some("HERMES_"), |key| match key {
            "HERMES_EMPTY_SECRET" => Some("   ".to_owned()),
            "HERMES_REAL_SECRET" => Some("gerçek-sır-değer-9876".to_owned()),
            _ => None,
        });
        assert!(vault.get("EMPTY_SECRET").is_none());
        assert_eq!(
            vault.get("REAL_SECRET").as_deref(),
            Some("gerçek-sır-değer-9876")
        );
        // Önek yoksa lookup ham adı alır; öneksiz vault farklı davranır.
        assert!(EnvSecretVault::new().get("REAL_SECRET").is_none());
    }

    #[test]
    fn vault_debug_does_not_leak_values() {
        let vault = EnvSecretVault::injected(None, |_| Some("gizli".to_owned()));
        let debug = format!("{vault:?}");
        assert!(!debug.contains("gizli"), "Debug sızmış: {debug}");
        assert!(debug.contains("EnvSecretVault"));
    }

    #[test]
    fn trait_object_usage_works() {
        let vault: Box<dyn SecretVault> = Box::new(EnvSecretVault::new());
        assert_eq!(vault.name(), "env");
        assert!(vault.get("yok_boyle_env_anahtari").is_none());
    }

    #[test]
    fn long_token_edge_cases() {
        // JWT benzeri uzun değer token anahtarıyla maskelenir.
        let out = redact_secrets("access_token eyJhbGciOiJIUzI1NiJ9.payload.signature");
        assert!(!out.contains("eyJhbGciOiJIUzI1NiJ9"), "çıktı: {out}");

        // Değer ayraçlara/boşluğa kadar gider.
        let out = redact_secrets("token=abc123def, sonraki");
        assert!(out.contains("token=[REDACTED]"), "çıktı: {out}");
        assert!(out.contains("sonraki"));
    }

    #[test]
    fn json_quoted_keys_are_matched() {
        // Kara-liste bulgusu: JSON tırnaklı anahtar → ayraç tırnağı içerir.
        let out = redact_secrets(r#"{"password": "hunter2hunter2", "n": 1}"#);
        assert!(!out.contains("hunter2hunter2"), "çıktı: {out}");

        let spaced = redact_secrets(r#"{"db_password" : "s3cret-value-x"}"#);
        assert!(!spaced.contains("s3cret-value-x"), "çıktı: {spaced}");
    }

    #[test]
    fn gateway_provider_prefix_families() {
        // GitHub PAT/bot/server token'ları.
        let gh = redact_secrets("pull via ghp_AbCdEfGh123456789012 token");
        assert!(!gh.contains("AbCdEfGh123456789012"), "çıktı: {gh}");
        // Slack bot token'ı.
        let slack = redact_secrets("xoxb-123456789012-1234567890123-AbCdEf");
        assert!(!slack.contains("123456789012"), "çıktı: {slack}");
        // Google API anahtarı.
        let google = redact_secrets("key=AIzaSyD1234567890abcdefghijklmnopqrstu");
        assert!(!google.contains("AIzaSyD1234567890"), "çıktı: {google}");

        // Kısa devam karakteri yanlış pozitif koruması: rastgele "AIza" metni.
        assert_eq!(redact_secrets("AIza kısa"), "AIza kısa");
    }

    #[test]
    fn webhook_fields_are_masked() {
        // JSON alan biçimi: webhook_url tırnaklı değer tamamen maskelenir.
        let json = redact_secrets(
            r#"{"webhook_url": "https://discord.com/api/webhooks/1234567890/AbCdEfGhIjKl"}"#,
        );
        assert!(!json.contains("AbCdEfGhIjKl"), "çıktı: {json}");
        assert!(!json.contains("1234567890/AbCdEfGh"), "çıktı: {json}");

        // Çıplak URL biçimi: "webhooks" anahtar sözcüğü kimlik+token bölgesini
        // kapatır.
        let bare = redact_secrets("https://discord.com/api/webhooks/1234567890/AbCdEfGhIjKlMnOp");
        assert!(!bare.contains("AbCdEfGhIjKlMnOp"), "çıktı: {bare}");

        // Negatif: sıradan URL'ler ve kısa değerler maskeLENMEZ.
        assert_eq!(
            redact_secrets("bkz https://example.com/docs?x=1"),
            "bkz https://example.com/docs?x=1"
        );
        assert_eq!(redact_secrets("webhooks: 42"), "webhooks: 42");
    }
}
