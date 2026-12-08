//! API key → scope RBAC modeli ve anahtar-başına hız sınırı (PLAN §14).
//!
//! PLAN §14 güvenlik tablosunun "Authentication: API keys" + "Authorization:
//! RBAC" satırlarının v0 karşılığı:
//!
//! - [`ApiKey`]: Bearer anahtarı + görünen ad + [`ApiScope`] kümesi +
//!   opsiyonel [`RateLimit`].
//! - [`ApiScope`]: endpoint başına kapsam (`chat`, `responses`, `models`).
//!   Kapsamı olmayan anahtar 403 alır (`permission_error` /
//!   `insufficient_permissions`).
//! - [`RateLimiter`]: anahtar başına **sabit pencere** sayacı; pencere
//!   aşılırsa 429 döner (`rate_limit_error` / `rate_limit_exceeded`) ve
//!   yanıt `Retry-After` başlığı taşır.
//!
//! Kimlik doğrulama modları ([`crate::auth::AuthConfig`]):
//!
//! 1. **RBAC modu** (`with_keys` ile en az bir anahtar): Bearer, anahtar
//!    tablosunda eşleşmek ZORUNDADIR; kapsam ve hız sınırı anahtar
//!    politikasından gelir.
//! 2. **Eski tekil token modu** (`token` set, anahtar yok): tüm kapsamlar
//!    açık ([`Principal::FullAccess`]); anahtar olmadığından hız sınırı yoktur
//!    (geçmiş davranış korunur).
//! 3. **Dev modu** (hiçbiri yok): açık erişim; kimlik yoktur, hız sınırı
//!    uygulanamaz (crate dokümantasyonundaki bilinçli dev kolaylığı).
//!
//! Testler offline'dır: [`RateLimiter::admit`] saatten bağımsız bir
//! `now_unix` alır; pencere geçişleri sentetik zamanla denenir.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use crate::ct::constant_time_eq;

/// Endpoint kapsamları (RBAC izin birimi).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ApiScope {
    /// `POST /v1/chat/completions`.
    ChatCompletions,
    /// `POST /v1/responses`.
    Responses,
    /// `GET /v1/models`.
    Models,
}

impl ApiScope {
    /// Kapsamın config dizgesi karşılığı.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::ChatCompletions => "chat",
            Self::Responses => "responses",
            Self::Models => "models",
        }
    }

    /// Config dizgesinden kapsam çözümler; bilinmeyen dizge `None`.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "chat" => Some(Self::ChatCompletions),
            "responses" => Some(Self::Responses),
            "models" => Some(Self::Models),
            _ => None,
        }
    }
}

/// Tüm kapsamlar (eski tekil token / dev modunun verdiği yetki seti).
#[must_use]
pub fn all_scopes() -> BTreeSet<ApiScope> {
    BTreeSet::from([
        ApiScope::ChatCompletions,
        ApiScope::Responses,
        ApiScope::Models,
    ])
}

/// Anahtar-başına hız sınırı: sabit pencere (`window_secs`) başına en fazla
/// `requests_per_window` istek.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimit {
    /// Pencere başına istek tavanı.
    pub requests_per_window: u32,
    /// Pencere uzunluğu (saniye).
    pub window_secs: u64,
}

impl Default for RateLimit {
    fn default() -> Self {
        // 60 istek / 60 s: makul bir varsayılan; config ile değiştirilir.
        Self {
            requests_per_window: 60,
            window_secs: 60,
        }
    }
}

impl RateLimit {
    /// Sınırı doğrular: pencere pozitif, tavan pozitif.
    pub fn validate(&self) -> Result<(), String> {
        if self.window_secs == 0 {
            return Err("rate limit penceresi sıfır olamaz".to_owned());
        }
        if self.requests_per_window == 0 {
            return Err("rate limit tavanı sıfır olamaz".to_owned());
        }
        Ok(())
    }
}

/// Hız sınırı kararı.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission {
    /// İstek kabul edildi; pencerede kalan izin sayısı.
    Allowed {
        /// Kalan istek izni.
        remaining: u32,
    },
    /// Pencere tavanı doldu; `retry_after_secs` saniye sonra yeniden dene.
    Limited {
        /// `Retry-After` başlığı için saniye (en az 1).
        retry_after_secs: u64,
    },
}

/// Sabit-pencere sayaç durumu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WindowState {
    /// Pencere dizini (`now_unix / window_secs`).
    window: u64,
    /// Bu pencerede harcanan izin sayısı.
    count: u32,
}

