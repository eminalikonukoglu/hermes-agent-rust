//! Phase 5 N — `hermes plugin` wiring testleri (çevrimdışı).
//!
//! N'nin wiring'i: clap yüzeyi (`plugin` alt komutu, trailing argüman) +
//! registry dizini çözümlemesi + L'nin `hermes-plugins::cli` dispatch'ine
//! tek çağrı noktası. L'nin komut akışları sahte transport ile (ağ YOK)
//! uçtan uca doğrulanır; gerçek `dispatch` ReqwestTransport'ı yalnız
//! kurar (ağa çıkmaz — uzak install yalnız http(s) kaynakta).
//!
//! NOT: dosya `plugin-cli` feature'ı altında derlenir (faz 5(l) merge
//! sonrası etkin; öncesinde tüm testler boş geçilir).

#![cfg(feature = "plugin-cli")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use async_trait::async_trait;
use clap::{CommandFactory, Parser};
use hermes_plugins::cli::{CliEnv, CliError, dispatch, dispatch_with_transport};
use hermes_plugins::{RemoteError, RemoteTransport};

/// Benzersiz geçici dizin (drop'ta silinir).
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let base = std::env::temp_dir();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        for attempt in 0..128u32 {
            let candidate = base.join(format!(
                "hermes-plgcli-{tag}-{}-{nanos}-{attempt}",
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

    fn path(&self) -> &std::path::Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Geçerli örnek manifest (L'nin şemasıyla; network yok → uyarısız kurulum).
const MANIFEST_TOML: &str = "\
[plugin]
name = \"echo\"
version = \"1.0.0\"
api_version = \"1\"
description = \"Yankı plugini\"

[permissions]
network = false
filesystem = false

[tools]
enabled = [\"echo\"]
";

/// Ağ erişmeyen sahte transport (offline sözleşme): her çağrı hatadır.
#[derive(Debug, Clone)]
struct OfflineTransport;

#[async_trait]
impl RemoteTransport for OfflineTransport {
    async fn get_json(&self, url: &str) -> Result<serde_json::Value, RemoteError> {
        Err(RemoteError::Transport(format!(
            "offline test transportu: ağ çağrısı beklenmedi ({url})"
        )))
    }

    async fn post_json(
        &self,
        url: &str,
        _body: &serde_json::Value,
    ) -> Result<serde_json::Value, RemoteError> {
        Err(RemoteError::Transport(format!(
            "offline test transportu: ağ çağrısı beklenmedi ({url})"
        )))
    }
}

#[tokio::test]
async fn wiring_forwards_trailing_args_to_dispatch() {
    // clap yüzeyi: `plugin` alt komutu trailing argümanları birebir taşır
    // (N↔L sözleşmesinin ilk halkası).
    let cli = hermes_runtime::cli::Cli::try_parse_from([
        "hermes",
        "plugin",
        "install",
        "manifest.toml",
        "--force",
    ])
    .unwrap();
    let hermes_runtime::cli::Command::Plugin { args } = &cli.command else {
        panic!("plugin alt komutu bekleniyordu");
    };
    assert_eq!(
        args,
        &[
            "install".to_owned(),
            "manifest.toml".to_owned(),
            "--force".to_owned()
        ]
    );

    // Hyphen değerler de (`allow_hyphen_values`) korunur.
    let cli = hermes_runtime::cli::Cli::try_parse_from([
        "hermes",
        "plugin",
        "new",
        "arac",
        "--description",
        "-zel metin",
    ])
    .unwrap();
    let hermes_runtime::cli::Command::Plugin { args } = &cli.command else {
        panic!("plugin alt komutu bekleniyordu");
    };
    assert_eq!(args.len(), 4);
    assert_eq!(args[3], "-zel metin");
}

#[test]
fn plugin_subcommand_visible_in_help() {
    let help = hermes_runtime::cli::Cli::command()
        .render_help()
        .to_string();
    assert!(
        help.contains("plugin"),
        "help 'plugin' alt komutunu listelemeli"
    );
}

#[test]
fn registry_dir_resolution_prefers_env_then_default() {
    // env dolu → o.
    assert_eq!(
        hermes_runtime::cli::resolve_plugin_registry_dir(Some("D:/ozel-plugins")),
        PathBuf::from("D:/ozel-plugins")
    );
    // env boşluk → varsayılan.
    assert_eq!(
        hermes_runtime::cli::resolve_plugin_registry_dir(Some("   "))
            .file_name()
            .and_then(|name| name.to_str()),
        Some("plugins")
    );
}

#[tokio::test]
async fn list_flow_reports_empty_registry_for_missing_dir() {
    // N'nin varsayılan davranışıyla uyum: dizin yoksa boş liste, exit 0.
    let dir = TempDir::new("list-bos");
    let registry = dir.path().join(".hermes").join("plugins");
    let env = CliEnv::new(&registry);
    let mut out = Vec::new();
    dispatch(&["list".to_owned()], &env, &mut out)
        .await
        .unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("kurulu plugin yok"), "çıktı: {text}");
}

#[tokio::test]
async fn full_lifecycle_offline_with_stub_transport() {
    // install (dosya kaynağı) → list → info → remove akışı; transport'a
    // hiç ağ çağrısı düşmez (dosya kaynağı Toml InstallSource'tur).
    let dir = TempDir::new("yasam");
    let manifest_path = dir.path().join("echo.toml");
    std::fs::write(&manifest_path, MANIFEST_TOML).unwrap();
    let registry = dir.path().join(".hermes").join("plugins");
    let env = CliEnv::new(&registry);
    let transport = OfflineTransport;

    // 1) install
    let mut out = Vec::new();
    dispatch_with_transport(
        transport.clone(),
        &[
            "install".to_owned(),
            manifest_path.to_string_lossy().into_owned(),
        ],
        &env,
        &mut out,
    )
    .await
    .unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("kuruldu: echo 1.0.0"), "çıktı: {text}");

    // 2) list
    let mut out = Vec::new();
    dispatch_with_transport(transport.clone(), &["list".to_owned()], &env, &mut out)
        .await
        .unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("echo"), "list çıktısı: {text}");

    // 3) info
    let mut out = Vec::new();
    dispatch_with_transport(
        transport.clone(),
        &["info".to_owned(), "echo".to_owned()],
        &env,
        &mut out,
    )
    .await
    .unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("Yankı plugini"), "info çıktısı: {text}");

    // 4) remove
    let mut out = Vec::new();
    dispatch_with_transport(
        transport,
        &["remove".to_owned(), "echo".to_owned()],
        &env,
        &mut out,
    )
    .await
    .unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("kaldırıldı"), "remove çıktısı: {text}");
}

