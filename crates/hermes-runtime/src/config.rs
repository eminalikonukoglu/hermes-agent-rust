//! `hermes.toml` tabanlı çalışma zamanı yapılandırması (PLAN §18: "Configuration:
//! TOML + environment"). `toml` crate'i crate-local bağlıdır; workspace tablosu
//! değiştirilmez.
//!
//! Varsayılan profil offline'dır: `base_url` yoksa mock provider devrededir —
//! Gün 7 demosu (`hermes run`) ağ erişimi olmadan çalışır.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Varsayılan model kimliği: mock provider (offline demo).
pub const DEFAULT_MODEL: &str = "mock";

/// Varsayılan maksimum model çağrısı sayısı (iteration limiti).
pub const DEFAULT_MAX_ITERATIONS: u32 = 8;

/// Varsayılan checkpoint dizini (çalışma dizinine göre).
pub const DEFAULT_CHECKPOINT_DIR: &str = ".hermes/checkpoints";

/// Onay (approval) modu: [`crate::tool_runtime::RuntimeToolRuntime`]'ın
/// kullandığı onay sink'inin seçimi.
///
/// - [`ApprovalMode::Auto`]: her onay isteği otomatik onaylanır; **yüksek
///   riskli** (High/Critical) çağrılarda operatöre stderr uyarısı basılır.
/// - [`ApprovalMode::Deny`]: tüm onay istekleri reddedilir (güvenli mod).
///
/// Çözümleme sırası [`resolve_approval_mode`] içindedir: CLI bayrağı > env
/// (`HERMES_APPROVAL_MODE`) > config dosyası > `Auto`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalMode {
    /// Otomatik onay modu (yüksek riskli çağrılarda uyarı basılır).
    #[default]
    Auto,
    /// Güvenli mod: onay isteklerinin tamamı reddedilir.
    Deny,
}

/// [`ApprovalMode`] ayrıştırma hatası (CLI bayrağı/env metni geçersiz).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalModeParseError(String);

impl std::fmt::Display for ApprovalModeParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "geçersiz onay modu '{}': auto|deny bekleniyor", self.0)
    }
}

impl std::error::Error for ApprovalModeParseError {}

impl std::str::FromStr for ApprovalMode {
    type Err = ApprovalModeParseError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "deny" => Ok(Self::Deny),
            other => Err(ApprovalModeParseError(other.to_owned())),
        }
    }
}

/// [`RuntimeConfig::tools`] ile seçilebilen tool setleri; `build_tool_runtime`
/// bu setleri registry'ye kaydeder (bkz. [`crate::runtime`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolSet {
    /// Dosya sistemi tool'ları (`hermes-tool-filesystem`; workspace izin kökü).
    Filesystem,
    /// `shell` tool'u (`hermes-tool-terminal` `NativeBackend`).
    Terminal,
    /// Web tool'ları (`hermes-tool-web`; egress varsayılanı kapalıdır).
    Web,
    /// `execute_code` (`hermes-tool-code`; terminal backend'ini paylaşır).
    Code,
    /// CDP browser tool'ları (`hermes-tool-browser`; loopback keşif portu).
    Browser,
}

impl ToolSet {
    /// Set adı (CLI/config metin gösterimi).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Filesystem => "filesystem",
            Self::Terminal => "terminal",
            Self::Web => "web",
            Self::Code => "code",
            Self::Browser => "browser",
        }
    }
}

/// Geçerli tool set adları (hata mesajlarında listelenir).
pub const TOOL_SET_NAMES: &str = "filesystem,terminal,web,code,browser";

