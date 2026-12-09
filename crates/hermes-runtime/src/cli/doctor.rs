//! `hermes doctor` — **tamamen çevrimdışı** ortam tanılama (Phase 5 N).
//!
//! Ağ erişimi YOKTUR: yalnız dosya sistemi + env okuması yapılır. Her kalem
//! insaflı bir sonuç üretir ([`Severity::Ok`]/[`Severity::Warn`]/[`Severity::Error`])
//! ve raporun **en kötü kalemi** exit kodunu belirler:
//!
//! - hiç HATA yok → 0 (uyarılar başarı sayılır),
//! - HATA var → kalemin taşıdığı sözleşme kodu (birden çoksa en büyüğü).
//!
//! Denetlenen kalemler: config bulunurluğu/şeması, model/base_url tutarlılığı,
//! `api_key_env` ADLI env'in tanımlılığı (uzak uçta zorunlu), checkpoint
//! dizini yazılabilirliği, `HERMES_APPROVAL_MODE`/`HERMES_CDP_PORT` env
//! geçerliliği ve toolchain/OS özeti. Çıktı deterministiktir (test
//! snapshot'ları için env erişimi enjekte edilir).

use std::path::{Path, PathBuf};

use crate::config::{ApprovalMode, RuntimeConfig};

/// Kalem sonucunun ciddiyeti.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// Sorun yok.
    Ok,
    /// Dikkat gerektirir ama çalışmayı engellemez (exit 0'a etki etmez).
    Warn,
    /// Çalışmayı etkileyen sorun (exit kodunu belirler).
    Error,
}

/// Tek tanılama kalemi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    /// Kısa kimlik (`surum`, `config`, `api_key_env`...).
    pub id: &'static str,
    /// Sonuç ciddiyeti.
    pub severity: Severity,
    /// Hata durumunda önerilen sözleşme exit kodu (0 = anlamsız).
    pub code: i32,
    /// Tek satırlık, deterministik mesaj.
    pub message: String,
}

impl Check {
    fn ok(id: &'static str, message: String) -> Self {
        Self {
            id,
            severity: Severity::Ok,
            code: 0,
            message,
        }
    }

    fn warn(id: &'static str, message: String) -> Self {
        Self {
            id,
            severity: Severity::Warn,
            code: 0,
            message,
        }
    }

    fn error(id: &'static str, code: i32, message: String) -> Self {
        Self {
            id,
            severity: Severity::Error,
            code,
            message,
        }
    }
}

/// Enjekte edilebilir env okuma imzası (`None` = tanımlı değil).
pub type EnvLookup = Box<dyn Fn(&str) -> Option<String> + 'static>;

/// Doctor girdisi: yollar + enjekte edilebilir env okuyucu + sürüm satırı.
///
/// Env okuyucunun enjekte edilebilir olması test determinizmini sağlar
/// (gerçek koşumda `std::env::var` sarmalanır).
pub struct DoctorInput {
    /// `--config` ile açıkça verilen config yolu (yoksa varsayılan aranır).
    pub config_path: Option<PathBuf>,
    /// Varsayılan config/checkpoint çözümlemesinin taban dizini.
    pub base_dir: PathBuf,
    /// Env okuyucu (`None` = env tanımlı değil; `Some("")` = tanımlı ama boş).
    pub env_lookup: EnvLookup,
    /// Sürüm/profil satırı ([`crate::cli::version::version_line`] çıktısı).
    pub version_info: String,
}

/// Doctor raporu: biçimlenmiş metin + önerilen exit kodu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorReport {
    /// İnsan-okur rapor (stdout'a basılır).
    pub text: String,
    /// En kötü kalem belirlediği exit kodu.
    pub exit_code: i32,
}

