//! `hermes-agent` turn döngüsü ile ACP update akışı arasındaki köprü.
//!
//! ## Kancanın bugünkü ve gelecekteki yeri
//!
//! Şimdi: modül, gerçek wiring'in çeviri tablosudur ve
//! [`crate::agent::HermesAcpAgent`] bunu tüketir (`session/prompt` içinde
//! `TurnEvent` akışı buradan `SessionUpdate`'e düşer). Hangi event hangi
//! `SessionUpdate`'e düşer, hangisi güncelleme üretmez — tüm karar noktaları
//! bu tek fonksiyonda toplanmıştır.
//!
//! Streaming'a geçişte (taslak):
//!
//! ```text
//! hermes-agent loop ──turn_event_channel──▶ Receiver<TurnEvent>
//!     │                                          │
//!     │                              pompa görevi:
//!     │                              for event in receiver {
//!     │                                  if let Some(update) =
//!     │                                      turn_event_to_update(&event)
//!     │                                  { sink.send(update).await; }
//!     │                              }
//!     ▼
//! AcpAgentServer::prompt  ──updates: AcpUpdateSink──▶ IDE
//! ```
//!
//! Pompa görevi `hermes-agent`'ın streaming parser'ı turn'ü gerçek
//! `TextDelta`'larla doldurduğunda async göreve taşınır; bugünkü eşleme
//! tablosu onun sözleşmesidir. [`TurnEvent::TurnCompleted`]
//! `Done { end_turn }`, [`TurnEvent::TurnCancelled`] `Done { cancelled }`
//! olur; hata ayrıntısı (`TurnFailed`) v0'da ayrı bir tool_call_update/notice
//! update'ine terfi etmediği için `Done { stop_reason: None }` olarak kapanır
//! — bu karar ayrı bir update tasarlanırken yeniden değerlendirilecektir.

use hermes_agent::TurnEvent;

use crate::types::{SessionUpdate, StopReason, ToolCallStatus};

/// Bir turn eventini ACP güncellemesine çevirir; ACP tarafında karşılığı
/// olmayan eventler `None` döner ve akışa yazılmaz.
///
/// ACP'de karşılığı olmayan eventler: `PhaseChanged` (faz muhasebesi içseldir),
/// `SteerApplied` (kullanıcı kanalı içeriğidir; v0 `SessionUpdate` evreninde
/// user-satır güncellemesi yoktur), `BudgetWrapup` ve `ToolCallsDeferred`
/// (loop içi bütçe muhasebesi; model iletişimi transcript üzerinden taşınır).
#[must_use]
pub fn turn_event_to_update(event: &TurnEvent) -> Option<SessionUpdate> {
    match event {
        TurnEvent::TextDelta { delta } => Some(SessionUpdate::agent_message_chunk(delta.clone())),
        TurnEvent::ToolCallStarted { id, name } => {
            Some(SessionUpdate::tool_call_started(id.clone(), name.clone()))
        }
        TurnEvent::ToolCallFinished { id, is_error } => Some(SessionUpdate::tool_call_status(
            id.clone(),
            if *is_error {
                ToolCallStatus::Failed
            } else {
                ToolCallStatus::Completed
            },
            None,
        )),
        TurnEvent::TurnCompleted => Some(SessionUpdate::Done {
            stop_reason: Some(StopReason::EndTurn),
        }),
        TurnEvent::TurnCancelled => Some(SessionUpdate::Done {
            stop_reason: Some(StopReason::Cancelled),
        }),
        TurnEvent::TurnFailed { .. } => {
            // Hata ayrıntısı v0'da taşınmaz: akış kapanır, ayrıntı wiring
            // açılırken ayrı bir update'e terfi eder (bkz. modül dokümanı).
            Some(SessionUpdate::Done { stop_reason: None })
        }
        TurnEvent::PhaseChanged { .. }
        | TurnEvent::SteerApplied { .. }
        | TurnEvent::BudgetWrapup { .. }
        | TurnEvent::ToolCallsDeferred { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn text_delta_maps_to_agent_message_chunk() {
        let update = turn_event_to_update(&TurnEvent::TextDelta {
            delta: "selam".into(),
        })
        .unwrap();
        assert_eq!(update, SessionUpdate::agent_message_chunk("selam"));
    }

    #[test]
    fn tool_call_events_map_to_started_and_update() {
        let started = turn_event_to_update(&TurnEvent::ToolCallStarted {
            id: "tc-1".into(),
            name: "read_file".into(),
        })
        .unwrap();
        assert_eq!(
            started,
            SessionUpdate::tool_call_started("tc-1", "read_file")
        );

        let finished = turn_event_to_update(&TurnEvent::ToolCallFinished {
            id: "tc-1".into(),
            is_error: false,
        })
        .unwrap();
        assert_eq!(
            finished,
            SessionUpdate::tool_call_status("tc-1", ToolCallStatus::Completed, None)
        );

        let failed = turn_event_to_update(&TurnEvent::ToolCallFinished {
            id: "tc-2".into(),
            is_error: true,
        })
        .unwrap();
        assert_eq!(
            failed,
            SessionUpdate::tool_call_status("tc-2", ToolCallStatus::Failed, None)
        );
    }

    #[test]
    fn terminal_events_map_to_done_with_stop_reasons() {
        assert_eq!(
            turn_event_to_update(&TurnEvent::TurnCompleted),
            Some(SessionUpdate::Done {
                stop_reason: Some(StopReason::EndTurn)
            })
        );
        assert_eq!(
            turn_event_to_update(&TurnEvent::TurnCancelled),
            Some(SessionUpdate::Done {
                stop_reason: Some(StopReason::Cancelled)
            })
        );
        assert_eq!(
            turn_event_to_update(&TurnEvent::TurnFailed {
                reason: "çöktü".into(),
            }),
            Some(SessionUpdate::Done { stop_reason: None })
        );
    }

    #[test]
    fn phase_changed_produces_no_update() {
        assert_eq!(
            turn_event_to_update(&TurnEvent::PhaseChanged {
                from: hermes_agent::TurnPhase::Idle,
                to: hermes_agent::TurnPhase::AwaitingModel,
            }),
            None
        );
    }

    #[test]
    fn bookkeeping_events_produce_no_update() {
        // Steer/bütçe muhasebesi eventleri ACP güncelleme evreninde karşılık
        // bulmaz; akışa yazılmazlar (modül dokümanındaki tablo).
        assert_eq!(
            turn_event_to_update(&TurnEvent::SteerApplied { applied: 1 }),
            None
        );
        assert_eq!(
            turn_event_to_update(&TurnEvent::BudgetWrapup {
                iteration_count: 4,
                max_iterations: 5,
            }),
            None
        );
        assert_eq!(
            turn_event_to_update(&TurnEvent::ToolCallsDeferred { count: 2 }),
            None
        );
    }
}
