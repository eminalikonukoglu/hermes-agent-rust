//! OTLP taşıyıcıları — offline uçtan uca testler.
//!
//! Bu testler `otlp` feature'ı KAPALIYKEN de koşar: çekirdek taşıma
//! modeli (kayıt tipleri, örnekleme, batch kuyruğu, tracing katmanı)
//! gerçek ağ ve gerçek OTLP SDK'sı olmadan tam işlevseldir. Gerçek
//! endpoint testi YOKTUR (mock exporter sözleşmesi).
//!
//! Tool dispatch / agent loop örnekleri buradaki ilk iki testtedir.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use hermes_observability::metrics::{Percentiles, Registry};
use hermes_observability::otlp::{
    BatchConfig, BatchExporter, BlackholeSink, MetricRecord, MockSink, OverflowPolicy, SpanQueue,
    TraceLayer,
};
use tracing_subscriber::prelude::*;

/// Hızlı deterministik batch ayarı: 20 ms aralık, geniş batch hedefi.
fn quick_batch_config() -> BatchConfig {
    BatchConfig {
        capacity: 64,
        max_records: 64,
        interval: Duration::from_millis(20),
        overflow: OverflowPolicy::DropNew,
    }
}

/// Mock sink + üzerine kurulu batch kuyruğu.
fn mock_exporter() -> (Arc<BatchExporter>, Arc<MockSink>) {
    let mock = Arc::new(MockSink::new());
    let exporter = Arc::new(
        BatchExporter::new(
            quick_batch_config(),
            Arc::clone(&mock) as Arc<dyn hermes_observability::otlp::SpanSink>,
            Arc::clone(&mock) as Arc<dyn hermes_observability::otlp::MetricSink>,
        )
        .expect("işçi başladı"),
    );
    (exporter, mock)
}

#[test]
fn tool_dispatch_ve_agent_loop_ornekleri_export_edilir() {
    let (exporter, mock) = mock_exporter();
    let layer = TraceLayer::new(Arc::clone(&exporter) as Arc<dyn SpanQueue>);
    let subscriber = tracing_subscriber::registry().with(layer);
    {
        let _default = tracing::subscriber::set_default(subscriber);
        // PLAN §13 senaryo 1 örneklemesi: kök tool dispatch, altında agent loop.
        let root = tracing::info_span!("tool.dispatch", tool = "filesystem", args_bytes = 128);
        let _root = root.enter();
        let child = tracing::info_span!("agent.loop", iteration = 3);
        let _child = child.enter();
        // Guard'lar düşer → on_close → kayıtlar kuyruğa girer.
    }
    exporter.try_flush(Duration::from_secs(2)).expect("flush");

    let spans = mock.spans();
    assert_eq!(spans.len(), 2, "iki span da export edildi");

    let root = spans
        .iter()
        .find(|s| s.name == "tool.dispatch")
        .expect("kök span");
    assert!(
        root.attributes
            .iter()
            .any(|(k, v)| k == "tool" && v == "filesystem")
    );
    assert!(
        root.attributes
            .iter()
            .any(|(k, v)| k == "args_bytes" && v == "128")
    );
    assert!(root.parent_span_id.is_none(), "kök span");
    assert!(
        root.attributes
            .iter()
            .any(|(k, v)| k == "level" && v == "INFO")
    );
    assert!(root.attributes.iter().any(|(k, _)| k == "target"));
    assert!(root.end_unix_nano >= root.start_unix_nano);

    let child = spans
        .iter()
        .find(|s| s.name == "agent.loop")
        .expect("çocuk span");
    assert_eq!(
        child.parent_span_id,
        Some(root.span_id),
        "çocuk, kökü üst olarak taşır"
    );
    assert_eq!(child.trace_id, root.trace_id, "iz kimliği kökten miras");
    assert!(
        child
            .attributes
            .iter()
            .any(|(k, v)| k == "iteration" && v == "3")
    );

    let _ = exporter.shutdown(Duration::from_secs(2));
}

#[test]
fn hata_alani_span_durumu_isaretlenir() {
    let (exporter, mock) = mock_exporter();
    let layer = TraceLayer::new(Arc::clone(&exporter) as Arc<dyn SpanQueue>);
    let subscriber = tracing_subscriber::registry().with(layer);
    {
        let _default = tracing::subscriber::set_default(subscriber);
        let span = tracing::info_span!(
            "tool.dispatch",
            tool = "terminal",
            error = "komut zaman aşımı"
        );
        let _guard = span.enter();
    }
    exporter.try_flush(Duration::from_secs(2)).expect("flush");

    let spans = mock.spans();
    assert_eq!(spans.len(), 1);
    assert_eq!(
        spans[0].error.as_deref(),
        Some("komut zaman aşımı"),
        "`error` alanı hata durumu olarak taşınır"
    );
    let _ = exporter.shutdown(Duration::from_secs(2));
}

