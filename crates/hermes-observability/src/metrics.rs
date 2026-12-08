//! İsimli metrikler: monotonik sayaçlar ve latency histogram fasadı.
//!
//! Tasarım hedefleri (PLAN.md §13: p50/p95/p99 raporla, yalnız ortalamayı
//! değil; §18: gözlemlenebilirlik ilk sürümün parçası):
//!
//! - **Dep'siz:** histogram, sabit kapasiteli bir ring buffer üzerinde
//!   nearest-rank yüzde dilimleri hesaplar; hiçbir harici crate gerektirmez.
//! - **İsimli ve global:** [`Registry`] isimden tek örneği (`Arc`) döner;
//!   [`Registry::global()`] sürec ömrü boyunca tek kayıt defteri tutar
//!   (`OnceLock`), böylece workspace'teki her crate aynı sayaçlara yazar.
//! - **Snapshot:** [`Registry::snapshot`] `/` [`snapshot`] tüm metrikleri
//!   deterministik sıralı (`BTreeMap`) bir `serde_json::Value` olarak üretir;
//!   dashboard/tarayıcı hedefi olan uç noktaların ham veri kaynağıdır.
//!
//! Anlamsal not: histogram'ın `count`/`sum` alanları *tüm* gözlem ömrünü sayar;
//! p50/p95/p99 ise yalnız ring buffer'daki son `RING_CAPACITY` gözlem
//! penceresinden hesaplanır (uzun ömürlü süreçlerde eski dağılımı unutmak
//! istenir).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{Map, Value, json};

/// Percentile penceresi: histogram yalnız son bu kadar gözlemi tutar.
const RING_CAPACITY: usize = 4096;

/// Monotonik sayaç: `record(amount)` toplamı artırır, `get()` anlık değeri
/// döner. [`AtomicU64`] tabanlıdır; kilit gerektirmez.
#[derive(Debug)]
pub struct Counter {
    name: String,
    value: AtomicU64,
}

impl Counter {
    pub(crate) fn new(name: String) -> Self {
        Self {
            name,
            value: AtomicU64::new(0),
        }
    }

    /// Sayaç adı (registry anahtarı).
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Sayaç toplamını `amount` kadar artırır.
    pub fn record(&self, amount: u64) {
        self.value.fetch_add(amount, Ordering::Relaxed);
    }

    /// Anlık toplam.
    #[must_use]
    pub fn get(&self) -> u64 {
        self.value.load(Ordering::Relaxed)
    }
}

/// Histogram fasadı: `record(ms)` gözlem ekler, `percentiles()` p50/p95/p99
/// döner.
///
/// İçeride tek bir [`Mutex`] vardır; kilit yalnız `record` pencere yazımı ve
/// percentile okuması sırasında tutulur. Tok poisoned olsa bile veri kurtarılır
/// (`into_inner`) — metrik kaybı, ölçüm hattını düşürmekten iyidir.
#[derive(Debug)]
pub struct Histogram {
    name: String,
    inner: Mutex<HistogramInner>,
}

#[derive(Debug, Default)]
struct HistogramInner {
    /// Sabit kapasiteli pencere; dolunca en eski gözlem üzerine yazılır.
    ring: Vec<f64>,
    /// Sıradaki yazım konumu.
    cursor: usize,
    /// Penceredeki geçerli gözlem sayısı (≤ [`RING_CAPACITY`]).
    filled: usize,
    /// Toplam gözlem sayısı (pencere dışındakiler dahil).
    total_count: u64,
    /// Toplam gözlem toplamı (ms).
    total_sum: f64,
}

impl Histogram {
    pub(crate) fn new(name: String) -> Self {
        Self {
            name,
            inner: Mutex::new(HistogramInner::default()),
        }
    }

    /// Histogram adı (registry anahtarı).
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Milisaniye cinsinden bir gözlem ekler. `NaN`/negatif değerler yok sayılır
    /// (deterministik pencere sözleşmesi).
    pub fn record(&self, ms: f64) {
        if !ms.is_finite() || ms < 0.0 {
            return;
        }
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.total_count += 1;
        inner.total_sum += ms;
        if inner.ring.len() < RING_CAPACITY {
            inner.ring.push(ms);
        } else {
            let cursor = inner.cursor;
            inner.ring[cursor] = ms;
        }
        inner.cursor = (inner.cursor + 1) % RING_CAPACITY;
        inner.filled = inner.ring.len();
    }

