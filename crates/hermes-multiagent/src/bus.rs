//! Inter-agent bus: agent → orkestratör ilerleme akışı ve orkestratör → agent
//! iptal emirleri (docs/09 §6.2'nin v0 karşılığı).
//!
//! Kanal sözleşmesi:
//! - **İlerleme yönü tek paylaşımlı kanaldır** (`mpsc`, sınırlı): her agent
//!   olayını adım kimliğiyle etiketleyip gönderir ([`TaggedEvent`]); sınırlı
//!   kanal "backpressure ve bounded queues" ilkesini taşır — tıkanan bir agent
//!   orkestratörü bloklayamaz, kuyruk dolunca `try_send` en iyisi eder.
//! - **İptal yönü adım başına ayrı kanaldır** (`mpsc`, sınırlı): orkestratör
//!   `try_send_cancel` çağrısını ilgili adımın kuyruğuna koyar; agent da emri
//!   alır. Kanal doluysa/kapalıysa emrin etkisi yine garanti edilir:
//!   orkestratör eşzamanlı olarak adımın `CancellationToken`ını da iptal eder
//!   (bus, sebebi taşıyan tipik yol; token, garantili yoldur).

use std::collections::BTreeMap;
use std::sync::Mutex;

use tokio::sync::mpsc;

use crate::runner::{CancelCommand, ProgressEvent};
use crate::spec::StepId;

/// İlerleme kanalının varsayılan kapasitesi (sınırlı kuyruk ilkesi).
pub const PROGRESS_CAPACITY: usize = 64;

/// İptal kanalının varsayılan kapasitesi.
pub const CANCEL_CAPACITY: usize = 4;

/// İlerleme kanalındaki etiketli olay: hangi adımdan geldiği taşınır.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaggedEvent {
    /// Olayı üreten adım.
    pub step: StepId,
    /// Olayın kendisi.
    pub event: ProgressEvent,
}

/// Orkestratörün bir adıma açtığı kanal çifti.
///
/// `progress` gönderici agent tarafında kalır (klonlanabilir) ve **etiketli**
/// olay taşır — agent kendi adım kimliğini dolgu olarak yazar; `cancel`
/// alıcısı runner'a devredilir ve retry denemeleri arasında yaşamaya devam
/// eder ([`crate::runner::StepContext`] sahipliği).
#[derive(Debug)]
pub struct StepChannel {
    /// Agent → orkestratör ilerleme göndericisi (etiketli olay).
    pub progress: mpsc::Sender<TaggedEvent>,
    /// Orkestratör → agent iptal alıcısı.
    pub cancel: mpsc::Receiver<CancelCommand>,
}

/// Adımlar arası haberleşme bus'ı.
///
/// [`crate::orchestrator::Orchestrator`] bir bus kurar; her spawn edilen adım
/// için [`InterAgentBus::open_channel`] çağrılır. `cancel_senders` haritası,
/// orkestratörün "şu adımı iptal et" talebini doğru kuyruğa yöneltir.
#[derive(Debug)]
pub struct InterAgentBus {
    /// Agent → orkestratör: paylaşımlı ilerleme kanalı (master gönderici).
    progress_tx: mpsc::Sender<TaggedEvent>,
    /// Orkestratör → agent: adım başına iptal göndericileri.
    cancel_senders: Mutex<BTreeMap<StepId, mpsc::Sender<CancelCommand>>>,
}

impl InterAgentBus {
    /// Bus kurar; ilerleme alıcısını orkestratöre devreder.
    ///
    /// Master gönderici bus içinde tutulur: tüm adımlar bitse bile kanal
    /// kapanmaz, `recv` beklemeye geçer (orkestratör select döngüsü bunu
    /// doğal yutkunma olarak kullanır).
    #[must_use]
    pub fn new(progress_capacity: usize) -> (Self, mpsc::Receiver<TaggedEvent>) {
        let (progress_tx, progress_rx) = mpsc::channel(progress_capacity.max(1));
        (
            Self {
                progress_tx,
                cancel_senders: Mutex::new(BTreeMap::new()),
            },
            progress_rx,
        )
    }

    /// Yeni adım için kanal çifti açar; iptal göndericisini haritaya kaydeder.
    ///
    /// Aynı id ile ikinci çağrı önceki göndericinin üzerine yazar (v0'da bir
    /// adım tek kez spawn edilir; testlerde idempotent davranış garanti edilir).
    pub fn open_channel(&self, step: &StepId) -> StepChannel {
        let (cancel_tx, cancel_rx) = mpsc::channel(CANCEL_CAPACITY);
        if let Ok(mut senders) = self.cancel_senders.lock() {
            senders.insert(step.clone(), cancel_tx);
        }
        let progress = self.progress_tx.clone();
        StepChannel {
            progress,
            cancel: cancel_rx,
        }
    }

