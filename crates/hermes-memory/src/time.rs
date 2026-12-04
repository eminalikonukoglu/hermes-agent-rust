//! Zaman yardımcıları: tüm zaman damgaları UNIX epoch milisaniye (i64).
//!
//! `hermes-storage::timeutil` ile aynı birim seçildi; o modül `pub(crate)`
//! olduğu için burada yerel kopya tutulur (crate'ler arası ortak zaman
//! yardımcısı için ayrı karar gerektiğinde tek noktadan taşınır).

use std::time::{SystemTime, UNIX_EPOCH};

/// Şimdi, UNIX epoch milisaniye. Sistem saati epoch'tan geriye gittiyse
/// (ters ayarlı saat) 0 döner — depolama katmanı asla paniklemez.
#[must_use]
pub fn unix_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// İki zaman damgası arasındaki farkı gün (f64) cinsinden döner.
///
/// `now < earlier` (geleceğe damgalı kayıt) negatif yerine `0.0` döner;
/// decay hesapları negatif yaşla asla çalışmaz.
#[must_use]
pub fn age_days(now: i64, earlier: i64) -> f64 {
    let diff = (now - earlier).max(0);
    // i64 -> f64 yuvarlaması bu ölçekte önemsizdir (gün hassasiyeti istenir).
    #[allow(clippy::cast_precision_loss)]
    let diff = diff as f64;
    diff / 86_400_000.0
}
