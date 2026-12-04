//! [`ResultAggregator`]: adım çıktılarını birleştirme + çelişki tespiti
//! (docs/09 §10 "Merge → Validate → Report" hattının v0 çekirdeği).
//!
//! v0 birleştirme stratejisi [`MergeStrategy::Concat`]: başarılı adımların
//! çıktıları DAG topolojik sırasında bölüm başlıklarıyla birleştirilir.
//! Doğrulama katmanı çelişki tespitidir: iki adım aynı fact anahtarına farklı
//! değer verdiyse [`ConflictNote`] üretilir ve **çözüm kullanıcıya ertelenir**
//! (v0 otomatik çözüm politikası yoktur — varsayılan güvenli davranış budur;
//! `Vote`/`Diff`/LLM sentez stratejileri sonraki aşamalarda gelir).

use std::collections::{BTreeMap, BTreeSet};

use crate::spec::StepId;

/// Bir fact anahtarında çelişen değerler kaydı.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictNote {
    /// Çelişen anahtar.
    pub key: String,
    /// `(adım, değer)` çiftleri; adım id'sine göre artan sıralı.
    pub values: Vec<(StepId, String)>,
    /// İnsan-okur not (çözümün kime ertelendiğini belirtir).
    pub note: String,
}

/// v0 birleştirme stratejisi: topolojik sıralı bölümlerle birleştirme.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MergeStrategy {
    /// Varsayılan: başlıklı bölüm birleştirme.
    #[default]
    Concat,
}

/// Aggregator çıktısı: birleştirilmiş metin + çelişkiler.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Aggregation {
    /// Birleştirilmiş çıktı (bağlantı yoksa boş).
    pub merged_output: String,
    /// Tespit edilen çelişkiler (anahtar sıralı).
    pub conflicts: Vec<ConflictNote>,
    /// Birleştirmeye katkı veren adımlar (verilen sırayla).
    pub contributing_steps: Vec<StepId>,
}

/// Kabul edilen adım çıktılarını toplayan birleştirici.
///
/// Sözleşme (docs/09 §10/§12'nin v0 sadeliği): `accept` terminal durumdaki
/// adımlar için çağrılır; `finalize` birleşimi ve çelişki tespitini üretir.
/// Sync bir yapı seçildi çünkü v0 agregasyonu tamamen belirleyicidir ve
/// harici G/Ç gerektirmez; trait yüzeyi sonraki aşamada async API'ye yükselir.
#[derive(Debug, Default)]
pub struct ResultAggregator {
    accepted: BTreeMap<StepId, (String, BTreeMap<String, String>)>,
}

impl ResultAggregator {
    /// Boş agregatör.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Bir adımın çıktısını ve bulgularını kabul eder (aynı id: son kabul kazanır).
    pub fn accept(&mut self, step: StepId, output: String, facts: BTreeMap<String, String>) {
        self.accepted.insert(step, (output, facts));
    }

