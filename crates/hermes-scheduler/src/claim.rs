//! Kaynak kiraları (claim) + kanonik sıralı all-or-nothing toplu talep.
//!
//! docs/09 §8'in alt katman çekirdeği: exclusive kiralar, TTL kira süresi,
//! optimistic sürüm sayacı (`expected_seq`) ve `acquire_all` ile kanonik sıralama
//! temelli deadlock önleme. docs/09 §12'deki async trait'in senkron gerçeklemesi
//! budur; `async-trait` bu aşamada bağımlılık setinde olmadığından ve testlerin
//! uykusuz kalması istendiğinden senkron API tercih edildi (üst katman sarmayabilir).
//!
//! Kiralar [`Clock`] üzerinden ölçülür; testler [`VirtualClock`] ile
//! deterministiktir. Kiralar exclusive'dir: aynı anda tek sahibi olur.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::clock::Clock;
use crate::lock;

/// Normalize edilmiş kaynak anahtarı (docs/09 §8; orchestrator talimatıyla
/// basitleştirilmiş biçim: `Path(String)` / `Record{table,id}` / `Logical(String)`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ResourceKey {
    /// Dosya/dizin yolu (projeye göreli ya da mutlak; ".." denetimi üst katmandadır).
    Path(String),
    /// Tablo kaydı (ör. SQLite satırı).
    Record {
        /// Kayıt tablosu.
        table: String,
        /// Kayıt birincil anahtarı.
        id: String,
    },
    /// Mantıksal kaynak ("env:production", "branch:main" gibi).
    Logical(String),
}

impl std::fmt::Display for ResourceKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Path(path) => write!(f, "path:{path}"),
            Self::Record { table, id } => write!(f, "record:{table}#{id}"),
            Self::Logical(name) => write!(f, "logical:{name}"),
        }
    }
}

/// Anahtarları kanonik sıraya dizer: önce `Display` dizgesi, eşitlikte türetilmiş
/// `Ord`. Tüm arayanlar toplu taleplerini bu sırayla istediğinde döngüsel bekleme
/// oluşamaz (docs/09 §8.4 deadlock önleme kuralı).
pub fn canonical_order(keys: &[ResourceKey]) -> Vec<ResourceKey> {
    let mut sorted = keys.to_vec();
    sorted.sort_by(|a, b| a.to_string().cmp(&b.to_string()).then_with(|| a.cmp(b)));
    sorted
}

/// Verilmiş kira.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    /// Kiralanan kaynak.
    pub key: ResourceKey,
    /// Sahip agent kimliği.
    pub owner: String,
    /// Kira bitişi (saat milisaniyesi; bitiş anı DAHİL DEĞİLDİR — o anda kira düşer).
    pub lease_expires_at: u64,
    /// Optimistic sürüm sayacı: aynı anahtarın her yeni kirasında artar; Tool
    /// Engine `WriteGuard{key, expected_seq}` sözleşmesine beslenir (docs/09 §8.2).
    pub expected_seq: u64,
}

/// Tek anahtarlı claim reddi (docs/09 §8 denial'ın tek-anahtar hâli).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ClaimConflict {
    /// Anahtar, süresi dolmamış bir kirada (aynı sahibin yeniden talebi de
    /// çatışmadır; uzatma için [`ClaimRegistry::renew`] kullanılmalıdır).
    #[error("kaynak {key} sahibi {holder}; kirası {lease_expires_at} ms'de doluyor")]
    Held {
        /// Çakışan kaynak.
        key: ResourceKey,
        /// Mevcut kira sahibi.
        holder: String,
        /// Mevcut kiranın bitiş zamanı.
        lease_expires_at: u64,
    },
}

/// Claim işlemlerinin genel hataları.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ClaimError {
    /// Sahiplik bulunamadı (kira süresi dolmuş ya da hiç alınmamış).
    #[error("kaynak {0:?} için geçerli sahiplik yok")]
    NotHeld(ResourceKey),
    /// Anahtar başkasının kirasında; yenileme/bırakma reddedildi.
    #[error("kaynak {key} sahibi {holder}; {requested_owner} işlem yapamaz")]
    NotOwner {
        /// İlgili kaynak.
        key: ResourceKey,
        /// Mevcut kira sahibi.
        holder: String,
        /// İşlemi deneyen taraf.
        requested_owner: String,
    },
}

