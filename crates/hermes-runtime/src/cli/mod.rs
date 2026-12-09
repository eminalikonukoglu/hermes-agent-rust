//! `hermes` CLI yüzeyi (Phase 5 N — beta kalite kapısı).
//!
//! Komutlar: `run`, `serve`, `models`, `bench`, `doctor`. İkilinin giriş
//! noktası (`src/bin/hermes.rs`) bu modüldeki [`run`] fonksiyonunu çağırır ve
//! dönen exit koduyla çıkar; tüm davranış (help, hata mesajları, exit kodları)
//! burada yaşadığından **çevrimdışı test edilebilir**.
//!
//! ## Exit kod sözleşmesi
//!
//! 0 başarı · 2 kullanım · 3 config · 4 provider/çalıştırma · 5 iç hata.
//! Ayrıntı ve tablo: [`errors`] modül doc'u. Sınıflandırma
//! [`errors::classify_error`], kullanıcı-dostu mesaj
//! [`errors::friendly_report`] ile üretilir.
//!
//! ## Komutlar
//!
//! - `hermes run "görev"` — tek turn; config'te `base_url` yoksa **offline**
//!   mock provider ile çalışır ve event akışını adım adım basar.
//!   `--approval auto|deny` onay sink'ini seçer (CLI > `HERMES_APPROVAL_MODE`
//!   env'i > config > auto); `--tools filesystem,terminal,web,code,browser`
//!   kaydedilecek tool setlerini seçer (verildiğinde tool motorunu açar).
//! - `hermes serve` — OpenAI-uyumlu API'yi (`hermes-api` Axum router)
//!   açar: `POST /v1/chat/completions`, `GET /v1/models`, `GET /healthz`.
//!   Varsayılan adres `127.0.0.1:4096`; auth `HERMES_API_TOKEN` ile,
//!   upstream `HERMES_PROVIDER_*` env'leriyle seçilir (bkz. `serve`).
//! - `hermes models` — aktif provider/model/tool yüzeyini raporlar.
//! - `hermes bench` — PLAN §13 ölçüm hattı: klasik senaryo 1–5 kümesi;
//!   Phase 4 "F" modları `--longrun` (senaryo 6: uzun koşu stabilite),
//!   `--fault` (senaryo 7: provider timeout + fallback zinciri), `--cancel`
//!   (senaryo 10: iptal + kurtarma) ve `--compare` (base-hermes
//!   karşılaştırma protokolü v1 okuyucusu). p50/p95/p99 ve çalışma ortamı
//!   notu taşıyan JSON + markdown rapor üretir
//!   ([`crate::bench`]; protokol BENCHMARKS.md'de).
//! - `hermes doctor` — tamamen çevrimdışı ortam tanılama (Phase 5 N).

pub mod doctor;
pub mod errors;
pub mod version;

pub use doctor::{Check, DoctorInput, DoctorReport, EnvLookup, Severity, run_doctor, worst_exit};
pub use errors::{
    EXIT_CONFIG, EXIT_INTERNAL, EXIT_OK, EXIT_PROVIDER, EXIT_USAGE, ErrorCategory, classify_error,
    friendly_report,
};
pub use version::{os_arch_line, version_line};

use std::path::{Path, PathBuf};

use crate::{
    ApprovalMode, Runtime, RuntimeConfig, ToolSet, TurnReport, cdp_port_from_env,
    ensure_browser_cdp, resolve_approval_mode,
};
use anyhow::Context as _;
use clap::{Parser, Subcommand};
use hermes_agent::TurnEvent;

/// CLI'sız ilk çalıştırmada kullanılan varsayılan config dosyası adı.
pub const DEFAULT_CONFIG_FILE: &str = "hermes.toml";

/// İlk-açılış yönlendirmesi: config bulunamadığında stderr'a basılır.
pub const FIRST_RUN_HINT: &str = "not: 'hermes.toml' bulunamadı — varsayılan (mock/offline) profil kullanılıyor.\n\
     İlk kurulum: örnek config için `hermes.toml.example`, hızlı başlangıç için docs/quickstart.md,\n\
     ortam denetimi için `hermes doctor`.";

/// Config'in hangi yoldan geldiği (ilk-açılış deneyimi için).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigOrigin {
    /// `--config` ile açıkça verilmiş dosya (yoksa hatadır).
    Explicit,
    /// Varsayılan yolda (`hermes.toml`) bulunan dosya.
    Found,
    /// Hiçbir dosya yok; varsayılan profil kullanıldı (ilk-açılış).
    Defaulted,
}

