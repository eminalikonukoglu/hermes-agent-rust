//! Gerçek OTLP taşırıcıları (`feature = "otlp"`).
//!
//! # Mimari: her iki sinyal de doğrudan protobuf + senkron HTTP
//!
//! Hem [`OtlpSpanSink`] hem [`OtlpMetricSink`] aynı deseni izler:
//! kayıtlar → `opentelemetry-proto` 0.33.1 tonic/prost tipleriyle OTLP
//! protobuf mesajı → `prost` kodlama → tek `reqwest::blocking` POST
//! (`application/x-protobuf`). **Global `SdkTracerProvider`/
//! `SdkMeterProvider` kurulmaz** (arka plan thread'leri test
//! izolasyonunu bozar; bkz. kampanya kısıtı) ve **async runtime
//! kullanılmaz** (batch işçi thread'i düz `std::thread`).
//!
//! # İz tarafı tasarım kararı — neden resmî `opentelemetry-otlp`
//! `SpanExporter`'ı DEĞİL, doğrudan protobuf?
//!
//! İlk gerçekleme `opentelemetry_otlp::SpanExporter` + `block_on`
//! kombinasyonuydu (sürüm uyum notunun eski 3. maddesi). Dört ayrı
//! koşuda, yalnız bu crate `otlp` feature'ı ile kodgen aşamasında
//! derleyici süreci sessizce öldü (`-1`); `cargo check --features otlp`
//! ise her zaman geçiyordu. En güçlü şüpheli, `SpanExporter::export`
//! future grafiğinin (hyper/tower yığını) crate içi monomorfize
//! edilmesinin kodgen'de yarattığı şişkinlikti. Karar:
//!
//! 1. İz taşıyıcısı da metrik taşıyıcısı gibi **doğrudan OTLP
//!    protobuf** kurar (`ExportTraceServiceRequest`). Tel formatı
//!    yine resmî OTLP/HTTP'dir; collector uyumluluğu aynıdır.
//! 2. `opentelemetry-otlp`, `opentelemetry_sdk`, `opentelemetry`
//!    ve `futures-executor` bağımlılıkları **tamamen kalktı** —
//!    feature ağacı `opentelemetry-proto` + `prost` + `reqwest`'e
//!    indi (derleme süresi/karmaşıklık dramatik biçimde azalır).
//! 3. Retry/backoff ve timeouts SDK'nın gerçeklemesindeydi; artık
//!    tek istek + [`HTTP_TIMEOUT`] sınırı vardır. Hata
//!    [`crate::otlp::batch::BatchExporter`] tarafından sayaçlanıp
//!    yutulur (fail-safe); kalıcı retry politikası Phase 5/integratör
//!    işidir (karar notu: collector tarafında idempotentlik kabulü).
//!
//! # Span → OTLP eşleme şeması
//!
//! | [`SpanRecord`] alanı | OTLP alanı | Not |
//! | --- | --- | --- |
//! | `trace_id: u128` | `span.trace_id` | 16 bayt big-endian |
//! | `span_id: u64` | `span.span_id` | 8 bayt big-endian |
//! | `parent_span_id: Option<u64>` | `span.parent_span_id` | kök → boş (spec) |
//! | `name` | `span.name` | birebir |
//! | `start_unix_nano`/`end_unix_nano` | `start/end_time_unix_nano` | birebir |
//! | `attributes` (+`target`,`level`) | `span.attributes` | hepsi `StringValue` |
//! | `error: Some(msg)` | `status.code=Error, message=msg` | `None` → status alanı yok (Unset) |
//! | (sabit) | `span.kind` | `SpanKind::Internal` (süreç-içi işler) |
//! | (sabit) | `span.flags` | W3C sampled bit `0x01` (örneklenen tek span export edilir) |
//! | (yok) | `events`, `links`, `trace_state` | Phase 5 kapsamı; boş taşınır |
//!
//! Kayıp/varsayım alanları bilinçlidir: `tracing` katmanı şu an
//! event/link üretmiyor; span'lar Internal kabul ediliyor (PLAN §13
//! senaryoları tool dispatch / agent loop — hepsi iç iş).
//!
//! # Metrik tarafı
//!
//! SDK metrics veri modeli dışarıdan inşa edilemediğinden
//! (`pub(crate)` alanlar) protobuf doğrudan kurulur: sayaç →
//! kümülatif monotonik **Sum**, histogram → **Summary** (count/sum
//! kümülatif, quantile'lar ring penceresi). Ayrıntı:
//! `src/otlp.rs` "percentile ↔ OTLP eşleme kararı".
//!
//! # Test stratejisi
//!
//! Gerçek endpoint testi YOKTUR. Tüm çevirimler encode→decode turuyla
//! (prost) offline doğrulanır; HTTP katmanı yalnız yapılandırma
//! düzeyinde (endpoint yok → pasif hata) test edilir.

