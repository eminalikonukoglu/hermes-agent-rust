//! Sıralı fallback zinciri: ilk sağlıklı provider'ın yanıtını getirir.
//!
//! docs/04 §4.4 çalışma düzeninin P0 hali: `primary → fallback₁ → fallback₂…`
//! (config sırası), her hedefte hata sınıflandırılır ([`FailureClass`]):
//! failover sınıfları bir sonraki hedefe geçişi, terminal sınıflar
//! ([`FailureClass::ContextOverflow`]) zincirin anında durmasını üretir.
//! Aynı-rota retry politikası (backoff, Retry-After'a saygı) Phase 2'de
//! bu katmanın ÜSTÜNE eklenir — zincir kendisi rota başına tek deneme yapar.
//!
//! Streaming notu (docs/04 §4.3 parite): failover yalnızca akış **açılırken**
//! yapılır; akış açıldıktan sonraki hatalar stream öğesi olarak akar —
//! tampondan replay edilebilir kısmın kullanıcıya görünmesi zinciri
//! kilitleyeceği için orta-akış failover P0'da yapılmaz (çift-cevap
//! karışıklığı önlenir).

use std::fmt;
use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use hermes_core::{
    CompletionRequest, CompletionResponse, EventStream, ModelProvider, ProviderCapabilities,
};

use crate::failure::{ChainAction, DefaultFailureClassifier, FailureClassifier};

/// Sıralı provider zinciri.
pub struct FallbackChain {
    providers: Vec<Arc<dyn ModelProvider>>,
    classifier: Arc<dyn FailureClassifier>,
}

impl fmt::Debug for FallbackChain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // dyn ModelProvider/FailureClassifier Debug uygulamaz; kimlikler
        // yazılır.
        let ids: Vec<&str> = self
            .providers
            .iter()
            .map(|provider| provider.id())
            .collect();
        f.debug_struct("FallbackChain")
            .field("providers", &ids)
            .finish_non_exhaustive()
    }
}

impl FallbackChain {
    /// Provider listesi + classifier ile zincir kurar.
    #[must_use]
    pub fn new(
        providers: Vec<Arc<dyn ModelProvider>>,
        classifier: Arc<dyn FailureClassifier>,
    ) -> Self {
        Self {
            providers,
            classifier,
        }
    }

    /// Varsayılan classifier ([`DefaultFailureClassifier`]) ile zincir kurar.
    #[must_use]
    pub fn with_providers(providers: Vec<Arc<dyn ModelProvider>>) -> Self {
        Self::new(providers, Arc::new(DefaultFailureClassifier))
    }

    /// Zincirdeki provider sayısı.
    #[must_use]
    pub fn len(&self) -> usize {
        self.providers.len()
    }

    /// Zincir boş mu?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.providers.is_empty()
    }

    /// Sıralı deneme: ilk başarılı `complete` yanıtını döndürür; hepsi
    /// başarısız olursa SON hatayı döndürür.
    ///
    /// # Hatalar
    /// Tüm zincir başarısız olduğunda son provider'ın hatası.
    pub async fn complete(&self, request: &CompletionRequest) -> Result<CompletionResponse> {
        let mut last_error: Option<anyhow::Error> = None;
        for provider in &self.providers {
            match provider.complete(request).await {
                Ok(response) => return Ok(response),
                Err(error) => {
                    let class = self.classifier.classify(&error);
                    tracing::debug!(
                        provider = provider.id(),
                        class = ?class,
                        "fallback zinciri hedefi başarısız; sıradakine geçiliyor"
                    );
                    if class.chain_action() == ChainAction::Terminal {
                        // docs/04 §4.3 sert kuralı: bağlam taşması zinciri
                        // durdurur (compress'e iade edilmek üzere).
                        return Err(error);
                    }
                    last_error = Some(error);
                }
            }
        }
        match last_error {
            Some(error) => Err(error),
            None => Err(anyhow::anyhow!("fallback zinciri boş: hedef yok")),
        }
    }

    /// Sıralı deneme: ilk **açılan** stream'i döndürür. Açıldıktan sonraki
    /// hatalar stream öğesi olarak akar (orta-akış failover yok — bkz.
    /// modül dokümanı).
    ///
    /// # Hatalar
    /// Tüm zincir akış açamadığında son provider'ın hatası.
    pub async fn stream(&self, request: &CompletionRequest) -> Result<EventStream> {
        let mut last_error: Option<anyhow::Error> = None;
        for provider in &self.providers {
            match provider.stream(request).await {
                Ok(stream) => return Ok(stream),
                Err(error) => {
                    let class = self.classifier.classify(&error);
                    if class.chain_action() == ChainAction::Terminal {
                        return Err(error);
                    }
                    last_error = Some(error);
                }
            }
        }
        match last_error {
            Some(error) => Err(error),
            None => Err(anyhow::anyhow!("fallback zinciri boş: hedef yok")),
        }
    }
}

/// Zincirin [`ModelProvider`] yüzeyi: `id` = `"fallback-chain"`,
/// capabilities = ilk hedefin beyanı (zincir davranışı birincil hedefin
/// yetenekleriyle hizalı; boş zincirde nötr boş beyan).
#[async_trait]
impl ModelProvider for FallbackChain {
    fn id(&self) -> &str {
        "fallback-chain"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        self.providers
            .first()
            .map(|provider| provider.capabilities())
            .unwrap_or_default()
    }

    async fn complete(&self, request: &CompletionRequest) -> Result<CompletionResponse> {
        FallbackChain::complete(self, request).await
    }

    async fn stream(&self, request: &CompletionRequest) -> Result<EventStream> {
        FallbackChain::stream(self, request).await
    }
}