/// Kök help'in kapanış bloğu: exit kod sözleşmesi + tanılama işareti.
pub const EXIT_CODE_HELP: &str = "Exit kodları:
  0  başarı
  2  kullanım hatası (söz dizimi, bayrak kombinasyonu, adres/port)
  3  config hatası (okuma/ayrıştırma/geçersiz env değeri)
  4  provider/çalıştırma hatası (turn arızası, upstream)
  5  iç hata (beklenmeyen arıza)

Ortam denetimi: hermes doctor (tamamen çevrimdışı)
İlk kurulum:    hermes.toml.example + docs/quickstart.md";

/// Komut satırı arayüzü.
#[derive(Debug, Parser)]
#[command(
    name = "hermes",
    version = version::version_text(),
    about = "HERMES RUST — native agent runtime CLI",
    long_about = "HERMES RUST — native agent runtime CLI

Offline mock provider ile ağsız çalışır; gerçek sağlayıcıya geçiş \
`hermes.toml` içindeki `base_url` + `api_key_env` ile tek adımdır.",
    after_help = EXIT_CODE_HELP
)]
pub struct Cli {
    /// Yapılandırma dosyası (TOML); verilmezse `hermes.toml` denenir.
    #[arg(short, long, global = true)]
    pub config: Option<PathBuf>,

    /// Onay modu: `auto` (varsayılan; yüksek riskli çağrılarda uyarı) veya
    /// `deny` (tüm onay isteklerini reddet). Öncelik: CLI bayrağı >
    /// `HERMES_APPROVAL_MODE` env'i > config dosyası > `auto`.
    #[arg(long, global = true)]
    pub approval: Option<ApprovalMode>,

    /// Kaydedilecek tool setleri (virgülle ayrılmış):
    /// `filesystem,terminal,web,code,browser`. Verildiğinde tool motoru
    /// (`tools_enabled`) zorunlu açılır; verilmezse config'teki seçim
    /// (varsayılan `filesystem`) geçerlidir.
    #[arg(long, global = true)]
    pub tools: Option<String>,

    /// Çalıştırılacak alt komut.
    #[command(subcommand)]
    pub command: Command,
}

/// Alt komutlar.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Tek agent turn'i çalıştırır (Gün 7 demosu; offline mock ile çalışır).
    #[command(after_help = "Örnekler:
  hermes run \"Bildirim sistemini derle\"          # offline mock provider
  hermes run --approval deny \"görev\"             # güvenli mod (onay yok)
  hermes run --tools filesystem,terminal \"görev\" # tool motoru açık
  hermes run --config yer/hermes.toml \"görev\"    # açık config")]
    Run {
        /// Çalıştırılacak görev metni.
        task: String,
    },
    /// API sunucusu: OpenAI-uyumlu `hermes-api` router'ını dinler.
    #[command(after_help = "Örnekler:
  hermes serve                              # 127.0.0.1:4096 (mock backend)
  hermes serve --bind 127.0.0.1:8080        # farklı port (çakışmada önerilir)
  HERMES_API_TOKEN=gizli hermes serve       # Bearer auth zorunlu mod
Uçlar: POST /v1/chat/completions · GET /v1/models · GET /healthz")]
    Serve {
        /// Dinlenecek adres (`host:port`); varsayılan 127.0.0.1:4096.
        #[arg(long, default_value = "127.0.0.1:4096")]
        bind: String,
    },
    /// Aktif provider/model/tool yüzeyini gösterir.
    #[command(after_help = "Örnekler:
  hermes models                    # config'siz: mock/offline yüzey
  hermes models --tools filesystem # tool registry yüzeyini de gösterir
