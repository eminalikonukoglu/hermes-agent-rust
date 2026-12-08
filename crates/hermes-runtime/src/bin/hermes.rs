//! `hermes` ikilisi: `run`, `serve`, `models`, `bench` alt komutları (PLAN §18
//! "CLI: Clap"; Gün 7 demosu).
//!
//! - `hermes run "görev"` — tek turn; config'te `base_url` yoksa **offline**
//!   mock provider ile çalışır ve event akışını adım adım basar.
//!   `--approval auto|deny` onay sink'ini seçer (CLI > `HERMES_APPROVAL_MODE`
//!   env'i > config > auto); `--tools filesystem,terminal,web,code,browser`
//!   kaydedilecek tool setlerini seçer (verildiğinde tool motorunu açar).
//! - `hermes serve` — OpenAI-uyumlu API'yi (`hermes-api` Axum router)
//!   açar: `POST /v1/chat/completions`, `GET /v1/models`, `GET /healthz`.
//!   Varsayılan adres `127.0.0.1:4096`; auth `HERMES_API_TOKEN` ile,
//!   upstream `HERMES_PROVIDER_*` env'leriyle seçilir (bkz. [`serve`]).
//! - `hermes models` — aktif provider/model/tool yüzeyini raporlar.
//! - `hermes bench` — PLAN §13 senaryo 1–5 ilk küme ölçüm hattı; p50/p95/p99
//!   ve çalışma ortamı notu taşıyan JSON + markdown rapor üretir
//!   ([`hermes_runtime::bench`]; protokol BENCHMARKS.md'de).

use std::path::PathBuf;

use anyhow::Context as _;
use clap::{Parser, Subcommand};
use hermes_agent::TurnEvent;
use hermes_runtime::{
    ApprovalMode, Runtime, RuntimeConfig, ToolSet, TurnReport, cdp_port_from_env,
    ensure_browser_cdp, resolve_approval_mode,
};

/// Komut satırı arayüzü.
#[derive(Debug, Parser)]
#[command(
    name = "hermes",
    version,
    about = "HERMES RUST — native agent runtime CLI"
)]
struct Cli {
    /// Yapılandırma dosyası (TOML); verilmezse `hermes.toml` denenir.
    #[arg(short, long, global = true)]
    config: Option<PathBuf>,

    /// Onay modu: `auto` (varsayılan; yüksek riskli çağrılarda uyarı) veya
    /// `deny` (tüm onay isteklerini reddet). Öncelik: CLI bayrağı >
    /// `HERMES_APPROVAL_MODE` env'i > config dosyası > `auto`.
    #[arg(long, global = true)]
    approval: Option<ApprovalMode>,

    /// Kaydedilecek tool setleri (virgülle ayrılmış):
    /// `filesystem,terminal,web,code,browser`. Verildiğinde tool motoru
    /// (`tools_enabled`) zorunlu açılır; verilmezse config'teki seçim
    /// (varsayılan `filesystem`) geçerlidir.
    #[arg(long, global = true)]
    tools: Option<String>,

    #[command(subcommand)]
    command: Command,
}

/// Alt komutlar.
#[derive(Debug, Subcommand)]
enum Command {
    /// Tek agent turn'i çalıştırır (Gün 7 demosu; offline mock ile çalışır).
    Run {
        /// Çalıştırılacak görev metni.
        task: String,
    },
    /// API sunucusu: OpenAI-uyumlu `hermes-api` router'ını dinler.
    Serve {
        /// Dinlenecek adres (`host:port`); varsayılan 127.0.0.1:4096.
        #[arg(long, default_value = "127.0.0.1:4096")]
        bind: String,
    },
    /// Aktif provider/model/tool yüzeyini gösterir.
    Models,
    /// PLAN §13 ilk küme benchmark raporu üretir (JSON + markdown).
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
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let mut config = load_config(cli.config.as_deref())?;

    // Onay modu: CLI bayrağı > env (HERMES_APPROVAL_MODE) > config > auto
    // ("env < CLI flag" önceliği; çözümleyici saf, env'i kendisi okumaz).
    let hermes_approval_mode = std::env::var("HERMES_APPROVAL_MODE").ok();
    config.approval_mode = resolve_approval_mode(
        cli.approval,
        hermes_approval_mode.as_deref(),
        config.approval_mode,
    )?;

    // --tools açıkça verildiyse tool motorunu aç ve set seçimini uygula.
    if let Some(tools) = cli.tools {
        config.tools = Some(tools);
        config.tools_enabled = true;
    }

    match cli.command {
        Command::Run { task } => cmd_run(config, &task).await,
        Command::Serve { bind } => cmd_serve(&bind).await,
        Command::Models => cmd_models(&config).await,
        Command::Bench {
            json,
            markdown,
            brief,
        } => cmd_bench(json, markdown, brief).await,
    }
}

/// Config yükler: `--config` verilmişse dosya zorunludur; değilse `hermes.toml`
/// varsa okunur, yoksa varsayılan profil kullanılır.
fn load_config(explicit: Option<&std::path::Path>) -> anyhow::Result<RuntimeConfig> {
    match explicit {
        Some(path) => RuntimeConfig::load(path),
        None => RuntimeConfig::load_optional(std::path::Path::new("hermes.toml")),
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
    // Hatalı turn, CLI'da sıfırdan farklı exit koduyla raporlanır.
    if report.is_failed() {
        anyhow::bail!("turn hata ile kapandı");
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

/// [`TurnPhase`] değerlerinin konsol adı (snake_case, serde biçimiyle uyumlu).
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

/// `hermes bench`: PLAN §13 ilk küme ölçüm hattını koşar ve rapor üretir.
///
/// JSON rapor ham örnekleri taşır (`--json <yol>`); markdown rapor ya
/// `--markdown <yol>`'a yazılır ya da stdout'a basılır (varsayılan).
async fn cmd_bench(
    json: Option<PathBuf>,
    markdown: Option<PathBuf>,
    brief: bool,
) -> anyhow::Result<()> {
    let params = if brief {
        hermes_runtime::BenchParams::brief()
    } else {
        hermes_runtime::BenchParams::standard()
    };
    let report = hermes_runtime::run_all(params)
        .await
        .context("benchmark senaryoları koşulamadı")?;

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

/// `hermes serve`: OpenAI-uyumlu API'yi açar (mock ya da gerçek upstream).
///
/// Karar matrisi ve auth davranışı `hermes_runtime::serve` dokümantasyonunda.
async fn cmd_serve(bind: &str) -> anyhow::Result<()> {
    let config = hermes_api::ServerConfig::from_env();
    let plan = hermes_runtime::serve::prepare(bind, config).await?;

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
