//! `hermes plugin` alt komutlarının **lib-tarafı dispatch'i** (faz 5 L).
//!
//! Beş alt komut — `list`, `install`, `info`, `remove`, `new` — için
//! argüman ayrıştırma, [`crate::registry`] veri akışlarına bağlama ve
//! kullanıcıya dönük çıktı biçimleme BU modüldedir; `bin/hermes.rs`
//! tarafı (faz 5 N) tek çağrı noktasıyla bağlar:
//!
//! ```ignore
//! // N'nin wiring sözleşmesi (örnek):
//! match hermes_plugins::cli::dispatch(&plugin_args, &env, &mut io::stdout().lock()).await {
//!     Ok(()) => {}
//!     Err(err) => {
//!         eprintln!("{err}");
//!         std::process::exit(err.exit_code());
//!     }
//! }
//! ```
//!
//! ## Exit kod sözleşmesi (N'nin numaralandırmasıyla hizalı)
//!
//! - `0` — başarı (dönüş `Ok`).
//! - `2` — **kullanım hatası** ([`CliError::Usage`]): bilinmeyen
//!   alt-komut/bayrak, eksik/çok konumsal argüman, biçimsiz ad.
//! - `5` — **operasyonel hata** ([`CliError::Operation`]/`Io`/
//!   `Failed`): G/Ç, manifest, kurulum/registry arızaları.
//!   (`3` config ve `4` provider kodları bu modülün kapsamı dışındadır.)
//!
//! ## Sözleşme notları (N için)
//!
//! - [`CliEnv::registry_dir`]: varsayılan registry dizinini ARAYAN
//!   seçer (config/`--registry`). Komut başına `--registry <dizin>`
//!   bayrağı env'i geçersiz kılar.
//! - Çıktı yalnız `out`'a yazılır (UTF-8, Türkçe metin); hata metni
//!   `Err`'in `Display`'inde taşınır — çağıran stderr'e basar.
//! - `install`in uzak kaynağı (http/https URL) gerçek HTTP transport
//!   ([`crate::remote::ReqwestTransport`]) gerektirir; testler
//!   [`dispatch_with_transport`] ile sahte transport kullanır (offline).
//! - `remove`/`info` ad doğrulaması [`crate::manifest::valid_name`]
//!   ile yapılır — yol geçişi (traversal) imkânsızdır.
//! - `new` offline şablon üreticidir: `.wasm` DERLEMEZ, derleme
//!   talimatını yazar ([`crate::sdk::templates`]).

use std::io::Write;
use std::path::PathBuf;

use tokio::fs;

use crate::manifest::valid_name;
use crate::registry::{InstallSource, Installer, RegistryError, scan_registry_dir};
use crate::remote::RemoteTransport;
use crate::remote::ReqwestTransport;
use crate::sdk::templates::PluginTemplate;

/// Kullanım özeti (kullanım hatalarına eklenir).
const USAGE: &str = "kullanım: hermes plugin <komut> [argümanlar]

komutlar:
  list                      kurulu pluginleri listeler (--registry <dizin>)
  install <kaynak>          manifest kurar: dosya yolu ya da http(s) URL (--force, --registry <dizin>)
  info <ad>                 kurulu plugin ayrıntılarını gösterir (--registry <dizin>)
  remove <ad>               kurulu plugini kaldırır (--registry <dizin>)
  new <ad>                  plugin proje iskeleti üretir (--dir <dizin>, --description <metin>, --network, --filesystem)";

/// Dispatch ortamı: komut başına bayrakla geçersiz kılınabilen
/// varsayılanlar. Varsayılan dizin seçimi (config eşlemesi) çağıranın
/// (N'nin) kararıdır.
#[derive(Debug, Clone)]
pub struct CliEnv {
    /// Manifest registry dizini (`<ad>.toml` dosyaları).
    pub registry_dir: PathBuf,
}

impl CliEnv {
    /// Registry diziniyle kurar.
    #[must_use]
    pub fn new(registry_dir: impl Into<PathBuf>) -> Self {
        Self {
            registry_dir: registry_dir.into(),
        }
    }
}