Tanılama için: hermes doctor")]
    Models,
    /// PLAN §13 ilk küme benchmark raporu üretir (JSON + markdown).
    /// Mod bayrakları: `--longrun` (senaryo 6), `--fault` (senaryo 7),
    /// `--cancel` (senaryo 10), `--compare` (protokol okuyucu; koşum yok).
    /// Hiçbiri verilmezse klasik beş senaryo koşar.
    #[command(after_help = "Örnekler:
  hermes bench --brief                          # kısa profil (CI ölçeği)
  hermes bench --json rapor.json --md rapor.md  # dosyalara yaz
  hermes bench --longrun --seconds 60           # senaryo 6: uzun koşu
  hermes bench --fault                          # senaryo 7: fallback zinciri
  hermes bench --cancel                         # senaryo 10: iptal+kurtarma
  hermes bench --compare rust.json py.json      # protokol v1 okuyucu")]
    Bench {
        /// JSON raporun yazılacağı yol.
        #[arg(long)]
        json: Option<PathBuf>,
        /// Markdown raporun yazılacağı yol; verilmezse stdout'a basılır.
        #[arg(long)]
        markdown: Option<PathBuf>,
        /// Kısa profil (CI/test ölçeği; küçük örnek sayıları).
        #[arg(long)]
        brief: bool,

        /// Senaryo 6 — uzun koşu stabilite profili (`--seconds`/`--interval-ms`).
        #[arg(long)]
        longrun: bool,
        /// Senaryo 6 toplam süresi (saniye; standart 3600).
        #[arg(long)]
        seconds: Option<u64>,
        /// Senaryo 6 örnekleme tick aralığı (ms; standart 500).
        #[arg(long)]
        interval_ms: Option<u64>,
        /// Senaryo 6'da checkpoint'i kapatır (yalnız loop gecikmesi ölçülür).
        #[arg(long)]
        no_checkpoint: bool,

        /// Senaryo 7 — provider timeout + fallback zinciri ölçümü.
        #[arg(long)]
        fault: bool,

        /// Senaryo 10 — iptal + kurtarma profili.
        #[arg(long)]
        cancel: bool,

        /// Karşılaştırma protokolü okuyucusu: `--compare RUST.json PYTHON.json`
        /// (koşum YAPMAZ; protokol v1 doğrulaması + markdown tablo).
        #[arg(long, num_args = 2, value_names = ["RUST_JSON", "PYTHON_JSON"])]
        compare: Option<Vec<String>>,

        /// Koşum sonucunu ayrıca karşılaştırma protokolü (v1) JSON'u olarak
        /// yazar (`hermes bench --compare`'ın RUST tarafı girdisi).
        #[arg(long)]
        compare_json: Option<PathBuf>,
    },
    /// Çevrimdışı ortam tanılama: config/env/checkpoint/OS raporu + en kötü
    /// kaleme göre exit kodu (Phase 5 N). Ağ erişimi YAPMAZ.
    #[command(after_help = "Örnekler:
  hermes doctor                       # cwd'deki hermes.toml + gerçek env
  hermes doctor --config yer.toml     # açık config dosyası
Denetlenen kalemler: sürüm/OS, config bulunurluğu+şeması, model/base_url,
api_key_env (ADLI env tanımlı mı — değer ASLA basılmaz), checkpoint dizini
yazılabilirliği, HERMES_APPROVAL_MODE / HERMES_CDP_PORT geçerliliği.
Çıkış: her kalem [OK]/[UYARI]/[HATA]; exit kodu en kötü HATA kalemidir.")]
    Doctor,
    /// Plugin yönetimi (`list|install|info|remove|new`): argümanlar birebir
    /// `hermes-plugins::cli::dispatch`'e iletilir (faz 5 L sözleşmesi;
    /// tek çağrı noktası). `--help` bu alt komutta L'nin kullanım özetine
    /// düşer (trailing argüman aktarımı).
    #[command(after_help = "Örnekler:
  hermes plugin list                            # kurulu pluginler
  hermes plugin install echo.toml               # yerel manifest kurulumu
  hermes plugin install https://.../echo.json   # uzak manifest (http transport)
  hermes plugin info echo                       # ayrıntılar
  hermes plugin remove echo                     # kaldırma
  hermes plugin new hello-plugin                # SDK iskeleti (derleme talimatıyla)
Registry dizini: HERMES_PLUGIN_DIR env'i ya da .hermes/plugins; --registry ile
komut başına geçersiz kılınır.")]
    Plugin {
        /// Dispatch'e iletilen ham argümanlar: `list`, `install <kaynak>
        /// [--force]`, `info <ad>`, `remove <ad>`, `new <ad> [...]`.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

/// CLI çalıştırır: parse → config → komut → exit kodu.
///
/// Dönen `i32` süreç exit kodudur (sözleşme: [`errors`] modül doc'u). Hata
/// durumunda kullanıcı-dostu rapor stderr'a basılır; clap `--help`/`--version`
/// çıktıları kendi akışına basılır ve 0 döner.
pub async fn run<I, T>(args: I) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(err) => {
            // clap; yardım/sürüm çıktısını stdout'a, hataları stderr'a basar.
            // `--version` zenginleştirilmiş metni [`version::version_text`]
            // üzerinden basar (Command::version).
            let _ = err.print();
            return err.exit_code();
        }
    };

    let outcome = dispatch(&cli).await;
    match outcome {
        Ok(code) => code,
        Err(err) => {
            let (code, report) = friendly_report(&err);
            eprintln!("{report}");
            code
        }
    }
}

