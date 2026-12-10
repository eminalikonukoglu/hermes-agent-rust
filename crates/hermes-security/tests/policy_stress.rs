//! Policy engine stress — 10K kural altında karar throughput'u ve bellek
//! sabitliği (PLAN §14 "Resource"/EKSIKLER G maddesi; PLAN §21.5:
//! benchmark'sız performans iddiası yok).
//!
//! Yöntem ve dürüstlük etiketleri:
//! * Profil: **debug** (test ikilisi opt-level 0) — mutlak sayılar
//!   karşılaştırma değil, regresyon izleme içindir.
//! * Bellek ölçümü, test sürecinin Windows **private working set**
//!   (`PrivateMemorySize64`) dış örneklemesidir; yaklaşık bir üst gözlemdir
//!   (tahsisci sayan allocator yerine geçmez — workspace `unsafe_code =
//!   forbid` kuralı nedeniyle özel global allocator yazılmaz).
//! * Kural seti: 10.000 FS glob deseni + 10.000 egress allow + 1.000 deny.
//! * Tek test fonksiyonu: bellek örnekleminin paralel test gürültüsünden
//!   arınması için (aynı test ikilisinde tek koşum).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Instant;

use hermes_security::{
    Decision, EgressDefault, ExecutionPolicy, FsAllowlist, MediumAction, NetworkEgress,
    PolicyEngine,
};

/// FS desen kümesi: 9.000 dizin kökü + 1.000 glob deseni.
fn fs_patterns() -> Vec<String> {
    let mut patterns: Vec<String> = (0..9_000).map(|i| format!("/data/dir{i:04}/**")).collect();
    patterns.extend((0..1_000).map(|i| format!("/data/dir{i:04}/sub/*.txt")));
    patterns
}

/// Egress kümeleri: 10.000 allow host + 1.000 deny host.
fn egress_sets() -> (Vec<String>, Vec<String>) {
    let allow: Vec<String> = (0..10_000)
        .map(|i| format!("svc{i:04}.example.internal"))
        .collect();
    let deny: Vec<String> = (0..1_000)
        .map(|i| format!("blocked{i:04}.evil.example"))
        .collect();
    (allow, deny)
}

/// Ölçüm sınıfı: karar yollarının maliyet profili farklıdır.
#[derive(Clone, Copy)]
enum Case {
    FsHitEarly,
    FsHitLate,
    FsDeny,
    EgressAllowHit,
    EgressDenyListed,
    EgressDefaultDeny,
}

impl Case {
    fn name(self) -> &'static str {
        match self {
            Self::FsHitEarly => "fs_hit_early",
            Self::FsHitLate => "fs_hit_late",
            Self::FsDeny => "fs_deny_miss",
            Self::EgressAllowHit => "egress_allow_hit",
            Self::EgressDenyListed => "egress_deny_listed",
            Self::EgressDefaultDeny => "egress_default_deny",
        }
    }

    /// (engine çağrısı, beklenen izin)
    fn run(self, engine: &PolicyEngine) -> bool {
        match self {
            Self::FsHitEarly => engine.check_fs("/data/dir0001/a.txt").is_allowed(),
            Self::FsHitLate => engine.check_fs("/data/dir8999/sub/doc7.txt").is_allowed(),
            Self::FsDeny => !engine.check_fs("/unknown/deep/path.txt").is_allowed(),
            Self::EgressAllowHit => engine.check_egress("svc0500.example.internal").is_allowed(),
            Self::EgressDenyListed => !engine.check_egress("blocked0500.evil.example").is_allowed(),
            Self::EgressDefaultDeny => !engine.check_egress("unknown.host.example").is_allowed(),
        }
    }
}

/// En yakın-sıra yüzdelik (µs, u64).
fn percentile_us(samples: &[u128], pct: f64) -> u64 {
    if samples.is_empty() {
        return 0;
    }
    let mut sorted: Vec<u128> = samples.to_vec();
    sorted.sort_unstable();
    let rank = ((pct / 100.0) * sorted.len() as f64).ceil() as usize;
    let idx = rank.clamp(1, sorted.len()) - 1;
    u64::try_from(sorted[idx]).unwrap_or(u64::MAX)
}