/// Dispatch hataları: kullanıcıya dönük mesaj + anlamlı exit kodu
/// (bkz. modül doc'undaki sözleşme).
#[derive(Debug, thiserror::Error)]
pub enum CliError {
    /// Kullanım hatası (exit 2): yanlış alt-komut/bayrak/argüman.
    #[error("{0}")]
    Usage(String),
    /// Registry/kurulum akışı hatası (exit 5).
    #[error("{0}")]
    Operation(#[from] RegistryError),
    /// Manifest doğrulama hatası (exit 5).
    #[error("{0}")]
    Manifest(#[from] crate::manifest_error::ManifestError),
    /// G/Ç hatası (exit 5).
    #[error("G/Ç hatası: {0}")]
    Io(#[from] std::io::Error),
    /// Serbest metin operasyonel hata (exit 5; ipucu ekleme gerektiren
    /// bağlamlar).
    #[error("{0}")]
    Failed(String),
}

impl CliError {
    /// N'nin exit kod sözleşmesine göre dönüş kodu.
    #[must_use]
    pub const fn exit_code(&self) -> i32 {
        match self {
            Self::Usage(_) => 2,
            Self::Operation(_) | Self::Manifest(_) | Self::Io(_) | Self::Failed(_) => 5,
        }
    }

    /// Bayrak ya da konumsal token ret mesajı (kullanım özetiyle).
    fn unexpected(token: &str) -> Self {
        if token.starts_with("--") {
            Self::Usage(format!("bilinmeyen bayrak: {token}\n\n{USAGE}"))
        } else {
            Self::Usage(format!("beklenmeyen argüman: '{token}'\n\n{USAGE}"))
        }
    }
}

/// Gerçek HTTP transport'la dispatch ([`ReqwestTransport`]; yalnız
/// uzak `install` kaynağında ağa çıkar).
///
/// # Errors
/// [`CliError`] — bkz. modül doc'undaki sözleşme.
pub async fn dispatch(args: &[String], env: &CliEnv, out: &mut dyn Write) -> Result<(), CliError> {
    let transport = ReqwestTransport::new()
        .map_err(|err| CliError::Failed(format!("HTTP transport kurulamadı: {err}")))?;
    dispatch_with_transport(transport, args, env, out).await
}

/// Transport'u çağıranın sağladığı dispatch (offline testler sahte
/// transport takar).
///
/// # Errors
/// [`CliError`] — bkz. modül doc'undaki sözleşme.
pub async fn dispatch_with_transport<T: RemoteTransport>(
    transport: T,
    args: &[String],
    env: &CliEnv,
    out: &mut dyn Write,
) -> Result<(), CliError> {
    let Some(command) = args.first() else {
        return Err(CliError::Usage(format!("komut gerekli\n\n{USAGE}")));
    };
    let rest = &args[1..];
    match command.as_str() {
        "list" => run_list(rest, env, out).await,
        "install" => run_install(rest, env, out, transport).await,
        "info" => run_info(rest, env, out).await,
        "remove" => run_remove(rest, env, out).await,
        "new" => run_new(rest, env, out).await,
        other => Err(CliError::Usage(format!(
            "bilinmeyen komut: '{other}'\n\n{USAGE}"
        ))),
    }
}

/// `--registry` bayrağı + komuta özgü bayrakların ortak yürütücüsü:
/// `rest[i]` eşleşirse değeri okuyup `i`'yi ilerletir.
fn read_value(rest: &[String], i: &mut usize, flag: &str) -> Result<String, CliError> {
    *i += 1;
    rest.get(*i)
        .cloned()
        .ok_or_else(|| CliError::Usage(format!("--{flag} için değer gerekli\n\n{USAGE}")))
}

/// İzin çiftinin okunur etiketi (`list`/`info` çıktısı).
const fn permission_label(network: bool, filesystem: bool) -> &'static str {
    match (network, filesystem) {
        (true, true) => "network,filesystem",
        (true, false) => "network",
        (false, true) => "filesystem",
        (false, false) => "-",
    }
}

/// `list`: registry dizinini tarar, tablo basar.
///
/// Eksik registry dizini BOŞ LİSTE sayılır (yeni kurulum dostu yol);
/// diğer G/Ç arızaları hatadır.
async fn run_list(rest: &[String], env: &CliEnv, out: &mut dyn Write) -> Result<(), CliError> {
    let mut registry = env.registry_dir.clone();
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--registry" => registry = PathBuf::from(read_value(rest, &mut i, "registry")?),
            token => return Err(CliError::unexpected(token)),
        }
        i += 1;
    }

