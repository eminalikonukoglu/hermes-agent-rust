//! [`Planner`] trait'i ve LLM tabanlı planlayıcı kancası.
//!
//! Phase-2 sınırlaması: gerçek LLM backend'i hermes-provider transport'larına
//! bağlanacaktır; bu sürümde [`LlmPlannerAdapter`] yalnızca **kanca**dır ve tek
//! somut backend [`MockPlanBackend`]'tir (deterministik şablon üretir). Adapter,
//! backend'in döndürdüğü ham metni [`HeuristicPlanner`]'ın ayrıştırıcısıyla
//! aynı kurallardan geçirdiği için LLM çıktısındaki numaralı listeler de aynı
//! fixture tablosuyla doğrulanır.

use async_trait::async_trait;
use std::sync::Arc;

use crate::error::PlannerError;
use crate::heuristic::{HeuristicPlanner, parse_steps};
use crate::plan::Plan;

/// Görev ayrıştırıcının agent tarafından görünen yüzü.
///
/// [`HeuristicPlanner`] yerleşik impl'dir; LLM tabanlı planlayıcılar
/// [`LlmPlannerAdapter`] üzerinden bu trait'i uygular (docs/03-agent-engine.md
/// §2'deki "kompozisyon yalnızca runtime'da yapılır" kuralına uygun).
#[async_trait]
pub trait Planner: Send + Sync {
    /// Prompt'tan [`Plan`] üretir.
    ///
    /// # Hatalar
    /// [`PlannerError`] — boş prompt, backend hatası veya DAG sözleşme ihlali.
    async fn plan(&self, prompt: &str) -> Result<Plan, PlannerError>;
}

/// LLM planlama backend'inin kanca sözleşmesi: ham plan metni üretir.
///
/// Gerçek impl Phase 2'de bir `ModelGateway` çağrısını sarar; mocking ve
/// offline demolar bu trait üzerinden yapılır.
#[async_trait]
pub trait LlmPlanBackend: Send + Sync {
    /// Verilen görev için ham (ayrıştırılmamış) plan metni döner.
    ///
    /// # Hatalar
    /// [`PlannerError::Backend`] — backend çağrısı başarısız olduğunda.
    async fn generate_plan_text(&self, prompt: &str) -> Result<String, PlannerError>;
}

/// [`LlmPlanBackend`] mock impl'i: LLM çağrısı yapmadan, görevi üç adımlı
/// deterministik bir numaralı listeye çevirir (ilk adım görevin kendisi,
/// ikinci adım `Sonra` bağımlılık zincirini, üçüncü adım doğrulamayı örnekler).
#[derive(Debug, Clone, Copy, Default)]
pub struct MockPlanBackend;

#[async_trait]
impl LlmPlanBackend for MockPlanBackend {
    async fn generate_plan_text(&self, prompt: &str) -> Result<String, PlannerError> {
        let prompt = prompt.trim();
        if prompt.is_empty() {
            return Err(PlannerError::EmptyPrompt);
        }
        Ok(format!(
            "1. {prompt}\n2. Sonra çözümü uygula\n3. Sonucu doğrula"
        ))
    }
}

/// LLM tabanlı planlayıcı adaptörü: backend'den gelen ham metni
/// [`HeuristicPlanner`]'ın ayrıştırıcı kurallarıyla [`Plan`]e çevirir.
///
/// Kanca olarak tasarlandı: gerçek LLM transport'ı bağlanana dek
/// [`MockPlanBackend`] ile kullanılır; trait-implemented olduğu için
/// kompozisyon kökü bunu `Arc<dyn Planner>` arkasına koyabilir.
#[derive(Clone)]
pub struct LlmPlannerAdapter {
    backend: Arc<dyn LlmPlanBackend>,
}

impl LlmPlannerAdapter {
    /// Verilen backend ile adaptör kurar.
    #[must_use]
    pub fn new(backend: Arc<dyn LlmPlanBackend>) -> Self {
        Self { backend }
    }

    /// Mock backend ile adaptör kurar (offline demolar ve testler).
    #[must_use]
    pub fn mock() -> Self {
        Self::new(Arc::new(MockPlanBackend))
    }
}

impl std::fmt::Debug for LlmPlannerAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LlmPlannerAdapter").finish_non_exhaustive()
    }
}

#[async_trait]
impl Planner for LlmPlannerAdapter {
    async fn plan(&self, prompt: &str) -> Result<Plan, PlannerError> {
        let prompt = prompt.trim();
        if prompt.is_empty() {
            return Err(PlannerError::EmptyPrompt);
        }
        let text = self.backend.generate_plan_text(prompt).await?;
        Ok(Plan {
            goal: prompt.to_owned(),
            steps: parse_steps(text.trim()),
        })
    }
}

#[async_trait]
impl Planner for HeuristicPlanner {
    async fn plan(&self, prompt: &str) -> Result<Plan, PlannerError> {
        self.decompose(prompt)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// Backend hatasını sabit metinle raporlayan sahte backend.
    struct BrokenBackend;

    #[async_trait]
    impl LlmPlanBackend for BrokenBackend {
        async fn generate_plan_text(&self, _prompt: &str) -> Result<String, PlannerError> {
            Err(PlannerError::Backend("backend patladı".to_owned()))
        }
    }

    #[tokio::test]
    async fn mock_backend_plan_parses_into_three_steps() {
        let planner = LlmPlannerAdapter::mock();
        let plan = planner.plan("demo görevi").await.unwrap();
        assert_eq!(plan.step_count(), 3);
        assert_eq!(plan.steps[0].title, "demo görevi");
        assert_eq!(plan.steps[1].depends_on, vec![plan.steps[0].id.clone()]);
        assert_eq!(plan.steps[2].kind, crate::plan::StepKind::Verification);
    }

    #[tokio::test]
    async fn adapter_surfaces_backend_errors() {
        let planner = LlmPlannerAdapter::new(Arc::new(BrokenBackend));
        let err = planner.plan("herhangi bir görev").await.unwrap_err();
        assert!(matches!(err, PlannerError::Backend(message) if message.contains("patladı")));
    }

    #[tokio::test]
    async fn empty_prompt_short_circuits_before_backend() {
        let planner = LlmPlannerAdapter::mock();
        assert_eq!(
            planner.plan("   ").await.unwrap_err(),
            PlannerError::EmptyPrompt
        );
    }

    #[tokio::test]
    async fn heuristic_planner_implements_planner_trait() {
        let planner: Arc<dyn Planner> = Arc::new(HeuristicPlanner);
        let plan = planner.plan("1. a\n2. b").await.unwrap();
        assert_eq!(plan.step_count(), 2);
    }
}
