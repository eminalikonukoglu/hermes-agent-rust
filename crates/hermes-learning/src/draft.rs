//! SKILL DRAFT aşaması: değerlendirme → [`SkillDraft`] (docs/08
//! §5 aşama 4'ün deterministik karşılığı).
//!
//! Sözleşmeler:
//!
//! - Taslağın frontmatter alanları **`hermes-skills::SkillManifest` şemasıyla
//!   birebirdir**: `name` ([`SkillName`] kuralı), `description` (≤ 60
//!   karakter), `version` (semver), `author`, `license`, `tags`, `category`.
//!   ([`SkillDraft::to_skill_md`] bu şemayı SKILL.md'ye yazar;
//!   `hermes_skills::parse_skill_file` ile round-trip test edilir.)
//! - `name` slug üretimi deterministiktir: `^[a-z0-9][a-z0-9-]*$`, ≤ 64.
//! - Gövde, outcome kaydındaki tool çağrı dizisinden türetilen markdown
//!   talimatlardır ("instructions markdown").

use hermes_skills::{SkillManifest, SkillName};

use crate::error::LearnError;
use crate::evaluator::{Evaluation, ReusableVerdict};
use crate::outcome::OutcomeRecord;
use hermes_skills::store::sha256_hex;

/// Taslağın kendi test case'i türü (manifest şemasını bozmadan draft düzeyinde).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestCaseKind {
    /// Statik kontrol: gövde/şema yapısı koşulsuz denetlenebilir.
    StaticCheck,
    /// Altın prompt: aynı girdi aynı adım dizisini üretmeli.
    GoldenPrompt,
}

/// Taslak test case'i: doğrulama aşamasının "test case'leri var" maddesinin girdisi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillTestCase {
    /// Deterministik kimlik.
    pub id: String,
    /// Test türü.
    pub kind: TestCaseKind,
    /// Beklenti metni (insan-okur; koşucu Phase 3'te eklenir).
    pub expectation: String,
}

/// Onay bekleyen skill taslağı: manifest + gövde + test case'leri + köken.
#[derive(Debug, Clone, PartialEq)]
pub struct SkillDraft {
    /// Taslak kimliği (kuyruk/denetim anahtarı; türetim deterministiktir).
    pub draft_id: String,
    /// `hermes-skills` manifest şemasıyla birebir frontmatter.
    pub manifest: SkillManifest,
    /// SKILL.md gövdesi: instructions markdown.
    pub body: String,
    /// Taslağın test case'leri (şema alanı değil; doğrulama girdisi).
    pub test_cases: Vec<SkillTestCase>,
    /// Provenance: taslağı doğuran görevin metni/kimliği.
    pub origin_task: String,
}

/// Skill taslağı üreticisi.
///
/// Varsayılan provenance: `author: "Hermes Learning Loop"`, `license: MIT`,
/// `tags: ["learning", "agent-created"]`, `category: "learned"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillDraftGenerator {
    author: String,
    license: String,
}

impl SkillDraftGenerator {
    /// Varsayılan provenance ile üretici.
    #[must_use]
    pub fn new() -> Self {
        Self {
            author: "Hermes Learning Loop".to_owned(),
            license: "MIT".to_owned(),
        }
    }

    /// Provenance yazarını değiştirir.
    #[must_use]
    pub fn author(mut self, author: impl Into<String>) -> Self {
        self.author = author.into();
        self
    }

    /// Provenance lisansını değiştirir.
    #[must_use]
    pub fn license(mut self, license: impl Into<String>) -> Self {
        self.license = license.into();
        self
    }

    /// Değerlendirmeden taslak üretir.
    ///
    /// # Errors
    /// - [`LearnError::NotReusable`]: değerlendirme [`ReusableVerdict::Reusable`]
    ///   değilse (eşik altı/başarısız/düzeltme sinyali).
    /// - [`LearnError::Validation`]: üretilen manifest HARDLINE doğrulamasını
    ///   geçemezse (kural hatasının erken yakalanması).
    pub fn generate(
        &self,
        evaluation: &Evaluation,
        record: &OutcomeRecord,
    ) -> Result<SkillDraft, LearnError> {
        if evaluation.verdict != ReusableVerdict::Reusable {
            return Err(LearnError::NotReusable(match &evaluation.verdict {
                ReusableVerdict::NotYet { reason } => reason.clone(),
                ReusableVerdict::Reusable => String::new(),
            }));
        }

        let name = slugify(&evaluation.task_kind);
        let description = clamp_description(format!(
            "Tekrarlanan {} görevleri için hazır adımlar.",
            evaluation.task_kind
        ));

        let manifest = SkillManifest {
            name: SkillName::new(&name)?,
            description: description.clone(),
            version: semver::Version::new(0, 1, 0),
            author: Some(self.author.clone()),
            license: Some(self.license.clone()),
            hermes_ext: hermes_skills::HermesExt {
                tags: vec!["learning".to_owned(), "agent-created".to_owned()],
                category: Some("learned".to_owned()),
                related_skills: Vec::new(),
                config: None,
            },
        };
        manifest
            .validate()
            .map_err(|err| LearnError::Validation(err.to_string()))?;

        let digest_stamp = sha256_hex(record.transcript_digest.as_bytes());
        let draft_id = format!(
            "{name}-{}",
            digest_stamp.get(..8).unwrap_or_default().to_owned()
        );

        Ok(SkillDraft {
            draft_id,
            manifest,
            body: build_body(&name, &evaluation.task_kind, record),
            test_cases: vec![
                SkillTestCase {
                    id: format!("{name}-statik"),
                    kind: TestCaseKind::StaticCheck,
                    expectation: "SKILL.md gövdesi boş değil ve '## How to Run' bölümü dolu."
                        .to_owned(),
                },
                SkillTestCase {
                    id: format!("{name}-altin-prompt"),
                    kind: TestCaseKind::GoldenPrompt,
                    expectation: format!(
                        "Kaynak görev '{}' yeniden koşulduğunda aynı adım dizisi üretilir.",
                        record.task
                    ),
                },
            ],
            origin_task: record.task.clone(),
        })
    }
}