/// Tanılama koşar: tüm kalemler sırayla, ağ erişimi olmadan.
#[must_use]
pub fn run_doctor(input: DoctorInput) -> DoctorReport {
    let mut checks = Vec::new();

    // 1) Sürüm/toolchain/OS özeti (her zaman OK — bilgilendirici; çağıran
    //    `version_line + os_arch_line` bileşimini besler).
    checks.push(Check::ok("surum", input.version_info.clone()));

    // 2) Config: bulunurluk + şema.
    let config_result = check_config(&input);
    let config = match config_result {
        Ok((check, loaded)) => {
            checks.push(check);
            loaded
        }
        Err(check) => {
            checks.push(check);
            None
        }
    };

    // 3) Model/base_url tutarlılığı + api_key_env env denetimi.
    if let Some(config) = &config {
        checks.push(check_model(config));
        checks.push(check_base_url(config));
        checks.push(check_api_key_env(config, input.env_lookup.as_ref()));
    }

    // 4) Checkpoint dizini yazılabilirliği.
    if let Some(config) = &config {
        checks.push(check_checkpoint(config, &input.base_dir));
    }

    // 5) Ortam env değerlerinin geçerliliği (offline okuma).
    checks.push(check_approval_env(input.env_lookup.as_ref()));
    checks.push(check_cdp_port_env(input.env_lookup.as_ref()));

    DoctorReport {
        exit_code: worst_exit(&checks),
        text: render_report(&checks),
    }
}

/// Raporun en kötü kaleminin exit kodu: HATA yoksa 0; varsa en büyük kod.
#[must_use]
pub fn worst_exit(checks: &[Check]) -> i32 {
    checks
        .iter()
        .filter(|check| check.severity == Severity::Error)
        .map(|check| check.code)
        .max()
        .unwrap_or(0)
}

/// İnsan-okur rapor: her kalem `[OK]/[UYARI]/[HATA]` imiyle, sonda özet.
#[must_use]
pub fn render_report(checks: &[Check]) -> String {
    let mut text = String::from("hermes doctor — çevrimdışı ortam tanılama\n");
    for check in checks {
        let marker = match check.severity {
            Severity::Ok => "[OK]   ",
            Severity::Warn => "[UYARI]",
            Severity::Error => "[HATA] ",
        };
        text.push_str(&format!("{marker} {}: {}\n", check.id, check.message));
    }
    let ok = checks.iter().filter(|c| c.severity == Severity::Ok).count();
    let warn = checks
        .iter()
        .filter(|c| c.severity == Severity::Warn)
        .count();
    let err = checks
        .iter()
        .filter(|c| c.severity == Severity::Error)
        .count();
    text.push_str(&format!(
        "Özet: {ok} tamam, {warn} uyarı, {err} hata → exit kodu {}",
        worst_exit(checks)
    ));
    text
}

/// Config kalemini denetler: bulunurluk + yükleme/şema.
///
/// Dönüş: `(kalem, Some(config))` yükleme başarılıysa; `(kalem, None)`
/// hata/eksiklik durumunda (sonraki kalemler atlanır).
fn check_config(input: &DoctorInput) -> Result<(Check, Option<RuntimeConfig>), Check> {
    match &input.config_path {
        Some(path) => {
            if !path.exists() {
                return Err(Check::error(
                    "config",
                    crate::cli::EXIT_CONFIG,
                    format!(
                        "config dosyası bulunamadı: {} — örnek: hermes.toml.example, \
                         hızlı başlangıç: docs/quickstart.md",
                        path.display()
                    ),
                ));
            }
            match RuntimeConfig::load(path) {
                Ok(config) => {
                    let display = path.display().to_string();
                    Ok((
                        Check::ok(
                            "config",
                            format!("config yüklendi: {display} (model={})", config.model),
                        ),
                        Some(config),
                    ))
                }
                Err(err) => Err(Check::error(
                    "config",
                    crate::cli::EXIT_CONFIG,
                    format!("config ayrıştırılamadı ({}): {err}", path.display()),
                )),
            }
        }
        None => {
            let default_path = input.base_dir.join(crate::cli::DEFAULT_CONFIG_FILE);
            if default_path.exists() {
                match RuntimeConfig::load(&default_path) {
                    Ok(config) => Ok((
                        Check::ok(
                            "config",
                            format!(
                                "config yüklendi: {} (model={})",
                                crate::cli::DEFAULT_CONFIG_FILE,
                                config.model
                            ),
                        ),
                        Some(config),
                    )),
                    Err(err) => Err(Check::error(
                        "config",
                        crate::cli::EXIT_CONFIG,
                        format!(
                            "config ayrıştırılamadı ({}): {err}",
                            crate::cli::DEFAULT_CONFIG_FILE
                        ),
                    )),
                }
            } else {
                Ok((
                    Check::warn(
                        "config",
                        "hermes.toml bulunamadı — varsayılan (mock/offline) profil; \
                         örnek: hermes.toml.example, rehber: docs/quickstart.md"
                            .to_owned(),
                    ),
                    Some(RuntimeConfig::default()),
                ))
            }
        }
    }
}

