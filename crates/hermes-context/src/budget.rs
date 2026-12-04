//! 5 bölgeli token bütçesi ve deterministik tahsisçi (`docs/07-context-engine.md` §3.2).
//!
//! Bütçe pencereye göre deterministiktir: aynı `(pencere, bütçe-tablosu)` girdisi her zaman
//! aynı tahsisi üretir (property-test gereği). Taşma yalnız dinamik bölgelerde giderilir;
//! `SYSTEM` budanamaz — tavana sığmazsa [`ContextError::SystemOverBudget`] ile fail-fast
//! olur (sessiz budama YASAK: system prompt sessizce değiştirilemez).

use std::collections::HashMap;

/// Bütçe ve öncelik birimi olan bağlam bölgesi (`docs/07` §3.1 bölge tablosu).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Region {
    /// Kimlik + talimatlar + tool şemaları — DONMUŞ (oturum başında kurulur), budanamaz.
    System,
    /// Kullanıcının kendi satırları — append-only, asla yeniden yazılmaz.
    User,
    /// Oturum-baı provider context'i + oturum içi retrieval sonuçları.
    Memory,
    /// Görev yönergesi: goal, kısıtlar, plan başlıkları, bütçe/iterasyon durumu.
    Task,
    /// Tool çıktı satırları — kalan bütçenin tamamı; compression'ın tek yazma yetkili bölgesi.
    ToolResults,
}

/// `docs/07` §3.2'deki `ContextRegion` adının takma adı (belge-parite).
pub type ContextRegion = Region;

/// "Bütçesiz-benekli" işareti: bölge gerçek boyuyla yaşar (`docs/07` §3.2 `USER` satırı).
pub const UNBUDGETED: u64 = u64::MAX;

/// 200K referans penceresinin sabitleri (`docs/07` §3.2 tablo).
mod reference {
    /// Referans pencere: 200K token.
    pub const WINDOW: u64 = 200_000;
    /// Çıktı rezervi (model metadata varsayılanı): 8K.
    pub const OUTPUT_RESERVE: u64 = 8_000;
    /// `SYSTEM` tavanı: 32K — mutaktır, aşılamaz (fail-fast).
    pub const SYSTEM_CAP: u64 = 32_000;
    /// `MEMORY`: 1.5K — Hermes 6.000 char cap'inin token karşılığı.
    pub const MEMORY: u64 = 1_500;
    /// `TASK`: 4K — aktif task bloğu.
    pub const TASK: u64 = 4_000;
}

/// Bölge başına bütçe tablosu (`docs/07` §3.2 `RegionBudgets`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RegionBudgets {
    /// `SYSTEM` tavanı (token).
    pub system: u64,
    /// `USER` tavanı; [`UNBUDGETED`] => "gerçek boy" (satır asla silinmez, alıntıya döner).
    pub user: u64,
    /// `MEMORY` tavanı (token).
    pub memory: u64,
    /// `TASK` tavanı (token).
    pub task: u64,
    /// `TOOL RESULTS` tahsisi — kalan bütçenin tamamı.
    pub tool_results: u64,
}

/// Pencere temelli, deterministik bölge bütçesi (`docs/07` §3.2 `TokenBudget`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TokenBudget {
    /// Model bağlam penceresi (token).
    pub context_window: u64,
    /// Çıktı rezervi (model metadata; varsayılan 8K).
    pub output_reserve: u64,
    /// Bölge tavanları.
    pub regions: RegionBudgets,
}

impl TokenBudget {
    /// 200K referans bütçesi: SYSTEM tavan 32K, MEMORY 1.5K, TASK 4K; kalan bütçenin tamamı
    /// ToolResults'a (`W − R − SYSTEM − MEMORY − TASK` = 154.500); USER gerçek-boy.
    pub fn reference_200k() -> Self {
        Self {
            context_window: reference::WINDOW,
            output_reserve: reference::OUTPUT_RESERVE,
            regions: RegionBudgets {
                system: reference::SYSTEM_CAP,
                user: UNBUDGETED,
                memory: reference::MEMORY,
                task: reference::TASK,
                tool_results: reference::WINDOW
                    - reference::OUTPUT_RESERVE
                    - reference::SYSTEM_CAP
                    - reference::MEMORY
                    - reference::TASK,
            },
        }
    }

    /// Sabit bir bölge değerini pencereye oranla ölçekler (u128 aritmetiği, taşmasız,
    /// taban yuvarlama — determinizm için bilinçli tercih).
    fn scaled(&self, value: u64, model_context_tokens: u64) -> u64 {
        ((value as u128) * (model_context_tokens as u128) / (self.context_window as u128)) as u64
    }

    /// Verilen model penceresi için bölge tahsisini üretir.
    ///
    /// Kurallar (`docs/07` §3.2 allocator kural seti):
    /// 1. `SYSTEM` ölçeklenen değeri tavanı (`regions.system`) aşıyorsa
    ///    [`ContextError::SystemOverBudget`] — sessiz budama YOK, fail-fast.
    /// 2. `USER` budanmaz; tahsiste gerçek-boy işaretiyle raporlanır.
    /// 3. `TOOL RESULTS` kalanın tamamını alır: `W − R − SYSTEM − MEMORY − TASK`.
    /// 4. Pencere, rezerv + sabit bölgeleri karşılamıyorsa [`ContextError::WindowTooSmall`].
    pub fn allocate(&self, model_context_tokens: u64) -> Result<BudgetAllocation, ContextError> {
        let system = self.scaled(self.regions.system, model_context_tokens);
        if system > self.regions.system {
            return Err(ContextError::SystemOverBudget {
                system_tokens: system,
                cap: self.regions.system,
            });
        }

        let memory = self.scaled(self.regions.memory, model_context_tokens);
        let task = self.scaled(self.regions.task, model_context_tokens);
        let required = self
            .output_reserve
            .saturating_add(system)
            .saturating_add(memory)
            .saturating_add(task);
        if model_context_tokens < required {
            return Err(ContextError::WindowTooSmall {
                context_window: model_context_tokens,
                required,
            });
        }

        let tool_results = model_context_tokens - required;
        Ok(BudgetAllocation {
            allocated: HashMap::from([
                (Region::System, system),
                // USER bütçesiz-beneklidir: gerçek boyuyla yaşar, raporlanır ama budanmaz.
                (Region::User, UNBUDGETED),
                (Region::Memory, memory),
                (Region::Task, task),
                (Region::ToolResults, tool_results),
            ]),
        })
    }
}

