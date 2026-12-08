//! Kaynak kotası enforcement testleri — PLAN §14 "Resource: CPU, RAM,
//! token quotas" satırının politika düzeyindeki doğrulaması.
//!
//! Bir turn simülasyonu üzerinden üç değişmez denetlenir:
//! 1. **Enforce bütünlüğü**: herhangi bir kota boyutu aşıldığında turn
//!    durur ve ret `QuotaKind` + model-dostu ayrıntı taşır.
//! 2. **Ret tüketmez**: reddedilen çağrı/çıktı/token birikimi değiştirmez
//!    (yarım-hak sızıntısı yok).
//! 3. **Yeni turn = taze durum**: [`hermes_security::QuotaState::new`]
//!    tüm boyutları sıfırlar (turn başına ömür sözleşmesi).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use hermes_security::{QuotaDecision, QuotaKind, QuotaState, ResourceQuotas};

/// Sıralı turn saati: tek `Instant`'tan artan sanal zaman (deterministik
/// rate-limit penceresi için).
struct VirtualClock(Instant);

impl VirtualClock {
    fn new() -> Self {
        Self(Instant::now())
    }

    fn tick(&mut self, secs: u64) -> Instant {
        self.0 += Duration::from_secs(secs);
        self.0
    }
}

/// Turn sonuç etiketi (enforce düzeyinin ürettiği model-dostu özet).
enum TurnStep {
    /// Çağrı tüm kapılardan geçti.
    Ran,
    /// Bir kapı ret etti; turn kapanır.
    Blocked {
        /// Hangi kota boyutu ret verdi.
        quota: QuotaKind,
    },
}

/// Tek "çağrı" adımı: kota kapılarından sırayla geçer; ilk ret turn'ü
/// kapatır (executor sözleşmesinin örneği). Kapı sırası: çağrı penceresi →
/// çıktı baytı → token → CPU.
fn step_call(
    quotas: &ResourceQuotas,
    state: &mut QuotaState,
    clock: &mut VirtualClock,
    output_bytes: u64,
    tokens: u64,
    cpu: Duration,
) -> TurnStep {
    if let QuotaDecision::Exceeded { quota, .. } = quotas.check_call(state, clock.tick(0)) {
        return TurnStep::Blocked { quota };
    }
    if let QuotaDecision::Exceeded { quota, .. } = quotas.check_output(state, output_bytes) {
        return TurnStep::Blocked { quota };
    }
    if let QuotaDecision::Exceeded { quota, .. } = quotas.check_tokens(state, tokens) {
        return TurnStep::Blocked { quota };
    }
    if let QuotaDecision::Exceeded { quota, .. } = quotas.check_cpu(cpu) {
        return TurnStep::Blocked { quota };
    }
    TurnStep::Ran
}

#[test]
fn cpu_quota_blocks_runaway_call() {
    let quotas = ResourceQuotas {
        max_cpu_secs: 5,
        ..ResourceQuotas::default()
    };
    // 4 sn çağrı: izinli.
    assert!(quotas.check_cpu(Duration::from_secs(4)).is_allowed());
    // 6 sn çağrı: ret — CPU boyutu etiketiyle.
    match quotas.check_cpu(Duration::from_secs(6)) {
        QuotaDecision::Exceeded { quota, detail } => {
            assert_eq!(quota, QuotaKind::CpuSeconds);
            assert!(detail.contains("6.0"), "ayrıntı: {detail}");
        }
        other => panic!("Exceeded bekleniyordu: {other:?}"),
    }
}

#[test]
fn memory_budget_is_advisory_policy_surface() {
    // max_mem_mb süreç bazlı izlemeye danışma limitidir; politika düzeyinde
    // karşılığı mem_budget_bytes'tır. Enforce, dış ölçerle (OSRSS) şöyle
    // birleşir: ölçülen bayt > bütçe → dışarıda ret.
    let quotas = ResourceQuotas {
        max_mem_mb: 128,
        ..ResourceQuotas::default()
    };
    let budget = quotas.mem_budget_bytes();
    assert_eq!(budget, 128 * 1024 * 1024);

    // Simüle edilmiş ölçer okuması: bütçe altında izin, üstünde ret.
    let measured: u64 = 129 * 1024 * 1024;
    assert!(measured > budget, "ölçer bütçeyi aştı → dışarıda ret");
}

