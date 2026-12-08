//! Export soyutlamaları: gerçek OTLP göndericileri ile test mock'ları
//! aynı arayüzün arkasında durur.
//!
//! Trait'ler nesne-güvenlidir (`Arc<dyn ...>` ile paylaşılır); hata
//! döndürmeleri netleştirilmiştir: export **başarısızlığı telin
//! sorumluluğudur** — [`crate::otlp::batch::BatchExporter`] hatayı sayar,
//! işçi thread'i yaşamaya devam eder (fail-safe).

use crate::otlp::record::{MetricRecord, SpanRecord};

/// Export hataları.
#[derive(Debug, thiserror::Error)]
pub enum SinkError {
    /// Ağ/transport katmanı hatası (endpoint erişilemez, HTTP 5xx…).
    #[error("OTLP transport hatası: {0}")]
    Transport(String),
    /// Kayıtlar tel formatına kodlanamadı (beklenmedik; protokol hatası).
    #[error("OTLP kodlama hatası: {0}")]
    Encode(String),
    /// Taşıyıcı zaten kapatıldı (export sonrası çağrı).
    #[error("OTLP taşıyıcı kapatıldı")]
    Shutdown,
}

/// Span tüketicisi: bir batch'i dışa aktarır.
pub trait SpanSink: Send + Sync {
    /// `spans` batch'ini dışa aktarır; boş batch no-op'tur.
    ///
    /// # Hatalar
    /// [`SinkError`] — işçi thread hatayı sayar ve devam eder.
    fn export_spans(&self, spans: &[SpanRecord]) -> Result<(), SinkError>;
}

/// Metrik tüketicisi: bir batch'i dışa aktarır.
pub trait MetricSink: Send + Sync {
    /// `metrics` batch'ini dışa aktarır; boş batch no-op'tur.
    ///
    /// # Hatalar
    /// [`SinkError`] — işçi thread hatayı sayar ve devam eder.
    fn export_metrics(&self, metrics: &[MetricRecord]) -> Result<(), SinkError>;
}

/// Span üretim yüzeyi: [`crate::otlp::layer::TraceLayer`] bu arayüzü
/// kullanır (somut [`crate::otlp::BatchExporter`] ya da test çiftleri).
pub trait SpanQueue: Send + Sync {
    /// Span kaydını kuyruğa yazar; kuyruk kapalıysa hata döner.
    ///
    /// # Hatalar
    /// [`PushError::ShuttingDown`] — kapatılmış kuyruğa yazım.
    fn push_span(&self, record: SpanRecord) -> Result<(), PushError>;
}

/// Kuyruğa yazım hataları.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PushError {
    /// Kuyruk kapatıldı (shutdown sonrası yazım).
    #[error("telemetri kuyruğu kapatıldı")]
    ShuttingDown,
}
