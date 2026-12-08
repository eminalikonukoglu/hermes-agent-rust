//! OpenTelemetry OTLP dışa aktarım — Phase 4 gerçeklemesi (PLAN.md §15).
//!
//! # Mimari (iki katman)
//!
//! **Çekirdek taşıma modeli** (feature'dan bağımsız, her zaman derlenir):
//!
//! - [`record`] — taşıyıcı-nötr veri modeli: [`SpanRecord`] (kapanan bir
//!   `tracing` span'ının OTLP'ye taşınabilir özeti) ve [`MetricRecord`]
//!   (sayaç veya percentile özeti).
//! - [`config`] — env yapılandırması: [`OtlpConfig`] (endpoint, service
//!   name, resource öznitelikleri, örnekleme oranı) ve [`BatchConfig`]
//!   (kuyruk kapasitesi, batch hedefi, aralık, taşma politikası). Env
//!   okuması yapım zamanında tek sefer yapılır; OTel standart değişken
//!   adları kullanılır.
//! - [`sampling`] — oran tabanlı, span kimliğine göre deterministik
//!   örnekleme ([`Sampler`]).
//! - [`sink`] — [`SpanSink`] / [`MetricSink`] soyutlamaları: gerçek OTLP
//!   göndericileri ile test mock'ları aynı arayüzün arkasında durur.
//! - [`mock`] — offline test yardımcıları ([`MockSink`], [`GateSink`],
//!   [`BlackholeSink`]). Gerçek ağ yok.
//! - [`batch`] — [`BatchExporter`]: sınırlı kuyruk + arka plan işçi
//!   thread'i; flush/shutdown garantileri ve taşma politikası (drop/block).
//! - [`layer`] — [`TraceLayer`]: kapanan `tracing` span'larını
//!   [`SpanRecord`]'a çevirip kuyruğa yazar (tool dispatch / agent loop
//!   örnekleri için `tests/otlp_offline.rs`).
//!
//! **Gerçek OTLP taşırıcıları** (`#[cfg(feature = "otlp")]`, [`otel`]):
//!
//! - [`OtlpSpanSink`]: `SpanRecord → opentelemetry_sdk::trace::SpanData`
//!   dönüşümü + `opentelemetry_otlp::SpanExporter` (OTLP/HTTP, protobuf).
//! - [`OtlpMetricSink`]: `MetricRecord → OTLP protobuf`
//!   (`opentelemetry-proto` tipleri) + senkron HTTP POST.
//!
//! # Sürüm uyum karar notu
//!
//! `opentelemetry` ailesi **0.33.1** (Ekim 2026 itibarıyla güncel; hem
//! `opentelemetry` hem `opentelemetry-otlp` hem `opentelemetry-proto`
//! aynı günde aynı sürümle yayınlanır ve birbirine `^0.33.1` bağlanır)
//! crate-local `=` pin ile sabitlenmiştir. Kararlar:
//!
//! 1. **`=` pin:** OTel Rust ailesi minor sürümlerde kırıcı değişiklik
//!    yapar (0.27 → 0.28 metrics yeniden tasarımı gibi). Workspace köküne
//!    dokunmadan sürüm dağılmasını önlemenin tek yolu crate-local eşitlik
//!    pin'idir. `opentelemetry-otlp` zaten `opentelemetry`/`opentelemetry_sdk`/
//!    `opentelemetry-proto`'ya `^0.33.1` ister; `=` pin üçlüsünün
//!    birlikte kilitlenmesini garantiler.
//! 2. **Taşıma: OTLP/HTTP + protobuf + reqwest blocking istemci.**
//!    gRPC/tonic yolu tokio reaktörü gerektirir; bizim batch işçi
//!    thread'imiz düz `std::thread` olduğundan ve "global provider
//!    kurma" kısıtımız olduğundan, SDK'nın kendi dokümanının
//!    "senkron batch processor → reqwest-blocking-client" önerisini
//!    birebir uyguluyoruz. otel'in retry modülü de tokio yokken
//!    `std::thread::sleep`e düşer ve kendi testlerinde
//!    `futures_executor::block_on` ile düz thread'de çalıştırır —
//!    yani bu kombinasyon üst-supported yoldur.
//! 3. **İz tarafı `opentelemetry_otlp::SpanExporter` üzerinden:** SDK'nın
//!    `SpanData` yapısının alanları public'tir; `SpanRecord → SpanData`
//!    çevrimi yapıp exporter'ı doğrudan (global `SdkTracerProvider`
//!    KURMADAN) çağırırız. Böylece OTLP protobuf kodlaması, retry
//!    politikası ve timeout mantığı resmî gerçeklemeye kalır.
//! 4. **Metrik tarafı `opentelemetry-proto` üzerinden doğrudan protobuf:**
//!    SDK metrics veri modeli (`ResourceMetrics`, `Metric`, …) 0.33.1'de
//!    yalnız `pub(crate)` alanlarla tanımlıdır ve kütüphane dışından
//!    inşa edilemez; `SdkMeterProvider`+`ManualReader` dolambaçlı yolu ise
//!    kendi toplama durumunu ikinci kez tutmak demektir. Bu yüzden
//!    `ExportMetricsServiceRequest` protobuf mesajlarını doğrudan kurup
//!    `prost` ile kodlayıp tek bir HTTP POST ile gönderiyoruz. Tel formatı
//!    yine resmî OTLP/protobuf'dır; testlerde encode→decode turu ile
//!    offline doğrulanır. 0.33.1 üretilmiş tip yerleşimi (derlemeyle
//!    doğrulandı): servis zarfı `tonic::collector::metrics::v1`
//!    modülünde, veri tipleri `tonic::metrics::v1` altında
//!    (`NumberDataPoint.value` bir `number_data_point::Value::AsDouble`
//!    oneof'u; summary quantile tipinin adı `summary_data_point::
//!    ValueAtQuantile`; `common::v1::KeyValue` ek `key_strindex` alanı
//!    taşır — bu yüzden başlatıcılar `..Default::default()` kullanır).
//! 5. **`futures-executor` 0.3:** SDK exporter arayüzü `impl Future`
//!    döndürür; işçi thread'de beklemek için minimal bloklayıcı
//!    executor. (tokio rt eklemek istemedik: yalnız beklemek için
//!    gereksiz ağırlık.)
//!
//! # percentile ↔ OTLP eşleme kararı
//!
//! [`crate::metrics::Percentiles`] üç bileşenlidir: `count`/`sum` tüm
//! ömrü, `p50/p95/p99` yalnız ring penceresini sayar (PLAN §13).
//! OTLP'de bunun en sadık karşılığı **Summary** tipidir: `count`/`sum`
//! kümülatif alanlar, `quantile_values` ise quantile çiftleri taşır.
//! Sayaçlar ise kümülatif monotonik **Sum**'a çevrilir
//! (`AggregationTemporality::Cumulative`, `is_monotonic = true`).
//! Kavramsal karışım (pencere quantile + ömür count) modül belgesi ve
//! alan adlarıyla (`*_ms`) açıkça bildirilir; histogram bucket
//! uydurmaya girmeyiz (verimiz bucket'lı değildir).
//!
//! # Batch taşması kararı (drop vs block)
//!
//! Varsayılan **[`OverflowPolicy::DropNew`]**: gözlemlenebilirlik sıcak
//! yolu asla bloklamamalı; collector yavaşsa/erişilmezse veri düşer ve
//! [`BatchExporter::dropped`] sayacı artar (fail-safe). Kritik
//! akışlarda/testlerde [`OverflowPolicy::Block`] seçilebilir (kapasite
//! boşalana kadar üretici bekler). Her iki politikalar da testlidir.
//!
//! # Env sözleşmesi
//!
//! | Değişken | Anlam | Varsayılan |
//! | --- | --- | --- |
//! | `OTEL_EXPORTER_OTLP_ENDPOINT` | base endpoint; yolu yoksa `/v1/traces` `/v1/metrics` eklenir | (yok → taşıyıcı pasif) |
//! | `OTEL_SERVICE_NAME` | `service.name` resource özniteliği | `unknown_service` |
//! | `OTEL_RESOURCE_ATTRIBUTES` | `k=v,k=v` resource öznitelikleri | (yok) |
//! | `HERMES_OTLP_TRACES_SAMPLE_RATE` | 0.0–1.0 örnekleme oranı | `1.0` |
//! | `OTEL_TRACES_SAMPLER_ARG` | üstteki yoksa orana yedek | `1.0` |
//! | `HERMES_OTLP_BATCH_CAPACITY` | kuyruk kapasitesi | `1024` |
//! | `HERMES_OTLP_BATCH_MAX_RECORDS` | tek export hedef boyutu | `64` |
//! | `HERMES_OTLP_BATCH_INTERVAL_MS` | batch aralığı | `500` |
//! | `HERMES_OTLP_BATCH_OVERFLOW` | `drop` veya `block` | `drop` |
//!
//! Env okuması `unsafe` gerektirmez (yalnız `std::env::var`); saf
//! ayrıştırıcılar (`parse`) test edilir, `from_env` ince sarmalayıcıdır.
//!
//! # Feature kapalıyken stub sözleşmesi
//!
//! Feature kapalıyken yukarıdaki çekirdek model tam işlevseldir (mock
//! sink'lerle uçtan uca offline akış çalışır — bkz. `tests/otlp_offline.rs`)
//! ama hiçbir OTLP taşıyıcısı derlenmez; Phase 3'teki "stub" davranışı
//! (ağ yolu yok) korunur. Feature açıkken de testler mock/mock-free
//! kalır; gerçek endpoint testi YOK.

pub mod batch;
pub mod config;
pub mod layer;
pub mod mock;
#[cfg(feature = "otlp")]
pub mod otel;
pub mod record;
pub mod sampling;
pub mod sink;

pub use batch::{BatchExporter, FlushError, SpawnError};
pub use config::{BatchConfig, OtlpConfig, OverflowPolicy};
pub use layer::TraceLayer;
pub use mock::{BlackholeSink, GateSink, MockSink};
pub use record::{MetricRecord, SpanRecord};
pub use sampling::{SampleDecision, Sampler};
pub use sink::{MetricSink, PushError, SinkError, SpanQueue, SpanSink};

#[cfg(feature = "otlp")]
pub use otel::{OtlpMetricSink, OtlpSpanSink};