#[tokio::test]
async fn install_already_installed_is_exit_5_with_force_hint() {
    let dir = TempDir::new("cift-kurulum");
    let manifest_path = dir.path().join("echo.toml");
    std::fs::write(&manifest_path, MANIFEST_TOML).unwrap();
    let registry = dir.path().join(".hermes").join("plugins");
    let env = CliEnv::new(&registry);

    let first = dispatch_with_transport(
        OfflineTransport,
        &[
            "install".to_owned(),
            manifest_path.to_string_lossy().into_owned(),
        ],
        &env,
        &mut Vec::new(),
    )
    .await;
    assert!(first.is_ok());

    let second = dispatch_with_transport(
        OfflineTransport,
        &[
            "install".to_owned(),
            manifest_path.to_string_lossy().into_owned(),
        ],
        &env,
        &mut Vec::new(),
    )
    .await
    .unwrap_err();
    assert_eq!(second.exit_code(), 5);
    assert!(second.to_string().contains("--force"), "ipucu: {second}");
}

#[tokio::test]
async fn unknown_command_and_missing_args_are_usage_exit_2() {
    let dir = TempDir::new("kullanim");
    let env = CliEnv::new(dir.path().join(".hermes").join("plugins"));

    let err = dispatch(&[], &env, &mut Vec::new()).await.unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert!(err.to_string().contains("komut gerekli"));

    let err = dispatch(&["uya".to_owned()], &env, &mut Vec::new())
        .await
        .unwrap_err();
    assert_eq!(err.exit_code(), 2);
    assert!(err.to_string().contains("bilinmeyen komut"));

    // info için ad zorunlu.
    let err = dispatch(&["info".to_owned()], &env, &mut Vec::new())
        .await
        .unwrap_err();
    assert_eq!(err.exit_code(), 2);
}

#[tokio::test]
async fn remote_install_never_touched_by_offline_transport() {
    // http(s) kaynak + offline transport → transport hatası (ağ çağrısı
    // beklenmedi) exit 5; CLI düzeyi davranış böyleyken testte ağ YOK.
    let dir = TempDir::new("uzak");
    let env = CliEnv::new(dir.path().join(".hermes").join("plugins"));
    let err = dispatch_with_transport(
        OfflineTransport,
        &[
            "install".to_owned(),
            "https://ornek.example/echo.json".to_owned(),
        ],
        &env,
        &mut Vec::new(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.exit_code(), 5);
    assert!(err.to_string().contains("offline test transportu"));
}

#[tokio::test]
async fn new_scaffold_generates_manifest_and_readme() {
    // L'nin `new` şablon üreteci: offline dosya iskeleti (wasm DERLEMEZ).
    let dir = TempDir::new("iskelet");
    let target = dir.path().join("cikti");
    let env = CliEnv::new(dir.path().join(".hermes").join("plugins"));
    let mut out = Vec::new();
    dispatch_with_transport(
        OfflineTransport,
        &[
            "new".to_owned(),
            "hello-plugin".to_owned(),
            "--dir".to_owned(),
            target.to_string_lossy().into_owned(),
        ],
        &env,
        &mut out,
    )
    .await
    .unwrap();
    let manifest = target.join("hello-plugin").join("hermes-plugin.toml");
    assert!(manifest.exists(), "manifest iskeleti üretilmeli: {out:?}");
}

#[test]
fn cli_error_exit_codes_match_n_contract() {
    // L'nin sözleşmesi N'nin numaralandırmasına hizalı: 2 kullanım, 5 operasyonel.
    let usage = CliError::Usage("kötü argüman".to_owned());
    assert_eq!(usage.exit_code(), hermes_runtime::cli::EXIT_USAGE);
    let failed = CliError::Failed("kurulum arızası".to_owned());
    assert_eq!(failed.exit_code(), hermes_runtime::cli::EXIT_INTERNAL);
}

#[tokio::test]
async fn run_level_plugin_list_smoke_is_offline_green() {
    // run() düzeyi: gerçek dispatch (ReqwestTransport kurulur, ağ YOK);
    // cwd tabanlı varsayılan dizin muhtemelen yok → boş liste → exit 0.
    let code = hermes_runtime::cli::run(["hermes", "plugin", "list"]).await;
    assert_eq!(code, hermes_runtime::cli::EXIT_OK);
}

#[tokio::test]
async fn run_level_plugin_without_args_is_usage() {
    let code = hermes_runtime::cli::run(["hermes", "plugin"]).await;
    assert_eq!(code, hermes_runtime::cli::EXIT_USAGE);
}
