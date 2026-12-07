//! # hermes-scheduler — zamana dayalı iş motorunun alt katmanı
//!
//! docs/09-multi-agent.md §2'deki bağımlılık saflığı kuralının Phase 1 karşılığı:
//! agent/provider/`hermes-core` bağımlılığı OLMAYAN saf katman. Yalnızca std,
//! tokio-util senkronizasyon ilkelleri, serde temelleri ve (Phase 3 cron dilimi)
//! chrono takvim aritmetiğine dayanır.
//!
//! Modüller:
//! - [`clock`]: enjekte edilebilir monotonik saat (testlerde sanal saat)
//! - [`priority`]: görev öncelik sınıfları
//! - [`dag`]: `TaskDAG` — Kahn döngü denetimi, dalga düzeni, hazır küme, kritik yol
//! - [`admission`]: eşzamanlılık tavanı + spawn hızı kovası (redil: kuyruk yok)
//! - [`queue`]: sınırlı görev kuyruğu (full = red; kapatılamaz)
//! - [`claim`]: kaynak kiraları + kanonik sıralı all-or-nothing toplu talep
//! - [`cancel`]: iptal kapsamları + token ağacı (parent → child cascade)
//! - [`cron`]: cron ifade ayrıştırıcı + sonraki-çalışma hesabı (Phase 3)
//! - [`jobs`]: cron iş deposu (at-most-once tick, catch-up) + tetik→TaskDAG
//!   köprüsü + event-driven tetik kaydı (Phase 3)
//!
//! Üst katman (`hermes-multiagent`) bu tipleri swarm/admission hattında kullanır.

use std::sync::{Mutex, MutexGuard, PoisonError};

pub mod admission;
pub mod cancel;
pub mod claim;
pub mod clock;
pub mod cron;
pub mod dag;
pub mod jobs;
pub mod priority;
pub mod queue;
/// Zehirlenmiş kilit kurtarma: bu crate'in muteksleri poison-edici invariant
/// taşımaz; bekleyen işlemi veri kaybı olmadan sürdürmek için guard döndürülür.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
