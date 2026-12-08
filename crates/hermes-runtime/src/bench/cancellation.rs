//! Senaryo 10 — Cancellation ve recovery: iptal + kurtarma yolunun
//! gecikme profili (PLAN §13 senaryo 10).
//!
//! # Ölçüm yöntemi
//!
//! - **İptal gecikmesi:** asılı provider ([`FaultStep::Hold`]) içindeki
//!   turn, sabit gecikme sonrasında dışarıdan iptal edilir
//!   ([`Runtime::run_turn_cancellable`]); ölçülen büyüklük, iptal
//!   sinyalinden turn dönüşüne kadarki süredir (`cancel_signal_to_return_ms`).
//!   Agent loop iptal noktalarında `tokio::select!` ile bekleyen model
//!   çağrısını düşürür — bu senaryo o davranışın uçtan uca gecikmesini
//!   örnekler.
//! - **Kurtarma:** iptal edilen turn'in checkpoint'i yeniden yüklenir
//!   (bütünlük), ardından aynı session'da sağlıklı bir turn koşar;
//!   `restart_complete_ms` kurtarma gecikmesidir.
//!
//! Probe'lar checkpoint KAPALI koşar (yalnız loop gecikmesi ölçülür);
//! kurtarma probe'u checkpoint AÇIK koşar (kalıcılık bütünlüğü dâhil).

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hermes_agent::{CheckpointStore, TurnEvent};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use super::{BenchMeta, bench_meta, percentiles_of};
use crate::checkpoint::FileCheckpointStore;
use crate::config::RuntimeConfig;
use crate::mock::{FaultProvider, FaultStep, MockModelProvider};
use crate::runtime::Runtime;
use crate::{RuntimeModelGateway, RuntimeToolRuntime};

/// Rapor şema etiketi (sürümlenebilir JSON; id listesi docs/16 §3.3'te).
pub const CANCELLATION_SCHEMA: &str = "hermes-cancel-report/v1";

// ---------------------------------------------------------------------------
// Parametreler
// ---------------------------------------------------------------------------

/// Senaryo 10 parametreleri.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct CancellationParams {
    /// İptal probe sayısı (her probe bir gecikme örneği).
    pub probes: usize,
    /// Birincil hedefin asılma süresi (ms); iptal bunun içinde gelir.
    pub hold_ms: u64,
    /// İptal sinyalinin turn başlangıcından kaç ms sonra gönderileceği.
    pub cancel_after_ms: u64,
    /// Kurtarma probe'u koşulsun mu? (checkpoint yeniden yükleme + restart)
    pub checkpoint_recovery: bool,
}

impl CancellationParams {
    /// Standart ölçek: 5 probe; asılı 5 sn, iptal 100 ms'de.
    #[must_use]
    pub const fn standard() -> Self {
        Self {
            probes: 5,
            hold_ms: 5_000,
            cancel_after_ms: 100,
            checkpoint_recovery: true,
        }
    }

    /// CI/test ölçeği: 2 probe; asılı 600 ms, iptal 50 ms'de.
    #[must_use]
    pub const fn brief() -> Self {
        Self {
            probes: 2,
            hold_ms: 600,
            cancel_after_ms: 50,
            checkpoint_recovery: true,
        }
    }
}

// ---------------------------------------------------------------------------
// Rapor tipleri
// ---------------------------------------------------------------------------

/// Tek iptal probe'u sonucu.
#[derive(Debug, Clone, Serialize)]
pub struct CancelProbeResult {
    /// İptal sinyalinden turn dönüşüne kadar geçen süre (ms; checkpoint
    /// yazımı dâhildir — probe'lar checkpoint kapalı koşar).
    pub cancel_signal_to_return_ms: f64,
    /// Turn `TurnCancelled` event'iyle kapandı mı?
    pub turn_cancelled_event: bool,
}
/// Kurtarma probe'u sonucu (checkpoint açık profil).
#[derive(Debug, Clone, Serialize)]
pub struct RecoveryResult {
    /// İptal edilen turn'in checkpoint'i yeniden yüklendi mi?
    pub checkpoint_reloaded: bool,
    /// Checkpoint yeniden yükleme gecikmesi (ms).
    pub checkpoint_reload_ms: f64,
    /// İptal sonrası sağlıklı turn'in tamamlanma gecikmesi (ms).
    pub restart_complete_ms: f64,
    /// Restart turn'i `TurnCompleted` ile kapandı mı?
    pub restart_completed: bool,
}

