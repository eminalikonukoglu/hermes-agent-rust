//! Taşıyıcı-nötr veri modeli: OTLP'ye taşınabilir span/metrik kayıtları.
//!
//! Bu tipler **feature'dan bağımsızdır**: mock sink'ler, batch kuyruğu ve
//! `otlp` feature'ındaki gerçek göndericiler aynı modelleri paylaşır. Alan
//! adları OTLP kavramlarıyla hizalıdır; birimler alan adında taşınır
//! (`*_ms`) — PLAN §13 "p50/p95/p99 raporla" sözleşmesiyle uyumlu.

use crate::metrics::Percentiles;

/// Kapanmış bir `tracing` span'ının OTLP'ye taşınabilir özeti.
///
/// Kimlik alanları süreç-içi deterministiktir: `trace_id` kök span'da
/// üretilir ve çocuklara miras kalır ([`crate::otlp::layer`]); süreçler
/// arası W3C trace-context propagasyonu Phase 5 kapsamındadır.
#[derive(Debug, Clone, PartialEq)]
pub struct SpanRecord {
    /// Span adı (`tracing` metadata `name`).
    pub name: String,
    /// Süreç-içi span kimliği (`tracing::Id`).
    pub span_id: u64,
    /// Üst span kimliği; kök span veya üstü örneklenmemişse `None`.
    pub parent_span_id: Option<u64>,
    /// Kökten miras alınan iz kimliği.
    pub trace_id: u128,
    /// Başlangıç (unix epoch, nanosaniye).
    pub start_unix_nano: u64,
    /// Bitiş (unix epoch, nanosaniye).
    pub end_unix_nano: u64,
    /// Span alanları + standart öznitelikler (`target`, `level`).
    pub attributes: Vec<(String, String)>,
    /// Span'da `error` alanı bildirilmişse hata açıklaması; aksi `None`.
    pub error: Option<String>,
}

impl SpanRecord {
    /// Span süresi (milisaniye); bitiş < başlangıç olamaz (zaman aynı
    /// saatten alınır) ama koruyucu olarak negatifse 0 döner.
    #[must_use]
    pub fn duration_ms(&self) -> f64 {
        let delta = self.end_unix_nano.saturating_sub(self.start_unix_nano);
        delta as f64 / 1_000_000.0
    }
}

/// Dışa aktarılmaya hazır bir metrik kaydı: sayaç ya da histogram özeti.
///
/// [`crate::metrics::Registry::export_records`] bu kayıtları üretir;
/// [`crate::otlp::otel`] gerçek gönderici bunları OTLP Sum/Summary'ye
/// çevirir ([`crate::otlp`] modül belgesindeki eşleme kararına bakınız).
#[derive(Debug, Clone, PartialEq)]
pub enum MetricRecord {
    /// Monotonik, kümülatif sayaç toplamı.
    Counter {
        /// Metrik adı (registry anahtarı).
        name: String,
        /// Doğumundan bu yana toplam.
        value: u64,
    },
    /// Histogram özeti: kümülatif count/sum + pencere percentile'ları.
    Histogram {
        /// Metrik adı (registry anahtarı).
        name: String,
        /// Anlık percentile özeti.
        percentiles: Percentiles,
    },
}

impl MetricRecord {
    /// Metrik adı (her iki varyant için).
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            MetricRecord::Counter { name, .. } => name,
            MetricRecord::Histogram { name, .. } => name,
        }
    }
}

/// Unix epoch'tan bu yana geçen süreyi nanosaniye olarak döner.
///
/// Saat geri gitmesi gibi teorik durumlar 0'a kestirilir (u64 nanosaniye
/// 2554 yılına kadar taşmaz).
#[must_use]
pub fn unix_nano_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sure_ms_dogrulanir() {
        let rec = SpanRecord {
            name: "tool.dispatch".to_owned(),
            span_id: 7,
            parent_span_id: None,
            trace_id: 1,
            start_unix_nano: 1_000_000_000,
            end_unix_nano: 1_500_000_000,
            attributes: vec![],
            error: None,
        };
        assert!((rec.duration_ms() - 500.0).abs() < f64::EPSILON);

        // Bozuk saat: bitiş başlangıçtan küçükse 0.
        let ters = SpanRecord {
            end_unix_nano: 100,
            ..rec.clone()
        };
        assert_eq!(ters.duration_ms(), 0.0);
    }

    #[test]
    fn metrik_adi_her_varyanta_calisir() {
        let counter = MetricRecord::Counter {
            name: "a".to_owned(),
            value: 1,
        };
        let histogram = MetricRecord::Histogram {
            name: "b".to_owned(),
            percentiles: Percentiles {
                count: 0,
                sum: 0.0,
                p50: None,
                p95: None,
                p99: None,
            },
        };
        assert_eq!(counter.name(), "a");
        assert_eq!(histogram.name(), "b");
    }
}
