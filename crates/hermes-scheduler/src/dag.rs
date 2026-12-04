//! `TaskDAG`: bağımlılık grafiği — Kahn döngü denetimi, dalga düzeni, hazır küme,
//! kritik yol.
//!
//! docs/09 §4.1 (decomposition → dependency graph) ve §12'deki `TaskDAG`
//! sözleşmesinin agent bağımsız alt katman gerçeklemesi. Kenar yönü:
//! `A.depends_on = [B]` ise kenar `B → A`dır (bağımlılıktan bağımlıya); yürütme
//! sırası `B`'den `A`'ya doğru ilerler.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::priority::Priority;

/// DAG kurulum ve sorgu hataları.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SchedulerError {
    /// Aynı id'ye sahip iki düğüm eklenemez.
    #[error("düğüm id'si tekrarlandı: {0}")]
    DuplicateNode(String),
    /// Bir düğüm, grafte tanımlı olmayan bir düğüme bağımlı.
    #[error("bilinmeyen bağımlılık: {node} -> {dep}")]
    UnknownDependency {
        /// Bağımlılığı bildiren düğüm.
        node: String,
        /// Grafte bulunmayan bağımlılık id'si.
        dep: String,
    },
    /// Kahn algoritması tüm düğümleri boşaltamadı: graf döngü içeriyor.
    /// Geçersiz plan hiç yarı yolda bırakılmaz (docs/09 §4.1 sözleşmesi).
    #[error("döngü algılandı: Kahn {count}/{total} düğümü işleyemedi; takılanlar: {nodes:?}")]
    CycleDetected {
        /// İşlenebilen düğüm sayısı.
        count: usize,
        /// Toplam düğüm sayısı.
        total: usize,
        /// İşlenemeyen (döngüde ya da döngüye bağlı) düğüm id'leri.
        nodes: Vec<String>,
    },
    /// Bilinmeyen bir düğüme işlem uygulandı (ör. [`TaskDAG::mark_done`]).
    #[error("bilinmeyen düğüm: {0}")]
    UnknownNode(String),
}

/// Tek bir görev düğümü.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskNode {
    /// Benzersiz düğüm kimliği.
    pub id: String,
    /// Bu düğüm başlamadan önce tamamlanması gereken düğümlerin id'leri.
    pub depends_on: Vec<String>,
    /// Atama sırasında öncelik sıçraması için statik öncelik.
    pub priority: Priority,
    /// Kritik yol hesabında kullanılan beklenen ağırlık (ör. tahmini süre birimi).
    pub weight: u32,
}

impl TaskNode {
    /// Normal öncelik ve 1 ağırlıkla düğüm üretir.
    pub fn new(id: impl Into<String>, depends_on: Vec<String>) -> Self {
        Self {
            id: id.into(),
            depends_on,
            priority: Priority::Normal,
            weight: 1,
        }
    }
}

/// Bağımlılık grafiği.
///
/// Graf yalnızca [`TaskDAG::from_nodes`] ile döngüden arındırılmış olarak kurulur;
/// serde ile geri yüklenen grafteki varsayım yeniden sağlamak için
/// [`TaskDAG::validate`] kullanılabilir.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskDAG {
    nodes: BTreeMap<String, TaskNode>,
    /// bağımlılık → ona bağlı düğümler (successors)
    dependents: BTreeMap<String, BTreeSet<String>>,
    /// tamamlanmış düğümler
    done: BTreeSet<String>,
}

impl TaskDAG {
    /// Düğüm listesinden graf kurar. Bilinmeyen bağımlılık ve döngü durumlarında
    /// hata döner; hiçbir yarı yapı bırakılmaz (tüm plan reddedilir).
    ///
    /// Kahn algoritmasıyla döngü denetimi yapılır; `a → b → a` gibi döngüler
    /// [`SchedulerError::CycleDetected`] olarak reddedilir (kendine bağımlılık dahil).
    pub fn from_nodes(nodes: Vec<TaskNode>) -> Result<Self, SchedulerError> {
        let mut map: BTreeMap<String, TaskNode> = BTreeMap::new();
        for node in nodes {
            if map.contains_key(&node.id) {
                return Err(SchedulerError::DuplicateNode(node.id));
            }
            map.insert(node.id.clone(), node);
        }
        for node in map.values() {
            for dep in &node.depends_on {
                if !map.contains_key(dep) {
                    return Err(SchedulerError::UnknownDependency {
                        node: node.id.clone(),
                        dep: dep.clone(),
                    });
                }
            }
        }
        let mut dependents: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for node in map.values() {
            for dep in &node.depends_on {
                dependents
                    .entry(dep.clone())
                    .or_default()
                    .insert(node.id.clone());
            }
        }
        let (order, stuck) = kahn_order(&map, &dependents);
        if !stuck.is_empty() {
            return Err(SchedulerError::CycleDetected {
                count: order.len(),
                total: map.len(),
                nodes: stuck,
            });
        }
        Ok(Self {
            nodes: map,
            dependents,
            done: BTreeSet::new(),
        })
    }