/// Anahtar-başına hız sınırlayıcı: `principal → pencere sayacı` haritası.
///
/// İç durum `Arc`'la taşınır; `RateLimiter` **klonlandığında** sayaç havuzu
/// paylaşılmaya devam eder — böylece `AuthConfig::clone()` üzerinden
/// üretilen AppState kopyaları tek pencere setini sayar.
#[derive(Debug, Default, Clone)]
pub struct RateLimiter {
    windows: Arc<Mutex<HashMap<String, WindowState>>>,
}

impl RateLimiter {
    /// Boş sınırlayıcı.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Bir isteğin iznini sorar ve izinliyse sayacı artırır (atomik).
    ///
    /// `principal`: sayaç anahtarı (API anahtarının görünen adı). Saf
    /// `now_unix` parametresi testleri zamandan bağımsız kılar.
    pub fn admit(&self, principal: &str, limit: &RateLimit, now_unix: u64) -> Admission {
        if let Err(reason) = limit.validate() {
            // Geçersiz sınır konfigürasyonu: kural "reddet" değil "izin ver"
            // değildir — bu bir programlama hatasıdır; loglanır ve istek
            // sınırsız kabul edilir (fail-open, tek alan adı hatası).
            tracing::warn!(principal = %principal, reason = %reason, "geçersiz rate limit; sınır uygulanmadı");
            return Admission::Allowed {
                remaining: u32::MAX,
            };
        }
        let window_len = limit.window_secs;
        let current = now_unix / window_len;
        let mut windows = match self.windows.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let state = windows.entry(principal.to_owned()).or_insert(WindowState {
            window: current,
            count: 0,
        });
        if state.window != current {
            // Yeni pencere: sayaç sıfırdan başlar.
            state.window = current;
            state.count = 0;
        }
        if state.count >= limit.requests_per_window {
            let elapsed = now_unix % window_len;
            let retry_after_secs = (window_len - elapsed).max(1);
            return Admission::Limited { retry_after_secs };
        }
        state.count += 1;
        Admission::Allowed {
            remaining: limit.requests_per_window.saturating_sub(state.count),
        }
    }
}

/// API anahtarı: Bearer değeri + kapsam kümesi + opsiyonel hız sınırı.
///
/// `Debug` kasıtlı olarak elle yazılmıştır: Bearer değeri asla log'a/Debug
/// çıktısına sızamaz (yalnız ad ve kapsam boyutu görünür).
#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey {
    /// Bearer değeri (gizli).
    token: String,
    /// Görünen ad (log/denetim kimliği; rate limit sayaç anahtarı).
    name: String,
    /// İzinli kapsamlar.
    scopes: BTreeSet<ApiScope>,
    /// Opsiyonel hız sınırı.
    rate_limit: Option<RateLimit>,
}

impl std::fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiKey")
            .field("name", &self.name)
            .field("scopes", &self.scopes)
            .field("rate_limit", &self.rate_limit)
            .field("token", &"<gizli>")
            .finish()
    }
}

