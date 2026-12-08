//! Senaryo 6 — 1 saat kesintisiz çalışma: RAM (working set) ve latency
//! stabilite örneklemesi (PLAN §13 senaryo 6).
//!
//! # Ölçüm yöntemi
//!
//! Mock provider ile tam turn hattı (plan → gateway → checkpoint) sabit
//! tick aralığında tekrarlanır; her örnekte:
//!
//! - tur gecikmesi (ms),
//! - sürecin RAM working set'i ([`memory_stats`]; Windows'ta
//!   GetProcessMemoryInfo/WorkingSetSize, Linux/macOS'ta RSS — safe API,
//!   workspace `unsafe_code = forbid` kuralı nedeniyle doğrudan FFI yok),
//!
//! Rapor sürümlenebilir JSON'dur (`schema` etiketiyle) ve iki-yarı
//! karşılaştırmasıyla latency drift yüzdesini, RSS büyüme hızını
//! (MB/saat) türetir.
//!
//! Checkpoint açık profil: her tur gerçek checkpoint yazımı da ölçülür;
//! geçici dizin koşum sonunda kaldırılır.

use std::time::{Duration, Instant};

use serde::Serialize;

use super::{BenchMeta, bench_meta, iso8601_utc, percentiles_of};
use crate::checkpoint::FileCheckpointStore;
use crate::config::RuntimeConfig;
use crate::runtime::Runtime;

/// Rapor şema etiketi (sürümlenebilir JSON; id listesi docs/16 §3.3'te).
pub const STABILITY_SCHEMA: &str = "hermes-longrun-report/v1";

/// 1 MB'in bayt karşılığı (RSS büyüme hızı dönüşümü).
const BYTES_PER_MIB: f64 = 1_048_576.0;

// ---------------------------------------------------------------------------
// Parametreler
// ---------------------------------------------------------------------------

/// Senaryo 6 parametreleri.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct StabilityParams {
    /// Toplam koşum süresi (saniye). Standart ölçek 1 saattir (3600).
    pub duration_secs: u64,
    /// Örnekleme tick aralığı (ms); her tick bir örnek (bir turn).
    pub tick_ms: u64,
    /// Checkpoint açık mı? (`true`: her tur gerçek checkpoint yazımı
    /// ölçülür; geçici dizin kullanılır.)
    pub checkpoint: bool,
}

impl StabilityParams {
    /// Standart ölçek: 1 saat, 500 ms tick (≈7.200 örnek), checkpoint açık.
    #[must_use]
    pub const fn standard() -> Self {
        Self {
            duration_secs: 3_600,
            tick_ms: 500,
            checkpoint: true,
        }
    }

    /// CI/test ölçeği: 1 saniye, 100 ms tick (≈10 örnek), checkpoint kapalı.
    #[must_use]
    pub const fn brief() -> Self {
        Self {
            duration_secs: 1,
            tick_ms: 100,
            checkpoint: false,
        }
    }
}

// ---------------------------------------------------------------------------
// Rapor tipleri
// ---------------------------------------------------------------------------

/// Tek örnekleme kaydı: tur gecikmesi + anlık working set.
#[derive(Debug, Clone, Serialize)]
pub struct StabilitySample {
    /// Koşum başlangıcından itibaren geçen süre (ms).
    pub t_offset_ms: u64,
    /// Bu tick'te tamamlanan turn gecikmesi (ms).
    pub turn_latency_ms: f64,
    /// Sürecin RAM working set'i (bayt); platform desteği yoksa `None`.
    pub rss_bytes: Option<u64>,
}

