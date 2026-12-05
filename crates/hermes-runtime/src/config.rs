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
        }
    }
}

impl RuntimeConfig {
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
}