impl Default for SkillDraftGenerator {
    fn default() -> Self {
        Self::new()
    }
}

impl SkillDraft {
    /// Taslağı SKILL.md metnine yazar (frontmatter + gövde).
    ///
    /// Çıktı `hermes_skills::parse_skill_file` ile birebir geri okunur:
    /// Extended (üst düzey) alan yazımı kullanılır, `metadata.hermes.*`
    /// normalizasyonu gerekmez.
    #[must_use]
    pub fn to_skill_md(&self) -> String {
        let mut out = String::new();
        out.push_str("---\n");
        out.push_str("name: ");
        out.push_str(self.manifest.name.as_str());
        out.push('\n');
        out.push_str("description: ");
        out.push_str(&yaml_quote(&self.manifest.description));
        out.push('\n');
        out.push_str("version: ");
        out.push_str(&self.manifest.version.to_string());
        out.push('\n');
        if let Some(author) = &self.manifest.author {
            out.push_str("author: ");
            out.push_str(&yaml_quote(author));
            out.push('\n');
        }
        if let Some(license) = &self.manifest.license {
            out.push_str("license: ");
            out.push_str(&yaml_quote(license));
            out.push('\n');
        }
        if !self.manifest.hermes_ext.tags.is_empty() {
            out.push_str("tags: [");
            let quoted: Vec<String> = self
                .manifest
                .hermes_ext
                .tags
                .iter()
                .map(|tag| yaml_quote(tag))
                .collect();
            out.push_str(&quoted.join(", "));
            out.push_str("]\n");
        }
        if let Some(category) = &self.manifest.hermes_ext.category {
            out.push_str("category: ");
            out.push_str(&yaml_quote(category));
            out.push('\n');
        }
        out.push_str("---\n\n");
        out.push_str(&self.body);
        if !self.body.ends_with('\n') {
            out.push('\n');
        }
        out
    }
}

/// Slug üretimi: küçük harf, harf/rakam dışı her karakter `-`, art arda
/// sınırlayıcılar tek `-`'e iner, baş/son `-` atılır. Boş sonuç `task` olur;
/// sonuç 64 karakteri aşarsa sondan kırpılır ve `/` isim kuralı korunur.
#[must_use]
pub fn slugify(raw: &str) -> String {
    let mut slug = String::with_capacity(raw.len());
    let mut last_dash = true; // baştaki sınırlayıcıları da kısar
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash {
            slug.push('-');
            last_dash = true;
        }
    }
    let slug = slug.trim_end_matches('-');
    let slug = if slug.is_empty() { "task" } else { slug };
    let mut slug = slug.to_owned();
    if slug.chars().count() > hermes_skills::manifest::NAME_MAX_LEN {
        slug = slug
            .chars()
            .take(hermes_skills::manifest::NAME_MAX_LEN)
            .collect();
    }
    // Sondaki kırpma `-` bıraktıysa bir kez daha düzelt.
    while slug.ends_with('-') {
        slug.pop();
    }
    slug
}

/// `description` HARDLINE sınırına (1..=60) sıkıştırma; son karakter bir
/// nokta olacak biçimde kırpar (authoring kuralı).
#[must_use]
fn clamp_description(candidate: String) -> String {
    const LIMIT: usize = hermes_skills::manifest::DESC_MAX_LEN;
    let mut text: String = candidate.chars().take(LIMIT).collect();
    if text.trim().is_empty() {
        return "Tekrarlanan görev için hazır adımlar.".to_owned();
    }
    if !text.ends_with('.') {
        let len = text.chars().count();
        if len >= LIMIT {
            let shortened: String = text.chars().take(LIMIT - 1).collect();
            text = format!("{shortened}.");
        } else {
            text.push('.');
        }
    }
    text
}