/// Toplu talep reddi: çatışma + geri bırakılan (rollback edilen) kiralar.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("toplu claim reddedildi: {conflict}; geri bırakılanlar: {released:?}")]
pub struct ClaimBatchConflict {
    /// Çakışmaya yol açan red.
    pub conflict: ClaimConflict,
    /// Bu çağrıda alınıp geri bırakılan anahtarlar (kanonik sırada talep edilmişti).
    pub released: Vec<ResourceKey>,
}

/// Defter iç durumu.
#[derive(Debug, Default)]
struct RegistryState {
    /// display-string → canlı kira.
    live: HashMap<String, Claim>,
    /// display-string → o anahtarın son kira sürüm sayacı.
    seq: HashMap<String, u64>,
}

/// Claim defteri: anahtar → canlı kira; monotonik seq sayaçları.
pub struct ClaimRegistry {
    clock: Arc<dyn Clock>,
    state: Mutex<RegistryState>,
}

impl std::fmt::Debug for ClaimRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClaimRegistry").finish_non_exhaustive()
    }
}

impl ClaimRegistry {
    /// Verilen saatle defter açar.
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            state: Mutex::new(RegistryState::default()),
        }
    }

    /// Tek anahtar kira talebi. Anahtar süresi dolmamış bir kiradaysa
    /// [`ClaimConflict::Held`] döner (sahibi arayanın kendisi olsa bile —
    /// uzatma [`Self::renew`] iledir). Süresi dolan kiralar anında geri
    /// kazanılabilir (docs/09 §8 trait sözleşmesi).
    pub fn claim(
        &self,
        key: ResourceKey,
        owner: &str,
        ttl: Duration,
    ) -> Result<Claim, ClaimConflict> {
        let now_ms = self.clock.now_ms();
        let display = key.to_string();
        let mut state = lock(&self.state);
        purge_expired(&mut state, now_ms);
        if let Some(existing) = state.live.get(&display) {
            return Err(ClaimConflict::Held {
                key: existing.key.clone(),
                holder: existing.owner.clone(),
                lease_expires_at: existing.lease_expires_at,
            });
        }
        let seq = state.seq.entry(display.clone()).or_insert(0);
        *seq += 1;
        let claim = Claim {
            key,
            owner: owner.to_owned(),
            lease_expires_at: now_ms.saturating_add(duration_ms(ttl)),
            expected_seq: *seq,
        };
        state.live.insert(display, claim.clone());
        Ok(claim)
    }

    /// Kira bitişini `şimdi + ttl`'ye uzatır. Kirayı yalnızca sahibi yenileyebilir;
    /// süresi dolan kira yenilenemez (yeniden [`Self::claim`] gerekir).
    pub fn renew(
        &self,
        owner: &str,
        key: &ResourceKey,
        ttl: Duration,
    ) -> Result<Claim, ClaimError> {
        let now_ms = self.clock.now_ms();
        let display = key.to_string();
        let mut state = lock(&self.state);
        purge_expired(&mut state, now_ms);
        let Some(existing) = state.live.get_mut(&display) else {
            return Err(ClaimError::NotHeld(key.clone()));
        };
        if existing.owner != owner {
            return Err(ClaimError::NotOwner {
                key: key.clone(),
                holder: existing.owner.clone(),
                requested_owner: owner.to_owned(),
            });
        }
        existing.lease_expires_at = now_ms.saturating_add(duration_ms(ttl));
        Ok(existing.clone())
    }

    /// Kirayı bırakır. Sahiplik yoksa ya da anahtar başkasındaysa hata döner —
    /// sessiz kayıp yoktur.
    pub fn release(&self, owner: &str, key: &ResourceKey) -> Result<(), ClaimError> {
        let now_ms = self.clock.now_ms();
        let display = key.to_string();
        let mut state = lock(&self.state);
        purge_expired(&mut state, now_ms);
        let Some(existing) = state.live.get(&display) else {
            return Err(ClaimError::NotHeld(key.clone()));
        };
        if existing.owner != owner {
            return Err(ClaimError::NotOwner {
                key: key.clone(),
                holder: existing.owner.clone(),
                requested_owner: owner.to_owned(),
            });
        }
        state.live.remove(&display);
        Ok(())
    }

    /// Anahtarın canlı kirası (süresi dolmuşsa `None`).
    pub fn inspect(&self, key: &ResourceKey) -> Option<Claim> {
        let now_ms = self.clock.now_ms();
        let mut state = lock(&self.state);
        purge_expired(&mut state, now_ms);
        state.live.get(&key.to_string()).cloned()
    }

    /// Atomik çoklu talep (all-or-nothing): anahtarlar [`canonical_order`]
    /// sırasıyla istenir; biri bile çatışırsa o ana dek alınanların hepsi geri
    /// bırakılır ve [`ClaimBatchConflict`] döner. Kanonik sıra tüm arayanlarda
    /// aynı olduğundan kısmi sahiplenme yoktur ve döngüsel bekleme (deadlock)
    /// oluşamaz (docs/09 §8.4). Yinelenen anahtarlar tekilleştirilir.
    pub fn acquire_all(
        &self,
        owner: &str,
        keys: Vec<ResourceKey>,
        ttl: Duration,
    ) -> Result<Vec<Claim>, ClaimBatchConflict> {
        let mut seen: HashSet<String> = HashSet::new();
        let unique: Vec<ResourceKey> = keys
            .iter()
            .filter(|key| seen.insert(key.to_string()))
            .cloned()
            .collect();
        let ordered = canonical_order(&unique);
        let mut granted = Vec::with_capacity(ordered.len());
        for key in &ordered {
            match self.claim(key.clone(), owner, ttl) {
                Ok(claim) => granted.push(claim),
                Err(conflict) => {
                    let mut released = Vec::with_capacity(granted.len());
                    for granted_claim in granted.drain(..) {
                        if let Err(err) = self.release(owner, &granted_claim.key) {
                            tracing::warn!(
                                owner = %owner,
                                key = %granted_claim.key,
                                error = %err,
                                "claim rollback: bırakma başarısız"
                            );
                        }
                        released.push(granted_claim.key);
                    }
                    return Err(ClaimBatchConflict { conflict, released });
                }
            }
        }
        Ok(granted)
    }
}

