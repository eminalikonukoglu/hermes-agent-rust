//! Senaryo 7 — Provider timeout + fallback zinciri davranış ölçümü
//! (PLAN §13 senaryo 7).
//!
//! # Ölçüm yöntemi
//!
//! Arıza sınıfları süreç-içi deterministik enjeksiyonla üretilir
//! ([`crate::mock::FaultProvider`]): asılı hedef (istemci bütçesi ile
//! `Timeout`), anlık 5xx ([`hermes_providers::FailureClass::Server`]),
//! bağlantı reddi ([`FailureClass::Network`]) ve yarı-yanıt (orta-akış
//! kopma). Gerçek HTTP transport'unun arıza eşlemesi ayrıca wiremock
//! sözleşme testleriyle doğrulanır (`tests/provider_faults_wiremock.rs`;
//! gerçek ağ YOK) — ölçüm senaryosunun kendisi ağ kullanmaz, böylece zaman
//! örnekleri makine yükü dışındaki kaynaklardan etkilenmez.
//!
//! Ölçülen büyüklükler (her koşum taze zincirle tekrarlanır):
//!
//! - `fault_detection_ms`: birincil hedefin hatasının yüzeye gelme
//!   gecikmesi (failover kararının girdisi),
//! - `failover_ms`: zincirin (birincil arıza + fallback yanıtı dâhil)
//!   toplam gecikmesi,
//! - `attempts`: zincirin hedef deneme sayısı (arıza + yedek sayaçları).
//!
//! `half_stream` vakasında orta-akış failover P0'da YAPILMAZ (docs/04
//! §4.3); hata akış öğesi olarak yüzeye akar — senaryo bu sözleşmeyi
//! ölçerek doğrular (`recovered_runs == 0` beklenir).

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use hermes_core::{CompletionRequest, CompletionResponse, Message, ModelProvider};
use hermes_providers::{FailureClass, FallbackChain};
use serde::Serialize;

use super::{BenchMeta, bench_meta, percentiles_of};
use crate::mock::{
    CountingProvider, DeadlineProvider, FaultProvider, FaultStep, MockModelProvider,
};

/// Rapor şema etiketi (sürümlenebilir JSON; id listesi docs/16 §3.3'te).
pub const FALLBACK_SCHEMA: &str = "hermes-fallback-report/v1";

// ---------------------------------------------------------------------------
// Parametreler
// ---------------------------------------------------------------------------

/// Senaryo 7 parametreleri.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct FallbackParams {
    /// Arıza durumu başına tekrar sayısı (her tekrar bir örnek).
    pub runs_per_case: usize,
    /// `timeout` vakasında birincil hedefin ASILMA süresi (ms).
    pub timeout_hold_ms: u64,
    /// `timeout` vakasında istemci bütçesi (ms); aşım `Timeout` sınıfı üretir
    /// ([`crate::mock::DeadlineProvider`]).
    pub timeout_budget_ms: u64,
}

impl FallbackParams {
    /// Standart ölçek: 10 koşum; asılı hedef 5 sn, istemci bütçesi 250 ms.
    #[must_use]
    pub const fn standard() -> Self {
        Self {
            runs_per_case: 10,
            timeout_hold_ms: 5_000,
            timeout_budget_ms: 250,
        }
    }

    /// CI/test ölçeği: 2 koşum; asılı hedef 400 ms, bütçe 100 ms.
    #[must_use]
    pub const fn brief() -> Self {
        Self {
            runs_per_case: 2,
            timeout_hold_ms: 400,
            timeout_budget_ms: 100,
        }
    }
}

// ---------------------------------------------------------------------------
// Rapor tipleri
// ---------------------------------------------------------------------------

/// Tek arıza durumunun ölçüm sonucu.
#[derive(Debug, Clone, Serialize)]
pub struct FaultCaseResult {
    /// Durum kimliği: `timeout` | `server_5xx` | `network_refused` |
    /// `half_stream`.
    pub fault: &'static str,
    /// İnsan-okur açıklama.
    pub description: String,
    /// Birincil hedefin hata tespit gecikmesi p50 (ms).
    pub fault_detection_ms: f64,
    /// Zincirin toplam gecikmesi p50 (ms) (birincil arıza + fallback).
    pub failover_ms: f64,
    /// Zincirin hedef deneme sayısı p50.
    pub attempts_p50: f64,
    /// Fallback yanıtının geldiği koşum sayısı (`half_stream`'de 0 beklenir:
    /// orta-akış failover P0'da yapılmaz).
    pub recovered_runs: usize,
    /// Toplam koşum sayısı.
    pub runs: usize,
    /// Ham tespit örnekleri (ms).
    pub samples_detection: Vec<f64>,
    /// Ham failover örnekleri (ms).
    pub samples_failover: Vec<f64>,
    /// Yarı-yanıt vakasında hata öncesindeki ortalama akış olayı sayısı
    /// (`None`: complete vakası — akış olayı yok).
    pub stream_events_before_error: Option<f64>,
}

