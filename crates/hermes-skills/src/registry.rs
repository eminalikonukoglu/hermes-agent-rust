//! Skill registry: bir `skills/` ağacını tarar, doğrulanmış skill'leri
//! deterministik bir index'te tutar.
//!
//! Sözleşmeler (docs/08-skills-learning.md §4, §8):
//!
//! - Yerleşim: `<root>/<kategori>/<skill>/SKILL.md` (kategori = skill
//!   dizininin üst dizini) veya `<root>/<skill>/SKILL.md` (kategori yok).
//!   Daha derin yerleşimler sorun olarak kaydedilir, sessizce yutulmaz.
//! - `list()` çıktısı ad sırasına göre **byte-stable**'dır (`BTreeMap`);
//!   prompt-cache kutsallığı bu sıra sözleşmesine dayanır.
//! - Ayrıştırma/DOĞRULAMA hataları taramayı durdurmaz: `LoadReport.skipped`
//!   içinde yol + hata olarak raporlanır. IO hataları (kök dizin yok,
//!   okunamıyor) ise [`SkillError::Io`] ile tüm yüklemeyi düşürür (fail-closed).

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use walkdir::WalkDir;

use crate::error::SkillError;
use crate::frontmatter::parse_skill_file;
use crate::manifest::{SkillManifest, SkillName};

/// Skill tanım dosyasının adı.
pub const SKILL_FILE: &str = "SKILL.md";

/// `<available_skills>` index satırı: yalnızca ad + açıklama + kategori
/// (doc §8 `SkillIndexEntry` çekirdeği; tags/level/state Phase 2'de eklenir).
#[derive(Debug, Clone, PartialEq)]
pub struct SkillIndexEntry {
    /// Doğrulanmış skill adı.
    pub name: SkillName,
    /// `description` (zaten ≤ 60 karakter; HARDLINE ile garanti).
    pub description: String,
    /// Kategori; kökte duran skill'lerde `None`.
    pub category: Option<String>,
}

/// Tam yüklenmiş skill: manifest + gövde + kaynak bilgisi.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedSkill {
    /// Doğrulanmış manifest.
    pub manifest: SkillManifest,
    /// Dizin ağacından türetilen kategori (manifest'teki ayna alanı değil,
    /// dizin adı kaynak alınır).
    pub category: Option<String>,
    /// SKILL.md dosyasının yolu.
    pub source: PathBuf,
    /// Gövde markdown (progressive disclosure: yalnız talep üzerine sunulur).
    pub body: String,
}

/// Tarama sırasında atlanan bir skill: yol + neden.
#[derive(Debug)]
pub struct SkillLoadIssue {
    /// Sorunlu SKILL.md (veya yerleşim) yolu.
    pub path: PathBuf,
    /// Sorunun türü: `Parse`/`Validation` (içerik) veya yerleşim kuralları.
    pub error: SkillError,
}

/// Bir `load_dir` çağrısının özeti.
#[derive(Debug, Default)]
pub struct LoadReport {
    /// Bu çağrıda registry'e giren skill sayısı.
    pub loaded: usize,
    /// Atlanan skill'ler (ayrıştırma/doğrulama/yerleşim sorunları).
    pub skipped: Vec<SkillLoadIssue>,
}

/// Skill kayıt defteri. Birden çok `load_dir` çağrısı birikir; aynı isimli
/// skill çakışırsa **sıralı taramada önce gelen kazanır** ve çakışma sorun
/// olarak raporlanır (determinizmi koruyan first-wins).
#[derive(Debug, Default)]
pub struct SkillRegistry {
    skills: BTreeMap<SkillName, LoadedSkill>,
}

