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

use anyhow::Context as _;
use hermes_agent::{BudgetLedger, CheckpointStore, ContextProvider, TurnEvent, run_simple_turn};
use hermes_core::{Message, Role, Usage};
use hermes_planner::{HeuristicPlanner, Plan, Planner, plan_to_dag};
use hermes_state::SessionSnapshot;
use tokio_util::sync::CancellationToken;

use crate::checkpoint::FileCheckpointStore;
use crate::config::RuntimeConfig;
use crate::context::SystemPromptContext;
use crate::gateway::RuntimeModelGateway;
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
    gateway: Arc<RuntimeModelGateway>,
    tool_runtime: Arc<RuntimeToolRuntime>,
    context: SystemPromptContext,
    checkpoints: Option<Arc<FileCheckpointStore>>,
    planner: HeuristicPlanner,
}

impl Runtime {
    /// Config'ten runtime kurar.
    ///
    /// Provider seçimi: `base_url` doluysa OpenAI-uyumlu transport (API
    /// anahtarı `api_key_env` env değişkeninden okunur), değilse offline mock.
    /// `tools_enabled` açıkken filesystem tool'ları `workspace_root` izin
    /// köküyle registry'ye kaydedilir.
    ///
    /// # Hatalar
    /// İzin kökü oluşturulamadığında (`tools_enabled` açıkken).
    pub fn from_config(config: RuntimeConfig) -> anyhow::Result<Self> {
        let gateway = build_gateway(&config);
        let tool_runtime = build_tool_runtime(&config)?;
        Ok(Self::assemble(config, gateway, tool_runtime))
    }

    /// Önceden kurulmuş portlarla runtime kurar (testler, ileri seviye
    /// kompozisyon). Checkpoint dizini ve system prompt yine config'ten okunur.
    #[must_use]
    pub fn from_parts(
        config: RuntimeConfig,
        gateway: RuntimeModelGateway,
        tool_runtime: RuntimeToolRuntime,
    ) -> Self {
        Self::assemble(config, gateway, tool_runtime)
    }

    /// Ortak montaj hattı.
    fn assemble(
        config: RuntimeConfig,
        gateway: RuntimeModelGateway,
        tool_runtime: RuntimeToolRuntime,
    ) -> Self {
        let context = config
            .system_prompt
            .as_ref()
            .map_or_else(SystemPromptContext::hermes_default, |prefix| {
                SystemPromptContext::new(prefix.clone())
            });
        let checkpoints = config
            .checkpoint_dir
            .as_ref()
            .map(|dir| Arc::new(FileCheckpointStore::new(dir.clone())));

        Self {
            config: Arc::new(config),
            gateway: Arc::new(gateway),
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
        let cancel = CancellationToken::new();

        // 4) Loop.
        let gateway: Arc<dyn hermes_agent::ModelGateway> = self.gateway.clone();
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

/// Config'e göre gateway kurar: `base_url` doluysa OpenAI-uyumlu transport,
/// aksi halde offline mock.
fn build_gateway(config: &RuntimeConfig) -> RuntimeModelGateway {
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

/// Config'e göre tool runtime kurar; `tools_enabled` açıkken filesystem
/// tool'ları `workspace_root` izin köküyle kaydeder.
///
/// # Hatalar
/// İzin kökü oluşturulamadığında veya tool kaydı çakıştığında.
fn build_tool_runtime(config: &RuntimeConfig) -> anyhow::Result<RuntimeToolRuntime> {
    let registry = hermes_tools::ToolRegistry::new();
    if config.tools_enabled {
        std::fs::create_dir_all(&config.workspace_root).with_context(|| {
            format!(
                "tool izin kökü oluşturulamadı: {}",
                config.workspace_root.display()
            )
        })?;
        let root = Arc::new(hermes_tool_filesystem::FsRoot::new(&config.workspace_root)?);
        hermes_tool_filesystem::register(&registry, root)
            .map_err(|err| anyhow::anyhow!("filesystem tool'ları kaydedilemedi: {err}"))?;
    }
    Ok(RuntimeToolRuntime::new(Arc::new(registry)))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::mock::{MOCK_USAGE, MockModelProvider, MockTool};
    use hermes_core::{CompletionResponse, StopReason, ToolCall};
    use hermes_tools::ToolRegistry;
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
        let runtime =
            Runtime::from_parts(config, gateway, RuntimeToolRuntime::new(Arc::new(registry)));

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
        let runtime =
            Runtime::from_parts(config, gateway, RuntimeToolRuntime::new(Arc::new(registry)));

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
}
