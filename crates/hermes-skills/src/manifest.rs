//! Skill manifest türleri ve HARDLINE doğrulama kuralları.
//!
//! `SkillManifest`, agentskills.io standart alanlarını (`name`, `description`,
//! `license`) ve Hermes uzantı alanlarını tek yapıda taşır. Uzantı alanları
//! (`tags`, `category`, `related_skills`, `config`) `HermesExt` içinde yaşar ve
//! `#[serde(flatten)]` ile üst düzeye serilir: hem base-hermes'in top-level
//! ayna alanları hem de `metadata.hermes.*` ad alanı (frontmatter
//! normalizasyonu ile) aynı yapıdan okunur.
//!
//! HARDLINE kurallar (base-hermes `tests/skills/test_authoring_standards.py`
//! paritesi, uyarı değil hata):
//!
//! 1. `name` — `^[a-z0-9][a-z0-9-]*$`, ≤ 64 karakter (agentskills.io).
//! 2. `description` — 1..=60 karakter (`SKILL_PROMPT_DESC_LIMIT` paritesi).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::SkillError;

/// Skill adı uzunluk sınırı (agentskills.io: ≤ 64).
pub const NAME_MAX_LEN: usize = 64;

/// `description` görüntüleme sınırı; HARDLINE olarak doğrulanır
/// (base-hermes `SKILL_PROMPT_DESC_LIMIT` paritesi).
pub const DESC_MAX_LEN: usize = 60;

/// Doğrulanmış skill adı: `^[a-z0-9][a-z0-9-]*$` ve ≤ [`NAME_MAX_LEN`].
///
/// Serde üzerinden çözülürken de kural uygulanır; geçersiz ad
/// [`SkillError::Validation`] üretir.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SkillName(String);

impl SkillName {
    /// Ham adı kurala göre doğrulayıp sarar.
    pub fn new(raw: impl AsRef<str>) -> Result<Self, SkillError> {
        let raw = raw.as_ref();
        validate_name(raw)?;
        Ok(Self(raw.to_owned()))
    }

    /// Doğrulanmış adın metni.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SkillName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for SkillName {
    type Err = SkillError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

impl AsRef<str> for SkillName {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl std::borrow::Borrow<str> for SkillName {
    fn borrow(&self) -> &str {
        &self.0
    }
}

impl Serialize for SkillName {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for SkillName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::new(raw).map_err(serde::de::Error::custom)
    }
}

/// `^[a-z0-9][a-z0-9-]*$` + uzunluk kuralı; uyarı değil, [`SkillError::Validation`].
fn validate_name(raw: &str) -> Result<(), SkillError> {
    let invalid = |why: String| SkillError::Validation {
        detail: format!(
            "geçersiz skill adı '{raw}': {why} (kural: ^[a-z0-9][a-z0-9-]*$, ≤ {NAME_MAX_LEN} karakter)"
        ),
    };
    if raw.is_empty() {
        return Err(invalid("ad boş".to_owned()));
    }
    let char_count = raw.chars().count();
    if char_count > NAME_MAX_LEN {
        return Err(invalid(format!(
            "{char_count} karakter, sınır {NAME_MAX_LEN}"
        )));
    }
    let mut chars = raw.chars();
    let first = chars.next().ok_or_else(|| invalid("ad boş".to_owned()))?;
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(invalid("ilk karakter [a-z0-9] olmalı".to_owned()));
    }
    for ch in chars {
        if !(ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-') {
            return Err(invalid("karakterler [a-z0-9-] olmalı".to_owned()));
        }
    }
    Ok(())
}

/// agentskills.io standart alanları + Hermes uzantı bloğu (`HermesExt`).
///
/// Serde anahtarı doğrudan üst düzeydir; `metadata.hermes.*` ad alanının
/// çözümlenmesi ayrıştırma katmanındadır (bkz. `frontmatter`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillManifest {
    /// Doğrulanmış skill adı (dizin adıyla eşleşmesi registry'de denetlenir).
    pub name: SkillName,
    /// Tek cümlelik açıklama; ≤ [`DESC_MAX_LEN`] (HARDLINE).
    pub description: String,
    /// Semver sürüm; registry sürüm anahtarı.
    pub version: semver::Version,
    /// İnsan yazar ("önce insan" kuralı); opsiyonel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// Lisans kimliği (SPDX kısa adı beklenir).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    /// `metadata.hermes.*` karşılığı Hermes uzantı alanları.
    #[serde(flatten)]
    pub hermes_ext: HermesExt,
}

/// Hermes uzantı ad alanı: `metadata.hermes.{tags, category, related_skills, config}`.
///
/// `#[serde(flatten)]` sayesinde YAML'da üst düzey anahtarlarla birebir eşleşir
/// (Extended yazım); base-hermes biçimindeki `metadata.hermes.*` blokları
/// ayrıştırma katmanı tarafından buraya normalize edilir.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HermesExt {
    /// Serbest biçimli etiketler; index üretiminde kullanılır.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// Kategori; registry'de dizin adı, manifest'te opsiyonel ayna alanıdır.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Bağlantılı skill adları (doğrulama tavsiyesi; HARDLINE değildir).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub related_skills: Vec<String>,
    /// `skills.config.<key>` enjeksiyon şeması; JSON olarak taşınır.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<serde_json::Value>,
}

