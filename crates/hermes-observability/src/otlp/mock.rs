//! Offline test yardımcıları: mock/kapı/kara-delik sink'ler.
//!
//! Bunlar **üretim taşıyıcıları değildir**: gerçek ağ sıfırdır ve mock'lar
//! yalnız bellek-içi koleksiyon + kontrollü arıza yapar. Testler hem bu
//! crate içinde hem `tests/otlp_offline.rs` altında aynı yardımcıları
//! kullanır (mock export'ta uçtan uca offline akış).
//!
//! Stub/geriye-uyum sözleşmesi: [`BlackholeSink`] Phase 3 stub çağının
//! davranışını temsil eder — kayıtları kabul eder, hiçbir yere yazmaz.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use crate::otlp::record::{MetricRecord, SpanRecord};
use crate::otlp::sink::{MetricSink, SinkError, SpanSink};

/// Koleksiyoncu mock: aldığı her batch'i bellekte tutar; opsiyonel olarak
/// her N. export çağrısını hatayla döndürür (işçi dayanıklılık testi).
#[derive(Debug, Clone, Default)]
pub struct MockSink {
    state: Arc<MockState>,
}

#[derive(Debug, Default)]
struct MockState {
    spans: Mutex<Vec<SpanRecord>>,
    metrics: Mutex<Vec<MetricRecord>>,
    /// Her n. export çağrısı hataya döner (0 = asla hata yok).
    fail_every: AtomicUsize,
    export_calls: AtomicUsize,
}

impl MockSink {
    /// Hatasız koleksiyoncu.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Her `n`. export çağrısını hatayla döndüren mock (`n = 0` → hatasız).
    #[must_use]
    pub fn failing_every(n: usize) -> Self {
        Self {
            state: Arc::new(MockState {
                fail_every: AtomicUsize::new(n),
                ..MockState::default()
            }),
        }
    }

