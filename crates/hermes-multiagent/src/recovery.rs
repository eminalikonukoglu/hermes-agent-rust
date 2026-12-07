//! Heartbeat watchdog ve lease geri kazanımı (docs/09 §11 + ADR 0007 §4).
//!
//! Sözleşme (docs/09 §11 "Crash tespiti"): her agent `heartbeat_interval`
//! (varsayılan 15 s) aralığında heartbeat yayınlar; **3 ardışık eksik
//! heartbeat (≈45 s)** sonrasında agent'ın kiraları düşürülür ve kaynakları
//! `ready` kuyruğuna geri döner (bu crate'te karşılığı: kira serbest kalır ve
//! bekleyen adımın retry/backoff döngüsü onu yeniden alır — bkz.
//! [`crate::orchestrator`] claim entegrasyonu).
//!
//! Kiraların kendisi `hermes-scheduler`'ın [`ClaimRegistry`]sidir (tek
//! gerçeği oradadır; bu crate onun üstüne liveness katmanı ekler):
//!
//! - [`LeaseGuardian::track`] — kira alımından sonra sahibi gözcüye kaydeder
//!   (ilk heartbeat, sonraki "son görülme" taban çizgisidir).
//! - [`LeaseGuardian::heartbeat`] / [`LeaseGuardian::heartbeat_renew`] —
//!   canlılık damgası; `heartbeat_renew` ayrıca ADR 0007 §4 gereği kiraları
//!   `şimdi + ttl`'ye uzatır (uzun çağrıda kiranın aradan düşmemesi için).
//! - [`LeaseGuardian::sweep`] — gözcü turu: taban çizgisinden beri
//!   `interval × tolerated_misses` süredir sessiz kalan sahiplerin kiraları
//!   defterden düşürülür ve [`ReclaimReport`] ile bildirilir.
//!
//! Parmak izi: docs/09 §11'de belirtildiği gibi tek-süreç (tokio) modelinde
//! PID yoktur; liveness parmak izi "son heartbeat zamanı"dır. Kiranın kendi
//! TTL'i ayrıca çalışır: hiç heartbeat almayan sahipler bile TTL dolunca
//! [`ClaimRegistry::inspect`] üzerinden geri kazanılabilir; gözcünün katkısı
//! **geri kazanım süresini TTL'den bağımsız olarak 45 s'ye sabitlemek**tir.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hermes_scheduler::claim::{ClaimError, ClaimRegistry, ResourceKey};
use hermes_scheduler::clock::Clock;

/// Varsayılan heartbeat aralığı (docs/09 §11: 15 s).
pub const DEFAULT_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);

/// Varsayılan tolere edilen kaçırma sayısı (docs/09 §11: 3 ardışık eksik ≈ 45 s).
pub const DEFAULT_TOLERATED_MISSES: u32 = 3;

/// Gözcü politikası: kaçırma eşiği `interval × tolerated_misses`'tir.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchdogPolicy {
    /// Heartbeat aralığı.
    pub interval: Duration,
    /// Tolere edilen ardışık kaçırma sayısı.
    pub tolerated_misses: u32,
}

impl Default for WatchdogPolicy {
    fn default() -> Self {
        Self {
            interval: DEFAULT_HEARTBEAT_INTERVAL,
            tolerated_misses: DEFAULT_TOLERATED_MISSES,
        }
    }
}

impl WatchdogPolicy {
    /// Politikayı doğrular: aralık pozitif, kaçırma eşiği en az 1.
    pub fn validate(&self) -> Result<(), String> {
        if self.interval.is_zero() {
            return Err("heartbeat aralığı sıfır olamaz".to_owned());
        }
        if self.tolerated_misses == 0 {
            return Err("tolerated_misses en az 1 olmalı".to_owned());
        }
        Ok(())
    }

