//! [`Runtime`]: port adaptörlerini tek kompozisyonda bağlar ve tek turn'i
//! `hermes_agent::run_simple_turn` ile yürütür.
//!
//! Kompozisyon kuralları (docs/03 §2):
//! - agent loop'u somut provider/tool tipi görmez; portlar burada bağlanır.
//! - Context engine'in Phase-1 yüzü sabit system prompt'tur; transcript'in
//!   başına `Message::system` satırı olarak yazılır.
//! - [`HeuristicPlanner`] her turn'de görevi adımlara ayırır; plan geçerliyse
//!   TaskDAG dalga düzeni rapora eklenir (planner hatası turn'i engellemez).
//!
//! İki kurulum yolu:
//! - [`Runtime::from_config`] — config'ten her şeyi türetir (mock/compatible).
//! - [`Runtime::from_parts`] — önceden kurulmuş portları bağlar (testler ve
//!   ileri seviye kompozisyon; mock senaryoları bu yolla enjekte edilir).

use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use hermes_agent::{BudgetLedger, CheckpointStore, ContextProvider, TurnEvent, run_simple_turn};
use hermes_core::{Message, Role, ToolSpec, Usage};
use hermes_planner::{HeuristicPlanner, Plan, Planner, plan_to_dag};
use hermes_state::SessionSnapshot;
use tokio_util::sync::CancellationToken;

use crate::checkpoint::build_checkpoint_store;
use crate::config::{RuntimeConfig, ToolSet};
use crate::context::SystemPromptContext;
use crate::gateway::RuntimeModelGateway;
use crate::gateway::StampingGateway;
use crate::tool_runtime::RuntimeToolRuntime;

/// Tek turn'in özeti: event akışı, plan, DAG dalgaları, final yanıt ve usage.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TurnReport {
    /// Turn'in koştuğu session kimliği.
    pub session_id: String,
    /// Heuristic plan (boş prompt'ta `None`).
    pub plan: Option<Plan>,
    /// Planın TaskDAG dalga düzeni (paralel yürütme planı; plan yoksa boş).
    pub dag_waves: Vec<Vec<String>>,
    /// Loop'un ürettiği event akışı (sıralı).
    pub events: Vec<TurnEvent>,
    /// Son assistant metni (yoksa boş).
    pub final_response: String,
    /// Turn boyunca biriken token kullanımı.
    pub usage: Usage,
    /// Checkpoint yazımı başarısızsa nedeni (turn sonucunu etkilemez).
    pub checkpoint_error: Option<String>,
}

impl TurnReport {
    /// Turn tamamlandı mı? (`TurnCompleted` event'i görüldü)
    #[must_use]
    pub fn is_completed(&self) -> bool {
        self.events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnCompleted))
    }

    /// Turn hata ile kapandı mı? (`TurnFailed` event'i görüldü)
    #[must_use]
    pub fn is_failed(&self) -> bool {
        self.events
            .iter()
            .any(|event| matches!(event, TurnEvent::TurnFailed { .. }))
    }
}

/// Kompozisyon kökü: portları bağlar, tek turn'i yürütür.
#[derive(Clone)]
pub struct Runtime {
    config: Arc<RuntimeConfig>,
    /// Sorgu yüzeyi (`provider_id`/`capabilities`; CLI raporu bunu kullanır).
    gateway: Arc<RuntimeModelGateway>,
    /// Loop'a giden görüş: config modeli + tool şemaları boş alanlara
    /// damgalanır ([`StampingGateway`]; gerekçe gateway.rs belgesinde).
    stamped: Arc<dyn hermes_agent::ModelGateway>,
    tool_runtime: Arc<RuntimeToolRuntime>,
    context: SystemPromptContext,
    checkpoints: Option<Arc<dyn CheckpointStore>>,
    planner: HeuristicPlanner,
}

impl Runtime {
    /// Config'ten runtime kurar.
    ///
    /// Provider seçimi: `provider.kind` bilinen bir profil adıysa ilgili
    /// provider crate'inin gerçek transport'u kurulur; aksi halde `base_url`
    /// doluysa OpenAI-uyumlu transport (API anahtarı `api_key_env` env
    /// değişkeninden okunur), değilse offline mock.
    ///
    /// Tool seçimi: `tools_enabled` açıkken [`crate::config::ToolSet`] listesi
    /// (`tools` alanı; varsayılan `filesystem`) registry'ye kaydedilir. Onay
    /// sink'i `approval_mode` alanından seçilir (`auto` ⇒
    /// [`ConsoleAutoApprove`], `deny` ⇒ [`hermes_tools::DenyAll`]).
    ///
    /// Checkpoint: `HERMES_DB` env'i doluysa SQLite store, değilse
    /// `checkpoint_dir` ile dosya store'u kullanılır. Store kurulamazsa
    /// checkpoint sessizce devre dışı kalmaz: uyarı loglanır ve checkpoint
    /// kapatılır (turn sonuçları etkilenmez).
    ///
    /// # Hatalar
    /// İzin kökü oluşturulamadığında (`tools_enabled` açıkken) veya tool
    /// seti belirtimi geçersizse.
    pub fn from_config(config: RuntimeConfig) -> anyhow::Result<Self> {
        let gateway = build_gateway(&config);
        let tool_runtime = build_tool_runtime(&config)?;
        Ok(Self::assemble(config, gateway, tool_runtime, None))
    }

