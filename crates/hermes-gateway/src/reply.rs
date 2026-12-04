//! `hermes_agent::TurnEvent` akışından giden metin yanıtı çıkarma.
//!
//! Gateway → agent birleşimi (PLAN §11 "Bütün kanallar aynı Agent Engine'e
//! bağlanır") runtime katmanının işidir; burada yalnız event → metin
//! projeksiyonu tanımlanır: kanal adapter'ının göndereceği yanıtı
//! [`TurnEvent`](hermes_agent::TurnEvent) akışından üretir.

use hermes_agent::TurnEvent;

/// Metin delta olaylarını sırayla birleştirip yanıtı üretir.
///
/// Loop'un `complete()`-tabanlı prototipinde `TurnCompleted` terminal
/// olaydır ve birikmiş `TextDelta`'lar yanıttır; tam-mesaj event'i
/// (streaming `MessageCompleted`) geldiğinde bu toplayıcı genişletilir.
#[must_use]
pub fn assemble_reply(events: &[TurnEvent]) -> String {
    events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::TextDelta { delta } => Some(delta.as_str()),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn concatenates_text_deltas_in_order() {
        let events = vec![
            TurnEvent::PhaseChanged {
                from: hermes_agent::TurnPhase::Preparing,
                to: hermes_agent::TurnPhase::AwaitingModel,
            },
            TurnEvent::TextDelta {
                delta: "mer".into(),
            },
            TurnEvent::TextDelta {
                delta: "haba".into(),
            },
            TurnEvent::TurnCompleted,
        ];
        assert_eq!(assemble_reply(&events), "merhaba");
    }

    #[test]
    fn empty_events_yield_empty_reply() {
        assert_eq!(assemble_reply(&[]), "");
        let terminal_only = vec![TurnEvent::TurnCompleted];
        assert_eq!(assemble_reply(&terminal_only), "");
    }
}
