//! Native plugin kayıt defteri: manifest + impl kaydı, dosya tabanlı
//! registry dizin taraması ve `hermes plugin list/install` veri akışı.
//!
//! İki katman:
//!
//! - [`NativePluginRegistry`] — süreç içi kayıt (ad → manifest + `dyn Plugin`).
//! - [`scan_registry_dir`] / [`install_manifest`] — dosya tabanlı registry
//!   dizini (`<ad>.toml` dosyaları) ile keşif ve kurulum; CLI'nin
//!   `plugin list` / `plugin install` komutları bu çıktıları tüketir.
//!
//! ## `hermes plugin install` — crate-side sözleşme (faz 4 I)
//!
//! CLI'nin `hermes plugin install <kaynak>` komutunun VERİ AKIŞI bu
//! crate'te [`Installer`] olarak tanımlanır; CLI ince kabuktur. Akış:
//!
//! 1. **Kaynak çözümleme** ([`InstallSource`]):
//!    - [`InstallSource::Toml`] — ham manifest metni (dosya/stdin).
//!    - [`InstallSource::Remote`] — registry URL; manifest JSON
//!      [`RemoteTransport`] üzerinden çekilir (gerçek CLI'de
//!      [`crate::remote::ReqwestTransport`]; testlerde sahte transport
//!      — ağ yok).
//! 2. **Doğrulama** — şema + alan doğrulaması ([`PluginManifest::validate`]):
//!    - `name`: 1-64 karakter, `[A-Za-z0-9_-]` ([`crate::manifest::valid_name`]);
//!    - `version`: semver `X.Y.Z[-ön][+yapı]`, önde anlamsız sıfır yok;
//!    - `api_version`: yalnız `"1"` ana sürümü (`"1"`, `"1.9"` kabul);
//!    - `tools.enabled`: geçerli adlar + tekil (yinelenen ret);
//!    - `permissions`: yalnız `network`/`filesystem`, bool (serde
//!      `deny_unknown_fields` bilinmeyen alanı şimdiden ret eder);
//!    - sonuç: GEÇERSİZ manifest diske YAZILMAZ (fail-closed).
//! 3. **Yer tutma denetimi** — `<registry>/<ad>.toml` mevcutsa ve
//!    `overwrite=false` → [`RegistryError::AlreadyInstalled`].
//!    Ad → dosya adı eşlemesi güvenlidir: `valid_name`'in
//!    `[A-Za-z0-9_-]{1,64}` kısıtı yol geçişini (traversal) imkânsız kılar.
//! 4. **Yazım** — kaynak TOML birebir yazılır; uzak JSON manifesti
//!    [`PluginManifest::to_toml_string`] ile kanonik TOML'a çevrilir.
//! 5. **Doğrulama taraması** — yazım sonrası [`scan_registry_dir`];
//!    dosya taramada görünmüyorsa [`RegistryError::Verification`].
//! 6. **Uyarılar** — yüksek yetki beyanı (network/filesystem)
//!    [`InstallOutcome::warnings`]'a OPERASYONEL not olarak düşer:
//!    kurulum zamanı politika kararı DEĞİLDİR; çalışma zamanı kapıları
//!    (manifest beyanı + [`crate::plugin::gated_tool_call`]) yine geçerlidir.
//!
//! **Kapsam notu:** wasm/http artifact indirme bilinçli olarak kapsam
//! dışıdır — manifest şemasında artifact referansı yoktur; şemaya
//! eklendiğinde `Installer`'a `artifact_fetch` adımı eklenir (CLI
//! entegratörü indirme yerini belirler).
//!
//! **Uzlaşma notu:** [`install_manifest`] ilkel (primitive) kalır —
//! [`Installer`] onu adım 3-4 için kullanır; CLI'nin tek girdi noktası
//! [`Installer::install`] olmalıdır.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::fs;

use crate::manifest::PluginManifest;
use crate::manifest_error::ManifestError;
use crate::plugin::Plugin;
use crate::remote::RemoteTransport;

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
    /// Kurulum sonrası doğrulama taraması bekleneni bulamadı.
    #[error("kurulum doğrulanamadı: {0}")]
    Verification(String),
    /// Uzak manifest taşıma hatası (`InstallSource::Remote`).
    #[error("uzak kurulum hatası: {0}")]
    Remote(#[from] crate::remote::RemoteError),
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

/// `hermes plugin install` veri akışının kaynakları (crate-side sözleşme,
/// bkz. modül doc'u).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallSource {
    /// Ham manifest TOML metni (dosya/stdin/pano).
    Toml(String),
    /// Registry URL — manifest JSON [`RemoteTransport`] ile çekilir.
    Remote(String),
}

/// Kurulum sonucu: doğrulanmış manifest + yazılan dosya + uyarılar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallOutcome {
    /// Doğrulanmış manifest (yazılanın ayrıştırılmış hâli).
    pub manifest: PluginManifest,
    /// Registry dizinine yazılan `<ad>.toml`.
    pub manifest_path: PathBuf,
    /// Operasyonel uyarılar (yüksek yetki beyanı vb. — ret değildir).
    pub warnings: Vec<String>,
}