/// Senaryo 6 raporu (sürümlenebilir JSON).
#[derive(Debug, Clone, Serialize)]
pub struct StabilityReport {
    /// Şema etiketi.
    pub schema: &'static str,
    /// Çalışma ortamı notu.
    pub meta: BenchMeta,
    /// Koşum parametreleri.
    pub params: StabilityParams,
    /// Koşum başlangıcı (UTC).
    pub started_at_utc: String,
    /// Koşum bitişi (UTC).
    pub ended_at_utc: String,
    /// Tamamlanan turn sayısı.
    pub turns_completed: usize,
    /// Hata ile kapanan/kesilen turn sayısı.
    pub turns_failed: usize,
    /// Checkpoint yazım hatası sayısı (turn sonucunu etkilemez).
    pub checkpoint_errors: usize,
    /// Ham örnekler (koşum sırasıyla).
    pub samples: Vec<StabilitySample>,
    /// Turn gecikmesi p50 (ms; nearest-rank).
    pub latency_p50_ms: f64,
    /// Turn gecikmesi p95 (ms).
    pub latency_p95_ms: f64,
    /// Turn gecikmesi p99 (ms).
    pub latency_p99_ms: f64,
    /// İlk yarı p50 (ms) — drift türevinin tabanı.
    pub latency_first_half_p50_ms: f64,
    /// İkinci yarı p50 (ms).
    pub latency_second_half_p50_ms: f64,
    /// Latency drift yüzdesi: `(ikinci_yarı_p50 − ilk_yarı_p50) / ilk_yarı_p50 × 100`.
    pub latency_drift_pct: f64,
    /// İlk örneğin RSS'i (bayt; ölçülemediyse `None`).
    pub rss_first_bytes: Option<u64>,
    /// Son örneğin RSS'i (bayt).
    pub rss_last_bytes: Option<u64>,
    /// Koşumdaki en büyük RSS (bayt).
    pub rss_max_bytes: Option<u64>,
    /// Son − ilk RSS farkı (bayt; negatif değer küçülmedir).
    pub rss_growth_bytes: Option<i64>,
    /// RSS büyüme hızı (MB/saat); 1 saatlik koşuda doğrudan okunur.
    pub rss_growth_mb_per_hour: Option<f64>,
}

impl StabilityReport {
    /// Markdown özeti (BENCHMARKS.md §5 disiplini: yüzdelikler + kaynak).
    #[must_use]
    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str("## Senaryo 6 — uzun koşu stabilitesi (1 saat profili)\n\n");
        out.push_str(&format!(
            "> Ortam: {} / {} · profil: {} · çekirdek: {} · {}\n",
            self.meta.os,
            self.meta.arch,
            self.meta.profile,
            self.meta.parallelism,
            self.meta.generated_at_utc
        ));
        out.push_str(&format!(
            "> Süre: {} sn · tick: {} ms · örnek: {} · turn tamamlandı/hata: {}/{} · \
             checkpoint: {}\n\n",
            self.params.duration_secs,
            self.params.tick_ms,
            self.samples.len(),
            self.turns_completed,
            self.turns_failed,
            if self.params.checkpoint {
                "açık"
            } else {
                "kapalı"
            }
        ));
        out.push_str("| Metrik | Değer |\n| --- | --- |\n");
        out.push_str(&format!(
            "| Turn gecikmesi p50/p95/p99 (ms) | {:.3} / {:.3} / {:.3} |\n",
            self.latency_p50_ms, self.latency_p95_ms, self.latency_p99_ms
        ));
        out.push_str(&format!(
            "| İlk yarı p50 → ikinci yarı p50 (ms) | {:.3} → {:.3} |\n",
            self.latency_first_half_p50_ms, self.latency_second_half_p50_ms
        ));
        out.push_str(&format!(
            "| Latency drift (%) | {:+.3} |\n",
            self.latency_drift_pct
        ));
        if let (Some(first), Some(last)) = (self.rss_first_bytes, self.rss_last_bytes) {
            out.push_str(&format!(
                "| Working set ilk/son/max (MB) | {:.1} / {:.1} / {:.1} |\n",
                first as f64 / BYTES_PER_MIB,
                last as f64 / BYTES_PER_MIB,
                self.rss_max_bytes.unwrap_or(last) as f64 / BYTES_PER_MIB
            ));
            out.push_str(&format!(
                "| Working set büyüme (MB/saat) | {:+.3} |\n",
                self.rss_growth_mb_per_hour.unwrap_or(0.0)
            ));
        } else {
            out.push_str("| Working set | bu platformda ölçülemedi |\n");
        }
        out.push_str(&format!(
            "| Checkpoint yazım hatası | {} |\n",
            self.checkpoint_errors
        ));
        out
    }

    /// JSON serileştirmesi (pretty; ham örnekler dâhil).
    ///
    /// # Hatalar
    /// Serileştirme hatası (pratikte oluşmaz).
    pub fn to_json(&self) -> anyhow::Result<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }
}