/// Komutu seçip çalıştırır; başarıda exit kodu döner.
async fn dispatch(cli: &Cli) -> anyhow::Result<i32> {
    // Doctor: config yüklemeden ÇALIŞIR (bozuk config de tanılanmalıdır).
    if matches!(cli.command, Command::Doctor) {
        return run_doctor_command(cli);
    }

    let (mut config, origin) = load_config_with_origin(cli.config.as_deref())?;

    // İlk-açılış: config yoksa dostça yönlendirme (stderr; stdout temiz kalır).
    if origin == ConfigOrigin::Defaulted {
        eprintln!("{FIRST_RUN_HINT}");
    }

    // Onay modu: CLI bayrağı > env (HERMES_APPROVAL_MODE) > config > auto
    // ("env < CLI flag" önceliği; çözümleyici saf, env'i kendisi okumaz).
    let hermes_approval_mode = std::env::var("HERMES_APPROVAL_MODE").ok();
    config.approval_mode = resolve_approval_mode(
        cli.approval,
        hermes_approval_mode.as_deref(),
        config.approval_mode,
    )?;

    // --tools açıkça verildiyse tool motorunu aç ve set seçimini uygula.
    if let Some(tools) = &cli.tools {
        config.tools = Some(tools.clone());
        config.tools_enabled = true;
    }

    match &cli.command {
        Command::Run { task } => {
            cmd_run(config, task).await?;
            Ok(EXIT_OK)
        }
        Command::Serve { bind } => {
            cmd_serve(bind).await?;
            Ok(EXIT_OK)
        }
        Command::Models => {
            cmd_models(&config).await?;
            Ok(EXIT_OK)
        }
        Command::Bench {
            json,
            markdown,
            brief,
            longrun,
            seconds,
            interval_ms,
            no_checkpoint,
            fault,
            cancel,
            compare,
            compare_json,
        } => {
            cmd_bench(
                json.clone(),
                markdown.clone(),
                *brief,
                *longrun,
                *seconds,
                *interval_ms,
                *no_checkpoint,
                *fault,
                *cancel,
                compare.clone(),
                compare_json.clone(),
            )
            .await?;
            Ok(EXIT_OK)
        }
        // Doctor dispatch() başında ele alınır (config'siz çalışmalıdır);
        // savunmacı kalem: buraya düşerse beklenmedik durum → iç hata (5).
        &Command::Doctor => Err(anyhow::anyhow!("doctor erken dönüş dışında çalıştırıldı")),
        // Plugin: L'nin dispatch'i kendi exit sözleşmesini taşır (2/5) —
        // kod doğrudan döner (friendly katmana girmez).
        Command::Plugin { args } => cmd_plugin(args).await,
    }
}

/// `hermes plugin ...`: L'nin `hermes-plugins::cli` dispatch'ine **tek
/// çağrı noktası** (faz 5 N×L koordinasyon sözleşmesi).
///
/// - `plugin-cli` feature'ı açıkken: argümanlar birebir L'nin
///   `dispatch`'ine iletilir; registry dizini `HERMES_PLUGIN_DIR` env'i
///   doluysa o, değilse `<cwd>/.hermes/plugins` (komuta özgü `--registry`
///   bayrağı L tarafından env'i geçersiz kılar). Çıktı stdout'a; hata
///   metni stderr'a + L'nin [`hermes_plugins::cli::CliError::exit_code`]
///   koduyla çıkar (2 kullanım / 5 operasyonel — friendly katmana girmez).
/// - Feature kapalıyken (faz 5(l) merge öncesi): yalın stub — mesajla
///   birlikte iç hata (5) döner; derleme kırılmaz.
async fn cmd_plugin(args: &[String]) -> anyhow::Result<i32> {
    #[cfg(feature = "plugin-cli")]
    {
        let dir = std::env::var("HERMES_PLUGIN_DIR").ok();
        let env = hermes_plugins::cli::CliEnv::new(resolve_plugin_registry_dir(dir.as_deref()));
        let mut out = std::io::stdout().lock();
        match hermes_plugins::cli::dispatch(args, &env, &mut out).await {
            Ok(()) => Ok(EXIT_OK),
            Err(err) => {
                let code = err.exit_code();
                eprintln!("hata: {err}");
                Ok(code)
            }
        }
    }
    #[cfg(not(feature = "plugin-cli"))]
    {
        let _ = args;
        eprintln!(
            "hata: plugin alt komutları bu derlemede etkin değil — \
             phase5(l) merge'i sonrası `--features plugin-cli` ile derleyin"
        );
        Ok(EXIT_INTERNAL)
    }
}

