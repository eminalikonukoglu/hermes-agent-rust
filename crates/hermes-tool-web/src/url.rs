//! URL yardımcıları: host çıkarma, göreli → mutlak normalizasyon ve şema
//! denetimi. `url` crate'ine doğrudan bağımlılık yerine `reqwest::Url`
//! kullanılır (reqwest zaten `url`'yi yeniden dışa aktarır).

use crate::error::WebToolError;

/// URL'den ana bilgisayarı çıkarır (port/şema yok, küçük harf).
#[must_use]
pub fn host_of(url: &str) -> Option<String> {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .map(|h| h.to_ascii_lowercase())
}

/// Mutlak URL oluşturur: `base` üzerinde göreli/göreli-protokollü bir bağlantıyı
/// çözer. Zaten mutlaksa (`http://`/`https://` önekli) olduğu gibi doğrulanır.
///
/// # Errors
/// Ayrıştırma başarısızsa [`WebToolError::InvalidUrl`].
pub fn resolve_url(base: &str, candidate: &str) -> Result<String, WebToolError> {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return Err(WebToolError::InvalidUrl("boş bağlantı".into()));
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return reqwest::Url::parse(trimmed)
            .map(|u| u.to_string())
            .map_err(|_| WebToolError::InvalidUrl(trimmed.to_owned()));
    }
    let base_url =
        reqwest::Url::parse(base).map_err(|_| WebToolError::InvalidUrl(base.to_owned()))?;
    base_url
        .join(trimmed)
        .map(|u| u.to_string())
        .map_err(|_| WebToolError::InvalidUrl(trimmed.to_owned()))
}

/// Şema denetimi: yalnızca `http`/`https` kabul edilir (`file://`, `ftp://`,
/// `javascript:` vb. reddedilir — SSRF/yerel dosya erişimi ilk savunma hattı).
///
/// # Errors
/// Şema dışı/eksik şema durumunda [`WebToolError::InvalidUrl`].
pub fn ensure_http_scheme(url: &str) -> Result<(), WebToolError> {
    let parsed = reqwest::Url::parse(url).map_err(|_| WebToolError::InvalidUrl(url.to_owned()))?;
    match parsed.scheme() {
        "http" | "https" => Ok(()),
        other => Err(WebToolError::InvalidUrl(format!(
            "desteklenmeyen şema '{other}:' — yalnızca http/https"
        ))),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn host_extraction_lowercases_and_drops_port() {
        assert_eq!(
            host_of("https://EXAMPLE.org:8443/a?b"),
            Some("example.org".into())
        );
        assert_eq!(host_of("not a url"), None);
    }

    #[test]
    fn resolves_relative_against_base() {
        let base = "https://example.org/docs/index.html";
        assert_eq!(
            resolve_url(base, "/img/logo.png").unwrap(),
            "https://example.org/img/logo.png"
        );
        assert_eq!(
            resolve_url(base, "other.html").unwrap(),
            "https://example.org/docs/other.html"
        );
        assert_eq!(
            resolve_url(base, "https://cdn.example.org/x.js").unwrap(),
            "https://cdn.example.org/x.js"
        );
        assert!(resolve_url(base, "   ").is_err());
        assert!(resolve_url("::bogus::", "x").is_err());
    }

    #[test]
    fn scheme_check_rejects_non_http() {
        assert!(ensure_http_scheme("https://example.org").is_ok());
        assert!(ensure_http_scheme("http://example.org").is_ok());
        assert!(ensure_http_scheme("file:///etc/passwd").is_err());
        assert!(ensure_http_scheme("javascript:alert(1)").is_err());
        assert!(ensure_http_scheme("example.org").is_err());
    }
}
