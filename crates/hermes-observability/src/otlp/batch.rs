//! Batch exporter: sınırlı kuyruk + arka plan işçi thread'i.
//!
//! # Garantiler
//!
//! - **Sıra:** kuyruğa giren kayıtlar, aynı sinyal içinde girme sırasıyla
//!   sink'e iletilir (tek işçi, sıralı tüketim).
//! - **Flush:** [`BatchExporter::try_flush`] çağrısından *önce kabul
//!   edilen* tüm kayıtlar, döndüğü anda sink'e **teslim edilmiş**
//!   durumdadır (sink'de kalıcılık sink'in sorumluluğudur; export hatası
//!   [`BatchExporter::export_failures`] sayacına işlenir ve akış
//!   bozulmaz). Süre dolarsa `Err(Timeout)` döner — kayıtlar kaybolmaz,
//!   işçi çalışmayı sürdürür.
//! - **Shutdown:** [`BatchExporter::shutdown`] önce kuyruğu boşaltmaya
//!   çalışır (flush sondajı), sonra işçi bitene kadar bekler. Dönüşte
//!   kuyrukta birikmiş kayıt kalmamıştır. Kapatma sonrası yazımlar
//!   [`PushError::ShuttingDown`] ile reddedilir. Sözleşmedeki yarış:
//!   kapatma bayrağı ile son yazım arasındaki mikro pencerede giren
//!   kayıt, işçinin son boşaltma turunda ya export edilir ya (kuyruk
//!   doluysa) drop sayacına yazılır.
//! - **Taşma:** [`OverflowPolicy::DropNew`] (varsayılan) sıcak yolu hiç
//!   bloklamaz — dolu kuyrukta yeni kayıt düşer ve
//!   [`BatchExporter::dropped`] artar. [`OverflowPolicy::Block`] üreticiyi
//!   yer açılana kadar bekletir (kapasite ≥ 1 + sürekli tüketen işçi →
//!   ilerleme garantisi).
//! - **Drop ile örtülü kapanış:** `BatchExporter` açıkça kapatılmadan
//!   düşürülürse gönderen ucu kopar; işçi kalan kuyruğu boşaltıp kendisi
//!   biter (best-effort son gönderim; garanti isteyen akış `shutdown`
//!   çağırmalıdır).
//! - **İzolasyon:** global provider yok, exporter başına tek işçi
//!   thread'i; her test kendi örneğini kurup kapatır.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::otlp::config::{BatchConfig, OverflowPolicy};
use crate::otlp::record::{MetricRecord, SpanRecord};
use crate::otlp::sink::{MetricSink, PushError, SpanQueue, SpanSink};

/// İşçiye taşınan öğe: kayıt ya da flush sondajı.
enum BatchItem {
    /// Bir span kaydı.
    Span(SpanRecord),
    /// Bir metrik kaydı.
    Metric(MetricRecord),
    /// Flush işareti: bu işaretten önceki TÜM kayıtlar export edildikten
    /// sonra onay kanalına yazılır.
    Flush(std::sync::mpsc::Sender<()>),
}

/// İşçi ve üreticilerin paylaştığı sayaçlar/bayraklar/politika.
#[derive(Debug)]
struct Shared {
    stopping: AtomicBool,
    dropped: AtomicU64,
    export_failures: AtomicU64,
    overflow: OverflowPolicy,
}

impl Shared {
    /// Yeni paylaşılan durum.
    fn new(overflow: OverflowPolicy) -> Self {
        Self {
            stopping: AtomicBool::new(false),
            dropped: AtomicU64::new(0),
            export_failures: AtomicU64::new(0),
            overflow,
        }
    }

    /// Taşma politikası.
    fn overflow_policy(&self) -> OverflowPolicy {
        self.overflow
    }
}

/// Flush bekleme hataları.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FlushError {
    /// Süre, bekleyen kayıtların sink'e teslimine yetmedi (ya da DropNew
    /// kuyrukta flush işareti taşıma nedeniyle yer alamadı).
    #[error("flush süresi doldu; kuyruk hâlâ boşaltılıyor")]
    Timeout,
    /// Kuyruk kapalıdır (shutdown sonrası flush).
    #[error("telemetri kuyruğu kapandı")]
    ShuttingDown,
}

