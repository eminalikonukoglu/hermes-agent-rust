//! İptal kapsamları ve token ağacı (parent → child cascade).
//!
//! docs/09 §9'un alt katman karşılığı: her agent bir [`CancellationToken`]
//! taşır; çocuk token'ları ebeveynden türetilir (`child_token()`), swarm kökleri
//! ayrı kaydedilir. `CancelScope::One` agent'ın token'ını iptal eder — çocuklar
//! ondan türetildiği için cascade kütüphane ilkelidir (docs/09 §9: "cascade, elle
//! yazılan fan-out hatası imkânsızlaşır"). `CancelScope::Swarm` kök token'ı
//! iptal ederek tüm swarm'ı kapatır. UI "hard-interrupt" anlamsal ayrımı
//! (`One` arayüz iptali vs `Swarm` kök iptali) docs/09 §9'daki gibi korunur.
//!
//! Not: docs/09 §9'daki `Subtree` ve `Runtime` kapsamları Phase 1 kapsamı
//! dışındadır; `Subtree` davranışı `One` + `child_token` cascade'iyle zaten
//! gerçekleşir, `Runtime` admission kapısıyla Phase 3'te eklenecektir.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::lock;

/// İptal kapsamı (docs/09 §9; Phase 1 kapsamı `One` ve `Swarm`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CancelScope {
    /// Tek agent: yalnızca o agent'ın token'ı iptal edilir; türeyen çocukları
    /// cascade ile düşer, kardeşler ve swarm kökü etkilenmez.
    One(String),
    /// Swarm kökü: kök token iptal edilir, tüm swarm kapanır.
    Swarm(String),
}

/// İptal gerekçesi (docs/09 §9 `CancelReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CancelReason {
    /// Kullanıcı talebi.
    UserRequest,
    /// Deadline aşıldı.
    Deadline,
    /// Bütçe tükendi.
    BudgetExhausted,
    /// Ebeveyn başarısız oldu.
    ParentFailed,
    /// Scheduler ön alımı (preempt).
    SchedulerPreempt,
}

/// Kayıt/iptal hataları.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CancelError {
    /// Belirtilen ebeveyn kayıtlı değil.
    #[error("ebeveyn kayıtlı değil: {0}")]
    UnknownParent(String),
    /// Belirtilen swarm kökü kayıtlı değil.
    #[error("swarm kökü kayıtlı değil: {0}")]
    UnknownSwarm(String),
    /// Ebeveyn, talep edilen swarm'a ait değil.
    #[error("{agent} için ebeveyn {parent}, {swarm} swarm'ına ait değil")]
    ParentSwarmMismatch {
        /// Kaydedilmeye çalışan agent.
        agent: String,
        /// Ebeveyn agent id'si.
        parent: String,
        /// Talep edilen swarm.
        swarm: String,
    },
    /// Agent id'si zaten kayıtlı.
    #[error("agent zaten kayıtlı: {0}")]
    AlreadyRegistered(String),
    /// Swarm id'si zaten kayıtlı.
    #[error("swarm kökü zaten kayıtlı: {0}")]
    SwarmAlreadyRegistered(String),
    /// İptal hedefi (agent/swarm) kayıtlı değil.
    #[error("bilinmeyen iptal hedefi: {0}")]
    UnknownTarget(String),
}

/// Parent → çocuk kümesi kitabı: iptal etkisi analizi ve deterministik listeleme.
#[derive(Debug, Default)]
pub struct ChildSet {
    /// parent → doğrudan çocuklar (id sıralı).
    children: BTreeMap<String, BTreeSet<String>>,
    /// agent → swarm id.
    swarm_of: HashMap<String, String>,
    /// swarm id → üyeler (id sıralı).
    swarm_agents: BTreeMap<String, BTreeSet<String>>,
}

impl ChildSet {
    /// Çocuk-ebeveyn bağını kaydeder (idempotent).
    pub fn attach(&mut self, parent: &str, child: &str) {
        self.children
            .entry(parent.to_owned())
            .or_default()
            .insert(child.to_owned());
    }

    /// Agent'ı bir swarm'a kaydeder (idempotent).
    pub fn attach_swarm(&mut self, agent: &str, swarm: &str) {
        self.swarm_of.insert(agent.to_owned(), swarm.to_owned());
        self.swarm_agents
            .entry(swarm.to_owned())
            .or_default()
            .insert(agent.to_owned());
    }

    /// Agent'ı kayıtlardan düşer: ebeveyne bağlı çocuk kümesinden ve swarm
    /// üyeliğinden çıkarılır. Agent'ın KENDİ alt kümesi korunur (torunların
    /// soy ağacı kaybolmaz).
    pub fn detach(&mut self, agent: &str) {
        for set in self.children.values_mut() {
            set.remove(agent);
        }
        if let Some(swarm) = self.swarm_of.remove(agent)
            && let Some(set) = self.swarm_agents.get_mut(&swarm)
        {
            set.remove(agent);
        }
    }