impl SkillManifest {
    /// Üst düzey `tags` erişimi (base-hermes paritesi; `hermes_ext.tags` aynası).
    pub fn tags(&self) -> &[String] {
        &self.hermes_ext.tags
    }

    /// Üst düzey `category` erişimi (`hermes_ext.category` aynası).
    pub fn category(&self) -> Option<&str> {
        self.hermes_ext.category.as_deref()
    }

    /// HARDLINE doğrulama: isim kuralı + `description` 1..=60 karakter.
    ///
    /// Ayrıştırıcı her manifest için bunu çalıştırır; registry'e giren hiçbir
    /// kayıt kural dışı kalamaz.
    pub fn validate(&self) -> Result<(), SkillError> {
        // Newtype zaten doğrular; buradaki tekrar savunma katmanıdır.
        SkillName::new(self.name.as_str())?;
        let len = self.description.chars().count();
        if len == 0 || len > DESC_MAX_LEN {
            return Err(SkillError::Validation {
                detail: format!(
                    "skill {}: description {len} karakter; 1..={DESC_MAX_LEN} olmalı",
                    self.name
                ),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strs(tags: &[String]) -> Vec<&str> {
        tags.iter().map(String::as_str).collect()
    }

    fn expect_err<T>(result: Result<T, SkillError>) -> anyhow::Result<SkillError> {
        match result {
            Ok(_) => anyhow::bail!("hata bekleniyordu"),
            Err(err) => Ok(err),
        }
    }

    fn manifest(name: &str, description: &str) -> anyhow::Result<SkillManifest> {
        Ok(SkillManifest {
            name: SkillName::new(name)?,
            description: description.to_owned(),
            version: semver::Version::new(1, 0, 0),
            author: Some("Hermes Agent".to_owned()),
            license: Some("MIT".to_owned()),
            hermes_ext: HermesExt {
                tags: vec!["test".to_owned()],
                category: Some("test".to_owned()),
                related_skills: Vec::new(),
                config: None,
            },
        })
    }

    #[test]
    fn gecerli_manifest_dogrulanir() -> anyhow::Result<()> {
        let m = manifest("demo-skill", "Demo skill'i: kurulumu doğrular.")?;
        m.validate()?;
        assert_eq!(strs(m.tags()), vec!["test"]);
        assert_eq!(m.category(), Some("test"));
        Ok(())
    }

    #[test]
    fn isim_kurali_ihlalleri_validation_uretir() -> anyhow::Result<()> {
        let uzun_ad = format!("long-{}", "a".repeat(NAME_MAX_LEN));
        for bad in [
            "",
            "Buyuk-Harf",
            "-basinda-tire",
            "bosluklu ad",
            "nokta.ad",
            "alt_cizgi",
            uzun_ad.as_str(),
        ] {
            let err = expect_err(SkillName::new(bad))?;
            assert!(
                matches!(err, SkillError::Validation { .. }),
                "{bad} Validation bekleniyordu: {err}"
            );
        }
        Ok(())
    }

    #[test]
    fn isim_kurali_kabuller() -> anyhow::Result<()> {
        for good in ["a", "9", "pdf-invoice-splitter", "a1-b2-c3"] {
            SkillName::new(good)?;
        }
        assert_eq!(SkillName::new("pdf")?.as_str(), "pdf");
        Ok(())
    }

    #[test]
    fn aciklama_61_karakter_red_60_kabul() -> anyhow::Result<()> {
        let ok_desc: String = "x".repeat(DESC_MAX_LEN);
        let bad_desc: String = "x".repeat(DESC_MAX_LEN + 1);
        manifest("demo-skill", &ok_desc)?.validate()?;
        let err = expect_err(manifest("demo-skill", &bad_desc)?.validate())?;
        assert!(matches!(err, SkillError::Validation { .. }), "{err}");
        Ok(())
    }

    #[test]
    fn bos_aciklama_red() -> anyhow::Result<()> {
        let err = expect_err(manifest("demo-skill", "")?.validate())?;
        assert!(matches!(err, SkillError::Validation { .. }), "{err}");
        Ok(())
    }

    #[test]
    fn skill_name_serde_string() -> anyhow::Result<()> {
        let name = SkillName::new("round-trip")?;
        let json = serde_json::to_string(&name)?;
        assert_eq!(json, "\"round-trip\"");
        let back: SkillName = serde_json::from_str(&json)?;
        assert_eq!(back, name);
        assert!(serde_json::from_str::<SkillName>("\"Kötü Ad\"").is_err());
        Ok(())
    }
}