/// Plugin registry dizini için varsayılan çözümleme: `HERMES_PLUGIN_DIR`
/// env'i doluysa o; yoksa taban dizin altındaki `.hermes/plugins`.
///
/// `env_value`: env değeri (`None` = tanımlı değil); testlerde enjeksiyon
/// için parametrelidir.
#[must_use]
pub fn resolve_plugin_registry_dir(env_value: Option<&str>) -> std::path::PathBuf {
    match env_value.map(str::trim).filter(|value| !value.is_empty()) {
        Some(dir) => std::path::PathBuf::from(dir),
        None => std::env::current_dir()
            .unwrap_or_else(|_| std::path::PathBuf::from("."))
            .join(".hermes")
            .join("plugins"),
    }
}

/// `hermes doctor`: tanılama girdisini gerçek ortamdan kurar, raporu
/// stdout'a basar ve önerilen exit kodunu döner.
///
/// `base_dir` süreç çalışma dizinidir; env okuma gerçek `std::env::var`
/// üzerinden yapılır (değerler ASLA raporlanmaz — yalnız tanımlılık).
fn run_doctor_command(cli: &Cli) -> anyhow::Result<i32> {
    let base_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let input = DoctorInput {
        config_path: cli.config.clone(),
        base_dir,
        env_lookup: Box::new(|name| std::env::var(name).ok()),
        version_info: format!("{} — {}", version_line(), os_arch_line()),
    };
    let report = run_doctor(input);
    println!("{}", report.text);
    Ok(report.exit_code)
}

/// Config yükler ve kaynağını raporlar: `--config` verilmişse dosya
/// zorunludur ([`ConfigOrigin::Explicit`]); değilse `base_dir` altındaki
/// [`DEFAULT_CONFIG_FILE`] aranır (bulunursa [`ConfigOrigin::Found`],
/// bulunamazsa varsayılan profil + [`ConfigOrigin::Defaulted`]).
///
/// # Hatalar
/// Dosya okuma/ayrıştırma hataları ([`RuntimeConfig::load`] sözleşmesi).
pub fn load_config_with_origin(
    explicit: Option<&Path>,
) -> anyhow::Result<(RuntimeConfig, ConfigOrigin)> {
    let base_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    load_config_with_origin_at(&base_dir, explicit)
}

/// [`load_config_with_origin`]ın taban dizinli (test edilebilir) biçimi:
/// varsayılan config dosyası `base_dir` altında aranır.
///
/// # Hatalar
/// Dosya okuma/ayrıştırma hataları ([`RuntimeConfig::load`] sözleşmesi).
pub fn load_config_with_origin_at(
    base_dir: &Path,
    explicit: Option<&Path>,
) -> anyhow::Result<(RuntimeConfig, ConfigOrigin)> {
    match explicit {
        Some(path) => Ok((RuntimeConfig::load(path)?, ConfigOrigin::Explicit)),
        None => {
            let default_path = base_dir.join(DEFAULT_CONFIG_FILE);
            if default_path.exists() {
                Ok((RuntimeConfig::load(&default_path)?, ConfigOrigin::Found))
            } else {
                Ok((RuntimeConfig::default(), ConfigOrigin::Defaulted))
            }
        }
    }
}

/// `hermes run`: tek turn + adım adım event basımı.
async fn cmd_run(config: RuntimeConfig, task: &str) -> anyhow::Result<()> {
    if task.trim().is_empty() {
        anyhow::bail!("görev metni boş");
    }

    // Browser seti seçiliyse CDP tarayıcısını hazırla (kibarca hata: env
    // bozuksa/süreç başlatılamazsa/port açılmazsa turn başlamadan döner).
    if config.tools_enabled {
        let sets = config.tool_sets()?;
        if sets.contains(&ToolSet::Browser) {
            let port = cdp_port_from_env()?;
            ensure_browser_cdp(port).await?;
        }
    }

    let runtime = Runtime::from_config(config)?;
    let session_id = format!("cli-{}", uuid::Uuid::now_v7());
    println!(
        "Hermes çalışıyor (sağlayıcı: {})",
        runtime.gateway().provider_id()
    );

    let report = runtime
        .run_turn(&session_id, task)
        .await
        .context("turn yürütmesi başarısız")?;

    print_report(&report);
    // Hatalı turn, CLI'da sözleşmeye göre kod 4 ile raporlanır (sınıflandırma
    // imzası: [`errors::TURN_FAILED_MARKER`]).
    if report.is_failed() {
        anyhow::bail!(errors::TURN_FAILED_MARKER);
    }
    Ok(())
}