#[test]
fn ornekleme_orani_sifir_export_etmez() {
    let (exporter, mock) = mock_exporter();
    let sampler = hermes_observability::otlp::Sampler::new(0.0);
    let layer = TraceLayer::new(Arc::clone(&exporter) as Arc<dyn SpanQueue>).with_sampler(sampler);
    let subscriber = tracing_subscriber::registry().with(layer);
    {
        let _default = tracing::subscriber::set_default(subscriber);
        let span = tracing::info_span!("tool.dispatch", tool = "web");
        let _guard = span.enter();
        let child = tracing::info_span!("agent.loop", iteration = 1);
        let _child = child.enter();
    }
    exporter.try_flush(Duration::from_secs(2)).expect("flush");

    assert!(
        mock.spans().is_empty(),
        "oran 0.0 → hiçbir span export edilmez"
    );
    assert_eq!(exporter.dropped(), 0, "örneklenenmeyen kayıt drop sayılmaz");
    let _ = exporter.shutdown(Duration::from_secs(2));
}

#[test]
fn metrik_export_registry_kayitlarini_tasarir() {
    let (exporter, mock) = mock_exporter();
    let registry = Registry::new();
    registry.counter("tasks.completed").record(42);
    let hist = registry.histogram("tool.dispatch_ms");
    hist.record(10.0);
    hist.record(30.0);
    hist.record(20.0);

    // Registry → kayıt → kuyruk akışı (BatchExporter iki sinyali de taşır).
    for record in registry.export_records() {
        exporter.push_metric(record).expect("yazım");
    }
    exporter.try_flush(Duration::from_secs(2)).expect("flush");

    let metrics = mock.metrics();
    assert_eq!(metrics.len(), 2);
    let counter = metrics
        .iter()
        .find(|m| m.name() == "tasks.completed")
        .expect("sayaç");
    match counter {
        MetricRecord::Counter { value, .. } => assert_eq!(*value, 42),
        other => panic!("Counter bekleniyordu: {other:?}"),
    }
    let histogram = metrics
        .iter()
        .find(|m| m.name() == "tool.dispatch_ms")
        .expect("histogram");
    match histogram {
        MetricRecord::Histogram { percentiles, .. } => {
            assert_eq!(percentiles.count, 3);
            assert_eq!(percentiles.p50, Some(20.0));
            assert_eq!(
                *percentiles,
                Percentiles {
                    count: 3,
                    sum: 60.0,
                    p50: Some(20.0),
                    p95: Some(30.0),
                    p99: Some(30.0),
                }
            );
        }
        other => panic!("Histogram bekleniyordu: {other:?}"),
    }
    let _ = exporter.shutdown(Duration::from_secs(2));
}

#[test]
fn blackhole_stub_davranisi_korunur() {
    // Geriye uyum: `otlp` feature kapalıyken (ve mock'suz senaryolarda)
    // taşıyıcı yolu kara-delik sink ile uçtan uca çalışır; hiçbir ağ
    // yüzeyi derlenmez, hiçbir kayıt kaybolmaz.
    let blackhole = Arc::new(BlackholeSink);
    let exporter = BatchExporter::new(
        quick_batch_config(),
        Arc::clone(&blackhole) as Arc<dyn hermes_observability::otlp::SpanSink>,
        Arc::clone(&blackhole) as Arc<dyn hermes_observability::otlp::MetricSink>,
    )
    .expect("işçi başladı");
    exporter
        .push_span(hermes_observability::otlp::SpanRecord {
            name: "agent.loop".to_owned(),
            span_id: 1,
            parent_span_id: None,
            trace_id: 9,
            start_unix_nano: 0,
            end_unix_nano: 1,
            attributes: vec![],
            error: None,
        })
        .expect("yazım");
    exporter
        .push_metric(MetricRecord::Counter {
            name: "stubs".to_owned(),
            value: 1,
        })
        .expect("yazım");
    exporter.try_flush(Duration::from_secs(2)).expect("flush");
    assert_eq!(exporter.dropped(), 0);
    assert!(exporter.shutdown(Duration::from_secs(2)));
}
