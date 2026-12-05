//! Planlayıcı hata tipi.

use hermes_scheduler::dag::SchedulerError;

/// Plan üretim hataları.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlannerError {
    /// Prompt boş veya yalnız boşluk; plan üretilemez.
    #[error("görev metni boş: ayrıştırılacak adım yok")]
    EmptyPrompt,
    /// Plan, scheduler'ın `TaskDAG` sözleşmesini ihlal ediyor
    /// (bilinmeyen bağımlılık, döngü veya çift düğüm id'si).
    #[error("plan DAG sözleşmesini ihlal ediyor: {0}")]
    Dag(#[from] SchedulerError),
    /// LLM planlama backend'i başarısız oldu (mock dahil; mesaj taşınır).
    #[error("planlama backend'i başarısız: {0}")]
    Backend(String),
}
