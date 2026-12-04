//! OpenTelemetry OTLP dışa aktarım — **Phase 4 stub** (PLAN.md §15).
//!
//! Bu modül bugün yalnız sözleşmeyi sabitler; **feature tanımı da yoktur**
//! (bkz. PLAN.md §13/§14 ve docs/10-adapters.md):
//!
//! - Phase 4'te `otlp` adlı opsiyonel bir Cargo feature açılacaktır
//!   (`opentelemetry` + `opentelemetry-otlp` crate-local bağımlılıklarıyla);
//!   feature kapalıyken crate hiçbir OTLP taşırısı derlemez.
//! - Taşıma hedefi: OTLP/gRPC veya OTLP/HTTP (protobuf), endpoint/başlık
//!   yapılandırması env üzerinden (`OTEL_EXPORTER_OTLP_ENDPOINT` paritesi).
//! - Köprü: [`crate::metrics::Registry::global`] snapshot'ları ile
//!   `tracing` span'ları OTLP span/metric kayıtlarına çevrilecektir.
//!
//! Şimdilik hiçbir kod üretmez: feature tanımlanmadan derlenen bir stub, Phase
//! 4 planının "doc: önce sözleşme" adımıdır.