use std::sync::Arc;
use std::time::Duration;

use prost::Message;

use crate::metrics::Percentiles;
use crate::otlp::config::OtlpConfig;
use crate::otlp::record::{MetricRecord, SpanRecord};
use crate::otlp::sink::{MetricSink, SinkError, SpanSink};

/// Export istemcisinin tek isteğe toleransı (collector default paritesi).
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);

/// Ortak HTTP POST: protobuf gövdesini hedefe gönderir, 2xx dışını hata yapar.
fn post_protobuf(
    client: &reqwest::blocking::Client,
    url: &str,
    body: Vec<u8>,
) -> Result<(), SinkError> {
    let response = client
        .post(url)
        .header("content-type", "application/x-protobuf")
        .header("user-agent", "hermes-otlp")
        .body(body)
        .send()
        .map_err(|err| SinkError::Transport(err.to_string()))?;
    let status = response.status();
    if !status.is_success() {
        // Hata gövdesini kısıtlı oku (collector hata metni tanı için).
        let snippet = response
            .text()
            .unwrap_or_default()
            .chars()
            .take(200)
            .collect::<String>();
        return Err(SinkError::Transport(format!(
            "OTLP POST {status}: {snippet}"
        )));
    }
    Ok(())
}

/// Paylaşılan HTTP istemcisi: [`HTTP_TIMEOUT`] ile senkron client kurar.
fn blocking_client() -> Result<reqwest::blocking::Client, SinkError> {
    reqwest::blocking::Client::builder()
        .timeout(HTTP_TIMEOUT)
        .build()
        .map_err(|err| SinkError::Transport(err.to_string()))
}

// ---------------------------------------------------------------------------
// İz tarafı: SpanRecord → ExportTraceServiceRequest → HTTP POST
// ---------------------------------------------------------------------------

/// OTLP/HTTP iz taşıyıcısı: [`SpanRecord`] → protobuf → POST.
#[derive(Debug)]
pub struct OtlpSpanSink {
    client: reqwest::blocking::Client,
    url: String,
    service_name: String,
    resource_attributes: Vec<(String, String)>,
}

impl OtlpSpanSink {
    /// Yapılandırmadan kurar; endpoint yapılandırılmamışsa hata döner
    /// (taşıyıcı pasif sözleşmesi).
    ///
    /// # Hatalar
    /// Endpoint yok ya da HTTP istemcisi kurulamadı.
    pub fn from_config(config: &OtlpConfig) -> Result<Self, SinkError> {
        let url = config.traces_endpoint.clone().ok_or_else(|| {
            SinkError::Transport(
                "OTLP iz endpoint'i yapılandırılmamış (OTEL_EXPORTER_OTLP_ENDPOINT)".to_owned(),
            )
        })?;
        Ok(Self {
            client: blocking_client()?,
            url,
            service_name: config.service_name.clone(),
            resource_attributes: config.resource_attributes.clone(),
        })
    }
}

impl SpanSink for OtlpSpanSink {
    fn export_spans(&self, spans: &[SpanRecord]) -> Result<(), SinkError> {
        if spans.is_empty() {
            return Ok(());
        }
        let request = build_trace_request(&self.service_name, &self.resource_attributes, spans);
        post_protobuf(&self.client, &self.url, request.encode_to_vec())
    }
}