    /// Damgalı sayı: bu politikada bir sahibin sessizlik sınırı (ms).
    #[must_use]
    pub fn silence_budget_ms(&self) -> u64 {
        let interval_ms = u64::try_from(self.interval.as_millis()).unwrap_or(u64::MAX);
        interval_ms.saturating_mul(u64::from(self.tolerated_misses))
    }
}

/// Tek bir sahibin gözcü kaydı.
#[derive(Debug, Clone)]
struct OwnerTrack {
    /// Son canlılık damgası (ms).
    last_seen_ms: u64,
    /// Sahibin tuttuğu kiralar (kira alımında bildirilen küme).
    keys: Vec<ResourceKey>,
}

/// Sweep sonucu: düşen kiraların raporu ("node ready kuyruğuna döner" kanıtı).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReclaimReport {
    /// Kirası düşen sahipler (sahip + bırakılan anahtarlar).
    pub dropped: Vec<DroppedOwner>,
}

/// Sweep'te kirası düşen tek sahip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DroppedOwner {
    /// Sahip agent kimliği.
    pub owner: String,
    /// Defterden düşen kiraların anahtarları.
    pub keys: Vec<ResourceKey>,
}

/// Kiraların canlılık gözcüsü: [`ClaimRegistry`] üstüne heartbeat defteri.
///
/// Gözcü kira GERÇEĞİNİ değiştirmez — kiralar [`ClaimRegistry`]'de yaşar;
/// gözcü yalnız (a) canlılık damgası tutar, (b) sessiz kalan sahiplerin
/// kiralarını defterden **bırakmayı** talep eder. Böylece lease'in tek
/// gerçek kaynağı scheduler defteri kalır (tek-yazıcı ilkesi).
pub struct LeaseGuardian {
    registry: Arc<ClaimRegistry>,
    clock: Arc<dyn Clock>,
    policy: WatchdogPolicy,
    tracked: Mutex<HashMap<String, OwnerTrack>>,
}

impl std::fmt::Debug for LeaseGuardian {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let tracked = self.lock_tracked().len();
        f.debug_struct("LeaseGuardian")
            .field("policy", &self.policy)
            .field("tracked", &tracked)
            .finish_non_exhaustive()
    }
}

impl LeaseGuardian {
    /// Varsayılan politikayla gözcü kurar.
    #[must_use]
    pub fn new(registry: Arc<ClaimRegistry>, clock: Arc<dyn Clock>) -> Self {
        Self::with_policy(registry, clock, WatchdogPolicy::default())
    }

    /// Açık politikayla gözcü kurar.
    ///
    /// # Panik
    /// Geçersiz politikada (sıfır aralık / sıfır kaçırma eşiği) — programlama
    /// hatasıdır, çalışma zamanında sessizce bozulmaya tercih edilir.
    #[must_use]
    pub fn with_policy(
        registry: Arc<ClaimRegistry>,
        clock: Arc<dyn Clock>,
        policy: WatchdogPolicy,
    ) -> Self {
        if let Err(reason) = policy.validate() {
            panic!("geçersiz gözcü politikası: {reason}");
        }
        Self {
            registry,
            clock,
            policy,
            tracked: Mutex::new(HashMap::new()),
        }
    }

    /// Gözcü politikası.
    #[must_use]
    pub fn policy(&self) -> WatchdogPolicy {
        self.policy
    }

    /// Sahibi (kira alımı sonrası) gözcüye kaydeder; taban çizgisi şimdidir
    /// (ilk heartbeat sayılır). Sahip zaten kayıtlıysa anahtar kümesi
    /// güncellenir ve taban çizgisi tazelenir (yeni kira = yeni liveness).
    pub fn track(&self, owner: &str, keys: &[ResourceKey]) {
        let now_ms = self.clock.now_ms();
        self.lock_tracked().insert(
            owner.to_owned(),
            OwnerTrack {
                last_seen_ms: now_ms,
                keys: keys.to_vec(),
            },
        );
    }

