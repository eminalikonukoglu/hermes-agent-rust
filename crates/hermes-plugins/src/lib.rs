//! Plugin runtime: native-WASM-HTTP plugin tipleri, manifest, izinler ve
//! lifecycle hook'ları.
//!
//! Katmanlar (PLAN §12):
//!
//! - [`manifest`] — TOML/JSON manifest sözleşmesi + doğrulama.
//! - [`cli`] — `hermes plugin list|install|info|remove|new`
//!   alt komutlarının **lib-tarafı dispatch'i** (argüman ayrıştırma +
//!   Installer çağrıları + çıktı biçimleme; `bin/hermes.rs` tek çağrı
//!   noktasıyla bağlar — faz 5 N).
//! - [`plugin`] — [`Plugin`] trait'i, [`PluginContext`] (güvenlik
//!   politika motoru + kotalar + onay) ve [`gated_tool_call`] kapılı
//!   çağrı akışı; [`PluginMetricEvent`]/[`PluginMetricsSink`] fuel/token
//!   muhasebe olay kanalı (faz 4 I).
//! - [`registry`] — süreç içi native kayıt defteri + dosya tabanlı
//!   registry dizini taraması/kurulumu (`hermes plugin list/install`).
//! - [`remote`] — manifest URL → HTTP JSON tool çağrıları (mock
//!   transport ile offline test edilebilir).
//! - [`sdk`] — plugin yazarına yüksek-seviyeli SDK: [`ManifestBuilder`],
//!   Tool ABI v0 sabitleri ([`plugin_abi`]) ve `hermes plugin new`
//!   şablonları; motor-bağımsız (wasmi/wasmtime sözleşme katmanı).
//! - [`wasm`] — WASM plugin host: `feature = "wasm"` açıkken gerçek
//!   wasmtime host'u (fuel/epoch/bellek limitleri, izin eşlemesi, tool
//!   ABI v0, [`wasm::AsyncHostBridge`] async yetki köprüsü); feature
//!   kapalıyken her yüklemeyi `Unsupported` ile reddeden stub derlenir
//!   (modül her zaman vardır).
//!
//! Bağımlılık yönü: **plugins → security** (tek yönlü; security
//! plugins'i bilmez).

pub mod cli;
pub mod manifest;
pub mod manifest_error;
pub mod plugin;
pub mod plugin_error;
pub mod registry;
pub mod remote;
pub mod sdk;
pub mod wasm;

pub use cli::{CliEnv, CliError, dispatch, dispatch_with_transport};
pub use manifest::{
    PluginManifest, PluginMeta, PluginPermissions, PluginTools, SUPPORTED_API_MAJOR,
};
pub use manifest_error::ManifestError;
pub use plugin::{
    Plugin, PluginContext, PluginMetricEvent, PluginMetricsSink, SecurityHints, gated_tool_call,
    summarize_args,
};
pub use plugin_error::PluginError;
pub use registry::{
    DiscoveredPlugin, InstallOutcome, InstallSource, Installer, NativePluginRegistry,
    RegisteredPlugin, RegistryError, ScanResult, install_manifest, require_installed,
    scan_registry_dir,
};
pub use remote::{RemoteError, RemotePluginClient, RemoteTransport, ReqwestTransport, url_host};
pub use sdk::{ManifestBuilder, abi as plugin_abi};
#[cfg(feature = "wasm")]
pub use wasm::{
    AsyncBridgeHost, AsyncHostBridge, FsAccessOp, HostBridge, WasmError, WasmLimits, WasmPlugin,
    WasmPluginHost,
};

/// Test yardımcıları (yalnızca test derlemelerinde): geçici dizin + `must`.
#[cfg(test)]
pub(crate) mod test_support {
    /// Benzersiz geçici dizin; drop'ta en iyi çabayla silinir.
    pub(crate) struct TempDir {
        path: std::path::PathBuf,
    }

    impl TempDir {
        pub(crate) fn new() -> Self {
            let base = std::env::temp_dir();
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            for attempt in 0..128u32 {
                let candidate = base.join(format!(
                    "hermes-plg-test-{}-{nanos}-{attempt}",
                    std::process::id()
                ));
                match std::fs::create_dir(&candidate) {
                    Ok(()) => return Self { path: candidate },
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(err) => panic!("geçici dizin üretilemedi: {err}"),
                }
            }
            panic!("geçici dizin adı üretilemedi");
        }

        pub(crate) fn path(&self) -> &std::path::Path {
            &self.path
        }
    }

    impl Default for TempDir {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    /// `Result`'ı testte açar; hata durumunda açık mesajla paniğe girer.
    pub(crate) fn must<T, E: std::fmt::Debug>(result: Result<T, E>) -> T {
        match result {
            Ok(value) => value,
            Err(err) => panic!("testte beklenmedik hata: {err:?}"),
        }
    }

    /// Muhasebe olaylarını kaydeden spy havuzu (fuel/token sözleşmesi
    /// testleri: plugin.rs + wasm.rs ortak kullanımı).
    pub(crate) struct MetricsSpy {
        events: std::sync::Mutex<Vec<crate::plugin::PluginMetricEvent>>,
    }

    impl MetricsSpy {
        /// `Arc` içinde kurar (havuz [`crate::plugin::PluginContext`]'e
        /// `Arc<dyn PluginMetricsSink>` olarak takılır).
        pub(crate) fn new() -> std::sync::Arc<Self> {
            std::sync::Arc::new(Self {
                events: std::sync::Mutex::new(Vec::new()),
            })
        }

        /// O anki olay dizisinin kopyası (sıra koruyarak).
        pub(crate) fn snapshot(&self) -> Vec<crate::plugin::PluginMetricEvent> {
            match self.events.lock() {
                Ok(guard) => guard.clone(),
                Err(_) => Vec::new(),
            }
        }
    }

    impl crate::plugin::PluginMetricsSink for MetricsSpy {
        fn record(&self, event: crate::plugin::PluginMetricEvent) {
            if let Ok(mut guard) = self.events.lock() {
                guard.push(event);
            }
        }
    }
}