    /// Düğüm sayısı.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Graf boş mu?
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Verilen id'li düğümü döndürür.
    pub fn node(&self, id: &str) -> Option<&TaskNode> {
        self.nodes.get(id)
    }

    /// Tüm düğümler (id sıralı).
    pub fn nodes(&self) -> impl Iterator<Item = &TaskNode> {
        self.nodes.values()
    }

    /// Topolojik sıra (eşitlikte id artan; deterministik Kahn).
    /// Graf döngü içeriyorsa [`SchedulerError::CycleDetected`] döner.
    pub fn topological_order(&self) -> Result<Vec<String>, SchedulerError> {
        let (order, stuck) = kahn_order(&self.nodes, &self.dependents);
        if stuck.is_empty() {
            Ok(order)
        } else {
            Err(SchedulerError::CycleDetected {
                count: order.len(),
                total: self.nodes.len(),
                nodes: stuck,
            })
        }
    }

    /// Grafın döngüsüz olduğunu yeniden doğrular (serde ile yüklenen graf için).
    pub fn validate(&self) -> Result<(), SchedulerError> {
        self.topological_order().map(|_| ())
    }

    /// Dalga düzeni: 0. dalga bağımsız düğümlerdir; `k`. dalga, tüm bağımlılıkları
    /// önceki dalgalarda olan düğümlerden oluşur (paralel yürütme planı).
    /// Dalga içi sıra: öncelik azalan, eşitlikte id artan.
    pub fn waves(&self) -> Vec<Vec<String>> {
        let Ok(order) = self.topological_order() else {
            return Vec::new();
        };
        let mut level_of: BTreeMap<String, usize> = BTreeMap::new();
        for id in &order {
            let Some(node) = self.nodes.get(id) else {
                continue;
            };
            let level = node
                .depends_on
                .iter()
                .filter_map(|dep| level_of.get(dep))
                .copied()
                .max()
                .map_or(0, |max| max + 1);
            level_of.insert(id.clone(), level);
        }
        let mut waves: Vec<Vec<String>> = Vec::new();
        for id in &order {
            let Some(level) = level_of.get(id).copied() else {
                continue;
            };
            if waves.len() <= level {
                waves.resize(level + 1, Vec::new());
            }
            waves[level].push(id.clone());
        }
        for wave in &mut waves {
            wave.sort_by(|a, b| scheduling_order(&self.nodes, a, b));
        }
        waves
    }

    /// Hazır küme: tamamlanmamış, tüm bağımlılıkları tamamlanmış düğümler.
    /// Sıra: öncelik azalan, eşitlikte id artan (list scheduling; docs/09 §4.1).
    pub fn ready_set(&self) -> Vec<String> {
        let mut ready: Vec<String> = self
            .nodes
            .values()
            .filter(|node| {
                !self.done.contains(&node.id)
                    && node.depends_on.iter().all(|dep| self.done.contains(dep))
            })
            .map(|node| node.id.clone())
            .collect();
        ready.sort_by(|a, b| scheduling_order(&self.nodes, a, b));
        ready
    }

    /// Düğümü tamamlanmış işaretler (idempotent). Bağımlılıkların tamamlanmış
    /// olması aranmaz; arayanın sorumluluğudur.
    pub fn mark_done(&mut self, id: &str) -> Result<(), SchedulerError> {
        if !self.nodes.contains_key(id) {
            return Err(SchedulerError::UnknownNode(id.to_owned()));
        }
        self.done.insert(id.to_owned());
        Ok(())
    }

    /// Düğüm tamamlanmış mı? Bilinmeyen id için `false`.
    pub fn is_done(&self, id: &str) -> bool {
        self.done.contains(id)
    }

    /// Tamamlanmış düğüm sayısı.
    pub fn done_count(&self) -> usize {
        self.done.len()
    }

