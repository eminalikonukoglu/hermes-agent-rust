//! Turn bütçesi defteri: iteration ve duvar saati sınırlarının tek karar noktası.
//!
//! `docs/03-agent-engine.md` §5.4/§6.4'teki `Budget` + `BudgetLedger` sözleşmesinin
//! Phase-1 çekirdeği: iteration limiti ve duvar saati deadline'ı izlenir, usage
//! birikimi saturating toplamla tutulur, %80 wrap-up eşiği sabit olarak taşınır.
//! Token/para limitleri ve grace-call semantiği sonraki adımlarda genişletilir.

use std::time::{Duration, Instant};

use crate::core_types::Usage;

/// Wrap-up eşiği: bütçenin bu oranına ulaşıldığında tek seferlik kapanış duyurusu
/// verilir (parity: `0.8 * run_budget`).
pub const WRAPUP_THRESHOLD_RATIO: f64 = 0.8;

/// Turn ömrünce tüketimi izleyen defter.
///
/// Loop her model çağrısından önce [`BudgetLedger::charge_iteration`] çağırır ve
/// döngünün başında [`BudgetLedger::is_exhausted`] ile durup durmayacağına karar
/// verir (Python parity: `api_call_count < max_iterations` + grace kararının
/// tek ifadelere bölünmemiş hali).
#[derive(Debug, Clone)]
pub struct BudgetLedger {
    max_iterations: u32,
    iteration_count: u32,
    wall_clock_budget: Option<Duration>,
    wall_clock_deadline: Option<Instant>,
    usage_accum: Usage,
}

impl BudgetLedger {
    /// Yeni defter kurar; `wall_clock` verilirse deadline başlangıç anına göre
    /// hesaplanır.
    pub fn new(max_iterations: u32, wall_clock: Option<Duration>) -> Self {
        let started_at = Instant::now();
        Self {
            max_iterations,
            iteration_count: 0,
            wall_clock_budget: wall_clock,
            wall_clock_deadline: wall_clock.map(|budget| started_at + budget),
            usage_accum: Usage::default(),
        }
    }

    /// Bir iteration harcar (saturating) ve yeni sayacı döner.
    pub fn charge_iteration(&mut self) -> u32 {
        self.iteration_count = self.iteration_count.saturating_add(1);
        self.iteration_count
    }

    /// Bir API çağrısının usage'ını birikime ekler (saturating toplam).
    pub fn consume_usage(&mut self, usage: Usage) {
        self.usage_accum = self.usage_accum.saturating_add(usage);
    }

    /// Bütçe tükendi mi? (iteration limiti doldu **veya** duvar saati deadline'ı geçti)
    pub fn is_exhausted(&self) -> bool {
        self.iteration_count >= self.max_iterations
            || self
                .wall_clock_deadline
                .is_some_and(|deadline| Instant::now() >= deadline)
    }

    /// Wrap-up eşiği aşıldı mı? (iteration veya duvar saatinin %80'i)
    ///
    /// Aşıldığında loop, tek seferlik kapanış (wrap-up) duyurusu yapmalıdır
    /// (parity: `_maybe_inject_run_budget_wrapup`). Duyuru uygulanmıştır:
    /// [`crate::events::TurnEvent::BudgetWrapup`] event'i + transcript'e
    /// kullanıcı-kanalı duyurusu; duyuru sonrası yeni dalga istekleri
    /// `deferred_until` taşıyan tool-result ile ertelenir (ADR 0007 §1).
    pub fn wrapup_threshold_reached(&self) -> bool {
        if self.max_iterations == 0 {
            return true;
        }
        if self.iteration_count as f64 / self.max_iterations as f64 >= WRAPUP_THRESHOLD_RATIO {
            return true;
        }
        if let (Some(deadline), Some(total)) = (self.wall_clock_deadline, self.wall_clock_budget) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            return remaining.as_secs_f64() <= total.as_secs_f64() * (1.0 - WRAPUP_THRESHOLD_RATIO);
        }
        false
    }

    /// Maksimum iteration sayısı.
    pub fn max_iterations(&self) -> u32 {
        self.max_iterations
    }

    /// Şu ana kadar harcanan iteration sayısı.
    pub fn iteration_count(&self) -> u32 {
        self.iteration_count
    }

    /// Kalan iteration sayısı (saturating).
    pub fn remaining_iterations(&self) -> u32 {
        self.max_iterations.saturating_sub(self.iteration_count)
    }

    /// Birikmiş usage kopyası.
    pub fn usage(&self) -> Usage {
        self.usage_accum
    }

    /// Deadline'ı dışarıdan ayarlar (test determinizmi ve dış saat senkronizasyonu
    /// için). `None` duvar saati sınırını kaldırır.
    pub fn override_deadline(&mut self, deadline: Option<Instant>) {
        self.wall_clock_deadline = deadline;
    }
}
