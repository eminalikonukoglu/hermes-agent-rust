//! TurnEvent — loop'un dış dünyaya (CLI/TUI/gateway/API) açılan tek sevk noktası.
//!
//! `docs/03-agent-engine.md` §5.2/§8'deki tasarımın Phase-1 çekirdeği: tam
//! `TurnRunner` event evreni (ReasoningDelta, ToolProgress, Notice, Usage, …)
//! sonraki adımlarda genişletilir. Şimdilik basit loop'un ürettiği temel
//! event'ler ve broadcast kanal fabrikası tanımlıdır.

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use crate::turn::TurnPhase;

/// Loop'un ürettiği gözlemlenebilir olay.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TurnEvent {
    /// Turn fazı değişti (state machine adımı).
    PhaseChanged {
        /// Önceki faz.
        from: TurnPhase,
        /// Yeni faz.
        to: TurnPhase,
    },
    /// Streaming metin deltası. `complete()`-tabanlı prototipte üretilmez;
    /// streaming parser geldiğinde `ModelGateway::stream` tüketimi üretecek.
    TextDelta {
        /// Eklenen metin parçası.
        delta: String,
    },
    /// Bir tool çağrısının yürütülmesi başladı.
    ToolCallStarted {
        /// Provider'ın çağrı kimliği.
        id: String,
        /// Çağrılan tool adı.
        name: String,
    },
    /// Bir tool çağrısının yürütülmesi bitti.
    ToolCallFinished {
        /// Provider'ın çağrı kimliği.
        id: String,
        /// Sonuç hata mı?
        is_error: bool,
    },
    /// Turn başarıyla tamamlandı (terminal).
    TurnCompleted,
    /// Turn hata ile bitti (terminal).
    TurnFailed {
        /// Hatanın nedeni.
        reason: String,
    },
    /// Turn iptal edildi (terminal).
    TurnCancelled,
    /// Steer girdisi güvenli noktada turn'e eklendi (ADR 0007 §2).
    ///
    /// Ekleme her zaman tool round sınırında ya da model dönüş anında yapılır;
    /// mid-stream kesme yoktur ve rol alternasyonu korunur.
    SteerApplied {
        /// Bu güvenli noktada transcript'e yazılan steer girdisi sayısı.
        applied: u32,
    },
    /// Wrap-up eşiği aşıldı; tek seferlik kapanış duyurusu verildi
    /// (parity: `_maybe_inject_run_budget_wrapup`, docs/05 §5.4).
    BudgetWrapup {
        /// Duyuru anındaki iteration sayısı.
        iteration_count: u32,
        /// Toplam iteration bütçesi.
        max_iterations: u32,
    },
    /// Wrap-up sonrası yeni tool dalgası isteği ertelendi (ADR 0007 §1):
    /// çağrılar çalıştırılmadı, `deferred_until` taşıyan tool-result
    /// satırlarıyla model'e geri bildirim verildi.
    ToolCallsDeferred {
        /// Ertelenen çağrı sayısı.
        count: u32,
    },
}

/// Turn event yayınlayıcısı (broadcast; N abone, lag toleranslı).
pub type TurnEventSender = broadcast::Sender<TurnEvent>;

/// Turn event aboneliği.
pub type TurnEventReceiver = broadcast::Receiver<TurnEvent>;

/// Turn event kanalı kurar; `capacity`, yavaş abonelerin kaç event geriye
/// düşebileceğini (lag toleransını) belirler.
pub fn turn_event_channel(capacity: usize) -> (TurnEventSender, TurnEventReceiver) {
    broadcast::channel(capacity)
}
