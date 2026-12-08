//! Karşılaştırma protokolü (`hermes-bench-compare/v1`) okuyucusu + tablo
//! üretimi (PLAN §13; docs/16-profiling-bench-compare.md §3).
//!
//! # Sözleşme
//!
//! - [`CompareSide::parse`] — protokol JSON'unu okur ve doğrular
//!   (kurallar `scripts/bench-compare.schema.v1.json` ile normatiftir;
//!   `scripts/bench-compare.ps1` aynı kuralları uygular).
//! - [`compare_table`] — iki tarafı (rust + python) birleştirip markdown
//!   tablo üretir. Eksik metrik "ölçülmedi" satırıdır; aynı id'nin iki
//!   tarafta farklı birim bildirmesi HATA'dır (fail-closed).
//! - Üretici yanları: [`BenchReport::to_compare_json`] ve senaryo
//!   raporlarının (`--longrun`/`--fault`/`--cancel`) `to_compare_json`
//!   gerçeklemeleri — koşum çıktısını doğrudan protokol formatına çevirir.
//!
//! Koşum disiplini (BENCHMARKS.md §1): karşılaştırma yalnız aynı makine,
//! aynı model, aynı prompt, aynı veri şeması ile anlam taşır; tablo
//! üreticisi veriyi doğrular, adilliği operatöre bırakır.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use super::cancellation::CancellationReport;
use super::fallback::FallbackReport;
use super::stability::StabilityReport;
use super::{BenchMeta, BenchReport, percentiles_of};

/// Protokol şema etiketi.
pub const COMPARE_SCHEMA: &str = "hermes-bench-compare/v1";

// ---------------------------------------------------------------------------
// Protokol tipleri
// ---------------------------------------------------------------------------

/// Karşılaştırma protokolünün tek tarafı (rust veya python).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompareSide {
    /// Şema etiketi (`hermes-bench-compare/v1`).
    pub schema: String,
    /// Taraf kimliği (`rust` | `python`).
    pub side: String,
    /// Koşum zamanı (ISO-8601 UTC).
    pub generated_at_utc: String,
    /// Derleme profili (yayın protokolü ister; alan opsiyoneldir).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// Makine yükü/istisna notu (dürüstlük kuralı).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// Makine etiketleri.
    pub machine: CompareMachine,
    /// Senaryo ölçümleri.
    pub scenarios: Vec<CompareScenario>,
}

/// Makine etiketleri (karşılaştırılabilirlik ön koşulu).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompareMachine {
    /// İşletim sistemi.
    pub os: String,
    /// Mimari.
    pub arch: String,
    /// Mantıksal çekirdek sayısı (opsiyonel).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cores: Option<usize>,
}

/// Tek metrik kaydı.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompareScenario {
    /// Metrik kimliği (docs/16 §3.3 normatif liste).
    pub id: String,
    /// Örnek birimi (`ms/op` vb.).
    pub unit: String,
    /// Ham örnek sayısı (yüzdeliklerin kaynağı).
    pub samples: usize,
    /// Nearest-rank p50.
    pub p50: f64,
    /// Nearest-rank p95.
    pub p95: f64,
    /// Nearest-rank p99.
    pub p99: f64,
    /// Ortalama (yalnız referans; PLAN §21.5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mean: Option<f64>,
    /// Toplu akış throughput'u (op/s; latency metriklerinde verilmez).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub throughput_ops_per_sec: Option<f64>,
    /// Yön: latency için `true` (varsayılan), throughput için `false`.
    #[serde(default = "default_lower_is_better")]
    pub lower_is_better: bool,
}

/// [`CompareScenario::lower_is_better`] varsayılanı.
fn default_lower_is_better() -> bool {
    true
}

impl CompareScenario {
    /// Ham örnek kümesinden senaryo kaydı kurar (yüzdelikler nearest-rank).
    ///
    /// `throughput` verildiyse yön throughput'a çevrilir
    /// (`lower_is_better = false`).
    ///
    /// # Hatalar
    /// Boş örnek kümesi.
    pub fn from_samples(
        id: impl Into<String>,
        unit: impl Into<String>,
        samples: &[f64],
        throughput: Option<f64>,
    ) -> anyhow::Result<Self> {
        let (p50, p95, p99) = percentiles_of(samples)?;
        Ok(Self {
            id: id.into(),
            unit: unit.into(),
            samples: samples.len(),
            p50,
            p95,
            p99,
            mean: Some(super::mean_of(samples)),
            throughput_ops_per_sec: throughput,
            lower_is_better: throughput.is_none(),
        })
    }
}

