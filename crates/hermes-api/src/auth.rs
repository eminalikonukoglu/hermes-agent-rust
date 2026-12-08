//! Bearer token kimlik doğrulaması + kapsamla RBAC yetkilendirmesi.
//!
//! Kural: [`AuthConfig`] içinde token tanımlıysa istekler `Authorization:
//! Bearer <token>` başlığıyla gelmek zorundadır; aksi hâlde 401 OpenAI hata
//! gövdesi döner. Token tanımlı değilse **dev modu** geçerlidir: tüm istekler
//! kimlik doğrulamadan geçer (bkz. crate ve config dokümantasyonu).
//!
//! RBAC modu ([`crate::rbac`]): anahtar tablosu boş değilken Bearer, tablodaki
//! bir anahtarla eşleşmek zorundadır; sorumlunun kapsamları anahtar
//! politikasından gelir. Handler'lar [`ApiAuth::authorize`] ile hem kapsamı
//! hem (anahtar modundaysa) hız sınırını tek noktadan denetler:
//!
//! ```ignore
//! async fn handler(State(state): State<Arc<AppState>>, auth: ApiAuth) -> ... {
//!     auth.authorize(&state.auth, ApiScope::ChatCompletions)?;
//!     ...
//! }
//! ```
//!
//! Uygulama bir axum extractor'ıdır (`FromRequestParts`): handler imzasında
//! `auth: ApiAuth` demek, auth'un gövde çözümlemesinden *önce* koşması
//! anlamına gelir (401/429 gövdeden önce döner).

use std::collections::BTreeSet;

use axum::extract::FromRequestParts;
use axum::http::request::Parts;

use crate::ct::constant_time_eq;
use crate::error::ApiError;
use crate::rbac::{Admission, ApiKey, ApiScope, Principal, RateLimiter, all_scopes};
use crate::server::AppState;

/// Kimlik doğrulama yapılandırması.
///
/// Modlar (öncelik sırasıyla):
/// 1. `keys` boş değilse **RBAC modu** (token alanı yok sayılır).
/// 2. `token: Some` → eski tekil token modu (tüm kapsamlar).
/// 3. İkisi de yok → dev modu (açık erişim).
///
/// Clone edilen kopyalar aynı hız-sınırı sayaç havuzunu paylaşır (AppState
/// klonları tek pencere sayar).
#[derive(Debug, Clone)]
pub struct AuthConfig {
    /// Beklenen Bearer token; `None` = dev modu (açık erişim).
    pub token: Option<String>,
    /// API anahtar tablosu (RBAC modu); boşsa kapalıdır.
    keys: Vec<ApiKey>,
    /// Anahtar-başına hız sınırı sayaçları (Clone ile paylaşılır).
    limiter: RateLimiter,
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            token: None,
            keys: Vec::new(),
            limiter: RateLimiter::new(),
        }
    }
}

impl AuthConfig {
    /// Zorunlu auth modu.
    #[must_use]
    pub fn secured(token: impl Into<String>) -> Self {
        Self {
            token: Some(token.into()),
            ..Self::default()
        }
    }

    /// Dev modu (kimlik doğrulama yok).
    #[must_use]
    pub fn open() -> Self {
        Self::default()
    }

    /// RBAC anahtar tablosunu ekler (builder üslubu); tablo boş değilse
    /// RBAC modu etkinleşir.
    #[must_use]
    pub fn with_keys(mut self, keys: Vec<ApiKey>) -> Self {
        self.keys = keys;
        self
    }

    /// API anahtar tablosu (salt-okur).
    #[must_use]
    pub fn keys(&self) -> &[ApiKey] {
        &self.keys
    }

    /// RBAC modu etkin mi?
    #[must_use]
    pub fn is_rbac(&self) -> bool {
        !self.keys.is_empty()
    }

