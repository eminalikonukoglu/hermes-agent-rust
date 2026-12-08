//! Gerçek OTLP taşırıcıları (`feature = "otlp"`).
//!
//! # İz tarafı — resmî exporter üzerinden
//!
//! [`OtlpSpanSink`], [`SpanRecord`] kayıtlarını
//! `opentelemetry_sdk::trace::SpanData`'ya çevirip
//! `opentelemetry_otlp::SpanExporter`'ı **global `SdkTracerProvider`
//! kurmadan** doğrudan çağırır. Protobuf kodlaması + retry + timeout
//! resmî gerçeklemeye kalır (modül belgesindeki sürüm uyum karar notu).
//! `Resource` (service.name) exporter'a kurulum anında [`SpanExporter::set_resource`]
//! ile yazılır — sağlayıcı olmadığımız için bu adım zorunludur.
//!
//! # Metrik tarafı — doğrudan protobuf
//!
//! SDK metrics veri modeli dışarıdan inşa edilemediğinden
//! (`pub(crate)` alanlar) [`OtlpMetricSink`], `ExportMetricsServiceRequest`
//! protobuf mesajını `opentelemetry-proto` tipleriyle kurar, `prost` ile
//! kodlar ve senkron `reqwest::blocking` istemcisiyle
//! `application/x-protobuf` gövdesi olarak POST eder. Testler encode →
//! decode turuyla çeviriyi offline doğrular; gerçek endpoint testi yoktur.
//!
//! percentile eşlemesi: histogram → OTLP **Summary** (count/sum kümülatif,
//! quantile'lar pencere), sayaç → kümülatif monotonik **Sum** (bkz.
//! `src/otlp.rs` "percentile ↔ OTLP eşleme kararı").
//!
//! # Bloklayan executor
//!
//! SDK exporter arayüzü `impl Future` döndürür; işçi thread'inde
//! `futures_executor::block_on` ile beklenir. HTTP+blocking-client
//! kombinasyonunda ağ çağrısı senkrondur; opentelemetry-otlp'nin retry
//! modülü de tokio yokken `std::thread::sleep`e düşer (gRPC/tonic yolu
//! bilinçli olarak seçilmedi).

use std::sync::Arc;
use std::time::Duration;

use opentelemetry_sdk::trace::SpanExporter as _;
use prost::Message;

use crate::metrics::Percentiles;
use crate::otlp::config::OtlpConfig;
use crate::otlp::record::{MetricRecord, SpanRecord, unix_nano_now};
use crate::otlp::sink::{MetricSink, SinkError, SpanSink};

/// Export istemcisinin tek isteğe toleransı (collector default paritesi).
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);

// ---------------------------------------------------------------------------
// İz tarafı: SpanRecord → SpanData → opentelemetry-otlp
// ---------------------------------------------------------------------------

/// OTLP/HTTP iz taşıyıcısı: [`SpanRecord`] → protobuf span.
#[derive(Debug)]
pub struct OtlpSpanSink {
    exporter: opentelemetry_otlp::SpanExporter,
}

impl OtlpSpanSink {
    /// Yapılandırmadan kurar; endpoint yapılandırılmamışsa hata döner
    /// (taşıyıcı pasif sözleşmesi).
    ///
    /// # Hatalar
    /// Endpoint yok ya da exporter inşa edilemedi.
    pub fn from_config(config: &OtlpConfig) -> Result<Self, SinkError> {
        let endpoint = config.traces_endpoint.clone().ok_or_else(|| {
            SinkError::Transport(
                "OTLP iz endpoint'i yapılandırılmamış (OTEL_EXPORTER_OTLP_ENDPOINT)".to_owned(),
            )
        })?;
        use opentelemetry_otlp::WithExportConfig;
        let mut exporter = opentelemetry_otlp::SpanExporter::builder()
            .with_http()
            .with_endpoint(endpoint)
            .build()
            .map_err(|err| SinkError::Transport(err.to_string()))?;
        // Global provider yok: resource'ı doğrudan exporter'a yaz
        // (SDK trait metodu — tam nitelikli çağrı, isim çakışmasını önler).
        let mut attributes: Vec<opentelemetry::KeyValue> =
            Vec::with_capacity(config.resource_attributes.len() + 1);
        attributes.push(opentelemetry::KeyValue::new(
            "service.name",
            config.service_name.clone(),
        ));
        attributes.extend(
            config
                .resource_attributes
                .iter()
                .map(|(k, v)| opentelemetry::KeyValue::new(k.clone(), v.clone())),
        );
        let resource = opentelemetry_sdk::Resource::builder()
            .with_attributes(attributes)
            .build();
        opentelemetry_sdk::trace::SpanExporter::set_resource(&mut exporter, &resource);
        Ok(Self { exporter })
    }
}

impl SpanSink for OtlpSpanSink {
    fn export_spans(&self, spans: &[SpanRecord]) -> Result<(), SinkError> {
        if spans.is_empty() {
            return Ok(());
        }
        let batch: Vec<opentelemetry_sdk::trace::SpanData> =
            spans.iter().map(span_record_to_span_data).collect();
        // HTTP + blocking-client: ağ çağrısı bu poll'da senkron tamamlanır;
        // futures_executor park'lı block_on beklemeyi doğru yönetir.
        futures_executor::block_on(self.exporter.export(batch))
            .map_err(|err| SinkError::Transport(err.to_string()))
    }
}