#[test]
fn token_quota_stops_the_turn_without_consuming_denied_budget() {
    let quotas = ResourceQuotas {
        max_tokens: 1_000,
        ..ResourceQuotas::default()
    };
    let mut state = QuotaState::new();

    // 3 çağrı × 300 token = 900: hepsi izinli.
    for turn in 0..3 {
        match quotas.check_tokens(&mut state, 300) {
            QuotaDecision::Allowed => {}
            other => panic!("turn {turn} beklenmedik ret: {other:?}"),
        }
    }
    assert_eq!(state.tokens_used, 900);

    // 400'lük 4. çağrı: 1300 > 1000 → ret; birikim 900 kalır.
    match quotas.check_tokens(&mut state, 400) {
        QuotaDecision::Exceeded { quota, detail } => {
            assert_eq!(quota, QuotaKind::Tokens);
            assert!(
                detail.contains("1.300") || detail.contains("1300"),
                "{detail}"
            );
        }
        other => panic!("Exceeded bekleniyordu: {other:?}"),
    }
    assert_eq!(state.tokens_used, 900, "ret tüketmemeli");

    // Küçük ek (100): sığar → izin (bütçe dolana kadar esnek).
    assert!(quotas.check_tokens(&mut state, 100).is_allowed());
    assert_eq!(state.tokens_used, 1_000);

    // Bütçe doldu: her ek token ret — turn kapanır.
    assert!(matches!(
        quotas.check_tokens(&mut state, 1),
        QuotaDecision::Exceeded { .. }
    ));
}

#[test]
fn fresh_turn_state_resets_every_dimension() {
    let quotas = ResourceQuotas {
        max_calls_per_min: 2,
        max_output_bytes: 500,
        max_tokens: 300,
        max_cpu_secs: 1,
        max_mem_mb: 64,
    };
    let mut state = QuotaState::new();
    let mut clock = VirtualClock::new();

    // İlk turn: iki çağrı, bütçeleri doldur.
    assert!(quotas.check_call(&mut state, clock.tick(0)).is_allowed());
    assert!(quotas.check_call(&mut state, clock.tick(0)).is_allowed());
    assert!(quotas.check_output(&mut state, 500).is_allowed());
    assert!(quotas.check_tokens(&mut state, 300).is_allowed());

    // Her boyut ret.
    assert!(matches!(
        quotas.check_call(&mut state, clock.tick(0)),
        QuotaDecision::Exceeded { .. }
    ));
    assert!(matches!(
        quotas.check_output(&mut state, 1),
        QuotaDecision::Exceeded { .. }
    ));
    assert!(matches!(
        quotas.check_tokens(&mut state, 1),
        QuotaDecision::Exceeded { .. }
    ));

    // Yeni turn: taze QuotaState ile her boyut yeniden izinli.
    let mut fresh = QuotaState::new();
    assert!(quotas.check_call(&mut fresh, clock.tick(0)).is_allowed());
    assert!(quotas.check_output(&mut fresh, 100).is_allowed());
    assert!(quotas.check_tokens(&mut fresh, 100).is_allowed());
    assert!(quotas.check_cpu(Duration::from_millis(10)).is_allowed());
}

#[test]
fn combined_enforcement_first_deny_wins_and_state_stays_consistent() {
    // Yük çağrısı: hem output hem token aşımını aynı anda tetikler.
    // Sıra: call → output → token → cpu; ilk ret output'ta gelir.
    let quotas = ResourceQuotas {
        max_calls_per_min: 10,
        max_output_bytes: 100,
        max_tokens: 100,
        max_cpu_secs: 30,
        max_mem_mb: 64,
    };
    let mut state = QuotaState::new();
    let mut clock = VirtualClock::new();

    let step = step_call(
        &quotas,
        &mut state,
        &mut clock,
        150,
        50,
        Duration::from_secs(1),
    );
    match step {
        TurnStep::Blocked { quota, .. } => assert_eq!(quota, QuotaKind::OutputBytes),
        TurnStep::Ran => panic!("output aşımı ret bekleniyordu"),
    }
    // Ret sonrası birikim: yalnızca çağrı penceresi yazıldı (o adım izinli);
    // output/token 0 — ret edilen adım hak tüketmedi.
    assert_eq!(state.call_window.len(), 1);
    assert_eq!(state.output_bytes, 0);
    assert_eq!(state.tokens_used, 0);
}

#[test]
fn rate_limit_blocks_fourth_call_in_window() {
    let quotas = ResourceQuotas {
        max_calls_per_min: 3,
        ..ResourceQuotas::default()
    };
    let mut state = QuotaState::new();
    let mut clock = VirtualClock::new();

    for _ in 0..3 {
        assert!(quotas.check_call(&mut state, clock.tick(0)).is_allowed());
    }
    // 4. çağrı: pencere dolu → ret; pencere boyu 3'te kalır.
    match quotas.check_call(&mut state, clock.tick(0)) {
        QuotaDecision::Exceeded { quota, detail } => {
            assert_eq!(quota, QuotaKind::CallsPerMinute);
            assert!(detail.contains("3"), "ayrıntı: {detail}");
        }
        other => panic!("Exceeded bekleniyordu: {other:?}"),
    }
    assert_eq!(state.call_window.len(), 3);
}
