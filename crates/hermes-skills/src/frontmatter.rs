//! SKILL.md ayrıştırıcı: `---` YAML frontmatter + Markdown gövde.
//!
//! İki uyumluluk katmanı (docs/08-skills-learning.md §3.1 "Extended mod"):
//!
//! - **base-hermes biçimi** — top-level `version`/`author`/`license` +
//!   `metadata.hermes.{tags, category, related_skills, config}`. Ayrıştırıcı
//!   bu bloğu normalizasyonda manifest'e taşır (yükleyicinin ayna davranışı).
//! - **Extended (düz) biçim** — `tags`/`category`/`related_skills`/`config`
//!   doğrudan üst düzeyde; `HermesExt` flatten'ı bunu doğal okur.
//!
//! Bilinmeyen alanlar (`platforms`, `dependencies` vb.) yoksayılır: mevcut bir
//! Hermes skill ağacı değiştirilmeden yüklenmelidir. Frontmatter yoksa veya
//! YAML bozuksa [`SkillError::Parse`]; HARDLINE kuralları ihlal edilirse
//! ([`crate::manifest::DESC_MAX_LEN`], isim kuralı) [`SkillError::Validation`].

use serde::Deserialize;

use crate::error::SkillError;
use crate::manifest::{HermesExt, SkillManifest, SkillName};

/// Ayrıştırılmış SKILL.md: doğrulanmış manifest + Markdown gövde.
///
/// Gövde, kapatıcı `---` satırından sonraki içeriktir; baştaki boş satırlar
/// atılır, geri kalanı olduğu gibi korunur.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedSkill {
    /// Doğrulanmış manifest (normalize edilmiş Hermes uzantılarıyla).
    pub manifest: SkillManifest,
    /// Gövde markdown (talimatlar).
    pub body: String,
}

/// Ham frontmatter: serde ara katmanı. Tüm alanlar opsiyonel; zorunluluk ve
/// öncelik kuralları [`build_manifest`] içinde uygulanır (Extended/Strict
/// ayrımı tek yerde toplanır).
#[derive(Debug, Default, Deserialize)]
struct RawFrontmatter {
    name: Option<String>,
    description: Option<String>,
    version: Option<String>,
    /// base-hermes gerçek ağacında `author` bazen liste olarak yazılır
    /// (`author: [A, B]`); ikisi de kabul edilir ve ", " ile birleştirilir.
    author: Option<RawAuthor>,
    license: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    category: Option<String>,
    #[serde(default)]
    related_skills: Vec<String>,
    config: Option<serde_json::Value>,
    /// base-hermes uzantı ad alanı: `metadata: { hermes: { ... } }`.
    metadata: Option<RawMetadata>,
}

/// `metadata:` bloğunun ara temsili.
#[derive(Debug, Default, Deserialize)]
struct RawMetadata {
    hermes: Option<RawHermesBlock>,
}

/// `author` alanının iki yazımı: tek string veya isim listesi.
#[derive(Debug, Default, Deserialize)]
#[serde(untagged)]
enum RawAuthor {
    /// Alan yok.
    #[default]
    None,
    /// `author: Hermes Agent`
    One(String),
    /// `author: [Ayşe, Hermes Agent]`
    Many(Vec<String>),
}

impl RawAuthor {
    /// Normalize edilmiş yazar metni; yoksa/boşsa `None`.
    fn into_opt(self) -> Option<String> {
        match self {
            Self::None => None,
            Self::One(author) if author.trim().is_empty() => None,
            Self::One(author) => Some(author),
            Self::Many(authors) if authors.is_empty() => None,
            Self::Many(authors) => Some(authors.join(", ")),
        }
    }
}

/// `metadata.hermes` bloğu: doc §3.2'deki Extended biçim (version/author burada
/// da yaşayabilir) ile base-hermes'in `tags`/`category`/`related_skills`/`config`
/// alanlarını taşır.
#[derive(Debug, Default, Deserialize)]
struct RawHermesBlock {
    version: Option<String>,
    author: Option<RawAuthor>,
    tags: Option<Vec<String>>,
    category: Option<String>,
    related_skills: Option<Vec<String>>,
    config: Option<serde_json::Value>,
}