/// `hermes plugin install` akışı: kaynak → doğrulama → yer tutma →
/// yazım → taramayla doğrulama → [`InstallOutcome`].
///
/// Transport jeneriktir: gerçek CLI [`crate::remote::ReqwestTransport`],
/// testler sahte transport kullanır (ağ yok). CLI ince kabuktur;
/// kararlar bu akıştadır (bkz. modül doc'u).
pub struct Installer<T: RemoteTransport> {
    transport: T,
    registry_dir: PathBuf,
}

impl<T: RemoteTransport> Installer<T> {
    /// Transport + registry diziniyle kurar.
    #[must_use]
    pub fn new(transport: T, registry_dir: impl Into<PathBuf>) -> Self {
        Self {
            transport,
            registry_dir: registry_dir.into(),
        }
    }

    /// Tek kurulum akışı (modül doc'undaki 6 adım).
    ///
    /// # Errors
    /// [`RegistryError::Manifest`] (geçersiz manifest — YAZMA OLMAZ),
    /// [`RegistryError::Remote`] (uzak çekilemedi),
    /// [`RegistryError::AlreadyInstalled`], [`RegistryError::Verification`],
    /// G/Ç arızaları.
    pub async fn install(
        &self,
        source: InstallSource,
        overwrite: bool,
    ) -> Result<InstallOutcome, RegistryError> {
        // 1-2) Kaynak çözümleme + doğrulama (yazım YOK).
        let (manifest, toml_text) = match source {
            InstallSource::Toml(text) => {
                let manifest = PluginManifest::from_toml_str(&text)?;
                (manifest, text)
            }
            InstallSource::Remote(url) => {
                let value = self.transport.get_json(&url).await?;
                let manifest = PluginManifest::from_json(&value)?;
                let text = manifest.to_toml_string()?;
                (manifest, text)
            }
        };

        // 6) Yüksek yetki beyanı → operasyonel uyarı (ret DEĞİL; çalışma
        //    zamanı kapıları yine geçerlidir).
        let mut warnings = Vec::new();
        if manifest.permissions.network || manifest.permissions.filesystem {
            warnings.push(format!(
                "'{}' yüksek yetki beyan ediyor (network={}, filesystem={}); \
                 gömücü politika motorunda karşılığı tanımlanmalıdır",
                manifest.plugin.name, manifest.permissions.network, manifest.permissions.filesystem
            ));
        }

        // 3-4) Yer tutma denetimi + yazım (ad → dosya adı traversal-güvenli).
        let manifest_path = install_manifest(&toml_text, &self.registry_dir, overwrite).await?;

        // 5) Taramayla doğrula: yazılan dosya keşif listesinde olmalı.
        let scan = scan_registry_dir(&self.registry_dir).await?;
        if !scan
            .plugins
            .iter()
            .any(|discovered| discovered.path == manifest_path)
        {
            return Err(RegistryError::Verification(format!(
                "yazılan manifest taramada görünmüyor: {}",
                manifest_path.display()
            )));
        }

        Ok(InstallOutcome {
            manifest,
            manifest_path,
            warnings,
        })
    }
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
    use crate::remote::RemoteTransport;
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

    // ── `hermes plugin install` crate-side sözleşmesi (faz 4 I) ─────────

    /// Sahte transport: sabit manifest JSON döner; POST beklenmedik sayılır.
    struct FakeTransport {
        manifest_json: serde_json::Value,
    }

    #[async_trait]
    impl RemoteTransport for FakeTransport {
        async fn get_json(&self, _url: &str) -> Result<Value, crate::remote::RemoteError> {
            Ok(self.manifest_json.clone())
        }

        async fn post_json(
            &self,
            _url: &str,
            _body: &Value,
        ) -> Result<Value, crate::remote::RemoteError> {
            Err(crate::remote::RemoteError::Transport(
                "kurulum akışında POST beklenmedik".to_owned(),
            ))
        }
    }

    fn manifest_json(name: &str, version: &str) -> Value {
        serde_json::json!({
            "plugin": {
                "name": name,
                "version": version,
                "api_version": "1",
                "description": "uzak örneği"
            },
            "permissions": { "network": true, "filesystem": false },
            "tools": { "enabled": ["search_repositories"] }
        })
    }