    /// Sahibi takipten çıkarır (kiralarını usulünce bıraktığında).
    pub fn untrack(&self, owner: &str) {
        self.lock_tracked().remove(owner);
    }

    /// Canlılık damgası; kiraları yenilemeden yalnız "son görülme"yi tazeler.
    /// Kayıtlı olmayan sahip için sessizce yok sayılır (`false` döner).
    pub fn heartbeat(&self, owner: &str) -> bool {
        let now_ms = self.clock.now_ms();
        match self.lock_tracked().get_mut(owner) {
            Some(track) => {
                track.last_seen_ms = now_ms;
                true
            }
            None => false,
        }
    }

    /// Canlılık damgası + kira uzatma (ADR 0007 §4): takip edilen tüm
    /// anahtarların kirası `şimdi + ttl`'ye uzatılır; damga ancak uzatma
    /// başarılıysa tazelenir (yarım uzatma canlılık izlenimi veremez).
    ///
    /// # Hatalar
    /// [`ClaimError::NotHeld`] — kira defterden düşmüş (TTL doldu ya da
    /// sweep bıraktı); çağıran bunu `ClaimExpired` akışına çevirmelidir.
    pub fn heartbeat_renew(&self, owner: &str, ttl: Duration) -> Result<(), ClaimError> {
        let keys = self
            .lock_tracked()
            .get(owner)
            .map(|track| track.keys.clone());
        let Some(keys) = keys else {
            return Err(ClaimError::NotHeld(ResourceKey::Logical(format!(
                "gözcü kaydı yok: {owner}"
            ))));
        };
        for key in &keys {
            self.registry.renew(owner, key, ttl)?;
        }
        self.heartbeat(owner);
        Ok(())
    }

    /// Gözcü turu: kiraları düşen sahipleri raporlar ve takipten çıkarır.
    ///
    /// İki düşüş nedeni:
    ///
    /// 1. **Sessizlik:** son heartbeat'ten beri `interval × tolerated_misses`
    ///    (dahil) süre geçti.
    /// 2. **Buharlaşma:** sessizlik sınırı dolmasa bile sahibin takip edilen
    ///    kiralarından biri defterde artık yoktur (TTL purge'u veya harici
    ///    release). Gözcü takip defterini defterle hizalar — aksi hâlde
    ///    ölü kiraya `heartbeat_renew` ile "diri" izlenimi verilirdi.
    ///
    /// Canlı ve kirası ayakta olan sahiplere dokunulmaz.
    pub fn sweep(&self) -> ReclaimReport {
        let now_ms = self.clock.now_ms();
        let budget_ms = self.policy.silence_budget_ms();
        let mut report = ReclaimReport::default();
        let mut dropped_owners: Vec<String> = Vec::new();
        {
            let mut tracked = self.lock_tracked();
            for (owner, track) in tracked.iter() {
                let silent_for = now_ms.saturating_sub(track.last_seen_ms);
                if silent_for < budget_ms {
                    // Sessizlik eşiği dolmadı; kiralardan biri defterden
                    // uçmuşsa yine de düşmüş sayılır (buharlaşma).
                    let evaporated = track
                        .keys
                        .iter()
                        .any(|key| self.registry.inspect(key).is_none());
                    if !evaporated {
                        continue;
                    }
                }
                let keys = track.keys.clone();
                for key in &keys {
                    // NotHeld: kira TTL dolup defterden silinmiş olabilir;
                    // sessiz yutulur (amaç kiranın artık sahipsiz olmasıdır).
                    let _ = self.registry.release(owner, key);
                }
                report.dropped.push(DroppedOwner {
                    owner: owner.clone(),
                    keys,
                });
                dropped_owners.push(owner.clone());
            }
            for owner in dropped_owners {
                tracked.remove(&owner);
            }
        }
        report
    }

    fn lock_tracked(&self) -> std::sync::MutexGuard<'_, HashMap<String, OwnerTrack>> {
        match self.tracked.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::time::Duration;

