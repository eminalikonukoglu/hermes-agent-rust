//! `tracing` span'larını [`SpanRecord`]'a çeviren subscriber katmanı.
//!
//! # Nasıl çalışır
//!
//! - `on_new_span`: span kimliği örnekleyiciye sorulur
//!   ([`Sampler::decide`], deterministik). Örneklenmeyen span için
//!   **hiç durum tutulmaz** — alan toplama maliyeti örneksiz yolda sıfır.
//!   Örneklenen span için başlangıç zamanı + alanları içeren gizli durum
//!   span extension'ına yazılır; iz kimliği (trace_id) bu anda çözülür:
//!   üst span'ın katman altındaki kaydından miras ya da yeni kök kimlik.
//! - `on_record`: span açıkken sonradan yazılan alanlar duruma eklenir.
//! - `on_close`: durumdan [`SpanRecord`] üretilip [`SpanQueue`]'ye yazılır
//!   (batch kuyruğu); alan adı `error` olan alan varsa span **hata
//!   durumlu** işaretlenir (tracing konvansiyonu).
//!
//! # Örnekler
//!
//! `tests/otlp_offline.rs` içinde tool dispatch / agent loop örnekleri
//! vardır:
//!
//! ```text
//! tool.dispatch (tool="filesystem", args_bytes=…)   → kök span
//! └─ agent.loop (iteration=…)                       → çocuk span
//! ```
//!
//! Çocuk span'lar üstlerinden `trace_id` miras alır; `parent_span_id`
//! yalnız üst de örneklenmişse taşınır (oran örneklemesi süreç-içi
//! olduğundan kopan zincir olasıdır — modül belgesi kapsam notu).

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime};

use tracing::span::Attributes;
use tracing::{Id, Metadata, field::Visit};
use tracing_subscriber::Layer;
use tracing_subscriber::registry::LookupSpan;

use crate::otlp::record::SpanRecord;
use crate::otlp::sampling::{SampleDecision, Sampler};
use crate::otlp::sink::SpanQueue;

/// Span extension'ında taşınan geçici durum.
struct SpanState {
    start_instant: Instant,
    start_wall: SystemTime,
    trace_id: u128,
    attributes: Vec<(String, String)>,
}

/// Alan toplayıcı: `tracing` alanlarını string çiftlerine indirger.
///
/// `Visit` varsayılan metotları no-op olduğundan sayısal/bool alanlar
/// burada açıkça ele alınır (`args_bytes = 128` gibi makro alanları yok
/// olmasın).
struct FieldCollector<'a> {
    target: &'a mut Vec<(String, String)>,
}

impl Visit for FieldCollector<'_> {
    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.target
            .push((field.name().to_owned(), value.to_owned()));
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.target
            .push((field.name().to_owned(), format!("{value:?}")));
    }

    fn record_i64(&mut self, field: &tracing::field::Field, value: i64) {
        self.target
            .push((field.name().to_owned(), value.to_string()));
    }

    fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
        self.target
            .push((field.name().to_owned(), value.to_string()));
    }

    fn record_f64(&mut self, field: &tracing::field::Field, value: f64) {
        self.target
            .push((field.name().to_owned(), value.to_string()));
    }

    fn record_bool(&mut self, field: &tracing::field::Field, value: bool) {
        self.target
            .push((field.name().to_owned(), value.to_string()));
    }
}

/// Yeni kök span'lar için süreç-içi benzersiz iz kimliği üretir.
///
/// Rastgele seed'li iki std hasher + atomik sayacı birleştirir: ek
/// bağımlılık yok, süreç içinde çakışma pratik olarak imkânsız; süreçler
/// arası benzersizlik scope dışıdır (modül belgesi).
fn new_trace_id() -> u128 {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut h1 = RandomState::new().build_hasher();
    let mut h2 = RandomState::new().build_hasher();
    h1.write_u64(counter);
    h2.write_u128(
        u128::from(counter)
            ^ (std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)),
    );
    let id = (u128::from(h1.finish()) << 64) | u128::from(h2.finish());
    if id == 0 {
        1 // OTLP'de 0 geçersiz kimliktir; korunmalı minimum.
    } else {
        id
    }
}

/// Kapanan `tracing` span'larını dışa aktarım kuyruğuna yazan katman.
///
/// Diğer katmanlarla (örn. `fmt`) birleşebilir; hiçbir kaydı yutmaz
/// (yalnız gözlemler). Genel subscriber'a bağlamak için
/// `tracing_subscriber::registry().with(TraceLayer::new(...))`.
pub struct TraceLayer {
    queue: Arc<dyn SpanQueue>,
    sampler: Sampler,
    max_attributes: usize,
}

impl TraceLayer {
    /// Her span'ı örnekleyen, 64 öznitelik sınırlı katman.
    #[must_use]
    pub fn new(queue: Arc<dyn SpanQueue>) -> Self {
        Self {
            queue,
            sampler: Sampler::new(1.0),
            max_attributes: 64,
        }
    }

