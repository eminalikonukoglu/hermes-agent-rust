//! [`AgentRunner`] sözleşmesi: orkestratörün çalıştırdığı birim.
//!
//! docs/09 §12'deki trait sözleşmesinin v0 somutlaşması: orkestratör,
//! hermetik "agent"ı ancak bu trait üzerinden görür. İki gerçekleme ship edilir:
//! - [`crate::mock::MockAgentRunner`] — offline testler için script'li mock (LLM yok),
//! - [`crate::adapter::HermesAgentRunner`] — hermes-agent'ın public turn API'sini
//!   ([`hermes_agent::turn_loop::run_simple_turn`]) çağıran gerçek adaptör.
//!
//! Sözleşme kuralları:
//! - `run` bir **denemeyi** temsil etmez; runner hata dönerse retry politikası
//!   [`crate::orchestrator::OrchestrationPolicy`] içinde kalır ve aynı
//!   [`StepContext`] (bütçe sayacı + cancel kanalı dahil) yeniden kullanılır.
//! - Runner, [`StepContext::pending_cancel`] / `ctx.cancel` üzerinden ve
//!   `ctx.token` üzerinden iptale saygı **zorundadır**; iptal hiyerarşisi
//!   (adım → swarm) orkestratörün sorumluluğudur.
//! - Bütçe: runner, turn başına [`BudgetHandle::try_charge`] çağırır; limit
//!   aşılırsa **erken durup** kısmi çıktıyla `Ok` döner
//!   ([`StepOutcome::stopped_early`]) — sonuç çöpe gitmez, DAG devam eder.

use std::collections::BTreeMap;

use async_trait::async_trait;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::budget::BudgetHandle;
use crate::bus::TaggedEvent;
use crate::spec::{StepId, SubagentSpec};

/// Agent'ın orkestratöre aktardığı ilerleme olayı (agent → orkestratör yönü).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProgressEvent {
    /// Serbest metin ilerleme notu (UI/log).
    Note {
        /// Not metni.
        note: String,
    },
    /// Bir turn tamamlandı; `completed` toplam tamamlanan turn sayısıdır.
    TurnCompleted {
        /// Toplam tamamlanan turn sayısı.
        completed: u32,
    },
    /// Retry planlandı; `attempt` yeni denenen (başarısız) deneme numarasıdır.
    RetryScheduled {
        /// Başarısız olan deneme numarası (1'den başlar).
        attempt: u32,
        /// Başarısızlığın nedeni.
        detail: String,
    },
}

/// İptal gerekçesi (docs/09 §9 `CancelReason`un v0 alt kümesi).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CancelReason {
    /// Kullanıcı/operator talebi.
    UserRequest,
    /// Bütçe tükendi.
    BudgetExhausted,
    /// Bağlı olunan üst adım başarısız/iptal oldu.
    UpstreamFailed,
    /// Tüm swarm kökten iptal edildi.
    SwarmCancel,
    /// Deadline aşıldı.
    Deadline,
}

/// Orkestratör → agent iptal emri (bus'un cancel yönündeki mesaj).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CancelCommand {
    /// İptal gerekçesi.
    pub reason: CancelReason,
    /// İnsan-okur ayrıntı.
    pub detail: String,
}

/// Erken duruş sebebi: adım tamamlandı sayılır ama kısmidir.
///
/// Not: iptal erken duruş DEĞİLDİR — iptal daima `Err(StepError::Cancelled)`
/// ile bildirilir (kısmi sonuç iptalde çöpe gider, DAG downstream'i atlar).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EarlyStop {
    /// Token bütçesi tükendi.
    BudgetExhausted,
    /// Turn (iteration) sınırına takıldı.
    TurnLimit,
}

/// Başarıyla (belki kısmen) dönen adım çıktısı.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepOutcome {
    /// Aggregator'ın birleştireceği ana çıktı metni.
    pub output: String,
    /// Anahtar-değer bulguları; aggregator çelişki tespiti buradan yapar.
    pub facts: BTreeMap<String, String>,
    /// Bu adımın (tüm denemeler dahil) harcadığı token.
    pub tokens_spent: u64,
    /// Kullanılan turn sayısı.
    pub turns_used: u32,
    /// Erken duruş; `None` tamamlanmış çalışma demektir.
    pub stopped_early: Option<EarlyStop>,
}