    let scan = match scan_registry_dir(&registry).await {
        Ok(scan) => scan,
        // Yeni kurulum: dizin henüz yok → boş liste (hata değil).
        Err(RegistryError::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => {
            writeln!(
                out,
                "kurulu plugin yok (registry dizini yok): {}",
                registry.display()
            )?;
            return Ok(());
        }
        Err(err) => return Err(err.into()),
    };

    writeln!(out, "registry: {}", registry.display())?;
    let width = scan
        .plugins
        .iter()
        .map(|p| p.manifest.plugin.name.len())
        .max()
        .unwrap_or(12)
        .max(12);
    for discovered in &scan.plugins {
        let manifest = &discovered.manifest;
        let tools = if manifest.tools.enabled.is_empty() {
            "-".to_owned()
        } else {
            manifest.tools.enabled.join(", ")
        };
        writeln!(
            out,
            "  {:<width$} {:<8} izin: {:<18} tool: {}",
            manifest.plugin.name,
            manifest.plugin.version,
            permission_label(
                manifest.permissions.network,
                manifest.permissions.filesystem
            ),
            tools,
            width = width,
        )?;
    }
    if scan.plugins.is_empty() {
        writeln!(out, "kurulu plugin yok (dizin: {})", registry.display())?;
    }
    if !scan.invalid.is_empty() {
        writeln!(out, "geçersiz manifest: {}", scan.invalid.len())?;
        for (path, message) in &scan.invalid {
            writeln!(out, "  {} — {message}", path.display())?;
        }
    }
    Ok(())
}

/// `install <kaynak> [--force]`: dosya/URL kaynağını Installer akışına
/// verir; sonucu okunur biçimde basar.
async fn run_install<T: RemoteTransport>(
    rest: &[String],
    env: &CliEnv,
    out: &mut dyn Write,
    transport: T,
) -> Result<(), CliError> {
    let mut source: Option<String> = None;
    let mut force = false;
    let mut registry = env.registry_dir.clone();
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--force" => force = true,
            "--registry" => registry = PathBuf::from(read_value(rest, &mut i, "registry")?),
            token if source.is_none() && !token.starts_with("--") => {
                source = Some(token.to_owned())
            }
            token => return Err(CliError::unexpected(token)),
        }
        i += 1;
    }
    let source = source.ok_or_else(|| {
        CliError::Usage(format!(
            "install için kaynak gerekli (manifest dosyası ya da http(s) URL)\n\n{USAGE}"
        ))
    })?;

    let install_source = if source.starts_with("http://") || source.starts_with("https://") {
        InstallSource::Remote(source)
    } else {
        let path = PathBuf::from(&source);
        match fs::read_to_string(&path).await {
            Ok(text) => InstallSource::Toml(text),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(CliError::Failed(format!(
                    "kaynak dosya bulunamadı: {}\nİpucu: manifest dosyasının yolu ya da http(s) URL bekleniyor",
                    path.display()
                )));
            }
            Err(err) => return Err(err.into()),
        }
    };

    let installer = Installer::new(transport, &registry);
    let outcome = match installer.install(install_source, force).await {
        Ok(outcome) => outcome,
        Err(RegistryError::AlreadyInstalled(name)) => {
            return Err(CliError::Failed(format!(
                "plugin zaten kurulu: '{name}'\nİpucu: üzerine yazmak için --force kullanın"
            )));
        }
        Err(err) => return Err(err.into()),
    };

    writeln!(
        out,
        "kuruldu: {} {}",
        outcome.manifest.plugin.name, outcome.manifest.plugin.version
    )?;
    writeln!(out, "  manifest: {}", outcome.manifest_path.display())?;
    let tools = if outcome.manifest.tools.enabled.is_empty() {
        "-".to_owned()
    } else {
        outcome.manifest.tools.enabled.join(", ")
    };
    writeln!(out, "  tool: {tools}")?;
    for warning in &outcome.warnings {
        writeln!(out, "UYARI: {warning}")?;
    }
    Ok(())
}