impl CompareSide {
    /// Protokol JSON metnini çözümler ve doğrular.
    ///
    /// # Hatalar
    /// JSON ayrıştırma, şema/side uyuşmazlığı, zaman damgası biçimi,
    /// senaryo alan ihlalleri (yüzdelik sırası, boş id/birim, tekrar id).
    pub fn parse(json_text: &str) -> anyhow::Result<Self> {
        let side: CompareSide = serde_json::from_str(json_text)
            .map_err(|err| anyhow::anyhow!("protokol JSON'u çözümlenemedi: {err}"))?;
        side.validate()?;
        Ok(side)
    }

    /// Şema kurallarını doğrular (docs/16 §3.2 listesinin Rust karşılığı).
    ///
    /// # Hatalar
    /// Kurallardan herhangi birinin ihlali.
    pub fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.schema == COMPARE_SCHEMA,
            "schema alanı '{COMPARE_SCHEMA}' olmalı (gelen: '{}')",
            self.schema
        );
        anyhow::ensure!(
            self.side == "rust" || self.side == "python",
            "side alanı 'rust' veya 'python' olmalı (gelen: '{}')",
            self.side
        );
        validate_iso8601_utc(&self.generated_at_utc)?;
        anyhow::ensure!(
            !self.scenarios.is_empty(),
            "scenarios en az bir kayıt taşımalı"
        );
        let mut seen: HashSet<&str> = HashSet::new();
        for scenario in &self.scenarios {
            anyhow::ensure!(!scenario.id.trim().is_empty(), "senaryo id boş olamaz");
            anyhow::ensure!(
                !scenario.unit.trim().is_empty(),
                "senaryo birimi boş olamaz ({})",
                scenario.id
            );
            anyhow::ensure!(
                scenario.samples >= 1,
                "'{}' samples >= 1 olmalı (gelen: {})",
                scenario.id,
                scenario.samples
            );
            anyhow::ensure!(
                scenario.p50 > 0.0 && scenario.p95 > 0.0 && scenario.p99 > 0.0,
                "'{}' yüzdelikler pozitif olmalı",
                scenario.id
            );
            anyhow::ensure!(
                scenario.p50 <= scenario.p95 && scenario.p95 <= scenario.p99,
                "'{}' yüzdelik sırası bozuk (p50 <= p95 <= p99 beklenir)",
                scenario.id
            );
            anyhow::ensure!(
                seen.insert(scenario.id.as_str()),
                "senaryo id tekrarı: '{}'",
                scenario.id
            );
        }
        Ok(())
    }
}