    #[tokio::test]
    async fn installer_toml_source_writes_verifies_and_warns() {
        let dir = TempDir::new();
        let registry_dir = dir.path().join("plugins");
        let installer = Installer::new(
            FakeTransport {
                manifest_json: manifest_json("hicide", "0"),
            },
            &registry_dir,
        );

        let toml_text = "[plugin]\nname = \"uzak-tools\"\nversion = \"1.0.0\"\n\
             api_version = \"1\"\n[permissions]\nnetwork = true\nfilesystem = false\n\
             [tools]\nenabled = [\"search_repositories\"]\n";
        let outcome = installer
            .install(InstallSource::Toml(toml_text.to_owned()), false)
            .await
            .unwrap();
        assert_eq!(outcome.manifest.plugin.name, "uzak-tools");
        assert_eq!(outcome.manifest_path, registry_dir.join("uzak-tools.toml"));
        assert!(
            outcome
                .warnings
                .iter()
                .any(|w| w.contains("yüksek yetki") && w.contains("network=true")),
            "uyarılar: {warnings:?}",
            warnings = outcome.warnings
        );
        // Tarama akışı yazılanı görüyor (verification adımı olumlu).
        let scan = must(scan_registry_dir(&registry_dir).await);
        assert_eq!(scan.plugins.len(), 1);
        assert_eq!(scan.plugins[0].manifest.plugin.name, "uzak-tools");
    }

    #[tokio::test]
    async fn installer_remote_source_fetches_and_installs() {
        let dir = TempDir::new();
        let installer = Installer::new(
            FakeTransport {
                manifest_json: manifest_json("github-tools", "1.2.3"),
            },
            dir.path().join("plugins"),
        );
        let outcome = installer
            .install(
                InstallSource::Remote("https://registry.example/github-tools.json".to_owned()),
                false,
            )
            .await
            .unwrap();
        assert_eq!(outcome.manifest.plugin.version, "1.2.3");
        // Uzak JSON kanonik TOML'a çevrilip yazıldı.
        let written = std::fs::read_to_string(&outcome.manifest_path).unwrap();
        assert!(written.contains("[plugin]"));
        assert!(written.contains("api_version = \"1\""));
        assert!(
            outcome.warnings.iter().any(|w| w.contains("github-tools")),
            "ağ izinli manifest uyarı üretmeli: {warnings:?}",
            warnings = outcome.warnings
        );
    }

    #[tokio::test]
    async fn installer_rejects_invalid_manifest_before_write() {
        let dir = TempDir::new();
        let registry_dir = dir.path().join("plugins");
        let installer = Installer::new(
            FakeTransport {
                manifest_json: manifest_json("hicide", "0"),
            },
            &registry_dir,
        );
        // Geçersiz semver → yazım ÖNCESİ ret.
        let err = installer
            .install(
                InstallSource::Toml(
                    "[plugin]\nname = \"bozuk\"\nversion = \"hayir\"\napi_version = \"1\"\n"
                        .to_owned(),
                ),
                false,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, RegistryError::Manifest(_)), "gelen: {err:?}");
        // Fail-closed: dizin bile oluşturulmamış olmalı (hiçbir şey yazılmadı).
        assert!(
            !registry_dir.exists(),
            "geçersiz manifest için dizin oluşmamalıydı"
        );
    }

    #[tokio::test]
    async fn installer_refuses_existing_and_overwrites_when_asked() {
        let dir = TempDir::new();
        let registry_dir = dir.path().join("plugins");
        let installer = Installer::new(
            FakeTransport {
                manifest_json: manifest_json("hicide", "0"),
            },
            &registry_dir,
        );
        let toml_text = |version: &str| {
            format!("[plugin]\nname = \"kit\"\nversion = \"{version}\"\napi_version = \"1\"\n")
        };
        installer
            .install(InstallSource::Toml(toml_text("1.0.0")), false)
            .await
            .unwrap();
        // overwrite=false → AlreadyInstalled.
        let err = installer
            .install(InstallSource::Toml(toml_text("2.0.0")), false)
            .await
            .unwrap_err();
        assert!(
            matches!(err, RegistryError::AlreadyInstalled(ref name) if name == "kit"),
            "gelen: {err:?}"
        );
        // overwrite=true → güncellenir.
        let outcome = installer
            .install(InstallSource::Toml(toml_text("2.0.0")), true)
            .await
            .unwrap();
        assert_eq!(outcome.manifest.plugin.version, "2.0.0");
    }

    #[tokio::test]
    async fn installer_remote_transport_error_maps_to_registry_error() {
        struct BrokenTransport;
        #[async_trait]
        impl RemoteTransport for BrokenTransport {
            async fn get_json(&self, _url: &str) -> Result<Value, crate::remote::RemoteError> {
                Err(crate::remote::RemoteError::Http(503))
            }
            async fn post_json(
                &self,
                _url: &str,
                _body: &Value,
            ) -> Result<Value, crate::remote::RemoteError> {
                Err(crate::remote::RemoteError::Http(503))
            }
        }
        let dir = TempDir::new();
        let installer = Installer::new(BrokenTransport, dir.path().join("plugins"));
        let err = installer
            .install(
                InstallSource::Remote("https://registry.example/x.json".to_owned()),
                false,
            )
            .await
            .unwrap_err();
        assert!(
            matches!(
                err,
                RegistryError::Remote(crate::remote::RemoteError::Http(503))
            ),
            "gelen: {err:?}"
        );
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