/// Süresi dolan kiraları defterden düşer.
fn purge_expired(state: &mut RegistryState, now_ms: u64) {
    state
        .live
        .retain(|_, claim| claim.lease_expires_at > now_ms);
}

/// Süreyi mili-saniyeye çevirir (taşımada doygun).
fn duration_ms(ttl: Duration) -> u64 {
    u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::VirtualClock;

    const TTL: Duration = Duration::from_millis(100);

    /// `unwrap`/`expect` workspace lint'i yasak; hata beklenmeyen durumda açık
    /// mesajla panikleyen yardımcı.
    fn claim_ok(registry: &ClaimRegistry, key: ResourceKey, owner: &str, ttl: Duration) -> Claim {
        match registry.claim(key, owner, ttl) {
            Ok(claim) => claim,
            Err(err) => panic!("claim reddedildi: {err}"),
        }
    }

    fn require(result: Result<(), ClaimError>) {
        match result {
            Ok(()) => {}
            Err(err) => panic!("beklenmedik claim hatası: {err:?}"),
        }
    }

    fn path(id: &str) -> ResourceKey {
        ResourceKey::Path(id.to_owned())
    }

    #[test]
    fn conflicting_claim_is_rejected_then_reclaimed_after_expiry() {
        let clock = Arc::new(VirtualClock::new(0));
        let registry = ClaimRegistry::new(clock.clone());
        let first = claim_ok(&registry, path("a.rs"), "agent-1", TTL);
        assert_eq!(first.expected_seq, 1);
        let denied = registry.claim(path("a.rs"), "agent-2", TTL);
        assert_eq!(
            denied,
            Err(ClaimConflict::Held {
                key: path("a.rs"),
                holder: "agent-1".to_owned(),
                lease_expires_at: 100,
            })
        );
        // kira dolunca anında geri kazanılabilir
        clock.advance_ms(100);
        let reclaimed = claim_ok(&registry, path("a.rs"), "agent-2", TTL);
        assert_eq!(reclaimed.expected_seq, 2);
        assert_eq!(
            registry.inspect(&path("a.rs")).map(|claim| claim.owner),
            Some("agent-2".to_owned())
        );
    }

    #[test]
    fn same_owner_reclaim_conflicts() {
        let clock = Arc::new(VirtualClock::new(0));
        let registry = ClaimRegistry::new(clock.clone());
        claim_ok(&registry, path("a.rs"), "agent-1", TTL);
        let again = registry.claim(path("a.rs"), "agent-1", TTL);
        assert!(matches!(again, Err(ClaimConflict::Held { holder, .. }) if holder == "agent-1"));
    }

    #[test]
    fn renew_extends_deadline_and_respects_ownership() {
        let clock = Arc::new(VirtualClock::new(0));
        let registry = ClaimRegistry::new(clock.clone());
        claim_ok(&registry, path("a.rs"), "agent-1", TTL);
        clock.advance_ms(50);
        let renewed = registry.renew("agent-1", &path("a.rs"), TTL);
        assert_eq!(renewed.map(|claim| claim.lease_expires_at), Ok(150));
        // 110 ms'de: eski kira bitecekti, uzatılmış kira ayakta
        clock.advance_ms(60);
        assert!(registry.inspect(&path("a.rs")).is_some());
        // sahibi olmayan yenileyemez
        assert_eq!(
            registry.renew("agent-2", &path("a.rs"), TTL),
            Err(ClaimError::NotOwner {
                key: path("a.rs"),
                holder: "agent-1".to_owned(),
                requested_owner: "agent-2".to_owned(),
            })
        );
        // kira bitiminde yenileme mümkün değildir
        clock.advance_ms(40); // t = 150
        assert!(registry.inspect(&path("a.rs")).is_none());
        assert_eq!(
            registry.renew("agent-1", &path("a.rs"), TTL),
            Err(ClaimError::NotHeld(path("a.rs")))
        );
    }

    #[test]
    fn release_then_reclaim_bumps_expected_seq() {
        let clock = Arc::new(VirtualClock::new(0));
        let registry = ClaimRegistry::new(clock.clone());
        claim_ok(&registry, path("a.rs"), "agent-1", TTL);
        require(registry.release("agent-1", &path("a.rs")));
        let second = claim_ok(&registry, path("a.rs"), "agent-2", TTL);
        assert_eq!(second.expected_seq, 2);
        // bırakma kalıcılığı: sahibi olmayan bırakamaz, tekrar bırakma hatalı
        assert_eq!(
            registry.release("agent-1", &path("a.rs")),
            Err(ClaimError::NotOwner {
                key: path("a.rs"),
                holder: "agent-2".to_owned(),
                requested_owner: "agent-1".to_owned(),
            })
        );
        require(registry.release("agent-2", &path("a.rs")));
        assert_eq!(
            registry.release("agent-2", &path("a.rs")),
            Err(ClaimError::NotHeld(path("a.rs")))
        );
    }

    #[test]
    fn acquire_all_rolls_back_on_conflict() {
        let clock = Arc::new(VirtualClock::new(0));
        let registry = ClaimRegistry::new(clock.clone());
        // kanonik sıra: path:x < path:y → çakışma ortada olmalı ki rollback görülsün
        claim_ok(&registry, path("y"), "agent-1", TTL);
        let denied = registry.acquire_all("agent-2", vec![path("y"), path("x")], TTL);
        match denied {
            Err(batch) => {
                assert_eq!(
                    batch.conflict,
                    ClaimConflict::Held {
                        key: path("y"),
                        holder: "agent-1".to_owned(),
                        lease_expires_at: 100,
                    }
                );
                assert_eq!(batch.released, vec![path("x")]);
            }
            Ok(_) => panic!("toplu talep reddedilmeliydi"),
        }
        // rollback eksiksizdir: agent-2 hiçbir kaynakta kalmadı
        assert!(registry.inspect(&path("x")).is_none());
        assert!(matches!(
            registry.inspect(&path("y")),
            Some(claim) if claim.owner == "agent-1"
        ));
    }

    #[test]
    fn acquire_all_succeeds_in_reverse_request_order_and_prevents_deadlock() {
        let clock = Arc::new(VirtualClock::new(0));
        let registry = ClaimRegistry::new(clock.clone());
        // A, ters sırada talep ediyor; kanonik sıraya dizilip [x, y] alır
        let granted = registry
            .acquire_all("agent-1", vec![path("y"), path("x")], TTL)
            .unwrap_or_else(|err| panic!("toplu talep reddedildi: {err}"));
        assert_eq!(
            granted
                .iter()
                .map(|claim| claim.key.clone())
                .collect::<Vec<_>>(),
            vec![path("x"), path("y")]
        );
        // B aynı anahtarları (karşılıklı ters sırada) isteyemez: çakışma + rollback
        assert!(
            registry
                .acquire_all("agent-2", vec![path("x"), path("y")], TTL)
                .is_err()
        );
        // B hiçbir şey tutmuyor → döngüsel bekleme oluşamaz
        assert!(
            registry
                .inspect(&path("x"))
                .is_some_and(|claim| claim.owner == "agent-1")
        );
        // A bırakır, B başarılı olur
        require(registry.release("agent-1", &path("x")));
        require(registry.release("agent-1", &path("y")));
        let granted = registry
            .acquire_all("agent-2", vec![path("x"), path("y")], TTL)
            .unwrap_or_else(|err| panic!("ikinci toplu talep reddedildi: {err}"));
        assert_eq!(granted.len(), 2);
    }

    #[test]
    fn acquire_all_deduplicates_and_handles_empty() {
        let clock = Arc::new(VirtualClock::new(0));
        let registry = ClaimRegistry::new(clock.clone());
        let granted = registry
            .acquire_all("agent-1", vec![path("x"), path("x")], TTL)
            .unwrap_or_else(|err| panic!("toplu talep reddedildi: {err}"));
        assert_eq!(granted.len(), 1);
        assert!(
            registry
                .acquire_all("agent-2", Vec::new(), TTL)
                .unwrap_or_default()
                .is_empty()
        );
    }

    #[test]
    fn canonical_order_is_display_sorted() {
        let keys = vec![
            path("y"),
            ResourceKey::Record {
                table: "tasks".to_owned(),
                id: "42".to_owned(),
            },
            ResourceKey::Logical("branch:main".to_owned()),
            path("x"),
        ];
        assert_eq!(
            canonical_order(&keys),
            vec![
                ResourceKey::Logical("branch:main".to_owned()),
                path("x"),
                path("y"),
                ResourceKey::Record {
                    table: "tasks".to_owned(),
                    id: "42".to_owned(),
                },
            ]
        );
        // Display biçimleri kararlıdır
        assert_eq!(path("tmp/a").to_string(), "path:tmp/a");
        assert_eq!(
            ResourceKey::Record {
                table: "tasks".to_owned(),
                id: "42".to_owned()
            }
            .to_string(),
            "record:tasks#42"
        );
        assert_eq!(
            ResourceKey::Logical("branch:main".to_owned()).to_string(),
            "logical:branch:main"
        );
    }

    #[test]
    fn key_and_claim_serde_roundtrip() {
        let clock = Arc::new(VirtualClock::new(0));
        let registry = ClaimRegistry::new(clock.clone());
        let claim = claim_ok(&registry, path("a.rs"), "agent-1", TTL);
        let json = match serde_json::to_string(&claim) {
            Ok(json) => json,
            Err(err) => panic!("serileştirme başarısız: {err}"),
        };
        let back = match serde_json::from_str::<Claim>(&json) {
            Ok(back) => back,
            Err(err) => panic!("geri yükleme başarısız: {err}"),
        };
        assert_eq!(back, claim);
        let key_json = match serde_json::to_string(&ResourceKey::Record {
            table: "tasks".to_owned(),
            id: "42".to_owned(),
        }) {
            Ok(json) => json,
            Err(err) => panic!("serileştirme başarısız: {err}"),
        };
        assert_eq!(key_json, r#"{"Record":{"table":"tasks","id":"42"}}"#);
    }
}