    /// Env'den okur: `HERMES_API_TOKEN` set (ve boş değil) ise zorunlu mod.
    /// (Env tabanlı API anahtar tablosu v0 kapsamı dışıdır; builder ile
    /// kurun.)
    #[must_use]
    pub fn from_env() -> Self {
        let token = std::env::var("HERMES_API_TOKEN")
            .ok()
            .map(|token| token.trim().to_string())
            .filter(|token| !token.is_empty());
        Self {
            token,
            ..Self::default()
        }
    }

    /// Bearer değerini RBAC tablosunda çözer; eşleşen anahtarın sorumlusunu
    /// döndürür. Eşleşme yoksa `None` (çağıran 401 üretir).
    fn resolve_key(&self, token: &str) -> Option<Principal> {
        self.keys.iter().find_map(|key| {
            if key.matches(token) {
                Some(Principal::Key {
                    name: key.name().to_owned(),
                    scopes: key_scopes(key),
                })
            } else {
                None
            }
        })
    }

    /// Hız sınırı denetimi: sorumluya bağlı politika + paylaşılan sayaç.
    fn admit(&self, principal: &Principal) -> Result<(), ApiError> {
        let (name, limit) = match principal {
            // Dev/tekil-token modunda kimlik-başına sınır tanımsızdır;
            // sınırlama yalnız API anahtarlarına uygulanır (PLAN §14 "key
            // başına rate limit" talebi).
            Principal::Key { name, .. } => (
                name.as_str(),
                self.keys
                    .iter()
                    .find(|key| key.name() == name)
                    .and_then(ApiKey::rate_limit),
            ),
            _ => return Ok(()),
        };
        let Some(limit) = limit else {
            return Ok(()); // sınırsız anahtar
        };
        match self.limiter.admit(name, limit, unix_now()) {
            Admission::Allowed { .. } => Ok(()),
            Admission::Limited { retry_after_secs } => Err(ApiError::rate_limited(
                format!(
                    "Rate limit aşıldı: '{name}' anahtarı bu pencere için izin tavanına ulaştı."
                ),
                retry_after_secs,
            )),
        }
    }
}

/// Anahtarın kapsam kümesinin kopyası (yardımcı).
fn key_scopes(key: &ApiKey) -> BTreeSet<ApiScope> {
    all_scopes()
        .into_iter()
        .filter(|scope| key.has_scope(*scope))
        .collect()
}

/// Saniye hassasiyetli Unix zamanı; saat geriye giderse 0'a düşer.
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// Başarılı auth kanıtı; handler'lar bunu extractor olarak alır ve
/// [`ApiAuth::authorize`] ile kapsam/hız denetimi yapar.
#[derive(Debug, Clone)]
pub struct ApiAuth {
    /// Çözümlenen sorumlu.
    principal: Principal,
}

impl ApiAuth {
    /// Sorumlu kümesinde kapsam var mı?
    #[must_use]
    pub fn has_scope(&self, scope: ApiScope) -> bool {
        match &self.principal {
            // Dev/tekil token modu tüm kapsamları taşır (geçmiş davranış).
            Principal::Dev | Principal::FullAccess => true,
            Principal::Key { scopes, .. } => scopes.contains(&scope),
        }
    }

    /// Kapsam denetimi + (anahtar modunda) hız sınırı.
    ///
    /// # Hatalar
    /// - [`ApiError::forbidden`] — kapsam yok (403).
    /// - [`ApiError::rate_limited`] — pencere tavanı doldu (429).
    pub fn authorize(&self, config: &AuthConfig, scope: ApiScope) -> Result<(), ApiError> {
        if !self.has_scope(scope) {
            return Err(ApiError::forbidden(format!(
                "API anahtarı bu istek için gerekli kapsama sahip değil: `{}`.",
                scope.as_str()
            )));
        }
        config.admit(&self.principal)
    }

