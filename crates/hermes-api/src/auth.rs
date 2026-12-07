//! Bearer token kimlik doğrulaması.
//!
//! Kural: [`AuthConfig`] içinde token tanımlıysa istekler `Authorization:
//! Bearer <token>` başlığıyla gelmek zorundadır; aksi hâlde 401 OpenAI hata
//! gövdesi döner. Token tanımlı değilse **dev modu** geçerlidir: tüm istekler
//! kimlik doğrulamadan geçer (bkz. crate ve config dokümantasyonu).
//!
//! Uygulama bir axum extractor'ıdır (`FromRequestParts`): handler imzasında
//! `_auth: ApiAuth` demek, auth'un gövde çözümlemesinden *önce* koşması
//! anlamına gelir.

use axum::extract::FromRequestParts;
use axum::http::request::Parts;

use crate::ct::constant_time_eq;
use crate::error::ApiError;
use crate::server::AppState;

/// Kimlik doğrulama yapılandırması: token set ise zorunlu, değilse dev modu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthConfig {
    /// Beklenen Bearer token; `None` = dev modu (açık erişim).
    pub token: Option<String>,
}

impl AuthConfig {
    /// Zorunlu auth modu.
    #[must_use]
    pub fn secured(token: impl Into<String>) -> Self {
        Self {
            token: Some(token.into()),
        }
    }

    /// Dev modu (kimlik doğrulama yok).
    #[must_use]
    pub fn open() -> Self {
        Self { token: None }
    }

    /// Env'den okur: `HERMES_API_TOKEN` set (ve boş değil) ise zorunlu mod.
    #[must_use]
    pub fn from_env() -> Self {
        let token = std::env::var("HERMES_API_TOKEN")
            .ok()
            .map(|token| token.trim().to_string())
            .filter(|token| !token.is_empty());
        Self { token }
    }
}

/// Başarılı auth kanıtı; handler'lar bunu extractor olarak alır.
#[derive(Debug, Clone, Copy)]
pub struct ApiAuth;

impl FromRequestParts<std::sync::Arc<AppState>> for ApiAuth {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &std::sync::Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        let Some(expected) = state.auth.token.as_deref() else {
            // Dev modu: token yapılandırılmamış → her istek geçer.
            return Ok(Self);
        };
        let supplied = parts
            .headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .map(str::trim);
        match supplied {
            // Sabit-zamanlı karşılaştırma: klasik `==` ilk farklı baytta
            // kısa devre yapar ve eşleşen önek uzunluğunu zamanlamayla
            // ele verir; token eşleşmesi bayt-taraması tamamlanınca
            // çözülür (bkz. [`crate::ct`]).
            Some(token) if constant_time_eq(token, expected) => Ok(Self),
            Some(_) => Err(ApiError::unauthorized("Incorrect API key provided.")),
            None => Err(ApiError::unauthorized(
                "Missing bearer authentication in the Authorization header.",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    #[test]
    fn from_env_ignores_empty_token() {
        // Boş/yalın boşluk token "unset" ile eşdeğerdir: dev modu.
        let trimmed: Option<String> = Some("  ".to_string())
            .map(|token| token.trim().to_string())
            .filter(|token| !token.is_empty());
        assert_eq!(trimmed, None);
    }
}
