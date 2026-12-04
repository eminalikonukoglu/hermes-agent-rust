//! Native plugin kayıt defteri: manifest + impl kaydı, dosya tabanlı
//! registry dizin taraması ve `hermes plugin list/install` veri akışı.
//!
//! İki katman:
//!
//! - [`NativePluginRegistry`] — süreç içi kayıt (ad → manifest + `dyn Plugin`).
//! - [`scan_registry_dir`] / [`install_manifest`] — dosya tabanlı registry
//!   dizini (`<ad>.toml` dosyaları) ile keşif ve kurulum; CLI'nin
//!   `plugin list` / `plugin install` komutları bu çıktıları tüketir.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::fs;

use crate::manifest::PluginManifest;
use crate::manifest_error::ManifestError;
use crate::plugin::Plugin;

/// Kayıt defteri hataları.
#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    /// Aynı ada sahip plugin zaten kayıtlı.
    #[error("plugin zaten kayıtlı: '{0}'")]
    DuplicatePlugin(String),
    /// Kurulum hedefi mevcut ve overwrite istenmedi.
    #[error("plugin zaten kurulu: '{0}'")]
    AlreadyInstalled(String),
    /// İstenen plugin kayıtlı değil.
    #[error("plugin bulunamadı: '{0}'")]
    NotFound(String),
    /// Manifest ayrıştırma/doğrulama hatası.
    #[error("manifest hatası: {0}")]
    Manifest(#[from] ManifestError),
    /// G/Ç hatası.
    #[error("G/Ç hatası: {0}")]
    Io(#[from] std::io::Error),
}

/// Kayıtlı plugin girdisi.
#[derive(Clone)]
pub struct RegisteredPlugin {
    /// Kayıt sırasında doğrulanmış manifest.
    pub manifest: PluginManifest,
    /// Plugin somutlaşması (Debug çıktısına içerik sızdırmaz).
    pub plugin: Arc<dyn Plugin>,
}

impl std::fmt::Debug for RegisteredPlugin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegisteredPlugin")
            .field("manifest", &self.manifest)
            .field("plugin", &"<dyn Plugin>")
            .finish()
    }
}

/// Süreç içi native plugin kayıt defteri.
///
/// Anahtar plugin adıdır; aynı ad ikinci kez kaydedilemez (önce
/// [`NativePluginRegistry::unregister`] çağrılmalıdır). Ad sıralaması
/// [`BTreeMap`] ile korunur — `list` çıktısı deterministiktir.
#[derive(Debug, Default)]
pub struct NativePluginRegistry {
    entries: tokio::sync::RwLock<BTreeMap<String, RegisteredPlugin>>,
}

impl NativePluginRegistry {
    /// Boş kayıt defteri.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Manifest + impl kaydı.
    ///
    /// # Errors
    /// Aynı ad zaten kayıtlıysa [`RegistryError::DuplicatePlugin`].
    pub async fn register(
        &self,
        manifest: PluginManifest,
        plugin: Arc<dyn Plugin>,
    ) -> Result<(), RegistryError> {
        let mut entries = self.entries.write().await;
        let name = manifest.plugin.name.clone();
        if entries.contains_key(&name) {
            return Err(RegistryError::DuplicatePlugin(name));
        }
        entries.insert(name, RegisteredPlugin { manifest, plugin });
        Ok(())
    }

    /// Ada göre plugin arar (impl `Arc` klonu).
    pub async fn get(&self, name: &str) -> Option<Arc<dyn Plugin>> {
        self.entries
            .read()
            .await
            .get(name)
            .map(|entry| Arc::clone(&entry.plugin))
    }

    /// Ada göre manifest döndürür.
    pub async fn manifest_of(&self, name: &str) -> Option<PluginManifest> {
        self.entries
            .read()
            .await
            .get(name)
            .map(|e| e.manifest.clone())
    }

    /// Kayıtlı manifest'ler (ad sırasıyla) — `hermes plugin list` verisi.
    pub async fn list(&self) -> Vec<PluginManifest> {
        self.entries
            .read()
            .await
            .values()
            .map(|entry| entry.manifest.clone())
            .collect()
    }

    /// Kaydı kaldırır; varsa manifest döner.
    pub async fn unregister(&self, name: &str) -> Option<PluginManifest> {
        self.entries
            .write()
            .await
            .remove(name)
            .map(|entry| entry.manifest)
    }

    /// Kayıt sayısı.
    pub async fn count(&self) -> usize {
        self.entries.read().await.len()
    }
}

/// Dizin taramasında bulunan plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredPlugin {
    /// Doğrulanmış manifest.
    pub manifest: PluginManifest,
    /// Manifestin kaynak dosyası.
    pub path: PathBuf,
}

/// Dizin taraması sonucu: geçerli pluginler + hatalı dosyalar.
///
/// Hatalı bir manifest taramayı düşürmez (keşif, `plugin list`'in
/// kullanılabilirliğini korur); hata `invalid` listesinde taşınır.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ScanResult {
    /// Geçerli manifest'ler (dosya adı sırasıyla).
    pub plugins: Vec<DiscoveredPlugin>,
    /// Ayrıştırılamayan/doğrulamayan dosyalar (yol + hata mesajı).
    pub invalid: Vec<(PathBuf, String)>,
}