/// Virgülle ayrılmış tool set belirtimini çözer.
///
/// `None` veya boş belirtim ⇒ yalnız [`ToolSet::Filesystem`] (mevcut
/// davranış korunur). Tekrarlar giderilir (ilk geçiş sırası korunur);
/// bilinmeyen ad hata verir (fail-closed).
///
/// # Hatalar
/// Belirtim bilinmeyen bir set adı içeriyorsa.
pub fn parse_tool_sets(spec: Option<&str>) -> anyhow::Result<Vec<ToolSet>> {
    let Some(spec) = spec.map(str::trim).filter(|spec| !spec.is_empty()) else {
        return Ok(vec![ToolSet::Filesystem]);
    };
    let mut sets: Vec<ToolSet> = Vec::new();
    for token in spec.split(',') {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        let set = match token.to_ascii_lowercase().as_str() {
            "filesystem" => ToolSet::Filesystem,
            "terminal" => ToolSet::Terminal,
            "web" => ToolSet::Web,
            "code" => ToolSet::Code,
            "browser" => ToolSet::Browser,
            other => {
                anyhow::bail!("bilinmeyen tool seti '{other}'; geçerli adlar: {TOOL_SET_NAMES}")
            }
        };
        if !sets.contains(&set) {
            sets.push(set);
        }
    }
    if sets.is_empty() {
        return Ok(vec![ToolSet::Filesystem]);
    }
    Ok(sets)
}

/// Onay modunu `CLI bayrağı > env > config` önceliğiyle çözer.
///
/// `env_override`: `HERMES_APPROVAL_MODE` değeridir (CLI tarafı
/// `std::env::var` ile besler; bu fonksiyon saf kalır ve env'i kendisi
/// okumaz). Geçersiz/boş olmayan env değeri açıkça hata verir — sessizce
/// `Auto`'ya düşüş yoktur.
///
/// # Hatalar
/// Env değeri `auto|deny` dışındaysa.
pub fn resolve_approval_mode(
    explicit: Option<ApprovalMode>,
    env_override: Option<&str>,
    fallback: ApprovalMode,
) -> anyhow::Result<ApprovalMode> {
    if let Some(mode) = explicit {
        return Ok(mode);
    }
    if let Some(value) = env_override
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return value
            .parse::<ApprovalMode>()
            .map_err(|err| anyhow::anyhow!("HERMES_APPROVAL_MODE: {err}"));
    }
    Ok(fallback)
}

/// `[provider]` TOML tablosu: profil tabanlı provider seçimi
/// (`provider.kind`).
///
/// `kind` bilinen bir profil adıysa (`anthropic`, `google`, `ollama`,
/// `openrouter`, `openai`) ilgili provider crate'inin gerçek transport'u
/// kurulur; alan yoksa veya kind bilinmiyorsa mevcut generic
/// OpenAI-uyumlu davranış korunur (`base_url` doluysa compatible
/// transport, değilse mock).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderSelection {
    /// Profil kimliği (`anthropic` | `google` | `ollama` | `openrouter` |
    /// `openai`); bilinmeyen değerler generic yola düşer.
    pub kind: String,
}

/// Çalışma zamanı yapılandırması.
///
/// TOML dosyasından yüklenir; eksik alanlar [`RuntimeConfig::default`] ile
/// doldurulur, bilinmeyen alanlar yoksayılır (ileriye dönük uyumluluk).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RuntimeConfig {
    /// Hedef model kimliği. `mock` + `base_url: None` ⇒ offline mock provider.
    pub model: String,
    /// OpenAI-uyumlu API kökü (örn. `http://localhost:11434/v1`). `None` ⇒ mock.
    pub base_url: Option<String>,
    /// API anahtarının okunacağı env değişkeni adı (örn. `OPENAI_API_KEY`);
    /// boş/eksikse Authorization başlığı yazılmaz (yerel uçlar).
    pub api_key_env: Option<String>,
    /// Tek turn'deki maksimum model çağrısı sayısı.
    pub max_iterations: u32,
    /// Tool registry'sini etkinleştir (filesystem tool'ları workspace kökünde).
    pub tools_enabled: bool,
    /// Tool'ların çalıştığı izin kökü (`tools_enabled` açıkken kullanılır).
    pub workspace_root: PathBuf,
    /// Checkpoint JSON dosyalarının yazılacağı dizin; `None` checkpoint'i kapatır.
    pub checkpoint_dir: Option<PathBuf>,
    /// System prompt override'ı; `None` ⇒ [`crate::context::DEFAULT_SYSTEM_PROMPT`].
    pub system_prompt: Option<String>,
    /// Tool set seçimi: virgülle ayrılmış adlar (örn. `"filesystem,terminal"`).
    /// `None` ⇒ `tools_enabled` açıkken yalnız filesystem (mevcut davranış).
    pub tools: Option<String>,
    /// Onay modu (onay sink seçimi); varsayılan [`ApprovalMode::Auto`].
    pub approval_mode: ApprovalMode,
    /// Provider profil seçimi (`[provider] kind = "..."`); `None` ⇒ generic.
    pub provider: Option<ProviderSelection>,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            model: DEFAULT_MODEL.to_owned(),
            base_url: None,
            api_key_env: None,
            max_iterations: DEFAULT_MAX_ITERATIONS,
            tools_enabled: false,
            workspace_root: PathBuf::from("."),
            checkpoint_dir: Some(PathBuf::from(DEFAULT_CHECKPOINT_DIR)),
            system_prompt: None,
            tools: None,
            approval_mode: ApprovalMode::default(),
            provider: None,
        }
    }
}

