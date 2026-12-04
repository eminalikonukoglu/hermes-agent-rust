//! Plugin manifest'i: PLAN §12 şemasıyla birebir TOML sözleşmesi ve
//! doğrulama.
//!
//! Şema (PLAN §12 örneği):
//!
//! ```toml
//! [plugin]
//! name = "github-tools"
//! version = "1.0.0"
//! api_version = "1"
//! description = "GitHub integration"
//!
//! [permissions]
//! network = true
//! filesystem = false
//!
//! [tools]
//! enabled = ["search_repositories", "read_issue"]
//! ```
//!
//! Doğrulama kuralları: `name` 1-64 karakter `[A-Za-z0-9_-]`; `version`
//! semver `X.Y.Z` (opsiyonel `-ön-sürüm` / `+yapı`); `api_version` ana
//! sürüm `1` desteklenir; `permissions` alanları `network`/`filesystem`
//! dışına çıkamaz ve bool olmalıdır (serde `deny_unknown_fields`);
//! `tools.enabled` adları geçerli ve tekil olmalıdır.

use serde::{Deserialize, Serialize};

use crate::manifest_error::ManifestError;

/// Desteklenen plugin API ana sürümü (PLAN §12 örneğindeki `"1"`).
pub const SUPPORTED_API_MAJOR: &str = "1";

/// Plugin manifest'i (üyelik şeması PLAN §12 ile aynıdır).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginManifest {
    /// `[plugin]` tablosu: kimlik ve uyumluluk alanları.
    pub plugin: PluginMeta,
    /// `[permissions]` tablosu: gereksinim duyulan yetkiler.
    #[serde(default)]
    pub permissions: PluginPermissions,
    /// `[tools]` tablosu: bildirilen tool'lar.
    #[serde(default)]
    pub tools: PluginTools,
}

/// `[plugin]` tablosu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginMeta {
    /// Plugin adı (`hermes plugin install <name>` ile eşleşir).
    pub name: String,
    /// Plugin sürümü (semver `X.Y.Z`).
    pub version: String,
    /// Beklenen çekirdek plugin API sürümü (`"1"`).
    pub api_version: String,
    /// İnsan-okur açıklama (liste çıktısında görünür).
    #[serde(default)]
    pub description: String,
}

/// `[permissions]` tablosu: bilinçli olarak iki bool alan.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginPermissions {
    /// Plugin ağ çıkışı gerektiriyor mu?
    #[serde(default)]
    pub network: bool,
    /// Plugin dosya sistemi erişimi gerektiriyor mu?
    #[serde(default)]
    pub filesystem: bool,
}

/// `[tools]` tablosu.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginTools {
    /// Plugin'in sunduğu tool adları.
    #[serde(default)]
    pub enabled: Vec<String>,
}