/// SKILL.md içeriğini ayrıştırır: frontmatter → [`SkillManifest`] (doğrulamalı),
/// kalan kısım → gövde. Frontmatter yoksa [`SkillError::Parse`].
pub fn parse_skill_file(content: &str) -> Result<ParsedSkill, SkillError> {
    let (yaml, body) = split_frontmatter(content)?;
    if yaml.trim().is_empty() {
        return Err(SkillError::Parse {
            detail: "frontmatter boş: name/description/version yok".to_owned(),
        });
    }
    let raw: RawFrontmatter = serde_yaml::from_str(yaml).map_err(|e| SkillError::Parse {
        detail: format!("frontmatter YAML çözülemedi: {e}"),
    })?;
    let manifest = build_manifest(raw)?;
    Ok(ParsedSkill {
        manifest,
        body: body.to_owned(),
    })
}

/// Dosyayı sınırlayıcılara böler: `(yaml_bloğu, gövde)`.
///
/// Katı kural: dosya (BOM'dan sonra) `---` ile başlar; kapatıcı olarak ikinci
/// satır-başı `---` alınır. Satır sonları CRLF olsa da çalışır.
fn split_frontmatter(content: &str) -> Result<(&str, &str), SkillError> {
    let parse = |detail: &str| SkillError::Parse {
        detail: detail.to_owned(),
    };
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);

    let mut lines = content.split_inclusive('\n');
    let opening = lines
        .next()
        .ok_or_else(|| parse("boş dosya: frontmatter yok"))?;
    if opening.trim_end_matches(['\r', '\n']) != "---" {
        return Err(parse("frontmatter yok: dosya '---' ile başlamıyor"));
    }

    let yaml_start = opening.len();
    let mut yaml_end = opening.len();
    let mut body = "";
    let mut closed = false;
    for line in lines {
        let next_end = yaml_end + line.len();
        if line.trim_end_matches(['\r', '\n']) == "---" {
            body = &content[next_end..];
            closed = true;
            break;
        }
        yaml_end = next_end;
    }
    if !closed {
        return Err(parse(
            "frontmatter kapatıcısı yok: ikinci '---' satırı bulunamadı",
        ));
    }
    let body = body.trim_start_matches(['\r', '\n']);
    Ok((&content[yaml_start..yaml_end], body))
}