/// Senaryo 10 raporu (sürümlenebilir JSON).
#[derive(Debug, Clone, Serialize)]
pub struct CancellationReport {
    /// Şema etiketi.
    pub schema: &'static str,
    /// Çalışma ortamı notu.
    pub meta: BenchMeta,
    /// Koşum parametreleri.
    pub params: CancellationParams,
    /// Probe sonuçları (koşum sırasıyla).
    pub probes: Vec<CancelProbeResult>,
    /// İptal gecikmesi p50 (ms; nearest-rank).
    pub cancel_latency_p50_ms: f64,
    /// İptal gecikmesi p95 (ms).
    pub cancel_latency_p95_ms: f64,
    /// İptal gecikmesi p99 (ms).
    pub cancel_latency_p99_ms: f64,
    /// Kurtarma probe'u (`checkpoint_recovery = false` ise `None`).
    pub recovery: Option<RecoveryResult>,
}

impl CancellationReport {
    /// Markdown özeti (BENCHMARKS.md §5 disiplini: yüzdelikler + kaynak).
    #[must_use]
    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str("## Senaryo 10 — cancellation ve recovery\n\n");
        out.push_str(&format!(
            "> Ortam: {} / {} · profil: {} · çekirdek: {} · {}\n",
            self.meta.os,
            self.meta.arch,
            self.meta.profile,
            self.meta.parallelism,
            self.meta.generated_at_utc
        ));
        out.push_str(&format!(
            "> Probe: {} · asılı: {} ms · iptal anı: {} ms · kurtarma: {}\n\n",
            self.params.probes,
            self.params.hold_ms,
            self.params.cancel_after_ms,
            if self.params.checkpoint_recovery {
                "checkpoint açık"
            } else {
                "kapalı"
            }
        ));
        out.push_str("| Metrik | Değer |\n| --- | --- |\n");
        out.push_str(&format!(
            "| İptal gecikmesi p50/p95/p99 (ms) | {:.3} / {:.3} / {:.3} |\n",
            self.cancel_latency_p50_ms, self.cancel_latency_p95_ms, self.cancel_latency_p99_ms
        ));
        for (index, probe) in self.probes.iter().enumerate() {
            out.push_str(&format!(
                "| Probe {} — TurnCancelled event | {} |\n",
                index + 1,
                if probe.turn_cancelled_event {
                    "true"
                } else {
                    "false"
                }
            ));
        }
        if let Some(recovery) = &self.recovery {
            out.push_str(&format!(
                "| Checkpoint yeniden yükleme (ms) | {:.3} ({}) |\n",
                recovery.checkpoint_reload_ms,
                if recovery.checkpoint_reloaded {
                    "başarılı"
                } else {
                    "BAŞARISIZ"
                }
            ));
            out.push_str(&format!(
                "| Restart tamamlanma (ms) | {:.3} ({}) |\n",
                recovery.restart_complete_ms,
                if recovery.restart_completed {
                    "tamamlandı"
                } else {
                    "TAMAMLANMADI"
                }
            ));
        }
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

/// İptal profili için runtime kurar: asılı provider + boş tool registry;
/// `checkpoints` AÇIK enjekte edilir (HERMES_DB env'i senaryoyu saptıramaz).
fn cancelling_runtime(
    hold_ms: u64,
    checkpoints: Option<Arc<dyn hermes_agent::CheckpointStore>>,
) -> Runtime {
    let provider = FaultProvider::new(
        "arıza birincil hedefi (asılı)",
        vec![FaultStep::Hold { hold_ms }],
    );
    let config = RuntimeConfig::default();
    Runtime::from_parts_with_checkpoints(
        config,
        RuntimeModelGateway::from_provider(Arc::new(provider)),
        RuntimeToolRuntime::auto_approving(Arc::new(hermes_tools::ToolRegistry::new())),
        checkpoints,
    )
}

/// Kurtarma probe'u: iptal → checkpoint reload → sağlıklı restart.
async fn recovery_probe(params: CancellationParams) -> anyhow::Result<RecoveryResult> {
    let epoch_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0);
    let checkpoint_root =
        std::env::temp_dir().join(format!("hermes-cancel-{}-{epoch_ms}", std::process::id()));
    std::fs::create_dir_all(&checkpoint_root)?;
    let store: Arc<dyn hermes_agent::CheckpointStore> =
        Arc::new(FileCheckpointStore::new(&checkpoint_root));

