//! Agent engine çekirdeği: port trait'leri, TurnPhase state machine, TurnEvent
//! akışı, bütçe defteri, interrupt yönetimi ve `complete()`-tabanlı basit turn
//! loop prototipi (PLAN Gün 4 maddesi).
//!
//! Tasarım referansı: `docs/03-agent-engine.md`. Phase-1 iskeleti; streaming
//! parser (`ResponseParser`), retry ladder, persist-before-execute ve tam
//! `TurnRunner` sözleşmesi sonraki adımlarda gelir.
//!
//! Sözleşme veri tipleri (`Message`, `CompletionRequest`, `StreamEvent`, …)
//! doğrudan `hermes-core`'dan gelir: [`core_types`] re-export'u tek bağlantı
//! noktasıdır.

pub mod budget;
pub mod error;
pub mod events;
pub mod interrupt;
pub mod ports;
pub mod steer;
pub mod turn;

#[path = "loop.rs"]
pub mod turn_loop;

/// Sözleşme tiplerinin tek bağlantı noktası: `hermes-core`'un kök yüzeyi.
pub use hermes_core as core_types;

pub use budget::{BudgetLedger, WRAPUP_THRESHOLD_RATIO};
pub use error::AgentError;
pub use events::{TurnEvent, turn_event_channel};
pub use interrupt::{InterruptCause, InterruptHandle};
pub use ports::{
    CheckpointStore, ContextProvider, ModelGateway, ToolCallResult, ToolExecContext, ToolRuntime,
    ephemeral_tool_exec_context, tool_exec_context,
};
pub use steer::{MAX_STEER_ROUNDS, SteerInput, SteerQueue};
pub use turn::{TurnPhase, TurnSignal, transition};
pub use turn_loop::{run_simple_turn, run_simple_turn_with_steer};