// ---------------------------------------------------------------------------
// Ölçüm hattı
// ---------------------------------------------------------------------------

/// Sürecin RAM working set'i (bayt); platform desteği yoksa `None`.
///
/// [`memory_stats`] safe sarmalayıcı kullanılır: Windows'ta
/// GetProcessMemoryInfo/WorkingSetSize, Linux/macOS'ta RSS. Ölçüm
/// yokluğu raporda `null` olarak dürüstçe taşınır (uydurulmaz).
fn working_set_bytes() -> Option<u64> {
    memory_stats::memory_stats().and_then(|stats| u64::try_from(stats.physical_mem).ok())
}

/// Senaryo 6'yı koşar: sabit tick aralığında mock-provider turn'leri;
/// her örnek tur gecikmesi + working set taşır.
///
/// Checkpoint açıkken geçici bir dizin kullanılır ve koşum sonunda
/// kaldırılır (temizlik best-effort'tur; kalan dizin ölçümü etkilemez).
///
/// # Hatalar
/// Geçersiz parametreler (süre < 1 sn, tick < 10 ms), yetersiz örnek sayısı
/// veya runtime kurulum arızası.
pub async fn run_stability_scenario(params: StabilityParams) -> anyhow::Result<StabilityReport> {
    anyhow::ensure!(
        params.duration_secs >= 1,
        "koşum süresi en az 1 saniye olmalı (gelen: {})",
        params.duration_secs
    );
    anyhow::ensure!(
        params.tick_ms >= 10,
        "tick aralığı en az 10 ms olmalı (gelen: {})",
        params.tick_ms
    );

    let started_epoch_ms = epoch_ms_now();
    let started = Instant::now();

    // Checkpoint açıkken geçici dizin: store lazy oluşturur, biz yine de
    // burada kurarız (dizin yoksa ilk save hatası örneklemeye karışmasın).
    let checkpoint_root = if params.checkpoint {
        let dir = std::env::temp_dir().join(format!(
            "hermes-longrun-{}-{started_epoch_ms}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir)?;
        Some(dir)
    } else {
        None
    };

    // Store deterministik enjekte edilir: HERMES_DB env'i senaryoyu
    // saptıramaz (test/bench kompozisyon kuralı).
    let checkpoints = checkpoint_root.as_ref().map(|dir| {
        std::sync::Arc::new(FileCheckpointStore::new(dir))
            as std::sync::Arc<dyn hermes_agent::CheckpointStore>
    });
    let runtime = Runtime::from_parts_with_checkpoints(
        RuntimeConfig::default(),
        crate::gateway::RuntimeModelGateway::mock(),
        crate::tool_runtime::RuntimeToolRuntime::auto_approving(std::sync::Arc::new(
            hermes_tools::ToolRegistry::new(),
        )),
        checkpoints,
    );

    let mut samples: Vec<StabilitySample> = Vec::new();
    let mut turns_completed = 0usize;
    let mut turns_failed = 0usize;
    let mut checkpoint_errors = 0usize;

    loop {
        let tick_started = Instant::now();
        let at = Instant::now();
        let session = format!("longrun-{}", samples.len());
        match runtime
            .run_turn(&session, "uzun koşu stabilite örneği")
            .await
        {
            Ok(report) => {
                if report.is_failed() {
                    turns_failed += 1;
                } else {
                    turns_completed += 1;
                }
                if report.checkpoint_error.is_some() {
                    checkpoint_errors += 1;
                }
            }
            Err(err) => {
                // Loop içsel tutarlılık hatası nadir ve ölümcül değildir:
                // örnek kaydı düşmez, koşum sürer; hata sayacı raporlanır.
                tracing::warn!(error = %err, "uzun koşu turu beklenmedik hatayla kapandı");
                turns_failed += 1;
            }
        }
        let turn_latency_ms = at.elapsed().as_secs_f64() * 1_000.0;
        let t_offset_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        samples.push(StabilitySample {
            t_offset_ms,
            turn_latency_ms,
            rss_bytes: working_set_bytes(),
        });

        // Tick hizası: iş süresi tick'i aşarsa bekleme yapılmaz (örnek
        // yoğunluğu düşer; süre disiplini korunur).
        let tick_elapsed_ms = u64::try_from(tick_started.elapsed().as_millis()).unwrap_or(0);
        if tick_elapsed_ms < params.tick_ms
            && started.elapsed() < Duration::from_secs(params.duration_secs)
        {
            tokio::time::sleep(Duration::from_millis(params.tick_ms - tick_elapsed_ms)).await;
        }
        if started.elapsed() >= Duration::from_secs(params.duration_secs) {
            break;
        }
    }

    let ended_epoch_ms = epoch_ms_now();

    // Temizlik (best-effort): koşum dizinleri geride bırakılmaz.
    if let Some(dir) = &checkpoint_root {
        let _ = std::fs::remove_dir_all(dir);
    }

    let latencies: Vec<f64> = samples
        .iter()
        .map(|sample| sample.turn_latency_ms)
        .collect();
    anyhow::ensure!(
        latencies.len() >= 2,
        "uzun koşu örneklemesi yetersiz ({} örnek): tick'i küçültün",
        latencies.len()
    );
    let (latency_p50_ms, latency_p95_ms, latency_p99_ms) = percentiles_of(&latencies)?;

    let mid = latencies.len() / 2;
    let (latency_first_half_p50_ms, _, _) = percentiles_of(&latencies[..mid])?;
    let (latency_second_half_p50_ms, _, _) = percentiles_of(&latencies[mid..])?;
    let latency_drift_pct = if latency_first_half_p50_ms > 0.0 {
        (latency_second_half_p50_ms - latency_first_half_p50_ms) / latency_first_half_p50_ms * 100.0
    } else {
        0.0
    };

    // RSS istatistikleri: platform desteği yoksa alanlar `None` kalır.
    let rss_values: Vec<u64> = samples
        .iter()
        .filter_map(|sample| sample.rss_bytes)
        .collect();
    let (rss_first_bytes, rss_last_bytes, rss_max_bytes, rss_growth_bytes, rss_growth_mb_per_hour) =
        if rss_values.is_empty() {
            (None, None, None, None, None)
        } else {
            let first = rss_values[0];
            let last = rss_values[rss_values.len() - 1];
            let max = rss_values.iter().copied().max().unwrap_or(first);
            let growth =
                i64::try_from(last).unwrap_or(i64::MAX) - i64::try_from(first).unwrap_or(0);
            let elapsed_ms = ended_epoch_ms.saturating_sub(started_epoch_ms).max(1);
            let hours = elapsed_ms as f64 / 3_600_000.0;
            let rate = growth as f64 / BYTES_PER_MIB / hours;
            (Some(first), Some(last), Some(max), Some(growth), Some(rate))
        };

    Ok(StabilityReport {
        schema: STABILITY_SCHEMA,
        meta: bench_meta(),
        params,
        started_at_utc: iso8601_utc(started_epoch_ms),
        ended_at_utc: iso8601_utc(ended_epoch_ms),
        turns_completed,
        turns_failed,
        checkpoint_errors,
        samples,
        latency_p50_ms,
        latency_p95_ms,
        latency_p99_ms,
        latency_first_half_p50_ms,
        latency_second_half_p50_ms,
        latency_drift_pct,
        rss_first_bytes,
        rss_last_bytes,
        rss_max_bytes,
        rss_growth_bytes,
        rss_growth_mb_per_hour,
    })
}

/// Şimdiki zaman (unix epoch ms).
fn epoch_ms_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Testler (kısa ölçek; offline)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[tokio::test]
    async fn brief_run_samples_latency_and_working_set() {
        let report = run_stability_scenario(StabilityParams::brief())
            .await
            .unwrap();

        assert_eq!(report.schema, STABILITY_SCHEMA);
        assert!(
            report.samples.len() >= 5,
            "1 sn / 100 ms tick ≈10 örnek üretmeli (gelen: {})",
            report.samples.len()
        );
        assert_eq!(
            report.turns_completed + report.turns_failed,
            report.samples.len()
        );
        assert!(report.turns_completed >= 1, "mock turn'ler tamamlanmalı");

        for sample in &report.samples {
            assert!(sample.turn_latency_ms > 0.0, "tur gecikmesi pozitif olmalı");
            if sample.rss_bytes.is_none() {
                // Yalnız platform desteği yoksa `None` taşınır; bu test
                // makinesinde (Windows) destek vardır — None geçmez.
                #[cfg(windows)]
                panic!("Windows'ta working set ölçülemedi");
            }
        }

        // Yüzdelikler tutarlı.
        assert!(report.latency_p50_ms > 0.0);
        assert!(report.latency_p95_ms >= report.latency_p50_ms);
        assert!(report.latency_p99_ms >= report.latency_p95_ms);
        assert!(
            report.latency_second_half_p50_ms.is_finite()
                && report.latency_first_half_p50_ms.is_finite()
        );

        // Working set istatistikleri (Windows'ta ölçülür).
        if let (Some(first), Some(last)) = (report.rss_first_bytes, report.rss_last_bytes) {
            assert!(first > 0);
            assert!(last > 0);
            assert!(report.rss_max_bytes.unwrap_or(last) >= last.min(first));
            assert!(report.rss_growth_mb_per_hour.unwrap_or(0.0).is_finite());
        }

        // Sürümlenebilir JSON: şema + örnekler.
        let json: serde_json::Value = serde_json::from_str(&report.to_json().unwrap()).unwrap();
        assert_eq!(json["schema"], STABILITY_SCHEMA);
        assert!(json["samples"].as_array().unwrap().len() >= 5);
        assert!(json["started_at_utc"].as_str().unwrap().ends_with('Z'));

        let markdown = report.to_markdown();
        assert!(markdown.contains("Senaryo 6"));
        assert!(markdown.contains("Latency drift"));
    }

    #[tokio::test]
    async fn checkpointed_profile_reports_zero_checkpoint_errors() {
        // Checkpoint açık kısa profil: her tur gerçek checkpoint yazımı
        // çalışır; hata sayacı 0 kalmalı (temp dizin temizlenir). Süre 2 sn:
        // ilk turdaki dosya-sistemi/AV tarama gecikmeleri tek örneklik
        // penceresi bırakmasın (1 sn'de flaky gözlendi).
        let params = StabilityParams {
            duration_secs: 2,
            tick_ms: 100,
            checkpoint: true,
        };
        let report = run_stability_scenario(params).await.unwrap();
        assert!(
            report.samples.len() >= 2,
            "2 sn / 100 ms tick en az birkaç örnek üretmeli (gelen: {})",
            report.samples.len()
        );
        assert_eq!(
            report.checkpoint_errors,
            0,
            "checkpoint açık profilde yazım hatası beklenmez: {}",
            report.samples.len()
        );
    }

    #[test]
    fn invalid_params_fail_loudly() {
        // Süre < 1 sn red.
        let error = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(run_stability_scenario(StabilityParams {
                duration_secs: 0,
                tick_ms: 100,
                checkpoint: false,
            }))
            .unwrap_err();
        assert!(error.to_string().contains("1 saniye"));

        // Tick < 10 ms red.
        let error = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(run_stability_scenario(StabilityParams {
                duration_secs: 1,
                tick_ms: 5,
                checkpoint: false,
            }))
            .unwrap_err();
        assert!(error.to_string().contains("10 ms"));
    }
}
