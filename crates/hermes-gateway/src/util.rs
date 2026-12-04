//! Küçük zaman yardımcıları (hermes-storage::timeutil'in bağımsız ikizi;
//! gateway yalnızca UNIX-ms tamsayılarıyla çalışır, saat bağımsız testler için
//! mutasyon metotları `now_ms` parametresi alır).

/// Şimdiki zamanı UNIX epoch milisaniyesi olarak döner.
///
/// Sistem saati epoch'tan önceyse (turabozu saat senaryoları) `0` döner —
/// panic atmak yerine zamanlayıcı hedefini geçmişte bırakmak güvenlidir.
#[must_use]
pub fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn now_unix_ms_plausible_epoch() {
        // 2026-01-01 (1767225600000) ile 2100 aralığında olmalı.
        assert!(now_unix_ms() > 1_767_225_600_000);
        assert!(now_unix_ms() < 4_102_444_800_000);
    }
}