    /// Kritik yol: ağırlık toplamı en büyük kaynak → havuz yolu, yürütme sırasıyla
    /// (kaynağından havuzuna). Eşitlikte belirleyici kırılım uygulanır: skoru eşit
    /// adaylar arasında küçük id seçilir.
    pub fn critical_path(&self) -> Vec<String> {
        let Ok(order) = self.topological_order() else {
            return Vec::new();
        };
        let mut best: BTreeMap<String, u64> = BTreeMap::new();
        let mut parent: BTreeMap<String, Option<String>> = BTreeMap::new();
        let mut best_end: Option<(u64, String)> = None;
        for id in &order {
            let Some(node) = self.nodes.get(id) else {
                continue;
            };
            let mut chosen: Option<(u64, String)> = None;
            for dep in &node.depends_on {
                if let Some(score) = best.get(dep) {
                    let better = match &chosen {
                        None => true,
                        Some((chosen_score, chosen_dep)) => {
                            score > chosen_score || (score == chosen_score && dep < chosen_dep)
                        }
                    };
                    if better {
                        chosen = Some((*score, dep.clone()));
                    }
                }
            }
            let score = chosen.as_ref().map_or(0, |(prev, _)| *prev) + u64::from(node.weight);
            best.insert(id.clone(), score);
            parent.insert(id.clone(), chosen.as_ref().map(|(_, dep)| dep.clone()));
            let replace = match &best_end {
                None => true,
                Some((end_score, end_id)) => {
                    score > *end_score || (score == *end_score && id < end_id)
                }
            };
            if replace {
                best_end = Some((score, id.clone()));
            }
        }
        let Some((_, mut current)) = best_end else {
            return Vec::new();
        };
        let mut path = vec![current.clone()];
        while let Some(Some(prev)) = parent.get(&current).cloned() {
            path.push(prev.clone());
            current = prev;
        }
        path.reverse();
        path
    }
}

/// Kahn boşaltımı: topolojik sıra ve işlenemeyen (döngüde kalan) düğümleri döndürür.
/// Frontier `BTreeSet` olduğundan sıra belirleyicidir (id artan).
fn kahn_order(
    nodes: &BTreeMap<String, TaskNode>,
    dependents: &BTreeMap<String, BTreeSet<String>>,
) -> (Vec<String>, Vec<String>) {
    let mut deps_left: BTreeMap<String, BTreeSet<String>> = nodes
        .iter()
        .map(|(id, node)| (id.clone(), node.depends_on.iter().cloned().collect()))
        .collect();
    let mut frontier: BTreeSet<String> = deps_left
        .iter()
        .filter(|(_, deps)| deps.is_empty())
        .map(|(id, _)| id.clone())
        .collect();
    let mut order = Vec::with_capacity(nodes.len());
    while let Some(id) = frontier.pop_first() {
        order.push(id.clone());
        if let Some(children) = dependents.get(&id) {
            for child in children {
                if let Some(deps) = deps_left.get_mut(child) {
                    deps.remove(&id);
                    if deps.is_empty() {
                        frontier.insert(child.clone());
                    }
                }
            }
        }
    }
    let stuck = deps_left
        .iter()
        .filter(|(_, deps)| !deps.is_empty())
        .map(|(id, _)| id.clone())
        .collect();
    (order, stuck)
}

