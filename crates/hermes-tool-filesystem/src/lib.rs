//! Dosya sistemi tool'ları: okuma, yazma, düzenleme, listeleme ve arama.
//!
//! Tüm işlemler [`FsRoot`] allowlist kökünden geçer; kök dışına çıkan her
//! yol reddedilir (mutlak yol, `..` kaçışı, symlink kaçışı). Tool adları
//! [`TOOL_NAMES`] sabitiyle registry yüzeyi contract testte doğrulanır.

pub mod common;
pub mod edit_file;
pub mod fs_root;
pub mod list_dir;
pub mod read_file;
pub mod search;
pub mod write_file;

use std::sync::Arc;

use hermes_tools::{RegistrationError, ToolRegistry};

pub use edit_file::EditFile;
pub use fs_root::{FsRoot, PathError};
pub use list_dir::ListDir;
pub use read_file::ReadFile;
pub use search::Search;
pub use write_file::WriteFile;

/// Bu crate'in ürettiği tool adları (contract test referansı).
pub const TOOL_NAMES: &[&str] = &["edit_file", "list_dir", "read_file", "search", "write_file"];

/// Beş filesystem tool'unu registry'ye kaydeder.
///
/// Hata durumunda kısmi kayıt olabilir: çakışan isimden sonraki tool'lar
/// kaydedilmez; çağıran (`hermes-runtime::register_all_tools`) hatayı
/// raporlamalıdır.
pub fn register(registry: &ToolRegistry, root: Arc<FsRoot>) -> Result<(), RegistrationError> {
    registry.register(Arc::new(ReadFile::new(root.clone())))?;
    registry.register(Arc::new(WriteFile::new(root.clone())))?;
    registry.register(Arc::new(EditFile::new(root.clone())))?;
    registry.register(Arc::new(ListDir::new(root.clone())))?;
    registry.register(Arc::new(Search::new(root)))?;
    Ok(())
}

/// Test yardımcıları (yalnızca test derlemelerinde).
#[cfg(test)]
pub(crate) mod test_support {
    /// Benzersiz geçici dizin; drop'ta en iyi çabayla silinir.
    /// (`tempfile` yerine: yerel link ortamı ek bağımlılık istermediğinden.)
    pub(crate) struct TempDir {
        path: std::path::PathBuf,
    }

    impl TempDir {
        pub(crate) fn new() -> Self {
            let base = std::env::temp_dir();
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            for attempt in 0..128u32 {
                let candidate = base.join(format!(
                    "hermes-test-{}-{nanos}-{attempt}",
                    std::process::id()
                ));
                match std::fs::create_dir(&candidate) {
                    Ok(()) => return Self { path: candidate },
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(err) => panic!("geçici dizin üretilemedi: {err}"),
                }
            }
            panic!("geçici dizin adı üretilemedi");
        }

        pub(crate) fn path(&self) -> &std::path::Path {
            &self.path
        }
    }

    impl Default for TempDir {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    /// `Result`'ı testte açar; hata durumunda açık mesajla paniğe girer.
    pub fn must<T, E: std::fmt::Debug>(result: Result<T, E>) -> T {
        match result {
            Ok(value) => value,
            Err(err) => panic!("testte beklenmedik hata: {err:?}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{TempDir, must};
    use hermes_tools::ToolRegistry;

    #[test]
    fn registers_all_five_tools_without_conflict() {
        let registry = ToolRegistry::new();
        let dir = TempDir::new();
        let root = Arc::new(must(FsRoot::new(dir.path())));
        must(register(&registry, root));

        let names = registry.names();
        let expected: Vec<String> = TOOL_NAMES.iter().map(|n| (*n).to_owned()).collect();
        assert_eq!(
            names, expected,
            "registry yüzeyi TOOL_NAMES ile birebir olmalı"
        );
    }

    #[test]
    fn duplicate_registration_is_rejected() {
        let registry = ToolRegistry::new();
        let dir = TempDir::new();
        let root = Arc::new(must(FsRoot::new(dir.path())));
        must(register(&registry, root.clone()));

        let conflict = registry.register(Arc::new(ReadFile::new(root)));
        match conflict {
            Err(RegistrationError::Duplicate(name)) => assert_eq!(name, "read_file"),
            other => panic!("Duplicate bekleniyordu, geldi: {other:?}"),
        }
    }

    #[test]
    fn definitions_expose_object_schemas_and_correct_read_only_flags() {
        let registry = ToolRegistry::new();
        let dir = TempDir::new();
        let root = Arc::new(must(FsRoot::new(dir.path())));
        must(register(&registry, root));

        for def in registry.definitions() {
            assert_eq!(
                def.input_schema.get("type"),
                Some(&serde_json::json!("object"))
            );
            // list_dir tamamen opsiyonel parametreli; diğerlerinde required var.
            let has_required = def.input_schema.get("required").is_some();
            assert_eq!(
                has_required,
                def.name != "list_dir",
                "{}: required beklentisi",
                def.name
            );
        }

        for def in registry.definitions() {
            match def.name.as_str() {
                "read_file" | "list_dir" | "search" => {
                    assert!(def.read_only, "{} read_only olmalı", def.name);
                }
                "write_file" | "edit_file" => {
                    assert!(!def.read_only, "{} yazma tool'u", def.name);
                }
                other => panic!("beklenmeyen tool: {other}"),
            }
        }
    }
}