    use hermes_scheduler::claim::ResourceKey;
    use hermes_scheduler::clock::VirtualClock;

    use super::*;

    fn path(id: &str) -> ResourceKey {
        ResourceKey::Path(id.to_owned())
    }

    fn policy_for(interval_ms: u64, misses: u32) -> WatchdogPolicy {
        WatchdogPolicy {
            interval: Duration::from_millis(interval_ms),
            tolerated_misses: misses,
        }
    }

    fn guardian(
        clock: Arc<VirtualClock>,
        registry: Arc<ClaimRegistry>,
        policy: WatchdogPolicy,
    ) -> LeaseGuardian {
        LeaseGuardian::with_policy(registry, clock, policy)
    }

    /// 3 eksik heartbeat (45 s) içinde kira ayakta; sınırı aşınca düşer ve
    /// kaynak serbest kalır ("node ready kuyruğuna döner" — başka sahip
    /// anında alabilir).
    #[test]
    fn stale_agent_loses_lease_after_three_missed_heartbeats() {
        let clock = Arc::new(VirtualClock::new(0));
        let registry = Arc::new(ClaimRegistry::new(clock.clone()));
        let guardian = guardian(
            clock.clone(),
            registry.clone(),
            policy_for(15_000, 3), // 15 s × 3 = 45 s
        );

        // Sahip kirasını alır ve gözcüye kaydolur (taban: t=0). TTL, TTL
        // dolmasın diye kasten uzun: düşüşün NEDENİ heartbeat sessizliğidir.
        registry
            .claim(path("shared.rs"), "agent-a", Duration::from_secs(3600))
            .unwrap_or_else(|err| panic!("claim reddedildi: {err}"));
        guardian.track("agent-a", &[path("shared.rs")]);

        // 3 tam aralık (45 s) dolmadan sweep: kira ayakta.
        clock.advance_ms(44_999);
        let report = guardian.sweep();
        assert!(report.dropped.is_empty());
        assert!(
            registry
                .inspect(&path("shared.rs"))
                .is_some_and(|claim| claim.owner == "agent-a")
        );

        // Sınır aşımı (t=45 s): sweep kirayı düşürür.
        clock.advance_ms(1);
        let report = guardian.sweep();
        assert_eq!(report.dropped.len(), 1);
        assert_eq!(report.dropped[0].owner, "agent-a");
        assert_eq!(report.dropped[0].keys, vec![path("shared.rs")]);
        assert!(registry.inspect(&path("shared.rs")).is_none());

        // ready kuyruğuna dönüş kanıtı: bekleyen sahip anında alır.
        let claim = registry
            .claim(path("shared.rs"), "agent-b", Duration::from_secs(60))
            .unwrap_or_else(|err| panic!("geri kazanılan kira alınamadı: {err}"));
        assert_eq!(claim.owner, "agent-b");

        // Düşen sahip tekrar takipte değil: ikinci sweep yeni rapor üretmez.
        let report = guardian.sweep();
        assert!(report.dropped.is_empty());
    }

    /// Düzenli heartbeat atan sahip sweep'te korunur; kirası devam eder.
    #[test]
    fn live_agent_survives_sweeps() {
        let clock = Arc::new(VirtualClock::new(0));
        let registry = Arc::new(ClaimRegistry::new(clock.clone()));
        let guardian = guardian(clock.clone(), registry.clone(), policy_for(15_000, 3));
        registry
            .claim(path("live.rs"), "agent-a", Duration::from_secs(3600))
            .unwrap_or_else(|err| panic!("claim reddedildi: {err}"));
        guardian.track("agent-a", &[path("live.rs")]);

        // 10 dakika boyunca her 15 s'de bir damga: asla sessizlik sınırına
        // ulaşmaz.
        for _ in 0..40 {
            clock.advance_ms(15_000);
            assert!(guardian.heartbeat("agent-a"));
        }
        let report = guardian.sweep();
        assert!(report.dropped.is_empty());
        assert!(
            registry
                .inspect(&path("live.rs"))
                .is_some_and(|claim| claim.owner == "agent-a")
        );
    }