/// Zamanlama sıralaması: öncelik azalan, eşitlikte id artan.
fn scheduling_order(nodes: &BTreeMap<String, TaskNode>, a: &str, b: &str) -> Ordering {
    let priority = |id: &str| nodes.get(id).map_or(Priority::Normal, |node| node.priority);
    priority(b).cmp(&priority(a)).then_with(|| a.cmp(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, deps: &[&str]) -> TaskNode {
        TaskNode::new(id, deps.iter().map(|dep| (*dep).to_owned()).collect())
    }

    fn weighted(id: &str, deps: &[&str], weight: u32) -> TaskNode {
        TaskNode {
            weight,
            ..node(id, deps)
        }
    }

    fn build(nodes: Vec<TaskNode>) -> TaskDAG {
        match TaskDAG::from_nodes(nodes) {
            Ok(dag) => dag,
            Err(err) => panic!("graf kurulamadı: {err:?}"),
        }
    }

    fn expect_error(nodes: Vec<TaskNode>) -> SchedulerError {
        match TaskDAG::from_nodes(nodes) {
            Ok(_) => panic!("hata beklenirdi"),
            Err(err) => err,
        }
    }

    /// `unwrap`/`expect` workspace lint'i yasak; hata beklenmeyen durumda açık
    /// mesajla panikleyen yardımcı.
    fn require(result: Result<(), SchedulerError>) {
        match result {
            Ok(()) => {}
            Err(err) => panic!("beklenmedik DAG hatası: {err:?}"),
        }
    }

    #[test]
    fn waves_follow_dependency_levels() {
        let dag = build(vec![
            node("d", &["b", "c"]),
            node("a", &[]),
            node("b", &["a"]),
            node("c", &["a"]),
        ]);
        assert_eq!(
            dag.waves(),
            vec![vec!["a"], vec!["b", "c"], vec!["d"]] as Vec<Vec<&str>>
        );
        assert_eq!(
            dag.topological_order(),
            Ok(vec!["a", "b", "c", "d"]
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>())
        );
    }

    #[test]
    fn wave_interior_is_priority_ordered() {
        let mut low = node("low", &[]);
        low.priority = Priority::Low;
        let mut high = node("high", &[]);
        high.priority = Priority::High;
        let dag = build(vec![low, high]);
        assert_eq!(dag.waves(), vec![vec!["high", "low"]] as Vec<Vec<&str>>);
    }

    #[test]
    fn cycle_is_rejected() {
        let err = expect_error(vec![node("a", &["b"]), node("b", &["a"])]);
        match err {
            SchedulerError::CycleDetected { nodes, .. } => {
                assert_eq!(nodes, vec!["a", "b"]);
            }
            other => panic!("beklenmeyen hata: {other:?}"),
        }
    }

    #[test]
    fn self_edge_is_a_cycle() {
        let err = expect_error(vec![node("a", &["a"])]);
        assert!(matches!(err, SchedulerError::CycleDetected { .. }));
    }

    #[test]
    fn unknown_dependency_is_rejected() {
        let err = expect_error(vec![node("a", &["ghost"])]);
        assert_eq!(
            err,
            SchedulerError::UnknownDependency {
                node: "a".to_owned(),
                dep: "ghost".to_owned(),
            }
        );
    }

    #[test]
    fn duplicate_node_is_rejected() {
        let err = expect_error(vec![node("a", &[]), node("a", &[])]);
        assert_eq!(err, SchedulerError::DuplicateNode("a".to_owned()));
    }

    #[test]
    fn critical_path_prefers_higher_total_weight() {
        let dag = build(vec![
            weighted("a", &[], 1),
            weighted("b", &["a"], 2),
            weighted("c", &["b"], 2),
            weighted("d", &["a"], 10),
        ]);
        assert_eq!(dag.critical_path(), vec!["a", "d"]);
    }

    #[test]
    fn critical_path_prefers_longer_chain_on_tie() {
        // a→b→c toplam 3, a→d toplam 3; uçlar eşitlikte küçük id ("c") seçilir.
        let dag = build(vec![
            weighted("a", &[], 1),
            weighted("b", &["a"], 1),
            weighted("c", &["b"], 1),
            weighted("d", &["a"], 2),
        ]);
        assert_eq!(dag.critical_path(), vec!["a", "b", "c"]);
    }

    #[test]
    fn mark_done_drives_the_ready_set() {
        let mut low = node("d", &["a"]);
        low.priority = Priority::Low;
        let mut high = node("b", &["a"]);
        high.priority = Priority::High;
        let mut dag = build(vec![node("a", &[]), high, low, node("e", &["b"])]);

        assert_eq!(dag.ready_set(), vec!["a"]);
        require(dag.mark_done("a"));
        assert_eq!(dag.ready_set(), vec!["b", "d"]);
        require(dag.mark_done("b"));
        assert_eq!(dag.ready_set(), vec!["e", "d"]);
        require(dag.mark_done("d"));
        require(dag.mark_done("e"));
        assert!(dag.ready_set().is_empty());
        assert_eq!(dag.done_count(), 4);
        assert!(dag.is_done("a"));
        // idempotent
        require(dag.mark_done("a"));
        assert_eq!(dag.done_count(), 4);
        // bilinmeyen düğüm
        assert_eq!(
            dag.mark_done("ghost"),
            Err(SchedulerError::UnknownNode("ghost".to_owned()))
        );
    }

    #[test]
    fn empty_graph_behaves_neutrally() {
        let dag = build(Vec::new());
        assert!(dag.is_empty());
        assert!(dag.waves().is_empty());
        assert!(dag.critical_path().is_empty());
        assert!(dag.ready_set().is_empty());
        assert_eq!(dag.topological_order(), Ok(Vec::new()));
    }

    #[test]
    fn single_node_has_trivial_paths() {
        let dag = build(vec![node("x", &[])]);
        assert_eq!(dag.waves(), vec![vec!["x"]] as Vec<Vec<&str>>);
        assert_eq!(dag.critical_path(), vec!["x"]);
    }

    #[test]
    fn repeated_dependency_is_deduplicated() {
        let dag = build(vec![node("a", &["b", "b"]), node("b", &[])]);
        assert_eq!(
            dag.topological_order(),
            Ok(vec!["b", "a"]
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>())
        );
    }

    #[test]
    fn serde_roundtrip_preserves_structure() {
        let dag = build(vec![
            node("d", &["b", "c"]),
            node("a", &[]),
            node("b", &["a"]),
            node("c", &["a"]),
        ]);
        let json = match serde_json::to_string(&dag) {
            Ok(json) => json,
            Err(err) => panic!("serileştirme başarısız: {err}"),
        };
        let back = match serde_json::from_str::<TaskDAG>(&json) {
            Ok(back) => back,
            Err(err) => panic!("geri yükleme başarısız: {err}"),
        };
        assert_eq!(back, dag);
    }
}
