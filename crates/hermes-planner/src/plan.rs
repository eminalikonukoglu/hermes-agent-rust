//! Plan veri modeli ve [`Plan`] → [`TaskDAG`] dönüşümü.

use serde::{Deserialize, Serialize};

use crate::error::PlannerError;
use hermes_scheduler::dag::{TaskDAG, TaskNode};
use hermes_scheduler::priority::Priority;

/// Bir planın bileşik adımı.
///
/// `depends_on`, bu adım başlamadan önce tamamlanması gereken adım **id**'lerini
/// taşır (hermes-scheduler `TaskNode.depends_on` ile aynı yön: bağımlılıktan
/// bağımlıya kenar).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStep {
    /// Benzersiz adım kimliği (slug; boşsa `adim`, çakışma `-2` ekiyle çözülür).
    pub id: String,
    /// Adımın insan/model-okur başlığı.
    pub title: String,
    /// Adımın türü (öncelik eşlemesine girdi olur).
    pub kind: StepKind,
    /// Bu adımdan önce tamamlanması gereken adım id'leri.
    pub depends_on: Vec<String>,
}

impl PlanStep {
    /// Bağımsız bir adım kurar.
    #[must_use]
    pub fn new(id: impl Into<String>, title: impl Into<String>, kind: StepKind) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            kind,
            depends_on: Vec::new(),
        }
    }

    /// Adımı `dep` id'li adıma bağımlı kılar (tekrarları yoksayar).
    pub fn add_dependency(&mut self, dep: impl Into<String>) {
        let dep = dep.into();
        if !self.depends_on.contains(&dep) {
            self.depends_on.push(dep);
        }
    }
}

/// Adım türü; her kesin anlam yükü olmayan pratik bir ayrım sunar.
///
/// [`plan_to_dag`] bu türü [`Priority`]e eşler: doğrulama adımları yüksek
/// önceliğe, diğerleri normal önceliğe taşınır (deterministik, tablo testli).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    /// Gerçekleştirilecek iş (varsayılan).
    #[default]
    Action,
    /// Bilgi toplama / inceleme adımı.
    Research,
    /// Sonucun doğrulanması / test edilmesi adımı.
    Verification,
}

impl StepKind {
    /// Adım türünün serileştirmedeki kısa adı (`action`, `research`, …).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Action => "action",
            Self::Research => "research",
            Self::Verification => "verification",
        }
    }

    /// DAG önceliğine eşleme: [`StepKind::Verification`] [`Priority::High`],
    /// diğerleri [`Priority::Normal`] (docs/09 §4.1 hazır küme sıralaması için).
    #[must_use]
    pub const fn to_priority(self) -> Priority {
        match self {
            Self::Action | Self::Research => Priority::Normal,
            Self::Verification => Priority::High,
        }
    }
}

/// Bir görevin tam planı.
///
/// Serdelidir; fixtures ve scheduler'a gönderim için taşınabilir.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// Planın üst amacı (ayrıştırılan prompt'un kendisi).
    pub goal: String,
    /// Yürütme sırasındaki adımlar.
    pub steps: Vec<PlanStep>,
}

impl Plan {
    /// Tek adımlık plan kurar (ayrıştırıcının fallback çıktısı).
    #[must_use]
    pub fn single(goal: impl Into<String>) -> Self {
        let goal = goal.into();
        let id = slugify(&goal).unwrap_or_else(|| "adim".to_owned());
        Self {
            steps: vec![PlanStep::new(id, goal.clone(), StepKind::Action)],
            goal,
        }
    }

    /// Adım sayısı.
    #[must_use]
    pub fn step_count(&self) -> usize {
        self.steps.len()
    }

    /// Kimliğe göre adım arar.
    #[must_use]
    pub fn step(&self, id: &str) -> Option<&PlanStep> {
        self.steps.iter().find(|step| step.id == id)
    }
}

/// [`Plan`]'i hermes-scheduler'ın [`hermes_scheduler::dag::TaskDAG`]ına çevirir.
///
/// Bağımlılık yalnızca **tip dönüşümü** düzeyindedir: scheduler hiçbir agent
/// bilgisine sahip değildir, planner da scheduler'ın çalışma zamanı servislerini
/// kullanmaz. Geçersiz plan (bilinmeyen bağımlılık, döngü, çift id) tamamen
/// reddedilir — yarı yapı bırakılmaz (docs/09 §4.1 sözleşmesi).
///
/// # Hatalar
/// [`SchedulerError`] türevleri [`PlannerError::Dag`] olarak sarılır
/// (bilinmeyen bağımlılık / döngü / çift düğüm).
pub fn plan_to_dag(plan: &Plan) -> Result<TaskDAG, PlannerError> {
    let nodes = plan
        .steps
        .iter()
        .map(|step| TaskNode {
            id: step.id.clone(),
            depends_on: step.depends_on.clone(),
            priority: step.kind.to_priority(),
            weight: 1,
        })
        .collect();
    hermes_scheduler::dag::TaskDAG::from_nodes(nodes).map_err(PlannerError::Dag)
}

