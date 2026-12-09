//! Kompozisyon kökü: [`hermes_agent`] portlarını ([`ModelGateway`],
//! [`ToolRuntime`], [`ContextProvider`], [`CheckpointStore`]) gerçek
//! adaptörlerle dolduran çalışma zamanı katmanı (PLAN §2, ADR 0001/0002;
//! docs/03-agent-engine.md §2 — "kompozisyon yalnızca hermes-runtime'da").
//!
//! Modül haritası (Gün 7 demosu hattı):
//!
//! - [`config`] — `hermes.toml` tabanlı [`RuntimeConfig`] (toml crate,
//!   crate-local bağımlılık).
//! - [`gateway`] — [`RuntimeModelGateway`]: çekirdek [`ModelProvider`] sözleşmesini
//!   agent portuna sarmalar; `hermes-provider-compatible` transport'u veya
//!   offline [`MockModelProvider`] ile kurulur.
//! - [`tool_runtime`] — [`RuntimeToolRuntime`]: `hermes-tools` registry +
//!   executor hattını [`ToolRuntime`] portuna delege eder.
//! - [`context`] — [`SystemPromptContext`]: sabit system prompt prefix'i.
//! - [`checkpoint`] — [`FileCheckpointStore`] / [`SqliteCheckpointStore`]:
//!   session snapshot'ını JSON dosya veya SQLite `kv` satırı olarak saklayan
//!   gerçek [`CheckpointStore`] adaptörleri; seçim `HERMES_DB` env'iyledir.
//! - [`mock`] — offline demolar ve testler için [`MockModelProvider`] +
//!   [`MockTool`].
//! - [`serve`] — `hermes serve`: [`hermes_api`] router'ını mock ya da gerçek
//!   upstream backend ile çalıştırır (PLAN §2 "API Server").
//! - [`runtime`] — [`Runtime`]: tüm portları bağlar ve tek turn'i
//!   `hermes_agent::run_simple_turn` ile yürütür; [`TurnReport`] döner.
//!
//! `hermes` ikilisi (`src/bin/hermes.rs`) bu crate'ten üretilir:
//! `hermes run "görev"` tek turn'i offline (mock provider) çalıştırır;
//! `hermes serve` OpenAI-uyumlu API'yi (varsayılan `127.0.0.1:4096`) açar.
//! CLI yüzeyi (help/hata/exit kod sözleşmesi, doctor) [`cli`] modülündedir.

pub mod checkpoint;
pub mod cli;
pub mod config;
pub mod context;
pub mod gateway;
pub mod mock;
pub mod runtime;
pub mod serve;
pub mod tool_runtime;

pub mod bench;
pub use bench::{BenchParams, BenchReport, ScenarioResult, run_all, run_scenario};
// Phase 4 "F": senaryo 6/7/10 + karşılaştırma protokolü yüzeyleri.
pub use bench::cancellation::{CancellationParams, CancellationReport, run_cancellation_scenario};
pub use bench::compare::{CompareSide, compare_table};
pub use bench::fallback::{FallbackParams, FallbackReport, run_fallback_scenario};
pub use bench::stability::{StabilityParams, StabilityReport, run_stability_scenario};

pub use checkpoint::{FileCheckpointStore, SqliteCheckpointStore, build_checkpoint_store};
pub use config::{
    ApprovalMode, ProviderSelection, RuntimeConfig, TOOL_SET_NAMES, ToolSet, parse_tool_sets,
    resolve_approval_mode,
};
pub use context::{DEFAULT_SYSTEM_PROMPT, SystemPromptContext};
pub use gateway::{RuntimeModelGateway, StampingGateway};
pub use mock::{MOCK_USAGE, MockModelProvider, MockTool};
pub use runtime::{DEFAULT_CDP_PORT, Runtime, TurnReport, cdp_port_from_env, ensure_browser_cdp};
pub use tool_runtime::{ConsoleAutoApprove, RuntimeToolRuntime};

// Port sözleşmeleri ve agent loop'u tek bağlantı noktasından alınır.
pub use hermes_agent::{
    BudgetLedger, CheckpointStore, ContextProvider, ModelGateway, ToolCallResult, ToolRuntime,
    TurnEvent, TurnPhase, run_simple_turn,
};
