//! CLI hata katmanı: **exit kod sözleşmesi**, hata sınıflandırması ve
//! kullanıcı-dostu (friendly) mesaj üretimi.
//!
//! ## Exit kod sözleşmesi (Phase 5 N)
//!
//! | Kod | Kategori | Anlamı |
//! | --- | --- | --- |
//! | [`EXIT_OK`] (0) | — | Başarı; `doctor` için "yalnız OK/UYARI" da başarıdır. |
//! | [`EXIT_USAGE`] (2) | [`ErrorCategory::Usage`] | Kullanım hatası: CLI söz dizimi (clap), bayrak kombinasyonu, adres/port bağlama, bulunamayan plugin adı. |
//! | [`EXIT_CONFIG`] (3) | [`ErrorCategory::Config`] | Config: dosya okuma/ayrıştırma, geçersiz env değeri (`HERMES_APPROVAL_MODE`, `HERMES_CDP_PORT`), bilinmeyen tool seti. |
//! | [`EXIT_PROVIDER`] (4) | [`ErrorCategory::Provider`] | Sağlayıcı/çalıştırma: turn hatası, upstream/provider arızaları. |
//! | [`EXIT_INTERNAL`] (5) | [`ErrorCategory::Internal`] | İç hata: sınıflandırılamayan beklenmeyen arızalar. |
//!
//! Notlar:
//!
//! - clap'in `--help`/`--version` çıktıları başarı sayılır (kod 0); clap söz
//!   dizimi hataları 2 ile çıkar (sözleşmeyle aynı).
//! - Kod 1 sözleşme dışıdır (eski `main() -> Result` davranışının kalıntısı;
//!   yeni yolda üretilmez). Rust panikleri (101) da sözleşme dışıdır.
//! - Sınıflandırma **string tabanlıdır** (anyhow zincirindeki imza mesajlar);
//!   mevcut hata üreticilerindeki metinlerle hizalıdır ve yeni hata türleri
//!   eklenirken bu tabloya dahil edilmelidir.

use std::io::ErrorKind;

/// Başarı exit kodu (0).
pub const EXIT_OK: i32 = 0;

/// Kullanım hatası exit kodu (2).
pub const EXIT_USAGE: i32 = 2;

/// Config hatası exit kodu (3).
pub const EXIT_CONFIG: i32 = 3;

/// Sağlayıcı/çalıştırma hatası exit kodu (4).
pub const EXIT_PROVIDER: i32 = 4;

/// İç hata exit kodu (5).
pub const EXIT_INTERNAL: i32 = 5;

/// Turn hata mesajının tam metni (`cmd_run` bırakır; sınıflandırma imzası).
pub(crate) const TURN_FAILED_MARKER: &str = "turn hata ile kapandı";

/// `hermes serve` bağlama bağlamının imzası (`serve::prepare`).
const BIND_CONTEXT_MARKER: &str = "dinlenemedi";

/// Config hata imzaları: `RuntimeConfig::load` + env çözümleyicileri.
const CONFIG_MARKERS: &[&str] = &[
    "config okunamadı",
    "config ayrıştırılamadı",
    "HERMES_APPROVAL_MODE",
    "HERMES_CDP_PORT",
    "geçersiz onay modu",
    "bilinmeyen tool seti",
];

/// Kullanım hata imzaları: CLI parametre kombinasyonu/argüman hataları.
const USAGE_MARKERS: &[&str] = &[
    "--compare",
    "--longrun, --fault ve --cancel",
    "görev metni boş",
    "plugin bulunamadı",
    "plugin zaten kurulu",
    "geçersiz plugin adı",
    "kaynak okunamadı",
    "RUST tarafı okunamadı",
    "PYTHON tarafı okunamadı",
];

/// Hatanın ait olduğu sözleşme kategorisi.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCategory {
    /// Kullanım hatası → [`EXIT_USAGE`] (2).
    Usage,
    /// Config hatası → [`EXIT_CONFIG`] (3).
    Config,
    /// Sağlayıcı/çalıştırma hatası → [`EXIT_PROVIDER`] (4).
    Provider,
    /// İç hata → [`EXIT_INTERNAL`] (5).
    Internal,
}

impl ErrorCategory {
    /// Sözleşmedeki exit kodu.
    #[must_use]
    pub fn exit_code(self) -> i32 {
        match self {
            Self::Usage => EXIT_USAGE,
            Self::Config => EXIT_CONFIG,
            Self::Provider => EXIT_PROVIDER,
            Self::Internal => EXIT_INTERNAL,
        }
    }
}