/// Senaryo 7 raporu.
#[derive(Debug, Clone, Serialize)]
pub struct FallbackReport {
    /// Şema etiketi.
    pub schema: &'static str,
    /// Çalışma ortamı notu.
    pub meta: BenchMeta,
    /// Koşum parametreleri.
    pub params: FallbackParams,
    /// Arızasız tek hedefin p50 gecikmesi (ms) — karşılaştırma temeli.
    pub healthy_baseline_ms: f64,
    /// Arıza durumları (koşum sırasıyla).
    pub cases: Vec<FaultCaseResult>,
}

impl FallbackReport {
    /// Markdown tablosu (BENCHMARKS.md §5 tablo disiplinine uyumlu).
    #[must_use]
    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str("## Senaryo 7 — provider timeout + fallback zinciri\n\n");
        out.push_str(&format!(
            "> Ortam: {} / {} · profil: {} · çekirdek: {} · {}\n",
            self.meta.os,
            self.meta.arch,
            self.meta.profile,
            self.meta.parallelism,
            self.meta.generated_at_utc
        ));
        out.push_str(&format!(
            "> Temel (sağlıklı tek hedef) p50: {:.3} ms · koşum/durum: {} · \
             bütçe (timeout): {} ms\n\n",
            self.healthy_baseline_ms, self.params.runs_per_case, self.params.timeout_budget_ms
        ));
        out.push_str("| Durum | Tespit p50 (ms) | Failover p50 (ms) | Deneme p50 | Kurtarma |\n");
        out.push_str("| --- | --- | --- | --- | --- |\n");
        for case in &self.cases {
            out.push_str(&format!(
                "| {} ({}) | {:.3} | {:.3} | {:.1} | {}/{} |\n",
                case.fault,
                case.description,
                case.fault_detection_ms,
                case.failover_ms,
                case.attempts_p50,
                case.recovered_runs,
                case.runs,
            ));
        }
        out.push_str(
            "\n> Not: `half_stream`'de orta-akış failover P0'da yapılmaz \
             (docs/04 §4.3); hata akış öğesi olarak yüzeye akar — zincir \
             denemesi 1 kalır.\n",
        );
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

/// Sabit senaryo isteği (tek kullanıcı mesajı; mock yankı bunu çevirir).
fn request() -> CompletionRequest {
    CompletionRequest::new("mock", vec![Message::user("fallback zinciri senaryosu")])
}

/// Bir `complete` çağrısının süresini (ms) ölçer; sonucu hata/aynı ayırt
/// etmeksizin döndürür (arıza senaryosunda `Err` BEKLENİR).
async fn timed_complete(provider: &dyn ModelProvider) -> (f64, anyhow::Result<CompletionResponse>) {
    let at = Instant::now();
    let result = provider.complete(&request()).await;
    (at.elapsed().as_secs_f64() * 1_000.0, result)
}

/// Complete-yollu arıza vakasını ölçer: birincil hedefin hatası (tespit)
/// ve zincirin toplam gecikmesi (failover) ayrı örnekler olarak toplanır.
///
/// `build_primary` her koşumda TAZE birincil hedef kurar; `timeout` vakası
/// [`DeadlineProvider`] sarmalı hedef, diğerleri düz [`FaultProvider`] kurar.
/// Ölçüm iki taze örnek üzerinden yapılır:
///
/// 1. **Tespit:** birincil hedef tek başına çağrılır (hatanın yüzeye gelme
///    gecikmesi),
/// 2. **Zincir:** taze birincil + sağlıklı yedek; [`CountingProvider`]
///    sayaçları zincirin gerçek hedef deneme sayısını verir.
async fn measure_complete_case(
    fault: &'static str,
    description: &str,
    params: FallbackParams,
    build_primary: impl Fn() -> Arc<dyn ModelProvider>,
) -> anyhow::Result<FaultCaseResult> {
    let mut detection = Vec::with_capacity(params.runs_per_case);
    let mut failover = Vec::with_capacity(params.runs_per_case);
    let mut attempts = Vec::with_capacity(params.runs_per_case);
    let mut recovered = 0usize;

    for _ in 0..params.runs_per_case {
        // (a) Tespit: taze birincil hedef tek başına çağrılır.
        let probe_primary = build_primary();
        let (detect_ms, primary_result) = timed_complete(probe_primary.as_ref()).await;
        anyhow::ensure!(
            primary_result.is_err(),
            "{fault} vakasında birincil hedef başarılı döndü; arıza enjeksiyonu bozuk"
        );

        // (b) Zincir: taze birincil + sağlıklı yedek; deneme sayacı
        // CountingProvider sarmallarından okunur.
        let counted_primary = Arc::new(CountingProvider::new(
            format!("birincil hedef ({fault})"),
            build_primary(),
        ));
        let counted_healthy = Arc::new(CountingProvider::new(
            "sağlıklı yedek hedef",
            Arc::new(FaultProvider::new("sağlıklı yedek", vec![FaultStep::Echo])),
        ));
        let chain = FallbackChain::with_providers(vec![
            Arc::clone(&counted_primary) as Arc<dyn ModelProvider>,
            Arc::clone(&counted_healthy) as Arc<dyn ModelProvider>,
        ]);

        let at = Instant::now();
        let chain_result = chain.complete(&request()).await;
        let chain_ms = at.elapsed().as_secs_f64() * 1_000.0;
        anyhow::ensure!(
            chain_result.is_ok(),
            "{fault} vakasında zincir kurtulamadı: {chain_result:?}"
        );
        recovered += 1;

        detection.push(detect_ms);
        failover.push(chain_ms);
        attempts.push((counted_primary.call_count() + counted_healthy.call_count()) as f64);
    }

    let fault_detection_ms = percentiles_of(&detection)?.0;
    let failover_ms = percentiles_of(&failover)?.0;
    let attempts_p50 = percentiles_of(&attempts)?.0;
    Ok(FaultCaseResult {
        fault,
        description: description.to_owned(),
        fault_detection_ms,
        failover_ms,
        attempts_p50,
        recovered_runs: recovered,
        runs: params.runs_per_case,
        samples_detection: detection,
        samples_failover: failover,
        stream_events_before_error: None,
    })
}

/// Yarı-yanıt vakası: akış açılır, hata öncesi birkaç olay akar, sonra
/// bağlantı kopması hata öğesiyle biter. Zincir bu hatayı ÖĞE olarak akar
/// (failover yok); ölçüm tespit gecikmesini ve öğe sayısını raporlar.
async fn measure_half_stream_case(params: FallbackParams) -> anyhow::Result<FaultCaseResult> {
    let mut detection = Vec::with_capacity(params.runs_per_case);
    let mut failover = Vec::with_capacity(params.runs_per_case);
    let mut attempts = Vec::with_capacity(params.runs_per_case);
    let mut events_before = Vec::with_capacity(params.runs_per_case);

    for _ in 0..params.runs_per_case {
        let probe_primary: Arc<dyn ModelProvider> = Arc::new(FaultProvider::new(
            "arıza birincil hedefi (half_stream)",
            vec![FaultStep::PartialStream { deltas: 2 }],
        ));

        // (a) Birincil akış: hata öğesine kadar topla (tespit gecikmesi).
        let at = Instant::now();
        let mut stream = probe_primary.stream(&request()).await?;
        let mut events = 0usize;
        let mut fault_detected = false;
        while let Some(item) = stream.next().await {
            match item {
                Ok(_) => events += 1,
                Err(_) => {
                    fault_detected = true;
                    break;
                }
            }
        }
        let detect_ms = at.elapsed().as_secs_f64() * 1_000.0;
        anyhow::ensure!(
            fault_detected,
            "half_stream vakasında hata öğesi gelmedi (yarı-yanıt enjeksiyonu bozuk)"
        );

        // (b) Zincir akışı: açılış sırası ilk sağlıklı AÇILAN stream'i taşır;
        // orta-akış hatada failover YOK — hata öğesi yüzeye akar. Deneme
        // sayacı CountingProvider sarmallarından okunur.
        let counted_primary = Arc::new(CountingProvider::new(
            "birincil hedef (half_stream)",
            Arc::new(FaultProvider::new(
                "arıza birincil hedefi (half_stream)",
                vec![FaultStep::PartialStream { deltas: 2 }],
            )),
        ));
        let counted_healthy = Arc::new(CountingProvider::new(
            "sağlıklı yedek hedef",
            Arc::new(FaultProvider::new("sağlıklı yedek", vec![FaultStep::Echo])),
        ));
        let chain = FallbackChain::with_providers(vec![
            Arc::clone(&counted_primary) as Arc<dyn ModelProvider>,
            Arc::clone(&counted_healthy) as Arc<dyn ModelProvider>,
        ]);
        let at = Instant::now();
        let mut chain_stream = chain.stream(&request()).await?;
        let mut surfaced_error = false;
        while let Some(item) = chain_stream.next().await {
            if item.is_err() {
                surfaced_error = true;
                break;
            }
        }
        let chain_ms = at.elapsed().as_secs_f64() * 1_000.0;
        anyhow::ensure!(
            surfaced_error,
            "zincir orta-akış hatayı öğe olarak aktarmalı (failover yok sözleşmesi bozuldu)"
        );

        detection.push(detect_ms);
        failover.push(chain_ms);
        attempts.push((counted_primary.call_count() + counted_healthy.call_count()) as f64);
        events_before.push(events as f64);
    }

    let fault_detection_ms = percentiles_of(&detection)?.0;
    let failover_ms = percentiles_of(&failover)?.0;
    let attempts_p50 = percentiles_of(&attempts)?.0;
    let stream_events_before_error =
        events_before.iter().sum::<f64>() / events_before.len().max(1) as f64;
    Ok(FaultCaseResult {
        fault: "half_stream",
        description: "akış açıldı, olaylar aktı, bağlantı koptu (orta-akış failover yok)"
            .to_owned(),
        fault_detection_ms,
        failover_ms,
        attempts_p50,
        recovered_runs: 0,
        runs: params.runs_per_case,
        samples_detection: detection,
        samples_failover: failover,
        stream_events_before_error: Some(stream_events_before_error),
    })
}

/// `timeout` vakasının birincil hedefi: asılı hedef + istemci bütçesi
/// ([`DeadlineProvider`]); aşım `Timeout` sınıflı hataya dönüşür.
fn timeout_primary(params: FallbackParams) -> Arc<dyn ModelProvider> {
    let hanging = Arc::new(FaultProvider::new(
        "arıza birincil hedefi (timeout/asılı)",
        vec![FaultStep::Hold {
            hold_ms: params.timeout_hold_ms,
        }],
    ));
    Arc::new(DeadlineProvider::new(
        "arıza birincil hedefi (bütçeli)",
        hanging,
        Duration::from_millis(params.timeout_budget_ms),
    ))
}

/// Senaryo 7'yi koşar: sağlıklı temel + dört arıza vakası.
///
/// # Hatalar
/// Arıza enjeksiyonunun bozuk olduğu durumlar (birincil hedef başarı döner,
/// zincir kurtulamaz, yarı-yanıt hata öğesi gelmez).
pub async fn run_fallback_scenario(params: FallbackParams) -> anyhow::Result<FallbackReport> {
    anyhow::ensure!(params.runs_per_case >= 1, "runs_per_case en az 1 olmalı");
    anyhow::ensure!(
        params.timeout_budget_ms < params.timeout_hold_ms,
        "timeout bütçesi ({}) asılma süresinden ({}) küçük olmalı; aksi halde \
         asılı hedef yanıt verir ve senaryo ölçmez",
        params.timeout_budget_ms,
        params.timeout_hold_ms
    );
    let meta = bench_meta();

    // Sağlıklı temel: arızasız tek hedefin p50 gecikmesi.
    let base_provider = MockModelProvider::new();
    let mut baseline = Vec::with_capacity(params.runs_per_case);
    for _ in 0..params.runs_per_case {
        let (ms, result) = timed_complete(&base_provider).await;
        result?;
        baseline.push(ms);
    }
    let healthy_baseline_ms = percentiles_of(&baseline)?.0;

    let cases = vec![
        measure_complete_case(
            "timeout",
            "asılı birincil hedef; istemci bütçesi aşımı → Timeout sınıfı",
            params,
            || timeout_primary(params),
        )
        .await?,
        measure_complete_case(
            "server_5xx",
            "anlık 5xx yanıtı → Server sınıfı; bir sonraki hedefe geçiş",
            params,
            || {
                Arc::new(FaultProvider::new(
                    "arıza birincil hedefi (server_5xx)",
                    vec![FaultStep::ImmediateFailure {
                        class: FailureClass::Server,
                        message: "sunucu hatası: 500".to_owned(),
                    }],
                )) as Arc<dyn ModelProvider>
            },
        )
        .await?,
        measure_complete_case(
            "network_refused",
            "bağlantı reddi → Network sınıfı; bir sonraki hedefe geçiş",
            params,
            || {
                Arc::new(FaultProvider::new(
                    "arıza birincil hedefi (network_refused)",
                    vec![FaultStep::ImmediateFailure {
                        class: FailureClass::Network,
                        message: "ağ hatası: bağlantı reddi".to_owned(),
                    }],
                )) as Arc<dyn ModelProvider>
            },
        )
        .await?,
        measure_half_stream_case(params).await?,
    ];

    Ok(FallbackReport {
        schema: FALLBACK_SCHEMA,
        meta,
        params,
        healthy_baseline_ms,
        cases,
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
    async fn brief_scenario_reports_all_cases_with_expected_outcomes() {
        let report = run_fallback_scenario(FallbackParams::brief())
            .await
            .unwrap();

        assert_eq!(report.schema, FALLBACK_SCHEMA);
        assert_eq!(report.cases.len(), 4);
        let faults: Vec<&str> = report.cases.iter().map(|case| case.fault).collect();
        assert_eq!(
            faults,
            vec!["timeout", "server_5xx", "network_refused", "half_stream"]
        );

        // Sağlıklı temel pozitif.
        assert!(report.healthy_baseline_ms > 0.0, "temel p50 pozitif olmalı");

        for case in &report.cases {
            assert_eq!(case.runs, 2, "brief ölçeği koşum sayısı ({})", case.fault);
            assert_eq!(
                case.samples_detection.len(),
                case.runs,
                "{} ham tespit örnekleri eksik",
                case.fault
            );
            assert!(
                case.fault_detection_ms > 0.0,
                "{} tespit p50 pozitif",
                case.fault
            );
        }

        // Failover vakaları: zincir kurtulur, deneme sayısı 2 (arıza + yedek).
        for case in report.cases.iter().take(3) {
            assert_eq!(
                case.recovered_runs, case.runs,
                "{} kurtarma eksik",
                case.fault
            );
            assert_eq!(case.attempts_p50, 2.0, "{} deneme sayısı", case.fault);
            // Zincir, birincil denemeyi içerir; ancak tespit ve zincir AYRI
            // ölçümlerdir — tokio timer jitter'ı sıkı sıralamayı tersine
            // çevirebilir. Tolerans: zincir, tespitin en az yarısı kadar
            // sürmeli (timeout vakasında zincir tam bir bütçe denemesi
            // içerir; anlık hata vakalarında iki taraf da ~1 ms'dir).
            assert!(
                case.failover_ms * 2.0 >= case.fault_detection_ms,
                "{} zincir süresi tespitin yarısından kısa (tespit: {:.3} ms, zincir: {:.3} ms)",
                case.fault,
                case.fault_detection_ms,
                case.failover_ms
            );
        }

        // Timeout vakası: tespit ≈ istemci bütçesi (toleranslı aralık).
        let timeout = &report.cases[0];
        let budget =
            timeout.samples_detection.iter().sum::<f64>() / timeout.samples_detection.len() as f64;
        assert!(
            (100.0..300.0).contains(&budget),
            "bütçe aşımı tespiti 100–300 ms aralığında olmalı (gelen: {budget})"
        );

        // Yarı-yanıt: kurtarma YOK (sözleşme), hata öncesi olaylar var.
        let half = &report.cases[3];
        assert_eq!(half.recovered_runs, 0, "orta-akış failover yapılmamalı");
        assert_eq!(
            half.attempts_p50, 1.0,
            "yarı-yanıtta yalnız birincil denendi"
        );
        let events = half
            .stream_events_before_error
            .expect("half_stream olay sayısı taşınmalı");
        assert!(events > 0.0, "hata öncesi olaylar örneklendi");

        // Rapor biçimleri.
        let markdown = report.to_markdown();
        assert!(markdown.contains("Senaryo 7"));
        assert!(markdown.contains("half_stream"));
        let json: serde_json::Value = serde_json::from_str(&report.to_json().unwrap()).unwrap();
        assert_eq!(json["schema"], FALLBACK_SCHEMA);
        assert_eq!(json["cases"].as_array().unwrap().len(), 4);
    }

    #[tokio::test]
    async fn invalid_params_fail_loudly() {
        // Bütçe ≥ asılma süresi: senaryo anlamsızlaşır → red.
        let error = run_fallback_scenario(FallbackParams {
            runs_per_case: 1,
            timeout_hold_ms: 100,
            timeout_budget_ms: 200,
        })
        .await
        .unwrap_err();
        assert!(error.to_string().contains("bütçesi"));

        // Sıfır koşum: red.
        let error = run_fallback_scenario(FallbackParams {
            runs_per_case: 0,
            ..FallbackParams::brief()
        })
        .await
        .unwrap_err();
        assert!(error.to_string().contains("runs_per_case"));
    }
}
