//! `hermes` ikilisi: `run`, `serve`, `models` alt komutları (PLAN §18 "CLI:
//! Clap"; Gün 7 demosu).
//!
//! - `hermes run "görev"` — tek turn; config'te `base_url` yoksa **offline**
//!   mock provider ile çalışır ve event akışını adım adım basar.
//! - `hermes serve` — OpenAI-uyumlu API'yi (`hermes-api` Axum router)
//!   açar: `POST /v1/chat/completions`, `GET /v1/models`, `GET /healthz`.
//!   Varsayılan adres `127.0.0.1:4096`; auth `HERMES_API_TOKEN` ile,
//!   upstream `HERMES_PROVIDER_*` env'leriyle seçilir (bkz. [`serve`]).
//! - `hermes models` — aktif provider/model/tool yüzeyini raporlar.

use std::path::PathBuf;

use anyhow::Context as _;
use clap::{Parser, Subcommand};
use hermes_agent::TurnEvent;
use hermes_runtime::{Runtime, RuntimeConfig, TurnReport};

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
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let config = load_config(cli.config.as_deref())?;

    match cli.command {
        Command::Run { task } => cmd_run(config, &task).await,
        Command::Serve { bind } => cmd_serve(&bind).await,
        Command::Models => cmd_models(&config).await,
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
