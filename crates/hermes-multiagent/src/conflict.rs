//! Conflict resolution: aynı dosya/kayda eşzamanlı yazma → optimistic locking
//! (PLAN §9 kuralı, docs/09 §8.2 sözleşmesi).
//!
//! İki koruma katmanı birlikte çalışır:
//!
//! 1. **Kira (claim):** [`hermes_scheduler::claim::ClaimRegistry`] aynı
//!    anahtara eşzamanlı yazmayı zaten engeller (exclusive kira). Bu, çakışmayı
//!    önleyen birincil mekanizmadır.
//! 2. **Optimistic locking:** kiraya rağmen okuma–yazma arasında kaynak
//!    değişmiş olabilir (kira çalınması, TTL dolması, kira-dışı yazım).
//!    [`VersionLedger`] kaynak başına sürüm sayacını tutar; agent okuduğu
//!    sürümü [`WriteGuard::expected_seq`]'e yazar ve yazma anında
//!    [`VersionLedger::commit`] sürüm **değişmemişse** (CAS) yazımı uygular.
//!    Değişmişse [`ConflictDetected`] döner — hiçbir şey yazılmaz (atomik
//!    reddetme), agent diff'i yeniden okuyup patch'i yeniden üretir (docs/09
//!    §8.3: retry/backoff, model token'ı yakmadan).
//!
//! [`WriteGuard::from_claim`], kira defterinin `expected_seq`'ini yazma
//! guard'ına taşıyan köprüdür (docs/09 §8.2: "claim verildiğinde kaydın
//! seq'i Tool Engine'in WriteGuard{key, expected_seq}'ine yansır"). Sürüm
//! defterinin sürümleriyle kira seq'lerinin hizası kullanım senaryosuna
//! aittir; defterin kendi CAS sözleşmesi bağımsızdır.
//!
//! Kapsam notu (entegratör): gerçek dosya/DB yazımı `hermes-tools` katmanındadır;
//! oradaki adapter "mevcut sürümü doğrula → yaz → sürümü artır" akışını bu
//! defter üzerinden yürütür. Bu crate'te defter, sözleşmenin ve testlerin
//! tek referans uygulamasıdır.

use std::collections::HashMap;
use std::sync::Mutex;

use hermes_scheduler::claim::{Claim, ResourceKey};

/// Optimistic yazma çatışması: beklenen sürüm, defterdeki gerçek sürümle
/// uyuşmuyor. Yazım hiç uygulanmamıştır (kısmi yazı yoktur).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("çakışma tespit edildi: {key} beklenen sürüm {expected_seq}, gerçek {actual_seq}")]
pub struct ConflictDetected {
    /// Çakışan kaynak.
    pub key: ResourceKey,
    /// Agent'ın okuduğu (guard'a yazdığı) sürüm.
    pub expected_seq: u64,
    /// Yazım anındaki gerçek sürüm.
    pub actual_seq: u64,
}

/// Optimistic yazma bileti: okuma anındaki kaynak sürümü.
///
/// `expected_seq`, agent'ın kaynağı **okuduğu andaki** sürümdür; commit
/// anında defterdeki sürüm hâlâ bunaysa yazım geçerlidir.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteGuard {
    /// Yazılacak kaynak.
    pub key: ResourceKey,
    /// Okuma anındaki sürüm.
    pub expected_seq: u64,
    /// Yazıcı agent (denetim için; CAS'a girmez).
    pub owner: String,
}

impl WriteGuard {
    /// Kira defterinin `expected_seq`'ini taşıyan köprü guard (docs/09 §8.2).
    #[must_use]
    pub fn from_claim(claim: &Claim) -> Self {
        Self {
            key: claim.key.clone(),
            expected_seq: claim.expected_seq,
            owner: claim.owner.clone(),
        }
    }
}

/// Kaynak sürüm defteri: `ResourceKey → u64` CAS muhasebesi.
///
/// Sürüm 0'dan başlar ("henüz hiç yazılmadı"); her başarılı commit bir
/// artırır. Başarısız commit defteri DEĞİŞTİRMEZ (atomiklik).
#[derive(Debug, Default)]
pub struct VersionLedger {
    versions: Mutex<HashMap<String, u64>>,
}

