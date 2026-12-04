//! Provider-bağımsız cache marker planı (`docs/07-context-engine.md` §4.2–4.3).
//!
//! `hermes-context` marker planını ÜRETİR; marker'ı wire formatına basma işi provider
//! crate'lerindedir (`hermes-provider-anthropic` `cache_control` basar, OpenAI/Gemini
//! otomatik/implicit cache kullanır ve boş plan alır).

use crate::prefix::PromptCacheKey;

/// Bir isteğin cache marker planı.
///
/// `breakpoints` mesaj indeksleridir ve "o indekse kadar (dahil) segment cache-edilir"
/// anlamına gelir. Anthropic dünyasında en fazla 4 marker (`system_and_3`); diğer
/// providerlarda plan boştur — istek yine de stabil prefix'ten yararlanır.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheMarkerPlan {
    /// Cache segment sonlarının (mesaj indeksi) listesi.
    pub breakpoints: Vec<usize>,
    /// Planın cache epokunu belirleyen deterministik anahtar — [`PromptCacheKey`]'den
    /// türetilir (Display; sürüm artışı epok değişimi olarak yansır).
    pub stability_key: String,
}

impl CacheMarkerPlan {
    /// Neutral plan: system satırından hemen sonra tek breakpoint (indeks 0).
    ///
    /// Varsayım: transcript `system` mesajıyla başlar (wire-order sözleşmesi, §3.4).
    /// Suffix büyüdükçe kalan marker'ları provider stratejisi ekler (`system_and_3`).
    pub fn neutral(key: &PromptCacheKey) -> Self {
        Self {
            breakpoints: vec![0],
            stability_key: key.to_string(),
        }
    }

    /// Marker'sız plan: OpenAI otomatik cache / Gemini-DeepSeek implicit prefix (§4.3).
    pub fn empty(key: &PromptCacheKey) -> Self {
        Self {
            breakpoints: Vec::new(),
            stability_key: key.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_key() -> PromptCacheKey {
        PromptCacheKey::new("anthropic", "claude-x", "acct-1", "sys-hash", "tool-hash")
    }

    #[test]
    fn neutral_plan_has_a_single_breakpoint_after_system() {
        let key = sample_key();
        let plan = CacheMarkerPlan::neutral(&key);
        assert_eq!(plan.breakpoints, vec![0]);
        assert_eq!(
            plan.stability_key,
            key.to_string(),
            "stability_key PromptCacheKey'den gelir"
        );
    }

    #[test]
    fn empty_plan_has_no_breakpoints() {
        let key = sample_key();
        let plan = CacheMarkerPlan::empty(&key);
        assert!(plan.breakpoints.is_empty());
        assert_eq!(plan.stability_key, key.to_string());
    }

    #[test]
    fn stability_key_tracks_the_cache_epoch() {
        let mut key = sample_key();
        let before = CacheMarkerPlan::neutral(&key);
        key.bump_compression();
        let after = CacheMarkerPlan::neutral(&key);
        assert_ne!(
            before.stability_key, after.stability_key,
            "compression epok değişimi stability_key'e yansır"
        );
    }

    #[test]
    fn plan_is_deterministic_for_the_same_key() {
        let key = sample_key();
        assert_eq!(
            CacheMarkerPlan::neutral(&key),
            CacheMarkerPlan::neutral(&key)
        );
        assert_eq!(CacheMarkerPlan::empty(&key), CacheMarkerPlan::empty(&key));
    }
}
