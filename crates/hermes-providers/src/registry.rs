//! Provider kayıt defteri: ad → [`ModelProvider`] eşlemesi.
//!
//! Registry kaydı docs/04 §2 gereği **açıktır** (statik kayıt yerine):
//! binary, kullandığı adapter'ları [`ProviderRegistry::register`] ile
//! ekler; plugin provider'lar (Phase 3, WASM/dinamik) aynı yüzeyi kullanır.
//! Thread-safe (`Mutex` guard'lı `BTreeMap`); `get` çağrısı hot-path'te
//! klon maliyeti yalnızca `Arc` artışıdır.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use hermes_core::ModelProvider;

/// Ad → provider kayıt defteri.
///
/// Anahtar, provider'ın [`ModelProvider::id`] değeriyle aynı olmalıdır;
/// konvansiyon ikisinin örtüşmesidir (registry anahtarı config/lookup
/// yüzeyidir, `id` ise sağlayıcının kendi kimliğidir).
pub struct ProviderRegistry {
    providers: Mutex<BTreeMap<String, Arc<dyn ModelProvider>>>,
}

impl fmt::Debug for ProviderRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // dyn ModelProvider Debug uygulamaz; yalnızca anahtarlar yazılır.
        let names = self.names();
        f.debug_struct("ProviderRegistry")
            .field("providers", &names)
            .finish()
    }
}

impl Default for ProviderRegistry {
    fn default() -> Self {
        Self {
            providers: Mutex::new(BTreeMap::new()),
        }
    }
}

impl ProviderRegistry {
    /// Boş kayıt defteri.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Provider'ı verilen adla kaydeder; aynı ad varsa önceki kaydı döndürür
    /// (değiştirme görünür kılınır).
    pub fn register(
        &self,
        name: impl Into<String>,
        provider: Arc<dyn ModelProvider>,
    ) -> Option<Arc<dyn ModelProvider>> {
        // Mutex yalnızca panik anında zehirlenir; map tutarlı kaldığı sürece
        // devam etmek doğru varsayımdır (poison-recovery).
        let mut providers = self
            .providers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        providers.insert(name.into(), provider)
    }

    /// Ada göre provider'ı döndürür.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<Arc<dyn ModelProvider>> {
        self.providers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(name)
            .cloned()
    }

    /// Kayıtlı adlar (sıralı — deterministik listeleme).
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        self.providers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .keys()
            .cloned()
            .collect()
    }

    /// Kayıtlı provider sayısı.
    #[must_use]
    pub fn len(&self) -> usize {
        self.providers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }

    /// Kayıt defteri boş mu?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use async_trait::async_trait;
    use hermes_core::{
        CompletionRequest, CompletionResponse, EventStream, ModelProvider, ProviderCapabilities,
    };

    use super::*;

    /// Registry testleri için sabit davranışlı sahte provider.
    struct FakeProvider {
        id: String,
    }

    #[async_trait]
    impl ModelProvider for FakeProvider {
        fn id(&self) -> &str {
            &self.id
        }

        fn capabilities(&self) -> ProviderCapabilities {
            ProviderCapabilities::default()
        }

        async fn complete(
            &self,
            _request: &CompletionRequest,
        ) -> anyhow::Result<CompletionResponse> {
            Ok(CompletionResponse::text("merhaba"))
        }

        async fn stream(&self, _request: &CompletionRequest) -> anyhow::Result<EventStream> {
            Ok(Box::pin(futures::stream::iter(Vec::new())))
        }
    }

    #[test]
    fn registers_and_resolves_by_name() {
        let registry = ProviderRegistry::new();
        registry.register(
            "openai",
            Arc::new(FakeProvider {
                id: "openai".to_string(),
            }),
        );
        let provider = registry.get("openai").unwrap();
        assert_eq!(provider.id(), "openai");
        assert!(registry.get("anthropic").is_none());
    }

    #[test]
    fn re_register_replaces_and_returns_previous() {
        let registry = ProviderRegistry::new();
        registry.register(
            "p",
            Arc::new(FakeProvider {
                id: "p".to_string(),
            }),
        );
        let previous = registry
            .register(
                "p",
                Arc::new(FakeProvider {
                    id: "p".to_string(),
                }),
            )
            .unwrap();
        assert_eq!(previous.id(), "p");
        assert_eq!(registry.len(), 1);
        assert_eq!(registry.names(), vec!["p".to_string()]);
    }

    #[test]
    fn empty_registry_reports_empty() {
        let registry = ProviderRegistry::new();
        assert!(registry.is_empty());
        assert_eq!(registry.len(), 0);
        assert!(registry.names().is_empty());
    }
}