/// [`SpanRecord`] batch'ini OTLP `ExportTraceServiceRequest`'e çevirir.
///
/// Servis zarfı 0.33.1'de `tonic::collector::trace::v1` modülündedir;
/// span tipleri `tonic::trace::v1` altındadır (bkz. modül belgesindeki
/// eşleme şeması tablosu).
#[must_use]
pub fn build_trace_request(
    service_name: &str,
    resource_attributes: &[(String, String)],
    spans: &[SpanRecord],
) -> opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest {
    use opentelemetry_proto::tonic::common::v1 as proto_common;
    use opentelemetry_proto::tonic::trace::v1 as proto_trace;

    let mut attributes = Vec::with_capacity(resource_attributes.len() + 1);
    attributes.push(proto_common::KeyValue {
        key: "service.name".to_owned(),
        value: Some(str_value(service_name)),
        ..proto_common::KeyValue::default()
    });
    attributes.extend(
        resource_attributes
            .iter()
            .map(|(key, value)| proto_common::KeyValue {
                key: key.clone(),
                value: Some(str_value(value)),
                ..proto_common::KeyValue::default()
            }),
    );

    let proto_spans: Vec<proto_trace::Span> = spans.iter().map(span_record_to_proto).collect();

    opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest {
        resource_spans: vec![proto_trace::ResourceSpans {
            resource: Some(opentelemetry_proto::tonic::resource::v1::Resource {
                attributes,
                ..opentelemetry_proto::tonic::resource::v1::Resource::default()
            }),
            scope_spans: vec![proto_trace::ScopeSpans {
                scope: Some(proto_common::InstrumentationScope {
                    name: "hermes".to_owned(),
                    version: env!("CARGO_PKG_VERSION").to_owned(),
                    ..proto_common::InstrumentationScope::default()
                }),
                spans: proto_spans,
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    }
}

/// Tek bir [`SpanRecord`] → OTLP [`opentelemetry_proto::tonic::trace::v1::Span`].
///
/// Eşleme şeması için modül belgesindeki tabloya bakınız.
#[must_use]
pub fn span_record_to_proto(record: &SpanRecord) -> opentelemetry_proto::tonic::trace::v1::Span {
    use opentelemetry_proto::tonic::common::v1 as proto_common;
    use opentelemetry_proto::tonic::trace::v1 as proto_trace;

    let attributes: Vec<proto_common::KeyValue> = record
        .attributes
        .iter()
        .map(|(key, value)| proto_common::KeyValue {
            key: key.clone(),
            value: Some(str_value(value)),
            ..proto_common::KeyValue::default()
        })
        .collect();
    // Sınıf-üstü öznitelik limiti kayıt üretiminde (layer) uygulanır; burada
    // yalnız taşınır.

    opentelemetry_proto::tonic::trace::v1::Span {
        trace_id: record.trace_id.to_be_bytes().to_vec(),
        span_id: record.span_id.to_be_bytes().to_vec(),
        trace_state: String::new(),
        // Spec: kök span'da parent_span_id BOŞ olmalı (sıfır değil, boş).
        parent_span_id: record
            .parent_span_id
            .map(|id| id.to_be_bytes().to_vec())
            .unwrap_or_default(),
        // Yalnız örneklenen span'lar kuyruğa girer: W3C sampled bit.
        flags: 0x01,
        name: record.name.clone(),
        // Süreç-içi işler: tool dispatch, agent loop → Internal.
        kind: proto_trace::span::SpanKind::Internal as i32,
        start_time_unix_nano: record.start_unix_nano,
        end_time_unix_nano: record.end_unix_nano,
        attributes,
        dropped_attributes_count: 0,
        events: Vec::new(),
        dropped_events_count: 0,
        links: Vec::new(),
        dropped_links_count: 0,
        // Hata yok → status alanı taşınmaz (Unset ima edilir).
        status: record.error.clone().map(|message| proto_trace::Status {
            message,
            code: proto_trace::status::StatusCode::Error as i32,
        }),
    }
}

// ---------------------------------------------------------------------------
// Metrik tarafı: MetricRecord → OTLP protobuf → HTTP POST
// ---------------------------------------------------------------------------

/// OTLP/HTTP metrik taşıyıcısı: [`MetricRecord`] → protobuf → POST.
#[derive(Debug)]
pub struct OtlpMetricSink {
    client: reqwest::blocking::Client,
    url: String,
    service_name: String,
    resource_attributes: Vec<(String, String)>,
}

impl OtlpMetricSink {
    /// Yapılandırmadan kurar; endpoint yapılandırılmamışsa hata döner.
    ///
    /// # Hatalar
    /// Endpoint yok ya da HTTP istemcisi kurulamadı.
    pub fn from_config(config: &OtlpConfig) -> Result<Self, SinkError> {
        let url = config.metrics_endpoint.clone().ok_or_else(|| {
            SinkError::Transport(
                "OTLP metrik endpoint'i yapılandırılmamış (OTEL_EXPORTER_OTLP_ENDPOINT)".to_owned(),
            )
        })?;
        Ok(Self {
            client: blocking_client()?,
            url,
            service_name: config.service_name.clone(),
            resource_attributes: config.resource_attributes.clone(),
        })
    }
}

impl MetricSink for OtlpMetricSink {
    fn export_metrics(&self, metrics: &[MetricRecord]) -> Result<(), SinkError> {
        if metrics.is_empty() {
            return Ok(());
        }
        let request = build_metrics_request(&self.service_name, &self.resource_attributes, metrics);
        post_protobuf(&self.client, &self.url, request.encode_to_vec())
    }
}

/// [`MetricRecord`] batch'ini OTLP `ExportMetricsServiceRequest`'e çevirir.
///
/// Servis zarfı 0.33.1'de `tonic::collector::metrics::v1` modülündedir;
/// veri tipleri `tonic::metrics::v1` altındadır. Zaman damgası yapım
/// anında alınır (deterministik test için [`build_metrics_request_at`]).
#[must_use]
pub fn build_metrics_request(
    service_name: &str,
    resource_attributes: &[(String, String)],
    records: &[MetricRecord],
) -> opentelemetry_proto::tonic::collector::metrics::v1::ExportMetricsServiceRequest {
    build_metrics_request_at(
        service_name,
        resource_attributes,
        records,
        crate::otlp::record::unix_nano_now(),
    )
}

/// Zaman sabitlenmiş çevirim (deterministik test imkanı).
#[must_use]
pub fn build_metrics_request_at(
    service_name: &str,
    resource_attributes: &[(String, String)],
    records: &[MetricRecord],
    now_unix_nano: u64,
) -> opentelemetry_proto::tonic::collector::metrics::v1::ExportMetricsServiceRequest {
    use opentelemetry_proto::tonic::common::v1 as proto_common;
    use opentelemetry_proto::tonic::metrics::v1 as proto_metrics;

    let mut attributes = Vec::with_capacity(resource_attributes.len() + 1);
    attributes.push(proto_common::KeyValue {
        key: "service.name".to_owned(),
        value: Some(str_value(service_name)),
        ..proto_common::KeyValue::default()
    });
    attributes.extend(
        resource_attributes
            .iter()
            .map(|(key, value)| proto_common::KeyValue {
                key: key.clone(),
                value: Some(str_value(value)),
                ..proto_common::KeyValue::default()
            }),
    );

    let scope = proto_common::InstrumentationScope {
        name: "hermes".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        ..proto_common::InstrumentationScope::default()
    };

    let mut proto_metrics_list = Vec::with_capacity(records.len());
    for record in records {
        match record {
            MetricRecord::Counter { name, value } => {
                // Kümülatif, monotonik Sum: registry'deki toplamın birebir
                // kendisi (f64'e geçiş 2^53 ötesinde hassasiyet kaybettirir;
                // pratik sayaçlarda önemsizdir — karar notu).
                let data_point = proto_metrics::NumberDataPoint {
                    attributes: Vec::new(),
                    start_time_unix_nano: now_unix_nano,
                    time_unix_nano: now_unix_nano,
                    value: Some(proto_metrics::number_data_point::Value::AsDouble(
                        *value as f64,
                    )),
                    ..proto_metrics::NumberDataPoint::default()
                };
                proto_metrics_list.push(proto_metrics::Metric {
                    name: name.clone(),
                    description: String::new(),
                    unit: String::new(),
                    data: Some(proto_metrics::metric::Data::Sum(proto_metrics::Sum {
                        data_points: vec![data_point],
                        aggregation_temporality: proto_metrics::AggregationTemporality::Cumulative
                            as i32,
                        is_monotonic: true,
                    })),
                    ..proto_metrics::Metric::default()
                });
            }
            MetricRecord::Histogram { name, percentiles } => {
                // Summary: count/sum kümülatif; quantile'lar ring penceresi.
                // Penceresi boşsa quantile çifti üretilmez (count/sum kalır).
                let quantiles = summary_quantiles(percentiles);
                let data_point = proto_metrics::SummaryDataPoint {
                    attributes: Vec::new(),
                    start_time_unix_nano: now_unix_nano,
                    time_unix_nano: now_unix_nano,
                    count: percentiles.count,
                    sum: percentiles.sum,
                    quantile_values: quantiles,
                    ..proto_metrics::SummaryDataPoint::default()
                };
                proto_metrics_list.push(proto_metrics::Metric {
                    name: name.clone(),
                    description: String::new(),
                    unit: String::new(),
                    data: Some(proto_metrics::metric::Data::Summary(
                        proto_metrics::Summary {
                            data_points: vec![data_point],
                        },
                    )),
                    ..proto_metrics::Metric::default()
                });
            }
        }
    }

    opentelemetry_proto::tonic::collector::metrics::v1::ExportMetricsServiceRequest {
        resource_metrics: vec![proto_metrics::ResourceMetrics {
            resource: Some(opentelemetry_proto::tonic::resource::v1::Resource {
                attributes,
                ..opentelemetry_proto::tonic::resource::v1::Resource::default()
            }),
            scope_metrics: vec![proto_metrics::ScopeMetrics {
                scope: Some(scope),
                metrics: proto_metrics_list,
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    }
}

/// Percentile özetini OTLP quantile çiftlerine çevirir; `None` dilimler
/// atlanır (pencere boş). 0.33.1'de iç içe tipin adı `ValueAtQuantile`'dir.
#[must_use]
pub fn summary_quantiles(
    percentiles: &Percentiles,
) -> Vec<opentelemetry_proto::tonic::metrics::v1::summary_data_point::ValueAtQuantile> {
    let mut quantiles = Vec::with_capacity(3);
    for (q, value) in [
        (0.5, percentiles.p50),
        (0.95, percentiles.p95),
        (0.99, percentiles.p99),
    ] {
        if let Some(value) = value {
            quantiles.push(
                opentelemetry_proto::tonic::metrics::v1::summary_data_point::ValueAtQuantile {
                    quantile: q,
                    value,
                },
            );
        }
    }
    quantiles
}

/// Metin değeri için [`opentelemetry_proto::tonic::common::v1::AnyValue`].
fn str_value(value: &str) -> opentelemetry_proto::tonic::common::v1::AnyValue {
    opentelemetry_proto::tonic::common::v1::AnyValue {
        value: Some(
            opentelemetry_proto::tonic::common::v1::any_value::Value::StringValue(value.to_owned()),
        ),
    }
}

/// Paylaşılan sink çifti kurulumu: yapılandırmadan iki taşıyıcı üretir.
///
/// # Hatalar
/// Endpoint yok ya da taşıyıcı kurulumu başarısız.
pub fn otlp_sinks_from_config(
    config: &OtlpConfig,
) -> Result<(Arc<OtlpSpanSink>, Arc<OtlpMetricSink>), SinkError> {
    Ok((
        Arc::new(OtlpSpanSink::from_config(config)?),
        Arc::new(OtlpMetricSink::from_config(config)?),
    ))
}

#[cfg(all(test, feature = "otlp"))]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn sample_span() -> SpanRecord {
        SpanRecord {
            name: "tool.dispatch".to_owned(),
            span_id: 0x1122_3344_5566_7788,
            parent_span_id: Some(0x0102_0304_0506_0708),
            trace_id: 0xAABB_CCDD_EEFF_0011_2233_4455_6677_8899,
            start_unix_nano: 1_000_000_000,
            end_unix_nano: 4_000_000_000,
            attributes: vec![
                ("tool".to_owned(), "filesystem".to_owned()),
                ("level".to_owned(), "INFO".to_owned()),
            ],
            error: None,
        }
    }

    #[test]
    fn span_cevirisi_sema_tablosuna_ugun() {
        let span = span_record_to_proto(&sample_span());
        // Kimlikler big-endian bayt dizisi.
        assert_eq!(span.trace_id, sample_span().trace_id.to_be_bytes().to_vec());
        assert_eq!(span.span_id, sample_span().span_id.to_be_bytes().to_vec());
        assert_eq!(
            span.parent_span_id,
            sample_span()
                .parent_span_id
                .expect("üst var")
                .to_be_bytes()
                .to_vec()
        );
        // Örneklenen span: W3C sampled biti.
        assert_eq!(span.flags & 0x01, 0x01);
        assert_eq!(span.name, "tool.dispatch");
        assert_eq!(
            span.kind,
            opentelemetry_proto::tonic::trace::v1::span::SpanKind::Internal as i32
        );
        assert_eq!(span.start_time_unix_nano, 1_000_000_000);
        assert_eq!(span.end_time_unix_nano, 4_000_000_000);
        assert_eq!(span.attributes.len(), 2);
        assert_eq!(span.attributes[0].key, "tool");
        assert_eq!(
            span.attributes[0]
                .value
                .as_ref()
                .and_then(|v| v.value.as_ref()),
            Some(
                &opentelemetry_proto::tonic::common::v1::any_value::Value::StringValue(
                    "filesystem".to_owned()
                )
            )
        );
        // Hatasız span: status alanı TAŞINMAZ (Unset ima).
        assert!(span.status.is_none());
        assert!(span.events.is_empty());
        assert!(span.links.is_empty());
        assert!(span.trace_state.is_empty());
    }

    #[test]
    fn kok_span_parent_alani_bos_tasinir() {
        let mut record = sample_span();
        record.parent_span_id = None;
        let span = span_record_to_proto(&record);
        assert!(
            span.parent_span_id.is_empty(),
            "spec: kök span'da parent_span_id boş olmalı"
        );
    }

    #[test]
    fn hata_durumu_status_error_olarak_tasinir() {
        let mut record = sample_span();
        record.error = Some("dosya bulunamadı".to_owned());
        let span = span_record_to_proto(&record);
        let status = span.status.expect("hata span'ında status var");
        assert_eq!(
            status.code,
            opentelemetry_proto::tonic::trace::v1::status::StatusCode::Error as i32
        );
        assert_eq!(status.message, "dosya bulunamadı");
    }

    #[test]
    fn iz_istegi_protol_tur_kirilir() {
        let mut child = sample_span();
        child.name = "agent.loop".to_owned();
        child.error = Some("zaman aşımı".to_owned());

        let request = build_trace_request(
            "hermes-agent",
            &[("region".to_owned(), "tr".to_owned())],
            &[sample_span(), child],
        );
        let bytes = request.encode_to_vec();
        assert!(!bytes.is_empty());

        let decoded =
            opentelemetry_proto::tonic::collector::trace::v1::ExportTraceServiceRequest::decode(
                &bytes[..],
            )
            .expect("protobuf çözümü");
        assert_eq!(decoded.resource_spans.len(), 1);
        let rs = &decoded.resource_spans[0];
        let resource = rs.resource.as_ref().expect("resource var");
        assert!(resource.attributes.iter().any(|kv| kv.key == "service.name"
            && kv.value.as_ref().and_then(|v| v.value.as_ref())
                == Some(
                    &opentelemetry_proto::tonic::common::v1::any_value::Value::StringValue(
                        "hermes-agent".to_owned()
                    )
                )));

        let ss = &rs.scope_spans[0];
        let scope = ss.scope.as_ref().expect("scope var");
        assert_eq!(scope.name, "hermes");
        assert_eq!(ss.spans.len(), 2);
        // İz kimliği kökte ve çocukta aynı (miras).
        assert_eq!(ss.spans[0].trace_id, ss.spans[1].trace_id);
        // Hatalı çocuk: Error status taşındı.
        let status = ss.spans[1].status.as_ref().expect("çocuk status");
        assert_eq!(status.message, "zaman aşımı");
    }

    #[test]
    fn metrik_istegi_protol_tur_kirilir() {
        let fixed_now: u64 = 1_700_000_000_000_000_000;
        let records = vec![
            MetricRecord::Counter {
                name: "tasks.completed".to_owned(),
                value: 42,
            },
            MetricRecord::Histogram {
                name: "tool.dispatch_ms".to_owned(),
                percentiles: Percentiles {
                    count: 100,
                    sum: 5_050.0,
                    p50: Some(50.0),
                    p95: Some(95.0),
                    p99: Some(99.0),
                },
            },
            // Boş pencere: quantile çifti üretilmez.
            MetricRecord::Histogram {
                name: "bos.hist_ms".to_owned(),
                percentiles: Percentiles {
                    count: 3,
                    sum: 6.0,
                    p50: None,
                    p95: None,
                    p99: None,
                },
            },
        ];

        let request = build_metrics_request_at(
            "hermes-agent",
            &[("region".to_owned(), "tr".to_owned())],
            &records,
            fixed_now,
        );
        let bytes = request.encode_to_vec();
        assert!(!bytes.is_empty());

        // Protobuf tur: byte'ları geri çöz, alanları doğrula.
        let decoded = opentelemetry_proto::tonic::collector::metrics::v1::ExportMetricsServiceRequest::decode(
            &bytes[..],
        )
        .expect("protobuf çözümü");
        assert_eq!(decoded.resource_metrics.len(), 1);
        let rm = &decoded.resource_metrics[0];
        let resource = rm.resource.as_ref().expect("resource var");
        assert!(resource.attributes.iter().any(|kv| kv.key == "service.name"
            && kv.value.as_ref().and_then(|v| v.value.as_ref())
                == Some(
                    &opentelemetry_proto::tonic::common::v1::any_value::Value::StringValue(
                        "hermes-agent".to_owned()
                    )
                )));

        let sm = &rm.scope_metrics[0];
        assert_eq!(sm.metrics.len(), 3);

        // Sayaç → kümülatif monotonik Sum.
        match &sm.metrics[0].data {
            Some(opentelemetry_proto::tonic::metrics::v1::metric::Data::Sum(sum)) => {
                assert!(sum.is_monotonic);
                assert_eq!(
                    sum.aggregation_temporality,
                    opentelemetry_proto::tonic::metrics::v1::AggregationTemporality::Cumulative
                        as i32
                );
                assert_eq!(sum.data_points[0].time_unix_nano, fixed_now);
                assert_eq!(
                    sum.data_points[0].value,
                    Some(
                        opentelemetry_proto::tonic::metrics::v1::number_data_point::Value::AsDouble(
                            42.0
                        )
                    )
                );
            }
            other => panic!("Sum bekleniyordu: {other:?}"),
        }

        // Histogram → Summary: quantile'lar pencere değerleri.
        match &sm.metrics[1].data {
            Some(opentelemetry_proto::tonic::metrics::v1::metric::Data::Summary(summary)) => {
                let dp = &summary.data_points[0];
                assert_eq!(dp.count, 100);
                assert!((dp.sum - 5_050.0).abs() < f64::EPSILON);
                assert_eq!(dp.quantile_values.len(), 3);
                assert_eq!(dp.quantile_values[0].quantile, 0.5);
                assert_eq!(dp.quantile_values[0].value, 50.0);
                assert_eq!(dp.quantile_values[1].quantile, 0.95);
                assert_eq!(dp.quantile_values[1].value, 95.0);
                assert_eq!(dp.quantile_values[2].quantile, 0.99);
                assert_eq!(dp.quantile_values[2].value, 99.0);
                assert_eq!(dp.time_unix_nano, fixed_now);
            }
            other => panic!("Summary bekleniyordu: {other:?}"),
        }

        // Boş pencere: quantilesiz Summary (count/sum kalır).
        match &sm.metrics[2].data {
            Some(opentelemetry_proto::tonic::metrics::v1::metric::Data::Summary(summary)) => {
                let dp = &summary.data_points[0];
                assert_eq!(dp.count, 3);
                assert!(dp.quantile_values.is_empty());
            }
            other => panic!("Summary bekleniyordu: {other:?}"),
        }
    }

    #[test]
    fn endpoint_yapilandirilmamissa_tasiyici_pasif() {
        let config = OtlpConfig::default();
        assert!(OtlpSpanSink::from_config(&config).is_err());
        assert!(OtlpMetricSink::from_config(&config).is_err());
    }

    #[test]
    fn istemciler_yapilandirilir_baglanti_kurmaz() {
        // Endpoint var: istemci inşa edilir (bağlantı KURMAZ, lazy'dir).
        let config = OtlpConfig::parse(
            [("OTEL_EXPORTER_OTLP_ENDPOINT", "http://127.0.0.1:1")]
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned())),
        );
        assert!(OtlpSpanSink::from_config(&config).is_ok());
        assert!(OtlpMetricSink::from_config(&config).is_ok());
    }

    #[test]
    fn bos_batch_export_etmeden_ok_doner() {
        // HTTP çağrısı YAPILMAZ: boş batch no-op'tur (sözleşme).
        let config = OtlpConfig::parse(
            [("OTEL_EXPORTER_OTLP_ENDPOINT", "http://127.0.0.1:1")]
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned())),
        );
        let span_sink = OtlpSpanSink::from_config(&config).expect("kurulum");
        let metric_sink = OtlpMetricSink::from_config(&config).expect("kurulum");
        assert!(span_sink.export_spans(&[]).is_ok());
        assert!(metric_sink.export_metrics(&[]).is_ok());
    }
}
