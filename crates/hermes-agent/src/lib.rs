//! Agent engine çekirdeği: port trait'leri, TurnPhase state machine, TurnEvent
//! akışı, bütçe defteri, interrupt yönetimi ve `complete()`-tabanlı basit turn
//! loop prototipi (PLAN Gün 4 maddesi).
//!
//! Tasarım referansı: `docs/03-agent-engine.md`. Phase-1 iskeleti; streaming
//! parser (`ResponseParser`), retry ladder, persist-before-execute ve tam
//! `TurnRunner` sözleşmesi sonraki adımlarda gelir.
//!
//! # Geçici köprü
//!
//! Paralel Ajan #2'nin gerçek `hermes-core` implementasyonu merge edilene dek
//! sözleşme veri tipleri [`core_types`] üzerinden hermes-state'in `contract`
//! aynasından gelir; merge günü yalnızca `lib.rs`'teki tek re-export satırı
//! `pub use hermes_core as core_types;` olur.

pub mod budget;
pub mod error;
pub mod events;
pub mod interrupt;
pub mod ports;
pub mod turn;

#[path = "loop.rs"]
pub mod turn_loop;

/// GEÇİCİ köprü: hermes-core gerçekleşene dek sözleşme tipleri hermes-state'teki
/// `contract` aynasından sağlanır (bkz. crate dokümanı). Merge günü bu satır
/// `pub use hermes_core as core_types;` olur; başka değişiklik gerekmez.
pub use hermes_state::contract as core_types;

pub use budget::{BudgetLedger, WRAPUP_THRESHOLD_RATIO};
pub use error::AgentError;
pub use events::{TurnEvent, turn_event_channel};
pub use interrupt::{InterruptCause, InterruptHandle};
pub use ports::{
    CheckpointStore, ContextProvider, ModelGateway, ToolCallResult, ToolExecContext, ToolRuntime,
};
pub use turn::{TurnPhase, TurnSignal, transition};
pub use turn_loop::run_simple_turn;