    /// Kabul edilen çıktıları `order` topolojik sırasıyla birleştirir ve
    /// fact'ler arası çelişkileri tespit eder.
    ///
    /// `order` dışındaki kabul edilen adımlar (topolojik sıraya girmeyen)
    /// sona eklenir; hiçbir çıktı sessizce atlanmaz.
    #[must_use]
    pub fn finalize(&self, order: &[StepId], strategy: MergeStrategy) -> Aggregation {
        let _ = strategy; // v0'da tek strateji; alan sözleşmenin parçası olarak taşınır
        let mut seen = BTreeSet::new();
        let mut ordered: Vec<&StepId> = Vec::new();
        for id in order {
            if self.accepted.contains_key(id) && seen.insert((*id).clone()) {
                ordered.push(id);
            }
        }
        for id in self.accepted.keys() {
            if seen.insert(id.clone()) {
                ordered.push(id);
            }
        }

        let mut merged = String::new();
        let mut contributing = Vec::new();
        for id in &ordered {
            let Some((output, _)) = self.accepted.get(*id) else {
                continue;
            };
            if !merged.is_empty() {
                merged.push_str("\n\n");
            }
            merged.push_str("### ");
            merged.push_str(id);
            merged.push('\n');
            merged.push_str(output);
            contributing.push((*id).clone());
        }

        let mut conflicts = Vec::new();
        let mut keys: BTreeSet<&String> = BTreeSet::new();
        for (_, facts) in self.accepted.values() {
            for key in facts.keys() {
                keys.insert(key);
            }
        }
        for key in keys {
            let mut values: Vec<(StepId, String)> = Vec::new();
            for id in &ordered {
                let Some((_, facts)) = self.accepted.get(*id) else {
                    continue;
                };
                if let Some(value) = facts.get(key) {
                    values.push(((*id).clone(), value.clone()));
                }
            }
            let distinct: BTreeSet<&String> = values.iter().map(|(_, value)| value).collect();
            if distinct.len() > 1 {
                conflicts.push(ConflictNote {
                    key: key.clone(),
                    values,
                    note: "çelişen değerler çözüm için kullanıcıya ertelendi".to_owned(),
                });
            }
        }

        Aggregation {
            merged_output: merged,
            conflicts,
            contributing_steps: contributing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
        entries
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    /// Birleştirme topolojik sırayı izler ve bölüm başlıkları ekler.
    #[test]
    fn finalize_concatenates_in_given_order() {
        let mut aggregator = ResultAggregator::new();
        aggregator.accept("b".to_owned(), "B çıktısı".to_owned(), BTreeMap::new());
        aggregator.accept("a".to_owned(), "A çıktısı".to_owned(), BTreeMap::new());
        let aggregation =
            aggregator.finalize(&["a".to_owned(), "b".to_owned()], MergeStrategy::Concat);
        assert_eq!(
            aggregation.merged_output,
            "### a\nA çıktısı\n\n### b\nB çıktısı"
        );
        assert_eq!(aggregation.contributing_steps, vec!["a", "b"]);
        assert!(aggregation.conflicts.is_empty());
    }

    /// Aynı anahtara farklı değerler ConflictNote üretir; aynı değerler üretmez.
    #[test]
    fn conflicting_fact_values_produce_conflict_note() {
        let mut aggregator = ResultAggregator::new();
        aggregator.accept("a".to_owned(), "x".to_owned(), facts(&[("sürüm", "1.0")]));
        aggregator.accept("b".to_owned(), "y".to_owned(), facts(&[("sürüm", "2.0")]));
        let aggregation =
            aggregator.finalize(&["a".to_owned(), "b".to_owned()], MergeStrategy::Concat);
        assert_eq!(aggregation.conflicts.len(), 1);
        let conflict = &aggregation.conflicts[0];
        assert_eq!(conflict.key, "sürüm");
        assert_eq!(
            conflict.values,
            vec![
                ("a".to_owned(), "1.0".to_owned()),
                ("b".to_owned(), "2.0".to_owned()),
            ]
        );
        assert!(conflict.note.contains("kullanıcıya ertelendi"));
    }

    /// Aynı anahtar-aynı değer çelişki değildir (mutabakat).
    #[test]
    fn agreeing_values_do_not_conflict() {
        let mut aggregator = ResultAggregator::new();
        aggregator.accept("a".to_owned(), "x".to_owned(), facts(&[("dil", "rust")]));
        aggregator.accept("b".to_owned(), "y".to_owned(), facts(&[("dil", "rust")]));
        let aggregation =
            aggregator.finalize(&["a".to_owned(), "b".to_owned()], MergeStrategy::Concat);
        assert!(aggregation.conflicts.is_empty());
    }

    /// Tek anahtarlı tek adım asla çelişki üretmez; boş agregatör boş döner.
    #[test]
    fn degenerate_cases_behave_neutrally() {
        let aggregator = ResultAggregator::new();
        let empty = aggregator.finalize(&[], MergeStrategy::Concat);
        assert_eq!(empty, Aggregation::default());

        let mut single = ResultAggregator::new();
        single.accept("a".to_owned(), "x".to_owned(), facts(&[("k", "v")]));
        let aggregation = single.finalize(&["a".to_owned()], MergeStrategy::Concat);
        assert!(aggregation.conflicts.is_empty());
        assert!(aggregation.merged_output.contains("### a"));
    }
}