/// Allocator'ın bölge başına ürettiği tahsis (`docs/07` §3.2; dar çekirdek: değer haritası).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetAllocation {
    /// Bölge -> tahsis edilen token. Beş bölgenin tamamı her zaman mevcuttur;
    /// `USER` girdisi [`UNBUDGETED`] işaretini taşır.
    pub allocated: HashMap<Region, u64>,
}

impl BudgetAllocation {
    /// Bir bölgenin tahsisini döndürür; bölge yoksa 0 (tahsisçi beş bölgeyi de yazar).
    pub fn get(&self, region: Region) -> u64 {
        self.allocated.get(&region).copied().unwrap_or(0)
    }
}

/// Context çekirdeği hataları. `SYSTEM` taşması bilinçli olarak hatadır: system prompt
/// sessizce budanamaz/değiştirilemez (kutsal cache kuralı, `docs/07` §3.2 + §4.1).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ContextError {
    /// `SYSTEM` bölgesi tavana sığmıyor — oturum başında fail-fast.
    #[error("system region over budget: {system_tokens} > cap {cap}")]
    SystemOverBudget {
        /// Ölçeklenmiş sistem tahmini.
        system_tokens: u64,
        /// İzinli tavan.
        cap: u64,
    },
    /// Pencere, çıktı rezervi + ölçeklenen sabit bölgeleri karşılamıyor.
    #[error("context window too small: {context_window} < required {required}")]
    WindowTooSmall {
        /// Verilen pencere.
        context_window: u64,
        /// Rezerv + sabit bölge toplamı.
        required: u64,
    },
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn reference_200k_matches_the_design_table() {
        let budget = TokenBudget::reference_200k();
        assert_eq!(budget.context_window, 200_000);
        assert_eq!(budget.output_reserve, 8_000);
        assert_eq!(budget.regions.system, 32_000);
        assert_eq!(budget.regions.user, UNBUDGETED);
        assert_eq!(budget.regions.memory, 1_500);
        assert_eq!(budget.regions.task, 4_000);
        // W − R − SYSTEM − MEMORY − TASK = 200_000 − 8_000 − 32_000 − 1_500 − 4_000
        assert_eq!(budget.regions.tool_results, 154_500);
    }

    #[test]
    fn allocate_at_reference_window_reproduces_the_table() {
        let budget = TokenBudget::reference_200k();
        let allocation = budget
            .allocate(200_000)
            .expect("200K her zaman tahsis edilir");
        assert_eq!(allocation.get(Region::System), 32_000);
        assert_eq!(allocation.get(Region::User), UNBUDGETED);
        assert_eq!(allocation.get(Region::Memory), 1_500);
        assert_eq!(allocation.get(Region::Task), 4_000);
        assert_eq!(allocation.get(Region::ToolResults), 154_500);
    }

    #[test]
    fn allocation_is_deterministic() {
        let budget = TokenBudget::reference_200k();
        assert_eq!(
            budget.allocate(150_000),
            budget.allocate(150_000),
            "aynı pencere -> aynı tahsis (docs/07 §3.2 determinizm gereği)"
        );
    }

    #[test]
    fn allocation_scales_down_proportionally() {
        let budget = TokenBudget::reference_200k();
        let allocation = budget.allocate(100_000).expect("100K tahsis edilebilir");
        assert_eq!(allocation.get(Region::System), 16_000);
        assert_eq!(allocation.get(Region::Memory), 750);
        assert_eq!(allocation.get(Region::Task), 2_000);
        // 100_000 − 8_000 − 16_000 − 750 − 2_000
        assert_eq!(allocation.get(Region::ToolResults), 73_250);
    }

    #[test]
    fn system_over_cap_is_an_error_not_a_silent_trim() {
        // 250K pencere -> ölçeklenmiş SYSTEM = 32_000 × 250/200 = 40_000 > 32_000 tavan.
        // Sessiz budama YASAK: fail-fast.
        let budget = TokenBudget::reference_200k();
        let error = budget.allocate(250_000).expect_err("SYSTEM aşımı hatadır");
        assert_eq!(
            error,
            ContextError::SystemOverBudget {
                system_tokens: 40_000,
                cap: 32_000,
            }
        );
        assert!(matches!(error, ContextError::SystemOverBudget { .. }));
    }

    #[test]
    fn tiny_windows_are_rejected() {
        let budget = TokenBudget::reference_200k();
        let error = budget.allocate(8_000).expect_err("rezervten küçük pencere");
        assert!(matches!(error, ContextError::WindowTooSmall { .. }));
    }

    #[test]
    fn all_five_regions_are_present_in_every_allocation() {
        let budget = TokenBudget::reference_200k();
        let allocation = budget.allocate(64_000).expect("64K tahsis edilebilir");
        assert_eq!(allocation.allocated.len(), 5);
        for region in [
            Region::System,
            Region::User,
            Region::Memory,
            Region::Task,
            Region::ToolResults,
        ] {
            assert!(allocation.allocated.contains_key(&region));
        }
    }
}
