//! Turn state machine: fazlar, sinyaller ve saf geçiş fonksiyonu.
//!
//! `docs/03-agent-engine.md` §3'teki "match (phase, event) → phase'" geçiş
//! tablosunun Phase-1 çekirdeği. Geçişler saf fonksiyondur: herhangi bir I/O
//! yapmaz, yan etki üretmez; bu yüzden tablo testleri deterministiktir.
//!
//! Not: faz adları Ajan #3 Phase-1 iskelet sözleşmesinden gelir (Idle,
//! Preparing, AwaitingModel, …) ve tasarım dokümanındaki Admitting/Preflight/
//! Intaking/… adlarından sadeleştirilmiştir; admission ve preflight fazları
//! sonraki adımlarda tabloya eklenir.

use serde::{Deserialize, Serialize};

use crate::error::AgentError;

/// Bir turn'in yaşam döngüsü fazları.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnPhase {
    /// Turn henüz başlamadı (yeni state machine'in başlangıç durumu).
    Idle,
    /// Turn context'i kuruluyor: system prompt, history, kullanıcı satırı.
    Preparing,
    /// LLM isteği wire'a çıktı, yanıt bekleniyor.
    AwaitingModel,
    /// Tool round: validate → persist → execute → normalize → context update.
    ProcessingToolCalls,
    /// Riskli tool çağrıları için kullanıcı/politik onayı bekliyor.
    WaitingApproval,
    /// Final cevap üretildi; persist/hooks/usage finalize ediliyor.
    Finalizing,
    /// Turn başarıyla kapandı (terminal).
    Completed,
    /// Turn hata ile kapandı (terminal).
    Failed,
    /// Turn iptal edildi (terminal).
    Cancelled,
}

impl TurnPhase {
    /// Faz terminal mi? (Completed / Failed / Cancelled)
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }

    /// Faz aktif çalışma fazı mı? (Idle ve terminal fazlar hariç)
    pub fn is_active(self) -> bool {
        !matches!(self, Self::Idle) && !self.is_terminal()
    }
}

/// State machine'e gelen sinyaller.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnSignal {
    /// Yeni turn başlatma talebi (yalnız `Idle`'da geçerli).
    Start,
    /// Preparing tamamlandı; model çağrısı yapılabilir.
    ContextReady,
    /// Model son yanıtı döndü (tool çağrısı yok) → Finalizing.
    ModelResponded,
    /// Model tool çağrıları döndürdü → ProcessingToolCalls.
    ToolCallsReceived,
    /// Tool round sonuçları transcripte yazıldı → AwaitingModel.
    ToolRoundCompleted,
    /// Riskli çağrılar için onay gerekiyor → WaitingApproval.
    ApprovalRequired,
    /// Onay verildi → ProcessingToolCalls.
    ApprovalGranted,
    /// Onay reddedildi → Finalizing.
    ApprovalDenied,
    /// Bütçe tükendi → Finalizing (herhangi bir aktif fazdan).
    BudgetExhausted,
    /// İnterrupt sinyali → Cancelled (herhangi bir aktif fazdan).
    Interrupted,
    /// Finalizing tamamlandı → Completed.
    Finalized,
    /// Turn hata ile bitiyor → Failed (aktif fazlardan veya Finalizing'den).
    Fail {
        /// Hatanın nedeni.
        reason: String,
    },
}

/// Saf faz geçiş fonksiyonu: tanımsız geçiş `AgentError::InvalidTransition` döner.
///
/// Geçiş tablosu:
///
/// ```text
/// Idle                 --Start-------------▶ Preparing
/// Preparing            --ContextReady------▶ AwaitingModel
/// AwaitingModel        --ModelResponded----▶ Finalizing
/// AwaitingModel        --ToolCallsReceived-▶ ProcessingToolCalls
/// ProcessingToolCalls  --ToolRoundCompleted▶ AwaitingModel
/// ProcessingToolCalls  --ApprovalRequired--▶ WaitingApproval
/// WaitingApproval      --ApprovalGranted---▶ ProcessingToolCalls
/// WaitingApproval      --ApprovalDenied----▶ Finalizing
/// Preparing|AwaitingModel|ProcessingToolCalls|WaitingApproval --BudgetExhausted▶ Finalizing
/// Preparing|AwaitingModel|ProcessingToolCalls|WaitingApproval|Finalizing --Interrupted▶ Cancelled
/// Finalizing           --Finalized---------▶ Completed
/// Preparing|AwaitingModel|ProcessingToolCalls|WaitingApproval|Finalizing --Fail▶ Failed
/// ```
///
/// Terminal fazlara gelen her sinyal ve `Idle`'a gelen `Start` dışındaki her
/// sinyal hatadır; çift sevk edilen sinyaller de bu yolla yakalanır.
pub fn transition(phase: TurnPhase, event: TurnSignal) -> Result<TurnPhase, AgentError> {
    use TurnPhase::{
        AwaitingModel, Cancelled, Completed, Failed, Finalizing, Idle, Preparing,
        ProcessingToolCalls, WaitingApproval,
    };
    use TurnSignal::{
        ApprovalDenied, ApprovalGranted, ApprovalRequired, BudgetExhausted, ContextReady,
        Finalized, Interrupted, ModelResponded, Start, ToolCallsReceived, ToolRoundCompleted,
    };

    let next = match (phase, event) {
        (Idle, Start) => Preparing,
        (Preparing, ContextReady) => AwaitingModel,
        (AwaitingModel, ModelResponded) => Finalizing,
        (AwaitingModel, ToolCallsReceived) => ProcessingToolCalls,
        (ProcessingToolCalls, ToolRoundCompleted) => AwaitingModel,
        (ProcessingToolCalls, ApprovalRequired) => WaitingApproval,
        (WaitingApproval, ApprovalGranted) => ProcessingToolCalls,
        (WaitingApproval, ApprovalDenied) => Finalizing,
        (Preparing | AwaitingModel | ProcessingToolCalls | WaitingApproval, BudgetExhausted) => {
            Finalizing
        }
        (
            Preparing | AwaitingModel | ProcessingToolCalls | WaitingApproval | Finalizing,
            Interrupted,
        ) => Cancelled,
        (Finalizing, Finalized) => Completed,
        (
            Preparing | AwaitingModel | ProcessingToolCalls | WaitingApproval | Finalizing,
            TurnSignal::Fail { .. },
        ) => Failed,
        (phase, event) => {
            return Err(AgentError::InvalidTransition { from: phase, event });
        }
    };
    Ok(next)
}