/// Adım yürütme hatası.
///
/// [`StepError::Retryable`] retry politikasına girer; [`StepError::Permanent`]
/// ve [`StepError::Cancelled`] girmez (kalıcı başarısızlık/iptal downstream'i
/// Skipped yapar).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StepError {
    /// Geçici hata: retry politikası uygulanır.
    #[error("geçici hata: {detail}")]
    Retryable {
        /// Hata ayrıntısı.
        detail: String,
    },
    /// Kalıcı hata: ilk denemede terminal.
    #[error("kalıcı hata: {detail}")]
    Permanent {
        /// Hata ayrıntısı.
        detail: String,
    },
    /// Adım iptal edildi; retry yapılmaz.
    #[error("adım iptal edildi")]
    Cancelled,
}

/// Runner'ın denemeler arasında **korunan** yürütme bağlamı.
///
/// Yaşam döngüsü: orkestratör her adım için bir `StepContext` kurar ve retry
/// denemeleri arasında aynı bağlamı yeniden kullanır (bütçe sayacı birikir,
/// cancel kanalı kuyruğu kaybolmaz). Alanlar runner'a açıktır; runner kendi
/// loop'unu bunlar üzerine kurar.
pub struct StepContext {
    /// Çalıştırılan adımın kimliği.
    pub step_id: StepId,
    /// Başarılı bağımlı adımların çıktıları (id → metin).
    pub upstream: BTreeMap<StepId, String>,
    /// Bu adımın token bütçe kepengi.
    pub budget: BudgetHandle,
    /// Kaba iptal token'ı (adım → swarm cascade'i orkestratör tarafındadır).
    pub token: CancellationToken,
    /// İlerleme kanalı (agent → orkestratör; etiketli olay).
    pub progress: mpsc::Sender<TaggedEvent>,
    /// İptal komut kanalı (orkestratör → agent).
    pub cancel: mpsc::Receiver<CancelCommand>,
}

impl StepContext {
    /// Bekleyen iptal emrini döndürür; kanalda emir yoksa `None`.
    ///
    /// Kepenk sırası: `token` iptal edildiyse kanal boş olsa bile bir emir
    /// üretilir (sebep: token cascade'i emirsiz olabilir).
    pub fn pending_cancel(&mut self) -> Option<CancelCommand> {
        if self.token.is_cancelled() {
            return Some(CancelCommand {
                reason: CancelReason::SwarmCancel,
                detail: "iptal token'ı tetiklendi".to_owned(),
            });
        }
        let mut last = None;
        while let Ok(command) = self.cancel.try_recv() {
            last = Some(command);
        }
        last
    }

    /// Serbest metin ilerleme notu gönderir (en iyisi eder; kuyruk doluysa düşer).
    pub fn note(&self, note: impl Into<String>) {
        self.emit(ProgressEvent::Note { note: note.into() });
    }

    /// Turn tamamlanma bildirimi gönderir (en iyisi eder).
    pub fn turn_completed(&self, completed: u32) {
        self.emit(ProgressEvent::TurnCompleted { completed });
    }

    /// Etiketli olay gönderir (en iyisi eder; kuyruk doluysa sessizce düşer —
    /// bounded kanal ilkesi, docs/09 §6.2).
    pub fn emit(&self, event: ProgressEvent) {
        let _ = self.progress.try_send(TaggedEvent {
            step: self.step_id.clone(),
            event,
        });
    }
}

/// Orkestratörün çalıştırdığı birim.
///
/// `spec` değere göre verilir (runner kendi kopyasını saklayabilir);
/// `ctx` ise referansla verilir — retry denemeleri arasında bütçe sayacı ve
/// cancel kanalının yaşamaya devam etmesi için.
#[async_trait]
pub trait AgentRunner: Send + Sync {
    /// Bir subagent adımını yürütür.
    ///
    /// Başarı (kısmi dahil) `Ok(StepOutcome)`, yeniden denenebilir hata
    /// `Err(StepError::Retryable)`, kalıcı hata `Err(StepError::Permanent)`,
    /// iptal `Err(StepError::Cancelled)` ile bildirilir.
    async fn run(
        &self,
        spec: SubagentSpec,
        ctx: &mut StepContext,
    ) -> Result<StepOutcome, StepError>;
}