/// Registry dizinini tarar: her `*.toml` dosyası bir manifest beklenir.
///
/// # Errors
/// Dizin yoksa/okunamıyorsa [`RegistryError::Io`]; bireysel manifest
/// hataları [`ScanResult::invalid`] içindedir.
pub async fn scan_registry_dir(dir: &Path) -> Result<ScanResult, RegistryError> {
    let mut result = ScanResult::default();
    let mut read_dir = fs::read_dir(dir).await?;
    let mut paths: Vec<PathBuf> = Vec::new();
    while let Some(entry) = read_dir.next_entry().await? {
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "toml") {
            paths.push(path);
        }
    }
    paths.sort();
    for path in paths {
        match fs::read_to_string(&path).await {
            Ok(text) => match PluginManifest::from_toml_str(&text) {
                Ok(manifest) => result.plugins.push(DiscoveredPlugin { manifest, path }),
                Err(err) => result.invalid.push((path, err.to_string())),
            },
            Err(err) => result.invalid.push((path, err.to_string())),
        }
    }
    Ok(result)
}

/// Manifesti registry dizinine kurar (`hermes plugin install` veri akışı).
///
/// Manifest önce doğrulanır; geçersiz manifest dosyaya yazılmaz.
/// Hedef `<registry_dir>/<name>.toml`; `overwrite: false` iken mevcut
/// kurulum hatadır.
///
/// # Errors
/// [`RegistryError::Manifest`] (geçersiz manifest),
/// [`RegistryError::AlreadyInstalled`], G/Ç arızaları.
pub async fn install_manifest(
    source_toml: &str,
    registry_dir: &Path,
    overwrite: bool,
) -> Result<PathBuf, RegistryError> {
    let manifest = PluginManifest::from_toml_str(source_toml)?;
    fs::create_dir_all(registry_dir).await?;
    let target = registry_dir.join(format!("{}.toml", manifest.plugin.name));
    if !overwrite && fs::try_exists(&target).await? {
        return Err(RegistryError::AlreadyInstalled(
            manifest.plugin.name.clone(),
        ));
    }
    fs::write(&target, source_toml).await?;
    Ok(target)
}

/// Kayıt defterinden plugin kaldırma (CLI `uninstall` veri akışı).
///
/// # Errors
/// Plugin kayıtlı değilse [`RegistryError::NotFound`].
pub async fn require_installed(
    registry: &NativePluginRegistry,
    name: &str,
) -> Result<PluginManifest, RegistryError> {
    registry
        .manifest_of(name)
        .await
        .ok_or_else(|| RegistryError::NotFound(name.to_owned()))
}