    /// Önceden kurulmuş portlarla runtime kurar (testler, ileri seviye
    /// kompozisyon). Checkpoint dizini ve system prompt yine config'ten okunur.
    #[must_use]
    pub fn from_parts(
        config: RuntimeConfig,
        gateway: RuntimeModelGateway,
        tool_runtime: RuntimeToolRuntime,
    ) -> Self {
        Self::assemble(config, gateway, tool_runtime, None)
    }

    /// [`Runtime::from_parts`] ile aynı; checkpoint store'u AÇIK enjekte
    /// edilir (`None`: checkpoint kapalı). Senaryo/bench kompozisyonu
    /// içindir: `HERMES_DB` env'i devreye girmez, store davranışı
    /// deterministiktir (senaryo 6/10 — PLAN §13).
    #[must_use]
    pub fn from_parts_with_checkpoints(
        config: RuntimeConfig,
        gateway: RuntimeModelGateway,
        tool_runtime: RuntimeToolRuntime,
        checkpoints: Option<Arc<dyn CheckpointStore>>,
    ) -> Self {
        Self::assemble(config, gateway, tool_runtime, Some(checkpoints))
    }

    /// Ortak montaj hattı. `checkpoint_override` verilirse env/config
    /// çözümü atlanır ve verilen store kullanılır.
    fn assemble(
        config: RuntimeConfig,
        gateway: RuntimeModelGateway,
        tool_runtime: RuntimeToolRuntime,
        checkpoint_override: Option<Option<Arc<dyn CheckpointStore>>>,
    ) -> Self {
        let context = config
            .system_prompt
            .as_ref()
            .map_or_else(SystemPromptContext::hermes_default, |prefix| {
                SystemPromptContext::new(prefix.clone())
            });
        // Checkpoint store: override verilirse onu kullan; yoksa HERMES_DB
        // env'i doluysa SQLite, değilse config checkpoint_dir'i (dosya
        // store'u); ikisi de yoksa checkpoint kapalı. Store kurulamazsa
        // checkpoint kapatılır (uyarı loglanır; turn sonuçları etkilenmez).
        let checkpoints = match checkpoint_override {
            Some(explicit) => explicit,
            None => match build_checkpoint_store(&config, std::env::var("HERMES_DB").ok()) {
                Ok(store) => store,
                Err(err) => {
                    tracing::warn!("checkpoint store kurulamadı, checkpoint kapalı: {err:#}");
                    None
                }
            },
        };

        // Damgasız sorgu yüzeyi + loop'a damgalı görüş: gateway hem
        // sorguda hem stamping içinde yaşar (RuntimeModelGateway: Clone).
        let query_gateway = gateway.clone();
        Self {
            config: Arc::new(config.clone()),
            gateway: Arc::new(query_gateway),
            stamped: Arc::new(stamp_gateway(gateway, &config, &tool_runtime)),
            tool_runtime: Arc::new(tool_runtime),
            context,
            checkpoints,
            planner: HeuristicPlanner,
        }
    }

    /// Aktif yapılandırma.
    #[must_use]
    pub fn config(&self) -> &RuntimeConfig {
        &self.config
    }

    /// Aktif gateway (provider kimliği/yetenek sorgusu için).
    #[must_use]
    pub fn gateway(&self) -> &RuntimeModelGateway {
        &self.gateway
    }

    /// Aktif tool runtime (registry yüzeyi için).
    #[must_use]
    pub fn tool_runtime(&self) -> &RuntimeToolRuntime {
        &self.tool_runtime
    }

    /// Aktif context sağlayıcı.
    #[must_use]
    pub fn context(&self) -> &SystemPromptContext {
        &self.context
    }

    /// Tek turn yürütür: plan çıkar → transcript kur → loop'u çalıştır →
    /// checkpoint yaz → [`TurnReport`] üret.
    ///
    /// `session_id` checkpoint dosya adına damgalanır; boş görev metni
    /// plandan düşer ama turn yine de çalışır (model boş girdiyi görebilir).
    ///
    /// # Hatalar
    /// Loop içsel tutarlılık hatası verdiğinde (normalde turn hata event'iyle
    /// kapanır; `Err` programlama hatası sinyalidir).
    pub async fn run_turn(&self, session_id: &str, user_text: &str) -> anyhow::Result<TurnReport> {
        self.run_turn_cancellable(session_id, user_text, CancellationToken::new())
            .await
    }