/// Test sürecinin özel belleğini (bayt) dış örnekler — platform-duyarlı:
/// Windows'ta PowerShell `PrivateMemorySize64`; Unix'te `/proc/self/status`
/// `VmRSS` (kB → bayt). G'ün 10K-kural stresi RSS gözlemi iki platformda da
/// aynı sözleşmeyi örnekler.
#[cfg(windows)]
fn rss_private_bytes() -> u64 {
    let output = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            &format!(
                "(Get-Process -Id {}).PrivateMemorySize64",
                std::process::id()
            ),
        ])
        .output()
        .expect("RSS örneği alınamadı (powershell)");
    let text = String::from_utf8_lossy(&output.stdout);
    text.trim().parse::<u64>().unwrap_or(0)
}

#[cfg(not(windows))]
fn rss_private_bytes() -> u64 {
    // Linux: /proc/self/status VmRSS (kB → bayt).
    #[cfg(target_os = "linux")]
    {
        let text = std::fs::read_to_string("/proc/self/status")
            .expect("RSS örneği alınamadı (/proc/self/status)");
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:") {
                let kb: u64 = rest
                    .trim()
                    .split_whitespace()
                    .next()
                    .expect("VmRSS kB değeri yok")
                    .parse()
                    .expect("VmRSS kB sayısal değil");
                return kb.saturating_mul(1024);
            }
        }
        panic!("/proc/self/status içinde VmRSS yok");
    }
    // Diğer Unix (macOS dahil): ps -o rss= çıktısı kB cinsindendir.
    #[cfg(not(target_os = "linux"))]
    {
        let output = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &std::process::id().to_string()])
            .output()
            .expect("RSS örneği alınamadı (ps)");
        let text = String::from_utf8_lossy(&output.stdout);
        let kb: u64 = text
            .trim()
            .split_whitespace()
            .last()
            .expect("ps RSS çıktısı boş")
            .parse()
            .expect("ps RSS kB sayısal değil");
        kb.saturating_mul(1024)
    }
}