/// Model/base_url tutarlılığı: `base_url` yoksa yalnız mock anlam taşır.
fn check_model(config: &RuntimeConfig) -> Check {
    if config.base_url.is_none() && config.model != crate::config::DEFAULT_MODEL {
        Check::warn(
            "model",
            format!(
                "model '{}' set ama base_url yok — offline mock provider kullanılır",
                config.model
            ),
        )
    } else {
        Check::ok("model", format!("model={}", config.model))
    }
}

/// Uç nokta şeması: http/https zorunlu; yerel/uzak notu.
fn check_base_url(config: &RuntimeConfig) -> Check {
    let Some(url) = config.base_url.as_deref() else {
        return Check::ok("base_url", "yok — offline mock provider".to_owned());
    };
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Check::error(
            "base_url",
            crate::cli::EXIT_CONFIG,
            format!("base_url http(s) bekliyor: '{url}'"),
        );
    }
    if is_local_endpoint(url) {
        Check::ok("base_url", format!("yerel uç: {url}"))
    } else {
        Check::ok("base_url", format!("uzak uç: {url} (api_key_env gerekir)"))
    }
}

/// `api_key_env` ADLI env'in tanımlılığı (değer asla raporlanmaz).
fn check_api_key_env(config: &RuntimeConfig, env: &dyn Fn(&str) -> Option<String>) -> Check {
    let Some(name) = config.api_key_env.as_deref() else {
        return Check::ok(
            "api_key_env",
            "yok (kimlik doğrulamasız/mock uç)".to_owned(),
        );
    };
    match env(name) {
        Some(value) if !value.trim().is_empty() => {
            Check::ok("api_key_env", format!("env '{name}' tanımlı"))
        }
        Some(_) => Check::warn("api_key_env", format!("env '{name}' tanımlı ama boş")),
        None => {
            let remote = config
                .base_url
                .as_deref()
                .is_some_and(|url| !is_local_endpoint(url));
            if remote {
                Check::error(
                    "api_key_env",
                    crate::cli::EXIT_PROVIDER,
                    format!(
                        "env '{name}' tanımlı değil — uzak uç için gerekli \
                         (PowerShell: $env:{name} = '...')"
                    ),
                )
            } else {
                Check::warn(
                    "api_key_env",
                    format!("env '{name}' tanımlı değil (yerel/mock uçta genellikle gerekmez)"),
                )
            }
        }
    }
}

/// Checkpoint dizini yazılabilirliği: dizin aç + prob dosyası yaz/sil.
///
/// Checkpoint yazım arızası turn'ı düşürmez (uyarı taşınır); bu yüzden
/// ciddiyet WARN'dır.
fn check_checkpoint(config: &RuntimeConfig, base_dir: &Path) -> Check {
    let Some(dir) = &config.checkpoint_dir else {
        return Check::ok(
            "checkpoint",
            "checkpoint kapalı (checkpoint_dir=None)".to_owned(),
        );
    };
    let resolved = if dir.is_absolute() {
        dir.clone()
    } else {
        base_dir.join(dir)
    };
    let probe = resolved.join(".hermes-doctor-probe");
    match std::fs::create_dir_all(&resolved)
        .and_then(|()| std::fs::write(&probe, b"doctor"))
        .and_then(|()| std::fs::remove_file(&probe))
    {
        Ok(()) => Check::ok(
            "checkpoint",
            format!("dizin yazılabilir: {}", dir.display()),
        ),
        Err(err) => Check::warn(
            "checkpoint",
            format!("dizin yazılamadı ({}): {err}", dir.display()),
        ),
    }
}

/// `HERMES_APPROVAL_MODE` env değeri geçerli mi (tanımlıysa)?
fn check_approval_env(env: &dyn Fn(&str) -> Option<String>) -> Check {
    match env("HERMES_APPROVAL_MODE") {
        None => Check::ok(
            "onay-modu",
            "HERMES_APPROVAL_MODE tanımlı değil (auto)".to_owned(),
        ),
        Some(value) if value.trim().is_empty() => {
            Check::ok("onay-modu", "HERMES_APPROVAL_MODE boş (auto)".to_owned())
        }
        Some(value) => match value.trim().parse::<ApprovalMode>() {
            Ok(mode) => Check::ok("onay-modu", format!("HERMES_APPROVAL_MODE: {mode:?}")),
            Err(_) => Check::error(
                "onay-modu",
                crate::cli::EXIT_CONFIG,
                format!("HERMES_APPROVAL_MODE geçersiz: '{value}' (auto|deny bekleniyor)"),
            ),
        },
    }
}

