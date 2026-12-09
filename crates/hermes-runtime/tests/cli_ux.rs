//! Phase 5 N — CLI UX testleri (çevrimdışı): exit kod sözleşmesi, hata
//! sınıflandırması, kullanıcı-dostu mesajlar, `--version` zenginleştirme ve
//! ilk-açılış yönlendirmesi.
//!
//! Sözleşme tablosu: `hermes_runtime::cli::errors` modül doc'u. Tüm
//! senaryolar offline/deterministiktir (ağ yok; gerçek soket bağlanmaz).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::ErrorKind;
use std::path::PathBuf;

use clap::CommandFactory;
use hermes_runtime::cli::{
    self, Cli, ConfigOrigin, EXIT_CONFIG, EXIT_INTERNAL, EXIT_OK, EXIT_PROVIDER, EXIT_USAGE,
    ErrorCategory, classify_error, friendly_report, load_config_with_origin_at,
};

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
                "hermes-cliux-{tag}-{}-{nanos}-{attempt}",
                std::process::id()
            ));
            match std::fs::create_dir(&candidate) {
                Ok(()) => return Self { path: candidate },
                Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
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

#[test]
fn exit_code_constants_match_contract() {
    assert_eq!(EXIT_OK, 0, "0 = başarı");
    assert_eq!(EXIT_USAGE, 2, "2 = kullanım");
    assert_eq!(EXIT_CONFIG, 3, "3 = config");
    assert_eq!(EXIT_PROVIDER, 4, "4 = provider");
    assert_eq!(EXIT_INTERNAL, 5, "5 = iç hata");
}

#[test]
fn every_contract_code_is_reachable_via_classification() {
    // 0: başarı — ayrı run() senaryolarında doğrulanır.
    // 2: kullanım — bayrak kombinasyonu.
    let usage = anyhow::anyhow!("--longrun, --fault ve --cancel aynı anda seçilemez");
    assert_eq!(classify_error(&usage), ErrorCategory::Usage);
    // 3: config — ayrıştırma.
    let config = anyhow::anyhow!("config ayrıştırılamadı (hermes.toml): bozuk satır");
    assert_eq!(classify_error(&config), ErrorCategory::Config);
    // 4: provider — turn hatası.
    let provider = anyhow::anyhow!("turn hata ile kapandı");
    assert_eq!(classify_error(&provider), ErrorCategory::Provider);
    // 5: iç hata — sınıflandırılamayan.
    let internal = anyhow::anyhow!("başımıza gelen bilinmeyen arıza");
    assert_eq!(classify_error(&internal), ErrorCategory::Internal);
}

#[test]
fn port_conflict_maps_to_usage_with_bind_hint() {
    // Gerçek `serve::prepare` zincirinin birebir taklidi (gerçek soket YOK):
    // io(AddrInUse) + Türkçe bağlam.
    let err = anyhow::Error::from(std::io::Error::from(ErrorKind::AddrInUse))
        .context("'127.0.0.1:4096' adresi dinlenemedi (port kullanımda olabilir)");
    assert_eq!(classify_error(&err), ErrorCategory::Usage);
    let (code, report) = friendly_report(&err);
    assert_eq!(code, EXIT_USAGE);
    assert!(report.contains("hata: "), "rapor 'hata:' ile başlar");
    assert!(
        report.contains("--bind"),
        "port çakışmasında --bind önerilir"
    );
}

#[test]
fn missing_explicit_config_reports_quickstart_and_code_3() {
    let dir = TempDir::new("cfg-eksik");
    let missing = dir.path().join("yok-hermes.toml");
    let err = hermes_runtime::RuntimeConfig::load(&missing).unwrap_err();
    let (code, report) = friendly_report(&err);
    assert_eq!(code, EXIT_CONFIG);
    assert!(
        report.contains("quickstart.md"),
        "quickstart işareti eksik: {report}"
    );
    assert!(
        report.contains("hermes doctor"),
        "doctor önerisi eksik: {report}"
    );
}

#[test]
fn env_missing_hint_names_the_variable() {
    // NOT: raporun ilk satırı ham hata metnini taşır (kök neden); ipucu
    // satırı ise env ADINI söyler ve değeri asla yeniden basmaz.
    let err = anyhow::anyhow!("HERMES_CDP_PORT geçersiz ('dokuz'): sayı değil");
    let (code, report) = friendly_report(&err);
    assert_eq!(code, EXIT_CONFIG);
    assert!(report.starts_with("hata: "));
    assert!(
        report.contains("env 'HERMES_CDP_PORT'"),
        "env ADI söylenmeli: {report}"
    );
    assert!(
        report.contains("$env:HERMES_CDP_PORT"),
        "ayar örneği: {report}"
    );
}

#[test]
fn version_line_carries_profile_and_pkg_version() {
    let line = cli::version_line();
    assert!(
        line.starts_with(concat!("hermes ", env!("CARGO_PKG_VERSION"))),
        "sürüm satırı: {line}"
    );
    assert!(line.contains("profil="), "profil alanı eksik: {line}");
    assert!(!line.contains('\n'), "tek satır sözleşmesi");
}

#[tokio::test]
async fn version_flag_exits_successfully() {
    assert_eq!(cli::run(["hermes", "--version"]).await, EXIT_OK);
    assert_eq!(cli::run(["hermes", "-V"]).await, EXIT_OK);
}

#[tokio::test]
async fn clap_usage_error_exits_2() {
    assert_eq!(cli::run(["hermes", "--kesinlikle-yok"]).await, EXIT_USAGE);
    assert_eq!(cli::run(["hermes"]).await, EXIT_USAGE, "subcommand zorunlu");
}

#[tokio::test]
async fn help_and_version_exit_zero() {
    assert_eq!(cli::run(["hermes", "--help"]).await, EXIT_OK);
    assert_eq!(cli::run(["hermes", "models", "--help"]).await, EXIT_OK);
}

#[tokio::test]
async fn empty_task_is_usage_error() {
    assert_eq!(cli::run(["hermes", "run", "   "]).await, EXIT_USAGE);
}

#[tokio::test]
async fn broken_explicit_config_exits_3_via_run() {
    let dir = TempDir::new("bozuk-cfg");
    let path = dir.path().join("bozuk.toml");
    std::fs::write(&path, "model = 'mock'\nbozuk-toml[[[").unwrap();
    let path_str = path.to_string_lossy().into_owned();
    assert_eq!(
        cli::run(["hermes", "--config", &path_str, "models"]).await,
        EXIT_CONFIG
    );
}

#[tokio::test]
async fn bench_compare_with_missing_inputs_is_usage_error() {
    assert_eq!(
        cli::run([
            "hermes",
            "bench",
            "--compare",
            "yok-rust.json",
            "yok-python.json"
        ])
        .await,
        EXIT_USAGE
    );
}

#[tokio::test]
async fn run_turn_offline_mock_exits_zero() {
    // Mock provider (config'siz varsayılan) — tamamen offline turn.
    assert_eq!(cli::run(["hermes", "run", "merhaba dünya"]).await, EXIT_OK);
}

#[test]
fn config_origin_reflects_presence_and_explicitness() {
    let dir = TempDir::new("koken");

    // Config yok → varsayılan profil (ilk-açılış).
    let (config, origin) = load_config_with_origin_at(dir.path(), None).unwrap();
    assert_eq!(origin, ConfigOrigin::Defaulted);
    assert_eq!(config, hermes_runtime::RuntimeConfig::default());

    // Config var → bulundu.
    std::fs::write(dir.path().join("hermes.toml"), "max_iterations = 3\n").unwrap();
    let (_, origin) = load_config_with_origin_at(dir.path(), None).unwrap();
    assert_eq!(origin, ConfigOrigin::Found);

    // Açık yol → Explicit (var olan dosya).
    let explicit = dir.path().join("hermes.toml");
    let (_, origin) = load_config_with_origin_at(dir.path(), Some(&explicit)).unwrap();
    assert_eq!(origin, ConfigOrigin::Explicit);
}

#[test]
fn first_run_hint_mentions_doctor_and_quickstart() {
    // Hint metni sabittir; stdout'u değil stderr'ı hedeflediği için
    // boru hatlarını kirletmez.
    let hint = cli::FIRST_RUN_HINT;
    assert!(hint.contains("hermes doctor"));
    assert!(hint.contains("quickstart.md"));
    assert!(hint.contains("mock"));
}

#[test]
fn help_renders_all_core_subcommands() {
    let help = Cli::command().render_help().to_string();
    for name in ["run", "serve", "models", "bench", "doctor", "plugin"] {
        assert!(
            help.contains(name),
            "help '{name}' alt komutunu listelemeli"
        );
    }
}

#[test]
fn every_subcommand_help_has_examples_block() {
    // Help cilası sözleşmesi: tüm alt komutlarda tutarlı `Örnekler:` bloğu.
    let mut root = Cli::command();
    for name in ["run", "serve", "models", "bench", "doctor", "plugin"] {
        let help = root
            .find_subcommand_mut(name)
            .unwrap_or_else(|| panic!("'{name}' alt komutu help ağacında yok"))
            .render_help()
            .to_string();
        assert!(
            help.contains("Örnekler:"),
            "'{name}' help'inde Örnekler bloğu yok:\n{help}"
        );
    }
}

#[test]
fn root_help_documents_exit_contract() {
    let help = Cli::command().render_help().to_string();
    assert!(
        help.contains("Exit kodları:"),
        "exit sözleşmesi help'te: {help}"
    );
    assert!(help.contains("2  kullanım hatası"));
    assert!(help.contains("3  config hatası"));
    assert!(help.contains("4  provider"));
    assert!(help.contains("5  iç hata"));
    assert!(help.contains("hermes doctor"));
}

#[test]
fn internal_error_reports_doctor_hint() {
    let err = anyhow::anyhow!("tamamen beklenmedik arıza");
    let (code, report) = friendly_report(&err);
    assert_eq!(code, EXIT_INTERNAL);
    assert!(report.contains("hermes doctor"));
}