/// Bir hatayı sözleşme kategorisine sınıflandırır.
///
/// Yöntem: anyhow zincirindeki her halka incelenir — önce config imzaları,
/// sonra kullanım imzaları, sonra turn imzası; sokete bağlı io hata türleri
/// (`AddrInUse`, `AddrNotAvailable`, `InvalidInput`) ve bağlama bağlamı
/// zincir boyunca not edilip eşleşme yoksa kategori seçilir. Hiçbir imza
/// eşleşmezse [`ErrorCategory::Internal`] döner (fail-safe).
#[must_use]
pub fn classify_error(error: &anyhow::Error) -> ErrorCategory {
    let mut bind_like_io = false;
    for cause in error.chain() {
        let text = cause.to_string();
        if CONFIG_MARKERS.iter().any(|marker| text.contains(marker)) {
            return ErrorCategory::Config;
        }
        if let Some(io_err) = cause.downcast_ref::<std::io::Error>()
            && matches!(
                io_err.kind(),
                ErrorKind::AddrInUse | ErrorKind::AddrNotAvailable | ErrorKind::InvalidInput
            )
        {
            bind_like_io = true;
        }
        if text.contains(BIND_CONTEXT_MARKER) {
            bind_like_io = true;
        }
        if USAGE_MARKERS.iter().any(|marker| text.contains(marker)) {
            return ErrorCategory::Usage;
        }
        if text.contains(TURN_FAILED_MARKER) {
            return ErrorCategory::Provider;
        }
    }
    if bind_like_io {
        return ErrorCategory::Usage;
    }
    ErrorCategory::Internal
}

/// Mesaj metninden `HERMES_*` env adını ayıklar (env-eksik ipucu için).
#[must_use]
fn find_env_name(text: &str) -> Option<String> {
    let start = text.find("HERMES_")?;
    let rest = &text[start..];
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    // Sondaki `_` karakteri adın parçası değildir (adlar kelime ortası `_
    // kullanır); kırpma güvenlidir.
    let name = rest[..end].trim_end_matches('_');
    if name.len() <= "HERMES_".len() {
        None
    } else {
        Some(name.to_owned())
    }
}

/// Hata için kategoriye + imzalara göre bağlam ipucu(lar)ı üretir.
///
/// Dönen metin "İpucu:" önekini **içermez**; çağıran biçimler.
#[must_use]
fn hints_for(error: &anyhow::Error, category: ErrorCategory) -> Vec<String> {
    let text = error.to_string();
    let chain_text: String = error
        .chain()
        .map(|cause| cause.to_string())
        .collect::<Vec<_>>()
        .join(" | ");

    let mut hints = Vec::new();

    // 1) Config dosyası yok → hızlı başlangıç işareti.
    let not_found = error.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == ErrorKind::NotFound)
    });
    if not_found && chain_text.contains("config okunamadı") {
        hints.push(
            "config dosyası bulunamadı — örnek için `hermes.toml.example`, hızlı başlangıç için \
             docs/quickstart.md; ortam denetimi için `hermes doctor`"
                .to_owned(),
        );
    }

    // 2) Port/adres çakışması → --bind önerisi.
    if text.contains("dinlenemedi") {
        hints.push(
            "port çakışması: farklı bir adres deneyin (örn. `hermes serve --bind 127.0.0.1:0`)"
                .to_owned(),
        );
    }

    // 3) Env adı geçtiyse env odaklı ipucu (AD söylenir; değer asla log'lanmaz).
    if let Some(name) = find_env_name(&chain_text) {
        hints.push(format!(
            "env '{name}' eksik/geçersiz olabilir; PowerShell'de: $env:{name} = 'değer' (bash: export {name}=...)"
        ));
    }

    // 4) Kategori bazlı genel ipucu.
    match category {
        ErrorCategory::Usage => {
            hints.push(
                "kullanım için: hermes --help · alt komutlar: hermes <komut> --help".to_owned(),
            );
        }
        ErrorCategory::Config => {
            hints.push(
                "tanılama için: hermes doctor · config referansı: docs/quickstart.md".to_owned(),
            );
        }
        ErrorCategory::Provider => {
            hints.push(
                "çevrimdışı çalışmak için base_url'i boş bırakın (mock provider); \
                 sağlayıcı uç noktası ve env'lerini `hermes doctor` ile denetleyin"
                    .to_owned(),
            );
        }
        ErrorCategory::Internal => {
            hints.push(
                "beklenmeyen arıza — `hermes doctor` çıktısı ve tam mesajla hata bildirin"
                    .to_owned(),
            );
        }
    }

    hints
}

