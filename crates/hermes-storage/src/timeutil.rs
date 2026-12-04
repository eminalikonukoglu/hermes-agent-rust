//! Zaman yardımcıları: tüm zaman damgaları UNIX epoch milisaniye (i64)
//! olarak saklanır — tek birim, sıralanabilir, JS/Python uyumlu.

use std::time::{SystemTime, UNIX_EPOCH};

/// Şimdi, UNIX epoch milisaniye. Sistem saati epoch'tan geriye gittiyse
/// (ters ayarlı saat) 0 döner — depolama katmanı asla paniklemez.
pub(crate) fn unix_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}
