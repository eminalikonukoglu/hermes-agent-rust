//! # WASM plugin host — yol haritası (Phase 3, bilinçli erteleme)
//!
//! Bu modül **feature = "wasm"** altında derlenir ve şu an yalnızca
//! sözleşmeyi yerinde tutan bir stub içerir: [`WasmPluginHost`] her yükleme
//! denemesini [`PluginError::Unsupported`] ile reddeder. wasmtime
//! bağlantısı bilinçli olarak ŞİMDİ YAPILMAZ — build maliyeti (wasmtime +
//! cranelift, ~dk derleme) Phase 3 "WASM plugins" aşamasına taşınır.
//!
//! ## Yol haritası (PLAN §12 / §10 sandbox maddeleriyle hizalı)
//!
//! 1. **wasmtime runtime**: her plugin izole `wasmtime::Engine` + `Module`;
//!    fuel/epoch tabanlı CPU limitleri (`ResourceQuotas::max_cpu_secs`
//!    karşılığı fuel'a çevrilir) ve bellek limanları
//!    (`max_mem_mb` → `Store::limiter`).
//! 2. **WASI preview2**: `wasi:filesystem` ve `wasi:sockets` capability'leri
//!    manifest `[permissions]` alanlarıyla bağlanır — allowlist boşsa hiç
//!    yetki bağlanmaz (deny-by-default).
//! 3. **Tool ABI**: plugin `export`'leri `tools()`/`call_tool()` sözleşmesini
//!    uygular (component-model WIT arayüzleri); [`crate::plugin::Plugin`]
//!    trait'ine uyarlayan bir `WasmPlugin` sarmalayıcısı yazılır.
//! 4. **Sınır notu** (PLAN §5): WASM sandbox'ı tek başına tam güvenlik
//!    sınırı değildir; host tarafında OS seviyesi izolasyon + açık yetki
//!    politikaları (bu crate'in [`crate::plugin::PluginContext`] kapısı)
//!    zorunlu kalır.
//!
//! Feature açıldığında modül derlenir, wasmtime henüz yoksa stub hataları
//! açık biçimde bildirir; bağlantı yapıldığında bu modül gerçek host'a
//! dönüşür ve bu doc-comment güncellenir.

use crate::plugin_error::PluginError;

/// WASM plugin host stub'ı: her yükleme denemesi "desteklenmiyor" ile
/// reddeder (özellik açıksa bile — wasmtime entegrasyonu Phase 3).
#[derive(Debug, Clone, Copy, Default)]
pub struct WasmPluginHost;

impl WasmPluginHost {
    /// Stub host.
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    /// WASM modülü yüklemeyi dener; her zaman
    /// [`PluginError::Unsupported`] döner (yol haritası modül doc'unda).
    ///
    /// # Errors
    /// Daima [`PluginError::Unsupported`] — gerçek host Phase 3'te gelir.
    pub fn load(&self, _module_bytes: &[u8]) -> Result<(), PluginError> {
        Err(PluginError::Unsupported(
            "WASM plugin host Phase 3'te wasmtime ile gelir; yol haritası \
             hermes-plugins::wasm modül doc'undadır"
                .to_owned(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wasm_host_stub_reports_unsupported() {
        let err = WasmPluginHost::new().load(&[0, 97, 115, 109]).unwrap_err();
        assert!(matches!(err, PluginError::Unsupported(_)));
        assert!(err.to_string().contains("Phase 3"));
    }
}