/// Ham frontmatter'ı [`SkillManifest`]'e normalize eder ve HARDLINE
/// doğrulamadan geçirir.
///
/// Öncelik kuralı (doc §3.1): `metadata.hermes.*` değeri varsa üst düzey
/// ayna alanı yerine o kullanılır (yükleyicinin ters çevirdiği yansıtma).
fn build_manifest(raw: RawFrontmatter) -> Result<SkillManifest, SkillError> {
    let missing = |field: &str| SkillError::Parse {
        detail: format!("zorunlu frontmatter alanı eksik: {field}"),
    };
    let hermes = raw.metadata.and_then(|m| m.hermes).unwrap_or_default();

    let name = SkillName::new(raw.name.ok_or_else(|| missing("name"))?)?;
    let description = raw.description.ok_or_else(|| missing("description"))?;
    let version_raw = hermes
        .version
        .or(raw.version)
        .ok_or_else(|| missing("version"))?;
    let version = semver::Version::parse(version_raw.trim()).map_err(|e| SkillError::Parse {
        detail: format!("version semver değil: '{version_raw}' ({e})"),
    })?;

    let manifest = SkillManifest {
        name,
        description,
        version,
        author: match hermes.author {
            Some(author) => author.into_opt(),
            None => raw.author.and_then(|author| author.into_opt()),
        },
        license: raw.license,
        hermes_ext: HermesExt {
            tags: hermes.tags.unwrap_or(raw.tags),
            category: hermes.category.or(raw.category),
            related_skills: hermes.related_skills.unwrap_or(raw.related_skills),
            config: hermes.config.or(raw.config),
        },
    };
    manifest.validate()?;
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::SkillError;

    /// base-hermes gerçek ağacından (skills/software-development/systematic-debugging)
    /// örneklenen frontmatter biçimi: top-level version/author/license/platforms
    /// + metadata.hermes.{tags, related_skills}.
    const REALISTIC: &str = "---\nname: systematic-debugging\ndescription: \"4-phase root cause debugging: understand bugs before fixing.\"\nversion: 1.1.0\nauthor: Hermes Agent (adapted from obra/superpowers)\nlicense: MIT\nplatforms: [linux, macos, windows]\nmetadata:\n  hermes:\n    tags: [debugging, troubleshooting, problem-solving, root-cause, investigation]\n    related_skills: [test-driven-development, subagent-driven-development]\n---\n\n# Systematic Debugging\n\n## Overview\n\nRandom fixes waste time.\n";

    fn parse(content: &str) -> anyhow::Result<ParsedSkill> {
        parse_skill_file(content).map_err(|e| anyhow::anyhow!("{e}"))
    }

    fn strs(tags: &[String]) -> Vec<&str> {
        tags.iter().map(String::as_str).collect()
    }

    fn expect_err<T>(result: Result<T, SkillError>) -> anyhow::Result<SkillError> {
        match result {
            Ok(_) => anyhow::bail!("hata bekleniyordu"),
            Err(err) => Ok(err),
        }
    }

    #[test]
    fn base_hermes_bicimi_okunur() -> anyhow::Result<()> {
        let parsed = parse(REALISTIC)?;
        let m = &parsed.manifest;
        assert_eq!(m.name.as_str(), "systematic-debugging");
        assert_eq!(m.version, semver::Version::new(1, 1, 0));
        assert_eq!(
            m.description,
            "4-phase root cause debugging: understand bugs before fixing."
        );
        assert_eq!(
            m.author.as_deref(),
            Some("Hermes Agent (adapted from obra/superpowers)")
        );
        assert_eq!(m.license.as_deref(), Some("MIT"));
        assert_eq!(
            strs(m.tags()),
            vec![
                "debugging",
                "troubleshooting",
                "problem-solving",
                "root-cause",
                "investigation"
            ]
        );
        assert_eq!(m.category(), None);
        assert_eq!(m.hermes_ext.related_skills.len(), 2);
        // platforms bilinmeyen alan olarak yoksayılır; gövde korunur.
        assert!(parsed.body.starts_with("# Systematic Debugging"));
        Ok(())
    }

    #[test]
    fn metadata_hermes_uzatilmis_bicim() -> anyhow::Result<()> {
        let content = "---\nname: pdf-invoice-splitter\ndescription: \"Split invoice PDFs per vendor and extract totals.\"\nmetadata:\n  hermes:\n    version: \"1.2.0\"\n    author: \"Ayşe Yılmaz (@ayse), Hermes Agent\"\n    category: productivity\n    tags: [pdf, invoice, finance]\n    related_skills: [pdf]\n    config:\n      output_dir:\n        prompt: \"Faturalar hangi klasöre yazılsın?\"\n        default: \"~/invoices\"\n---\n# Gövde\n";
        let parsed = parse(content)?;
        let m = &parsed.manifest;
        assert_eq!(m.version, semver::Version::new(1, 2, 0));
        assert_eq!(
            m.author.as_deref(),
            Some("Ayşe Yılmaz (@ayse), Hermes Agent")
        );
        assert_eq!(m.category(), Some("productivity"));
        assert_eq!(strs(m.tags()), vec!["pdf", "invoice", "finance"]);
        let config = m
            .hermes_ext
            .config
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("config bekleniyordu"))?;
        let default = config
            .get("output_dir")
            .and_then(|v| v.get("default"))
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("output_dir.default bekleniyordu"))?;
        assert_eq!(default, "~/invoices");
        Ok(())
    }

    #[test]
    fn hermes_blok_ust_duzeye_onceliklidir() -> anyhow::Result<()> {
        let content = "---\nname: demo\ndescription: \"Üst düzey etiketler ezilir.\"\nversion: 0.1.0\ntags: [top-level]\ncategory: web\nmetadata:\n  hermes:\n    tags: [hermes-block]\n    category: research\n---\n# Demo\n";
        let parsed = parse(content)?;
        assert_eq!(strs(parsed.manifest.tags()), vec!["hermes-block"]);
        assert_eq!(parsed.manifest.category(), Some("research"));
        Ok(())
    }

    #[test]
    fn frontmatter_yok_parse_hatasi() -> anyhow::Result<()> {
        let err = expect_err(parse_skill_file("# Sadece markdown\n"))?;
        assert!(matches!(err, SkillError::Parse { .. }), "{err}");
        Ok(())
    }

    #[test]
    fn kapatici_yok_parse_hatasi() -> anyhow::Result<()> {
        let content = "---\nname: demo\ndescription: \"Kapatıcı yok.\"\nversion: 1.0.0\n# Gövde\n";
        let err = expect_err(parse_skill_file(content))?;
        assert!(matches!(err, SkillError::Parse { .. }), "{err}");
        Ok(())
    }

    #[test]
    fn bozuk_yaml_parse_hatasi() -> anyhow::Result<()> {
        let content = "---\nname: [demo\ndescription: \"bozuk\"\n---\nGövde\n";
        let err = expect_err(parse_skill_file(content))?;
        assert!(matches!(err, SkillError::Parse { .. }), "{err}");
        Ok(())
    }

    #[test]
    fn name_eksik_parse_hatasi() -> anyhow::Result<()> {
        let content = "---\ndescription: \"Name alanı yok.\"\nversion: 1.0.0\n---\n";
        let err = expect_err(parse_skill_file(content))?;
        assert!(matches!(err, SkillError::Parse { .. }), "{err}");
        Ok(())
    }

    #[test]
    fn version_eksik_parse_hatasi() -> anyhow::Result<()> {
        let content = "---\nname: demo\ndescription: \"Version alanı yok.\"\n---\n";
        let err = expect_err(parse_skill_file(content))?;
        assert!(matches!(err, SkillError::Parse { .. }), "{err}");
        Ok(())
    }

    #[test]
    fn aciklama_61_karakter_validation_hatasi() -> anyhow::Result<()> {
        let long: String = "x".repeat(61);
        let content = format!("---\nname: demo\ndescription: \"{long}\"\nversion: 1.0.0\n---\n");
        let err = expect_err(parse_skill_file(&content))?;
        assert!(matches!(err, SkillError::Validation { .. }), "{err}");
        Ok(())
    }

    #[test]
    fn kotu_isim_validation_hatasi() -> anyhow::Result<()> {
        let content =
            "---\nname: Demo_Skill\ndescription: \"Kötü isim örneği.\"\nversion: 1.0.0\n---\n";
        let err = expect_err(parse_skill_file(content))?;
        assert!(matches!(err, SkillError::Validation { .. }), "{err}");
        Ok(())
    }

    #[test]
    fn author_liste_olarak_yazilabilir() -> anyhow::Result<()> {
        // base-hermes gerçek ağacında (optional-skills/creative/comfyui) author
        // bir YAML dizisi olabilir; yükleyici bunu ", " ile birleştirir.
        let content = "---\nname: demo\ndescription: \"Author liste yazımı.\"\nversion: 1.0.0\nauthor:\n  - Ayşe Yılmaz\n  - Hermes Agent\n---\n# Demo\n";
        let parsed = parse(content)?;
        assert_eq!(
            parsed.manifest.author.as_deref(),
            Some("Ayşe Yılmaz, Hermes Agent")
        );
        Ok(())
    }

    #[test]
    fn crlf_satir_sonlari_desteklenir() -> anyhow::Result<()> {
        let content = "---\r\nname: demo\r\ndescription: \"CRLF uyumu.\"\r\nversion: 1.0.0\r\n---\r\n# Gövde\r\n";
        let parsed = parse(content)?;
        assert_eq!(parsed.manifest.name.as_str(), "demo");
        assert_eq!(parsed.body, "# Gövde\r\n");
        Ok(())
    }

    #[test]
    fn manifest_round_trip() -> anyhow::Result<()> {
        let parsed = parse(REALISTIC)?;
        // HermesExt flatten sayesinde serialize çıktısı üst düzey anahtarlardır;
        // tekrar frontmatter'a sarılıp ayrıştırıldığında eşdeğer manifest üretilir.
        let yaml = serde_yaml::to_string(&parsed.manifest)?;
        let serialized = format!("---\n{yaml}---\n\nGövde\n");
        let reparsed = parse(&serialized)?;
        assert_eq!(reparsed.manifest, parsed.manifest);
        Ok(())
    }
}
