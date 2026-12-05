//! Provider Router: "bu istek, şu an, hangi provider'a gitmeli?"
//!
//! docs/04 §4'ün P0 hali: router [`ProviderRegistry`]'den adayları çözer,
//! stratejiye göre sıralar ([`RoutingStrategy`]), breaker-soğumadakileri
//! eler ([`HealthTracker::admission`]) ve zincir semantiğiyle
//! (**failover = bir sonraki hedef, terminal = zincir durur** — karar tek
//! yerde: [`crate::failure::FailureClass::chain_action`]) tek
//! [`ModelProvider`] yüzeyi olarak davranır — agent loop router'ın arkasında
//! tek provider görür.
//!
//! Router transport ÇAĞIRMAMAZ, çağırır: docs/04 §4'ün "router transport'u
//! çağırmaz, Resolution döndürür" ilkesi Phase 2'de `Resolution` tipiyle
//! ayrıştırılacak; P0'da router aynı zamanda yürütcüdür (trait sınırı
//! değişmeden davranış biriktirilir). Her denemenin sonucu
//! [`HealthTracker`]'a işlenir — skorlar bir sonraki seçimi besler.
//!
//! Strateji sıralaması config'in verdiği **statik ipuçlarıyla** yapılır:
//! `cheapest` → `RouteTarget.cost_rank`, `lowest_latency` →
//! [`HealthTracker`]'ın EWMA ölçümü, `quality` → `RouteTarget.quality_rank`,
//! `first_available` → config sırası. Model katalogu/pricing metadata
//! geldiğinde `cost_rank` ipuçları katalog verisiyle değiştirilir; arayüz
//! aynı kalır.

use std::fmt;
use std::sync::Arc;
use std::time::Instant;

use anyhow::Result;
use async_trait::async_trait;
use hermes_core::{
    CompletionRequest, CompletionResponse, EventStream, ModelProvider, ProviderCapabilities,
};
use serde::{Deserialize, Serialize};

use crate::failure::{ChainAction, DefaultFailureClassifier, FailureClassifier};
use crate::health::{Admission, HealthTracker};
use crate::registry::ProviderRegistry;

/// Yönlendirme stratejisi: aday listesinin sıralama kuralı.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutingStrategy {
    /// Config sırasını koru (primary önce) — varsayılan.
    #[default]
    FirstAvailable,
    /// En düşük maliyetli hedef önce (`cost_rank` küçük = ucuz).
    Cheapest,
    /// Ölçülen EWMA gecikmesi en düşük hedef önce (ölçüm yoksa en sona).
    LowestLatency,
    /// En kaliteli hedef önce (`quality_rank` büyük = kaliteli).
    Quality,
}

/// Tek yönlendirme hedefi: registry'deki provider adı + isteğe bağlı model
/// ekleme + strateji ipuçları.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteTarget {
    /// [`ProviderRegistry`] anahtarı.
    pub provider: String,
    /// Bu hedefte isteğin modeli ezilir; `None` ise isteğin modeli korunur.
    #[serde(default)]
    pub model: Option<String>,
    /// Maliyet ipucu (`cheapest` stratejisi): küçük = ucuz. Bilinmiyorsa
    /// hedef bilinenlerin ARKASINA sabitlenir.
    #[serde(default)]
    pub cost_rank: Option<f32>,
    /// Kalite ipucu (`quality` stratejisi): büyük = kaliteli. Bilinmiyorsa
    /// hedef bilinenlerin ARKASINA sabitlenir.
    #[serde(default)]
    pub quality_rank: Option<u8>,
}

/// `routing:` config bölümünün serde tipi. Bilinmeyen alanlar reddedilir —
/// sessiz config yazım hatası kabul edilmez (docs/04 §4.1).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouterConfig {
    /// Sıralama stratejisi (varsayılan `first_available`).
    #[serde(default)]
    pub strategy: RoutingStrategy,
    /// Sıralı hedef listesi: ilk giriş primary, kalanı fallback.
    #[serde(default)]
    pub routes: Vec<RouteTarget>,
}

/// Çözülmüş ve sıralanmış bir hedef: provider + isteğe bağlı model ezme.
type Target = (Arc<dyn ModelProvider>, Option<String>);