    /// Belirli bir adıma iptal emri göndermeyi dener.
    ///
    /// `true`: emir kuyruğa girdi. `false`: adım kanalı yok/kapalı/dolu —
    /// çağıranın token yolunu kullanması beklenir.
    pub fn try_send_cancel(&self, step: &StepId, command: CancelCommand) -> bool {
        let senders = match self.cancel_senders.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        senders
            .get(step)
            .is_some_and(|sender| sender.try_send(command).is_ok())
    }

    /// Tüm açık adım kanallarına iptal emri göndermeyi dener (kök iptal).
    pub fn try_send_cancel_all(&self, command: CancelCommand) {
        let senders = match self.cancel_senders.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        for sender in senders.values() {
            let _ = sender.try_send(command.clone());
        }
    }

    /// Adımın iptal göndericisini haritadan düşürür (adım terminale ulaştı).
    pub fn close_channel(&self, step: &StepId) {
        if let Ok(mut senders) = self.cancel_senders.lock() {
            senders.remove(step);
        }
    }

    /// Açık (kayıtlı) kanal sayısı; gözlemlenebilirlik/test amaçlı.
    #[must_use]
    pub fn open_channel_count(&self) -> usize {
        match self.cancel_senders.lock() {
            Ok(guard) => guard.len(),
            Err(poisoned) => poisoned.into_inner().len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::CancelReason;

    fn command(reason: CancelReason) -> CancelCommand {
        CancelCommand {
            reason,
            detail: "test".to_owned(),
        }
    }

    /// İlerleme kanalı etiketli olayları sırayla taşır.
    #[tokio::test]
    async fn progress_channel_carries_tagged_events() {
        let (bus, mut rx) = InterAgentBus::new(PROGRESS_CAPACITY);
        let channel = bus.open_channel(&"a".to_owned());
        let sent = channel
            .progress
            .send(TaggedEvent {
                step: "a".to_owned(),
                event: ProgressEvent::Note {
                    note: "başladı".to_owned(),
                },
            })
            .await;
        if sent.is_err() {
            panic!("ilerleme kanalı kapandı");
        }
        let tagged = match rx.recv().await {
            Some(tagged) => tagged,
            None => panic!("kanal kapandı"),
        };
        assert_eq!(tagged.step, "a");
        assert_eq!(
            tagged.event,
            ProgressEvent::Note {
                note: "başladı".to_owned()
            }
        );
    }

    /// İptal emri doğru adımın kuyruğuna gider; bilinmeyen adım reddedilir.
    #[tokio::test]
    async fn cancel_command_routed_to_step_channel() {
        let (bus, _rx) = InterAgentBus::new(PROGRESS_CAPACITY);
        let mut channel = bus.open_channel(&"a".to_owned());
        assert!(bus.try_send_cancel(&"a".to_owned(), command(CancelReason::UserRequest)));
        assert!(!bus.try_send_cancel(&"yok".to_owned(), command(CancelReason::UserRequest)));
        let received = match channel.cancel.recv().await {
            Some(received) => received,
            None => panic!("cancel kanalı kapandı"),
        };
        assert_eq!(received.reason, CancelReason::UserRequest);
    }

    /// close_channel sonrası emir artık teslim edilmez.
    #[tokio::test]
    async fn closed_channel_stops_delivery() {
        let (bus, _rx) = InterAgentBus::new(PROGRESS_CAPACITY);
        let _channel = bus.open_channel(&"a".to_owned());
        assert_eq!(bus.open_channel_count(), 1);
        bus.close_channel(&"a".to_owned());
        assert_eq!(bus.open_channel_count(), 0);
        assert!(!bus.try_send_cancel(&"a".to_owned(), command(CancelReason::UserRequest)));
    }

    /// cancel_all tüm açık kanalları doldurur.
    #[tokio::test]
    async fn cancel_all_reaches_every_open_channel() {
        let (bus, _rx) = InterAgentBus::new(PROGRESS_CAPACITY);
        let first = bus.open_channel(&"a".to_owned());
        let second = bus.open_channel(&"b".to_owned());
        bus.try_send_cancel_all(command(CancelReason::SwarmCancel));
        for mut channel in [first, second] {
            let received = match channel.cancel.recv().await {
                Some(received) => received,
                None => panic!("cancel kanalı kapandı"),
            };
            assert_eq!(received.reason, CancelReason::SwarmCancel);
        }
    }
}