impl ApiKey {
    /// Anahtar kurar: ad + kapsam dizgileri ("chat", "responses", "models").
    ///
    /// # Hatalar
    /// Bilinmeyen kapsam dizgesi varsa `Err` (yanlış yapılandırma sessiz
    /// geniş yetkiye dönüşemez — fail-closed).
    pub fn from_strings(
        token: impl Into<String>,
        name: impl Into<String>,
        scopes: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> Result<Self, String> {
        let mut parsed = BTreeSet::new();
        for raw in scopes {
            let scope = ApiScope::parse(raw.as_ref())
                .ok_or_else(|| format!("bilinmeyen kapsam: `{}`", raw.as_ref()))?;
            parsed.insert(scope);
        }
        if parsed.is_empty() {
            return Err("API anahtarı en az bir kapsam taşımak zorundadır".to_owned());
        }
        Ok(Self {
            token: token.into(),
            name: name.into(),
            scopes: parsed,
            rate_limit: None,
        })
    }

    /// Doğrudan kapsam kümesiyle anahtar kurar.
    #[must_use]
    pub fn new(
        token: impl Into<String>,
        name: impl Into<String>,
        scopes: impl IntoIterator<Item = ApiScope>,
    ) -> Self {
        Self {
            token: token.into(),
            name: name.into(),
            scopes: scopes.into_iter().collect(),
            rate_limit: None,
        }
    }

    /// Hız sınırını ekler (builder üslubu).
    #[must_use]
    pub fn with_rate_limit(mut self, limit: RateLimit) -> Self {
        self.rate_limit = Some(limit);
        self
    }

    /// Görünen ad.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Hız sınırı politikası.
    #[must_use]
    pub fn rate_limit(&self) -> Option<&RateLimit> {
        self.rate_limit.as_ref()
    }

    /// Kapsam taşınıyor mu?
    #[must_use]
    pub fn has_scope(&self, scope: ApiScope) -> bool {
        self.scopes.contains(&scope)
    }

    /// Sabit-zamanlı Bearer eşleşmesi (erken çıkış uzunluk sızdırmasın).
    #[must_use]
    pub fn matches(&self, candidate: &str) -> bool {
        constant_time_eq(candidate, &self.token)
    }
}

/// Kimlik doğrulama sonucunda çözümlenen sorumlu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Principal {
    /// Dev modu: kimlik doğrulama yapılmadı (tüm kapsamlar; hız sınırı yok).
    Dev,
    /// Eski tekil Bearer token: tüm kapsamlar; hız sınırı yok.
    FullAccess,
    /// API anahtarı: kapsamlar anahtar tablosundan, hız sınırı anahtarın
    /// politikasından gelir.
    Key {
        /// Anahtarın görünen adı (rate limit sayaç anahtarı).
        name: String,
        /// Anahtarın izinli kapsamları.
        scopes: BTreeSet<ApiScope>,
    },
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// Sabit pencere: tavana kadar izinli, tavan sonrası 429; pencere
    /// geçişi sayacı sıfırlar.
    #[test]
    fn fixed_window_admits_then_limits_then_resets() {
        let limiter = RateLimiter::new();
        let limit = RateLimit {
            requests_per_window: 2,
            window_secs: 60,
        };
        // t=0 penceresi: iki izin, üçüncü reddedilir.
        assert_eq!(
            limiter.admit("cli", &limit, 0),
            Admission::Allowed { remaining: 1 }
        );
        assert_eq!(
            limiter.admit("cli", &limit, 30),
            Admission::Allowed { remaining: 0 }
        );
        assert_eq!(
            limiter.admit("cli", &limit, 45),
            Admission::Limited {
                retry_after_secs: 15
            }
        );
        // Başka anahtar etkilenmez (anahtar-başına izolasyon).
        assert_eq!(
            limiter.admit("cron", &limit, 45),
            Admission::Allowed { remaining: 1 }
        );
        // Pencere geçişi (t=60): sayaç sıfırdan başlar.
        assert_eq!(
            limiter.admit("cli", &limit, 60),
            Admission::Allowed { remaining: 1 }
        );
    }

    /// Retry-After hesabı: pencere sonuna kalan süre, en az 1 saniye.
    #[test]
    fn retry_after_counts_down_to_window_end() {
        let limiter = RateLimiter::new();
        let limit = RateLimit {
            requests_per_window: 1,
            window_secs: 60,
        };
        assert_eq!(
            limiter.admit("cli", &limit, 0),
            Admission::Allowed { remaining: 0 }
        );
        assert_eq!(
            limiter.admit("cli", &limit, 59),
            Admission::Limited {
                retry_after_secs: 1
            }
        );
    }

    /// Sınırsız anahtar (`None`) sınırlayıcıya hiç girmez — kararı çağıran
    /// verir; burada yalnız config sözleşmesi doğrulanır.
    #[test]
    fn key_scope_matching_and_masking() {
        let key = ApiKey::new(
            "sk-gizli",
            "cli",
            [ApiScope::ChatCompletions, ApiScope::Models],
        );
        assert!(key.has_scope(ApiScope::ChatCompletions));
        assert!(!key.has_scope(ApiScope::Responses));
        assert!(key.matches("sk-gizli"));
        assert!(!key.matches("sk-yalnis"));
        // Debug çıktısı Bearer değerini sızdırmaz.
        let debug = format!("{key:?}");
        assert!(!debug.contains("sk-gizli"));
        assert!(debug.contains("<gizli>"));
    }

    /// Bilinmeyen kapsam dizgesi ve boş kapsam kümesi reddedilir
    /// (fail-closed config).
    #[test]
    fn key_from_strings_rejects_bad_config() {
        let bad = ApiKey::from_strings("sk-1", "cli", ["chat", "hayalet"]);
        assert!(bad.is_err());
        let empty: [&str; 0] = [];
        let empty_scopes = ApiKey::from_strings("sk-1", "cli", empty);
        assert!(empty_scopes.is_err());
        let good = ApiKey::from_strings("sk-1", "cli", ["chat", "models"]).unwrap();
        assert_eq!(good.name(), "cli");
        assert!(good.has_scope(ApiScope::Models));
    }
}