    /// [`Runtime::run_turn`] ile aynı akış; iptal token'ı DIŞARIDAN verilir
    /// (senaryo 10 — PLAN §13: iptal + kurtarma profili). Mevcut `run_turn`
    /// davranışı değişmez: taze token'la buraya delege eder.
    ///
    /// İptal semantiği: agent loop güvenli noktalarda ve model çağrısı
    /// sırasında (`tokio::select!`) token'ı denetler; iptal edilen turn
    /// `TurnCancelled` event'iyle kapanır ve checkpoint yine yazılır
    /// (kısmi transcript kalıcılığı docs/03 §6.7 sözleşmesidir).
    ///
    /// # Hatalar
    /// [`Runtime::run_turn`] ile aynı.
    pub async fn run_turn_cancellable(
        &self,
        session_id: &str,
        user_text: &str,
        cancel: CancellationToken,
    ) -> anyhow::Result<TurnReport> {
        // 1) Plan (hata turn'i engellemez: plansız loop koşar).
        let planned = match self.planner.plan(user_text).await {
            Ok(plan) => {
                let waves = match plan_to_dag(&plan) {
                    Ok(dag) => dag.waves(),
                    Err(_) => Vec::new(),
                };
                Some((plan, waves))
            }
            Err(_) => None,
        };
        let dag_waves = planned
            .as_ref()
            .map_or(Vec::new(), |(_, waves)| waves.clone());
        let plan = planned.map(|(plan, _)| plan);

        // 2) Transcript: sabit system prompt + kullanıcı satırı.
        let mut messages = vec![
            Message::system(self.context.system_prompt()),
            Message::user(user_text),
        ];

        // 3) Bütçe ve iptal.
        let mut budget = BudgetLedger::new(self.config.max_iterations, None);
        // `cancel` artık çağıranın token'ı; run_turn taze token kurar.

        // 4) Loop.
        let gateway: Arc<dyn hermes_agent::ModelGateway> = self.stamped.clone();
        let tool_runtime: Arc<dyn hermes_agent::ToolRuntime> = self.tool_runtime.clone();
        let events =
            run_simple_turn(gateway, tool_runtime, &mut messages, &mut budget, cancel).await?;

        // 5) Final yanıt: son assistant metni.
        let final_response = messages
            .iter()
            .rev()
            .find(|message| message.role == Role::Assistant)
            .map_or_else(String::new, Message::text);

        // 6) Checkpoint (best-effort: yazım hatası turn sonucunu bozmaz).
        let checkpoint_error = match &self.checkpoints {
            Some(store) => {
                let mut snapshot = SessionSnapshot::new(session_id);
                for message in &messages {
                    snapshot.append_message(message.clone());
                }
                snapshot.advance_turn();
                match store.save(&snapshot).await {
                    Ok(()) => None,
                    Err(err) => Some(format!("{err:#}")),
                }
            }
            None => None,
        };

        Ok(TurnReport {
            session_id: session_id.to_owned(),
            plan,
            dag_waves,
            events,
            final_response,
            usage: budget.usage(),
            checkpoint_error,
        })
    }
}

/// Kompozisyon damgası: config'teki model adı ve tool registry'sindeki
/// şemalar, istekte boş kalan alanlara [`StampingGateway`] ile eklenir
/// (loop sözleşmesi değişmeden canlı provider turunda tool çağrısı devreye
/// girer; gerekçe gateway.rs belgesinde).
fn stamp_gateway(
    gateway: RuntimeModelGateway,
    config: &RuntimeConfig,
    tool_runtime: &RuntimeToolRuntime,
) -> StampingGateway {
    let specs = tool_runtime
        .definitions()
        .into_iter()
        .map(|definition| {
            ToolSpec::new(
                definition.name,
                definition.description,
                definition.parameters,
            )
        })
        .collect();
    StampingGateway::new(Arc::new(gateway), Some(config.model.clone()), specs)
}

/// Config'e göre gateway kurar.
///
/// Sıra: `provider.kind` bilinen bir profil adıysa (`anthropic`, `google`,
/// `ollama`, `openrouter`, `openai`) ilgili provider crate'inin gerçek
/// transport'u kurulur (profilin kendi base_url/API anahtar env'i geçerlidir).
/// Kind yoksa/bilinmiyorsa mevcut generic davranış korunur: `base_url`
/// doluysa OpenAI-uyumlu transport, değilse offline mock.
fn build_gateway(config: &RuntimeConfig) -> RuntimeModelGateway {
    if let Some(kind) = config
        .provider
        .as_ref()
        .map(|selection| selection.kind.as_str())
    {
        match kind {
            "anthropic" => {
                let transport = hermes_provider_anthropic::transport();
                return RuntimeModelGateway::from_provider(Arc::new(transport));
            }
            "google" => {
                let transport = hermes_provider_google::transport();
                return RuntimeModelGateway::from_provider(Arc::new(transport));
            }
            "ollama" => {
                return RuntimeModelGateway::from_profile(&hermes_provider_ollama::OLLAMA_PROFILE);
            }
            "openrouter" => {
                return RuntimeModelGateway::from_profile(
                    &hermes_provider_openrouter::OPENROUTER_PROFILE,
                );
            }
            "openai" => {
                return RuntimeModelGateway::from_profile(&hermes_provider_openai::PROFILE);
            }
            other => {
                tracing::warn!(
                    kind = other,
                    "bilinmeyen provider.kind; generic OpenAI-uyumlu yola düşülüyor"
                );
            }
        }
    }

    match &config.base_url {
        Some(base_url) => {
            let api_key = config
                .api_key_env
                .as_ref()
                .and_then(|name| std::env::var(name).ok())
                .filter(|key| !key.trim().is_empty());
            let capabilities = hermes_provider_compatible::profile::OPENAI_COMPATIBLE_CAPABILITIES;
            RuntimeModelGateway::compatible(base_url.clone(), api_key, capabilities)
        }
        None => RuntimeModelGateway::mock(),
    }
}

