//! Dil kayıt defteri: `execute_code`'un çalıştırabildiği dillerin
//! şablon tanımları ve backend üzerinden bulunabilirlik sondası.
//!
//! Şablon mantığı saf Rust fonksiyonlarıdır (`Language::build_command`);
//! gerçek süreç çalıştırmadan test edilebilir. Bulunabilirlik (availability)
//! sondası (`detect`) backend'in kendi `exec`'ini kullanır: ekstra süreç
//! API'si yoktur, docker/ssh backend'lerinde de aynı yolla çalışır.

use std::path::{Path, PathBuf};

use hermes_tool_terminal::backend::{
    ExecResult, ExecSpec, TerminalBackend, TerminalError,
};

/// Yerleşik `shell` dili kimliği.
pub const LANG_SHELL: &str = "shell";
/// Yerleşik `powershell` dili kimliği.
pub const LANG_POWERSHELL: &str = "powershell";
/// Yerleşik `python` dili kimliği.
pub const LANG_PYTHON: &str = "python";

/// Sonda (probe) komutlarının zaman aşımı.
const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Tek bir dilin çalıştırma şablonu.
///
/// `args` açılış argümanlarıdır (örn. `["-c"]`); kod, son argüman olarak
/// eklenir. Kabuk dillerinde kod tek ham argümandır (`cmd /C <kod>`,
/// `bash -c <kod>`) — yeniden tırnaklama yapılmaz (base-hermes parity).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Language {
    /// Dil kimliği (şemada `language` alanına gelen değer).
    pub id: String,
    /// Çalıştırılacak program (PATH üzerinden çözümlenir).
    pub program: String,
    /// Program öncesi sabit argümanlar.
    pub args: Vec<String>,
    /// Bulunabilirlik sonda komutu (`detect` tarafından çalıştırılır).
    /// `None` ise dil her zaman kullanılabilir kabul edilir (örn. shell).
    pub probe: Option<Probe>,
}

/// Sonda komutu: program + argümanlar; çıkış kodu 0 = bulunur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    pub(crate) program: String,
    pub(crate) args: Vec<String>,
}

impl Language {
    /// Kodu şablona göre `(program, argümanlar)` çiftine çevirir.
    #[must_use]
    pub fn build_command(&self, code: &str) -> (String, Vec<String>) {
        let mut args = self.args.clone();
        args.push(code.to_owned());
        (self.program.clone(), args)
    }
}

/// Platformun yerleşik dil tablosu: shell (her zaman), powershell
/// (sönde bulunursa) ve python (sönde bulunursa).
///
/// `python` Windows'ta `python`, Unix'te `python3` denenir; ikisi de
/// başarısızsa dil kayıttan düşer ("bulunursa" sözleşmesi).
#[must_use]
pub fn builtin_languages() -> Vec<Language> {
    let (shell_program, shell_args) = if cfg!(windows) {
        ("cmd".to_owned(), vec!["/C".to_owned()])
    } else {
        ("bash".to_owned(), vec!["-c".to_owned()])
    };
    let python_program = if cfg!(windows) { "python" } else { "python3" };

    vec![
        Language {
            id: LANG_SHELL.to_owned(),
            program: shell_program,
            args: shell_args,
            probe: None,
        },
        Language {
            id: LANG_POWERSHELL.to_owned(),
            program: "powershell".to_owned(),
            args: vec![
                "-NoProfile".to_owned(),
                "-NonInteractive".to_owned(),
                "-Command".to_owned(),
            ],
            probe: Some(Probe {
                program: "powershell".to_owned(),
                args: vec![
                    "-NoProfile".to_owned(),
                    "-NonInteractive".to_owned(),
                    "-Command".to_owned(),
                    "exit 0".to_owned(),
                ],
            }),
        },
        Language {
            id: LANG_PYTHON.to_owned(),
            program: python_program.to_owned(),
            args: vec!["-c".to_owned()],
            probe: Some(Probe {
                program: python_program.to_owned(),
                args: vec!["-c".to_owned(), "pass".to_owned()],
            }),
        },
    ]
}

/// Çalışma kökü için sonda `ExecSpec`'i kurar.
fn probe_spec(probe: &Probe, root: &Path) -> ExecSpec {
    let mut spec = ExecSpec::new(probe.program.as_str());
    spec.args = probe.args.clone();
    spec.cwd = Some(root.to_path_buf());
    spec.timeout = PROBE_TIMEOUT;
    spec
}

/// Sonda sonucu: çıkış kodu 0 → dil kullanılabilir; süreç hiç başlamadı
/// ([`TerminalError::Io`]) veya policy reddi → kullanılamaz.
fn probe_available(result: &Result<ExecResult, anyhow::Error>) -> bool {
    match result {
        Ok(exec) => exec.exit_code == Some(0),
        // "program bulunamadı" sınıfı arızalar kullanılamaz sayılır.
        Err(_) => false,
    }
}