impl SkillRegistry {
    /// Boş registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// `root` altındaki tüm `SKILL.md` dosyalarını tarar ve yükler.
    ///
    /// Tarama `sort_by_file_name` ile deterministiktir; registry'e girmeyen
    /// her şey `LoadReport.skipped` içinde yol sırasına göre listelenir.
    /// Bu çağrıdan sonra `list()` sırası değişmez: byte-stable index.
    pub fn load_dir(&mut self, root: &Path) -> Result<LoadReport, SkillError> {
        let mut report = LoadReport::default();
        let walker = WalkDir::new(root).sort_by_file_name();
        for entry in walker {
            let entry = entry.map_err(walkdir_to_error)?;
            if !entry.file_type().is_file() || entry.file_name() != SKILL_FILE {
                continue;
            }
            let path = entry.into_path();
            let layout = skill_layout(root, &path);
            let Some((skill_dir_name, category)) = layout else {
                report.skipped.push(SkillLoadIssue {
                    path: path.clone(),
                    error: SkillError::Parse {
                        detail: "beklenmeyen yerleşim: SKILL.md, <root>/[<kategori>/]<skill>/ düzeninde değil".to_owned(),
                    },
                });
                continue;
            };

            let content = fs::read_to_string(&path)?;
            let parsed = match parse_skill_file(&content) {
                Ok(parsed) => parsed,
                Err(error) => {
                    report.skipped.push(SkillLoadIssue {
                        path: path.clone(),
                        error,
                    });
                    continue;
                }
            };

            // Doc §3.3: name biçimi + dizin eşleşmesi.
            if parsed.manifest.name.as_str() != skill_dir_name {
                report.skipped.push(SkillLoadIssue {
                    path: path.clone(),
                    error: SkillError::Validation {
                        detail: format!(
                            "dizin adı '{skill_dir_name}' ile manifest.name '{}' uyuşmuyor",
                            parsed.manifest.name
                        ),
                    },
                });
                continue;
            }
            let name = parsed.manifest.name.clone();
            if self.skills.contains_key(&name) {
                report.skipped.push(SkillLoadIssue {
                    path: path.clone(),
                    error: SkillError::Validation {
                        detail: format!("aynı isimli skill zaten yüklü: {name}"),
                    },
                });
                continue;
            }

            self.skills.insert(
                name,
                LoadedSkill {
                    manifest: parsed.manifest,
                    category,
                    source: path,
                    body: parsed.body,
                },
            );
            report.loaded += 1;
        }
        Ok(report)
    }

    /// Ada göre yüklenmiş skill.
    pub fn get(&self, name: impl AsRef<str>) -> Option<&LoadedSkill> {
        self.skills.get(name.as_ref())
    }

    /// Index satırları; ad sırasına göre byte-stable (`BTreeMap` iterasyonu).
    pub fn list(&self) -> Vec<SkillIndexEntry> {
        self.skills
            .values()
            .map(|skill| SkillIndexEntry {
                name: skill.manifest.name.clone(),
                description: skill.manifest.description.clone(),
                category: skill.category.clone(),
            })
            .collect()
    }

    /// Yüklenmiş skill sayısı.
    pub fn len(&self) -> usize {
        self.skills.len()
    }

    /// Registry boş mu?
    pub fn is_empty(&self) -> bool {
        self.skills.is_empty()
    }
}

/// Yerleşimi çözümler: `(skill_dizin_adı, kategori)`.
///
/// - `<root>/<skill>/SKILL.md` → `(skill, None)`
/// - `<root>/<kategori>/<skill>/SKILL.md` → `(skill, Some(kategori))`
/// - diğer derinlikler → `None` (sorun olarak raporlanır)
fn skill_layout<'a>(root: &Path, skill_file: &'a Path) -> Option<(&'a str, Option<String>)> {
    let rel = skill_file.strip_prefix(root).ok()?;
    let mut components = rel.components();
    let file_name = components.next_back()?;
    if file_name.as_os_str() != SKILL_FILE {
        return None;
    }
    let skill_dir = components.next_back()?.as_os_str().to_str()?;
    let category = match components.next_back() {
        None => None,
        Some(category) if components.next_back().is_none() => {
            Some(category.as_os_str().to_str()?.to_owned())
        }
        Some(_) => return None,
    };
    Some((skill_dir, category))
}