/// Turn raporunu adım adım konsola basar.
fn print_report(report: &TurnReport) {
    if let Some(plan) = &report.plan {
        println!("Plan: {} adım", plan.step_count());
        for (index, step) in plan.steps.iter().enumerate() {
            let dependency = step
                .depends_on
                .first()
                .map_or_else(String::new, |dep| format!(" (bağımlılık: {dep})"));
            println!(
                "  {}. {} [{}]{}",
                index + 1,
                step.title,
                step.kind.as_str(),
                dependency
            );
        }
        if report.dag_waves.len() > 1 {
            let waves = report
                .dag_waves
                .iter()
                .map(|wave| wave.join(", "))
                .collect::<Vec<_>>()
                .join(" -> ");
            println!("DAG dalgaları: {waves}");
        }
    }

    for event in &report.events {
        match event {
            TurnEvent::PhaseChanged { from, to } => {
                println!("==> faz: {} -> {}", phase_name(*from), phase_name(*to));
            }
            TurnEvent::TextDelta { delta } => {
                print!("{delta}");
            }
            TurnEvent::ToolCallStarted { id, name } => {
                println!("==> tool başlıyor: {name} ({id})");
            }
            TurnEvent::ToolCallFinished { id, is_error } => {
                let sonuc = if *is_error { "hata" } else { "tamam" };
                println!("==> tool bitti: {id} [{sonuc}]");
            }
            TurnEvent::TurnCompleted => println!("==> turn tamamlandı"),
            TurnEvent::TurnFailed { reason } => println!("==> turn hata: {reason}"),
            TurnEvent::TurnCancelled => println!("==> turn iptal edildi"),
            TurnEvent::SteerApplied { applied } => {
                println!("==> steer uygulandı: {applied} girdi transcript'e eklendi");
            }
            TurnEvent::BudgetWrapup {
                iteration_count,
                max_iterations,
            } => {
                println!("==> bütçe wrap-up: {iteration_count}/{max_iterations} iterasyon");
            }
            TurnEvent::ToolCallsDeferred { count } => {
                println!("==> tool dalgası ertelendi: {count} çağrı");
            }
        }
    }

    if report.is_failed() {
        eprintln!("Turn hata ile kapandı.");
    }

    println!("Yanıt:");
    for line in report.final_response.lines() {
        println!("  {line}");
    }
    println!(
        "Kullanım: giriş {} token, çıkış {} token",
        report.usage.input_tokens, report.usage.output_tokens
    );
    if let Some(err) = &report.checkpoint_error {
        eprintln!("uyarı: checkpoint yazılamadı: {err}");
    }
}

/// [`hermes_agent::TurnPhase`] değerlerinin konsol adı (snake_case, serde
/// biçimiyle uyumlu).
fn phase_name(phase: hermes_agent::TurnPhase) -> &'static str {
    use hermes_agent::TurnPhase as Phase;
    match phase {
        Phase::Idle => "idle",
        Phase::Preparing => "preparing",
        Phase::AwaitingModel => "awaiting_model",
        Phase::ProcessingToolCalls => "processing_tool_calls",
        Phase::WaitingApproval => "waiting_approval",
        Phase::Finalizing => "finalizing",
        Phase::Completed => "completed",
        Phase::Failed => "failed",
        Phase::Cancelled => "cancelled",
    }
}