/// Provider yönlendirici; kendisi [`ModelProvider`] olarak davranır.
pub struct ProviderRouter {
    registry: Arc<ProviderRegistry>,
    config: RouterConfig,
    health: Arc<HealthTracker>,
    classifier: Arc<dyn FailureClassifier>,
}

impl fmt::Debug for ProviderRouter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // classifier dyn Debug uygulamaz; yapılandırma + hedef adları yazılır.
        let ids: Vec<String> = self
            .config
            .routes
            .iter()
            .map(|route| route.provider.clone())
            .collect();
        f.debug_struct("ProviderRouter")
            .field("strategy", &self.config.strategy)
            .field("routes", &ids)
            .finish_non_exhaustive()
    }
}

impl ProviderRouter {
    /// Varsayılan health/classifier ile router kurar.
    #[must_use]
    pub fn new(registry: Arc<ProviderRegistry>, config: RouterConfig) -> Self {
        Self::with_parts(
            registry,
            config,
            Arc::new(HealthTracker::new()),
            Arc::new(DefaultFailureClassifier),
        )
    }

    /// Paylaşılan health/classifier ile router kurar (birden çok router'ın
    /// tek sağlık hafızasına bakması için).
    #[must_use]
    pub fn with_parts(
        registry: Arc<ProviderRegistry>,
        config: RouterConfig,
        health: Arc<HealthTracker>,
        classifier: Arc<dyn FailureClassifier>,
    ) -> Self {
        Self {
            registry,
            config,
            health,
            classifier,
        }
    }

    /// Router'ın kullandığı sağlık takipçisi (observability/diagnostik).
    #[must_use]
    pub fn health(&self) -> &Arc<HealthTracker> {
        &self.health
    }

    /// Router config'i (okuma).
    #[must_use]
    pub fn config(&self) -> &RouterConfig {
        &self.config
    }