impl PluginManifest {
    /// TOML metnini ayrıştırır ve doğrular.
    ///
    /// # Errors
    /// Söz dizimi/şema hataları ([`ManifestError::Parse`]) ve doğrulama
    /// ihlalleri.
    pub fn from_toml_str(text: &str) -> Result<Self, ManifestError> {
        let manifest: Self =
            toml::from_str(text).map_err(|err| ManifestError::Parse(err.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// JSON değerinden (uzak manifest akışı) ayrıştırır ve doğrular.
    ///
    /// # Errors
    /// Şema hataları ve doğrulama ihlalleri.
    pub fn from_json(value: &serde_json::Value) -> Result<Self, ManifestError> {
        let manifest: Self = serde_json::from_value(value.clone())
            .map_err(|err| ManifestError::Parse(err.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// TOML'a serileştirir (`install` akışının dosyaya yazdığı biçim).
    ///
    /// # Errors
    /// Serileştirme arızaları (pratikte bu şema ile oluşmaz).
    pub fn to_toml_string(&self) -> Result<String, ManifestError> {
        toml::to_string(self).map_err(|err| ManifestError::Parse(err.to_string()))
    }

    /// Tool manifest'te bildirilmiş mi?
    #[must_use]
    pub fn enables_tool(&self, name: &str) -> bool {
        self.tools.enabled.iter().any(|tool| tool == name)
    }

    /// Tam doğrulama (tüm alanlar + çapraz tutarlılık).
    ///
    /// # Errors
    /// Alan bazlı [`ManifestError`] varyantları.
    pub fn validate(&self) -> Result<(), ManifestError> {
        let meta = &self.plugin;
        if !valid_name(&meta.name) {
            return Err(ManifestError::InvalidName(meta.name.clone()));
        }
        if !valid_semver(&meta.version) {
            return Err(ManifestError::InvalidVersion {
                value: meta.version.clone(),
            });
        }
        if !supported_api_version(&meta.api_version) {
            return Err(ManifestError::UnsupportedApiVersion {
                value: meta.api_version.clone(),
                supported: SUPPORTED_API_MAJOR.to_owned(),
            });
        }
        let mut seen = std::collections::HashSet::new();
        for tool in &self.tools.enabled {
            if !valid_name(tool) {
                return Err(ManifestError::InvalidToolName { name: tool.clone() });
            }
            if !seen.insert(tool.clone()) {
                return Err(ManifestError::DuplicateTool { name: tool.clone() });
            }
        }
        Ok(())
    }
}

/// Ad/tool adı biçimi: 1-64 karakter, `[A-Za-z0-9_-]`.
#[must_use]
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Semver `X.Y.Z[-ön][+yapı]` denetimi (kendi impl — ek bağımlılık yok).
///
/// Kurallar: tam üç sayısal segment; boş segment yok; anlamsız önde sıfır
/// yok (`01` reddedilir); ön-sürüm/yapı eklerine izin verilir.
#[must_use]
pub fn valid_semver(version: &str) -> bool {
    let no_build = version.split('+').next().unwrap_or(version);
    let core = no_build.split('-').next().unwrap_or(no_build);
    let mut segments = 0usize;
    for part in core.split('.') {
        segments += 1;
        if part.is_empty() || part.len() > 19 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        if part.len() > 1 && part.starts_with('0') {
            return false;
        }
    }
    segments == 3
}

/// `api_version` destekleniyor mu? (`"1"`, `"1.0"`, `"1.x"` kabul;
/// boş/`"2…"` reddedilir.)
#[must_use]
pub fn supported_api_version(api_version: &str) -> bool {
    api_version
        .trim()
        .split('.')
        .next()
        .is_some_and(|major| major == SUPPORTED_API_MAJOR)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    const VALID_TOML: &str = r#"
[plugin]
name = "github-tools"
version = "1.0.0"
api_version = "1"
description = "GitHub integration"

[permissions]
network = true
filesystem = false

[tools]
enabled = ["search_repositories", "read_issue"]
"#;

    #[test]
    fn parses_plan_example() {
        let manifest = PluginManifest::from_toml_str(VALID_TOML).unwrap();
        assert_eq!(manifest.plugin.name, "github-tools");
        assert_eq!(manifest.plugin.version, "1.0.0");
        assert_eq!(manifest.plugin.api_version, "1");
        assert_eq!(manifest.plugin.description, "GitHub integration");
        assert!(manifest.permissions.network);
        assert!(!manifest.permissions.filesystem);
        assert_eq!(
            manifest.tools.enabled,
            ["search_repositories", "read_issue"]
        );
        assert!(manifest.enables_tool("read_issue"));
        assert!(!manifest.enables_tool("delete_repo"));
    }

    #[test]
    fn minimal_manifest_defaults_permissions_and_tools() {
        let manifest = PluginManifest::from_toml_str(
            "[plugin]\nname = \"minimal\"\nversion = \"0.1.0\"\napi_version = \"1\"\n",
        )
        .unwrap();
        assert!(!manifest.permissions.network);
        assert!(!manifest.permissions.filesystem);
        assert!(manifest.tools.enabled.is_empty());
    }

    #[test]
    fn syntax_error_is_a_parse_error() {
        let err = PluginManifest::from_toml_str("bu toml değil [[[").unwrap_err();
        assert!(matches!(err, ManifestError::Parse(_)));
    }

    #[test]
    fn missing_plugin_section_is_a_parse_error() {
        let err = PluginManifest::from_toml_str("[permissions]\nnetwork = true").unwrap_err();
        assert!(matches!(err, ManifestError::Parse(_)));
        assert!(err.to_string().contains("plugin"), "mesaj: {err}");
    }

    #[test]
    fn invalid_versions_are_rejected() {
        for version in [
            "1.0", "1", "abc", "1.0.0.0", "01.0.0", "", "-1.0.0", "v1.0.0",
        ] {
            let text =
                format!("[plugin]\nname = \"x\"\nversion = \"{version}\"\napi_version = \"1\"\n");
            let err = PluginManifest::from_toml_str(&text).unwrap_err();
            assert!(
                matches!(err, ManifestError::InvalidVersion { .. }),
                "sürüm '{version}' reddedilmeliydi, gelen: {err}"
            );
        }
        // Geçerli kenar durumlar: ön-sürüm ve yapı etiketi.
        assert!(valid_semver("1.2.3-beta.1+build.7"));
        assert!(valid_semver("0.0.1"));
    }

    #[test]
    fn unsupported_api_versions_are_rejected() {
        for api in ["2", "3.1", "", "one", "1x"] {
            let text =
                format!("[plugin]\nname = \"x\"\nversion = \"1.0.0\"\napi_version = \"{api}\"\n");
            let err = PluginManifest::from_toml_str(&text).unwrap_err();
            assert!(
                matches!(err, ManifestError::UnsupportedApiVersion { .. }),
                "api '{api}' reddedilmeliydi, gelen: {err}"
            );
        }
        assert!(supported_api_version("1"));
        assert!(supported_api_version("1.0"));
    }

    #[test]
    fn unknown_permission_field_is_rejected() {
        let err = PluginManifest::from_toml_str(
            "[plugin]\nname = \"x\"\nversion = \"1.0.0\"\napi_version = \"1\"\n[permissions]\nnetwork = true\nexec = true\n",
        )
        .unwrap_err();
        assert!(
            matches!(err, ManifestError::Parse(ref msg) if msg.contains("unknown field")),
            "hata: {err}"
        );
    }

    #[test]
    fn permission_wrong_type_is_rejected() {
        let err = PluginManifest::from_toml_str(
            "[plugin]\nname = \"x\"\nversion = \"1.0.0\"\napi_version = \"1\"\n[permissions]\nnetwork = \"evet\"\n",
        )
        .unwrap_err();
        assert!(matches!(err, ManifestError::Parse(_)), "hata: {err}");
    }

    #[test]
    fn invalid_names_and_duplicate_tools_are_rejected() {
        // Boşluklu plugin adı.
        let err = PluginManifest::from_toml_str(
            "[plugin]\nname = \"kötü ad\"\nversion = \"1.0.0\"\napi_version = \"1\"\n",
        )
        .unwrap_err();
        assert!(matches!(err, ManifestError::InvalidName(_)), "hata: {err}");

        // Boşluklu tool adı.
        let err = PluginManifest::from_toml_str(
            "[plugin]\nname = \"x\"\nversion = \"1.0.0\"\napi_version = \"1\"\n[tools]\nenabled = [\"kötü tool\"]\n",
        )
        .unwrap_err();
        assert!(
            matches!(err, ManifestError::InvalidToolName { .. }),
            "hata: {err}"
        );

        // Yinelenen tool.
        let err = PluginManifest::from_toml_str(
            "[plugin]\nname = \"x\"\nversion = \"1.0.0\"\napi_version = \"1\"\n[tools]\nenabled = [\"a\", \"a\"]\n",
        )
        .unwrap_err();
        assert!(
            matches!(err, ManifestError::DuplicateTool { .. }),
            "hata: {err}"
        );
    }

    #[test]
    fn json_round_trip_matches_toml_shape() {
        let manifest = PluginManifest::from_toml_str(VALID_TOML).unwrap();
        let json = serde_json::to_value(&manifest).unwrap();
        let back = PluginManifest::from_json(&json).unwrap();
        assert_eq!(back, manifest);

        // Eksik [plugin] JSON'da da reddedilir.
        let bad = serde_json::json!({ "permissions": { "network": true } });
        assert!(PluginManifest::from_json(&bad).is_err());
    }

    #[test]
    fn toml_round_trip_preserves_fields() {
        let manifest = PluginManifest::from_toml_str(VALID_TOML).unwrap();
        let text = manifest.to_toml_string().unwrap();
        let back = PluginManifest::from_toml_str(&text).unwrap();
        assert_eq!(back, manifest);
    }

    #[test]
    fn helpers_have_clear_boundaries() {
        assert!(valid_name("github-tools_2"));
        assert!(!valid_name(""));
        assert!(!valid_name(&"a".repeat(65)));
        assert!(!valid_name("boşluk var"));
    }
}
