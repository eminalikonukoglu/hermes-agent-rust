//! Kod yürütme tool'ları: çalıştırma, test ve doğrulama; kaynak limitleri ile.
//!
//! Phase 2 kapsam (görev sözleşmesi):
//! - [`language`]: dil kayıt defteri — `shell` / `powershell` / `python`
//!   ("bulunursa": backend sonda komutlarıyla bulunabilirlik saptanır),
//!   şablon komut üretimi ([`language::Language::build_command`]).
//! - [`tool`]: [`CodeExecTool`] — her çağrıyı izole geçici çalışma dizininde
//!   (tempdir) çalıştırır; `timeout_ms` ve `max_output_bytes` kaynak
//!   limitleri uygular; süreç mekanikleri hermes-tool-terminal backend
//!   sözleşmesine delege edilir (bounded streaming zaten oradadır).
//!
//! Risk sınıfı: **High** (docs/05 §7.3 tablosu) — onay akışına düşer.
//!
//! # hermes-tool-terminal bağımlılığı
//!
//! Görev sözleşmesi gereği tool→tool bağımlılığı serbesttir: spawn/timeout/
//! bounded-output/temiz-env mekanikleri terminal backend'inde vardır ve
//! `execute_code` onları tüketir (docs/05 §9.2: "backend seçimini tool
//! katmanı okur"). Sözleşme tipleri: `TerminalBackend`, `ExecSpec`,
//! `ExecResult`, `TerminalError`.

pub mod language;
pub mod tool;

use std::path::PathBuf;
use std::sync::Arc;

use hermes_tool_terminal::backend::TerminalBackend;
use hermes_tools::ToolRegistry;

pub use language::{Language, builtin_languages, detect_languages};
pub use tool::{CodeExecTool, DEFAULT_CODE_TIMEOUT, MAX_CODE_TIMEOUT};

/// Bu crate'in ürettiği tool adları (contract test referansı).
pub const TOOL_NAMES: &[&str] = &["execute_code"];

/// `execute_code` tool'unu registry'ye kaydeder.
///
/// `root`, backend'in çalışma köküyle uyumlu olmalıdır: geçici çalışma
/// dizinleri bu kök altında yaratılır ve backend cwd-allowlist'i onları
/// kabul etmek zorundadır (`NativeBackend` için aynı kök geçin).
///
/// # Errors
/// Şema üretimi ya da çakışan kayıt durumunda hata döner.
pub fn register(
    registry: &ToolRegistry,
    backend: Arc<dyn TerminalBackend>,
    root: PathBuf,
    languages: Vec<Language>,
) -> anyhow::Result<()> {
    registry.register(Arc::new(CodeExecTool::new(backend, root, languages)?))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use hermes_tool_terminal::native::NativeBackend;

    #[test]
    fn registers_execute_code_without_conflict() {
        let registry = ToolRegistry::new();
        let dir = tempfile::tempdir().unwrap();
        let backend: Arc<dyn TerminalBackend> = Arc::new(NativeBackend::new(dir.path()).unwrap());
        register(
            &registry,
            backend,
            dir.path().to_path_buf(),
            builtin_languages(),
        )
        .unwrap();
        let names: Vec<String> = TOOL_NAMES.iter().map(|n| (*n).to_owned()).collect();
        assert_eq!(registry.names(), names);

        // İkinci kayıt çakışır.
        let conflict = registry.register(Arc::new(
            CodeExecTool::new(
                Arc::new(NativeBackend::new(dir.path()).unwrap()),
                dir.path().to_path_buf(),
                builtin_languages(),
            )
            .unwrap(),
        ));
        assert!(conflict.is_err(), "aynı ad ikinci kez kaydedilemez");
    }
}
