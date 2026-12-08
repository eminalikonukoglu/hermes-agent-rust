//! Güvenlik çekirdeği: politika motoru, onay akışları, sır yönetimi,
//! redaction ve audit olayları.
//!
//! Crate'in sorumluluk sınırı (docs/05 §8 + PLAN §5 "Güvenlik" bölümü):
//!
//! - [`allowlist::FsAllowlist`] — dosya sistemi glob allowlist'i (dep'siz,
//!   sözcük düzeyi eşleme; symlink çözümlemesi çağuranın işidir).
//! - [`egress::NetworkEgress`] — ağ çıkış (egress) host allowlist/denylist'i.
//! - [`policy::ExecutionPolicy`] — [`RiskClass`](hermes_core::RiskClass) →
//!   [`Decision`] matrisi; [`policy::PolicyEngine`] üç kapıyı tek noktadan
//!   birleştirir.
//! - [`approval`] — onay akışının son noktası: [`approval::ApprovalHandler`]
//!   trait'i + [`approval::AutoApprove`] / [`approval::DenyAll`] /
//!   [`approval::CallbackBased`] somutlaşmaları.
//! - [`secrets`] — [`secrets::SecretVault`] port'u ([`secrets::EnvSecretVault`])
//!   ve `redact_secrets` maskelermesi.
//! - [`audit`] — append-only JSONL [`audit::AuditLog`] (boyut sınırında rotasyon)
//!   ve tamper-evident zincir: [`audit::SealedAuditLog`] + [`audit::verify_audit_chain`]
//!   (PLAN §14 "Immutable audit events").
//! - [`quota`] — [`quota::ResourceQuotas`] kaynak kotaları ve enforce yardımcıları.
//!
//! Tasarım kuralları: `unsafe` yok, hiçbir ağ/process bağımlılığı yok
//! (yalnızca standart kütüphane + serde/tokio/tracing), tüm kararlar
//! [`Decision`] olarak model-dostu nedenle döner.

pub mod allowlist;
pub mod approval;
pub mod audit;
pub mod egress;
pub mod policy;
pub mod quota;
pub mod secrets;

pub use allowlist::{FsAllowlist, PolicyError};
pub use approval::{
    ApprovalHandler, ApprovalRequest, ApprovalVerdict, AutoApprove, CallbackBased, DenyAll,
};
pub use audit::{
    AuditEvent, AuditLog, CHAIN_GENESIS, ChainReport, DEFAULT_MAX_FILE_BYTES, SealedAuditLog,
    SealedEntry, verify_audit_chain,
};
pub use egress::{EgressDefault, NetworkEgress};
pub use policy::{Decision, ExecutionPolicy, MediumAction, PolicyEngine};
pub use quota::{QuotaDecision, QuotaKind, QuotaState, ResourceQuotas};
pub use secrets::{EnvSecretVault, SecretRules, SecretVault, mask_value, redact_secrets};

/// Redaction yer tutucusu (bu crate'in tüm maskelermeleri bu sabiti yazar).
pub const REDACTED: &str = "[REDACTED]";

/// Test yardımcıları (yalnızca test derlemelerinde): geçici dizin + `must`.
#[cfg(test)]
pub(crate) mod test_support {
    /// Benzersiz geçici dizin; drop'ta en iyi çabayla silinir.
    /// (`tempfile` bağımlılığı eklememek için hermes-tools ile aynı şablon.)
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
                    "hermes-sec-test-{}-{nanos}-{attempt}",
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