    /// Örnekleme oranını değiştirir (0.0–1.0).
    #[must_use]
    pub fn with_sampler(mut self, sampler: Sampler) -> Self {
        self.sampler = sampler;
        self
    }

    /// Span başına taşınacak azami öznitelik sayısı (fazlası kırpılır).
    #[must_use]
    pub fn with_max_attributes(mut self, limit: usize) -> Self {
        self.max_attributes = limit.max(1);
        self
    }
}

impl<S> Layer<S> for TraceLayer
where
    S: tracing::Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_new_span(
        &self,
        attrs: &Attributes<'_>,
        id: &Id,
        ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        let Some(span) = ctx.span(id) else {
            return;
        };
        if self.sampler.decide(id.into_u64()) != SampleDecision::RecordAndExport {
            return; // Örneklenmedi: durum yok, alan toplama maliyeti yok.
        }
        // İz kimliği: üst span'ın katman altındaki kaydından miras ya da
        // yeni kök kimliği (üst bu katmandan önce açılmışsa kök sayılır).
        let trace_id = match span.parent() {
            Some(parent) => parent
                .extensions()
                .get::<SpanState>()
                .map(|state| state.trace_id)
                .unwrap_or_else(new_trace_id),
            None => new_trace_id(),
        };

        let mut state = SpanState {
            start_instant: Instant::now(),
            start_wall: SystemTime::now(),
            trace_id,
            attributes: Vec::new(),
        };
        attrs.record(&mut FieldCollector {
            target: &mut state.attributes,
        });
        state.attributes.truncate(self.max_attributes);
        span.extensions_mut().insert(state);
    }

    fn on_record(
        &self,
        span: &Id,
        values: &tracing::span::Record<'_>,
        ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        let Some(span) = ctx.span(span) else {
            return;
        };
        let mut extensions = span.extensions_mut();
        let Some(state) = extensions.get_mut::<SpanState>() else {
            return; // Örneklenmemiş span: sessiz geç.
        };
        values.record(&mut FieldCollector {
            target: &mut state.attributes,
        });
        state.attributes.truncate(self.max_attributes);
    }

    fn on_close(&self, id: Id, ctx: tracing_subscriber::layer::Context<'_, S>) {
        let Some(span) = ctx.span(&id) else {
            return;
        };
        let Some(state) = span.extensions_mut().remove::<SpanState>() else {
            return; // Örneklenmemiş ya da katman sonradan bağlandı.
        };
        let metadata: &Metadata<'_> = span.metadata();
        let mut attributes = state.attributes;
        // Standart öznitelikler: hedef modül + seviye (OTLP tarafında
        // filtreleme/gruplama için kullanılır).
        attributes.push(("target".to_owned(), metadata.target().to_owned()));
        attributes.push(("level".to_owned(), metadata.level().to_string()));
        attributes.truncate(self.max_attributes);

        // Hata konvansiyonu: `error` alanı (bool ya da string) varsa span
        // hata durumlu dışa aktarılır.
        let error = attributes
            .iter()
            .find(|(key, _)| key == "error")
            .and_then(|(_, value)| {
                if value == "true" || value.is_empty() {
                    None
                } else {
                    Some(value.clone())
                }
            });

        let record = SpanRecord {
            name: metadata.name().to_owned(),
            span_id: id.into_u64(),
            parent_span_id: span.parent().map(|parent| parent.id().into_u64()),
            trace_id: state.trace_id,
            start_unix_nano: wall_to_unix_nano(state.start_wall),
            end_unix_nano: {
                let elapsed = state.start_instant.elapsed();
                wall_to_unix_nano(state.start_wall + elapsed)
            },
            attributes,
            error,
        };
        if let Err(err) = self.queue.push_span(record) {
            // Kuyruk kapandıysa kayıt kaçınılmaz olarak düşer; sessizlik
            // yerine uyarı bırakırız (gözlemlenebilirlik teoremi).
            tracing::warn!(error = %err, span = metadata.name(), "telemetri kuyruğuna yazılamadı");
        }
    }
}

/// Duvar saatini unix nanosaniyeye çevirir; geçersiz değerler 0'a düşer.
fn wall_to_unix_nano(time: SystemTime) -> u64 {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn iz_kimligi_sifir_uretilemez() {
        // Sayacın sıfır dönmesi pratik imkânsız; koruma yine de test edilir.
        let id = new_trace_id();
        assert_ne!(id, 0);
        // Aynı turda farklı kimlikler.
        assert_ne!(id, new_trace_id());
    }

    #[test]
    fn duvar_saati_unix_nano_cevirir() {
        let now = SystemTime::now();
        let nano = wall_to_unix_nano(now);
        assert!(nano > 1_700_000_000_000_000_000, "2024 sonrası");
        // Epoch öncesi (kuramsal) → 0.
        assert_eq!(
            wall_to_unix_nano(SystemTime::UNIX_EPOCH - std::time::Duration::from_secs(1)),
            0
        );
    }
}