    /// `heartbeat_renew` kiraları `şimdi + ttl`'ye uzatır ve damgayı tazeler
    /// (ADR 0007 §4: uzun çağrıda otomatik uzatma); kira defterde yokken hata
    /// döner ve damga tazelenmez.
    #[test]
    fn heartbeat_renew_extends_lease_and_flags_lost_claims() {
        let clock = Arc::new(VirtualClock::new(0));
        let registry = Arc::new(ClaimRegistry::new(clock.clone()));
        let guardian = guardian(clock.clone(), registry.clone(), policy_for(15_000, 3));

        let ttl = Duration::from_secs(30);
        registry
            .claim(path("long.rs"), "agent-a", ttl)
            .unwrap_or_else(|err| panic!("claim reddedildi: {err}"));
        guardian.track("agent-a", &[path("long.rs")]);

        // 20 s sonra: kira 30 s'de dolacaktı; uzatma 20+30=50 s'ye taşır.
        clock.advance_ms(20_000);
        guardian
            .heartbeat_renew("agent-a", ttl)
            .unwrap_or_else(|err| panic!("uzatma başarısız: {err}"));
        assert!(
            registry
                .inspect(&path("long.rs"))
                .is_some_and(|claim| claim.lease_expires_at == 50_000)
        );

        // Sessizlik sınırını aş (45 s): sweep kirayı düşürür; sonraki
        // heartbeat_renew artık NotHeld ile reddeder.
        clock.advance_ms(60_000);
        guardian.sweep();
        let error = guardian.heartbeat_renew("agent-a", ttl).unwrap_err();
        assert!(matches!(error, ClaimError::NotHeld(_)));

        // Takipte olmayan sahip de NotHeld alır (sessiz başarı yoktur).
        let error = guardian.heartbeat_renew("agent-hayalet", ttl).unwrap_err();
        assert!(matches!(error, ClaimError::NotHeld(_)));
    }

    /// TTL kendisi de düşürür: heartbeat hiç gelmese bile defterin purge'u
    /// kira bitişinde kaydı düşer; sweep bunun üstüne NotHeld'i sessiz yutar
    /// (çifte koruma, tek gerçek defter scheduler'da).
    #[test]
    fn ttl_expiry_alone_reclaims_even_without_sweep() {
        let clock = Arc::new(VirtualClock::new(0));
        let registry = Arc::new(ClaimRegistry::new(clock.clone()));
        let guardian = guardian(clock.clone(), registry.clone(), policy_for(15_000, 3));

        registry
            .claim(path("ttl.rs"), "agent-a", Duration::from_millis(100))
            .unwrap_or_else(|err| panic!("claim reddedildi: {err}"));
        guardian.track("agent-a", &[path("ttl.rs")]);
        clock.advance_ms(100);
        // TTL bitti ama sweep henüz koşmadı: inspect purge sırasında düşer.
        assert!(registry.inspect(&path("ttl.rs")).is_none());
        let report = guardian.sweep();
        // Sessizlik eşiği dolmasa da kiraları defterden buharlaşan sahip
        // "düşmüş" raporlanır ve takipten çıkarılır (defter-leader hizası).
        assert_eq!(report.dropped.len(), 1);
        assert_eq!(report.dropped[0].keys, vec![path("ttl.rs")]);
    }

    /// Geçersiz gözcü politikası kurulumda panikler (fail-fast).
    #[test]
    #[should_panic(expected = "geçersiz gözcü politikası")]
    fn invalid_policy_is_rejected_at_construction() {
        let clock = Arc::new(VirtualClock::new(0));
        let registry = Arc::new(ClaimRegistry::new(clock.clone()));
        let _guardian = guardian(clock, registry, policy_for(0, 3));
    }
}
