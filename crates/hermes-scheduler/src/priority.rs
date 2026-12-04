//! Görev öncelik sınıfları.

use serde::{Deserialize, Serialize};

/// Görev önceliği.
///
/// Bildirim sırası **artan öncelik** şeklindedir; türetilen [`Ord`] gereği
/// [`Priority::Immediate`] en büyük, [`Priority::Low`] en küçük değerdir.
/// docs/09 §5.2'deki `PriorityClass` sıralamasının alt katman karşılığıdır.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub enum Priority {
    /// En düşük öncelik; açlığı tolere edilebilen arka plan işleri.
    Low,
    /// Zamanlanmış (cron/batch) işler; interaktif oturumu bloklamaz.
    Scheduled,
    /// Varsayılan öncelik.
    #[default]
    Normal,
    /// İnsanın beklediği, hızlandırılması gereken işler.
    High,
    /// En yüksek öncelik; sıra dışına atlayan ertelenemez işler.
    Immediate,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn immediate_is_the_maximum() {
        assert!(Priority::Low < Priority::Scheduled);
        assert!(Priority::Scheduled < Priority::Normal);
        assert!(Priority::Normal < Priority::High);
        assert!(Priority::High < Priority::Immediate);
    }

    #[test]
    fn default_is_normal() {
        assert_eq!(Priority::default(), Priority::Normal);
    }

    #[test]
    fn serializes_as_variant_name() {
        let json = serde_json::to_string(&Priority::Immediate)
            .unwrap_or_else(|err| panic!("serileştirme başarısız: {err}"));
        assert_eq!(json, r#""Immediate""#);
        let back = serde_json::from_str::<Priority>(r#""Immediate""#)
            .unwrap_or_else(|err| panic!("geri yükleme başarısız: {err}"));
        assert_eq!(back, Priority::Immediate);
    }
}
