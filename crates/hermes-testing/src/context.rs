//! [`ContextProvider`] sahtesi: sabit system prompt + sabit sürüm.
//!
//! Phase-1 prompt-cache invariant'ını (aynı `stable_prefix_version` içinde
//! bayt-stabil system prompt) test etmek için minimum gerçekleme.

use hermes_agent::ports::ContextProvider;

/// Sabit prompt döndüren context sahtesi.
#[derive(Debug, Clone)]
pub struct StaticContextProvider {
    prompt: String,
    version: u64,
}

impl StaticContextProvider {
    /// Sabit prompt + sürüm kurar.
    #[must_use]
    pub fn new(prompt: impl Into<String>, version: u64) -> Self {
        Self {
            prompt: prompt.into(),
            version,
        }
    }
}

impl ContextProvider for StaticContextProvider {
    fn system_prompt(&self) -> &str {
        &self.prompt
    }

    fn stable_prefix_version(&self) -> u64 {
        self.version
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn returns_configured_prompt_and_version() {
        let provider = StaticContextProvider::new("HERMES v0 system prompt", 3);
        assert_eq!(provider.system_prompt(), "HERMES v0 system prompt");
        assert_eq!(provider.stable_prefix_version(), 3);
    }

    #[test]
    fn prompt_is_byte_stable_across_calls() {
        // Prompt-cache invariant: aynı sürüm içinde ardışık çağrılar
        // bayt-stabil metin döndürmelidir.
        let provider = StaticContextProvider::new("sabit", 1);
        let first = provider.system_prompt().to_owned();
        for _ in 0..4 {
            assert_eq!(provider.system_prompt(), first.as_str());
        }
        assert_eq!(provider.stable_prefix_version(), 1);
    }
}
