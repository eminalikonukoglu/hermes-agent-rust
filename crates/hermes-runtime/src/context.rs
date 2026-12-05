//! [`ContextProvider`] portunun gerçek gerçeklemesi: sabit system prompt
//! prefix'i (prompt-cache invariant: prefix bayt-stabil, sürüm sabit).

use std::sync::Arc;

use hermes_agent::ContextProvider;

/// Varsayılan system prompt'u (Hermes sabit prefix'i).
///
/// CACHE UYARISI (docs/07 §3): bu metin yayınlandıktan sonra değiştirilirse
/// `stable_prefix_version` yükseltilmelidir — prompt-cache kırılması bilinçli
/// ve sanctionlı olmalıdır.
pub const DEFAULT_SYSTEM_PROMPT: &str = "Sen HERMES RUST agent'sın. Görevleri kısa, \
adım adım ve net yanıtlarla tamamla; emin olmadığında varsayım yapma, soru sor.";

/// Sabit prefix'li context sağlayıcı.
///
/// Prompt-cache yüzeyi bu tipin bir örneği ömrü boyunca bayt-stabil kalır;
/// farklı prefix'ler farklı örneklerle kurulur (her örnek kendi cache
/// generation alanını taşır).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemPromptContext {
    prefix: Arc<str>,
}

impl SystemPromptContext {
    /// Verilen prefix ile kurar.
    #[must_use]
    pub fn new(prefix: impl Into<Arc<str>>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }

    /// [`DEFAULT_SYSTEM_PROMPT`] ile kurar.
    #[must_use]
    pub fn hermes_default() -> Self {
        Self::new(Arc::from(DEFAULT_SYSTEM_PROMPT))
    }
}

impl Default for SystemPromptContext {
    fn default() -> Self {
        Self::hermes_default()
    }
}

impl ContextProvider for SystemPromptContext {
    fn system_prompt(&self) -> &str {
        &self.prefix
    }

    fn stable_prefix_version(&self) -> u64 {
        1
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn default_prompt_is_non_empty_and_stable() {
        let context = SystemPromptContext::hermes_default();
        assert!(!context.system_prompt().is_empty());
        assert_eq!(context.stable_prefix_version(), 1);
        // İki çağrı aynı referansı döndürür (bayt-stabil yüzey).
        assert_eq!(context.system_prompt(), DEFAULT_SYSTEM_PROMPT);
    }

    #[test]
    fn custom_prefix_is_carried() {
        let context = SystemPromptContext::new("özel prefix");
        assert_eq!(context.system_prompt(), "özel prefix");
    }

    #[test]
    fn default_impl_matches_hermes_default() {
        assert_eq!(
            SystemPromptContext::default(),
            SystemPromptContext::hermes_default()
        );
    }
}
