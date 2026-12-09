//! `hermes --version` metni: crate sürümü + derleme profili + opsiyonel build
//! bilgisi (commit/tarih).
//!
//! Build bilgisi **build-time env** ile gelir: derleme sırasında
//! `HERMES_BUILD_COMMIT` / `HERMES_BUILD_DATE` env'leri set edilmişse
//! `option_env!` ile metne düşer; set edilmemişse ilgili alan **atlanır** —
//! derleme asla kırılmaz (beta kalite kapısı: `--version` her koşulda çalışır).
//!
//! Örnekler:
//!
//! ```text
//! hermes 0.1.0 (profil=release)
//! hermes 0.1.0 (profil=release; commit=0c5328f; tarih=2026-12-09)
//! ```

/// Zenginleştirilmiş sürüm satırı (tek satır; makine ayrıştırmasına uygun).
///
/// Satır `hermes <sürüm>` ile başlar; ardından `(profil=<debug|release>)`
/// gelir ve varsa `; commit=<...>` / `; tarih=<...>` ekleri sırayla eklenir.
#[must_use]
pub fn version_line() -> String {
    format!("hermes {}", version_core())
}

/// `--version` çıktısının çekirdeği: sürüm + profil + opsiyonel build
/// bilgisi (`hermes` ad öneki clap tarafından eklenir).
#[must_use]
pub fn version_core() -> String {
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    let mut line = format!("{} (profil={profile})", env!("CARGO_PKG_VERSION"));
    if let Some(commit) = option_env!("HERMES_BUILD_COMMIT") {
        line.push_str(&format!("; commit={commit}"));
    }
    if let Some(date) = option_env!("HERMES_BUILD_DATE") {
        line.push_str(&format!("; tarih={date}"));
    }
    line
}

/// [`version_core`]nun `&'static str` biçimi: clap'in `Command::version`
/// sözleşmesi statik metin ister; bir kez hesaplanıp sızdırılır (leak —
/// CLI ömrü boyunca tek sabit metin).
///
/// # Panikler
/// Yok (ilk çağrıda hesap; `OnceLock` yarışı güvenli).
#[must_use]
pub fn version_text() -> &'static str {
    static TEXT: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();
    TEXT.get_or_init(|| Box::leak(version_core().into_boxed_str()))
}

/// OS/architecture özeti (doctor'un "toolchain/OS" kalemi için).
///
/// Örn. `os=windows arch=x86_64` — derlendiği hedef platformu raporlar
/// (çalışma anı platformu ile aynıdır; statik ikilide derleme hedefidir).
#[must_use]
pub fn os_arch_line() -> String {
    format!(
        "os={} arch={} family={}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::env::consts::FAMILY
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_line_starts_with_name_and_pkg_version() {
        let line = version_line();
        assert!(
            line.starts_with(concat!("hermes ", env!("CARGO_PKG_VERSION"))),
            "beklenmeyen sürüm satırı: {line}"
        );
        assert!(line.contains("profil="), "profil alanı eksik: {line}");
        // Derleme profili: test derlemesi debug'dır (release koşumunda da
        // `profil=` imzası korunur).
        if cfg!(debug_assertions) {
            assert!(line.contains("profil=debug"), "profil alanı: {line}");
        } else {
            assert!(line.contains("profil=release"), "profil alanı: {line}");
        }
    }

    #[test]
    fn version_line_is_single_line() {
        assert!(!version_line().contains('\n'));
    }

    #[test]
    fn os_arch_line_has_os_and_arch_fields() {
        let line = os_arch_line();
        assert!(line.starts_with("os="));
        assert!(line.contains("arch="));
    }
}
