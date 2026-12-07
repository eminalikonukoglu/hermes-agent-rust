//! Plan girişi ve subagent sözleşme tipleri (docs/09 §3/§4'ün v0 çekirdeği).
//!
//! Rol, sabit bir enum değil serbest bir isim uzayıdır: "davranış
//! konfigürasyondan gelir" ilkesinin v0 karşılığı, [`SubagentSpec`] üzerindeki
//! `role`/`system_prompt`/`tool_allowlist` alanlarıdır. Yetki monotoniktir:
//! allowlist yalnızca kısıtlar, asla genişletmez (docs/09 §7.2).

use serde::{Deserialize, Serialize};

use hermes_scheduler::claim::ResourceKey;

/// Adım kimliği: tek plan içinde benzersiz (DAG düğüm id'siyle aynı uzayda).
pub type StepId = String;

/// Spec açıkça bütçe vermezse kullanılan varsayılan token bütçesi.
pub const DEFAULT_TOKEN_BUDGET: u64 = 128_000;

/// Spec açıkça turn sınırı vermezse kullanılan varsayılan turn sayısı.
pub const DEFAULT_MAX_TURNS: u32 = 8;

/// Bir subagent'ın çalıştırma sözleşmesi.
///
/// Orkestratör, DAG'de hazır hale gelen her düğüm için bu spec'i bir
/// [`crate::runner::AgentRunner`] implementasyonuna teslim eder. Spec,
/// çalıştırma biriminin (agent loop, mock ya da uzak servis) göreceği tek
/// sözleşmedir: id, rol, sistem promptu, görev metni, tool izinleri, token
/// bütçesi, turn sınırı ve opsiyonel provider ipucu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentSpec {
    /// Benzersiz adım kimliği.
    pub id: StepId,
    /// Serbest isim uzayında rol ("research", "coding", "review", …).
    pub role: String,
    /// Agent'ın system prompt'u; boşsa gönderilmez.
    pub system_prompt: String,
    /// Agent'a verilen görev metni (user mesajı).
    pub task: String,
    /// İzinli tool adları; boş liste "kısıt yok" demektir (tüm tool'lar).
    pub tool_allowlist: Vec<String>,
    /// Bu adımın token tavanı; aşılırsa agent erken durur (kısmi çıktı saklanır).
    pub token_budget: u64,
    /// Maksimum turn (model çağrısı) sayısı.
    pub max_turns: u32,
    /// Provider rota ipucu; karar provider router'ın aittir, ipucu bağlayıcı değildir.
    pub provider_hint: Option<String>,
    /// Adımın yazacağı/düzenleyeceği kaynaklar (dosya, DB kaydı, mantıksal
    /// kaynak). Orkestratör kira defteri bağlıyken bu kaynaklara adım
    /// başlamadan **exclusive kira** alır; reddedilen adım retry/backoff
    /// döngüsünde bekler (docs/09 §8.3, PLAN §9 conflict resolution).
    #[serde(default)]
    pub resources: Vec<ResourceKey>,
}

impl SubagentSpec {
    /// Zorunlu üçlüyle spec kurar; kalan alanlar defaults alır.
    #[must_use]
    pub fn new(id: impl Into<StepId>, role: impl Into<String>, task: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            role: role.into(),
            system_prompt: String::new(),
            task: task.into(),
            tool_allowlist: Vec::new(),
            token_budget: DEFAULT_TOKEN_BUDGET,
            max_turns: DEFAULT_MAX_TURNS,
            provider_hint: None,
            resources: Vec::new(),
        }
    }

    /// Sistem prompt'u ayarlar.
    #[must_use]
    pub fn with_system_prompt(mut self, prompt: impl Into<String>) -> Self {
        self.system_prompt = prompt.into();
        self
    }

    /// Tool allowlist'i ayarlar.
    #[must_use]
    pub fn with_tool_allowlist(
        mut self,
        tools: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.tool_allowlist = tools.into_iter().map(Into::into).collect();
        self
    }

    /// Token bütçesini ayarlar.
    #[must_use]
    pub const fn with_token_budget(mut self, tokens: u64) -> Self {
        self.token_budget = tokens;
        self
    }

    /// Turn sınırını ayarlar.
    #[must_use]
    pub const fn with_max_turns(mut self, turns: u32) -> Self {
        self.max_turns = turns;
        self
    }

    /// Provider ipucunu ayarlar.
    #[must_use]
    pub fn with_provider_hint(mut self, hint: impl Into<String>) -> Self {
        self.provider_hint = Some(hint.into());
        self
    }

    /// Adımın kiralaması gereken kaynakları ayarlar.
    #[must_use]
    pub fn with_resources(mut self, resources: impl IntoIterator<Item = ResourceKey>) -> Self {
        self.resources = resources.into_iter().collect();
        self
    }
}

/// Plan girişindeki tek adım: çalıştırma spec'i + DAG bağımlılıkları.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStepInput {
    /// Adımın çalıştırma sözleşmesi.
    pub spec: SubagentSpec,
    /// Bu adım başlamadan önce başarıyla tamamlanması gereken adım id'leri.
    pub depends_on: Vec<StepId>,
}