/// Adım/prompt metninden slug kimliği üretir: unicode harf/rakam dışındaki
/// karakterler `-`'e döner, tekrarlar tek `-`'e iner, uçlar kırpılır ve sonuç
/// 48 karaktere kesilir. Yalnız ASCII harfler küçültülür; unicode harfler
/// olduğu gibi korunur (Türkçe `İ`→`i̇` dönüşüm tuzaklarından kaçınmak için).
/// Anlamsız kalan metin `None` döner.
pub(crate) fn slugify(text: &str) -> Option<String> {
    let mut slug = String::new();
    let mut last_dash = true; // baştaki tireleri baskılar
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash {
            slug.push('-');
            last_dash = true;
        }
        if slug.len() >= 48 {
            break;
        }
    }
    let slug = slug.trim_end_matches('-').to_owned();
    if slug.is_empty() { None } else { Some(slug) }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use hermes_scheduler::dag::SchedulerError;

    #[test]
    fn single_plan_produces_one_action_step() {
        let plan = Plan::single("bildirim sistemini kur");
        assert_eq!(plan.step_count(), 1);
        assert_eq!(plan.steps[0].kind, StepKind::Action);
        assert!(plan.steps[0].depends_on.is_empty());
        assert_eq!(plan.goal, "bildirim sistemini kur");
        // slug: unicode harfler korunur, boşluk tire olur
        assert_eq!(plan.steps[0].id, "bildirim-sistemini-kur");
    }

    #[test]
    fn empty_slug_falls_back_to_generic_id() {
        let plan = Plan::single("!!?");
        assert_eq!(plan.steps[0].id, "adim");
    }

    #[test]
    fn add_dependency_deduplicates() {
        let mut step = PlanStep::new("a", "A", StepKind::Action);
        step.add_dependency("b");
        step.add_dependency("b");
        assert_eq!(step.depends_on, vec!["b"]);
    }

    #[test]
    fn step_kind_priority_mapping_is_deterministic() {
        assert_eq!(StepKind::Verification.to_priority(), Priority::High);
        assert_eq!(StepKind::Action.to_priority(), Priority::Normal);
        assert_eq!(StepKind::Research.to_priority(), Priority::Normal);
        assert_eq!(StepKind::default(), StepKind::Action);
        assert_eq!(StepKind::Verification.as_str(), "verification");
    }

    #[test]
    fn plan_to_dag_preserves_dependencies_and_priorities() {
        let plan = Plan {
            goal: "demo".to_owned(),
            steps: vec![
                PlanStep::new("a", "A", StepKind::Action),
                PlanStep::new("b", "B", StepKind::Verification),
            ],
        };
        let mut plan = plan;
        plan.steps[1].add_dependency("a");

        let dag = plan_to_dag(&plan).unwrap();
        assert_eq!(
            dag.topological_order().unwrap(),
            vec!["a".to_owned(), "b".to_owned()]
        );
        let node_b = dag.node("b").unwrap();
        assert_eq!(node_b.priority, Priority::High);
        assert_eq!(node_b.weight, 1);
    }

    #[test]
    fn plan_to_dag_rejects_cycles() {
        let plan = Plan {
            goal: "döngü".to_owned(),
            steps: vec![
                PlanStep::new("a", "A", StepKind::Action),
                PlanStep::new("b", "B", StepKind::Action),
            ],
        };
        let mut plan = plan;
        plan.steps[0].add_dependency("b");
        plan.steps[1].add_dependency("a");

        let err = plan_to_dag(&plan).unwrap_err();
        assert!(matches!(
            err,
            PlannerError::Dag(SchedulerError::CycleDetected { .. })
        ));
    }

    #[test]
    fn plan_to_dag_rejects_unknown_dependencies() {
        let mut plan = Plan::single("yaprak");
        plan.steps[0].add_dependency("hayalet");
        let err = plan_to_dag(&plan).unwrap_err();
        assert!(matches!(
            err,
            PlannerError::Dag(SchedulerError::UnknownDependency { .. })
        ));
    }

    #[test]
    fn plan_serde_round_trip() {
        let mut plan = Plan::single("amaç metni");
        let mut step_two = PlanStep::new("ikinci", "İkinci adım", StepKind::Verification);
        step_two.add_dependency(plan.steps[0].id.clone());
        plan.steps.push(step_two);

        let json = serde_json::to_string(&plan).unwrap();
        let back: Plan = serde_json::from_str(&json).unwrap();
        assert_eq!(back, plan);
    }

    #[test]
    fn slugify_caps_length_and_collapses_separators() {
        let slug = slugify("Bir  İki!! Üç   dört beş altı yedi sekiz dokuz on bir").unwrap();
        // Unicode harfler olduğu gibi korunur; yalnız ASCII küçültülür.
        assert!(slug.starts_with("bir-İki-Üç"));
        assert!(slug.len() <= 48);
        assert!(!slug.ends_with('-'));
        assert!(!slug.contains("--"));
    }

    #[test]
    fn plan_step_lookup_works() {
        let plan = Plan::single("hedef");
        assert!(plan.step(plan.steps[0].id.as_str()).is_some());
        assert!(plan.step("yok").is_none());
    }
}