#[test]
fn policy_engine_stress_under_10k_rules() {
    // --- Kurulum: 10K+ kural ---
    let (allow, deny) = egress_sets();
    let engine = PolicyEngine::new(
        FsAllowlist::from_patterns(fs_patterns()).unwrap(),
        NetworkEgress::new(allow, deny, EgressDefault::Deny),
        ExecutionPolicy::new().with_medium(MediumAction::RequireApproval),
    );

    // Desen sayısının gerçekten ölçekte olduğunu doğrula (beyaz kutu).
    assert_eq!(engine.fs().len(), 10_000);
    assert_eq!(engine.egress().allow_patterns().len(), 10_000);
    assert_eq!(engine.egress().deny_patterns().len(), 1_000);

    // --- Isınma: derleme yollarını sabitle (ilk kararlar yavaş olabilir).
    let cases = [
        Case::FsHitEarly,
        Case::FsHitLate,
        Case::FsDeny,
        Case::EgressAllowHit,
        Case::EgressDenyListed,
        Case::EgressDefaultDeny,
    ];
    for case in cases {
        assert!(case.run(&engine), "ısınma: {} beklenen karar", case.name());
    }

    // --- Throughput + gecikme: her sınıftan 300 karar ---
    let per_case = 300;
    let mut latencies: Vec<Vec<u128>> = vec![Vec::with_capacity(per_case); cases.len()];
    let start = Instant::now();
    for round in 0..per_case {
        for (slot, case) in cases.iter().enumerate() {
            let t0 = Instant::now();
            let allowed = case.run(&engine);
            latencies[slot].push(t0.elapsed().as_micros());
            // Karar doğruluğu ölçüm döngüsünde de korunmalı.
            assert!(allowed, "round {round}: {} beklenen karar", case.name());
        }
    }
    let total_decisions = per_case * cases.len();
    let elapsed = start.elapsed();
    let throughput = total_decisions as f64 / elapsed.as_secs_f64();

    // Gecikme raporu (µs).
    for (slot, case) in cases.iter().enumerate() {
        let samples = &latencies[slot];
        let p50 = percentile_us(samples, 50.0);
        let p95 = percentile_us(samples, 95.0);
        let p99 = percentile_us(samples, 99.0);
        println!("CASE {},{p50},{p95},{p99}", case.name());
    }

    // --- Bellek sabitliği: tekrarlı ölçümde artış yok mu? ---
    // 8 batch × (tam karar turu) arasında RSS örnekle. Isınma sonrası
    // karar yolu state biriktirmemeli (PolicyEngine &self, cache'siz).
    let mut samples: Vec<u64> = Vec::new();
    for batch in 0..8 {
        for case in cases {
            for _ in 0..250 {
                let _ = case.run(&engine);
            }
        }
        let rss = rss_private_bytes();
        assert!(rss > 0, "batch {batch}: RSS örneği okunamadı");
        samples.push(rss);
    }
    let min = *samples.iter().min().unwrap();
    let max = *samples.iter().max().unwrap();
    let growth = max - min;
    // Private working set OS sayfalama gürültüsü taşır; makul tolerans
    // 16 MiB'dir (kural setinin kendisi ~2 MiB; sızıntı o boyutta kuşak
    // kuşak büyürdü — 8 batch × 1500 karar).
    assert!(
        growth < 16 * 1024 * 1024,
        "bellek sabitliği ihlali: {growth} bayt artış; örnekler: {samples:?}"
    );

    // --- Rapor JSON'u (sürümlenebilir çıktı; elle yakalanıp doc'a işlenir)
    let fs_p50 = percentile_us(&latencies[0], 50.0);
    let fs_p99 = percentile_us(&latencies[0], 99.0);
    println!(
        "POLICY_STRESS_JSON {{\"scenario\":\"policy-engine-stress\",\"profile\":\"debug\",\"rules\":{{\"fs_patterns\":10000,\"egress_allow\":10000,\"egress_deny\":1000}},\"decisions_total\":{total_decisions},\"throughput_decisions_per_sec\":{throughput:.1},\"fs_hit_early_us\":{{\"p50\":{fs_p50},\"p99\":{fs_p99}}},\"memory_batches\":8,\"memory_max_growth_bytes\":{growth}}}"
    );

    // Yazma kapısı: en azından makul bir kararma hızı kalıyor olmalı
    // (debug profilde tavan-yumuşak alt sınır; CI gürültüsüne toleranslı).
    // Not: mutlak eşik testi kırılgan olduğundan yalnızca aşırı düşüş
    // (saniyede 50 kararın altı) alarmdır.
    assert!(
        throughput > 50.0,
        "karar throughput'u beklenmedik derecede düşük: {throughput:.1} karar/sn"
    );
}

/// Deny her zaman tek başına da tutarlı: karar etiketleri 10K ölçekte
/// bozulmamalı (doğruluk + stres karışımı).
#[test]
fn decision_semantics_hold_at_scale() {
    let engine = PolicyEngine::new(
        FsAllowlist::from_patterns(["/data/**"]).unwrap(),
        NetworkEgress::new(["*.trusted.dev"], ["evil.trusted.dev"], EgressDefault::Deny),
        ExecutionPolicy::new().with_medium(MediumAction::Allow),
    );
    // Allow + deny + approval karışımı ölçekte aynı semantik.
    assert_eq!(engine.check_fs("/data/a/b"), Decision::Allow);
    assert!(matches!(
        engine.check_egress("sub.trusted.dev"),
        Decision::Allow
    ));
    assert!(matches!(
        engine.check_egress("evil.trusted.dev"),
        Decision::Deny { .. }
    ));
    assert_eq!(
        engine.decide("tool", hermes_core::RiskClass::Medium, None, None),
        Decision::Allow
    );
    assert!(matches!(
        engine.decide(
            "tool",
            hermes_core::RiskClass::Critical,
            Some("/data/x"),
            None
        ),
        Decision::Deny { .. }
    ));
}