/// `hermes bench`: PLAN §13 ölçüm hattı.
///
/// Mod çözümü:
///
/// - `--compare` verilirse **okuma modu**: iki protokol JSON'u doğrulanır ve
///   tablo stdout'a basılır (koşum yapılmaz; diğer bayraklarla birlikte
///   verilmesi hatadır).
/// - Aksi halde yalnız bir koşum modu seçilebilir (`--longrun`/`--fault`/
///   `--cancel`); hiçbiri seçilmezse klasik beş senaryo koşar.
///
/// Tüm koşum modlarında `--json`/`--markdown` ham raporu, `--compare-json`
/// protokol (v1) tarafını yazar (RUST tarafı girdisi).
#[allow(clippy::too_many_arguments)] // clap CLI yüzeyi birebir yansıtılır
async fn cmd_bench(
    json: Option<PathBuf>,
    markdown: Option<PathBuf>,
    brief: bool,
    longrun: bool,
    seconds: Option<u64>,
    interval_ms: Option<u64>,
    no_checkpoint: bool,
    fault: bool,
    cancel: bool,
    compare: Option<Vec<String>>,
    compare_json: Option<PathBuf>,
) -> anyhow::Result<()> {
    // --- Okuma modu: karşılaştırma protokolü -----------------------------
    if let Some(paths) = compare {
        anyhow::ensure!(
            paths.len() == 2,
            "--compare iki yol bekler: RUST.json PYTHON.json (verilen: {})",
            paths.len()
        );
        anyhow::ensure!(
            !longrun && !fault && !cancel && compare_json.is_none() && !brief,
            "--compare yalnız okuma modudur; koşum bayraklarıyla birlikte verilmez"
        );
        let rust_text = std::fs::read_to_string(&paths[0])
            .with_context(|| format!("RUST tarafı okunamadı: {}", paths[0]))?;
        let python_text = std::fs::read_to_string(&paths[1])
            .with_context(|| format!("PYTHON tarafı okunamadı: {}", paths[1]))?;
        let rust_side = crate::bench::compare::CompareSide::parse(&rust_text)
            .with_context(|| format!("RUST tarafı doğrulamadı: {}", paths[0]))?;
        let python_side = crate::bench::compare::CompareSide::parse(&python_text)
            .with_context(|| format!("PYTHON tarafı doğrulamadı: {}", paths[1]))?;
        let table = crate::bench::compare::compare_table(&rust_side, &python_side)?;
        print!("{table}");
        return Ok(());
    }

    // --- Mod seçimi ------------------------------------------------------
    let mode_count = usize::from(longrun) + usize::from(fault) + usize::from(cancel);
    anyhow::ensure!(
        mode_count <= 1,
        "--longrun, --fault ve --cancel aynı anda seçilemez (yalnız bir ölçüm modu)"
    );

    // --- Senaryo 6: uzun koşu -------------------------------------------
    if longrun {
        let mut params = if brief {
            crate::bench::stability::StabilityParams::brief()
        } else {
            crate::bench::stability::StabilityParams::standard()
        };
        if let Some(value) = seconds {
            params.duration_secs = value;
        }
        if let Some(value) = interval_ms {
            params.tick_ms = value;
        }
        params.checkpoint = !no_checkpoint;

        let report = crate::bench::stability::run_stability_scenario(params)
            .await
            .context("senaryo 6 (uzun koşu) arızası")?;
        write_compare_side(compare_json.as_ref(), &report.to_compare_json()?);
        write_report_outputs(
            json.as_ref(),
            markdown.as_ref(),
            &report.to_json()?,
            &report.to_markdown(),
        )?;
        return Ok(());
    }

    // --- Senaryo 7: fallback zinciri --------------------------------------
    if fault {
        let params = if brief {
            crate::bench::fallback::FallbackParams::brief()
        } else {
            crate::bench::fallback::FallbackParams::standard()
        };
        let report = crate::bench::fallback::run_fallback_scenario(params)
            .await
            .context("senaryo 7 (fallback) arızası")?;
        write_compare_side(compare_json.as_ref(), &report.to_compare_json()?);
        write_report_outputs(
            json.as_ref(),
            markdown.as_ref(),
            &report.to_json()?,
            &report.to_markdown(),
        )?;
        return Ok(());
    }

    // --- Senaryo 10: iptal + kurtarma ------------------------------------
    if cancel {
        let params = if brief {
            crate::bench::cancellation::CancellationParams::brief()
        } else {
            crate::bench::cancellation::CancellationParams::standard()
        };
        let report = crate::bench::cancellation::run_cancellation_scenario(params)
            .await
            .context("senaryo 10 (iptal+kurtarma) arızası")?;
        write_compare_side(compare_json.as_ref(), &report.to_compare_json()?);
        write_report_outputs(
            json.as_ref(),
            markdown.as_ref(),
            &report.to_json()?,
            &report.to_markdown(),
        )?;
        return Ok(());
    }

    // --- Klasik beş senaryo (mevcut davranış korunur) ---------------------
    let params = if brief {
        crate::BenchParams::brief()
    } else {
        crate::BenchParams::standard()
    };
    let report = crate::run_all(params)
        .await
        .context("benchmark senaryoları koşulamadı")?;
    write_compare_side(compare_json.as_ref(), &report.to_compare_json()?);

    if let Some(path) = &json {
        std::fs::write(path, report.to_json()?).context("JSON rapor yazılamadı")?;
        println!("JSON rapor yazıldı: {}", path.display());
    }
    if let Some(path) = &markdown {
        std::fs::write(path, report.to_markdown()).context("markdown rapor yazılamadı")?;
        println!("Markdown rapor yazıldı: {}", path.display());
    }
    if markdown.is_none() {
        print!("{}", report.to_markdown());
    }
    Ok(())
}