    /// Şu ana kadar export edilen span kayıtları (sıralı).
    #[must_use]
    pub fn spans(&self) -> Vec<SpanRecord> {
        self.state
            .spans
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Şu ana kadar export edilen metrik kayıtları (sıralı).
    #[must_use]
    pub fn metrics(&self) -> Vec<MetricRecord> {
        self.state
            .metrics
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Export edilen span adedi.
    #[must_use]
    pub fn span_count(&self) -> usize {
        self.state
            .spans
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .len()
    }

    /// Export edilen metrik adedi.
    #[must_use]
    pub fn metric_count(&self) -> usize {
        self.state
            .metrics
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .len()
    }

    /// Toplam export çağrısı (başarılı + hatalı).
    #[must_use]
    pub fn export_calls(&self) -> usize {
        self.state.export_calls.load(Ordering::Relaxed)
    }

    fn should_fail(&self) -> bool {
        let n = self.state.fail_every.load(Ordering::Relaxed);
        if n == 0 {
            return false;
        }
        let call = self.state.export_calls.fetch_add(1, Ordering::Relaxed) + 1;
        call.is_multiple_of(n)
    }
}

impl SpanSink for MockSink {
    fn export_spans(&self, spans: &[SpanRecord]) -> Result<(), SinkError> {
        if self.should_fail() {
            return Err(SinkError::Transport("mock arızası".to_owned()));
        }
        self.state
            .spans
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .extend(spans.iter().cloned());
        Ok(())
    }
}

impl MetricSink for MockSink {
    fn export_metrics(&self, metrics: &[MetricRecord]) -> Result<(), SinkError> {
        if self.should_fail() {
            return Err(SinkError::Transport("mock arızası".to_owned()));
        }
        self.state
            .metrics
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .extend(metrics.iter().cloned());
        Ok(())
    }
}

/// Kapılı mock: export çağrısı [`GateSink::release`] çağrılana kadar
/// bekler. Taşma politikası testlerinin deterministik olmasını sağlar
/// (işçi export içinde bloke → kuyruk kesinlikle doludur).
#[derive(Debug, Clone)]
pub struct GateSink {
    inner: MockSink,
    gate: Arc<Gate>,
}

#[derive(Debug, Default)]
struct Gate {
    open: Mutex<bool>,
    signal: Condvar,
}

impl GateSink {
    /// Kapalı kapı: export'lar [`GateSink::release`]'e kadar bekler.
    #[must_use]
    pub fn locked() -> Self {
        Self {
            inner: MockSink::new(),
            gate: Arc::default(),
        }
    }

    /// Bekleyen export'ları serbest bırakır.
    pub fn release(&self) {
        let open_lock = &self.gate.open;
        let mut open = open_lock.lock().unwrap_or_else(|p| p.into_inner());
        *open = true;
        self.gate.signal.notify_all();
    }

    /// Kapı açıldıktan sonra toplandığı mock görünümü.
    #[must_use]
    pub fn inner(&self) -> &MockSink {
        &self.inner
    }
}

impl SpanSink for GateSink {
    fn export_spans(&self, spans: &[SpanRecord]) -> Result<(), SinkError> {
        let (lock, signal) = (&self.gate.open, &self.gate.signal);
        let guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        let _guard = signal
            .wait_while(guard, |open| !*open)
            .unwrap_or_else(|p| p.into_inner());
        self.inner.export_spans(spans)
    }
}

impl MetricSink for GateSink {
    fn export_metrics(&self, metrics: &[MetricRecord]) -> Result<(), SinkError> {
        let (lock, signal) = (&self.gate.open, &self.gate.signal);
        let guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        let _guard = signal
            .wait_while(guard, |open| !*open)
            .unwrap_or_else(|p| p.into_inner());
        self.inner.export_metrics(metrics)
    }
}

/// Kara delik: her şeyi kabul eder, hiçbir yere yazmaz.
///
/// Phase 3 stub çağının davranışını temsil eder (geriye-uyum testi bunu
/// uçtan uca akışta doğrular).
#[derive(Debug, Default, Clone, Copy)]
pub struct BlackholeSink;

impl SpanSink for BlackholeSink {
    fn export_spans(&self, _spans: &[SpanRecord]) -> Result<(), SinkError> {
        Ok(())
    }
}

impl MetricSink for BlackholeSink {
    fn export_metrics(&self, _metrics: &[MetricRecord]) -> Result<(), SinkError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn sample_span(id: u64) -> SpanRecord {
        SpanRecord {
            name: "mock".to_owned(),
            span_id: id,
            parent_span_id: None,
            trace_id: 1,
            start_unix_nano: 0,
            end_unix_nano: 1,
            attributes: vec![],
            error: None,
        }
    }

    #[test]
    fn mock_koleksiyoncu_sirali_tutar() {
        let sink = MockSink::new();
        let batch: Vec<SpanRecord> = (0..3).map(sample_span).collect();
        sink.export_spans(&batch).expect("export başarılı");
        assert_eq!(sink.span_count(), 3);
        assert_eq!(sink.export_calls(), 0, "hatasız mock call saymaz");
        let spans = sink.spans();
        assert_eq!(spans[0].span_id, 0);
        assert_eq!(spans[2].span_id, 2);
    }

    #[test]
    fn mock_ariza_yapilandirmasi() {
        let sink = MockSink::failing_every(2);
        assert!(sink.export_spans(&[sample_span(1)]).is_ok());
        assert!(sink.export_spans(&[sample_span(2)]).is_err());
        assert!(sink.export_spans(&[sample_span(3)]).is_ok());
        // Hatalı çağrıda kayıt tutulmaz (3 çağrıdan 2'si toplandı).
        assert_eq!(sink.span_count(), 2);
        // Sayaç TÜM çağrıları sayar (başarılı + hatalı).
        assert_eq!(sink.export_calls(), 3);
    }

    #[test]
    fn kapili_mock_birakilana_kadar_bekler() {
        let sink = GateSink::locked();
        let clone = sink.clone();
        let handle = std::thread::spawn(move || clone.export_spans(&[sample_span(9)]));
        // Kapı kapalı: thread bekler (kısa bekleme sonrası hâlâ yok).
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert_eq!(sink.inner().span_count(), 0);

        sink.release();
        handle
            .join()
            .expect("thread paniklemez")
            .expect("export başarılı");
        assert_eq!(sink.inner().span_count(), 1);
    }

    #[test]
    fn kara_delik_her_seyi_yutar() {
        let sink = BlackholeSink;
        assert!(sink.export_spans(&[sample_span(1)]).is_ok());
        assert!(sink.export_metrics(&[]).is_ok());
    }
}