    /// Anlık özet: toplam sayı/toplam ve pencere tabanlı p50/p95/p99.
    #[must_use]
    pub fn percentiles(&self) -> Percentiles {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut window = inner.ring.clone();
        window.sort_by(f64::total_cmp);
        Percentiles {
            count: inner.total_count,
            sum: inner.total_sum,
            p50: nearest_rank(&window, 0.50),
            p95: nearest_rank(&window, 0.95),
            p99: nearest_rank(&window, 0.99),
        }
    }
}

/// Bir histogramın anlık özeti.
///
/// `count`/`sum` histogramın doğduğu andan itibarenki tüm gözlemleri sayar;
/// `p50`/`p95`/`p99` yalnız ring penceresinden hesaplanır (bkz. modül belgesi).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Percentiles {
    /// Toplam gözlem sayısı.
    pub count: u64,
    /// Toplam gözlem toplamı (ms).
    pub sum: f64,
    /// p50 (medyan); pencere boşsa `None`.
    pub p50: Option<f64>,
    /// p95; pencere boşsa `None`.
    pub p95: Option<f64>,
    /// p99; pencere boşsa `None`.
    pub p99: Option<f64>,
}

/// Nearest-rank yüzde dilimi: sıralı örneklemde `ceil(q * n)`. indeks.
/// (`PLAN.md §13` protokolü bu yöntemi referans alır; boş örneklem `None`.)
fn nearest_rank(sorted: &[f64], quantile: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = ((quantile * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len());
    Some(sorted[rank - 1])
}

/// İsimli metrik kayıt defteri: aynı isim daima aynı örneği döner.
///
/// Haritalar `BTreeMap` olduğundan [`Registry::snapshot`] çıktısı deterministik
/// sıralıdır (kararlı dashboard/tartışma çıktıları için).
#[derive(Debug, Default)]
pub struct Registry {
    counters: Mutex<BTreeMap<String, Arc<Counter>>>,
    histograms: Mutex<BTreeMap<String, Arc<Histogram>>>,
}

impl Registry {
    /// Boş kayıt defteri.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// `name` için sayaç örneği; ilk çağrı oluşturur, sonrakiler aynı `Arc`'ı döner.
    pub fn counter(&self, name: impl Into<String>) -> Arc<Counter> {
        let name = name.into();
        let mut counters = self.counters.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(existing) = counters.get(&name) {
            return existing.clone();
        }
        let counter = Arc::new(Counter::new(name.clone()));
        counters.insert(name, counter.clone());
        counter
    }

    /// `name` için histogram örneği; ilk çağrı oluşturur, sonrakiler aynı `Arc`'ı döner.
    pub fn histogram(&self, name: impl Into<String>) -> Arc<Histogram> {
        let name = name.into();
        let mut histograms = self.histograms.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(existing) = histograms.get(&name) {
            return existing.clone();
        }
        let histogram = Arc::new(Histogram::new(name.clone()));
        histograms.insert(name, histogram.clone());
        histogram
    }

    /// Bütün metriklerin JSON anlık görüntüsü:
    ///
    /// ```json
    /// {"counters":{"a.b": 3},"histograms":{"c.d":{"count":2,"p50":1.0,...}}}
    /// ```
    #[must_use]
    pub fn snapshot(&self) -> Value {
        let counters_map = self.counters.lock().unwrap_or_else(|p| p.into_inner());
        let mut counters = Map::new();
        for (name, counter) in counters_map.iter() {
            counters.insert(name.clone(), Value::from(counter.get()));
        }
        let histograms_map = self.histograms.lock().unwrap_or_else(|p| p.into_inner());
        let mut histograms = Map::new();
        for (name, histogram) in histograms_map.iter() {
            let percentiles = histogram.percentiles();
            histograms.insert(
                name.clone(),
                json!({
                    "count": percentiles.count,
                    "sum_ms": percentiles.sum,
                    "p50_ms": percentiles.p50,
                    "p95_ms": percentiles.p95,
                    "p99_ms": percentiles.p99,
                }),
            );
        }
        json!({
            "counters": counters,
            "histograms": histograms,
        })
    }

    /// Süreç ömrü boyunca tek global kayıt defteri (`OnceLock`).
    pub fn global() -> &'static Registry {
        static GLOBAL: OnceLock<Registry> = OnceLock::new();
        GLOBAL.get_or_init(Registry::new)
    }

    /// Dışa aktarıcılar (OTLP vb.) için metrik kayıtlarını deterministik
    /// sırayla döner: önce sayaçlar, sonra histogramlar; her ikisi de
    /// alfabetik (registry `BTreeMap` düzeni).
    ///
    /// Anlamsal not: `count`/`sum` tüm ömrü, percentile'lar ring
    /// penceresini yansıtır — [`crate::otlp`] eşleme kararında açıkça
    /// belgelendiği üzere Summary'e kümülatif alanlarla taşınır.
    #[must_use]
    pub fn export_records(&self) -> Vec<crate::otlp::MetricRecord> {
        let mut records = Vec::new();
        let counters = self.counters.lock().unwrap_or_else(|p| p.into_inner());
        for (name, counter) in counters.iter() {
            records.push(crate::otlp::MetricRecord::Counter {
                name: name.clone(),
                value: counter.get(),
            });
        }
        drop(counters);
        let histograms = self.histograms.lock().unwrap_or_else(|p| p.into_inner());
        for (name, histogram) in histograms.iter() {
            records.push(crate::otlp::MetricRecord::Histogram {
                name: name.clone(),
                percentiles: histogram.percentiles(),
            });
        }
        records
    }
}