/// Ham rapor çıktılarını yazar: `--markdown` yoksa markdown stdout'a basılır.
fn write_report_outputs(
    json: Option<&PathBuf>,
    markdown: Option<&PathBuf>,
    json_text: &str,
    markdown_text: &str,
) -> anyhow::Result<()> {
    if let Some(path) = json {
        std::fs::write(path, json_text).context("JSON rapor yazılamadı")?;
        println!("JSON rapor yazıldı: {}", path.display());
    }
    if let Some(path) = markdown {
        std::fs::write(path, markdown_text).context("markdown rapor yazılamadı")?;
        println!("Markdown rapor yazıldı: {}", path.display());
    } else {
        print!("{markdown_text}");
    }
    Ok(())
}

/// Protokol tarafı JSON'unu yazar (`--compare-json`).
fn write_compare_side(path: Option<&PathBuf>, json_text: &str) {
    if let Some(path) = path {
        if let Err(err) = std::fs::write(path, json_text) {
            eprintln!(
                "uyarı: protokol JSON yazılamadı ({}): {err}",
                path.display()
            );
        } else {
            println!("Protokol (compare v1) raporu yazıldı: {}", path.display());
        }
    }
}

/// `hermes serve`: OpenAI-uyumlu API'yi açar (mock ya da gerçek upstream).
///
/// Karar matrisi ve auth davranışı `hermes_runtime::serve` dokümantasyonunda.
async fn cmd_serve(bind: &str) -> anyhow::Result<()> {
    let config = hermes_api::ServerConfig::from_env();
    let plan = crate::serve::prepare(bind, config).await?;

    println!("Hermes API hazır: http://{}", plan.bind);
    println!("  Backend: {:?}", plan.kind);
    println!(
        "  Auth:    {}",
        if plan.auth_secured {
            "Bearer zorunlu (HERMES_API_TOKEN set edildi)"
        } else {
            "dev modu — auth YOK (güvenli mod için HERMES_API_TOKEN set edin)"
        }
    );
    println!("  Uçlar:   POST /v1/chat/completions · GET /v1/models · GET /healthz");

    plan.run()
        .await
        .context("API sunucusu beklenmedik biçimde kapandı")
}

/// `hermes models`: aktif yüzeyi raporlar.
async fn cmd_models(config: &RuntimeConfig) -> anyhow::Result<()> {
    let runtime = Runtime::from_config(config.clone())?;
    let gateway = runtime.gateway();
    let capabilities = gateway.capabilities();

    let endpoint = config.base_url.as_deref().unwrap_or("(mock — offline)");
    println!("Model:          {}", config.model);
    println!("Sağlayıcı:      {}", gateway.provider_id());
    println!("Uç nokta:       {endpoint}");
    println!("Maks. iterasyon: {}", config.max_iterations);
    println!("Onay modu:      {:?}", config.approval_mode);
    println!(
        "Tool'lar:       {}",
        if config.tools_enabled {
            let names = runtime.tool_runtime().tool_names();
            if names.is_empty() {
                "açık (registry boş)".to_owned()
            } else {
                format!("açık ({})", names.join(", "))
            }
        } else {
            "kapalı (hermes.toml: tools_enabled = true)".to_owned()
        }
    );
    println!(
        "Yetenekler:     tool_calling={}, streaming_tool_calls={}, structured_output={}, prompt_caching={}",
        capabilities.tool_calling,
        capabilities.streaming_tool_calls,
        capabilities.structured_output,
        capabilities.prompt_caching
    );
    if let Some(tokens) = capabilities.max_context_tokens {
        println!("Bağlam penceresi: {tokens} token");
    }
    Ok(())
}
