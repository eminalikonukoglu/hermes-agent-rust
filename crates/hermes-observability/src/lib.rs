//! HERMES RUST gözlemlenebilirlik: isimli metrikler, tracing kurulumu ve
//! JSON anlık görüntü.
//!
//! Modül haritası (PLAN.md §14 "Güvenlik + observability ilk sürümün
//! parçasıdır", §13 "p50/p95/p99 raporla"):
//!
//! - [`metrics`] — dep'siz isimli sayaç/histogram fasadı, `OnceLock` global
//!   registry ve `serde_json` snapshot (dashboard/tarayıcı hedefi).
//! - [`init_tracing`] — `tracing-subscriber` kurulumu (fmt + env-filter;
//!   crate-local bağımlılık). Crate adı [`otlp`] ise Phase 4'te OpenTelemetry
//!   OTLP dışa aktarımını ekler; bugün yalnız sözleşme belgesidir.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod metrics;
pub mod otlp;

use tracing_subscriber::{EnvFilter, fmt};

pub use metrics::{Counter, Histogram, Percentiles, Registry, counter, histogram, snapshot};

/// Geçersiz/boş env filter verildiğinde kullanılan varsayılan süzgeç.
const DEFAULT_FILTER: &str = "warn";

/// tracing-subscriber'ı kurar: `fmt` katmanı + `RUST_LOG` tarzı env filter.
///
/// - `env_filter` geçersizse [`DEFAULT_FILTER`] ile düşer (sessiz bozulma yok:
///   dönüş değeri kurulumun gerçekleşip gerçekleşmediğini söyler).
/// - Global subscriber zaten kurulmuşsa hiçbir şey yapmaz ve `false` döner;
///   tekrar çağrı güvenlidir (testler ve çoklu başlatma için).
#[must_use]
pub fn init_tracing(env_filter: &str) -> bool {
    let filter = EnvFilter::try_new(env_filter).unwrap_or_else(|_| EnvFilter::new(DEFAULT_FILTER));
    fmt().with_env_filter(filter).try_init().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tek testte hem kurulum hem idempotentlik doğrulanır: global subscriber
    /// durumu test ikili içinde tek olduğundan iki ayrı test fonksiyonu
    /// paralel çalışmada yarış yaratırdı.
    #[test]
    fn init_tracing_kurulum_ve_idempotentlik() {
        // İlk çağrı geçersiz süzgeçle: DEFAULT_FILTER'a düşüp kurulumu tamamlar.
        assert!(
            init_tracing("geçersiz===filitre@@@"),
            "geçersiz süzgeç defaulta düşüp kurmalı"
        );
        // İkinci çağrı: zaten kurulu → değiştirmez, false döner.
        assert!(
            !init_tracing("info"),
            "ikinci init_tracing kurulumu idempotent olmalı"
        );
    }
}