/// Kuyruk kurulum hataları.
#[derive(Debug, thiserror::Error)]
#[error("telemetri işçi thread'i başlatılamadı: {0}")]
pub struct SpawnError(String);

/// Batch exporter: [`SpanRecord`]/[`MetricRecord`] akışını toplayıp
/// arka planda sink'lere yollar.
///
/// Çok üreticili erişim `Mutex`'le korunur ([`SyncSender`] `Sync`
/// değildir); kilit yalnız `try_send`/`send` süresince tutulur.
#[derive(Debug)]
pub struct BatchExporter {
    sender: Mutex<Option<SyncSender<BatchItem>>>,
    shared: Arc<Shared>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl BatchExporter {
    /// Yeni exporter kurar ve işçi thread'ini başlatır.
    ///
    /// # Hatalar
    /// [`SpawnError`] — işçi thread spawn edilemezse (kaynak tükenmesi).
    pub fn new(
        config: BatchConfig,
        span_sink: Arc<dyn SpanSink>,
        metric_sink: Arc<dyn MetricSink>,
    ) -> Result<Self, SpawnError> {
        let (tx, rx) = std::sync::mpsc::sync_channel::<BatchItem>(config.capacity);
        let shared = Arc::new(Shared::new(config.overflow));
        let worker_shared = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name("hermes-otlp-batch".to_owned())
            .spawn(move || {
                run_worker(rx, span_sink, metric_sink, worker_shared, config);
            })
            .map_err(|err| SpawnError(err.to_string()))?;
        Ok(Self {
            sender: Mutex::new(Some(tx)),
            shared,
            worker: Mutex::new(Some(handle)),
        })
    }

    /// Bir span kaydını kuyruğa yazar.
    ///
    /// # Hatalar
    /// [`PushError::ShuttingDown`] — kuyruk kapandı. `Block` politikasında
    /// dolu kuyruk bekleme demektir (hata değildir).
    pub fn push_span(&self, record: SpanRecord) -> Result<(), PushError> {
        self.push(BatchItem::Span(record))
    }

    /// Bir metrik kaydını kuyruğa yazar.
    ///
    /// # Hatalar
    /// [`PushError::ShuttingDown`] — kuyruk kapandı.
    pub fn push_metric(&self, record: MetricRecord) -> Result<(), PushError> {
        self.push(BatchItem::Metric(record))
    }

    fn push(&self, item: BatchItem) -> Result<(), PushError> {
        let guard = self.sender.lock().unwrap_or_else(|p| p.into_inner());
        let Some(sender) = guard.as_ref() else {
            return Err(PushError::ShuttingDown);
        };
        match self.shared.overflow_policy() {
            OverflowPolicy::DropNew => {
                if sender.try_send(item).is_err() {
                    // Dolu kuyruk ya da kopmuş işçi: kayıt düşer, sayaç artar.
                    self.shared.dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
            OverflowPolicy::Block => {
                // İşçi sürekli tüketir; kuyruk doluyken burada bekler.
                if sender.send(item).is_err() {
                    self.shared.dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        Ok(())
    }

    /// Bu ana kadar düşen kayıt sayısı (taşma + kopuk kuyruğa yazım).
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.shared.dropped.load(Ordering::Relaxed)
    }

    /// Sink'e teslimi başarısız olan export çağrısı sayısı.
    #[must_use]
    pub fn export_failures(&self) -> u64 {
        self.shared.export_failures.load(Ordering::Relaxed)
    }

    /// Bu ana kadar kabul edilen tüm kayıtların sink'e teslim edilmesini
    /// bekler (kayıt kaybetmeyen akışların kapanış/ölçüm noktası).
    ///
    /// # Hatalar
    /// [`FlushError::Timeout`] — süre doldu (kayıtlar kaybolmaz, işçi
    /// devam eder); [`FlushError::ShuttingDown`] — kuyruk kapandı.
    ///
    /// Detay: flush işareti idari yoldur; [`OverflowPolicy::DropNew`]
    /// modunda dolu kuyruk işareti düşürmesin diye süre bitene dek kısa
    /// aralıklarla yeniden denenir (sıcak yazım yolu etkilenmez — kilit
    /// yalnız `try_send` anında tutulur). [`OverflowPolicy::Block`] modunda
    /// işaret, yer açılana kadar bekleyerek gönderilir.
    pub fn try_flush(&self, timeout: Duration) -> Result<(), FlushError> {
        let (ack_tx, ack_rx) = std::sync::mpsc::channel::<()>();
        let sender = {
            let guard = self.sender.lock().unwrap_or_else(|p| p.into_inner());
            guard.as_ref().cloned()
        };
        let Some(sender) = sender else {
            return Err(FlushError::ShuttingDown);
        };
        let deadline = Instant::now() + timeout;
        let mut marker = BatchItem::Flush(ack_tx);
        match self.shared.overflow_policy() {
            OverflowPolicy::DropNew => loop {
                if Instant::now() >= deadline {
                    return Err(FlushError::Timeout);
                }
                match sender.try_send(marker) {
                    Ok(()) => break,
                    // Dolu kuyruk: işareti geri al, kısa bekle, yeniden dene.
                    Err(std::sync::mpsc::TrySendError::Full(item)) => {
                        marker = item;
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                        return Err(FlushError::ShuttingDown);
                    }
                }
            },
            OverflowPolicy::Block => {
                if sender.send(marker).is_err() {
                    return Err(FlushError::ShuttingDown);
                }
            }
        }
        match ack_rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(()) => Ok(()),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(FlushError::Timeout),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(FlushError::ShuttingDown),
        }
    }

    /// [`BatchExporter::try_flush`] ile aynı davranış (okunaklı ad).
    ///
    /// # Hatalar
    /// [`FlushError`] — süre dolarsa ya da kuyruk kapandıysa.
    pub fn flush(&self, timeout: Duration) -> Result<(), FlushError> {
        self.try_flush(timeout)
    }

    /// Kuyruğu boşaltıp işçi thread'ini durdurur; `true` → zamanında
    /// katıldı. Kapatma sonrası yazımlar reddedilir.
    ///
    /// Sıra: stop bayrağı → best-effort flush (verilebilen sürede) →
    /// işçi katılımı. İşçi, stop bayrağını gördükten sonra kuyruğu
    /// sonuna kadar tüketip çıkar; süre dolarsa `false` döner ve işçi
    /// kendi başına (kuyruğu boşalttıktan sonra) bitmeye devam eder.
    #[must_use]
    pub fn shutdown(&self, timeout: Duration) -> bool {
        self.shared.stopping.store(true, Ordering::SeqCst);
        // Best-effort sondaj: kuyruk doluysa (DropNew) işaret düşebilir;
        // işçi yine de bayrak + boş kuyruk koşuluyla çıkar.
        let _ = self.try_flush(timeout);
        let handle = self.worker.lock().unwrap_or_else(|p| p.into_inner()).take();
        // Gönderen ucunu bırak: bekleyen (Block) üreticiler uyanır.
        *self.sender.lock().unwrap_or_else(|p| p.into_inner()) = None;
        let Some(handle) = handle else {
            return true;
        };
        let deadline = Instant::now() + timeout;
        while !handle.is_finished() {
            if Instant::now() >= deadline {
                // Zaman doldu: işçi kendi başına (kuyruk boşalınca) biter.
                return false;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        handle.join().is_ok()
    }
}

impl SpanQueue for BatchExporter {
    fn push_span(&self, record: SpanRecord) -> Result<(), PushError> {
        BatchExporter::push_span(self, record)
    }
}

impl Drop for BatchExporter {
    fn drop(&mut self) {
        // Gönderen ucu bırak: işçi kalanı boşaltıp kendisi biter
        // (join beklemeyiz — Drop engellenemez; garanti isteyen akış
        // shutdown çağırmalıdır).
        *self.sender.get_mut().unwrap_or_else(|p| p.into_inner()) = None;
    }
}

/// Export batch'ini sink'e iletir; hatayı sayaca yazar.
fn dispatch_spans(sink: &dyn SpanSink, pending: &mut Vec<SpanRecord>, shared: &Shared) {
    if pending.is_empty() {
        return;
    }
    let batch = std::mem::take(pending);
    if let Err(err) = sink.export_spans(&batch) {
        shared.export_failures.fetch_add(1, Ordering::Relaxed);
        tracing::warn!(
            error = %err,
            count = batch.len(),
            "OTLP span export başarısız; batch düşürüldü (fail-safe)"
        );
    }
}

/// Metrik batch'ini sink'e iletir; hatayı sayaca yazar.
fn dispatch_metrics(sink: &dyn MetricSink, pending: &mut Vec<MetricRecord>, shared: &Shared) {
    if pending.is_empty() {
        return;
    }
    let batch = std::mem::take(pending);
    if let Err(err) = sink.export_metrics(&batch) {
        shared.export_failures.fetch_add(1, Ordering::Relaxed);
        tracing::warn!(
            error = %err,
            count = batch.len(),
            "OTLP metrik export başarısız; batch düşürüldü (fail-safe)"
        );
    }
}

/// Her iki pending listesini kendi sink'ine gönderir.
fn dispatch_both(
    span_sink: &dyn SpanSink,
    pending_spans: &mut Vec<SpanRecord>,
    metric_sink: &dyn MetricSink,
    pending_metrics: &mut Vec<MetricRecord>,
    shared: &Shared,
) {
    dispatch_spans(span_sink, pending_spans, shared);
    dispatch_metrics(metric_sink, pending_metrics, shared);
}

/// Kuyruk boşalana kadar engellemesiz tüketir (kapanış/kopuş sondajı).
fn drain_until_empty(
    rx: &Receiver<BatchItem>,
    pending_spans: &mut Vec<SpanRecord>,
    pending_metrics: &mut Vec<MetricRecord>,
    span_sink: &dyn SpanSink,
    metric_sink: &dyn MetricSink,
    shared: &Shared,
) {
    loop {
        match rx.try_recv() {
            Ok(BatchItem::Span(record)) => pending_spans.push(record),
            Ok(BatchItem::Metric(record)) => pending_metrics.push(record),
            Ok(BatchItem::Flush(ack)) => {
                dispatch_both(
                    span_sink,
                    pending_spans,
                    metric_sink,
                    pending_metrics,
                    shared,
                );
                let _ = ack.send(());
            }
            Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => return,
        }
    }
}

/// İşçi döngüsü: kayıtları toplar; batch hedefi / aralık / flush / stop
/// tetikleyicileriyle sink'lere yollar.
fn run_worker(
    rx: Receiver<BatchItem>,
    span_sink: Arc<dyn SpanSink>,
    metric_sink: Arc<dyn MetricSink>,
    shared: Arc<Shared>,
    config: BatchConfig,
) {
    let mut pending_spans: Vec<SpanRecord> = Vec::new();
    let mut pending_metrics: Vec<MetricRecord> = Vec::new();
    let mut last_dispatch = Instant::now();

    loop {
        match rx.recv_timeout(config.interval) {
            Ok(BatchItem::Span(record)) => pending_spans.push(record),
            Ok(BatchItem::Metric(record)) => pending_metrics.push(record),
            Ok(BatchItem::Flush(ack)) => {
                dispatch_both(
                    &*span_sink,
                    &mut pending_spans,
                    &*metric_sink,
                    &mut pending_metrics,
                    &shared,
                );
                last_dispatch = Instant::now();
                let _ = ack.send(());
            }
            Err(RecvTimeoutError::Timeout) => {
                if shared.stopping.load(Ordering::SeqCst) {
                    // Kapanış: kuyruğu sonuna kadar tüket, hepsini gönder, çık.
                    drain_until_empty(
                        &rx,
                        &mut pending_spans,
                        &mut pending_metrics,
                        &*span_sink,
                        &*metric_sink,
                        &shared,
                    );
                    dispatch_both(
                        &*span_sink,
                        &mut pending_spans,
                        &*metric_sink,
                        &mut pending_metrics,
                        &shared,
                    );
                    return;
                }
                dispatch_both(
                    &*span_sink,
                    &mut pending_spans,
                    &*metric_sink,
                    &mut pending_metrics,
                    &shared,
                );
                last_dispatch = Instant::now();
            }
            Err(RecvTimeoutError::Disconnected) => {
                // Üreticiler bitti (Drop/shutdown): kalanı boşalt, çık.
                drain_until_empty(
                    &rx,
                    &mut pending_spans,
                    &mut pending_metrics,
                    &*span_sink,
                    &*metric_sink,
                    &shared,
                );
                dispatch_both(
                    &*span_sink,
                    &mut pending_spans,
                    &*metric_sink,
                    &mut pending_metrics,
                    &shared,
                );
                return;
            }
        }

        // Yüksek akışta aralığı beklemeden hedef boyutta gönder.
        if pending_spans.len() >= config.max_records
            || pending_metrics.len() >= config.max_records
            || last_dispatch.elapsed() >= config.interval
        {
            dispatch_both(
                &*span_sink,
                &mut pending_spans,
                &*metric_sink,
                &mut pending_metrics,
                &shared,
            );
            last_dispatch = Instant::now();
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::sync::Arc;
    use std::time::Duration;

    use super::*;
    use crate::otlp::mock::{GateSink, MockSink};

    /// Küçük deterministik test yapılandırması: sık aralık, geniş batch.
    fn quick_config(capacity: usize, overflow: OverflowPolicy) -> BatchConfig {
        BatchConfig {
            capacity,
            max_records: 64,
            interval: Duration::from_millis(20),
            overflow,
        }
    }

    fn sample_span(id: u64) -> SpanRecord {
        SpanRecord {
            name: "tool.dispatch".to_owned(),
            span_id: id,
            parent_span_id: None,
            trace_id: 1,
            start_unix_nano: 0,
            end_unix_nano: 1,
            attributes: vec![],
            error: None,
        }
    }

    fn sample_metric(id: u64) -> MetricRecord {
        MetricRecord::Counter {
            name: format!("m{id}"),
            value: id,
        }
    }

    #[test]
    fn batch_sira_korumali_export() {
        let sink = Arc::new(MockSink::new());
        let exporter = BatchExporter::new(
            quick_config(16, OverflowPolicy::DropNew),
            sink.clone(),
            sink.clone(),
        )
        .expect("işçi başladı");
        for id in 0..5_u64 {
            exporter.push_span(sample_span(id)).expect("yazım");
            exporter.push_metric(sample_metric(id)).expect("yazım");
        }
        exporter.try_flush(Duration::from_secs(2)).expect("flush");
        assert_eq!(sink.span_count(), 5);
        assert_eq!(sink.metric_count(), 5);
        // Sıra: span id'leri girme sırasıyla.
        let spans = sink.spans();
        assert_eq!(spans[0].span_id, 0);
        assert_eq!(spans[4].span_id, 4);
        assert_eq!(exporter.dropped(), 0);
        assert_eq!(exporter.export_failures(), 0);
        assert!(exporter.shutdown(Duration::from_secs(2)), "işçi katıldı");
    }

    #[test]
    fn flush_sure_doldugunda_hata_verir_kayit_kaybolmaz() {
        // Yavaş mock: export 150 ms sürer; 30 ms'lik flush bekleyemez.
        let sink = Arc::new(GateSink::locked());
        let exporter = BatchExporter::new(
            quick_config(16, OverflowPolicy::DropNew),
            sink.clone(),
            sink.clone(),
        )
        .expect("işçi başladı");
        exporter.push_span(sample_span(1)).expect("yazım");
        // Export kilitli: flush işareti arkada bekler → süre dolmalı.
        assert_eq!(
            exporter.try_flush(Duration::from_millis(30)),
            Err(FlushError::Timeout)
        );
        // Kayıt kaybolmadı: kapıyı aç, tekrar flush başarılı.
        sink.release();
        exporter.try_flush(Duration::from_secs(2)).expect("flush");
        assert_eq!(sink.inner().span_count(), 1);
        assert!(exporter.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn shutdown_artiklari_doker_ve_yazimi_reddeder() {
        let sink = Arc::new(MockSink::new());
        let exporter = BatchExporter::new(
            quick_config(16, OverflowPolicy::DropNew),
            sink.clone(),
            sink.clone(),
        )
        .expect("işçi başladı");
        for id in 0..3_u64 {
            exporter.push_span(sample_span(id)).expect("yazım");
        }
        assert!(exporter.shutdown(Duration::from_secs(2)));
        assert_eq!(sink.span_count(), 3, "kapanışta kalan her şey döküldü");
        // Kapatma sonrası yazım reddedilir.
        assert_eq!(
            exporter.push_span(sample_span(9)),
            Err(PushError::ShuttingDown)
        );
    }

    #[test]
    fn drop_politikasi_tasirmada_kayit_dusurur() {
        let sink = Arc::new(GateSink::locked());
        let exporter = BatchExporter::new(
            quick_config(2, OverflowPolicy::DropNew),
            sink.clone(),
            sink.clone(),
        )
        .expect("işçi başladı");
        // 1) İşçiyi export'ta bloke et: ilk kaydı kuyruktan alıp kapılı
        //    export'a girmesini bekle (aralık 20 ms ≪ bekleme).
        exporter.push_span(sample_span(1)).expect("yazım");
        std::thread::sleep(Duration::from_millis(300));
        // 2) Kuyruk boş ama işçi kilitli: 2 kayıt kuyruğu doldurur.
        exporter.push_span(sample_span(2)).expect("yazım");
        exporter.push_span(sample_span(3)).expect("yazım");
        // 3) Üçüncü yazım: kuyruk dolu → düşer.
        exporter
            .push_span(sample_span(4))
            .expect("yazım hata vermez");
        assert_eq!(exporter.dropped(), 1);

        sink.release();
        exporter.try_flush(Duration::from_secs(2)).expect("flush");
        assert_eq!(sink.inner().span_count(), 3, "1 export'ta, 2-3 kuyruktan");
        assert!(exporter.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn block_politikasi_yer_acilana_kadar_bekler() {
        let sink = Arc::new(GateSink::locked());
        let exporter = Arc::new(
            BatchExporter::new(
                quick_config(2, OverflowPolicy::Block),
                sink.clone(),
                sink.clone(),
            )
            .expect("işçi başladı"),
        );
        // İşçiyi export'ta bloke et, kuyruğu doldur.
        exporter.push_span(sample_span(1)).expect("yazım");
        std::thread::sleep(Duration::from_millis(300));
        exporter.push_span(sample_span(2)).expect("yazım");
        exporter.push_span(sample_span(3)).expect("yazım");

        // Dördüncü yazım ayrı thread'de: kuyruk dolu → yer açılana dek bekler.
        let pusher_exporter = Arc::clone(&exporter);
        let pusher = std::thread::spawn(move || pusher_exporter.push_span(sample_span(4)));
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(
            sink.inner().span_count(),
            0,
            "kapı kapalı: export + bekleyen yazım sürüyor"
        );

        sink.release();
        pusher.join().expect("thread").expect("yazım");
        exporter.try_flush(Duration::from_secs(2)).expect("flush");
        assert_eq!(sink.inner().span_count(), 4, "hiç kayıt düşmedi");
        assert_eq!(exporter.dropped(), 0);
        assert!(exporter.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn sink_hatasi_isciyi_durdurmaz() {
        // Her export hataya döner.
        let sink = Arc::new(MockSink::failing_every(1));
        let exporter = BatchExporter::new(
            quick_config(16, OverflowPolicy::DropNew),
            sink.clone(),
            sink.clone(),
        )
        .expect("işçi başladı");
        for id in 0..3_u64 {
            exporter.push_span(sample_span(id)).expect("yazım");
        }
        exporter.try_flush(Duration::from_secs(2)).expect("flush");
        assert!(exporter.export_failures() >= 1, "hata sayıldı");

        // İşçi yaşamaya devam eder: hatalı olmayan mock'a geçiş çalışır.
        let healthy = Arc::new(MockSink::new());
        // Not: sink değiştirilemez; burada mock'un iyileşmesi yerine yeni
        // exporter ile akışın sürdüğünü doğrulamak yeterli.
        let exporter2 = BatchExporter::new(
            quick_config(16, OverflowPolicy::DropNew),
            healthy.clone(),
            healthy.clone(),
        )
        .expect("ikinci işçi");
        exporter2.push_span(sample_span(7)).expect("yazım");
        exporter2.try_flush(Duration::from_secs(2)).expect("flush");
        assert_eq!(healthy.span_count(), 1);
        assert!(exporter.shutdown(Duration::from_secs(2)));
        assert!(exporter2.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn drop_ile_ortulu_kapanis_kalani_doker() {
        let sink = Arc::new(MockSink::new());
        let exporter = BatchExporter::new(
            quick_config(16, OverflowPolicy::DropNew),
            sink.clone(),
            sink.clone(),
        )
        .expect("işçi başladı");
        for id in 0..2_u64 {
            exporter.push_span(sample_span(id)).expect("yazım");
        }
        drop(exporter); // Sender kopar; işçi kalanı boşaltıp biter.
        let deadline = Instant::now() + Duration::from_secs(2);
        while sink.span_count() < 2 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(sink.span_count(), 2, "örtülü kapanışta kalan döküldü");
    }
}