/// `info <ad>`: kurulu manifesti okuyup ayrıntı basar.
async fn run_info(rest: &[String], env: &CliEnv, out: &mut dyn Write) -> Result<(), CliError> {
    let mut name: Option<String> = None;
    let mut registry = env.registry_dir.clone();
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--registry" => registry = PathBuf::from(read_value(rest, &mut i, "registry")?),
            token if name.is_none() && !token.starts_with("--") => name = Some(token.to_owned()),
            token => return Err(CliError::unexpected(token)),
        }
        i += 1;
    }
    let name =
        name.ok_or_else(|| CliError::Usage(format!("info için plugin adı gerekli\n\n{USAGE}")))?;
    if !valid_name(&name) {
        return Err(CliError::Usage(format!(
            "geçersiz plugin adı: '{name}' (1-64 karakter, [A-Za-z0-9_-])"
        )));
    }
    let path = registry.join(format!("{name}.toml"));
    let text = match fs::read_to_string(&path).await {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(CliError::Failed(format!(
                "plugin bulunamadı: '{name}' (registry: {})\nİpucu: `hermes plugin list` ile kurulu pluginleri görebilirsiniz",
                registry.display()
            )));
        }
        Err(err) => return Err(err.into()),
    };
    let manifest = crate::manifest::PluginManifest::from_toml_str(&text)?;

    let tools = if manifest.tools.enabled.is_empty() {
        "-".to_owned()
    } else {
        manifest.tools.enabled.join(", ")
    };
    writeln!(out, "ad:          {}", manifest.plugin.name)?;
    writeln!(out, "sürüm:       {}", manifest.plugin.version)?;
    writeln!(out, "api_version: {}", manifest.plugin.api_version)?;
    if !manifest.plugin.description.is_empty() {
        writeln!(out, "açıklama:    {}", manifest.plugin.description)?;
    }
    writeln!(
        out,
        "izinler:     network={} filesystem={}",
        manifest.permissions.network, manifest.permissions.filesystem
    )?;
    writeln!(out, "tool'lar:    {tools}")?;
    writeln!(out, "manifest:    {}", path.display())?;
    Ok(())
}

/// `remove <ad>`: kurulu manifest dosyasını siler.
async fn run_remove(rest: &[String], env: &CliEnv, out: &mut dyn Write) -> Result<(), CliError> {
    let mut name: Option<String> = None;
    let mut registry = env.registry_dir.clone();
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--registry" => registry = PathBuf::from(read_value(rest, &mut i, "registry")?),
            token if name.is_none() && !token.starts_with("--") => name = Some(token.to_owned()),
            token => return Err(CliError::unexpected(token)),
        }
        i += 1;
    }
    let name =
        name.ok_or_else(|| CliError::Usage(format!("remove için plugin adı gerekli\n\n{USAGE}")))?;
    if !valid_name(&name) {
        return Err(CliError::Usage(format!(
            "geçersiz plugin adı: '{name}' (1-64 karakter, [A-Za-z0-9_-])"
        )));
    }
    let path = registry.join(format!("{name}.toml"));
    match fs::remove_file(&path).await {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(CliError::Failed(format!(
                "plugin bulunamadı: '{name}' (registry: {})\nİpucu: `hermes plugin list` ile kurulu pluginleri görebilirsiniz",
                registry.display()
            )));
        }
        Err(err) => return Err(err.into()),
    }
    writeln!(out, "kaldırıldı: {name} ({})", path.display())?;
    Ok(())
}