/// Yerleşik dil tablosunu backend üzerinden satar ve kullanılabilir
/// dillerin listesini döndürür ("shell/powershell/python — bulunursa").
///
/// Sonda, backend'in çalışma kökü (`root`) içinde çalışır; kök dışı
/// `ExecSpec::cwd` policy reddine düşeceği için bu yol `root` olmalıdır.
///
/// # Errors
/// Hiçbir sonda hata yaymaz (arızalar "dil yok" olarak yorumlanır); yine
/// de `Result` sözleşmesi, ileride ek katı doğrulamalar için korunur.
pub async fn detect_languages(
    backend: &dyn TerminalBackend,
    root: &Path,
) -> anyhow::Result<Vec<Language>> {
    let mut available = Vec::new();
    for language in builtin_languages() {
        let usable = match &language.probe {
            None => true, // shell dili her zaman sunulur (backend başarısızsa çağrıda raporlanır)
            Some(probe) => probe_available(&backend.exec(probe_spec(probe, root)).await),
        };
        if usable {
            available.push(language);
        } else {
            tracing::debug!(language = %language.id, "dil sonda sonucunda bulunamadı");
        }
    }
    Ok(available)
}

/// Geçici çalışma dizini adı üretir: `hermes-code-<pid>-<sayaç>`.
///
/// Sayaç atomiktir; çakışmaolası bile çakışan adlar `create_dir` ile
/// ayrıştırılır (varsa yeniden denenir).
pub(crate) fn workdir_name(counter: u64) -> String {
    format!("hermes-code-{}-{counter}", std::process::id())
}

/// `root` altında benzersiz geçici dizin oluşturur (128 deneme hakkı).
///
/// # Errors
/// Dizin oluşturulamadığında g/ç hatası döner.
pub(crate) fn create_workdir(root: &Path) -> std::io::Result<PathBuf> {
    for attempt in 0..128u64 {
        let candidate = root.join(workdir_name(attempt));
        match std::fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "geçici çalışma dizini adı üretilemedi",
    ))
}

/// Terminal hata türünün kullanılabilirlik sınıfı için yardımcı (pub(crate)).
pub(crate) fn terminal_error_class(err: &TerminalError) -> &'static str {
    match err {
        TerminalError::Policy { .. } => "policy",
        TerminalError::Cancelled => "cancelled",
        TerminalError::BackendStopped => "backend_stopped",
        TerminalError::Io(_) => "io",
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn builtin_table_contains_required_languages() {
        let languages = builtin_languages();
        let ids: Vec<&str> = languages.iter().map(|l| l.id.as_str()).collect();
        assert!(ids.contains(&LANG_SHELL));
        assert!(ids.contains(&LANG_POWERSHELL));
        assert!(ids.contains(&LANG_PYTHON));
    }

    #[test]
    fn shell_template_matches_platform() {
        let shell = builtin_languages()
            .into_iter()
            .find(|l| l.id == LANG_SHELL)
            .unwrap();
        let (program, args) = shell.build_command("echo merhaba");
        if cfg!(windows) {
            assert_eq!(program, "cmd");
            assert_eq!(args, vec!["/C", "echo merhaba"]);
        } else {
            assert_eq!(program, "bash");
            assert_eq!(args, vec!["-c", "echo merhaba"]);
        }
    }

    #[test]
    fn python_template_appends_code_as_last_arg() {
        let python = builtin_languages()
            .into_iter()
            .find(|l| l.id == LANG_PYTHON)
            .unwrap();
        let (program, args) = python.build_command("print(1)");
        assert_eq!(program, if cfg!(windows) { "python" } else { "python3" });
        assert_eq!(args, vec!["-c", "print(1)"]);
    }

    #[test]
    fn probe_spec_pins_root_and_timeout() {
        let probe = Probe {
            program: "python".into(),
            args: vec!["-c".into(), "pass".into()],
        };
        let root = Path::new("C:\\root");
        let spec = probe_spec(&probe, root);
        assert_eq!(spec.cwd.as_deref(), Some(root));
        assert_eq!(spec.timeout, PROBE_TIMEOUT);
        assert_eq!(spec.program, "python");
    }

    #[test]
    fn probe_available_maps_exit_codes() {
        let ok = Ok(exec_result_stub(Some(0)));
        let failed = Ok(exec_result_stub(Some(1)));
        assert!(probe_available(&ok));
        assert!(!probe_available(&failed));
        assert!(!probe_available(&Err(anyhow::anyhow!("spawn yok"))));
    }

    fn exec_result_stub(exit_code: Option<i32>) -> ExecResult {
        ExecResult {
            exit_code,
            stdout: String::new(),
            stderr: String::new(),
            duration_ms: 1,
            timed_out: false,
            stdout_dropped: 0,
            stderr_dropped: 0,
        }
    }

    #[test]
    fn create_workdir_is_unique_under_root() {
        let root = std::env::temp_dir();
        let dir_a = create_workdir(&root).unwrap();
        let dir_b = create_workdir(&root).unwrap();
        assert_ne!(dir_a, dir_b);
        assert!(dir_a.starts_with(&root));
        let _ = std::fs::remove_dir(dir_a);
        let _ = std::fs::remove_dir(dir_b);
    }
}