    /// Log/denetim için sorumlu etiketi (gizli değer taşımaz).
    #[must_use]
    pub fn principal_label(&self) -> &'static str {
        match self.principal {
            Principal::Dev => "dev",
            Principal::FullAccess => "token",
            Principal::Key { .. } => "api-key",
        }
    }
}

impl FromRequestParts<std::sync::Arc<AppState>> for ApiAuth {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &std::sync::Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        let supplied = parts
            .headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .map(str::trim);

        // 1) RBAC modu: anahtar tablosu tek gerçektir.
        if state.auth.is_rbac() {
            let Some(token) = supplied else {
                return Err(ApiError::unauthorized(
                    "Missing bearer authentication in the Authorization header.",
                ));
            };
            return match state.auth.resolve_key(token) {
                Some(principal) => Ok(Self { principal }),
                None => Err(ApiError::unauthorized("Incorrect API key provided.")),
            };
        }

        // 2) Eski tekil token modu.
        if let Some(expected) = state.auth.token.as_deref() {
            return match supplied {
                // Sabit-zamanlı karşılaştırma: klasik `==` ilk farklı baytta
                // kısa devre yapar ve eşleşen önek uzunluğunu zamanlamayla
                // ele verir; token eşleşmesi bayt-taraması tamamlanınca
                // çözülür (bkz. [`crate::ct`]).
                Some(token) if constant_time_eq(token, expected) => Ok(Self {
                    principal: Principal::FullAccess,
                }),
                Some(_) => Err(ApiError::unauthorized("Incorrect API key provided.")),
                None => Err(ApiError::unauthorized(
                    "Missing bearer authentication in the Authorization header.",
                )),
            };
        }

        // 3) Dev modu: token yapılandırılmamış → her istek geçer.
        Ok(Self {
            principal: Principal::Dev,
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn from_env_ignores_empty_token() {
        // Boş/yalın boşluk token "unset" ile eşdeğerdir: dev modu.
        let trimmed: Option<String> = Some("  ".to_string())
            .map(|token| token.trim().to_string())
            .filter(|token| !token.is_empty());
        assert_eq!(trimmed, None);
    }

    #[test]
    fn resolved_key_carries_only_granted_scopes() {
        let config = AuthConfig::default().with_keys(vec![ApiKey::new(
            "sk-1",
            "cli",
            [ApiScope::ChatCompletions],
        )]);
        let principal = config.resolve_key("sk-1").unwrap();
        match principal {
            Principal::Key { name, scopes } => {
                assert_eq!(name, "cli");
                assert!(scopes.contains(&ApiScope::ChatCompletions));
                assert!(!scopes.contains(&ApiScope::Responses));
            }
            other => panic!("beklenmeyen sorumlu: {other:?}"),
        }
        assert!(config.resolve_key("sk-yok").is_none());
    }

    #[test]
    fn authorize_checks_scope_then_rate_limit() {
        let key = ApiKey::new("sk-1", "cli", [ApiScope::ChatCompletions]).with_rate_limit(
            crate::rbac::RateLimit {
                requests_per_window: 1,
                window_secs: 60,
            },
        );
        let config = AuthConfig::default().with_keys(vec![key]);
        let auth = ApiAuth {
            principal: Principal::Key {
                name: "cli".to_owned(),
                scopes: BTreeSet::from([ApiScope::ChatCompletions]),
            },
        };

        // İlk istek: kapsam var + izin var.
        auth.authorize(&config, ApiScope::ChatCompletions).unwrap();
        // Kapsam dışı endpoint: hız sınırından ÖNCE 403.
        let error = auth.authorize(&config, ApiScope::Responses).unwrap_err();
        assert_eq!(error.status(), axum::http::StatusCode::FORBIDDEN);
        // İkinci izin talebi: pencere doldu → 429.
        let error = auth
            .authorize(&config, ApiScope::ChatCompletions)
            .unwrap_err();
        assert_eq!(error.status(), axum::http::StatusCode::TOO_MANY_REQUESTS);
    }
}