    // 1) Asılı turn: iptal edilir; kısmi transcript checkpoint'e yazılır.
    {
        let runtime = cancelling_runtime(params.hold_ms, Some(Arc::clone(&store)));
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let handle = tokio::spawn(async move {
            runtime
                .run_turn_cancellable("sess-recovery", "kurtarma profili", token)
                .await
        });
        tokio::time::sleep(Duration::from_millis(params.cancel_after_ms)).await;
        cancel.cancel();
        let report = handle
            .await
            .map_err(|err| anyhow::anyhow!("kurtarma iptal görevi: {err}"))??;
        anyhow::ensure!(
            report
                .events
                .iter()
                .any(|event| matches!(event, TurnEvent::TurnCancelled)),
            "kurtarma ön koşulu: turn iptal edilmeli"
        );
    }

    // 2) Checkpoint yeniden yükleme (bütünlük kanıtı).
    let at = Instant::now();
    let store_reader = FileCheckpointStore::new(&checkpoint_root);
    let reloaded = store_reader
        .load("sess-recovery")
        .await
        .map_err(|err| anyhow::anyhow!("checkpoint okuma arızası: {err}"))?;
    let checkpoint_reload_ms = at.elapsed().as_secs_f64() * 1_000.0;
    anyhow::ensure!(
        reloaded.is_some(),
        "iptal edilen turn'in checkpoint'i bulunamadı: {checkpoint_root:?}"
    );

    // 3) Sağlıklı restart: aynı session, mock provider.
    let restart_at = Instant::now();
    let config = RuntimeConfig::default();
    let runtime = Runtime::from_parts_with_checkpoints(
        config,
        RuntimeModelGateway::from_provider(Arc::new(MockModelProvider::new())),
        RuntimeToolRuntime::auto_approving(Arc::new(hermes_tools::ToolRegistry::new())),
        Some(Arc::clone(&store)),
    );
    let restarted = runtime
        .run_turn_cancellable(
            "sess-recovery",
            "kurtarma sonrası tur",
            CancellationToken::new(),
        )
        .await?;
    let restart_complete_ms = restart_at.elapsed().as_secs_f64() * 1_000.0;
    anyhow::ensure!(
        restarted.is_completed(),
        "kurtarma turn'i tamamlanmalı (gelen event'ler: {:?})",
        restarted.events
    );

    // Temizlik (best-effort).
    let _ = std::fs::remove_dir_all(&checkpoint_root);

    Ok(RecoveryResult {
        checkpoint_reloaded: true,
        checkpoint_reload_ms,
        restart_complete_ms,
        restart_completed: restarted.is_completed(),
    })
}

/// Senaryo 10'u koşar: iptal probe'ları + (isteğe bağlı) kurtarma probe'u.
///
/// # Hatalar
/// Geçersiz parametreler (probe < 1, iptal anı asılma penceresi dışında),
/// probe görev arızası veya turn'in `TurnCancelled` ile KAPANMAMASI.
pub async fn run_cancellation_scenario(
    params: CancellationParams,
) -> anyhow::Result<CancellationReport> {
    anyhow::ensure!(params.probes >= 1, "probe sayısı en az 1 olmalı");
    anyhow::ensure!(
        params.cancel_after_ms < params.hold_ms,
        "iptal anı ({} ms) asılma penceresinin ({}) içinde kalmalı; aksi halde \
         turn iptalden önce tamamlanır ve senaryo ölçmez",
        params.cancel_after_ms,
        params.hold_ms
    );
    let meta = bench_meta();

    let mut probes = Vec::with_capacity(params.probes);
    for index in 0..params.probes {
        // Her probe taze runtime/provider kullanır (sayaç ve script temiz).
        let runtime = cancelling_runtime(params.hold_ms, None);
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let handle = tokio::spawn(async move {
            runtime
                .run_turn_cancellable("sess-cancel", "iptal profili örneği", token)
                .await
        });
        tokio::time::sleep(Duration::from_millis(params.cancel_after_ms)).await;
        let at = Instant::now();
        cancel.cancel();
        let report = handle
            .await
            .map_err(|err| anyhow::anyhow!("iptal probe görevi: {err}"))??;
        let cancel_signal_to_return_ms = at.elapsed().as_secs_f64() * 1_000.0;
        anyhow::ensure!(
            report
                .events
                .iter()
                .any(|event| matches!(event, TurnEvent::TurnCancelled)),
            "probe {index}: turn TurnCancelled ile kapanmalı (iptal senaryosu bozuk)"
        );
        probes.push(CancelProbeResult {
            cancel_signal_to_return_ms,
            turn_cancelled_event: true,
        });
    }

    let latencies: Vec<f64> = probes
        .iter()
        .map(|probe| probe.cancel_signal_to_return_ms)
        .collect();
    let (cancel_latency_p50_ms, cancel_latency_p95_ms, cancel_latency_p99_ms) =
        percentiles_of(&latencies)?;

    let recovery = if params.checkpoint_recovery {
        Some(recovery_probe(params).await?)
    } else {
        None
    };

    Ok(CancellationReport {
        schema: CANCELLATION_SCHEMA,
        meta,
        params,
        probes,
        cancel_latency_p50_ms,
        cancel_latency_p95_ms,
        cancel_latency_p99_ms,
        recovery,
    })
}

