//! Terminal backend'lerinin ortak sözleşmesi (docs/10-adapters.md §5.2, Phase 1 daraltması).
//!
//! docs/10'un tam `TerminalBackend` sözleşmesi (`execute` + `spawn`/`attach`/
//! `stop_process`/`fetch_file`/`exec_prefix` + `Lifecycle` süpertipi) Phase 2'nin
//! `hermes-terminal-api` crate'ine aittir; bu crate Phase 1'de **spawn-per-call +
//! PTY'siz** daraltılmış çekirdek sözleşmeyi taşır (görev kararı):
//!
//! - [`TerminalBackend::exec`]: ön planda komut çalıştırma (request/response).
//! - [`TerminalBackend::health`]/[`TerminalBackend::shutdown`]: yaşam döngüsü
//!   iskeleti (`Lifecycle`'ın Phase 1 alt kümesi; `suspend` ve `start` Phase 2).
//!
//! Hata taksonomisi docs/10 §3.4'ün daraltılmış hâlidir ([`TerminalError`]):
//! Policy reddi retry edilemez, kalan hatalar altyapı/I-O sınıfıdır.

use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::stream::MAX_STREAM_BYTES;

/// Yeni bir `exec` çağrısı için varsayılan zaman aşımı.
pub const DEFAULT_EXEC_TIMEOUT: Duration = Duration::from_secs(30);

/// Backend'in çalışabilirlik durumu (docs/10 §3.2 `Health`'in Phase 1 hâli).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Health {
    /// Backend yeni `exec` kabul eder.
    Ready,
    /// Çalışıyor ama sınırlı; `reason` insan-okur açıklamadır (ör. "PATH çözümlenemedi").
    Degraded {
        /// Kısıtlamanın insan-okur nedeni.
        reason: String,
    },
    /// `shutdown` sonrası: backend yeni `exec` KABUL ETMEZ.
    Stopped,
}

/// Çalıştırılacak komutun tanımı.
///
/// `env_allow` **beyaz liste**dir: çocuğa geçecek env, varsayılan temiz çekirdek seti
/// (bkz. `native::base_env_keys`) + bu listede adı geçen ve üst süreçte bulunan
/// değişkenlerle sınırlıdır (docs/10 §5.3 env politikası, §14 secret redaction).
#[derive(Debug, Clone)]
pub struct ExecSpec {
    /// Çalıştırılabilir program (PATH üzerinden çözümlenir; örn. `bash`, `cmd`).
    pub program: String,
    /// Programa aktarılacak bağımsız değişkenler.
    pub args: Vec<String>,
    /// Çalışma dizini; `None` ise backend'in çalışma kökü kullanılır.
    /// Kök dışına çözümlenen her yol [`TerminalError::Policy`] ile reddedilir.
    pub cwd: Option<PathBuf>,
    /// Üst süreçten çocuğa geçebilecek ek env değişkenlerinin adları (beyaz liste).
    pub env_allow: Vec<String>,
    /// Zaman aşımı; dolunca süreç sonlandırılır ve `ExecResult::timed_out` işaretlenir.
    pub timeout: Duration,
    /// stdout ring buffer üst sınırı (docs/10 §5.7 bounded output).
    pub stdout_limit: usize,
    /// stderr ring buffer üst sınırı (docs/10 §5.7 bounded output).
    pub stderr_limit: usize,
    /// İptal sinyali (docs/10 §3.6 `OpCtx.cancel` portu; ToolExecContext'ten taşınır).
    /// Tetiklenince süreç sonlandırılır ve `ExecResult::exit_code` `None` döner.
    pub cancel: CancellationToken,
}

impl ExecSpec {
    /// Varsayılanlarla (30 sn timeout, 1 MiB akış sınırları, yeni cancel token)
    /// yeni bir spec oluşturur.
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            env_allow: Vec::new(),
            timeout: DEFAULT_EXEC_TIMEOUT,
            stdout_limit: MAX_STREAM_BYTES,
            stderr_limit: MAX_STREAM_BYTES,
            cancel: CancellationToken::new(),
        }
    }
}

/// Bir `exec` çağrısının sonucu (docs/10 §5.2 `ExecResult`'ın Phase 1 hâli).
///
/// `stdout`/`stderr`, ring buffer sınırı aşılırsa **tail** içerir; atılan toplam
/// byte `stdout_dropped`/`stderr_dropped` üzerinden raporlanır (ToolOutput::Truncated
/// eşlemesi için). `exit_code`, süreç doğal çıkışında `Some`; timeout/cancel/
/// sinyal-öldürmede `None` olur.
#[derive(Debug, Clone)]
pub struct ExecResult {
    /// Çıkış kodu; timeout/cancel/sinyal durumlarında `None`.
    pub exit_code: Option<i32>,
    /// stdout içeriğinin (sınırlıysa) son bölümü.
    pub stdout: String,
    /// stderr içeriğinin (sınırlıysa) son bölümü.
    pub stderr: String,
    /// Süreç başlangıcından toplanmış sonuca kadar geçen süre (milisaniye).
    pub duration_ms: u64,
    /// Zaman aşımı nedeniyle mi sonlandırıldı?
    pub timed_out: bool,
    /// stdout'ta baştan atılan byte sayısı (0 = tam çıktı).
    pub stdout_dropped: u64,
    /// stderr'de baştan atılan byte sayısı (0 = tam çıktı).
    pub stderr_dropped: u64,
}

/// Backend hata taksonomisi (docs/10 §3.4'ün Phase 1 daraltması).
#[derive(Debug, thiserror::Error)]
pub enum TerminalError {
    /// Politika reddi — retry ASLA edilmez (cwd allowlist vb.).
    #[error("politika reddi [{rule}]: {detail}")]
    Policy {
        /// İhlal edilen kuralın adı (audit/event kaydı için).
        rule: &'static str,
        /// İnsan-okur açıklama.
        detail: String,
    },
    /// Çağıran iptal etti (`OpCtx.cancel`).
    #[error("işlem iptal edildi")]
    Cancelled,
    /// Backend `shutdown` edilmiş; yeniden başlatma gerekir.
    #[error("backend durdurulmuş (shutdown)")]
    BackendStopped,
    /// Altyapı/G/Ç hatası (spawn başarısız, pipe yok vb.).
    #[error("g/ç hatası: {0}")]
    Io(#[from] std::io::Error),
}

impl TerminalError {
    /// Hata politika-redii sınıfında mı? (ToolOutput::Rejected eşlemesi için.)
    pub fn is_policy(&self) -> bool {
        matches!(self, TerminalError::Policy { .. })
    }
}

/// Tüm terminal backend'lerinin ortak sözleşmesi (Phase 1 daraltması; bkz. modül docs).
///
/// Backend'ler durum içermez ya da içerdikleri durumu kendi içinde korur;
/// her `exec` çağrısı bağımsızdır (spawn-per-call modeli, docs/10 §5.1).
#[async_trait]
pub trait TerminalBackend: Send + Sync {
    /// Backend kimliği (config-driven seçim ve log korelasyonu için; örn. `"native"`).
    fn id(&self) -> &str;

    /// Ön planda komut çalıştırır; toplanmış çıktı + çıkış kodu döndürür.
    async fn exec(&self, cmd: ExecSpec) -> anyhow::Result<ExecResult>;

    /// Backend'in çalışabilirlik durumu.
    async fn health(&self) -> Health;

    /// Backend'i durdurur. İdempotent olmak ZORUNDADIR (docs/10 §3.2 shutdown sözleşmesi).
    async fn shutdown(&self);
}
