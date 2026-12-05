//! Web tool'ları: arama, fetch ve crawl; egress politikası hermes-security ile.
//!
//! Phase 2 kapsam (görev sözleşmesi):
//! - [`egress`]: crate-yerel [`EgressGate`] sözleşmesi — `hermes-security`
//!   WIP olduğu için çapraz bağımlılık kurulamaz; tam `EgressPolicy` oraya
//!   taşındığında bu trait implementasyonla delege edilecektir.
//! - [`transport`]: [`HttpTransport`] soyutlaması + `reqwest`(rustls)
//!   gerçekleştirimi. `reqwest` crate-local pin'lidir: `default-features =
//!   false` (gzip/zlib C bağımlılığı yok) + `rustls-tls` (native-tls yerine —
//!   windows-gnu derleme sorunsuzluğu; `hermes-provider-compatible`
//!   profilinin aynısı).
//! - [`fetch`]: [`WebFetchTool`] — HTTP GET, boyut/content-type sınırı,
//!   HTML→metin sadeleştirme ([`html`]), zaman aşımı + yönlendirme limiti.
//! - [`search`]: [`SearchProvider`] + DuckDuckGo HTML ayrıştırıcısı;
//!   provider enjekte edilebilir (offline test mock taşıyıcıyla).
//! - [`crawl`]: [`CrawlTool`] — BFS, max-depth/max-pages, same-host kısıtı.
//!
//! Tool yüzeyi [`TOOL_NAMES`] + [`register`] ile hermes-tools kayıt
//! defterine bağlanır. Tüm testler offline'dır: ağ katmanı mock/wiremock
//! ile sağlanır, gerçek ağa bağlanılmaz.
//!
//! # Güvenlik notları (PLAN §5 "taviz yok" satırı)
//!
//! - Egress: varsayılan kapalı ([`egress::DenyAllGate`]); izin kümesi
//!   operatör yapılandırmasıyla kurulur.
//! - Şema dışı/desteklenmeyen şema (`file://`, `ftp://`) reddedilir.
//! - Gövde boyutu bayt sınırıyla kesilir (`MAX_PAGE_BYTES`), bellek patlaması
//!   olmaz; çıktı karakter sınırı executor'da uygulanır.
//! - Bu crate çıktısını redaction'dan geçirmez — redaction executor'ın
//!   zorunlu son filtresidir (docs/05 §8.4).

pub mod crawl;
pub mod egress;
pub mod error;
pub mod fetch;
pub mod html;
pub mod search;
pub mod transport;
pub mod url;

use std::sync::Arc;

use hermes_tools::ToolRegistry;

pub use crawl::CrawlTool;
pub use egress::{AllowAllGate, DenyAllGate, DomainGate, EgressGate};
pub use error::WebToolError;
pub use fetch::WebFetchTool;
pub use search::{DuckDuckGoProvider, SearchProvider, SearchResult, WebSearchTool};
pub use transport::{
    BoundedResponse, HttpTransport, MAX_PAGE_BYTES, MAX_REDIRECTS, ReqwestTransport,
};

/// Bu crate'in ürettiği tool adları (contract test referansı).
pub const TOOL_NAMES: &[&str] = &["web_crawl", "web_fetch", "web_search"];

/// Web tool'larını registry'ye kaydeder.
///
/// Ortak egress kapısı üç tool'a da geçilir; aktarım katmanı paylaşımlıdır.
/// Hata türü `anyhow`'dır: çakışma (`RegistrationError::Duplicate`) ve şema
/// arızası (`CoreError::SchemaError`) tek kanaldan yukarı taşınır
/// (hermes-tools `RegistrationError` enum'u henüz tek varyantlıdır).
///
/// # Errors
/// Çakışan kayıt veya şema üretim hatası durumunda hata döner.
pub fn register(
    registry: &ToolRegistry,
    transport: Arc<dyn HttpTransport>,
    gate: Arc<dyn EgressGate>,
) -> anyhow::Result<()> {
    registry.register(Arc::new(WebFetchTool::new(
        transport.clone(),
        gate.clone(),
    )?))?;
    registry.register(Arc::new(WebSearchTool::new(Arc::new(
        DuckDuckGoProvider::new(transport.clone(), gate.clone()),
    ))?))?;
    registry.register(Arc::new(CrawlTool::new(transport, gate)?))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::egress::DenyAllGate;
    use crate::transport::BoundedResponse;
    use hermes_core::RiskClass;

    struct EmptyTransport;

    #[async_trait::async_trait]
    impl HttpTransport for EmptyTransport {
        async fn get_bounded(
            &self,
            _url: &str,
            _max_bytes: usize,
        ) -> Result<BoundedResponse, WebToolError> {
            Err(WebToolError::Transport("test taşıyıcısı boş".into()))
        }
    }

    #[test]
    fn registers_all_three_tools_without_conflict() {
        let registry = ToolRegistry::new();
        register(&registry, Arc::new(EmptyTransport), Arc::new(DenyAllGate)).unwrap();
        let names: Vec<String> = registry.names();
        let expected: Vec<String> = TOOL_NAMES.iter().map(|n| (*n).to_owned()).collect();
        assert_eq!(names, expected);
    }

    #[test]
    fn all_tools_are_read_only_with_object_schemas() {
        let registry = ToolRegistry::new();
        register(&registry, Arc::new(EmptyTransport), Arc::new(DenyAllGate)).unwrap();
        for def in registry.definitions() {
            assert_eq!(def.parameters["type"], "object", "{}: şema kökü", def.name);
            assert!(def.read_only, "{}: salt okunur olmalı", def.name);
            assert!(
                matches!(def.risk, RiskClass::ReadOnly),
                "{}: statik sınıf ReadOnly",
                def.name
            );
            assert!(
                def.default_timeout.is_some(),
                "{}: timeout bildirilmeli",
                def.name
            );
        }
    }
}