    /// Config hedeflerini çözüp stratejiye göre sıralar; registry'de
    /// bulunamayan adlar uyarıyla atlanır (sessiz config hataları görünür
    /// kılınır).
    #[must_use]
    fn ordered_targets(&self) -> Vec<Target> {
        let mut targets: Vec<(Target, &RouteTarget)> = self
            .config
            .routes
            .iter()
            .filter_map(|route| {
                let provider = self.registry.get(&route.provider);
                if provider.is_none() {
                    tracing::warn!(provider = %route.provider, "router hedefi registry'de yok; atlandı");
                }
                provider.map(|provider| ((provider, route.model.clone()), route))
            })
            .collect();

        match self.config.strategy {
            RoutingStrategy::FirstAvailable => {}
            RoutingStrategy::Cheapest => {
                targets.sort_by(|(_, a), (_, b)| {
                    a.cost_rank
                        .unwrap_or(f32::INFINITY)
                        .partial_cmp(&b.cost_rank.unwrap_or(f32::INFINITY))
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
            }
            RoutingStrategy::LowestLatency => {
                targets.sort_by(|((provider_a, _), _), ((provider_b, _), _)| {
                    let latency = |provider: &dyn ModelProvider| {
                        self.health
                            .latency(provider.id())
                            .map(|duration| duration.as_secs_f64())
                            .unwrap_or(f64::INFINITY)
                    };
                    latency(provider_a.as_ref())
                        .partial_cmp(&latency(provider_b.as_ref()))
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
            }
            RoutingStrategy::Quality => {
                targets.sort_by(|(_, a), (_, b)| {
                    b.quality_rank
                        .unwrap_or(0)
                        .cmp(&a.quality_rank.unwrap_or(0))
                });
            }
        }

        targets.into_iter().map(|(target, _)| target).collect()
    }

    /// Breaker-soğumadaki hedefleri eler; HEPSİ soğumadaysa listeyi aynen
    /// döndürür (tamamen kapalı olmayan geçici durumlarda denemek, hiç
    /// denememekten iyidir — docs/04 §5 yumuşak davranış notu).
    #[must_use]
    fn admitted(&self, targets: &[Target]) -> Vec<Target> {
        let healthy: Vec<Target> = targets
            .iter()
            .filter(|(provider, _)| self.health.admission(provider.id()) == Admission::Allowed)
            .cloned()
            .collect();
        if healthy.is_empty() {
            targets.to_vec()
        } else {
            healthy
        }
    }

    /// Hedefin model ekleme isteğini uygular: hedef model belirttiyse ve
    /// isteğin modelinden farklıysa istek kopyalanıp modeli ezilir.
    #[must_use]
    fn effective_request(
        request: &CompletionRequest,
        model_override: Option<&str>,
    ) -> CompletionRequest {
        match model_override {
            Some(model) if model != request.model => CompletionRequest {
                model: model.to_string(),
                ..request.clone()
            },
            _ => request.clone(),
        }
    }

    /// Sıralı complete denemesi: her hedef tek deneme; sonuç health'a
    /// işlenir; terminal sınıf zinciri anında durdurur.
    async fn complete_in_order(
        &self,
        targets: Vec<Target>,
        request: &CompletionRequest,
    ) -> Result<CompletionResponse> {
        let mut last_error: Option<anyhow::Error> = None;
        for (provider, model_override) in targets {
            let effective = Self::effective_request(request, model_override.as_deref());
            let started = Instant::now();
            match provider.complete(&effective).await {
                Ok(response) => {
                    self.health
                        .record_success(provider.id(), started.elapsed());
                    return Ok(response);
                }
                Err(error) => {
                    let class = self.classifier.classify(&error);
                    self.health.record_failure(provider.id(), class);
                    tracing::debug!(
                        provider = provider.id(),
                        class = ?class,
                        "router hedefi başarısız; sıradakine geçiliyor"
                    );
                    if class.chain_action() == ChainAction::Terminal {
                        // docs/04 §4.3 sert kuralı: bağlam taşması failover
                        // DEĞİLDİR — zincir durur, hata yüzeye taşınır.
                        return Err(error);
                    }
                    last_error = Some(error);
                }
            }
        }
        match last_error {
            Some(error) => Err(error),
            None => Err(anyhow::anyhow!(
                "router'da uygun hedef yok: config routes boş ya da hepsi registry dışı"
            )),
        }
    }

    /// Sıralı stream denemesi: ilk **açılan** stream döndürülür; açılış
    /// gecikmesi health'a işlenir. Akış açıldıktan sonraki hatalar stream
    /// öğesi olarak akar (orta-akış failover yok — docs/04 §4.3 replay
    /// kilitleme kuralının P0 muadili: zincir açıldıktan sonra karışmaz).
    async fn stream_in_order(
        &self,
        targets: Vec<Target>,
        request: &CompletionRequest,
    ) -> Result<EventStream> {
        let mut last_error: Option<anyhow::Error> = None;
        for (provider, model_override) in targets {
            let effective = Self::effective_request(request, model_override.as_deref());
            let started = Instant::now();
            match provider.stream(&effective).await {
                Ok(stream) => {
                    self.health
                        .record_success(provider.id(), started.elapsed());
                    return Ok(stream);
                }
                Err(error) => {
                    let class = self.classifier.classify(&error);
                    self.health.record_failure(provider.id(), class);
                    if class.chain_action() == ChainAction::Terminal {
                        return Err(error);
                    }
                    last_error = Some(error);
                }
            }
        }
        match last_error {
            Some(error) => Err(error),
            None => Err(anyhow::anyhow!(
                "router'da uygun hedef yok: config routes boş ya da hepsi registry dışı"
            )),
        }
    }
}

#[async_trait]
impl ModelProvider for ProviderRouter {
    fn id(&self) -> &str {
        "provider-router"
    }

    /// Birincil (sıradaki ilk uygun) hedefin yetenek beyanı; hedef yoksa
    /// nötr boş beyan.
    fn capabilities(&self) -> ProviderCapabilities {
        self.ordered_targets()
            .first()
            .map(|(provider, _)| provider.capabilities())
            .unwrap_or_default()
    }

    async fn complete(&self, request: &CompletionRequest) -> Result<CompletionResponse> {
        let targets = self.admitted(&self.ordered_targets());
        self.complete_in_order(targets, request).await
    }

    async fn stream(&self, request: &CompletionRequest) -> Result<EventStream> {
        let targets = self.admitted(&self.ordered_targets());
        self.stream_in_order(targets, request).await
    }
}
