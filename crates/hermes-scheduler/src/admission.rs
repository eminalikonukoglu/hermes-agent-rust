//! Admission control: eşzamanlılık tavanı + spawn hızı kovası.
//!
//! docs/09 §5.2-5.3'ün basitleştirilmiş alt katman karşılığı: her talep türü
//! (agent/task) kendi eşzamanlılık tavanına ve token kovasına sahiptir. Tavan
//! dolu ya da kovada token yoksa talep **reddedilir, kuyruğa alınmaz**
//! ("reject, don't queue" — base-hermes parity, docs/09 §13). Kova tamsayı
//! mili-token birimiyle çalışır; zaman [`Clock`] üzerinden enjekte edilir.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::clock::Clock;
use crate::lock;

/// Bir token = 1000 mili-token.
const MILLI: u64 = 1000;

/// Talep türü: agent spawn mı, doğrudan task yürütme mi?
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AdmissionKind {
    /// Agent spawn talepleri (multi-agent orkestrasyonu).
    Agent,
    /// Doğrudan görev yürütme talepleri (cron/swarm dışı birim işler).
    Task,
}

/// Talep türü başına limitler.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdmissionLimits {
    /// Eşzamanlı izin tavanı.
    pub max_concurrent: usize,
    /// Token kovası kapasitesi (burst).
    pub burst_tokens: u32,
    /// Her [`AdmissionLimits::refill_interval`] aralığında eklenen token sayısı.
    pub refill_tokens: u32,
    /// Token yenileme aralığı.
    pub refill_interval: Duration,
}

impl AdmissionLimits {
    /// Varsayılan hız ayarlı limit: burst = eşzamanlılık tavanı, saniyede 10 token.
    pub fn new(max_concurrent: usize) -> Self {
        Self {
            max_concurrent,
            burst_tokens: u32::try_from(max_concurrent).unwrap_or(u32::MAX),
            refill_tokens: 1,
            refill_interval: Duration::from_millis(100),
        }
    }
}

/// Tek talep türünün anlık durumu.
#[derive(Debug)]
struct KindState {
    limits: AdmissionLimits,
    active: usize,
    /// Kova içeriği (mili-token).
    tokens_milli: u64,
    last_refill_ms: u64,
}

impl KindState {
    fn new(limits: AdmissionLimits, now_ms: u64) -> Self {
        Self {
            tokens_milli: u64::from(limits.burst_tokens) * MILLI,
            limits,
            active: 0,
            last_refill_ms: now_ms,
        }
    }
}

/// Eşzamanlılık + spawn hızı admission denetimi.
///
/// [`Self::try_acquire`] iki kapıyı da sırayla denetler: önce eşzamanlılık
/// tavanı, sonra kova. Her iki kapıda da talep reddedilir; bekleyen yoktur.
pub struct AdmissionControl {
    clock: Arc<dyn Clock>,
    agent: Mutex<KindState>,
    task: Mutex<KindState>,
}

impl std::fmt::Debug for AdmissionControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdmissionControl").finish_non_exhaustive()
    }
}

impl AdmissionControl {
    /// Verilen limitler ve saatle denetim açar.
    pub fn new(
        agent_limits: AdmissionLimits,
        task_limits: AdmissionLimits,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let now_ms = clock.now_ms();
        Self {
            clock,
            agent: Mutex::new(KindState::new(agent_limits, now_ms)),
            task: Mutex::new(KindState::new(task_limits, now_ms)),
        }
    }

    /// İzin talebi: kabul edilirse `true`, limit/kova doluysa `false` (redil).
    /// Kabul bir eşzamanlılık izni VE bir kova token'ı harcar.
    pub fn try_acquire(&self, kind: AdmissionKind) -> bool {
        let now_ms = self.clock.now_ms();
        let mut state = lock(self.state(kind));
        refill(&mut state, now_ms);
        if state.active >= state.limits.max_concurrent {
            return false;
        }
        if state.tokens_milli < MILLI {
            return false;
        }
        state.active += 1;
        state.tokens_milli -= MILLI;
        true
    }

    /// İzin iadesi: eşzamanlılık iznini geri koyar; harcanan kova token'ı
    /// iade edilmez (hız kovası amaç gereği tüketilir).
    pub fn release(&self, kind: AdmissionKind) {
        let mut state = lock(self.state(kind));
        if state.active == 0 {
            tracing::warn!(kind = ?kind, "admission release: aktif izin yok, iade yok sayıldı");
            return;
        }
        state.active -= 1;
    }

    /// Tür için aktif izin sayısı.
    pub fn active(&self, kind: AdmissionKind) -> usize {
        lock(self.state(kind)).active
    }

    /// Tür için kalan eşzamanlılık izni.
    pub fn available(&self, kind: AdmissionKind) -> usize {
        let state = lock(self.state(kind));
        state.limits.max_concurrent.saturating_sub(state.active)
    }

    /// Tür için kovadaki token sayısı (mili-token); okuma öncesi kova tazelenir.
    pub fn tokens_milli(&self, kind: AdmissionKind) -> u64 {
        let now_ms = self.clock.now_ms();
        let mut state = lock(self.state(kind));
        refill(&mut state, now_ms);
        state.tokens_milli
    }

    fn state(&self, kind: AdmissionKind) -> &Mutex<KindState> {
        match kind {
            AdmissionKind::Agent => &self.agent,
            AdmissionKind::Task => &self.task,
        }
    }
}