/// Web tool'larının paylaşacağı transport zaman aşımı.
const WEB_TRANSPORT_TIMEOUT: Duration = Duration::from_secs(30);

/// Egress kapısını çözer: `HERMES_WEB_DOMAINS` env'i (virgülle ayrılmış
/// izinli alan adları) doluysa [`hermes_tool_web::DomainGate`], değilse
/// crate varsayılanı [`hermes_tool_web::DenyAllGate`] (fail-closed; izin
/// kümesi operatör yapılandırmasıyla açılır).
fn web_egress_gate() -> Arc<dyn hermes_tool_web::EgressGate> {
    let domains: Vec<String> = std::env::var("HERMES_WEB_DOMAINS")
        .ok()
        .map(|value| {
            value
                .split(',')
                .map(str::trim)
                .filter(|domain| !domain.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if domains.is_empty() {
        Arc::new(hermes_tool_web::DenyAllGate)
    } else {
        Arc::new(hermes_tool_web::DomainGate::new(domains))
    }
}

/// Varsayılan CDP keşif portu (`hermes-tool-browser` loopback `/json`).
pub const DEFAULT_CDP_PORT: u16 = 9222;

/// CDP portunu çözer: `HERMES_CDP_PORT` env'i doluysa değeri, değilse
/// [`DEFAULT_CDP_PORT`].
///
/// # Hatalar
/// `HERMES_CDP_PORT` sayısal u16 olarak çözümlenemiyorsa.
pub fn cdp_port_from_env() -> anyhow::Result<u16> {
    match std::env::var("HERMES_CDP_PORT") {
        Ok(value) => value
            .trim()
            .parse::<u16>()
            .map_err(|err| anyhow::anyhow!("HERMES_CDP_PORT geçersiz ('{value}'): {err}")),
        Err(_) => Ok(DEFAULT_CDP_PORT),
    }
}

/// `browser` tool seti seçiliyken CDP uyumlu tarayıcıyı hazırlar.
///
/// `HERMES_BROWSER_CMD` tanımlıysa süreç `--remote-debugging-port=<port>`
/// argümanıyla başlatılır ve `/json` yanıtı gelene kadar beklenir; tanımlı
/// değilse hiçbir şey yapılmaz (tool çağrıları keşif anında kibarca hata
/// verir). Başlatılan süreç sahipliği `hermes-tool-browser::launch`
/// sözleşmesine tabidir: drop'ta kill EDİLMEZ (docs/10 §8.5 parent-first
/// temizlik Phase 2).
///
/// # Hatalar
/// Komut bozuksa, süreç başlatılamazsa veya CDP portu zamanında hazır
/// olmazsa (makul bekleme: [`hermes_tool_browser::launch::DEFAULT_READY_TIMEOUT`]).
pub async fn ensure_browser_cdp(port: u16) -> anyhow::Result<()> {
    match hermes_tool_browser::launch::start_browser(
        port,
        hermes_tool_browser::launch::DEFAULT_READY_TIMEOUT,
    )
    .await
    {
        Ok(Some(_child)) => Ok(()),
        Ok(None) => Ok(()),
        Err(err) => Err(anyhow::anyhow!(
            "CDP tarayıcısı başlatılamadı (HERMES_BROWSER_CMD): {err}"
        )),
    }
}

/// Config'e göre tool runtime kurar: `tools_enabled` açıkken seçili
/// [`ToolSet`]'leri `workspace_root` izin köküyle registry'ye kaydeder;
/// onay sink'ini `approval_mode`'dan seçer.
///
/// Set başına davranış:
/// - `filesystem` — `hermes-tool-filesystem` (`FsRoot` izin kökü).
/// - `terminal` — `shell` tool'u, `NativeBackend` (aynı izin kökü).
/// - `web` — `web_fetch`/`web_search`/`web_crawl`; egress varsayılanı
///   kapalıdır ([`hermes_tool_web::DenyAllGate`]; `HERMES_WEB_DOMAINS`
///   ile alan adı izin kümesi açılır).
/// - `code` — `execute_code`; terminal backend'ini ve izin kökünü
///   `terminal` ile paylaşır (dil şablonları: `builtin_languages`).
/// - `browser` — beş CDP tool'u; başlatma [`ensure_browser_cdp`] ile
///   ayrıdır (async), kayıt yalnız şema/keşif portu kurar.
///
/// # Hatalar
/// İzin kökü oluşturulamadığında, backend kurulamadığında veya tool
/// kaydı çakıştığında.
fn build_tool_runtime(config: &RuntimeConfig) -> anyhow::Result<RuntimeToolRuntime> {
    let registry = hermes_tools::ToolRegistry::new();
    if config.tools_enabled {
        std::fs::create_dir_all(&config.workspace_root).with_context(|| {
            format!(
                "tool izin kökü oluşturulamadı: {}",
                config.workspace_root.display()
            )
        })?;
        let sets = config.tool_sets()?;
        let workspace_root = config.workspace_root.clone();
        // terminal ve code aynı NativeBackend'i (ve izin kökünü) paylaşır:
        // execute_code'un geçici çalışma dizinleri backend cwd-allowlist'i
        // içinde kalmak zorundadır (docs/05 §9.2).
        let mut terminal_backend: Option<Arc<dyn hermes_tool_terminal::backend::TerminalBackend>> =
            None;

        for set in sets {
            match set {
                ToolSet::Filesystem => {
                    let root = Arc::new(hermes_tool_filesystem::FsRoot::new(&workspace_root)?);
                    hermes_tool_filesystem::register(&registry, root).map_err(|err| {
                        anyhow::anyhow!("filesystem tool'ları kaydedilemedi: {err}")
                    })?;
                }
                ToolSet::Terminal | ToolSet::Code => {
                    let backend = match &terminal_backend {
                        Some(backend) => Arc::clone(backend),
                        None => {
                            let backend: Arc<dyn hermes_tool_terminal::backend::TerminalBackend> =
                                Arc::new(
                                    hermes_tool_terminal::native::NativeBackend::new(
                                        &workspace_root,
                                    )
                                    .map_err(|err| {
                                        anyhow::anyhow!("terminal backend kurulamadı: {err}")
                                    })?,
                                );
                            terminal_backend = Some(Arc::clone(&backend));
                            backend
                        }
                    };
                    if set == ToolSet::Terminal {
                        let tool = hermes_tool_terminal::tool::ShellTool::new(backend)
                            .map_err(|err| anyhow::anyhow!("shell tool kurulamadı: {err}"))?;
                        registry
                            .register(Arc::new(tool))
                            .map_err(|err| anyhow::anyhow!("terminal tool kaydedilemedi: {err}"))?;
                    } else {
                        hermes_tool_code::register(
                            &registry,
                            backend,
                            workspace_root.clone(),
                            hermes_tool_code::builtin_languages(),
                        )
                        .map_err(|err| anyhow::anyhow!("code tool kaydedilemedi: {err}"))?;
                    }
                }
                ToolSet::Web => {
                    let transport = Arc::new(
                        hermes_tool_web::ReqwestTransport::new(WEB_TRANSPORT_TIMEOUT)
                            .map_err(|err| anyhow::anyhow!("web transport kurulamadı: {err}"))?,
                    );
                    hermes_tool_web::register(&registry, transport, web_egress_gate())
                        .map_err(|err| anyhow::anyhow!("web tool'ları kaydedilemedi: {err}"))?;
                }
                ToolSet::Browser => {
                    let port = cdp_port_from_env()?;
                    hermes_tool_browser::register(&registry, port)
                        .map_err(|err| anyhow::anyhow!("browser tool'ları kaydedilemedi: {err}"))?;
                }
            }
        }
    }

    // Onay sink'i AÇIK seçilir: auto modda yüksek riskli çağrılarda uyarı
    // basan ConsoleAutoApprove; deny modda tüm istekleri reddeden DenyAll.
    let approver: Arc<dyn hermes_tools::ApprovalSink> = match config.approval_mode {
        crate::config::ApprovalMode::Auto => Arc::new(crate::tool_runtime::ConsoleAutoApprove),
        crate::config::ApprovalMode::Deny => Arc::new(hermes_tools::DenyAll),
    };
    Ok(RuntimeToolRuntime::new(Arc::new(registry), approver))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::checkpoint::{FileCheckpointStore, SqliteCheckpointStore};
    use crate::mock::{MOCK_USAGE, MockModelProvider, MockTool};
    use hermes_core::{CompletionResponse, StopReason, ToolCall};
    use hermes_tools::{AutoApprove, DenyAll, ToolRegistry};
    use serde_json::json;
    use std::path::PathBuf;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hermes-rt-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn offline_runtime(root: &std::path::Path) -> Runtime {
        let config = RuntimeConfig {
            checkpoint_dir: Some(root.join("ckpt")),
            ..RuntimeConfig::default()
        };
        Runtime::from_config(config).unwrap()
    }

    #[tokio::test]
    async fn offline_default_runtime_runs_single_turn() {
        let root = temp_root("offline");
        let runtime = offline_runtime(&root);

        let report = runtime
            .run_turn("sess-demo", "Bildirimi derle")
            .await
            .unwrap();

        assert!(report.is_completed(), "turn tamamlanmalı: {report:?}");
        assert_eq!(report.final_response, "MOCK: Bildirimi derle");
        assert!(report.plan.is_some(), "heuristic plan üretilmiş olmalı");
        assert_eq!(report.dag_waves.len(), 1, "tek adımlı plan tek dalga");
        assert_eq!(report.usage.input_tokens, MOCK_USAGE.input_tokens);
        assert_eq!(report.checkpoint_error, None, "checkpoint yazılmış olmalı");
        assert!(
            root.join("ckpt/sess-demo.json").exists(),
            "checkpoint dosyası eksik"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn empty_prompt_skips_plan_but_completes_turn() {
        let root = temp_root("empty");
        let runtime = offline_runtime(&root);

        let report = runtime.run_turn("sess", "   ").await.unwrap();
        assert!(report.is_completed());
        assert!(report.plan.is_none(), "boş prompt plandan düşmeli");
        assert!(report.dag_waves.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn multi_step_plan_produces_ordered_waves() {
        let root = temp_root("waves");
        let runtime = offline_runtime(&root);

        let report = runtime
            .run_turn(
                "sess",
                "1. Depoyu klonla\n2. Sonra testleri çalıştır\n3. Ardından sonucu doğrula",
            )
            .await
            .unwrap();

        let plan = report.plan.expect("çok adımlı plan üretilmeli");
        assert_eq!(plan.step_count(), 3);
        assert_eq!(report.dag_waves.len(), 3, "zincir: dalga başına bir adım");
        // İkinci adım "Sonra" ile birinciye, üçüncü adım ikinciye bağlanır.
        assert_eq!(report.dag_waves[0].len(), 1);
        assert_eq!(report.dag_waves[2].len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Tam turn: senaryolu mock gateway tool çağrısı üretir, tool çalışır,
    /// sonuç transcripte yazılır ve final metinle turn kapanır.
    #[tokio::test]
    async fn full_turn_with_tool_round_via_public_api() {
        let root = temp_root("toolround");
        let checkpoint_root = root.join("ckpt");

        let registry = ToolRegistry::new();
        registry.register(Arc::new(MockTool::echo())).unwrap();
        let gateway =
            RuntimeModelGateway::from_provider(Arc::new(MockModelProvider::scripted(vec![
                CompletionResponse::from_tool_calls(vec![
                    ToolCall::from_json("call-1", "echo", &json!({"text": "merhaba"})).unwrap(),
                ]),
                CompletionResponse {
                    content: "Görev tamam.".to_owned(),
                    stop_reason: StopReason::Stop,
                    ..CompletionResponse::default()
                },
            ])));

        let config = RuntimeConfig {
            checkpoint_dir: Some(checkpoint_root.clone()),
            ..RuntimeConfig::default()
        };
        let runtime = Runtime::from_parts(
            config,
            gateway,
            RuntimeToolRuntime::new(Arc::new(registry), Arc::new(AutoApprove)),
        );

        let report = runtime
            .run_turn("sess-int", "echo'yu kullan ve yanıtla")
            .await
            .unwrap();

        // Event sırası: tool başladı → bitti (hatasız) → turn tamamlandı.
        let started = report.events.iter().any(
            |event| matches!(event, TurnEvent::ToolCallStarted { name, .. } if name == "echo"),
        );
        let finished = report.events.iter().any(|event| {
            matches!(
                event,
                TurnEvent::ToolCallFinished {
                    is_error: false,
                    ..
                }
            )
        });
        assert!(started, "ToolCallStarted(echo) bekleniyordu: {report:?}");
        assert!(finished, "ToolCallFinished bekleniyordu: {report:?}");
        assert!(report.is_completed());
        assert_eq!(report.final_response, "Görev tamam.");

        // Checkpoint transcriptte tool-result satırını taşımalı
        // (assistant(tool_calls) → tool dizilimi kalıcıdır).
        let store = FileCheckpointStore::new(&checkpoint_root);
        let snapshot = store
            .load("sess-int")
            .await
            .unwrap()
            .expect("snapshot yazılmış olmalı");
        assert!(
            snapshot
                .messages
                .iter()
                .any(|message| message.role == hermes_core::Role::Tool
                    && message.tool_call_id.as_deref() == Some("call-1"))
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn scripted_script_exhaustion_falls_back_to_echo() {
        // Senaryoda yalnız bir tool çağrısı var; ikinci model çağrısı echo
        // fallback'ine düşer ve turn yine tamamlanır.
        let root = temp_root("exhaust");
        let registry = ToolRegistry::new();
        registry.register(Arc::new(MockTool::echo())).unwrap();
        let gateway =
            RuntimeModelGateway::from_provider(Arc::new(MockModelProvider::scripted(vec![
                CompletionResponse::from_tool_calls(vec![ToolCall::new("c1", "echo", "{}")]),
            ])));
        let config = RuntimeConfig {
            checkpoint_dir: None,
            ..RuntimeConfig::default()
        };
        let runtime = Runtime::from_parts(
            config,
            gateway,
            RuntimeToolRuntime::new(Arc::new(registry), Arc::new(AutoApprove)),
        );

        let report = runtime.run_turn("sess", "görev").await.unwrap();
        assert!(report.is_completed());
        assert!(report.final_response.starts_with("MOCK: "));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn from_config_picks_mock_when_no_base_url() {
        let runtime = offline_runtime(&temp_root("pick"));
        assert_eq!(runtime.gateway().provider_id(), "mock");
        assert!(runtime.tool_runtime().tool_names().is_empty());
        assert_eq!(
            runtime.context().system_prompt(),
            crate::DEFAULT_SYSTEM_PROMPT
        );
        assert_eq!(runtime.config().max_iterations, 8);
    }

    // ------------------------------------------------------------------
    // Provider profil çözümü (ağ erişimi YOK: transport kurulumu saf)
    // ------------------------------------------------------------------

    fn config_with(kind: Option<&str>, base_url: Option<&str>) -> RuntimeConfig {
        RuntimeConfig {
            provider: kind.map(|kind| crate::config::ProviderSelection {
                kind: kind.to_owned(),
            }),
            base_url: base_url.map(str::to_owned),
            ..RuntimeConfig::default()
        }
    }

    #[test]
    fn known_provider_kinds_resolve_to_their_profiles() {
        let cases: &[(&str, &str)] = &[
            ("anthropic", "anthropic"),
            ("google", "gemini"),
            ("ollama", "ollama"),
            ("openrouter", "openrouter"),
            ("openai", "openai"),
        ];
        for (kind, expected_id) in cases {
            let gateway = build_gateway(&config_with(Some(kind), None));
            assert_eq!(
                gateway.provider_id(),
                *expected_id,
                "kind={kind} beklenen profil transport'u"
            );
        }
    }

    #[test]
    fn unknown_or_missing_kind_falls_back_to_generic_path() {
        // Bilinmeyen kind + base_url ⇒ generic compatible davranış korunur.
        let gateway = build_gateway(&config_with(
            Some("bilinmeyen"),
            Some("http://localhost:9/v1"),
        ));
        assert_eq!(gateway.provider_id(), "openai-compatible");

        // Kind yok + base_url yok ⇒ offline mock (mevcut davranış).
        let mock = build_gateway(&config_with(None, None));
        assert_eq!(mock.provider_id(), "mock");

        // Bilinmeyen kind + base_url yok ⇒ yine mock.
        let fallback_mock = build_gateway(&config_with(Some("bilinmeyen"), None));
        assert_eq!(fallback_mock.provider_id(), "mock");
    }

    // ------------------------------------------------------------------
    // Tool set kaydı (offline smoke: yalnız registry yüzeyi doğrulanır)
    // ------------------------------------------------------------------

    #[test]
    fn default_tool_set_keeps_filesystem_only() {
        let root = temp_root("sets-default");
        let config = RuntimeConfig {
            tools_enabled: true,
            workspace_root: root.join("calisma"),
            ..RuntimeConfig::default()
        };
        let runtime = Runtime::from_config(config).unwrap();
        assert_eq!(
            runtime.tool_runtime().tool_names(),
            vec![
                "edit_file".to_owned(),
                "list_dir".to_owned(),
                "read_file".to_owned(),
                "search".to_owned(),
                "write_file".to_owned()
            ]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn tool_sets_register_terminal_web_code_and_browser_tools() {
        let root = temp_root("sets-all");
        let config = RuntimeConfig {
            tools_enabled: true,
            tools: Some("terminal,web,code,browser".to_owned()),
            workspace_root: root.join("calisma"),
            ..RuntimeConfig::default()
        };
        let runtime = Runtime::from_config(config).unwrap();
        let names = runtime.tool_runtime().tool_names();

        // terminal: shell (NativeBackend, aynı izin kökü)
        assert!(
            names.contains(&"shell".to_owned()),
            "shell eksik: {names:?}"
        );
        // web: üç tool
        assert!(names.contains(&"web_fetch".to_owned()), "{names:?}");
        assert!(names.contains(&"web_search".to_owned()), "{names:?}");
        assert!(names.contains(&"web_crawl".to_owned()), "{names:?}");
        // code: execute_code
        assert!(names.contains(&"execute_code".to_owned()), "{names:?}");
        // browser: beş CDP tool'u (kayıt saf; başlatma ensure_browser_cdp)
        for expected in [
            "browser_navigate",
            "browser_evaluate",
            "browser_extract_text",
            "browser_screenshot",
            "browser_close",
        ] {
            assert!(
                names.contains(&expected.to_owned()),
                "{expected} eksik: {names:?}"
            );
        }
        // filesystem varsayılan set artık seçilmemiş olmalı (yalnız istenenler).
        assert!(!names.contains(&"read_file".to_owned()), "{names:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn invalid_tool_set_spec_fails_config_build() {
        let root = temp_root("sets-invalid");
        let config = RuntimeConfig {
            tools_enabled: true,
            tools: Some("filesystem,yasak".to_owned()),
            workspace_root: root.join("calisma"),
            ..RuntimeConfig::default()
        };
        // `Runtime` Debug uygulamaz; hata kolunu `err()` ile ayır (expect
        // yalnızca hata tipi için Debug ister).
        let error = Runtime::from_config(config)
            .err()
            .expect("geçersiz tool seti config build'ini reddetmeli");
        assert!(error.to_string().contains("yasak"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }

    // ------------------------------------------------------------------
    // Onay modu → sink seçimi
    // ------------------------------------------------------------------

    #[test]
    fn approval_mode_selects_the_explicit_sink() {
        let root = temp_root("approval-auto");
        let config = RuntimeConfig {
            tools_enabled: true,
            workspace_root: root.join("calisma"),
            ..RuntimeConfig::default()
        };
        // Auto mod: ConsoleAutoApprove (davranışsal ayırt edici test
        // tool_runtime.rs'tedir); burada yalnız kurulum hatasızdır.
        let runtime = Runtime::from_config(config).unwrap();
        assert_eq!(
            runtime.config().approval_mode,
            crate::config::ApprovalMode::Auto
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn deny_mode_config_drives_rejection_through_full_turn() {
        // Deny modda High riskli tool: politika RequireApproval ⇒ DenyAll
        // reddeder ⇒ ToolCallFinished(is_error=true) event'i ve hata metni.
        let root = temp_root("approval-deny");
        let registry = ToolRegistry::new();
        registry
            .register(Arc::new(
                MockTool::high_risk("riskli", "yüksek riskli").with_output("ÇALIŞTI"),
            ))
            .unwrap();
        let gateway =
            RuntimeModelGateway::from_provider(Arc::new(MockModelProvider::scripted(vec![
                CompletionResponse::from_tool_calls(vec![ToolCall::new("c1", "riskli", "{}")]),
                CompletionResponse {
                    content: "tool reddedildi ama turn kapandı.".to_owned(),
                    stop_reason: StopReason::Stop,
                    ..CompletionResponse::default()
                },
            ])));
        let config = RuntimeConfig {
            approval_mode: crate::config::ApprovalMode::Deny,
            ..RuntimeConfig::default()
        };
        let runtime = Runtime::from_parts(
            config,
            gateway,
            RuntimeToolRuntime::new(Arc::new(registry), Arc::new(DenyAll)),
        );

        let report = runtime
            .run_turn("sess-deny", "riskli çağrısını dene")
            .await
            .unwrap();
        let denied = report
            .events
            .iter()
            .any(|event| matches!(event, TurnEvent::ToolCallFinished { is_error: true, .. }));
        assert!(denied, "reddedilen tool hata event'i üretmeli: {report:?}");
        assert!(report.is_completed(), "ret turn'i öldürmez");
        let _ = std::fs::remove_dir_all(&root);
    }

    // ------------------------------------------------------------------
    // Checkpoint store seçimi (HERMES_DB env'i saf parametreyle test edilir)
    // ------------------------------------------------------------------

    #[test]
    fn checkpoint_store_selection_matrix() {
        let with_dir = RuntimeConfig {
            checkpoint_dir: Some(PathBuf::from("ckpt")),
            ..RuntimeConfig::default()
        };
        // HERMES_DB yok + checkpoint_dir var ⇒ dosya store'u.
        assert!(build_checkpoint_store(&with_dir, None).unwrap().is_some());
        // HERMES_DB dolu ⇒ sqlite store'u (checkpoint_dir yok sayılır).
        assert!(
            build_checkpoint_store(&with_dir, Some("yol.db".to_owned()))
                .unwrap()
                .is_some()
        );
        // HERMES_DB boşluk ⇒ env yok sayılır, config'e düşer.
        assert!(
            build_checkpoint_store(&with_dir, Some("   ".to_owned()))
                .unwrap()
                .is_some()
        );
        // İkisi de yok ⇒ checkpoint kapalı.
        let without = RuntimeConfig {
            checkpoint_dir: None,
            ..RuntimeConfig::default()
        };
        assert!(build_checkpoint_store(&without, None).unwrap().is_none());
    }

    #[tokio::test]
    async fn sqlite_checkpoint_store_round_trips_snapshot() {
        let root = temp_root("sqlite-ckpt");
        let store = SqliteCheckpointStore::new(root.join("hermes.db")).unwrap();

        let mut snapshot = SessionSnapshot::new("sess-sqlite");
        snapshot.append_message(Message::user("merhaba"));
        snapshot.append_message(Message::assistant_text("selam"));
        snapshot.advance_turn();
        store.save(&snapshot).await.unwrap();

        let loaded = store.load("sess-sqlite").await.unwrap().expect("snapshot");
        assert_eq!(loaded, snapshot);
        assert_eq!(loaded.turn_count, 1);

        // Bilinmeyen kimlik ⇒ None (dosya store davranışıyla aynı sözleşme).
        assert!(store.load("hiç-yok").await.unwrap().is_none());
        // Aynı session üzerine tekrar yazım upsert davranışıyla günceller.
        let mut updated = snapshot.clone();
        updated.append_message(Message::user("ikinci tur"));
        updated.advance_turn();
        store.save(&updated).await.unwrap();
        let reloaded = store.load("sess-sqlite").await.unwrap().unwrap();
        assert_eq!(reloaded.messages.len(), 3);
        assert_eq!(reloaded.turn_count, 2);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cdp_port_env_is_validated() {
        // Env yok → varsayılan port.
        // (Test sürecinde HERMES_CDP_PORT tanımlıysa gerçek değere düşer;
        //  bu yüzden yalnız geçerli aralıkta olduğunu doğrularız.)
        if let Ok(port) = cdp_port_from_env() {
            assert!(port > 0);
        }
    }
}