impl VersionLedger {
    /// Boş defter.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Kaynağın mevcut sürümü (hiç yazılmadıysa 0).
    #[must_use]
    pub fn version(&self, key: &ResourceKey) -> u64 {
        *self.lock_versions().get(&key.to_string()).unwrap_or(&0)
    }

    /// Mevcut sürümü taşıyan yazma bileti üretir (okuma-bitti/çalışmaya-
    /// başladı anında çağrılır).
    #[must_use]
    pub fn write_guard(&self, key: &ResourceKey, owner: &str) -> WriteGuard {
        WriteGuard {
            key: key.clone(),
            expected_seq: self.version(key),
            owner: owner.to_owned(),
        }
    }

    /// Optimistic yazımı uygular (CAS): defterdeki sürüm
    /// `guard.expected_seq` ile aynıysa yazım kabul edilir, sürüm bir
    /// artar ve yeni sürüm döner; değilse [`ConflictDetected`] döner ve
    /// defter değişmez.
    pub fn commit(&self, guard: &WriteGuard) -> Result<u64, ConflictDetected> {
        let display = guard.key.to_string();
        let mut versions = self.lock_versions();
        let actual = *versions.get(&display).unwrap_or(&0);
        if actual != guard.expected_seq {
            return Err(ConflictDetected {
                key: guard.key.clone(),
                expected_seq: guard.expected_seq,
                actual_seq: actual,
            });
        }
        let next = actual.saturating_add(1);
        versions.insert(display, next);
        Ok(next)
    }

    /// Defteri dışarıdan hizalar (kira seq'iyle eşitleme gibi senaryolar
    /// için): kaynağın sürümünü `version`a ayarlar. Test ve migrasyon
    /// yardımcısıdır; normal akışta yalnız [`Self::commit`] sürüm değiştirir.
    pub fn force_version(&self, key: &ResourceKey, version: u64) {
        self.lock_versions().insert(key.to_string(), version);
    }

    fn lock_versions(&self) -> std::sync::MutexGuard<'_, HashMap<String, u64>> {
        match self.versions.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::sync::Arc;
    use std::time::Duration;

    use hermes_scheduler::claim::ClaimRegistry;
    use hermes_scheduler::clock::VirtualClock;

    use super::*;

    fn path(id: &str) -> ResourceKey {
        ResourceKey::Path(id.to_owned())
    }

    fn require_commit(ledger: &VersionLedger, guard: &WriteGuard) -> u64 {
        match ledger.commit(guard) {
            Ok(version) => version,
            Err(err) => panic!("commit reddedildi: {err}"),
        }
    }

    /// Temel CAS: eşleşen sürüm kabul edilir ve artar; bayat guard çatışma
    /// döndürür ve defteri değiştirmez.
    #[test]
    fn commit_is_compare_and_swap() {
        let ledger = VersionLedger::new();
        let key = path("notes.md");
        assert_eq!(ledger.version(&key), 0);

        let guard = ledger.write_guard(&key, "agent-a");
        assert_eq!(guard.expected_seq, 0);
        assert_eq!(require_commit(&ledger, &guard), 1);
        assert_eq!(ledger.version(&key), 1);

        // Bayat sürümle gelen ikinci yazıcı: çatışma, defterde iz yok.
        let stale = WriteGuard {
            expected_seq: 0,
            ..ledger.write_guard(&key, "agent-b")
        };
        let error = match ledger.commit(&stale) {
            Ok(_) => panic!("bayat guard kabul edilmemeliydi"),
            Err(err) => err,
        };
        assert_eq!(
            error,
            ConflictDetected {
                key: key.clone(),
                expected_seq: 0,
                actual_seq: 1,
            }
        );
        assert_eq!(ledger.version(&key), 1);

        // Güncel sürümü okuyan yazıcı başarılıdır.
        let fresh = ledger.write_guard(&key, "agent-b");
        assert_eq!(fresh.expected_seq, 1);
        assert_eq!(require_commit(&ledger, &fresh), 2);
    }