/// `HERMES_CDP_PORT` env değeri geçerli mi (tanımlıysa)?
///
/// Browser tool seti kullanılmıyorsa bile bozuk değer uyarı değerindedir;
/// yalnız sayısal olmayan tanımlı değer HATA'dır (fail-closed tutarlılık).
fn check_cdp_port_env(env: &dyn Fn(&str) -> Option<String>) -> Check {
    match env("HERMES_CDP_PORT") {
        None => Check::ok("cdp-port", "HERMES_CDP_PORT tanımlı değil".to_owned()),
        Some(value) if value.trim().is_empty() => {
            Check::ok("cdp-port", "HERMES_CDP_PORT boş".to_owned())
        }
        Some(value) => match value.trim().parse::<u16>() {
            Ok(port) => Check::ok("cdp-port", format!("HERMES_CDP_PORT: {port}")),
            Err(_) => Check::error(
                "cdp-port",
                crate::cli::EXIT_CONFIG,
                format!("HERMES_CDP_PORT geçersiz: '{value}' (u16 bekleniyor)"),
            ),
        },
    }
}

/// Uç nokta yerel mi? (localhost / 127.x / [::1] / ::1 barındırıcı adları)
///
/// IPv6 köşeli biçemi (`http://[::1]:4096`) ayrıca çözülür: port kırpma
/// `:` bölmesi köşeli parantez öncesi yapılır.
#[must_use]
fn is_local_endpoint(url: &str) -> bool {
    let Some(host_part) = url.split("://").nth(1) else {
        return false;
    };
    let authority = host_part.split(['/', '?', '#']).next().unwrap_or(host_part);
    let authority = authority.rsplit('@').next().unwrap_or(authority); // userinfo kırp
    if let Some(rest) = authority.strip_prefix('[') {
        // IPv6: "[::1]:4096" → "::1"
        let host = rest.split(']').next().unwrap_or(rest);
        return host == "::1" || host.eq_ignore_ascii_case("localhost");
    }
    let host = authority.split(':').next().unwrap_or(authority); // port kırp
    host.eq_ignore_ascii_case("localhost") || host.starts_with("127.") || host == "::1"
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn local_endpoint_detection() {
        assert!(is_local_endpoint("http://localhost:11434/v1"));
        assert!(is_local_endpoint("https://127.0.0.1:8080"));
        assert!(is_local_endpoint("http://[::1]:4096"));
        assert!(is_local_endpoint("http://LOCALHOST/v1"));
        assert!(!is_local_endpoint("https://api.openai.com/v1"));
        assert!(!is_local_endpoint("http://yerel-makinem:4096"));
    }

    #[test]
    fn worst_exit_prefers_largest_error_code() {
        let checks = vec![
            Check::ok("a", "x".to_owned()),
            Check::warn("b", "y".to_owned()),
        ];
        assert_eq!(worst_exit(&checks), 0);
        let with_errors = vec![
            Check::error("c", 3, "z".to_owned()),
            Check::error("d", 4, "w".to_owned()),
            Check::ok("e", "v".to_owned()),
        ];
        assert_eq!(worst_exit(&with_errors), 4);
    }

    #[test]
    fn render_report_markers_and_summary() {
        let checks = vec![
            Check::ok("surum", "hermes 0.1.0 (profil=debug)".to_owned()),
            Check::warn("config", "hermes.toml bulunamadı".to_owned()),
        ];
        let text = render_report(&checks);
        assert!(text.starts_with("hermes doctor — çevrimdışı ortam tanılama\n"));
        assert!(text.contains("[OK]    surum: hermes 0.1.0 (profil=debug)"));
        assert!(text.contains("[UYARI] config: hermes.toml bulunamadı"));
        assert!(text.ends_with("Özet: 1 tamam, 1 uyarı, 0 hata → exit kodu 0"));
    }
}