/// Hatayı sınıflandırıp kullanıcı-dostu rapora çevirir.
///
/// Dönen `(exit_kodu, mesaj)` çifti `hermes` ikilisinin stderr çıktısı ve
/// süreç exit kodudur. Mesaj biçimi:
///
/// ```text
/// hata: <anyhow zinciri ({:#} biçemi)>
/// İpucu: <kategorik/spezifik ipucu>
/// ```
#[must_use]
pub fn friendly_report(error: &anyhow::Error) -> (i32, String) {
    let category = classify_error(error);
    let mut report = format!("hata: {error:#}");
    for hint in hints_for(error, category) {
        report.push_str("\nİpucu: ");
        report.push_str(&hint);
    }
    (category.exit_code(), report)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn exit_codes_match_contract() {
        assert_eq!(EXIT_OK, 0);
        assert_eq!(EXIT_USAGE, 2);
        assert_eq!(EXIT_CONFIG, 3);
        assert_eq!(EXIT_PROVIDER, 4);
        assert_eq!(EXIT_INTERNAL, 5);
        assert_eq!(ErrorCategory::Usage.exit_code(), 2);
        assert_eq!(ErrorCategory::Config.exit_code(), 3);
        assert_eq!(ErrorCategory::Provider.exit_code(), 4);
        assert_eq!(ErrorCategory::Internal.exit_code(), 5);
    }

    #[test]
    fn config_errors_classified_by_markers() {
        let err = anyhow::anyhow!("config ayrıştırılamadı (/x/hermes.toml): beklenmedik anahtar");
        assert_eq!(classify_error(&err), ErrorCategory::Config);

        let err = anyhow::anyhow!("HERMES_APPROVAL_MODE: geçersiz onay modu 'belki'");
        assert_eq!(classify_error(&err), ErrorCategory::Config);

        let err = anyhow::anyhow!("bilinmeyen tool seti 'yasak'");
        assert_eq!(classify_error(&err), ErrorCategory::Config);
    }

    #[test]
    fn port_conflict_classified_as_usage() {
        let io_err = std::io::Error::from(ErrorKind::AddrInUse);
        let err = anyhow::Error::new(io_err).context("'127.0.0.1:4096' adresi dinlenemedi");
        assert_eq!(classify_error(&err), ErrorCategory::Usage);
        let (_, report) = friendly_report(&err);
        assert!(report.contains("--bind"), "port çakışması ipucu eksik");
    }

    #[test]
    fn usage_markers_take_precedence_over_later_links() {
        let err = anyhow::anyhow!(
            "--compare yalnız okuma modudur; koşum bayraklarıyla birlikte verilmez"
        );
        assert_eq!(classify_error(&err), ErrorCategory::Usage);
    }

    #[test]
    fn turn_failure_classified_as_provider() {
        let err = anyhow::anyhow!(TURN_FAILED_MARKER);
        assert_eq!(classify_error(&err), ErrorCategory::Provider);
    }

    #[test]
    fn unknown_error_falls_back_to_internal() {
        let err = anyhow::anyhow!("gizemli arıza");
        assert_eq!(classify_error(&err), ErrorCategory::Internal);
    }

    #[test]
    fn friendly_report_contains_env_name_and_exit_code() {
        let err = anyhow::anyhow!("HERMES_CDP_PORT geçersiz ('abc'): sayı değil");
        let (code, report) = friendly_report(&err);
        assert_eq!(code, EXIT_CONFIG);
        assert!(report.starts_with("hata: "));
        assert!(report.contains("HERMES_CDP_PORT"));
        assert!(report.contains("İpucu: env 'HERMES_CDP_PORT'"));
    }

    #[test]
    fn friendly_report_quickstart_hint_for_missing_config() {
        let io_err = std::io::Error::new(ErrorKind::NotFound, "bulunamadı");
        let err = anyhow::Error::new(io_err)
            .context("config okunamadı (eksik.toml): sistem belirtilen dosyayı bulamıyor");
        let (_, report) = friendly_report(&err);
        assert!(report.contains("quickstart.md"), "quickstart işareti eksik");
        assert!(report.contains("hermes doctor"));
    }

    #[test]
    fn env_name_extraction_trims_and_guards() {
        assert_eq!(
            find_env_name("önek HERMES_API_TOKEN sonek").as_deref(),
            Some("HERMES_API_TOKEN")
        );
        assert_eq!(
            find_env_name("HERMES_APPROVAL_MODE: geçersiz").as_deref(),
            Some("HERMES_APPROVAL_MODE")
        );
        // Sadece "HERMES_" ön eki → ad yok.
        assert_eq!(find_env_name("HERMES_ başında"), None);
        assert_eq!(find_env_name("env yok"), None);
    }
}