/// Kovayı `now_ms`'e kadar tazeler; kısmi aralık `last_refill_ms`'te birikir.
fn refill(state: &mut KindState, now_ms: u64) {
    let interval_ms = state.limits.refill_interval.as_millis() as u64;
    if state.limits.refill_tokens == 0 || interval_ms == 0 {
        state.last_refill_ms = now_ms;
        return;
    }
    let elapsed = now_ms.saturating_sub(state.last_refill_ms);
    let periods = elapsed / interval_ms;
    if periods == 0 {
        return;
    }
    let cap = u64::from(state.limits.burst_tokens) * MILLI;
    let gained = periods
        .saturating_mul(u64::from(state.limits.refill_tokens))
        .saturating_mul(MILLI);
    state.tokens_milli = state.tokens_milli.saturating_add(gained).min(cap);
    state.last_refill_ms = state.last_refill_ms.saturating_add(periods * interval_ms);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::VirtualClock;

    fn control(
        agent: AdmissionLimits,
        task: AdmissionLimits,
    ) -> (AdmissionControl, Arc<VirtualClock>) {
        let clock = Arc::new(VirtualClock::new(0));
        (AdmissionControl::new(agent, task, clock.clone()), clock)
    }

    #[test]
    fn rejects_when_concurrency_limit_is_reached() {
        // kova limit testini bulanıklaştırmasın: bol token, dar eşzamanlılık
        let agent = AdmissionLimits {
            max_concurrent: 2,
            burst_tokens: 10,
            refill_tokens: 1,
            refill_interval: Duration::from_millis(100),
        };
        let (control, _) = control(agent, AdmissionLimits::new(2));
        assert!(control.try_acquire(AdmissionKind::Agent));
        assert!(control.try_acquire(AdmissionKind::Agent));
        assert_eq!(control.active(AdmissionKind::Agent), 2);
        assert_eq!(control.available(AdmissionKind::Agent), 0);
        // redil: kuyruk yok
        assert!(!control.try_acquire(AdmissionKind::Agent));
        // iade sonrası kabul
        control.release(AdmissionKind::Agent);
        assert_eq!(control.available(AdmissionKind::Agent), 1);
        assert!(control.try_acquire(AdmissionKind::Agent));
    }

    #[test]
    fn kinds_have_independent_buckets() {
        let (control, _) = control(AdmissionLimits::new(1), AdmissionLimits::new(1));
        assert!(control.try_acquire(AdmissionKind::Agent));
        assert!(control.try_acquire(AdmissionKind::Task));
        assert!(!control.try_acquire(AdmissionKind::Agent));
        assert!(!control.try_acquire(AdmissionKind::Task));
    }

    #[test]
    fn token_bucket_refills_deterministically() {
        let agent = AdmissionLimits {
            max_concurrent: 10,
            burst_tokens: 2,
            refill_tokens: 1,
            refill_interval: Duration::from_millis(100),
        };
        let (control, clock) = control(agent, AdmissionLimits::new(10));
        // burst tükendi; eşzamanlılık tavanı hâlâ boş ama kova boş
        assert!(control.try_acquire(AdmissionKind::Agent));
        assert!(control.try_acquire(AdmissionKind::Agent));
        assert_eq!(control.tokens_milli(AdmissionKind::Agent), 0);
        assert!(!control.try_acquire(AdmissionKind::Agent));
        // 100 ms → 1 token
        clock.advance_ms(100);
        assert_eq!(control.tokens_milli(AdmissionKind::Agent), 1000);
        assert!(control.try_acquire(AdmissionKind::Agent));
        // aynı anda yeni token birikmez
        assert!(!control.try_acquire(AdmissionKind::Agent));
        // 250 ms → 2 token (kısmi aralık birikir)
        clock.advance_ms(250);
        assert!(control.try_acquire(AdmissionKind::Agent));
        assert!(control.try_acquire(AdmissionKind::Agent));
        assert!(!control.try_acquire(AdmissionKind::Agent));
        // kova token'ı harcanmış kalır; izin iadesi kovayı doldurmaz
        for _ in 0..5 {
            control.release(AdmissionKind::Agent);
        }
        assert_eq!(control.active(AdmissionKind::Agent), 0);
        assert!(!control.try_acquire(AdmissionKind::Agent));
        clock.advance_ms(100);
        assert!(control.try_acquire(AdmissionKind::Agent));
    }

    #[test]
    fn release_without_acquire_is_ignored() {
        let (control, _) = control(AdmissionLimits::new(1), AdmissionLimits::new(1));
        control.release(AdmissionKind::Agent);
        assert_eq!(control.active(AdmissionKind::Agent), 0);
        assert!(control.try_acquire(AdmissionKind::Agent));
    }

    #[test]
    fn zero_limit_rejects_everything() {
        let (control, _) = control(AdmissionLimits::new(0), AdmissionLimits::new(0));
        assert!(!control.try_acquire(AdmissionKind::Agent));
        assert!(!control.try_acquire(AdmissionKind::Task));
    }

    #[test]
    fn limits_default_rate_settings() {
        let limits = AdmissionLimits::new(7);
        assert_eq!(limits.max_concurrent, 7);
        assert_eq!(limits.burst_tokens, 7);
        assert_eq!(limits.refill_tokens, 1);
        assert_eq!(limits.refill_interval, Duration::from_millis(100));
    }
}