impl RuntimeConfig {
    /// `tools_enabled` açıkken kaydedilecek tool setleri.
    ///
    /// [`parse_tool_sets`] ile çözülür; `tools` verilmemişse yalnız
    /// [`ToolSet::Filesystem`] döner (mevcut davranış korunur).
    ///
    /// # Hatalar
    /// `tools` belirtimi bilinmeyen set adı içeriyorsa.
    pub fn tool_sets(&self) -> anyhow::Result<Vec<ToolSet>> {
        parse_tool_sets(self.tools.as_deref())
    }

    /// TOML dosyasından yükler; dosya yoksa/okunamazsa hata döner.
    ///
    /// # Hatalar
    /// Dosya okuma ve TOML ayrıştırma hataları yol bilgisiyle sarılır.
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path)
            .map_err(|err| anyhow::anyhow!("config okunamadı ({}): {err}", path.display()))?;
        let config: Self = toml::from_str(&text)
            .map_err(|err| anyhow::anyhow!("config ayrıştırılamadı ({}): {err}", path.display()))?;
        Ok(config)
    }

    /// TOML dosyasından yükler; dosya yoksa sessizce varsayılanı döner
    /// (CLI'ın ilk-run deneyimi: config olmadan da `hermes run` çalışır).
    ///
    /// # Hatalar
    /// Dosya var ama okunamıyor/ayrıştırılamıyorsa [`RuntimeConfig::load`] hataları.
    pub fn load_optional(path: &Path) -> anyhow::Result<Self> {
        if path.exists() {
            Self::load(path)
        } else {
            Ok(Self::default())
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn defaults_are_offline_safe() {
        let config = RuntimeConfig::default();
        assert_eq!(config.model, "mock");
        assert_eq!(config.base_url, None);
        assert_eq!(config.max_iterations, 8);
        assert!(
            !config.tools_enabled,
            "tool'lar varsayılan KAPALI (PLAN §14)"
        );
        assert!(config.checkpoint_dir.is_some());
        assert!(config.system_prompt.is_none());
    }

    #[test]
    fn toml_sample_parses_with_partial_fields() {
        let sample = r#"
# yorum satırları tolere edilir
model = "llama3.2"
base_url = "http://localhost:11434/v1"
max_iterations = 4
tools_enabled = true
"#;
        let config: RuntimeConfig = toml::from_str(sample).unwrap();
        assert_eq!(config.model, "llama3.2");
        assert_eq!(
            config.base_url.as_deref(),
            Some("http://localhost:11434/v1")
        );
        assert_eq!(config.max_iterations, 4);
        assert!(config.tools_enabled);
        // Verilmeyen alanlar varsayılanla dolar.
        assert_eq!(config.api_key_env, None);
        assert!(!config.workspace_root.as_os_str().is_empty());
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let config: RuntimeConfig =
            toml::from_str("model = \"mock\"\ngelecek_anahtar = 42\n").unwrap();
        assert_eq!(config.model, "mock");
    }

    #[test]
    fn load_missing_file_errors_load_optional_defaults() {
        let yok = Path::new("bu-dosya-yok-hermes.toml");
        assert!(RuntimeConfig::load(yok).is_err());
        assert_eq!(
            RuntimeConfig::load_optional(yok).unwrap(),
            RuntimeConfig::default()
        );
    }

    #[test]
    fn load_reads_real_file() {
        let dir = std::env::temp_dir().join(format!(
            "hermes-cfg-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hermes.toml");
        std::fs::write(&path, "model = \"qwen2.5\"\nmax_iterations = 2\n").unwrap();

        let config = RuntimeConfig::load(&path).unwrap();
        assert_eq!(config.model, "qwen2.5");
        assert_eq!(config.max_iterations, 2);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn approval_mode_parses_and_serializes_lowercase() {
        assert_eq!("auto".parse::<ApprovalMode>().unwrap(), ApprovalMode::Auto);
        assert_eq!("DENY".parse::<ApprovalMode>().unwrap(), ApprovalMode::Deny);
        assert!("yanlis".parse::<ApprovalMode>().is_err());

        let config: RuntimeConfig = toml::from_str("approval_mode = \"deny\"\n").unwrap();
        assert_eq!(config.approval_mode, ApprovalMode::Deny);

        // Verilmeyen alan varsayılan Auto'dur.
        let default: RuntimeConfig = toml::from_str("model = \"mock\"\n").unwrap();
        assert_eq!(default.approval_mode, ApprovalMode::Auto);
    }

    #[test]
    fn approval_resolution_prefers_cli_then_env_then_config() {
        use ApprovalMode::{Auto, Deny};

        // 1) CLI bayrağı en güçlüsüdür.
        assert_eq!(
            resolve_approval_mode(Some(Deny), Some("auto"), Auto).unwrap(),
            Deny
        );
        // 2) Bayrak yoksa env devreye girer.
        assert_eq!(
            resolve_approval_mode(None, Some("deny"), Auto).unwrap(),
            Deny
        );
        // 3) Env boşsa config değeri (fallback) kullanılır.
        assert_eq!(resolve_approval_mode(None, Some("  "), Deny).unwrap(), Deny);
        assert_eq!(resolve_approval_mode(None, None, Auto).unwrap(), Auto);
        // 4) Geçersiz env değeri sessiz Auto'ya düşmez.
        assert!(resolve_approval_mode(None, Some("yanlis"), Auto).is_err());
    }

    #[test]
    fn tool_set_parse_defaults_and_dedupes() {
        // Boş/None ⇒ filesystem (mevcut davranış korunur).
        assert_eq!(parse_tool_sets(None).unwrap(), vec![ToolSet::Filesystem]);
        assert_eq!(
            parse_tool_sets(Some("  ")).unwrap(),
            vec![ToolSet::Filesystem]
        );
        // Çoklu seçim + tekrar giderimi (sıra korunur).
        assert_eq!(
            parse_tool_sets(Some("terminal,web,terminal")).unwrap(),
            vec![ToolSet::Terminal, ToolSet::Web]
        );
        // Boşluk toleransı.
        assert_eq!(
            parse_tool_sets(Some(" code , browser ")).unwrap(),
            vec![ToolSet::Code, ToolSet::Browser]
        );
        // Bilinmeyen ad fail-closed hata verir.
        let err = parse_tool_sets(Some("filesystem,yasak")).unwrap_err();
        assert!(err.to_string().contains("yasak"));
        assert!(err.to_string().contains(TOOL_SET_NAMES));
    }

    #[test]
    fn tool_sets_field_reads_comma_separated_toml() {
        let config: RuntimeConfig =
            toml::from_str("tools_enabled = true\ntools = \"filesystem,terminal\"\n").unwrap();
        assert_eq!(
            config.tool_sets().unwrap(),
            vec![ToolSet::Filesystem, ToolSet::Terminal]
        );

        let default = RuntimeConfig::default();
        assert_eq!(default.tools, None);
        assert_eq!(default.tool_sets().unwrap(), vec![ToolSet::Filesystem]);
    }

    #[test]
    fn provider_kind_table_parses_and_defaults_to_none() {
        let config: RuntimeConfig = toml::from_str("[provider]\nkind = \"anthropic\"\n").unwrap();
        assert_eq!(
            config.provider,
            Some(ProviderSelection {
                kind: "anthropic".to_owned()
            })
        );

        let default = RuntimeConfig::default();
        assert_eq!(default.provider, None);
    }
}