/// `new <ad> [--dir <dizin>] [--description <metin>] [--network]
/// [--filesystem]`: offline şablon üretimi (dosya yazımı; `.wasm`
/// DERLEMEZ).
async fn run_new(rest: &[String], _env: &CliEnv, out: &mut dyn Write) -> Result<(), CliError> {
    let mut name: Option<String> = None;
    let mut dir = PathBuf::from(".");
    let mut description: Option<String> = None;
    let mut network = false;
    let mut filesystem = false;
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--dir" => dir = PathBuf::from(read_value(rest, &mut i, "dir")?),
            "--description" => description = Some(read_value(rest, &mut i, "description")?),
            "--network" => network = true,
            "--filesystem" => filesystem = true,
            token if name.is_none() && !token.starts_with("--") => name = Some(token.to_owned()),
            token => return Err(CliError::unexpected(token)),
        }
        i += 1;
    }
    let name =
        name.ok_or_else(|| CliError::Usage(format!("new için plugin adı gerekli\n\n{USAGE}")))?;
    if !valid_name(&name) {
        return Err(CliError::Usage(format!(
            "geçersiz plugin adı: '{name}' (1-64 karakter, [A-Za-z0-9_-])"
        )));
    }

    let template = PluginTemplate {
        description: description.unwrap_or_else(|| format!("{name} — hermes plugin new şablonu")),
        network,
        filesystem,
        ..PluginTemplate::new(name.as_str())
    };

    let target = dir.join(&name);
    if fs::try_exists(&target).await? {
        return Err(CliError::Failed(format!(
            "hedef zaten var: {}\nİpucu: farklı bir --dir verin ya da mevcut dizini temizleyin",
            target.display()
        )));
    }
    fs::create_dir_all(target.join("src")).await?;
    fs::write(target.join("Cargo.toml"), template.cargo_toml()).await?;
    fs::write(target.join("hermes-plugin.toml"), template.manifest_toml()).await?;
    fs::write(target.join("src").join("lib.rs"), template.guest_lib_rs()).await?;
    fs::write(target.join("build-wasm.ps1"), template.build_wasm_ps1()).await?;
    fs::write(target.join("README.md"), template.readme()).await?;

    writeln!(out, "iskelet üretildi: {}", target.display())?;
    writeln!(
        out,
        "  Cargo.toml, hermes-plugin.toml, src/lib.rs, build-wasm.ps1, README.md"
    )?;
    writeln!(out, "sonraki adımlar:")?;
    writeln!(out, "  1) cd {}", target.display())?;
    writeln!(
        out,
        "  2) rustup target add wasm32-unknown-unknown   (ağ erişimi gerekebilir)"
    )?;
    writeln!(out, "  3) powershell -File build-wasm.ps1")?;
    writeln!(out, "  4) hermes plugin install .\\hermes-plugin.toml")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use async_trait::async_trait;
    use serde_json::Value;

    use super::*;
    use crate::test_support::{TempDir, must};

    /// Sahte transport: sabit manifest JSON döner (offline install testi).
    struct FakeTransport {
        manifest_json: Value,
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

    fn env(dir: &TempDir) -> CliEnv {
        CliEnv::new(dir.path().join("plugins"))
    }

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    fn toml_text(name: &str, version: &str) -> String {
        format!(
            "[plugin]\nname = \"{name}\"\nversion = \"{version}\"\napi_version = \"1\"\n[tools]\nenabled = []\n"
        )
    }

    /// Kullanım/operasyonel hata ayırımı exit koduna yansır (N sözleşmesi).
    #[test]
    fn exit_codes_follow_contract() {
        assert_eq!(CliError::Usage("x".to_owned()).exit_code(), 2);
        assert_eq!(CliError::Failed("x".to_owned()).exit_code(), 5);
        assert_eq!(
            CliError::Operation(RegistryError::NotFound("x".to_owned())).exit_code(),
            5
        );
    }

    /// Fake transport ile senkron dispatch yardımcısı (çıktıyı string'e
    /// akıtır; async — testler `#[tokio::test]` içinde `.await` eder).
    async fn drain_sync(env: &CliEnv, args: &[String]) -> Result<String, CliError> {
        let fake = FakeTransport {
            manifest_json: manifest_json("github-tools", "1.2.3"),
        };
        let mut buffer = Vec::new();
        crate::cli::dispatch_with_transport(fake, args, env, &mut buffer)
            .await
            .map(|()| String::from_utf8(buffer).expect("UTF-8"))
    }

    #[tokio::test]
    async fn dispatch_requires_command_and_rejects_unknown() {
        let dir = TempDir::new();
        let env = env(&dir);

        let err = drain_sync(&env, &args(&[])).await.unwrap_err();
        assert!(matches!(err, CliError::Usage(_)), "gelen: {err:?}");
        assert!(err.to_string().contains("kullanım: hermes plugin"));
        assert_eq!(err.exit_code(), 2);

        let err = drain_sync(&env, &args(&["sİL"])).await.unwrap_err();
        assert!(matches!(err, CliError::Usage(_)));
        assert!(err.to_string().contains("bilinmeyen komut"));

        let err = drain_sync(&env, &args(&["list", "--yok"]))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("bilinmeyen bayrak"));

        // Konumsal gerektiren komutlar komutu TANIR ama kullanım hatası
        // verir (komut adı bilinir → exit 2 kullanım yolu).
        for command in ["info", "remove", "new"] {
            let err = drain_sync(&env, &args(&[command])).await.unwrap_err();
            assert!(
                matches!(err, CliError::Usage(_)),
                "{command} tanınmalıydı; gelen: {err:?}"
            );
            assert_eq!(err.exit_code(), 2);
        }
        // `list` konumsal gerektirmez: boş dizinde başarılıdır.
        let out = drain_sync(&env, &args(&["list"])).await.unwrap();
        assert!(out.contains("kurulu plugin yok"));
    }

    #[tokio::test]
    async fn list_reports_empty_missing_dir_and_installed() {
        let dir = TempDir::new();
        let env = env(&dir);

        // 1) Registry dizini yok → boş liste (yeni kurulum dostu).
        let out = drain_sync(&env, &args(&["list"])).await.unwrap();
        assert!(out.contains("kurulu plugin yok"), "çıktı: {out}");
        assert!(out.contains(&dir.path().join("plugins").display().to_string()));

        // 2) İki geçerli + bir hatalı manifest.
        let registry = dir.path().join("plugins");
        must(fs::create_dir_all(&registry).await);
        must(fs::write(registry.join("alpha.toml"), toml_text("alpha", "1.0.0")).await);
        must(
            fs::write(
                registry.join("bad.toml"),
                "[plugin]\nname = \"bad\"\nversion = \"xx\"\napi_version = \"1\"\n",
            )
            .await,
        );

        let out = drain_sync(&env, &args(&["list"])).await.unwrap();
        assert!(out.contains("alpha"), "çıktı: {out}");
        assert!(out.contains("1.0.0"));
        assert!(out.contains("izin: -"), "çıktı: {out}");
        assert!(out.contains("geçersiz manifest: 1"), "çıktı: {out}");
        assert!(out.contains("bad.toml"), "çıktı: {out}");

        // 3) --registry bayrağı env'i geçersiz kılar.
        let other = dir.path().join("baska");
        must(fs::create_dir_all(&other).await);
        must(fs::write(other.join("beta.toml"), toml_text("beta", "2.0.0")).await);
        let out = drain_sync(
            &env,
            &args(&["list", "--registry", other.to_str().unwrap()]),
        )
        .await
        .unwrap();
        assert!(out.contains("beta"), "çıktı: {out}");
        assert!(!out.contains("alpha"), "env dizini listelenmemeli: {out}");
    }

    #[tokio::test]
    async fn install_from_file_force_and_overwrite_hint() {
        let dir = TempDir::new();
        let env = env(&dir);
        let source = dir.path().join("kit.toml");
        must(fs::write(&source, toml_text("kit", "1.0.0")).await);

        // 1) Dosyadan kurulum.
        let out = drain_sync(&env, &args(&["install", source.to_str().unwrap()]))
            .await
            .unwrap();
        assert!(out.contains("kuruldu: kit 1.0.0"), "çıktı: {out}");
        assert!(out.contains("kit.toml"), "çıktı: {out}");

        // 2) Yeniden kurulum → zaten kurulu + --force ipucu.
        let err = drain_sync(&env, &args(&["install", source.to_str().unwrap()]))
            .await
            .unwrap_err();
        assert!(matches!(err, CliError::Failed(_)), "gelen: {err:?}");
        assert!(err.to_string().contains("--force"), "mesaj: {err}");
        assert_eq!(err.exit_code(), 5);

        // 3) --force ile üzerine yazma.
        let out = drain_sync(
            &env,
            &args(&["install", source.to_str().unwrap(), "--force"]),
        )
        .await
        .unwrap();
        assert!(out.contains("kuruldu: kit 1.0.0"), "çıktı: {out}");

        // 4) Kaynak dosya yok → dostça mesaj (exit 5, Usage değil).
        let err = drain_sync(&env, &args(&["install", "yok-boyle-dosya.toml"]))
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("kaynak dosya bulunamadı"),
            "mesaj: {err}"
        );
        assert_eq!(err.exit_code(), 5);

        // 5) Konumsal eksik → kullanım hatası.
        let err = drain_sync(&env, &args(&["install"])).await.unwrap_err();
        assert!(matches!(err, CliError::Usage(_)));
    }

    #[tokio::test]
    async fn install_from_remote_url_uses_transport() {
        let dir = TempDir::new();
        let env = CliEnv::new(dir.path().join("plugins"));
        let out = drain_sync(
            &env,
            &args(&["install", "https://registry.example/github-tools.json"]),
        )
        .await
        .unwrap();
        assert!(out.contains("kuruldu: github-tools 1.2.3"), "çıktı: {out}");
        // Yüksek yetki uyarısı operasyonel not olarak basılır.
        assert!(out.contains("UYARI:"), "çıktı: {out}");
        assert!(out.contains("network=true"), "çıktı: {out}");
    }

    #[tokio::test]
    async fn install_high_permission_manifest_warns() {
        let dir = TempDir::new();
        let env = CliEnv::new(dir.path().join("plugins"));
        let source = dir.path().join("guclu.toml");
        must(
            fs::write(
                &source,
                "[plugin]\nname = \"guclu\"\nversion = \"1.0.0\"\napi_version = \"1\"\n\
                 [permissions]\nnetwork = true\nfilesystem = true\n[tools]\nenabled = []\n",
            )
            .await,
        );
        let out = drain_sync(&env, &args(&["install", source.to_str().unwrap()]))
            .await
            .unwrap();
        assert!(out.contains("UYARI:"), "yüksek yetki uyarılmalı: {out}");
        assert!(out.contains("tool: -"), "çıktı: {out}");
    }

    #[tokio::test]
    async fn info_shields_against_traversal_and_shows_details() {
        let dir = TempDir::new();
        let env = env(&dir);
        let registry = dir.path().join("plugins");
        must(fs::create_dir_all(&registry).await);
        must(
            fs::write(
                registry.join("alpha.toml"),
                "[plugin]\nname = \"alpha\"\nversion = \"1.2.3\"\napi_version = \"1\"\n\
                 description = \"örnek plugin\"\n[permissions]\nnetwork = true\n\
                 [tools]\nenabled = [\"search\", \"read\"]\n",
            )
            .await,
        );

        // 1) Yol geçişi biçimsiz ad sayılır (kullanım hatası, exit 2).
        for evil in ["../etc/passwd", "..", ".", "boşluklu ad", ""] {
            let err = drain_sync(&env, &args(&["info", evil])).await.unwrap_err();
            assert!(
                matches!(err, CliError::Usage(_)),
                "girilen: '{evil}', gelen: {err:?}"
            );
            assert_eq!(err.exit_code(), 2);
        }

        // 2) Bulunan plugin.
        let out = drain_sync(&env, &args(&["info", "alpha"])).await.unwrap();
        assert!(out.contains("ad:          alpha"), "çıktı: {out}");
        assert!(out.contains("sürüm:       1.2.3"), "çıktı: {out}");
        assert!(out.contains("api_version: 1"), "çıktı: {out}");
        assert!(
            out.contains("izinler:     network=true filesystem=false"),
            "çıktı: {out}"
        );
        assert!(out.contains("tool'lar:    search, read"), "çıktı: {out}");
        assert!(out.contains("manifest:"), "çıktı: {out}");

        // 3) Bulunamayan.
        let err = drain_sync(&env, &args(&["info", "yok"])).await.unwrap_err();
        assert!(err.to_string().contains("plugin bulunamadı: 'yok'"));
        assert!(err.to_string().contains("plugin list"));
    }

    #[tokio::test]
    async fn remove_removes_and_reports_missing() {
        let dir = TempDir::new();
        let env = env(&dir);
        let registry = dir.path().join("plugins");
        must(fs::create_dir_all(&registry).await);
        must(fs::write(registry.join("kit.toml"), toml_text("kit", "1.0.0")).await);

        let out = drain_sync(&env, &args(&["remove", "kit"])).await.unwrap();
        assert!(out.contains("kaldırıldı: kit"), "çıktı: {out}");
        assert!(!registry.join("kit.toml").exists(), "dosya silinmeli");

        let err = drain_sync(&env, &args(&["remove", "kit"]))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("plugin bulunamadı: 'kit'"));
        // Yol geçişi kapısı.
        let err = drain_sync(&env, &args(&["remove", "../../etc/passwd"]))
            .await
            .unwrap_err();
        assert!(matches!(err, CliError::Usage(_)), "gelen: {err:?}");
    }

    #[tokio::test]
    async fn new_generates_parseable_and_token_free_project() {
        let dir = TempDir::new();
        let env = CliEnv::new(dir.path().join("plugins"));

        let out = drain_sync(
            &env,
            &args(&[
                "new",
                "my-tools",
                "--dir",
                dir.path().join("dev").to_str().unwrap(),
                "--description",
                "benim \"özel\" tool'larım",
                "--network",
            ]),
        )
        .await
        .unwrap();
        assert!(out.contains("iskelet üretildi"), "çıktı: {out}");
        assert!(
            out.contains("rustup target add wasm32-unknown-unknown"),
            "çıktı: {out}"
        );

        let target = dir.path().join("dev").join("my-tools");
        for file in [
            "Cargo.toml",
            "hermes-plugin.toml",
            "src/lib.rs",
            "build-wasm.ps1",
            "README.md",
        ] {
            assert!(target.join(file).exists(), "{file} üretilmeli");
        }

        // Manifest ayrıştırılır ve beyanları taşır.
        let manifest = crate::manifest::PluginManifest::from_toml_str(&must(
            fs::read_to_string(target.join("hermes-plugin.toml")).await,
        ))
        .unwrap();
        assert_eq!(manifest.plugin.name, "my-tools");
        assert!(manifest.permissions.network);
        assert!(!manifest.permissions.filesystem);
        assert_eq!(manifest.tools.enabled, ["my-tools"]);

        // lib.rs şablonunda yer tutucu kalmaz ve tool adı gömülür.
        let lib = must(fs::read_to_string(target.join("src").join("lib.rs")).await);
        assert!(!lib.contains("@@"), "yer tutucu kaldı");
        assert!(lib.contains("b\"my-tools\""));

        // Cargo.toml rakamla başlayan ada ön ek koyar.
        let out = drain_sync(
            &env,
            &args(&[
                "new",
                "2024-tools",
                "--dir",
                dir.path().join("dev").to_str().unwrap(),
            ]),
        )
        .await
        .unwrap();
        assert!(out.contains("iskelet üretildi"), "çıktı: {out}");
        let cargo = must(
            fs::read_to_string(dir.path().join("dev").join("2024-tools").join("Cargo.toml")).await,
        );
        assert!(
            cargo.contains("name = \"plugin-2024-tools\""),
            "cargo: {cargo}"
        );

        // Mevcut hedef ret edilir (aynı --dir altında ikinci üretim).
        let err = drain_sync(
            &env,
            &args(&[
                "new",
                "my-tools",
                "--dir",
                dir.path().join("dev").to_str().unwrap(),
            ]),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("hedef zaten var"), "mesaj: {err}");
    }

    #[tokio::test]
    async fn new_rejects_invalid_names_and_flags() {
        let dir = TempDir::new();
        let env = CliEnv::new(dir.path().join("plugins"));

        for evil in ["boşluklu", "../sızma", "", "a".repeat(65).as_str()] {
            let err = drain_sync(&env, &args(&["new", evil])).await.unwrap_err();
            assert!(
                matches!(err, CliError::Usage(_)),
                "girilen: '{evil}' → {err:?}"
            );
            assert!(err.to_string().contains("geçersiz plugin adı"));
        }

        let err = drain_sync(&env, &args(&["new"])).await.unwrap_err();
        assert!(matches!(err, CliError::Usage(_)));

        let err = drain_sync(&env, &args(&["new", "ok-ad", "--sallama"]))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("bilinmeyen bayrak"));

        let err = drain_sync(&env, &args(&["new", "ok-ad", "--dir"]))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("--dir için değer gerekli"));
    }

    /// `new` çıktısı sonradan `install`/`list`/`info` ile bulunabilir
    /// (CLI döngüsü; üretim geçici dizine yapılır — CWD kirletme yok).
    #[tokio::test]
    async fn install_new_output_round_trip() {
        let dir = TempDir::new();
        let env = CliEnv::new(dir.path().join("plugins"));
        drain_sync(
            &env,
            &args(&["new", "akis-testi", "--dir", dir.path().to_str().unwrap()]),
        )
        .await
        .unwrap();

        let source = dir.path().join("akis-testi").join("hermes-plugin.toml");
        let out = drain_sync(&env, &args(&["install", source.to_str().unwrap()]))
            .await
            .unwrap();
        assert!(out.contains("kuruldu: akis-testi 0.1.0"), "çıktı: {out}");

        let out = drain_sync(&env, &args(&["list"])).await.unwrap();
        assert!(out.contains("akis-testi"), "çıktı: {out}");
        assert!(out.contains("tool: akis-testi"), "çıktı: {out}");

        let out = drain_sync(&env, &args(&["info", "akis-testi"]))
            .await
            .unwrap();
        assert!(out.contains("ad:          akis-testi"), "çıktı: {out}");
    }
}