/// ISO-8601 UTC biçimsel denetimi (`YYYY-MM-DDTHH:MM:SSZ`; regex bağımlılığı
/// yok — ayraç konumları + rakam kontrolü).
fn validate_iso8601_utc(value: &str) -> anyhow::Result<()> {
    let bytes = value.as_bytes();
    let separators_ok = value.len() == 20
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b'T'
        && bytes[13] == b':'
        && bytes[16] == b':'
        && bytes[19] == b'Z';
    let digits_ok = bytes
        .iter()
        .enumerate()
        .all(|(index, byte)| matches!(index, 4 | 7 | 10 | 13 | 16 | 19) || byte.is_ascii_digit());
    anyhow::ensure!(
        separators_ok && digits_ok,
        "generated_at_utc 'YYYY-MM-DDTHH:MM:SSZ' biçiminde olmalı (gelen: '{value}')"
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Tablo üretimi
// ---------------------------------------------------------------------------

/// Yön gösterimi (markdown hücresi).
const fn direction_label(lower_is_better: bool) -> &'static str {
    if lower_is_better {
        "↓ (düşük iyi)"
    } else {
        "↑ (yüksek iyi)"
    }
}

/// İki tarafı birleştirip markdown tablo üretir.
///
/// Satır kümesi: rust tarafının id sırası + yalnız python'da olan id'ler.
/// Fark katı: latency'de `python_p50/rust_p50`, throughput'ta `rust/python`;
/// `>1` her zaman RUST avantajını gösterir. Eksik taraflar "ölçülmedi".
///
/// # Hatalar
/// Aynı id'nin iki tarafta farklı birim bildirmesi.
pub fn compare_table(rust: &CompareSide, python: &CompareSide) -> anyhow::Result<String> {
    anyhow::ensure!(
        rust.side == "rust",
        "ilk taraf 'rust' olmalı (gelen: '{}')",
        rust.side
    );
    anyhow::ensure!(
        python.side == "python",
        "ikinci taraf 'python' olmalı (gelen: '{}')",
        python.side
    );

    // Unit tutarlılığı: aynı id farklı birim şema ihlalidir.
    for rust_scenario in &rust.scenarios {
        if let Some(python_scenario) = python
            .scenarios
            .iter()
            .find(|scenario| scenario.id == rust_scenario.id)
        {
            anyhow::ensure!(
                python_scenario.unit == rust_scenario.unit,
                "'{}' iki tarafta farklı birim bildiriyor (rust: {}, python: {})",
                rust_scenario.id,
                rust_scenario.unit,
                python_scenario.unit
            );
        }
    }

    let profile_label = |side: &CompareSide| {
        side.profile
            .clone()
            .unwrap_or_else(|| "belirtilmedi".to_owned())
    };

    let mut out = String::new();
    out.push_str("## HERMES RUST ↔ base-hermes karşılaştırma tablosu\n\n");
    out.push_str("> Üretim: hermes bench --compare · protokol: ");
    out.push_str(COMPARE_SCHEMA);
    out.push('\n');
    out.push_str(&format!(
        "> RUST:   {} / {} · profil: {} · {}\n",
        rust.machine.os,
        rust.machine.arch,
        profile_label(rust),
        rust.generated_at_utc
    ));
    out.push_str(&format!(
        "> PYTHON: {} / {} · profil: {} · {}\n",
        python.machine.os,
        python.machine.arch,
        profile_label(python),
        python.generated_at_utc
    ));
    out.push_str(
        "> Fark katı: latency metriklerinde python_p50/rust_p50, throughput \
         metriklerinde rust/python; >1 = RUST avantajlı.\n\n",
    );
    out.push_str(
        "| Metrik | Birim | Yön | RUST p50 | RUST p95 | PYTHON p50 | PYTHON p95 | Fark katı |\n",
    );
    out.push_str("| --- | --- | --- | --- | --- | --- | --- | --- |\n");

    for id in rust
        .scenarios
        .iter()
        .map(|scenario| scenario.id.as_str())
        .chain(
            python
                .scenarios
                .iter()
                .map(|scenario| scenario.id.as_str())
                .filter(|id| !rust.scenarios.iter().any(|scenario| scenario.id == *id)),
        )
    {
        let rust_scenario = rust.scenarios.iter().find(|scenario| scenario.id == id);
        let python_scenario = python.scenarios.iter().find(|scenario| scenario.id == id);
        let unit = rust_scenario
            .or(python_scenario)
            .map_or("", |scenario| scenario.unit.as_str());
        let lower_is_better = rust_scenario
            .or(python_scenario)
            .is_none_or(|scenario| scenario.lower_is_better);

        let cell = |value: Option<&CompareScenario>, field: fn(&CompareScenario) -> f64| {
            value.map_or_else(
                || "ölçülmedi".to_owned(),
                |scenario| format!("{:.3}", field(scenario)),
            )
        };
        let rust_p50 = cell(rust_scenario, |scenario| scenario.p50);
        let rust_p95 = cell(rust_scenario, |scenario| scenario.p95);
        let python_p50 = cell(python_scenario, |scenario| scenario.p50);
        let python_p95 = cell(python_scenario, |scenario| scenario.p95);

        let ratio = match (rust_scenario, python_scenario) {
            (Some(r), Some(p)) if r.lower_is_better && p.lower_is_better => {
                format!("{:.3}", p.p50 / r.p50)
            }
            (Some(r), Some(p)) => match (r.throughput_ops_per_sec, p.throughput_ops_per_sec) {
                (Some(rt), Some(pt)) if pt > 0.0 => format!("{:.3}", rt / pt),
                _ => "ölçülmedi".to_owned(),
            },
            _ => "ölçülmedi".to_owned(),
        };

        out.push_str(&format!(
            "| {id} | {unit} | {} | {rust_p50} | {rust_p95} | {python_p50} | {python_p95} | {ratio} |\n",
            direction_label(lower_is_better),
        ));
    }

    out.push_str(
        "\n> Yayın disiplini (BENCHMARKS.md §1): tablodaki her hücre \
         sürümlenmiş protokol JSON'uyla eşleşmelidir; elle yazılan sayı \
         yayınlanmaz.\n",
    );
    Ok(out)
}

// ---------------------------------------------------------------------------
// Üreticiler: koşum raporları → protokol tarafı
// ---------------------------------------------------------------------------

/// [`BenchMeta`]'dan rust tarafı zarfı kurar.
fn rust_side_from(meta: &BenchMeta, scenarios: Vec<CompareScenario>) -> CompareSide {
    CompareSide {
        schema: COMPARE_SCHEMA.to_owned(),
        side: "rust".to_owned(),
        generated_at_utc: meta.generated_at_utc.clone(),
        profile: Some(meta.profile.to_owned()),
        notes: None,
        machine: CompareMachine {
            os: meta.os.clone(),
            arch: meta.arch.clone(),
            cores: Some(meta.parallelism),
        },
        scenarios,
    }
}

impl BenchReport {
    /// Aynı koşumun protokol (hermes-bench-compare/v1) tarafı zarfı.
    ///
    /// # Hatalar
    /// Yüzdelik yeniden hesabı arızası (pratikte oluşmaz; örnekler doludur).
    pub fn to_compare_side(&self) -> anyhow::Result<CompareSide> {
        let mut scenarios = Vec::with_capacity(self.scenarios.len());
        for scenario in &self.scenarios {
            scenarios.push(CompareScenario::from_samples(
                scenario.id,
                scenario.sample_unit,
                &scenario.samples,
                scenario.throughput_ops_per_sec,
            )?);
        }
        Ok(rust_side_from(&self.meta, scenarios))
    }

    /// Protokol tarafının JSON serileştirmesi (`--compare-json` çıktısı).
    ///
    /// # Hatalar
    /// Serileştirme/yüzdelik hatası.
    pub fn to_compare_json(&self) -> anyhow::Result<String> {
        Ok(serde_json::to_string_pretty(&self.to_compare_side()?)?)
    }
}

impl FallbackReport {
    /// Protokol tarafı zarfı: her arıza vakası bir metrik satırıdır
    /// (`fallback_<fault>_failover`; yarı-yanıt `fallback_half_stream_detect`
    /// — failover yapmadığı için "tespit" metrikidir).
    ///
    /// # Hatalar
    /// Boş örnek kümesi (vakasız koşum üretemez).
    pub fn to_compare_side(&self) -> anyhow::Result<CompareSide> {
        let mut scenarios = Vec::with_capacity(self.cases.len());
        for case in &self.cases {
            let id = if case.fault == "half_stream" {
                "fallback_half_stream_detect".to_owned()
            } else {
                format!("fallback_{}_failover", case.fault)
            };
            scenarios.push(CompareScenario::from_samples(
                id,
                "ms/op",
                &case.samples_failover,
                None,
            )?);
        }
        Ok(rust_side_from(&self.meta, scenarios))
    }

    /// Protokol tarafının JSON serileştirmesi.
    ///
    /// # Hatalar
    /// Serileştirme/yüzdelik hatası.
    pub fn to_compare_json(&self) -> anyhow::Result<String> {
        Ok(serde_json::to_string_pretty(&self.to_compare_side()?)?)
    }
}

impl StabilityReport {
    /// Protokol tarafı zarfı: tek metrik `longrun_turn` (tur gecikmesi;
    /// working set alanları latency olmayan büyüklüklerdir ve ayrı satır
    /// taşımaz — markdown raporu onları taşır).
    ///
    /// # Hatalar
    /// Yetersiz örnek kümesi.
    pub fn to_compare_side(&self) -> anyhow::Result<CompareSide> {
        let latencies: Vec<f64> = self
            .samples
            .iter()
            .map(|sample| sample.turn_latency_ms)
            .collect();
        let scenario = CompareScenario::from_samples("longrun_turn", "ms/op", &latencies, None)?;
        Ok(rust_side_from(&self.meta, vec![scenario]))
    }

    /// Protokol tarafının JSON serileştirmesi.
    ///
    /// # Hatalar
    /// Serileştirme/yüzdelik hatası.
    pub fn to_compare_json(&self) -> anyhow::Result<String> {
        Ok(serde_json::to_string_pretty(&self.to_compare_side()?)?)
    }
}

impl CancellationReport {
    /// Protokol tarafı zarfı: `cancel_latency` (probe dağılımı) +
    /// `cancel_recovery` (tek örnekli kurtarma turu; tek örnek şemada
    /// geçerlidir: samples=1, p50=p95=p99).
    ///
    /// # Hatalar
    /// Boş probe kümesi.
    pub fn to_compare_side(&self) -> anyhow::Result<CompareSide> {
        let latencies: Vec<f64> = self
            .probes
            .iter()
            .map(|probe| probe.cancel_signal_to_return_ms)
            .collect();
        let mut scenarios = vec![CompareScenario::from_samples(
            "cancel_latency",
            "ms/op",
            &latencies,
            None,
        )?];
        if let Some(recovery) = &self.recovery {
            let restart_samples = vec![recovery.restart_complete_ms];
            scenarios.push(CompareScenario::from_samples(
                "cancel_recovery",
                "ms/op",
                &restart_samples,
                None,
            )?);
        }
        Ok(rust_side_from(&self.meta, scenarios))
    }

    /// Protokol tarafının JSON serileştirmesi.
    ///
    /// # Hatalar
    /// Serileştirme/yüzdelik hatası.
    pub fn to_compare_json(&self) -> anyhow::Result<String> {
        Ok(serde_json::to_string_pretty(&self.to_compare_side()?)?)
    }
}

// ---------------------------------------------------------------------------
// Testler (offline)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::bench::bench_meta;

    fn side_json(side: &str, scenarios: serde_json::Value) -> String {
        serde_json::json!({
            "schema": COMPARE_SCHEMA,
            "side": side,
            "generated_at_utc": "2026-12-08T12:00:00Z",
            "profile": "release",
            "machine": {"os": "windows", "arch": "x86_64", "cores": 28},
            "scenarios": scenarios,
        })
        .to_string()
    }

    fn scenario(id: &str, unit: &str, p50: f64, p95: f64, p99: f64) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "unit": unit,
            "samples": 10,
            "p50": p50,
            "p95": p95,
            "p99": p99,
            "lower_is_better": true,
        })
    }

    #[test]
    fn parse_accepts_valid_side_and_rejects_rule_violations() {
        let valid = side_json(
            "rust",
            serde_json::json!([scenario("tool_dispatch", "ms/op", 1.0, 2.0, 3.0)]),
        );
        let side = CompareSide::parse(&valid).unwrap();
        assert_eq!(side.side, "rust");
        assert_eq!(side.scenarios[0].id, "tool_dispatch");
        assert!(side.scenarios[0].lower_is_better, "varsayılan yön latency");

        // Şema etiketi uyuşmazlığı.
        let bad_schema = valid.replace(COMPARE_SCHEMA, "başka-şema/v9");
        assert!(CompareSide::parse(&bad_schema).is_err());

        // Yanlış side.
        assert!(
            CompareSide::parse(&side_json(
                "oracle",
                serde_json::json!([scenario("x", "ms/op", 1.0, 2.0, 3.0)])
            ))
            .is_err()
        );

        // Yüzdelik sırası bozuk.
        assert!(
            CompareSide::parse(&side_json(
                "python",
                serde_json::json!([scenario("tool_dispatch", "ms/op", 5.0, 2.0, 3.0)])
            ))
            .is_err()
        );

        // Tekrar id.
        assert!(
            CompareSide::parse(&side_json(
                "python",
                serde_json::json!([
                    scenario("tool_dispatch", "ms/op", 1.0, 2.0, 3.0),
                    scenario("tool_dispatch", "ms/op", 1.0, 2.0, 3.0),
                ])
            ))
            .is_err()
        );

        // Zaman damgası biçimi bozuk.
        let bad_stamp = valid.replace("2026-12-08T12:00:00Z", "dün");
        assert!(CompareSide::parse(&bad_stamp).is_err());

        // Bilinmeyen alan (deny_unknown_fields) — şema sürükleme koruması.
        let extra = serde_json::json!({
            "schema": COMPARE_SCHEMA,
            "side": "rust",
            "generated_at_utc": "2026-12-08T12:00:00Z",
            "profile": "release",
            "surprise": 1,
            "machine": {"os": "windows", "arch": "x86_64", "cores": 28},
            "scenarios": [scenario("tool_dispatch", "ms/op", 1.0, 2.0, 3.0)],
        })
        .to_string();
        assert!(CompareSide::parse(&extra).is_err());
    }

    #[test]
    fn table_joins_union_rows_and_flags_missing_side() {
        let rust = CompareSide::parse(&side_json(
            "rust",
            serde_json::json!([scenario("tool_dispatch", "ms/op", 1.0, 2.0, 3.0)]),
        ))
        .unwrap();
        let python = CompareSide::parse(&side_json(
            "python",
            serde_json::json!([
                scenario("tool_dispatch", "ms/op", 4.0, 5.0, 6.0),
                scenario("longrun_turn", "ms/op", 8.0, 9.0, 10.0),
            ]),
        ))
        .unwrap();

        let table = compare_table(&rust, &python).unwrap();
        assert!(table.contains("tool_dispatch"));
        assert!(table.contains("longrun_turn"), "python-tek metrik satırı");
        assert!(table.contains("4.000"), "fark katı = python_p50/rust_p50");
        assert!(
            table.contains("ölçülmedi"),
            "rust eksik hücresi işaretlenir"
        );
        assert!(table.contains("↓ (düşük iyi)"));
    }

    #[test]
    fn table_rejects_unit_mismatch_and_wrong_sides() {
        let rust = CompareSide::parse(&side_json(
            "rust",
            serde_json::json!([scenario("tool_dispatch", "ms/op", 1.0, 2.0, 3.0)]),
        ))
        .unwrap();
        let python_bad_unit = CompareSide::parse(&side_json(
            "python",
            serde_json::json!([scenario("tool_dispatch", "µs/op", 4.0, 5.0, 6.0)]),
        ))
        .unwrap();
        assert!(compare_table(&rust, &python_bad_unit).is_err());

        // Side yer değişimi: fail-closed.
        assert!(compare_table(&python_bad_unit, &rust).is_err());
    }

    #[test]
    fn bench_report_maps_to_protocol_side() {
        // brief koşum üretmez; senaryo sonuçlarını elle kurup eşlemeyi
        // doğrularız (ağ/SQLite bağımlılığı yok).
        let samples: Vec<f64> = (1..=10).map(f64::from).collect();
        let scenario = crate::bench::ScenarioResult {
            id: "tool_dispatch",
            scenario: "senaryo 1",
            description: "test".to_owned(),
            sample_unit: "ms/op",
            op_label: "tool çağrısı",
            samples: samples.clone(),
            p50_ms: 5.0,
            p95_ms: 9.0,
            p99_ms: 10.0,
            mean_ms: 5.5,
            total_ms: 12.0,
            ops_total: 10,
            throughput_ops_per_sec: None,
        };
        let report = BenchReport {
            meta: bench_meta(),
            scenarios: vec![scenario],
        };
        let side = report.to_compare_side().unwrap();
        assert_eq!(side.side, "rust");
        assert_eq!(side.scenarios[0].id, "tool_dispatch");
        assert_eq!(side.scenarios[0].samples, 10);
        assert!(side.scenarios[0].lower_is_better);
        // Yüzdelikler ham örneklerden yeniden hesaplanır (nearest-rank:
        // 1..=10 → p50=5. örnek, p95=p99=10. örnek).
        assert_eq!(side.scenarios[0].p50, 5.0);
        assert_eq!(side.scenarios[0].p95, 10.0);
        assert_eq!(side.scenarios[0].p99, 10.0);
        let json_text = report.to_compare_json().unwrap();
        let parsed = CompareSide::parse(&json_text).unwrap();
        assert_eq!(parsed.scenarios.len(), 1);
    }
}
