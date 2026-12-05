//! CDP tabanlı browser tool'ları: gezinme, tıklama, çıkarma, ekran görüntüsü ve kalıcı profiller.
//!
//! Phase 2 daraltılmış kapsam (görev sözleşmesi; docs/10 §4'ün tam
//! mimarisinden önceki PoC katmanı):
//! - [`cdp`]: hedef keşfi (`http://127.0.0.1:<port>/json`, reqwest) +
//!   WebSocket JSON-RPC 2.0 çerçeveleme (tokio-tungstenite, crate-local pin).
//! - [`tools`]: beş komut — `browser_navigate` (Medium),
//!   `browser_evaluate` (High), `browser_extract_text` (ReadOnly),
//!   `browser_screenshot` (ReadOnly), `browser_close` (Low).
//! - [`launch`]: dummy tarayıcı başlatma yardımcısı (`HERMES_BROWSER_CMD`
//!   env; doc'ta anlatılır, gerçek Chromium gerektirmez).
//!
//! ## Test stratejisi
//!
//! Testler **offline**'dır: `tests/` içinde tokio `TcpListener` + WebSocket
//! upgrade + senaryolu JSON-RPC yanıtlarıyla çalışan **fake CDP sunucusu**
//! kullanılır; gerçek Chrome gerektirmez (görev sözleşmesi).
//!
//! ## Entegrasyon notları
//!
//! - `hermes-security` WIP: URL politikası (SSRF/private-IP guard, docs/10
//!   §9 `browser_url_policy` parity) bu crate'te yalnızca şema düzeyinde
//!   (http/https) uygulanır; tam politika security crate'i oturduğunda
//!   `browser_navigate` öncesi eklenecek ve web crate'indeki egress kapısı
//!   sözleşmesiyle benzer bir kapı paylaşılacaktır.
//! - Bağlantı yaşam döngüsü stateless'tır (çağrı başına keşif+bağlantı);
//!   kalıcı supervisor/janitor docs/10 §4'ün Phase 2/3 işidir.
//! - `wss://` ve uzak CDP (`browser-cdp-remote`) bu sürümde yoktur —
//!   yalnızca loopback ws:// (güvenlik: uzak bağlantı yetkilendirme
//!   katmanından geçmeden açılmaz).

pub mod cdp;
pub mod error;
pub mod launch;
pub mod tools;

use std::sync::Arc;

use hermes_tools::ToolRegistry;

pub use cdp::{CdpConfig, CdpTarget, parse_targets};
pub use error::BrowserError;
pub use tools::{
    BrowserDeps, CloseTool, EvaluateTool, ExtractTextTool, NavigateTool, ScreenshotTool,
};

/// Bu crate'in ürettiği tool adları (contract test referansı).
pub const TOOL_NAMES: &[&str] = &[
    "browser_close",
    "browser_evaluate",
    "browser_extract_text",
    "browser_navigate",
    "browser_screenshot",
];

/// Beş browser tool'unu registry'ye kaydeder.
///
/// Hedef keşfi istemcisi paylaşımlı kurulur (loopback `/json`).
///
/// # Errors
/// Şema üretimi ya da çakışan kayıt durumunda hata döner.
pub fn register(registry: &ToolRegistry, port: u16) -> anyhow::Result<()> {
    // Client::new() TLS arızasında panik yapabildiği için builder + hata
    // yayılımı kullanılır (unwrap/expect yasağı — non-test kod).
    let http = reqwest::Client::builder()
        .build()
        .map_err(|err| anyhow::anyhow!("keşif HTTP istemcisi kurulamadı: {err}"))?;
    let deps = BrowserDeps {
        config: CdpConfig::new(port),
        http: Arc::new(http),
    };
    registry.register(Arc::new(NavigateTool::new(deps.clone())?))?;
    registry.register(Arc::new(EvaluateTool::new(deps.clone())?))?;
    registry.register(Arc::new(ExtractTextTool::new(deps.clone())?))?;
    registry.register(Arc::new(ScreenshotTool::new(deps.clone())?))?;
    registry.register(Arc::new(CloseTool::new(deps)?))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn registers_all_five_tools_without_conflict() {
        let registry = ToolRegistry::new();
        // Keşif isteği yapılacak değil (register yalnızca tanım kaydeder).
        register(&registry, 9_350).unwrap();
        let expected: Vec<String> = TOOL_NAMES.iter().map(|n| (*n).to_owned()).collect();
        assert_eq!(registry.names(), expected);
    }

    #[test]
    fn duplicate_registration_is_rejected() {
        let registry = ToolRegistry::new();
        register(&registry, 9_351).unwrap();
        assert!(
            register(&registry, 9_352).is_err(),
            "aynı adlar tekrar kaydedilemez"
        );
    }
}