/// [`SpanRecord`] → SDK [`opentelemetry_sdk::trace::SpanData`] çevirisi.
///
/// Kimlikler bayt-sıralı (big-endian) taşınır; örneklendiği için SAMPLED
/// bayrağı set edilir; span kind Internal'dır (süreç-içi işler).
#[must_use]
pub fn span_record_to_span_data(record: &SpanRecord) -> opentelemetry_sdk::trace::SpanData {
    use opentelemetry::TraceId;
    use opentelemetry::trace::{SpanContext, SpanId, SpanKind, Status, TraceFlags, TraceState};

    let attributes: Vec<opentelemetry::KeyValue> = record
        .attributes
        .iter()
        .map(|(key, value)| opentelemetry::KeyValue::new(key.clone(), value.clone()))
        .collect();

    opentelemetry_sdk::trace::SpanData {
        span_context: SpanContext::new(
            TraceId::from_bytes(record.trace_id.to_be_bytes()),
            SpanId::from_bytes(record.span_id.to_be_bytes()),
            TraceFlags::SAMPLED,
            false,
            TraceState::NONE,
        ),
        parent_span_id: SpanId::from_bytes(
            record
                .parent_span_id
                .map(|id| id.to_be_bytes())
                .unwrap_or([0; 8]),
        ),
        parent_span_is_remote: false,
        span_kind: SpanKind::Internal,
        name: std::borrow::Cow::Owned(record.name.clone()),
        start_time: unix_nano_to_system_time(record.start_unix_nano),
        end_time: unix_nano_to_system_time(record.end_unix_nano),
        attributes,
        dropped_attributes_count: 0,
        events: opentelemetry_sdk::trace::SpanEvents::default(),
        links: opentelemetry_sdk::trace::SpanLinks::default(),
        status: match &record.error {
            Some(message) => Status::error(message.clone()),
            None => Status::Unset,
        },
        instrumentation_scope: opentelemetry::InstrumentationScope::builder("hermes")
            .with_version(env!("CARGO_PKG_VERSION"))
            .build(),
    }
}

/// Unix nanosaniye → [`std::time::SystemTime`].
fn unix_nano_to_system_time(nano: u64) -> std::time::SystemTime {
    std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_nanos(nano)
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
        let client = reqwest::blocking::Client::builder()
            .timeout(HTTP_TIMEOUT)
            .build()
            .map_err(|err| SinkError::Transport(err.to_string()))?;
        Ok(Self {
            client,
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
        let request = build_metrics_request_at(
            &self.service_name,
            &self.resource_attributes,
            metrics,
            unix_nano_now(),
        );
        let body = request.encode_to_vec();
        let response = self
            .client
            .post(&self.url)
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
                "OTLP metrik POST {status}: {snippet}"
            )));
        }
        Ok(())
    }
}

/// [`MetricRecord`] batch'ini OTLP `ExportMetricsServiceRequest`'e çevirir.
///
/// Testler için zaman parametreli sürüm; üretim çağrısı
/// [`unix_nano_now`] ile sarmalar ([`build_metrics_request`]).
/// Servis zarfı 0.33.1'de `tonic::collector::metrics::v1` modülündedir;
/// veri tipleri `tonic::metrics::v1` altındadır.
#[must_use]
pub fn build_metrics_request(
    service_name: &str,
    resource_attributes: &[(String, String)],
    records: &[MetricRecord],
) -> opentelemetry_proto::tonic::collector::metrics::v1::ExportMetricsServiceRequest {
    build_metrics_request_at(service_name, resource_attributes, records, unix_nano_now())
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
        ..opentelemetry_proto::tonic::common::v1::AnyValue::default()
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
            span_id: 0x1122334455667788,
            parent_span_id: Some(0x0102030405060708),
            trace_id: 0xAABBCCDD_EEFF0011_22334455_66778899,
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
    fn span_data_cevirisi_alanlari_tasarir() {
        let data = span_record_to_span_data(&sample_span());
        assert_eq!(data.name, "tool.dispatch");
        assert!(data.span_context.is_valid());
        assert!(data.span_context.is_sampled());
        assert_eq!(
            data.span_context.trace_id().to_bytes(),
            sample_span().trace_id.to_be_bytes()
        );
        assert_eq!(
            data.span_context.span_id().to_bytes(),
            sample_span().span_id.to_be_bytes()
        );
        assert_eq!(
            data.parent_span_id.to_bytes(),
            sample_span().parent_span_id.expect("üst var").to_be_bytes()
        );
        assert!(!data.parent_span_is_remote);
        assert_eq!(data.span_kind, opentelemetry::trace::SpanKind::Internal);
        assert_eq!(data.status, opentelemetry::trace::Status::Unset);
        assert_eq!(data.attributes.len(), 2);
        assert_eq!(data.attributes[0].key.as_str(), "tool");
        assert_eq!(data.attributes[0].value.as_str(), "filesystem");
        // Süre: end - start = 3 sn.
        assert_eq!(
            data.end_time
                .duration_since(data.start_time)
                .expect("zaman ileri"),
            std::time::Duration::from_secs(3)
        );
        assert_eq!(data.instrumentation_scope.name(), "hermes");
    }

    #[test]
    fn span_data_hata_durumu_tasinir() {
        let mut record = sample_span();
        record.error = Some("dosya bulunamadı".to_owned());
        let data = span_record_to_span_data(&record);
        match data.status {
            opentelemetry::trace::Status::Error { description } => {
                assert_eq!(&*description, "dosya bulunamadı");
            }
            other => panic!("hata durumu bekleniyordu: {other:?}"),
        }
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
    fn exporter_kurulur_ve_kaynak_yazilir() {
        // Endpoint var: exporter inşa eder (bağlantı KURMAZ, lazy'dir).
        let config = OtlpConfig::parse(
            [("OTEL_EXPORTER_OTLP_ENDPOINT", "http://127.0.0.1:1")]
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned())),
        );
        assert!(OtlpSpanSink::from_config(&config).is_ok());
        assert!(OtlpMetricSink::from_config(&config).is_ok());
    }
}
