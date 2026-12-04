//! Agent motorunun hata tipi (docs/03-agent-engine.md §7.1 taksonomisinin
//! Phase-1 çekirdeği).

use crate::interrupt::InterruptCause;
use crate::turn::{TurnPhase, TurnSignal};

/// Agent motorunun hata tipleri.
///
/// Phase-1'de loop hata yollarını `TurnEvent::TurnFailed`/`TurnCancelled`
/// event'leriyle kapatır; [`AgentError`] çoğunlukla state machine'in içsel
/// tutarlılık ihlalleri ve port hataları için kullanılır.
#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    /// State machine'de tanımsız geçiş denendi (programlama hatası).
    #[error("geçersiz turn faz geçişi: {from:?} fazında {event:?} sinyali")]
    InvalidTransition {
        /// Geçişin denendiği faz.
        from: TurnPhase,
        /// Reddedilen sinyal.
        event: TurnSignal,
    },
    /// Turn bütçesi (iteration veya duvar saati) tükendi.
    #[error("turn bütçesi tükendi")]
    BudgetExhausted,
    /// Turn dışarıdan iptal edildi.
    #[error("turn iptal edildi: {cause:?}")]
    Cancelled {
        /// İptal sebebi.
        cause: InterruptCause,
    },
    /// Port veya altyapı kaynaklı diğer hatalar.
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}