/// Global registry'den isimli sayaç ([`Registry::counter`] kısayolu).
pub fn counter(name: impl Into<String>) -> Arc<Counter> {
    Registry::global().counter(name)
}

/// Global registry'den isimli histogram ([`Registry::histogram`] kısayolu).
pub fn histogram(name: impl Into<String>) -> Arc<Histogram> {
    Registry::global().histogram(name)
}

/// Global registry'nin JSON anlık görüntüsü ([`Registry::snapshot`] kısayolu).
#[must_use]
pub fn snapshot() -> Value {
    Registry::global().snapshot()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn counter_artar_ve_adini_korur() {
        let counter = Counter::new("demo.toplam".to_owned());
        assert_eq!(counter.get(), 0);
        counter.record(3);
        counter.record(4);
        assert_eq!(counter.get(), 7);
        assert_eq!(counter.name(), "demo.toplam");
    }

    #[test]
    fn histogram_yuzdeleri_deterministik() {
        let histogram = Histogram::new("demo.latency_ms".to_owned());
        // 1..=100 ms: nearest-rank p50=50, p95=95, p99=99; toplam 5050.
        for ms in 1..=100_u32 {
            histogram.record(f64::from(ms));
        }
        let p = histogram.percentiles();
        assert_eq!(p.count, 100);
        assert!((p.sum - 5050.0).abs() < f64::EPSILON, "sum={}", p.sum);
        assert_eq!(p.p50, Some(50.0));
        assert_eq!(p.p95, Some(95.0));
        assert_eq!(p.p99, Some(99.0));

        // Tek gözlem: her percentile aynı değer.
        let tek = Histogram::new("demo.tek".to_owned());
        tek.record(7.5);
        let p = tek.percentiles();
        assert_eq!(p.p50, Some(7.5));
        assert_eq!(p.p95, Some(7.5));
        assert_eq!(p.p99, Some(7.5));

        // Boş histogram: percentile yok.
        let bos = Histogram::new("demo.bos".to_owned());
        assert_eq!(
            bos.percentiles(),
            Percentiles {
                count: 0,
                sum: 0.0,
                p50: None,
                p95: None,
                p99: None,
            }
        );
    }

    #[test]
    fn ring_buffer_eski_gozlemi_dusurur_pencereyi_korur() {
        let histogram = Histogram::new("demo.ring".to_owned());
        // İlk gözlem 0.0; ardından pencereyi dolduracak kadar 1.0 gelir.
        histogram.record(0.0);
        for _ in 0..RING_CAPACITY {
            histogram.record(1.0);
        }
        let p = histogram.percentiles();
        assert_eq!(p.count, u64::try_from(RING_CAPACITY).unwrap() + 1);
        // 0.0 pencereden düştü: medyan artık 1.0 (1.0 pencerenin tamamı).
        assert_eq!(p.p50, Some(1.0));
        // Negatif/NaN gözlemler pencereye girmez.
        histogram.record(-1.0);
        histogram.record(f64::NAN);
        assert_eq!(
            histogram.percentiles().count,
            u64::try_from(RING_CAPACITY).unwrap() + 1
        );
    }

    #[test]
    fn registry_ayni_isim_ayni_ornek() {
        let registry = Registry::new();
        let first = registry.counter("isim");
        let second = registry.counter("isim");
        assert!(Arc::ptr_eq(&first, &second));

        let hist_first = registry.histogram("isim");
        let hist_second = registry.histogram("isim");
        assert!(Arc::ptr_eq(&hist_first, &hist_second));
        // Sayacı ve histogramı farklı ad alanları taşır: isim çakışmasında
        // birbirini ezmezler.
        registry.counter("ad").record(1);
        registry.histogram("ad").record(2.0);
        assert_eq!(registry.counter("ad").get(), 1);
        assert_eq!(registry.histogram("ad").percentiles().count, 1);
    }

    #[test]
    fn snapshot_json_yapisindadir() {
        let registry = Registry::new();
        registry.counter("tasks.completed").record(3);
        let hist = registry.histogram("tool.dispatch_ms");
        hist.record(10.0);
        hist.record(20.0);

        let snap = registry.snapshot();
        assert_eq!(snap["counters"]["tasks.completed"], json!(3));
        let tool = &snap["histograms"]["tool.dispatch_ms"];
        assert_eq!(tool["count"], json!(2));
        assert_eq!(tool["p50_ms"], json!(10.0));
        assert_eq!(tool["p95_ms"], json!(20.0));
        assert_eq!(tool["p99_ms"], json!(20.0));
        // Boş bir percentile alanı `null` olarak taşınır (dashboard sözleşmesi).
        assert_eq!(
            snap["histograms"]["tool.dispatch_ms"]["sum_ms"],
            json!(30.0)
        );
    }

    #[test]
    fn global_registry_tek_ve_snapshot_kisayolu_calisir() {
        let global = Registry::global();
        assert!(std::ptr::eq(global, Registry::global()));

        let counter = crate::counter("global.test");
        counter.record(9);
        let snap = crate::snapshot();
        assert_eq!(snap["counters"]["global.test"], json!(9));

        let hist = crate::histogram("global.test_ms");
        hist.record(4.0);
        let snap = crate::snapshot();
        assert_eq!(snap["histograms"]["global.test_ms"]["p50_ms"], json!(4.0));
    }

    #[test]
    fn export_records_deterministik_sirayla_donur() {
        let registry = Registry::new();
        registry.counter("zeta.toplam").record(7);
        registry.counter("alfa.toplam").record(3);
        let hist = registry.histogram("m.latency_ms");
        hist.record(10.0);
        hist.record(30.0);
        hist.record(20.0);

        let records = registry.export_records();
        // Önce sayaçlar (alfabetik), sonra histogramlar.
        assert_eq!(records.len(), 3);
        assert_eq!(records[0].name(), "alfa.toplam");
        assert_eq!(records[1].name(), "zeta.toplam");
        assert_eq!(records[2].name(), "m.latency_ms");
        match &records[1] {
            crate::otlp::MetricRecord::Counter { value, .. } => assert_eq!(*value, 7),
            other => panic!("Counter bekleniyordu: {other:?}"),
        }
        match &records[2] {
            crate::otlp::MetricRecord::Histogram { percentiles, .. } => {
                assert_eq!(percentiles.count, 3);
                assert_eq!(percentiles.p50, Some(20.0));
                assert_eq!(percentiles.p95, Some(30.0));
                assert_eq!(percentiles.p99, Some(30.0));
            }
            other => panic!("Histogram bekleniyordu: {other:?}"),
        }
        // JSON snapshot davranışı korunur (geriye uyum).
        let snap = registry.snapshot();
        assert_eq!(snap["counters"]["alfa.toplam"], json!(3));
        assert_eq!(snap["histograms"]["m.latency_ms"]["count"], json!(3));
    }
}