/// [`NativePluginRegistry`] + tarama/kurulum akışlarını örnekleyen
/// testler.
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use async_trait::async_trait;
    use hermes_core::{ToolOutput, ToolSpec};
    use serde_json::Value;

    use super::*;
    use crate::plugin::{PluginContext, SecurityHints};
    use crate::plugin_error::PluginError;
    use crate::test_support::{TempDir, must};

    struct StubPlugin {
        manifest: PluginManifest,
    }

    #[async_trait]
    impl Plugin for StubPlugin {
        fn manifest(&self) -> &PluginManifest {
            &self.manifest
        }

        fn tools(&self) -> Vec<ToolSpec> {
            Vec::new()
        }

        async fn call_tool(
            &self,
            _name: &str,
            args: Value,
            _ctx: &PluginContext,
        ) -> Result<ToolOutput, PluginError> {
            Ok(ToolOutput::ok_json(args))
        }

        fn security_hints(&self, _tool: &str) -> SecurityHints {
            SecurityHints::default()
        }
    }

    fn toml_text(name: &str, version: &str) -> String {
        format!(
            "[plugin]\nname = \"{name}\"\nversion = \"{version}\"\napi_version = \"1\"\n[tools]\nenabled = []\n"
        )
    }

    async fn register_stub(registry: &NativePluginRegistry, name: &str, version: &str) {
        let manifest = PluginManifest::from_toml_str(&toml_text(name, version)).unwrap();
        must(
            registry
                .register(manifest.clone(), Arc::new(StubPlugin { manifest }))
                .await,
        );
    }

    #[tokio::test]
    async fn register_get_list_unregister_lifecycle() {
        let registry = NativePluginRegistry::new();
        must(
            registry
                .register(
                    PluginManifest::from_toml_str(&toml_text("beta", "1.0.0")).unwrap(),
                    Arc::new(StubPlugin {
                        manifest: PluginManifest::from_toml_str(&toml_text("beta", "1.0.0"))
                            .unwrap(),
                    }),
                )
                .await,
        );
        register_stub(&registry, "alpha", "0.2.0").await;

        // List ad sırasıyla deterministiktir.
        let list = registry.list().await;
        let names: Vec<&str> = list.iter().map(|m| m.plugin.name.as_str()).collect();
        assert_eq!(names, ["alpha", "beta"]);
        assert_eq!(registry.count().await, 2);

        assert!(
            registry.get("alpha").await.is_some(),
            "alpha kayıtlı olmalı"
        );
        assert!(registry.get("yok").await.is_none());

        let removed = registry.unregister("alpha").await;
        assert!(removed.is_some());
        assert!(registry.unregister("alpha").await.is_none());
        assert_eq!(registry.count().await, 1);
    }

    #[tokio::test]
    async fn duplicate_registration_is_rejected() {
        let registry = NativePluginRegistry::new();
        register_stub(&registry, "dup", "1.0.0").await;
        let manifest = PluginManifest::from_toml_str(&toml_text("dup", "2.0.0")).unwrap();
        let err = registry
            .register(
                manifest,
                Arc::new(StubPlugin {
                    manifest: PluginManifest::from_toml_str(&toml_text("dup", "2.0.0")).unwrap(),
                }),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, RegistryError::DuplicatePlugin(_)));
    }

    #[tokio::test]
    async fn scan_reports_valid_and_invalid_files() {
        let dir = TempDir::new();
        must(fs::write(dir.path().join("good.toml"), toml_text("good", "1.0.0")).await);
        must(
            fs::write(
                dir.path().join("bad-version.toml"),
                "[plugin]\nname = \"bad-version\"\nversion = \"xx\"\napi_version = \"1\"\n",
            )
            .await,
        );
        must(fs::write(dir.path().join("not-manifest.txt"), "merhaba").await);

        let scan = must(scan_registry_dir(dir.path()).await);
        assert_eq!(scan.plugins.len(), 1, "yalnız good.toml geçerli");
        assert_eq!(scan.plugins[0].manifest.plugin.name, "good");
        assert_eq!(scan.plugins[0].path.file_name().unwrap(), "good.toml");

        assert_eq!(
            scan.invalid.len(),
            1,
            "yalnız bad-version.toml hatalı: {:?}",
            scan.invalid
        );
        assert!(
            scan.invalid[0].1.contains("sürüm"),
            "hata mesajı: {}",
            scan.invalid[0].1
        );
    }

    #[tokio::test]
    async fn scan_missing_dir_is_io_error() {
        let err = scan_registry_dir(Path::new("yok-boyle-dizin-12345")).await;
        assert!(matches!(err, Err(RegistryError::Io(_))));
    }

    #[tokio::test]
    async fn install_validates_writes_and_refuses_overwrite() {
        let dir = TempDir::new();
        let registry_dir = dir.path().join("plugins");

        let installed =
            must(install_manifest(&toml_text("kit", "1.0.0"), &registry_dir, false).await);
        assert_eq!(installed, registry_dir.join("kit.toml"));
        assert!(must(fs::try_exists(&installed).await));

        // İkinci kurulum overwrite'sız hata verir.
        let err = install_manifest(&toml_text("kit", "2.0.0"), &registry_dir, false)
            .await
            .unwrap_err();
        assert!(matches!(err, RegistryError::AlreadyInstalled(name) if name == "kit"));

        // overwrite=true ile güncellenir.
        must(install_manifest(&toml_text("kit", "2.0.0"), &registry_dir, true).await);
        let scan = must(scan_registry_dir(&registry_dir).await);
        assert_eq!(scan.plugins[0].manifest.plugin.version, "2.0.0");

        // Geçersiz manifest dosyaya yazılmaz.
        let err = install_manifest(
            "[plugin]\nname = \"bozuk\"\nversion = \"hayır\"\napi_version = \"1\"\n",
            &registry_dir,
            false,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, RegistryError::Manifest(_)));
        let scan = must(scan_registry_dir(&registry_dir).await);
        assert_eq!(scan.plugins.len(), 1, "bozuk manifest yazılmamalıydı");
    }

    #[tokio::test]
    async fn require_installed_reports_missing() {
        let registry = NativePluginRegistry::new();
        let err = require_installed(&registry, "yok").await.unwrap_err();
        assert!(matches!(err, RegistryError::NotFound(name) if name == "yok"));
    }

    #[tokio::test]
    async fn scanned_manifests_can_back_a_registry() {
        // Dosya tabanlı keşif → in-memory registry besleme akışı
        // (`hermes plugin list/install` verisi).
        let dir = TempDir::new();
        must(fs::write(dir.path().join("a.toml"), toml_text("a", "1.0.0")).await);
        let scan = must(scan_registry_dir(dir.path()).await);

        let registry = NativePluginRegistry::new();
        for discovered in &scan.plugins {
            must(
                registry
                    .register(
                        discovered.manifest.clone(),
                        Arc::new(StubPlugin {
                            manifest: discovered.manifest.clone(),
                        }),
                    )
                    .await,
            );
        }
        assert_eq!(registry.count().await, 1);
        let list = registry.list().await;
        assert_eq!(list[0].plugin.name, "a");
    }
}