    /// Zincirleme çakışma (docs/09 §8.2 akışı): iki agent aynı kaydı okur;
    /// biri yazar, diğeri commit'te çatışma alır, yeniden okuyup yazar.
    #[test]
    fn lost_update_is_detected_and_recovered_by_reread() {
        let ledger = Arc::new(VersionLedger::new());
        let key = path("db/tasks#42");
        let ledger_a = ledger.clone();

        // İki agent da sürüm 0'ı okudu.
        let guard_a = ledger.write_guard(&key, "agent-a");
        let guard_b = ledger.write_guard(&key, "agent-b");
        assert_eq!(guard_a.expected_seq, 0);
        assert_eq!(guard_b.expected_seq, 0);

        // A önce yazar (0 → 1).
        assert_eq!(require_commit(&ledger_a, &guard_a), 1);

        // B'nin commit'i çatışmayla reddedilir; B yeniden okur (sürüm 1) ve
        // yazar (1 → 2). Kayıp güncelleme (lost update) oluşmaz.
        let conflict = ledger.commit(&guard_b).unwrap_err();
        assert_eq!(conflict.actual_seq, 1);
        let rebased = ledger.write_guard(&key, "agent-b");
        assert_eq!(rebased.expected_seq, 1);
        assert_eq!(require_commit(&ledger, &rebased), 2);
    }

    /// Kira + optimistic locking birlikte: kirayı kaybeden (TTL dolup
    /// reclaimed edilen) agent'ın bayat commit'i çatışma alır — kiraların
    /// çalınmasına karşı ikinci emniyet ağı (PLAN §9 kuralı).
    #[test]
    fn stolen_lease_writer_conflicts_against_winner() {
        let clock = Arc::new(VirtualClock::new(0));
        let registry = Arc::new(ClaimRegistry::new(clock.clone()));
        let ledger = VersionLedger::new();

        let ttl = Duration::from_millis(100);
        let claim_a = registry
            .claim(path("shared.rs"), "agent-a", ttl)
            .unwrap_or_else(|err| panic!("claim reddedildi: {err}"));
        let guard_a = WriteGuard::from_claim(&claim_a);
        // Defter, kira seq'iyle hizalanır (entegratör sözleşmesi).
        ledger.force_version(&path("shared.rs"), claim_a.expected_seq);

        // Kira dolup agent-c geri kazanır (seq artar) ve winner olarak yazar.
        clock.advance_ms(100);
        let claim_c = registry
            .claim(path("shared.rs"), "agent-c", ttl)
            .unwrap_or_else(|err| panic!("geri kazanım reddedildi: {err}"));
        assert_eq!(claim_c.expected_seq, 2);
        // Entegratör sözleşmesi: yeni kira defteri yeniden hizalar (seq 2).
        ledger.force_version(&path("shared.rs"), claim_c.expected_seq);
        let winner_guard = WriteGuard {
            expected_seq: 2,
            ..WriteGuard::from_claim(&claim_c)
        };
        assert_eq!(require_commit(&ledger, &winner_guard), 3);

        // Bayat sahibin (agent-a) commit'i: çatışma (sürüm 2→3 değişti).
        let error = ledger.commit(&guard_a).unwrap_err();
        assert_eq!(error.expected_seq, 1);
        assert_eq!(error.actual_seq, 3);
    }

    /// Kira seq'i guard'a taşınır (from_claim köprüsü; docs/09 §8.2).
    #[test]
    fn write_guard_carries_claim_seq() {
        let clock = Arc::new(VirtualClock::new(0));
        let registry = ClaimRegistry::new(clock);
        let claim = registry
            .claim(path("a.rs"), "agent-a", Duration::from_secs(60))
            .unwrap_or_else(|err| panic!("claim reddedildi: {err}"));
        let guard = WriteGuard::from_claim(&claim);
        assert_eq!(guard.key, path("a.rs"));
        assert_eq!(guard.expected_seq, 1);
        assert_eq!(guard.owner, "agent-a");
    }
}