    /// Doğrudan çocuklar (id artan).
    pub fn children_of(&self, parent: &str) -> Vec<String> {
        self.children
            .get(parent)
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Tüm torunlar: genişlik öncelikli, her seviyede id artan (deterministik).
    pub fn descendants(&self, root: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut visited: HashSet<String> = HashSet::new();
        visited.insert(root.to_owned());
        let mut frontier: VecDeque<String> = VecDeque::new();
        frontier.push_back(root.to_owned());
        while let Some(id) = frontier.pop_front() {
            for child in self.children_of(&id) {
                if visited.insert(child.clone()) {
                    out.push(child.clone());
                    frontier.push_back(child);
                }
            }
        }
        out
    }

    /// Swarm üyeleri (id artan).
    pub fn swarm_members(&self, swarm: &str) -> Vec<String> {
        self.swarm_agents
            .get(swarm)
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Agent'ın kayıtlı swarm'ı.
    pub fn swarm_of(&self, agent: &str) -> Option<&str> {
        self.swarm_of.get(agent).map(String::as_str)
    }
}

/// Ağaç iç durumu: swarm kökleri, agent token'ları ve çocuk kitabı.
#[derive(Debug, Default)]
struct TreeState {
    roots: HashMap<String, CancellationToken>,
    tokens: HashMap<String, CancellationToken>,
    children: ChildSet,
}

/// Token ağacı + çocuk kitabı: parent → child iptal yayılımının ince
/// sarmalayıcısı.
#[derive(Debug)]
pub struct CancelTree {
    state: Mutex<TreeState>,
}

impl Default for CancelTree {
    fn default() -> Self {
        Self::new()
    }
}

impl CancelTree {
    /// Yeni boş ağaç.
    pub fn new() -> Self {
        Self {
            state: Mutex::new(TreeState::default()),
        }
    }

    /// Swarm kök token'ı kaydeder.
    pub fn register_swarm(&self, swarm_id: &str) -> Result<CancellationToken, CancelError> {
        let mut state = lock(&self.state);
        if state.roots.contains_key(swarm_id) {
            return Err(CancelError::SwarmAlreadyRegistered(swarm_id.to_owned()));
        }
        let token = CancellationToken::new();
        state.roots.insert(swarm_id.to_owned(), token.clone());
        Ok(token)
    }

    /// Agent token'ı kaydeder. `parent` verildiyse token ebeveynden türetilir
    /// (cascade garantisi); `swarm` verildiyse ebeveysiz agent'lar swarm kökünden
    /// türetilir. Ebeveyn verildiyse ve `swarm` da verildiyse ebeveynin swarm'ı
    /// eşleşmelidir. Kira mantığı yoktur; kayıt agent yaşam döngüsüyle eşleşir.
    pub fn register_agent(
        &self,
        agent: &str,
        parent: Option<&str>,
        swarm: Option<&str>,
    ) -> Result<CancellationToken, CancelError> {
        let mut state = lock(&self.state);
        if state.tokens.contains_key(agent) {
            return Err(CancelError::AlreadyRegistered(agent.to_owned()));
        }
        let token = match (parent, swarm) {
            (Some(parent), _) => {
                let parent_token = state
                    .tokens
                    .get(parent)
                    .ok_or_else(|| CancelError::UnknownParent(parent.to_owned()))?;
                if let Some(swarm) = swarm {
                    match state.children.swarm_of(parent) {
                        Some(parent_swarm) if parent_swarm == swarm => {}
                        _ => {
                            return Err(CancelError::ParentSwarmMismatch {
                                agent: agent.to_owned(),
                                parent: parent.to_owned(),
                                swarm: swarm.to_owned(),
                            });
                        }
                    }
                }
                parent_token.child_token()
            }
            (None, Some(swarm)) => {
                let root = state
                    .roots
                    .get(swarm)
                    .ok_or_else(|| CancelError::UnknownSwarm(swarm.to_owned()))?;
                root.child_token()
            }
            (None, None) => CancellationToken::new(),
        };
        state.tokens.insert(agent.to_owned(), token.clone());
        if let Some(parent) = parent {
            state.children.attach(parent, agent);
        }
        if let Some(swarm) = swarm {
            state.children.attach_swarm(agent, swarm);
        }
        Ok(token)
    }

    /// Agent'ın token'ı (kayıtlı değilse `None`).
    pub fn token(&self, agent: &str) -> Option<CancellationToken> {
        lock(&self.state).tokens.get(agent).cloned()
    }

    /// Agent iptal edilmiş mi? Kayıtsız agent için `false`.
    pub fn is_cancelled(&self, agent: &str) -> bool {
        self.token(agent).is_some_and(|token| token.is_cancelled())
    }

    /// Agent'ın iptal future'ı (agent loop'larının bekleyeceği nokta);
    /// kayıtsız agent hatayla döner.
    pub async fn cancelled(&self, agent: &str) -> Result<(), CancelError> {
        let token = self
            .token(agent)
            .ok_or_else(|| CancelError::UnknownTarget(agent.to_owned()))?;
        token.cancelled().await;
        Ok(())
    }

    /// Kapsamı iptal eder; kapsama doğrudan giren agent id'lerini kanonik
    /// (id artan) sırayla döndürür. Cascade'in kendisi token ağacındadır.
    pub fn cancel(&self, scope: CancelScope) -> Result<Vec<String>, CancelError> {
        let state = lock(&self.state);
        match scope {
            CancelScope::One(agent) => {
                let token = state
                    .tokens
                    .get(&agent)
                    .ok_or_else(|| CancelError::UnknownTarget(agent.clone()))?;
                token.cancel();
                Ok(vec![agent])
            }
            CancelScope::Swarm(swarm) => {
                let token = state
                    .roots
                    .get(&swarm)
                    .ok_or_else(|| CancelError::UnknownTarget(swarm.clone()))?;
                token.cancel();
                Ok(state.children.swarm_members(&swarm))
            }
        }
    }

    /// Doğrudan çocuklar (id artan).
    pub fn children_of(&self, agent: &str) -> Vec<String> {
        lock(&self.state).children.children_of(agent)
    }

    /// Tüm torunlar (deterministik BFS).
    pub fn descendants(&self, agent: &str) -> Vec<String> {
        lock(&self.state).children.descendants(agent)
    }

    /// Swarm üyeleri (id artan).
    pub fn swarm_members(&self, swarm: &str) -> Vec<String> {
        lock(&self.state).children.swarm_members(swarm)
    }

    /// Agent'ı kayıtlardan çıkarır (normal bitiş). Token düşürülür;
    /// `CancellationToken` drop'ı iptal MEYDANA GETİRMEZ — akan çocuklar
    /// etkilenmez (crash senaryosunda cascade [`Self::cancel`] ile tetiklenir).
    pub fn unregister(&self, agent: &str) -> bool {
        let mut state = lock(&self.state);
        let removed = state.tokens.remove(agent).is_some();
        state.children.detach(agent);
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Standart üç kişilik swarm: parent + child (cascade kanıtı) + sibling.
    fn tree() -> CancelTree {
        let tree = CancelTree::new();
        tree.register_swarm("s1")
            .unwrap_or_else(|err| panic!("swarm: {err}"));
        tree.register_agent("parent", None, Some("s1"))
            .unwrap_or_else(|err| panic!("kayıt: {err}"));
        tree.register_agent("child", Some("parent"), Some("s1"))
            .unwrap_or_else(|err| panic!("kayıt: {err}"));
        tree.register_agent("sibling", None, Some("s1"))
            .unwrap_or_else(|err| panic!("kayıt: {err}"));
        tree
    }

    #[test]
    fn one_cancels_only_the_subtree_via_cascade() {
        let tree = tree();
        let affected = tree.cancel(CancelScope::One("parent".to_owned()));
        assert_eq!(affected, Ok(vec!["parent".to_owned()]));
        assert!(tree.is_cancelled("parent"));
        // cascade: çocuklar ebeveynden türediği için düşer
        assert!(tree.is_cancelled("child"));
        // kardeş ve swarm kökü etkilenmez (demo şartının karşılığı)
        assert!(!tree.is_cancelled("sibling"));
        assert!(
            !tree
                .token("sibling")
                .map(|token| token.is_cancelled())
                .unwrap_or(true)
        );
    }

    #[test]
    fn swarm_cancels_all_members() {
        let tree = tree();
        let affected = tree.cancel(CancelScope::Swarm("s1".to_owned()));
        assert_eq!(
            affected,
            Ok(vec![
                "child".to_owned(),
                "parent".to_owned(),
                "sibling".to_owned()
            ])
        );
        assert!(tree.is_cancelled("parent"));
        assert!(tree.is_cancelled("child"));
        assert!(tree.is_cancelled("sibling"));
    }

    #[test]
    fn cancel_after_registration_is_propagated_to_late_children() {
        let tree = tree();
        tree.cancel(CancelScope::Swarm("s1".to_owned()))
            .unwrap_or_else(|err| panic!("iptal: {err}"));
        // iptal sonrası kayıt: child_token iptal edilmiş durumda döner
        tree.register_agent("late", None, Some("s1"))
            .unwrap_or_else(|err| panic!("kayıt: {err}"));
        assert!(tree.is_cancelled("late"));
    }

    #[test]
    fn unknown_targets_and_duplicates_are_rejected() {
        let tree = tree();
        assert_eq!(
            tree.register_agent("orphan", Some("ghost"), None),
            Err(CancelError::UnknownParent("ghost".to_owned()))
        );
        assert_eq!(
            tree.register_agent("child", Some("parent"), None),
            Err(CancelError::AlreadyRegistered("child".to_owned()))
        );
        assert_eq!(
            tree.register_swarm("s1"),
            Err(CancelError::SwarmAlreadyRegistered("s1".to_owned()))
        );
        assert_eq!(
            tree.register_agent("lonely", None, Some("ghost-swarm")),
            Err(CancelError::UnknownSwarm("ghost-swarm".to_owned()))
        );
        assert_eq!(
            tree.cancel(CancelScope::One("ghost".to_owned())),
            Err(CancelError::UnknownTarget("ghost".to_owned()))
        );
        assert_eq!(
            tree.cancel(CancelScope::Swarm("ghost".to_owned())),
            Err(CancelError::UnknownTarget("ghost".to_owned()))
        );
    }

    #[test]
    fn parent_swarm_mismatch_is_rejected() {
        let tree = CancelTree::new();
        tree.register_swarm("s1")
            .unwrap_or_else(|err| panic!("swarm: {err}"));
        tree.register_swarm("s2")
            .unwrap_or_else(|err| panic!("swarm: {err}"));
        tree.register_agent("p", None, Some("s1"))
            .unwrap_or_else(|err| panic!("kayıt: {err}"));
        assert_eq!(
            tree.register_agent("c", Some("p"), Some("s2")),
            Err(CancelError::ParentSwarmMismatch {
                agent: "c".to_owned(),
                parent: "p".to_owned(),
                swarm: "s2".to_owned(),
            })
        );
    }

    #[test]
    fn unregister_does_not_cancel_running_children() {
        let tree = tree();
        assert!(tree.unregister("parent"));
        assert!(tree.token("parent").is_none());
        // token drop'u iptal meydana getirmez: çocuk yaşamaya devam eder
        assert!(!tree.is_cancelled("child"));
        // kayıt kitabı: swarm üyeliği düşer; agent'ın soy ağacı korunur
        assert_eq!(tree.swarm_members("s1"), vec!["child", "sibling"]);
        assert_eq!(tree.children_of("parent"), vec!["child"]);
        assert!(!tree.unregister("parent")); // ikinci kez işlem yok
    }

    #[test]
    fn descendants_are_deterministic() {
        let tree = CancelTree::new();
        tree.register_agent("a", None, None)
            .unwrap_or_else(|err| panic!("kayıt: {err}"));
        tree.register_agent("c", Some("a"), None)
            .unwrap_or_else(|err| panic!("kayıt: {err}"));
        tree.register_agent("b", Some("a"), None)
            .unwrap_or_else(|err| panic!("kayıt: {err}"));
        tree.register_agent("d", Some("b"), None)
            .unwrap_or_else(|err| panic!("kayıt: {err}"));
        assert_eq!(tree.children_of("a"), vec!["b", "c"]);
        // BFS: seviye 1 → b, c; seviye 2 → d
        assert_eq!(tree.descendants("a"), vec!["b", "c", "d"]);
        assert!(tree.descendants("d").is_empty());
    }

    #[test]
    fn childset_swarm_bookkeeping() {
        let mut set = ChildSet::default();
        set.attach("p", "c1");
        set.attach("p", "c2");
        set.attach_swarm("c1", "s1");
        set.attach_swarm("p", "s1");
        assert_eq!(set.children_of("p"), vec!["c1", "c2"]);
        assert_eq!(set.swarm_members("s1"), vec!["c1", "p"]);
        assert_eq!(set.swarm_of("c1"), Some("s1"));
        set.detach("c1");
        assert_eq!(set.children_of("p"), vec!["c2"]);
        assert_eq!(set.swarm_members("s1"), vec!["p"]);
        assert_eq!(set.swarm_of("c1"), None);
    }

    #[test]
    fn scope_and_reason_serde_roundtrip() {
        let scope = CancelScope::One("agent-7".to_owned());
        let json = match serde_json::to_string(&scope) {
            Ok(json) => json,
            Err(err) => panic!("serileştirme başarısız: {err}"),
        };
        assert_eq!(json, r#"{"One":"agent-7"}"#);
        let back = match serde_json::from_str::<CancelScope>(&json) {
            Ok(back) => back,
            Err(err) => panic!("geri yükleme başarısız: {err}"),
        };
        assert_eq!(back, scope);
        let reason_json = serde_json::to_string(&CancelReason::BudgetExhausted)
            .unwrap_or_else(|err| panic!("serileştirme başarısız: {err}"));
        assert_eq!(reason_json, r#""BudgetExhausted""#);
    }
}
