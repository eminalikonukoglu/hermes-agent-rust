//! Token bütçe kepengi: adım bazlı token tavanının tek karar noktası.
//!
//! docs/09 §7.1'in v0 karşılığı: her subagent kendi [`BudgetHandle`]ını taşır;
//! runner her turn öncesi [`BudgetHandle::try_charge`] çağırır, limit aşılırsa
//! hata alır ve erken durup kısmi çıktıyla döner (sonuç çöpe gitmez —
//! "child'ın çalışması asla çöpe gitmez" ilkesinin bütçe versiyonu).
//! Orkestratör bu erken duruşu uyarı olarak rapora yazar ve DAG'i sürdürür.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Bütçe limiti aşıldı; talep edilen harcama **hiçbir kısmen** uygulanmaz.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("token bütçesi tükendi: harcanan {spent}, limit {limit}")]
pub struct BudgetExhausted {
    /// Deneme anına kadar harcanan token.
    pub spent: u64,
    /// Token tavanı.
    pub limit: u64,
}

/// Paylaşılan iç durum: limit kuruluşta sabit, harcama monotonik artar.
#[derive(Debug)]
struct Inner {
    limit: u64,
    spent: AtomicU64,
}

/// Bir adımın token bütçesi; `Clone` ucuzdur (paylaşılan sayaç).
///
/// Eşzamanlılık sözleşmesi: `try_charge` atomik RMW'dir — limit altındaki
/// toplamlar kazanır, limiti aşan taleplerin hiçbiri harcama yapmaz ve
/// [`BudgetExhausted`] döner. Turn simülasyonu/gerçek agent loop'unun
/// charge-önce-çalış sırasıyla erken duruş deterministiktir.
#[derive(Debug, Clone)]
pub struct BudgetHandle {
    inner: Arc<Inner>,
}

impl BudgetHandle {
    /// Verilen token tavanıyla kepenk açar.
    #[must_use]
    pub fn new(limit: u64) -> Self {
        Self {
            inner: Arc::new(Inner {
                limit,
                spent: AtomicU64::new(0),
            }),
        }
    }

    /// Token tavanı.
    #[must_use]
    pub fn limit(&self) -> u64 {
        self.inner.limit
    }

    /// Şu ana kadar onaylanmış harcama.
    #[must_use]
    pub fn spent(&self) -> u64 {
        self.inner.spent.load(Ordering::Relaxed)
    }

    /// Kalan bütçe (saturating).
    #[must_use]
    pub fn remaining(&self) -> u64 {
        self.inner.limit.saturating_sub(self.spent())
    }

    /// Bütçe tamamen doldu mu?
    #[must_use]
    pub fn is_exhausted(&self) -> bool {
        self.remaining() == 0
    }

    /// `tokens` kadar harcama talebi: limit altına sığıyorsa onaylar, aşırsa
    /// hiçbir şey harcamadan [`BudgetExhausted`] döner.
    pub fn try_charge(&self, tokens: u64) -> Result<(), BudgetExhausted> {
        let limit = self.inner.limit;
        match self
            .inner
            .spent
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |current: u64| {
                current.checked_add(tokens).filter(|next| *next <= limit)
            }) {
            Ok(_) => Ok(()),
            Err(current) => Err(BudgetExhausted {
                spent: current.saturating_add(tokens),
                limit,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `unwrap`/`expect` workspace lint'i yasak; hata beklenmeyen durumda açık
    /// mesajla panikleyen yardımcı.
    fn charge_ok(budget: &BudgetHandle, tokens: u64) {
        if let Err(err) = budget.try_charge(tokens) {
            panic!("bütçe harcaması reddedildi: {err}");
        }
    }

    /// Limit altındaki harcamalar sırayla onaylanır.
    #[test]
    fn charges_below_limit_are_accepted() {
        let budget = BudgetHandle::new(100);
        charge_ok(&budget, 30);
        charge_ok(&budget, 70);
        assert_eq!(budget.spent(), 100);
        assert!(budget.is_exhausted());
    }

    /// Limiti aşan talep hiç harcama yapmaz ve hata döner.
    #[test]
    fn charge_over_limit_is_rejected_atomically() {
        let budget = BudgetHandle::new(50);
        charge_ok(&budget, 40);
        let err = match budget.try_charge(20) {
            Ok(()) => panic!("limit aşımı onaylanmamalıydı"),
            Err(err) => err,
        };
        assert_eq!(
            err,
            BudgetExhausted {
                spent: 60,
                limit: 50,
            }
        );
        // atomiklik: reddedilen talep state'i bozmaz
        assert_eq!(budget.spent(), 40);
        assert_eq!(budget.remaining(), 10);
        // kalan tam sınırda son harcama kabul edilir
        charge_ok(&budget, 10);
        assert!(budget.is_exhausted());
    }

    /// Taşma güvenli: dev token talepleri paniklemaz, reddedilir.
    #[test]
    fn overflowing_charge_is_rejected() {
        let budget = BudgetHandle::new(10);
        assert!(budget.try_charge(u64::MAX).is_err());
        assert_eq!(budget.spent(), 0);
    }

    /// Clone paylaşılan sayacı gösterir (aynı bütçe, iki sahipsiz klon).
    #[test]
    fn clones_share_the_ledger() {
        let budget = BudgetHandle::new(10);
        let clone = budget.clone();
        charge_ok(&clone, 4);
        assert_eq!(budget.spent(), 4);
        assert!(budget.try_charge(7).is_err());
    }
}