/// `walkdir::Error` → [`SkillError::Io`].
fn walkdir_to_error(error: walkdir::Error) -> SkillError {
    let detail = error.to_string();
    match error.into_io_error() {
        Some(source) => SkillError::Io { source },
        None => SkillError::Io {
            source: io::Error::other(detail),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::SkillError;

    fn strs(names: &[SkillIndexEntry]) -> Vec<&str> {
        names.iter().map(|e| e.name.as_str()).collect()
    }

    /// `<root>/<kategori>/<skill>/SKILL.md` yazar.
    fn put_skill(
        root: &Path,
        category: Option<&str>,
        name: &str,
        content: &str,
    ) -> anyhow::Result<()> {
        let dir = match category {
            Some(category) => root.join(category).join(name),
            None => root.join(name),
        };
        fs::create_dir_all(&dir)?;
        fs::write(dir.join(SKILL_FILE), content)?;
        Ok(())
    }

    fn skill_md(name: &str, description: &str) -> String {
        format!(
            "---\nname: {name}\ndescription: \"{description}\"\nversion: 1.0.0\nauthor: Hermes Agent\nlicense: MIT\nmetadata:\n  hermes:\n    tags: [demo]\n---\n\n# {name} Skill\n\nGövde.\n"
        )
    }

    #[test]
    fn yukleme_ve_deterministik_sira() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        put_skill(
            root,
            Some("software-development"),
            "zeta",
            &skill_md("zeta", "Z skill'i: sırada en sonra."),
        )?;
        put_skill(
            root,
            Some("software-development"),
            "za",
            &skill_md("za", "Za skill'i: byte sıra testi."),
        )?;
        put_skill(
            root,
            Some("research"),
            "a1",
            &skill_md("a1", "A1 skill'i: byte sıra testi."),
        )?;
        put_skill(
            root,
            Some("research"),
            "aa",
            &skill_md("aa", "Aa skill'i: byte sıra testi."),
        )?;
        put_skill(
            root,
            None,
            "flat-skill",
            &skill_md("flat-skill", "Kökte duran skill."),
        )?;
        // Karıştırıcı dosyalar: yalnız SKILL.md taranır.
        fs::write(
            root.join("research").join("DESCRIPTION.md"),
            "kategori düzeyi dosya",
        )?;
        fs::write(root.join("research").join("notes.txt"), "dikkat etme")?;

        let mut registry = SkillRegistry::new();
        let report = registry.load_dir(root)?;
        assert_eq!(report.loaded, 5);
        assert!(report.skipped.is_empty(), "{:?}", report.skipped);

        let list = registry.list();
        // Byte sırası: '1' (0x31) < 'a' (0x61) → a1, aa, flat-skill, za, zeta.
        assert_eq!(strs(&list), vec!["a1", "aa", "flat-skill", "za", "zeta"]);
        assert_eq!(list[0].category.as_deref(), Some("research"));
        assert_eq!(list[2].category, None);
        assert_eq!(list[4].category.as_deref(), Some("software-development"));

        // İkinci registry, aynı ağaç → birebir aynı sıra (byte-stability).
        let mut registry2 = SkillRegistry::new();
        registry2.load_dir(root)?;
        assert_eq!(registry2.list(), list);
        Ok(())
    }

    #[test]
    fn gecersiz_skill_atlanir_ve_raporlanir() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        put_skill(
            root,
            Some("cat"),
            "iyi-skill",
            &skill_md("iyi-skill", "İyi skill: yüklenir."),
        )?;
        // kötü isim
        put_skill(
            root,
            Some("cat"),
            "Kötü_Ad",
            &skill_md("Kötü_Ad", "Kötü isim skill'i."),
        )?;
        // 61 karakter description
        let long: String = "x".repeat(61);
        put_skill(
            root,
            Some("cat"),
            "uzun-tanim",
            &skill_md("uzun-tanim", &long),
        )?;
        // bozuk YAML
        put_skill(root, Some("cat"), "bozuk-yaml", "---\nname: [bozuk\n---\n")?;
        // dizin/name uyuşmazlığı
        put_skill(
            root,
            Some("cat"),
            "baska-ad",
            &skill_md("gercek-ad", "Dizin uyuşmazlığı."),
        )?;
        // frontmatter yok
        put_skill(root, Some("cat"), "frontmatter-yok", "# Sadece gövde\n")?;

        let mut registry = SkillRegistry::new();
        let report = registry.load_dir(root)?;
        assert_eq!(report.loaded, 1);
        assert_eq!(registry.len(), 1);
        assert_eq!(report.skipped.len(), 5, "{:?}", report.skipped);

        let kinds: Vec<String> = report
            .skipped
            .iter()
            .map(|issue| issue.error.to_string())
            .collect();
        assert!(kinds.iter().any(|k| k.contains("doğrulama")), "{kinds:?}");
        assert!(kinds.iter().any(|k| k.contains("ayrıştırma")), "{kinds:?}");
        assert!(
            report
                .skipped
                .iter()
                .any(|issue| matches!(&issue.error, SkillError::Validation { .. })),
            "dizin uyuşmazlığı Validation olmalı"
        );
        Ok(())
    }

    #[test]
    fn ayni_isim_iki_kategori_first_wins() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        put_skill(
            root,
            Some("b-kategori"),
            "cift",
            &skill_md("cift", "B kategorisindeki kopya."),
        )?;
        put_skill(
            root,
            Some("a-kategori"),
            "cift",
            &skill_md("cift", "A kategorisindeki kopya."),
        )?;

        let mut registry = SkillRegistry::new();
        let report = registry.load_dir(root)?;
        assert_eq!(report.loaded, 1);
        assert_eq!(report.skipped.len(), 1);
        // Sıralı taramada önce a-kategori gelir; first-wins deterministiktir.
        let loaded = registry
            .get("cift")
            .ok_or_else(|| anyhow::anyhow!("cift yüklenmeli"))?;
        assert_eq!(loaded.category.as_deref(), Some("a-kategori"));
        assert_eq!(loaded.manifest.description, "A kategorisindeki kopya.");
        Ok(())
    }

    #[test]
    fn derin_yerlesim_sorun_olarak_raporlanir() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let deep = root.join("cat").join("skill").join("references");
        fs::create_dir_all(&deep)?;
        fs::write(
            deep.join(SKILL_FILE),
            skill_md("skill", "Derin yerleşim skill'i."),
        )?;

        let mut registry = SkillRegistry::new();
        let report = registry.load_dir(root)?;
        assert_eq!(report.loaded, 0);
        assert_eq!(report.skipped.len(), 1);
        Ok(())
    }

    #[test]
    fn yok_dizin_io_hatasi() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut registry = SkillRegistry::new();
        let missing = dir.path().join("olmayan-alt-dizin");
        let err = registry
            .load_dir(&missing)
            .err()
            .ok_or_else(|| anyhow::anyhow!("IO hatası bekleniyordu"))?;
        assert!(matches!(err, SkillError::Io { .. }), "{err}");
        Ok(())
    }

    #[test]
    fn get_bulur_ve_none_doner() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        put_skill(
            dir.path(),
            Some("web"),
            "scrape",
            &skill_md("scrape", "Scrape skill'i: get testi."),
        )?;
        let mut registry = SkillRegistry::new();
        registry.load_dir(dir.path())?;

        let loaded = registry
            .get("scrape")
            .ok_or_else(|| anyhow::anyhow!("bulunmalı"))?;
        assert_eq!(loaded.manifest.name.as_str(), "scrape");
        assert_eq!(loaded.category.as_deref(), Some("web"));
        assert!(loaded.body.contains("# scrape Skill"));
        assert!(registry.get("yok-olan-skill").is_none());
        Ok(())
    }
}