impl PlanStepInput {
    /// Spec ve bağımlılıklarla adım girdisi kurar.
    #[must_use]
    pub fn new(spec: SubagentSpec, depends_on: Vec<StepId>) -> Self {
        Self { spec, depends_on }
    }
}

/// Orkestratörün plan girişi: adımlar + bağımlılıklar.
///
/// [`crate::orchestrator::Orchestrator::run`] bu girdiyi hermes-scheduler'ın
/// [`hermes_scheduler::dag::TaskDAG`] grafiğine çevirir: duplicate id, bilinmeyen
/// bağımlılık ve döngü anında tüm planı reddeder (docs/09 §4.1: "geçersiz plan
/// hiç yarı yolda bırakılmaz").
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanDagInput {
    /// Planın adımları.
    pub steps: Vec<PlanStepInput>,
}

impl PlanDagInput {
    /// Boş plan.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adım listesinden plan kurar.
    #[must_use]
    pub fn from_steps(steps: Vec<PlanStepInput>) -> Self {
        Self { steps }
    }

    /// Tek adım ekler.
    pub fn push(&mut self, step: PlanStepInput) {
        self.steps.push(step);
    }

    /// Zincirleme adım ekleme yardımcısı.
    #[must_use]
    pub fn with_step(mut self, step: PlanStepInput) -> Self {
        self.push(step);
        self
    }

    /// Adım sayısı.
    #[must_use]
    pub fn len(&self) -> usize {
        self.steps.len()
    }

    /// Plan boş mu?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Spec defaults belgelendiği gibi kurulur mu?
    #[test]
    fn spec_defaults_match_documented_values() {
        let spec = SubagentSpec::new("a", "research", "görev");
        assert_eq!(spec.id, "a");
        assert_eq!(spec.role, "research");
        assert_eq!(spec.task, "görev");
        assert!(spec.system_prompt.is_empty());
        assert!(spec.tool_allowlist.is_empty());
        assert_eq!(spec.token_budget, DEFAULT_TOKEN_BUDGET);
        assert_eq!(spec.max_turns, DEFAULT_MAX_TURNS);
        assert_eq!(spec.provider_hint, None);
    }

    /// Builder zinciri tüm alanları doldurur.
    #[test]
    fn spec_builders_fill_every_field() {
        let spec = SubagentSpec::new("a", "coding", "görev")
            .with_system_prompt("sen bir kodlayıcısın")
            .with_tool_allowlist(["read_file", "write_file"])
            .with_token_budget(1_000)
            .with_max_turns(3)
            .with_provider_hint("openai");
        assert_eq!(spec.system_prompt, "sen bir kodlayıcısın");
        assert_eq!(spec.tool_allowlist, vec!["read_file", "write_file"]);
        assert_eq!(spec.token_budget, 1_000);
        assert_eq!(spec.max_turns, 3);
        assert_eq!(spec.provider_hint.as_deref(), Some("openai"));
    }

    /// Kaynak beyanı builder'la kurulur ve serde turunu kayıpsız geçer
    /// (kira entegrasyonu için spec alanı).
    #[test]
    fn spec_resources_roundtrip() {
        let spec = SubagentSpec::new("a", "coding", "görev").with_resources([
            ResourceKey::Path("src/lib.rs".to_owned()),
            ResourceKey::Record {
                table: "tasks".to_owned(),
                id: "42".to_owned(),
            },
        ]);
        assert_eq!(
            spec.resources,
            vec![
                ResourceKey::Path("src/lib.rs".to_owned()),
                ResourceKey::Record {
                    table: "tasks".to_owned(),
                    id: "42".to_owned(),
                },
            ]
        );
        let json = match serde_json::to_string(&spec) {
            Ok(json) => json,
            Err(err) => panic!("serileştirme başarısız: {err}"),
        };
        let back = match serde_json::from_str::<SubagentSpec>(&json) {
            Ok(back) => back,
            Err(err) => panic!("geri yükleme başarısız: {err}"),
        };
        assert_eq!(back, spec);
        // defaults'ta kaynak beyanı yoktur (eski planlar uyumludur).
        assert!(SubagentSpec::new("b", "r", "t").resources.is_empty());
    }

    /// Serde turu spec'i kayıpsız taşır (persistence sözleşmesi).
    #[test]
    fn spec_roundtrips_through_serde() {
        let spec = SubagentSpec::new("a", "review", "görev").with_token_budget(10);
        let json = match serde_json::to_string(&spec) {
            Ok(json) => json,
            Err(err) => panic!("serileştirme başarısız: {err}"),
        };
        let back = match serde_json::from_str::<SubagentSpec>(&json) {
            Ok(back) => back,
            Err(err) => panic!("geri yükleme başarısız: {err}"),
        };
        assert_eq!(back, spec);
    }

    /// Plan girişi adım eklemeyi ve sayım yardımcılarını destekler.
    #[test]
    fn plan_input_accumulates_steps() {
        let mut plan = PlanDagInput::new();
        assert!(plan.is_empty());
        plan.push(PlanStepInput::new(SubagentSpec::new("a", "r", "t"), vec![]));
        let plan = plan.with_step(PlanStepInput::new(
            SubagentSpec::new("b", "r", "t"),
            vec!["a".to_owned()],
        ));
        assert_eq!(plan.len(), 2);
        assert_eq!(plan.steps[1].depends_on, vec!["a"]);
    }
}