/// Gövde markdown'ı: outcome'daki tool dizisi deterministik adımlara dönüşür.
fn build_body(name: &str, task_kind: &str, record: &OutcomeRecord) -> String {
    let mut body = String::new();
    body.push_str(&format!("# {name} Skill\n\n"));
    body.push_str(&format!(
        "Görev tipi `{task_kind}` için öğrenilmiş prosedür.\n\n"
    ));
    body.push_str("## When to Use\n\n");
    body.push_str(&format!(
        "- Kullanıcı isteği `{task_kind}` tipine düştüğünde.\n"
    ));
    body.push_str(&format!("- Kaynak görev: {}\n\n", record.task));
    body.push_str("## How to Run\n\n");
    if record.tool_calls.is_empty() {
        body.push_str("1. Görevi talimat olarak yinele; kanıtlanmış tool dizisi yok.\n");
    } else {
        for (index, call) in record.tool_calls.iter().enumerate() {
            body.push_str(&format!("{}. `{}` çağır\n", index + 1, call.name));
        }
    }
    body.push_str("\n## Verification\n\n");
    body.push_str("- Statik kontrol: gövde boş değil ve adım listesi dolu.\n");
    body
}

/// YAML çift-tırnaklı dize yazımı (`\` `"` `\n` `\r` `\t` kaçışları).
fn yaml_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::evaluator::OutcomeEvaluator;
    use crate::evaluator::RuleBasedEvaluator;
    use hermes_core::ToolCall;
    use hermes_skills::{SkillError, parse_skill_file};

    fn success_record() -> OutcomeRecord {
        OutcomeRecord {
            task: "extract invoice totals".to_owned(),
            transcript_digest: "transkript-özet-001".to_owned(),
            tool_calls: vec![
                ToolCall::new("c1", "read_file", "{}"),
                ToolCall::new("c2", "terminal", "{}"),
            ],
            success: true,
            user_feedback: None,
        }
    }

    fn reusable_evaluation() -> Evaluation {
        let evaluator = RuleBasedEvaluator::default();
        let history = vec![success_record()];
        evaluator.evaluate(&success_record(), &history)
    }

    #[test]
    fn taslak_manifest_hardline_gecer() {
        let draft = SkillDraftGenerator::new()
            .generate(&reusable_evaluation(), &success_record())
            .map_err(|err| err.to_string())
            .unwrap();
        draft
            .manifest
            .validate()
            .map_err(|err: SkillError| err.to_string())
            .unwrap();
        assert_eq!(draft.manifest.name.as_str(), "extract");
        assert!(draft.manifest.description.chars().count() <= 60);
        assert!(draft.manifest.description.ends_with('.'));
        assert_eq!(draft.manifest.version.to_string(), "0.1.0");
        assert_eq!(
            draft.manifest.hermes_ext.tags,
            vec!["learning".to_owned(), "agent-created".to_owned()]
        );
        // Adımlar tool dizisinden gelir.
        assert!(draft.body.contains("`read_file` çağır"));
        assert!(draft.body.contains("`terminal` çağır"));
        assert_eq!(draft.test_cases.len(), 2);
        assert_eq!(draft.origin_task, "extract invoice totals");
    }

    #[test]
    fn taslak_skill_md_parser_ile_round_trip() {
        let draft = SkillDraftGenerator::new()
            .generate(&reusable_evaluation(), &success_record())
            .unwrap();
        let skill_md = draft.to_skill_md();
        let parsed = parse_skill_file(&skill_md)
            .map_err(|err| err.to_string())
            .unwrap();
        assert_eq!(parsed.manifest, draft.manifest, "manifest birebir dönmeli");
        assert_eq!(parsed.body, draft.body, "gövde birebir dönmeli");
    }

    #[test]
    fn taslak_reusable_olmayan_degerlendirmede_uretilmez() {
        let evaluator = RuleBasedEvaluator::default();
        // Eşik altı: tek başarı.
        let evaluation = evaluator.evaluate(&success_record(), &[]);
        let err = SkillDraftGenerator::new()
            .generate(&evaluation, &success_record())
            .err()
            .unwrap();
        assert!(err.to_string().contains("taslak üretilemedi"), "{err}");
    }

    #[test]
    fn slugify_kuralli() {
        assert_eq!(slugify("Deploy APP"), "deploy-app");
        assert_eq!(slugify("--Cok__Bosluk--"), "cok-bosluk");
        // Non-ASCII karakterler sınırlayıcıya düşer; baş/son sınırlayıcılar atılır.
        assert_eq!(slugify("şey"), "ey");
        assert_eq!(slugify("!!"), "task");
        let long: String = "a".repeat(100);
        assert_eq!(slugify(&long).chars().count(), 64);
        assert_eq!(slugify("p3"), "p3");
    }

    #[test]
    fn aciklama_siniri_doldurulur() {
        let long_kind: String = "a".repeat(80);
        let text = clamp_description(format!("Tekrarlanan {long_kind} görevleri."));
        assert!(text.chars().count() <= 60, "{text}");
        assert!(text.ends_with('.'));
        assert_eq!(
            clamp_description(String::new()),
            "Tekrarlanan görev için hazır adımlar."
        );
    }
}