// ---------------------------------------------------------------------------
// Testler (kısa ölçek; offline)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[tokio::test]
    async fn brief_probes_cancel_inside_hold_window_and_recover() {
        let report = run_cancellation_scenario(CancellationParams::brief())
            .await
            .unwrap();

        assert_eq!(report.schema, CANCELLATION_SCHEMA);
        assert_eq!(report.probes.len(), 2);
        for probe in &report.probes {
            assert!(probe.turn_cancelled_event, "TurnCancelled event beklenir");
            assert!(
                probe.cancel_signal_to_return_ms > 0.0,
                "gecikme pozitif olmalı"
            );
            // İptal sinyali turn'i asılma penceresinin ÇOK içinde kapatmalı:
            // gecikme hold süresinin altında kalır (select! bekleyen çağrıyı
            // düşürür; asılma süresi boyunca beklenmez).
            assert!(
                probe.cancel_signal_to_return_ms < 600.0,
                "iptal gecikmesi hold penceresinden küçük olmalı: {:.3}",
                probe.cancel_signal_to_return_ms
            );
        }
        assert!(report.cancel_latency_p95_ms >= report.cancel_latency_p50_ms);
        assert!(report.cancel_latency_p99_ms >= report.cancel_latency_p95_ms);

        // Kurtarma probe'u: checkpoint reload + sağlıklı restart.
        let recovery = report
            .recovery
            .as_ref()
            .expect("brief profilde kurtarma açık");
        assert!(
            recovery.checkpoint_reloaded,
            "checkpoint yeniden yüklenmeli"
        );
        assert!(recovery.checkpoint_reload_ms >= 0.0);
        assert!(recovery.restart_completed, "restart turn'i tamamlanmalı");
        assert!(recovery.restart_complete_ms > 0.0);

        let json: serde_json::Value = serde_json::from_str(&report.to_json().unwrap()).unwrap();
        assert_eq!(json["schema"], CANCELLATION_SCHEMA);
        assert_eq!(json["probes"].as_array().unwrap().len(), 2);
        assert!(json["recovery"].is_object());

        let markdown = report.to_markdown();
        assert!(markdown.contains("Senaryo 10"));
        assert!(markdown.contains("İptal gecikmesi"));
        assert!(markdown.contains("Restart tamamlanma"));
    }

    #[tokio::test]
    async fn invalid_params_fail_loudly() {
        // İptal anı asılma penceresi dışında: red.
        let error = run_cancellation_scenario(CancellationParams {
            probes: 1,
            hold_ms: 100,
            cancel_after_ms: 200,
            checkpoint_recovery: false,
        })
        .await
        .unwrap_err();
        assert!(error.to_string().contains("asılma penceresinin"));

        // Sıfır probe: red.
        let error = run_cancellation_scenario(CancellationParams {
            probes: 0,
            ..CancellationParams::brief()
        })
        .await
        .unwrap_err();
        assert!(error.to_string().contains("probe sayısı"));
    }

    #[tokio::test]
    async fn recovery_can_be_disabled() {
        let report = run_cancellation_scenario(CancellationParams {
            probes: 1,
            hold_ms: 400,
            cancel_after_ms: 50,
            checkpoint_recovery: false,
        })
        .await
        .unwrap();
        assert!(
            report.recovery.is_none(),
            "kurtarma kapalıyken None taşınmalı"
        );
        assert_eq!(report.probes.len(), 1);
    }
}
