//! Tool motorunun soyutlama katmanı: kayıt defteri, şema-lite doğrulama,
//! onay politikası, sıralı executor, redaction ve audit altyapısı; Phase 4/J
//! ile paylaşılan kaynak yazımları için kira + CAS katmanı ([`cas`]).
//!
//! Tasarım dayanağı: `docs/05-tool-engine.md` (Gün 6 kapsamı — sequential
//! dispatch). DAG tabanlı scheduler Phase 2 kapsamındadır; bu crate yalnızca
//! soyutlama tutar, somut tool'lar `hermes-tool-*` crate'lerinde yaşar.

use std::time::Duration;

pub mod audit;
pub mod cas;
pub mod executor;
pub mod policy;
pub mod redaction;
pub mod registry;
pub mod validate;

pub use audit::{AuditEvent, AuditSink, JsonlAuditSink, MemoryAuditSink};
pub use cas::{
    CasExecOutcome, CasOptions, DEFAULT_HEARTBEAT, DEFAULT_LEASE_TTL, LeaseKeeper, LeaseReport,
    RenewReport, SharedLease, SharedWriteError, SharedWriteGate, conflict_tool_message,
    execute_call_claimed, path_resource_keys,
};
pub use executor::{
    ApprovalRequest, ApprovalSink, ApprovalVerdict, AutoApprove, DenyAll, ExecOutcome,
    LimitedOutput, execute_call, limit_output,
};
pub use policy::{
    ApprovalPolicy, ApprovedSet, ContentFinding, Decision, effective_risk, scan_content,
};
pub use registry::{RegistrationError, ToolRegistry};
pub use validate::{ValidationError, validate_input};

/// Varsayılan sonuç karakter sınırı (docs/05 §3.5 tablosundaki 100 000).
pub const DEFAULT_MAX_RESULT_CHARS: usize = 100_000;

/// Tanımında `default_timeout: None` bildiren tool'lar için executor
/// varsayılan zaman aşımı (çekirdek `ToolDefinition.default_timeout`
/// opsiyoneldir; executor'ın yine de somut bir bütçeye ihtiyacı vardır).
pub const DEFAULT_TOOL_TIMEOUT: Duration = Duration::from_secs(120);

/// Hata gövdesi için üst sınır (parity: `_MAX_TOOL_ERROR_CHARS`).
pub const MAX_ERROR_CHARS: usize = 2_048;

/// Audit girdi özeti için üst sınır (karakter).
pub const AUDIT_SUMMARY_CHARS: usize = 512;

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
    /// (clippy `expect_used`/`unwrap_used` uyarılarından kaçınmak için.)
    pub fn must<T, E: std::fmt::Debug>(result: Result<T, E>) -> T {
        match result {
            Ok(value) => value,
            Err(err) => panic!("testte beklenmedik hata: {err:?}"),
        }
    }
}
