//! [`Orchestrator`]: plan girişini DAG'e çevirip paralel delegation ile
//! süren orkestrasyon çekirdeği (docs/09 §4/§12, PLAN §9'un v0 karşılığı).
//!
//! Çalışma modeli:
//!
//! ```text
//! PlanDagInput ──▶ TaskDAG (hermes-scheduler, Kahn) ──▶ dalga dalga spawn
//!     │                 │
//!     │                 └── hazır küme: bağımlılıkları tamamlanmış Pending adımlar
//!     ▼
//! JoinSet + Semaphore (max_concurrency) ──▶ AgentRunner::run (tokio task)
//!     │                                        │
//!     │  agent → orkestratör: progress (mpsc)  │
//!     │  orkestratör → agent: cancel (mpsc)    │
//!     ▼                                        ▼
//! ResultAggregator (merge + conflict) ──▶ OrchestrationReport
//! ```
//!
//! Sözleşmeler:
//! - **Sıra:** bağımlı adım, tüm bağımlılıkları `Succeeded` olmadan koşmaz;
//!   bağımlılık çıktıları [`crate::runner::StepContext::upstream`] ile taşınır.
//! - **Paralellik:** bağımsız adımlar `tokio::task::JoinSet` ile eşzamanlı koşar;
//!   [`Semaphore`] [`OrchestrationPolicy::max_concurrency`] tavanını sayar.
//! - **Bütçe:** token tavanını aşan agent erken durur (kısmi çıktı saklanır),
//!   DAG devam eder; uyarı rapora yazılır.
//! - **Recovery:** geçici hata retry_backoff ile en fazla `max_retries` kez
//!   yeniden denenir; kalıcı başarısızlıkta downstream adımlar `Skipped` olur
//!   ve raporda gerekçesiyle listelenir.
//! - **İptal:** tek adım iptali yalnız o adımı ve downstream'ini etkiler;
//!   kök iptal (token ağacı cascade'i) tüm swarm'ı kapatır.
//! - **Derinlik:** v0'da subagent-in-subagent yasaktır —
//!   [`MAX_ORCHESTRATION_DEPTH`] = 1; politika bunu üretim anında zorlar.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use hermes_scheduler::dag::{SchedulerError, TaskDAG, TaskNode};
use thiserror::Error;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use tracing::{debug, warn};

use crate::aggregate::{MergeStrategy, ResultAggregator};
use crate::budget::BudgetHandle;
use crate::bus::{InterAgentBus, PROGRESS_CAPACITY, StepChannel, TaggedEvent};
use crate::runner::{
    AgentRunner, CancelCommand, CancelReason, EarlyStop, ProgressEvent, StepContext, StepError,
    StepOutcome,
};
use crate::spec::{PlanDagInput, StepId, SubagentSpec};

/// Raporda saklanacak azami ilerleme olayı sayısı; taşanlar en eskiden atılır.
const MAX_PROGRESS_EVENTS: usize = 512;

/// v0 orkestrasyon derinliği: tek seviye delegation (subagent-in-subagent yasak).
pub const MAX_ORCHESTRATION_DEPTH: u32 = 1;

/// Orkestrasyon hata tipi.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum OrchestratorError {
    /// Plan grafiği geçersiz (duplicate id, bilinmeyen bağımlılık veya döngü).
    /// Geçersiz plan hiç yarı yolda bırakılmaz (docs/09 §4.1).
    #[error("plan geçersiz: {0}")]
    InvalidPlan(#[from] SchedulerError),
    /// Politika alanları geçersiz.
    #[error("politika geçersiz: {0}")]
    InvalidPolicy(String),
    /// Bir runner task'ı panikledi; tüm koşu hata ile kapatılır (runner'lar
    /// panikleyemez — bu bir programlama hatasıdır).
    #[error("runner panikledi: {0}")]
    RunnerPanic(String),
}

/// Orkestrasyon politika parametreleri.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestrationPolicy {
    /// Eşzamanlı çalışan azami adım sayısı ([`Semaphore`] ile sayılır).
    pub max_concurrency: usize,
    /// İlk çalıştırmaya ek yeniden deneme sayısı (geçici hatalar için).
    pub max_retries: u32,
    /// Denemeler arası bekleme (testlerde `Duration::ZERO`).
    pub retry_backoff: Duration,
    /// Maksimum delegation derinliği; v0'da yalnız 1 olabilir.
    pub max_depth: u32,
}

impl Default for OrchestrationPolicy {
    fn default() -> Self {
        Self {
            max_concurrency: 4,
            max_retries: 0,
            retry_backoff: Duration::ZERO,
            max_depth: MAX_ORCHESTRATION_DEPTH,
        }
    }
}

impl OrchestrationPolicy {
    /// Retry politikasını ayarlar.
    #[must_use]
    pub const fn with_retries(mut self, max_retries: u32, retry_backoff: Duration) -> Self {
        self.max_retries = max_retries;
        self.retry_backoff = retry_backoff;
        self
    }

    /// Politika alanlarını doğrular: tavan pozitif, derinlik v0 kuralında.
    pub fn validate(&self) -> Result<(), OrchestratorError> {
        if self.max_concurrency == 0 {
            return Err(OrchestratorError::InvalidPolicy(
                "max_concurrency en az 1 olmalı".to_owned(),
            ));
        }
        if self.max_depth != MAX_ORCHESTRATION_DEPTH {
            return Err(OrchestratorError::InvalidPolicy(format!(
                "v0'da max_depth yalnız {MAX_ORCHESTRATION_DEPTH} olabilir (subagent-in-subagent yasak); istenen: {}",
                self.max_depth
            )));
        }
        Ok(())
    }
}

/// Swarm genel sonucu (docs/09 §10 `SwarmStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SwarmStatus {
    /// Tüm adımlar başarılı.
    Success,
    /// Bazı adımlar başarılı, bazıları başarısız/atlandı/iptal.
    Partial,
    /// Hiçbir adım başarılı olmadı (iptal dışı).
    Failed,
    /// Kökten iptal (veya hiçbir başarı olmadan iptal).
    Cancelled,
}

/// Tek adımın rapordaki durumu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StepStatus {
    /// Başarılı (erken duruş dahil; ayrıntı `stopped_early`'de).
    Succeeded,
    /// Kalıcı başarısızlık (tüm denemeler tükendi).
    Failed,
    /// Bağımlılık zinciri yüzünden hiç koşmadı.
    Skipped,
    /// İptal edildi.
    Cancelled,
}

/// Rapordaki tek adım kaydı.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepReport {
    /// Adım kimliği.
    pub id: StepId,
    /// Adımın rolü.
    pub role: String,
    /// Terminal durum.
    pub status: StepStatus,
    /// Toplam deneme sayısı (ilk çalıştırma dahil).
    pub attempts: u32,
    /// Harcanan token (başarılı denemelerin kullanımı).
    pub tokens_spent: u64,
    /// Kullanılan turn sayısı.
    pub turns_used: u32,
    /// Çıktı metni (başarılıysa).
    pub output: Option<String>,
    /// Bulgular (aggregasyon girdisi).
    pub facts: BTreeMap<String, String>,
    /// Erken duruş sebebi.
    pub stopped_early: Option<EarlyStop>,
    /// Kalıcı hata metni.
    pub error: Option<String>,
    /// Atlama gerekçesi (downstream skip).
    pub skip_reason: Option<String>,
}

/// Orkestrasyon raporu (docs/09 §10 `SwarmReport`un v0 karşılığı).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestrationReport {
    /// Genel sonuç.
    pub status: SwarmStatus,
    /// Adım başına rapor (id sıralı).
    pub steps: BTreeMap<StepId, StepReport>,
    /// Başarılı çıktıların topolojik sıralı birleşimi.
    pub merged_output: String,
    /// Fact çelişkileri (çözüm kullanıcıya ertelenir).
    pub conflicts: Vec<crate::aggregate::ConflictNote>,
    /// Tüm başarılı adımların toplam token harcaması.
    pub total_tokens: u64,
    /// Uyarılar (erken duruşlar, atlamalar, kırpılmış ilerleme …).
    pub warnings: Vec<String>,
    /// İlerleme olay akışı (en fazla [`MAX_PROGRESS_EVENTS`] kayıt).
    pub progress: Vec<TaggedEvent>,
}

/// Çalışan orkestrasyonu dışarıdan kontrol etmek için uzak kumanda.
///
/// `Clone`: aynı kumanda birden çok gözlemciden kullanılabilir.
#[derive(Clone)]
pub struct ControlRemote {
    root: CancellationToken,
    step_tx: tokio::sync::mpsc::Sender<StepId>,
}

impl ControlRemote {
    /// Tek bir adımın iptalini talep eder (kuyruk doluysa `false`).
    ///
    /// Talep orkestratör tarafından adımın token'ına ve bus cancel kanalına
    /// çevrilir; henüz spawn edilmemiş adım için talep bekletilir.
    pub fn cancel_step(&self, step: &StepId) -> bool {
        self.step_tx.try_send(step.clone()).is_ok()
    }

    /// Tüm swarm'ı iptal eder: kök token iptali, tüm adım token'larına cascade olur.
    pub fn cancel_root(&self) {
        self.root.cancel();
    }
}

/// Orkestratöre verilen kontrol ucu ([`control_pair`] ile üretilir).
#[derive(Debug)]
pub struct RunControl {
    root: CancellationToken,
    step_rx: tokio::sync::mpsc::Receiver<StepId>,
}

impl RunControl {
    /// Dış kontrol istemeyen çağıranlar için yalıtılmış kontrol: uzak kumanda
    /// hemen düşürülür, kök token asla iptal edilmez.
    #[must_use]
    pub fn detached() -> Self {
        let (control, _remote) = control_pair();
        control
    }
}

/// Kontrol çifti üretir: `(orkestratöre verilen, çağıranın uzak kumandası)`.
#[must_use]
pub fn control_pair() -> (RunControl, ControlRemote) {
    let (step_tx, step_rx) = tokio::sync::mpsc::channel(16);
    let root = CancellationToken::new();
    (
        RunControl {
            root: root.clone(),
            step_rx,
        },
        ControlRemote { root, step_tx },
    )
}

/// Wrapper task'ın orkestratöre döndürdüğü terminal sonuç.
#[derive(Debug)]
enum StepRunResult {
    /// Başarı (kısmi dahil) + toplam deneme sayısı.
    Done(Box<StepOutcome>, u32),
    /// Tüm denemeler tükendi.
    FailedPermanent {
        /// Son hatanın ayrıntısı.
        detail: String,
        /// Toplam deneme sayısı.
        attempts: u32,
    },
    /// İptal.
    Cancelled,
}

/// Adımın anlık durumu (rapor statülerine `build_report`ta çevrilir).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum StepState {
    #[default]
    Pending,
    Running,
    Succeeded,
    Failed,
    Skipped,
    Cancelled,
}

/// Adımın koşu boyunca biriken muhasebe kaydı.
#[derive(Debug, Clone, Default)]
struct StepAccount {
    role: String,
    state: StepState,
    attempts: u32,
    tokens_spent: u64,
    turns_used: u32,
    output: Option<String>,
    facts: BTreeMap<String, String>,
    stopped_early: Option<EarlyStop>,
    error: Option<String>,
    skip_reason: Option<String>,
}

/// Orkestratör: plan girişini DAG'e çevirip [`AgentRunner`] üzerinden sürer.
pub struct Orchestrator {
    runner: Arc<dyn AgentRunner>,
    policy: OrchestrationPolicy,
}

impl std::fmt::Debug for Orchestrator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Orchestrator").finish_non_exhaustive()
    }
}

impl Orchestrator {
    /// Runner ve politika ile orkestratör kurar; politika anında doğrulanır.
    pub fn new(
        runner: Arc<dyn AgentRunner>,
        policy: OrchestrationPolicy,
    ) -> Result<Self, OrchestratorError> {
        policy.validate()?;
        Ok(Self { runner, policy })
    }

    /// Planı çalıştırır ve raporu döndürür.
    ///
    /// Tek async task içinde event-pompasıyla sürer: spawn edilen her adım bir
    /// `JoinSet` üyesidir; ilerleme olayları bus üzerinden, terminal sonuçlar
    /// `join_next` üzerinden akar.
    pub async fn run(
        &self,
        plan: PlanDagInput,
        mut control: RunControl,
    ) -> Result<OrchestrationReport, OrchestratorError> {
        let mut specs: BTreeMap<StepId, SubagentSpec> = BTreeMap::new();
        let mut nodes: Vec<TaskNode> = Vec::new();
        for step in &plan.steps {
            if specs.contains_key(&step.spec.id) {
                return Err(OrchestratorError::InvalidPlan(
                    SchedulerError::DuplicateNode(step.spec.id.clone()),
                ));
            }
            specs.insert(step.spec.id.clone(), step.spec.clone());
            nodes.push(TaskNode::new(step.spec.id.clone(), step.depends_on.clone()));
        }
        let mut dag = TaskDAG::from_nodes(nodes)?;
        let mut dependents: BTreeMap<StepId, Vec<StepId>> = BTreeMap::new();
        for step in &plan.steps {
            for dep in &step.depends_on {
                dependents
                    .entry(dep.clone())
                    .or_default()
                    .push(step.spec.id.clone());
            }
        }

        let root = control.root.clone();
        let semaphore = Arc::new(Semaphore::new(self.policy.max_concurrency));
        let (bus, mut progress_rx) = InterAgentBus::new(PROGRESS_CAPACITY);

        let mut accounts: BTreeMap<StepId, StepAccount> = specs
            .iter()
            .map(|(id, spec)| {
                (
                    id.clone(),
                    StepAccount {
                        role: spec.role.clone(),
                        state: StepState::Pending,
                        ..StepAccount::default()
                    },
                )
            })
            .collect();
        let mut step_tokens: BTreeMap<StepId, CancellationToken> = BTreeMap::new();
        let mut pending_cancels: BTreeSet<StepId> = BTreeSet::new();
        let mut join_set: JoinSet<(StepId, StepRunResult)> = JoinSet::new();
        let mut progress_log: VecDeque<TaggedEvent> = VecDeque::new();
        let mut progress_truncated = false;
        let mut root_cancelled = false;
        let mut warnings: Vec<String> = Vec::new();

        loop {
            let pending_exists = accounts
                .values()
                .any(|account| account.state == StepState::Pending);
            if join_set.is_empty() && !pending_exists {
                break;
            }

            if !root_cancelled {
                let ready: Vec<StepId> = dag
                    .ready_set()
                    .into_iter()
                    .filter(|id| {
                        accounts
                            .get(id)
                            .is_some_and(|account| account.state == StepState::Pending)
                    })
                    .collect();
                for id in &ready {
                    let Some(spec) = specs.get(id).cloned() else {
                        continue;
                    };
                    let step_token = if pending_cancels.remove(id) {
                        let token = root.child_token();
                        token.cancel();
                        token
                    } else {
                        root.child_token()
                    };
                    let upstream = build_upstream(&dag, id, &accounts);
                    let channel = bus.open_channel(id);
                    if let Some(account) = accounts.get_mut(id) {
                        account.state = StepState::Running;
                    }
                    step_tokens.insert(id.clone(), step_token.clone());
                    join_set.spawn(execute_step(
                        self.runner.clone(),
                        self.policy.clone(),
                        spec,
                        upstream,
                        step_token,
                        channel,
                        semaphore.clone(),
                    ));
                    debug!(step = %id, "adım spawn edildi");
                }
            } else {
                for account in accounts.values_mut() {
                    if account.state == StepState::Pending {
                        account.state = StepState::Cancelled;
                        warnings.push("adım kök iptal nedeniyle başlatılamadı".to_owned());
                    }
                }
            }

            if join_set.is_empty() {
                if !pending_exists {
                    break;
                }
                // Defansif: çalışan yok, spawn edilebilir de yok — zincir ilerlemiyor.
                for account in accounts.values_mut() {
                    if account.state == StepState::Pending {
                        account.state = StepState::Skipped;
                        let reason = "bağımlılık zinciri ilerlemeyi durdurdu".to_owned();
                        account.skip_reason = Some(reason.clone());
                        warnings.push(format!("adım atlandı: {reason}"));
                    }
                }
                continue;
            }

            tokio::select! {
                biased;
                _ = root.cancelled(), if !root_cancelled => {
                    root_cancelled = true;
                    bus.try_send_cancel_all(CancelCommand {
                        reason: CancelReason::SwarmCancel,
                        detail: "kök iptal".to_owned(),
                    });
                    warn!("swarm kökten iptal edildi; çalışan adımlar graceful kapanacak");
                }
                Some(id) = control.step_rx.recv() => {
                    request_step_cancel(
                        &id,
                        &bus,
                        &step_tokens,
                        &mut accounts,
                        &mut pending_cancels,
                    );
                }
                finished = join_set.join_next(), if !join_set.is_empty() => {
                    match finished {
                        Some(Ok((id, result))) => {
                            apply_result(
                                &mut accounts,
                                &mut dag,
                                &dependents,
                                &id,
                                result,
                                &mut warnings,
                            );
                            bus.close_channel(&id);
                            step_tokens.remove(&id);
                        }
                        Some(Err(join_error)) => {
                            // Runner panikledi: programlama hatası; tüm koşu düşer.
                            // Dönüşte join_set drop edilir ve kalan task'lar abort olur.
                            control.root.cancel();
                            return Err(OrchestratorError::RunnerPanic(format!(
                                "runner task panikledi: {join_error}"
                            )));
                        }
                        // guard gereği ulaşılmaz; yine de döngüyü sürdür
                        None => continue,
                    }
                }
                tagged = progress_rx.recv() => {
                    if let Some(tagged) = tagged {
                        if progress_log.len() >= MAX_PROGRESS_EVENTS {
                            progress_log.pop_front();
                            progress_truncated = true;
                        }
                        progress_log.push_back(tagged);
                    }
                }
            }
        }

        // Son ilerleme olaylarını da topla (break anında kuyrukta kalmış olabilir).
        while let Ok(tagged) = progress_rx.try_recv() {
            if progress_log.len() >= MAX_PROGRESS_EVENTS {
                progress_log.pop_front();
                progress_truncated = true;
            }
            progress_log.push_back(tagged);
        }

        // Agregasyon: başarılı çıktılar topolojik sırayla birleştirilir.
        let topo = match dag.topological_order() {
            Ok(order) => order,
            Err(err) => {
                // Kanıtlanmış graf; teorik olarak ulaşılmaz. Sessiz geçmek
                // yerine birleştirmeyi id sırasıyla sürdürür ve uyarı yazar.
                warn!(error = %err, "topolojik sıra beklenmedik şekilde hata verdi");
                Vec::new()
            }
        };
        let mut aggregator = ResultAggregator::new();
        for (id, account) in &accounts {
            if account.state != StepState::Succeeded {
                continue;
            }
            if let Some(output) = &account.output {
                aggregator.accept(id.clone(), output.clone(), account.facts.clone());
            }
            if let Some(early) = account.stopped_early {
                warnings.push(format!(
                    "adım '{id}' erken durdu ({early:?}); kısmi çıktı korundu"
                ));
            }
        }
        let aggregation = aggregator.finalize(&topo, MergeStrategy::Concat);

        if progress_truncated {
            warnings.push(format!(
                "ilerleme kaydı {MAX_PROGRESS_EVENTS} olayla sınırlandı (en eski olaylar atıldı)"
            ));
        }

        let total = accounts.len();
        let succeeded = accounts
            .values()
            .filter(|account| account.state == StepState::Succeeded)
            .count();
        let status = if total == 0 || succeeded == total {
            SwarmStatus::Success
        } else if root_cancelled {
            SwarmStatus::Cancelled
        } else if succeeded > 0 {
            SwarmStatus::Partial
        } else if accounts
            .values()
            .any(|account| account.state == StepState::Cancelled)
        {
            SwarmStatus::Cancelled
        } else {
            SwarmStatus::Failed
        };

        let steps = accounts
            .iter()
            .map(|(id, account)| {
                (
                    id.clone(),
                    StepReport {
                        id: id.clone(),
                        role: account.role.clone(),
                        status: match account.state {
                            StepState::Succeeded => StepStatus::Succeeded,
                            StepState::Failed => StepStatus::Failed,
                            StepState::Skipped => StepStatus::Skipped,
                            StepState::Cancelled => StepStatus::Cancelled,
                            StepState::Pending | StepState::Running => {
                                // koşu döngüsü terminal olmayanları bırakmaz;
                                // teorik durum raporda Failed olarak görünür.
                                StepStatus::Failed
                            }
                        },
                        attempts: account.attempts,
                        tokens_spent: account.tokens_spent,
                        turns_used: account.turns_used,
                        output: account.output.clone(),
                        facts: account.facts.clone(),
                        stopped_early: account.stopped_early,
                        error: account.error.clone(),
                        skip_reason: account.skip_reason.clone(),
                    },
                )
            })
            .collect();

        Ok(OrchestrationReport {
            status,
            steps,
            merged_output: aggregation.merged_output,
            conflicts: aggregation.conflicts,
            total_tokens: accounts.values().map(|account| account.tokens_spent).sum(),
            warnings,
            progress: progress_log.into_iter().collect(),
        })
    }
}

/// Adımı iptal talebini ilgili kanala/token'a çevirir.
fn request_step_cancel(
    step: &StepId,
    bus: &InterAgentBus,
    step_tokens: &BTreeMap<StepId, CancellationToken>,
    accounts: &mut BTreeMap<StepId, StepAccount>,
    pending_cancels: &mut BTreeSet<StepId>,
) {
    let state = accounts.get(step).map(|account| account.state.clone());
    match state {
        Some(StepState::Pending) => {
            pending_cancels.insert(step.clone());
            debug!(step = %step, "henüz spawn edilmemiş adım için iptal bekletildi");
        }
        Some(StepState::Running) => {
            if let Some(token) = step_tokens.get(step) {
                token.cancel();
            }
            let delivered = bus.try_send_cancel(
                step,
                CancelCommand {
                    reason: CancelReason::UserRequest,
                    detail: "adım iptal talebi".to_owned(),
                },
            );
            if !delivered {
                // tipik yol tıkandı/kapandı; token cascade'i garantidir
                warn!(step = %step, "cancel emri kanala girmedi; token yolu devrede");
            }
        }
        Some(_) => {
            debug!(step = %step, "terminal durumdaki adım için iptal yok sayıldı");
        }
        None => {
            debug!(step = %step, "bilinmeyen adım için iptal yok sayıldı");
        }
    }
}

/// Terminal sonucu muhasebeye işler; kalıcı başarısızlık/iptalde downstream'i atlar.
fn apply_result(
    accounts: &mut BTreeMap<StepId, StepAccount>,
    dag: &mut TaskDAG,
    dependents: &BTreeMap<StepId, Vec<StepId>>,
    id: &StepId,
    result: StepRunResult,
    warnings: &mut Vec<String>,
) {
    match result {
        StepRunResult::Done(outcome, attempts) => {
            if let Some(account) = accounts.get_mut(id) {
                account.state = StepState::Succeeded;
                account.attempts = attempts;
                account.tokens_spent = outcome.tokens_spent;
                account.turns_used = outcome.turns_used;
                account.output = Some(outcome.output.clone());
                account.facts = outcome.facts.clone();
                account.stopped_early = outcome.stopped_early;
            }
            if let Err(err) = dag.mark_done(id) {
                warn!(step = %id, error = %err, "mark_done beklenmedik şekilde hata verdi");
            }
        }
        StepRunResult::FailedPermanent { detail, attempts } => {
            if let Some(account) = accounts.get_mut(id) {
                account.state = StepState::Failed;
                account.attempts = attempts;
                account.error = Some(detail.clone());
            }
            warnings.push(format!(
                "adım '{id}' {attempts} denemede kalıcı başarısız: {detail}"
            ));
            skip_dependents(
                accounts,
                dependents,
                id,
                format!("üst adım '{id}' kalıcı başarısız oldu"),
                warnings,
            );
        }
        StepRunResult::Cancelled => {
            if let Some(account) = accounts.get_mut(id) {
                account.state = StepState::Cancelled;
            }
            skip_dependents(
                accounts,
                dependents,
                id,
                format!("üst adım '{id}' iptal edildi"),
                warnings,
            );
        }
    }
}

/// Kalıcı başarısız/iptal adımın tüm transitive dependent'larını Skipped yapar.
fn skip_dependents(
    accounts: &mut BTreeMap<StepId, StepAccount>,
    dependents: &BTreeMap<StepId, Vec<StepId>>,
    source: &StepId,
    reason: String,
    warnings: &mut Vec<String>,
) {
    let mut queue: Vec<StepId> = dependents.get(source).cloned().unwrap_or_default();
    while let Some(next) = queue.pop() {
        let Some(account) = accounts.get_mut(&next) else {
            continue;
        };
        if account.state != StepState::Pending {
            continue;
        }
        account.state = StepState::Skipped;
        account.skip_reason = Some(reason.clone());
        warnings.push(format!("adım '{next}' atlandı: {reason}"));
        if let Some(children) = dependents.get(&next) {
            for child in children {
                queue.push(child.clone());
            }
        }
    }
}

/// Adımın bağımlılıklarının (hepsi Succeeded) çıktılarından context kurar.
fn build_upstream(
    dag: &TaskDAG,
    id: &StepId,
    accounts: &BTreeMap<StepId, StepAccount>,
) -> BTreeMap<StepId, String> {
    let mut upstream = BTreeMap::new();
    if let Some(node) = dag.node(id) {
        for dep in &node.depends_on {
            if let Some(account) = accounts.get(dep)
                && let Some(output) = &account.output
            {
                upstream.insert(dep.clone(), output.clone());
            }
        }
    }
    upstream
}

/// Tek bir adımın wrapper task'ı: semaphore izni, retry döngüsü ve iptal
/// hiyerarşisi burada yaşar.
async fn execute_step(
    runner: Arc<dyn AgentRunner>,
    policy: OrchestrationPolicy,
    spec: SubagentSpec,
    upstream: BTreeMap<StepId, String>,
    step_token: CancellationToken,
    channel: StepChannel,
    semaphore: Arc<Semaphore>,
) -> (StepId, StepRunResult) {
    let step_id = spec.id.clone();
    let mut ctx = StepContext {
        step_id: step_id.clone(),
        upstream,
        budget: BudgetHandle::new(spec.token_budget),
        token: step_token.clone(),
        progress: channel.progress,
        cancel: channel.cancel,
    };
    let max_attempts = policy.max_retries.saturating_add(1);
    let mut attempts: u32 = 0;

    loop {
        attempts += 1;
        // izin bekle; iptal gelirse koşmadan çık
        let permit = tokio::select! {
            biased;
            _ = step_token.cancelled() => return (step_id, StepRunResult::Cancelled),
            acquired = semaphore.clone().acquire_owned() => match acquired {
                Ok(permit) => permit,
                // semaphore kapatılmaz; teorik kapatma durumunda iptal sayılır
                Err(_) => return (step_id, StepRunResult::Cancelled),
            },
        };
        let outcome = runner.run(spec.clone(), &mut ctx).await;
        drop(permit);

        match outcome {
            Ok(outcome) => return (step_id, StepRunResult::Done(Box::new(outcome), attempts)),
            Err(StepError::Cancelled) => return (step_id, StepRunResult::Cancelled),
            Err(StepError::Permanent { detail }) => {
                return (step_id, StepRunResult::FailedPermanent { detail, attempts });
            }
            Err(StepError::Retryable { detail }) => {
                if attempts >= max_attempts {
                    return (step_id, StepRunResult::FailedPermanent { detail, attempts });
                }
                let announced = ctx
                    .progress
                    .send(TaggedEvent {
                        step: step_id.clone(),
                        event: ProgressEvent::RetryScheduled {
                            attempt: attempts,
                            detail: detail.clone(),
                        },
                    })
                    .await;
                if announced.is_err() {
                    debug!(step = %step_id, "retry duyurusu kanala girmedi");
                }
                tokio::select! {
                    biased;
                    _ = step_token.cancelled() => return (step_id, StepRunResult::Cancelled),
                    _ = tokio::time::sleep(policy.retry_backoff) => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::{Behavior, MockAgentRunner};
    use crate::spec::PlanStepInput;
    use std::time::Instant;

    /// Test yardımcısı: hata beklenmeyen durumda açık mesajla panikler
    /// (`unwrap`/`expect` workspace lint'i yasak).
    fn require_ok<T, E: std::fmt::Display>(result: Result<T, E>, what: &str) -> T {
        match result {
            Ok(value) => value,
            Err(err) => panic!("{what}: {err}"),
        }
    }

    /// Rapordan adım kaydını döndürür; yoksa açık mesajla panikler.
    fn step<'a>(report: &'a OrchestrationReport, id: &str) -> &'a StepReport {
        match report.steps.get(id) {
            Some(step) => step,
            None => panic!("raporda adım yok: {id}"),
        }
    }

    fn orchestrator(mock: Arc<MockAgentRunner>, policy: OrchestrationPolicy) -> Orchestrator {
        let runner: Arc<dyn AgentRunner> = mock;
        require_ok(Orchestrator::new(runner, policy), "orkestratör kurulamadı")
    }

    fn step_input(id: &str, role: &str, deps: &[&str]) -> PlanStepInput {
        PlanStepInput::new(
            SubagentSpec::new(id, role, format!("{id} görevi")),
            deps.iter().map(|dep| (*dep).to_owned()).collect(),
        )
    }

    /// DAG sıralaması: a → b → c zinciri tam sırayla koşar; bağımlı adım
    /// upstream bağlamını alır.
    #[tokio::test]
    async fn dependency_chain_runs_in_topological_order() {
        let mock = Arc::new(MockAgentRunner::new());
        mock.set_fallback(Behavior::quick("çıktı"));
        let orchestrator = orchestrator(mock.clone(), OrchestrationPolicy::default());
        let plan = PlanDagInput::from_steps(vec![
            step_input("c", "review", &["b"]),
            step_input("b", "coding", &["a"]),
            step_input("a", "research", &[]),
        ]);

        let report = require_ok(
            orchestrator.run(plan, RunControl::detached()).await,
            "koşu başarısız",
        );

        assert_eq!(report.status, SwarmStatus::Success);
        assert_eq!(mock.execution_order(), vec!["a", "b", "c"]);
        let calls = mock.calls();
        let b_call = calls
            .iter()
            .find(|call| call.step_id == "b")
            .unwrap_or_else(|| panic!("b kaydı yok"));
        assert_eq!(b_call.upstream.get("a").map(String::as_str), Some("çıktı"));
    }

    /// Paralel çalışma: bağımsız üç adım eşzamanlı koşar (süre + çakışma kanıtı).
    #[tokio::test]
    async fn independent_steps_run_concurrently() {
        let mock = Arc::new(MockAgentRunner::new());
        for id in ["a", "b", "c"] {
            mock.script_step(
                id,
                vec![Behavior::Success {
                    output: format!("{id} çıktısı"),
                    facts: BTreeMap::new(),
                    turns: 1,
                    tokens_per_turn: 1,
                    delay_ms: 150,
                }],
            );
        }
        let orchestrator = orchestrator(mock.clone(), OrchestrationPolicy::default());
        let plan = PlanDagInput::from_steps(vec![
            step_input("a", "research", &[]),
            step_input("b", "research", &[]),
            step_input("c", "research", &[]),
        ]);

        let started = Instant::now();
        let report = require_ok(
            orchestrator.run(plan, RunControl::detached()).await,
            "koşu başarısız",
        );
        let elapsed = started.elapsed();

        assert_eq!(report.status, SwarmStatus::Success);
        // paralellik kanıtı: üç çağrı aynı anda açıktı
        assert_eq!(mock.max_concurrent_calls(), 3);
        // süre kanıtı: seri yürütme 450 ms sürerdi
        assert!(
            elapsed < Duration::from_millis(380),
            "bağımsız adımlar paralel koşmadı: {elapsed:?}"
        );
    }

    /// Eşzamanlılık sınırı: max_concurrency = 1 adımları serileştirir.
    #[tokio::test]
    async fn concurrency_limit_serializes_steps() {
        let mock = Arc::new(MockAgentRunner::new());
        for id in ["a", "b", "c"] {
            mock.script_step(
                id,
                vec![Behavior::Success {
                    output: format!("{id} çıktısı"),
                    facts: BTreeMap::new(),
                    turns: 1,
                    tokens_per_turn: 1,
                    delay_ms: 50,
                }],
            );
        }
        let orchestrator = orchestrator(
            mock.clone(),
            OrchestrationPolicy {
                max_concurrency: 1,
                ..OrchestrationPolicy::default()
            },
        );
        let plan = PlanDagInput::from_steps(vec![
            step_input("a", "research", &[]),
            step_input("b", "research", &[]),
            step_input("c", "research", &[]),
        ]);

        let started = Instant::now();
        let report = require_ok(
            orchestrator.run(plan, RunControl::detached()).await,
            "koşu başarısız",
        );
        let elapsed = started.elapsed();

        assert_eq!(report.status, SwarmStatus::Success);
        assert_eq!(mock.max_concurrent_calls(), 1);
        // seri yürütme: 3 × 50 ms
        assert!(
            elapsed >= Duration::from_millis(145),
            "serileştirme beklenenden hızlıydı: {elapsed:?}"
        );
    }

    /// Geçici hata sonra başarı: retry politika çalışır, attempts doğru olur.
    #[tokio::test]
    async fn retryable_failure_then_success_records_attempts() {
        let mock = Arc::new(MockAgentRunner::new());
        mock.script_step(
            "a",
            vec![
                Behavior::Fail {
                    error: StepError::Retryable {
                        detail: "provider 429".to_owned(),
                    },
                },
                Behavior::quick("ikinci denemede tamam"),
            ],
        );
        let orchestrator = orchestrator(
            mock.clone(),
            OrchestrationPolicy::default().with_retries(2, Duration::ZERO),
        );
        let plan = PlanDagInput::from_steps(vec![step_input("a", "research", &[])]);

        let report = require_ok(
            orchestrator.run(plan, RunControl::detached()).await,
            "koşu başarısız",
        );

        assert_eq!(report.status, SwarmStatus::Success);
        let report_a = step(&report, "a");
        assert_eq!(report_a.status, StepStatus::Succeeded);
        assert_eq!(report_a.attempts, 2);
        assert_eq!(report_a.output.as_deref(), Some("ikinci denemede tamam"));
        // retry duyurusu ilerleme akışına düştü
        assert!(report.progress.iter().any(|tagged| {
            matches!(
                tagged.event,
                ProgressEvent::RetryScheduled { attempt: 1, .. }
            ) && tagged.step == "a"
        }));
    }

    /// Kalıcı başarısızlık: downstream Skipped olur, bağımsız dal etkilenmez.
    #[tokio::test]
    async fn permanent_failure_skips_downstream_only() {
        let mock = Arc::new(MockAgentRunner::new());
        mock.script_step(
            "a",
            vec![Behavior::Fail {
                error: StepError::Permanent {
                    detail: "kimlik doğrulaması yok".to_owned(),
                },
            }],
        );
        mock.set_fallback(Behavior::quick("tamam"));
        let orchestrator = orchestrator(mock, OrchestrationPolicy::default());
        let plan = PlanDagInput::from_steps(vec![
            step_input("b", "coding", &["a"]),
            step_input("a", "research", &[]),
            step_input("c", "review", &[]),
        ]);

        let report = require_ok(
            orchestrator.run(plan, RunControl::detached()).await,
            "koşu başarısız",
        );

        assert_eq!(report.status, SwarmStatus::Partial);
        assert_eq!(step(&report, "a").status, StepStatus::Failed);
        let report_b = step(&report, "b");
        assert_eq!(report_b.status, StepStatus::Skipped);
        assert!(
            report_b
                .skip_reason
                .as_deref()
                .is_some_and(|reason| reason.contains("a"))
        );
        assert_eq!(step(&report, "c").status, StepStatus::Succeeded);
        assert!(
            report
                .warnings
                .iter()
                .any(|warning| warning.contains("'a'") && warning.contains("kalıcı başarısız"))
        );
        assert!(
            report
                .warnings
                .iter()
                .any(|warning| warning.contains("'b'"))
        );
    }

    /// Retry bütçesi tükenir: attempts = 1 + max_retries; downstream skipped.
    #[tokio::test]
    async fn retry_budget_exhausts_then_skips_downstream() {
        let mock = Arc::new(MockAgentRunner::new());
        mock.script_step(
            "a",
            vec![
                Behavior::Fail {
                    error: StepError::Retryable {
                        detail: "1".to_owned(),
                    },
                },
                Behavior::Fail {
                    error: StepError::Retryable {
                        detail: "2".to_owned(),
                    },
                },
                Behavior::Fail {
                    error: StepError::Retryable {
                        detail: "3".to_owned(),
                    },
                },
            ],
        );
        let orchestrator = orchestrator(
            mock.clone(),
            OrchestrationPolicy::default().with_retries(2, Duration::ZERO),
        );
        let plan = PlanDagInput::from_steps(vec![
            step_input("a", "research", &[]),
            step_input("b", "coding", &["a"]),
        ]);

        let report = require_ok(
            orchestrator.run(plan, RunControl::detached()).await,
            "koşu başarısız",
        );

        assert_eq!(mock.call_count("a"), 3);
        assert_eq!(step(&report, "a").status, StepStatus::Failed);
        assert_eq!(step(&report, "a").attempts, 3);
        assert_eq!(step(&report, "b").status, StepStatus::Skipped);
        assert_eq!(report.status, SwarmStatus::Failed);
    }

    /// Bütçe tükenmesi: agent erken durur (kısmi çıktı korunur), DAG devam eder.
    #[tokio::test]
    async fn budget_exhaustion_stops_agent_early_but_dag_continues() {
        let mock = Arc::new(MockAgentRunner::new());
        mock.script_step(
            "a",
            vec![Behavior::Success {
                output: "kısmi özet".to_owned(),
                facts: BTreeMap::new(),
                turns: 5,
                tokens_per_turn: 10,
                delay_ms: 0,
            }],
        );
        mock.set_fallback(Behavior::quick("devam etti"));
        let orchestrator = orchestrator(mock, OrchestrationPolicy::default());
        let plan = PlanDagInput::from_steps(vec![step_input("b", "coding", &["a"])]).with_step(
            PlanStepInput::new(
                SubagentSpec::new("a", "research", "a görevi").with_token_budget(25),
                vec![],
            ),
        );

        let report = require_ok(
            orchestrator.run(plan, RunControl::detached()).await,
            "koşu başarısız",
        );

        let report_a = step(&report, "a");
        assert_eq!(report_a.status, StepStatus::Succeeded);
        assert_eq!(report_a.stopped_early, Some(EarlyStop::BudgetExhausted));
        // 25 token / 10 token-per-turn → 2 tam turn
        assert_eq!(report_a.turns_used, 2);
        assert_eq!(report_a.tokens_spent, 20);
        assert_eq!(report_a.output.as_deref(), Some("kısmi özet"));
        // DAG devam etti
        assert_eq!(step(&report, "b").status, StepStatus::Succeeded);
        assert_eq!(report.status, SwarmStatus::Success);
        assert!(
            report
                .warnings
                .iter()
                .any(|warning| warning.contains("'a'") && warning.contains("erken durdu"))
        );
    }

    /// Aggregator çelişki notu: aynı anahtar farklı değer → ConflictNote,
    /// çözüm kullanıcıya ertelenir.
    #[tokio::test]
    async fn conflicting_facts_produce_conflict_note() {
        let mock = Arc::new(MockAgentRunner::new());
        let mut facts_a = BTreeMap::new();
        facts_a.insert("api_versiyonu".to_owned(), "v1".to_owned());
        let mut facts_b = BTreeMap::new();
        facts_b.insert("api_versiyonu".to_owned(), "v2".to_owned());
        mock.script_step(
            "a",
            vec![Behavior::Success {
                output: "a".to_owned(),
                facts: facts_a,
                turns: 1,
                tokens_per_turn: 1,
                delay_ms: 0,
            }],
        );
        mock.script_step(
            "b",
            vec![Behavior::Success {
                output: "b".to_owned(),
                facts: facts_b,
                turns: 1,
                tokens_per_turn: 1,
                delay_ms: 0,
            }],
        );
        let orchestrator = orchestrator(mock, OrchestrationPolicy::default());
        let plan = PlanDagInput::from_steps(vec![
            step_input("a", "research", &[]),
            step_input("b", "research", &[]),
        ]);

        let report = require_ok(
            orchestrator.run(plan, RunControl::detached()).await,
            "koşu başarısız",
        );

        assert_eq!(report.conflicts.len(), 1);
        let conflict = &report.conflicts[0];
        assert_eq!(conflict.key, "api_versiyonu");
        assert_eq!(conflict.values.len(), 2);
        assert!(conflict.note.contains("kullanıcıya ertelendi"));
        assert_eq!(report.status, SwarmStatus::Success);
    }

    /// Birleştirme topolojik sırayı izler.
    #[tokio::test]
    async fn merged_output_follows_topological_order() {
        let mock = Arc::new(MockAgentRunner::new());
        mock.set_fallback(Behavior::quick("metin"));
        let orchestrator = orchestrator(mock, OrchestrationPolicy::default());
        let plan = PlanDagInput::from_steps(vec![
            step_input("b", "coding", &["a"]),
            step_input("a", "research", &[]),
        ]);

        let report = require_ok(
            orchestrator.run(plan, RunControl::detached()).await,
            "koşu başarısız",
        );

        assert!(report.merged_output.starts_with("### a"));
        assert!(report.merged_output.contains("### b"));
        assert!(report.merged_output.find("### a") < report.merged_output.find("### b"));
    }

    /// Döngülü plan tümüyle reddedilir (geçersiz plan yarı yolda bırakılmaz).
    #[tokio::test]
    async fn cyclic_plan_is_rejected() {
        let mock = Arc::new(MockAgentRunner::new());
        let orchestrator = orchestrator(mock, OrchestrationPolicy::default());
        let plan = PlanDagInput::from_steps(vec![
            step_input("a", "research", &["b"]),
            step_input("b", "coding", &["a"]),
        ]);

        let error = match orchestrator.run(plan, RunControl::detached()).await {
            Ok(_) => panic!("döngülü plan kabul edilmemeliydi"),
            Err(err) => err,
        };
        assert!(matches!(error, OrchestratorError::InvalidPlan(_)));
    }

    /// Bilinmeyen bağımlılık reddedilir.
    #[tokio::test]
    async fn unknown_dependency_is_rejected() {
        let mock = Arc::new(MockAgentRunner::new());
        let orchestrator = orchestrator(mock, OrchestrationPolicy::default());
        let plan = PlanDagInput::from_steps(vec![step_input("a", "research", &["hayalet"])]);

        let error = match orchestrator.run(plan, RunControl::detached()).await {
            Ok(_) => panic!("bilinmeyen bağımlılık kabul edilmemeliydi"),
            Err(err) => err,
        };
        match error {
            OrchestratorError::InvalidPlan(SchedulerError::UnknownDependency { dep, .. }) => {
                assert_eq!(dep, "hayalet");
            }
            other => panic!("beklenmeyen hata: {other:?}"),
        }
    }

    /// Tekrarlanan adım id'si reddedilir.
    #[tokio::test]
    async fn duplicate_step_id_is_rejected() {
        let mock = Arc::new(MockAgentRunner::new());
        let orchestrator = orchestrator(mock, OrchestrationPolicy::default());
        let plan = PlanDagInput::from_steps(vec![
            step_input("a", "research", &[]),
            step_input("a", "coding", &[]),
        ]);

        let error = match orchestrator.run(plan, RunControl::detached()).await {
            Ok(_) => panic!("duplicate id kabul edilmemeliydi"),
            Err(err) => err,
        };
        assert!(matches!(error, OrchestratorError::InvalidPlan(_)));
    }

    /// v0 derinlik kuralı: max_depth > 1 politikası reddedilir
    /// (subagent-in-subagent yasak).
    #[test]
    fn max_depth_above_one_is_rejected() {
        let runner: Arc<dyn AgentRunner> = Arc::new(MockAgentRunner::new());
        let error = match Orchestrator::new(
            runner,
            OrchestrationPolicy {
                max_depth: 2,
                ..OrchestrationPolicy::default()
            },
        ) {
            Ok(_) => panic!("max_depth 2 kabul edilmemeliydi"),
            Err(err) => err,
        };
        match error {
            OrchestratorError::InvalidPolicy(message) => {
                assert!(message.contains("subagent-in-subagent"));
            }
            other => panic!("beklenmeyen hata: {other:?}"),
        }
    }

    /// Sıfır eşzamanlılık politikası reddedilir.
    #[test]
    fn zero_concurrency_policy_is_rejected() {
        let runner: Arc<dyn AgentRunner> = Arc::new(MockAgentRunner::new());
        let error = match Orchestrator::new(
            runner,
            OrchestrationPolicy {
                max_concurrency: 0,
                ..OrchestrationPolicy::default()
            },
        ) {
            Ok(_) => panic!("max_concurrency 0 kabul edilmemeliydi"),
            Err(err) => err,
        };
        assert!(matches!(error, OrchestratorError::InvalidPolicy(_)));
    }

    /// Tek adım iptali: yalnız o adım ve downstream'i etkilenir; bağımsız dal
    /// tamamlanmaya devam eder (docs/09 §9 demo şartının küçük ölçekli kanıtı).
    #[tokio::test]
    async fn cancel_single_step_propagates_only_downstream() {
        let mock = Arc::new(MockAgentRunner::new());
        mock.script_step(
            "a",
            vec![Behavior::LongRunning {
                output: "asla".to_owned(),
                delay_ms: 5_000,
                tokens_per_turn: 1,
            }],
        );
        mock.set_fallback(Behavior::quick("tamam"));
        let orchestrator = orchestrator(mock, OrchestrationPolicy::default());
        let (control, remote) = control_pair();
        let plan = PlanDagInput::from_steps(vec![
            step_input("b", "coding", &["a"]),
            step_input("a", "research", &[]),
            step_input("c", "review", &[]),
        ]);

        let run_task = tokio::spawn(async move { orchestrator.run(plan, control).await });
        // spawn + runner başlangıcı için kısa bekleme, sonra tek adım iptali
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(remote.cancel_step(&"a".to_owned()));

        let report = require_ok(
            require_ok(run_task.await, "run task katıldı"),
            "koşu başarısız",
        );

        assert_eq!(step(&report, "a").status, StepStatus::Cancelled);
        assert_eq!(step(&report, "b").status, StepStatus::Skipped);
        assert_eq!(step(&report, "c").status, StepStatus::Succeeded);
        assert_eq!(report.status, SwarmStatus::Partial);
    }

    /// Kök iptal: token cascade'i tüm adımları kapatır; rapor Cancelled olur.
    #[tokio::test]
    async fn cancel_root_stops_everything() {
        let mock = Arc::new(MockAgentRunner::new());
        for id in ["a", "b"] {
            mock.script_step(
                id,
                vec![Behavior::LongRunning {
                    output: "asla".to_owned(),
                    delay_ms: 5_000,
                    tokens_per_turn: 1,
                }],
            );
        }
        let orchestrator = orchestrator(mock, OrchestrationPolicy::default());
        let (control, remote) = control_pair();
        let plan = PlanDagInput::from_steps(vec![
            step_input("a", "research", &[]),
            step_input("b", "coding", &[]),
        ]);

        let run_task = tokio::spawn(async move { orchestrator.run(plan, control).await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        remote.cancel_root();

        let report = require_ok(
            require_ok(run_task.await, "run task katıldı"),
            "koşu başarısız",
        );

        assert_eq!(step(&report, "a").status, StepStatus::Cancelled);
        assert_eq!(step(&report, "b").status, StepStatus::Cancelled);
        assert_eq!(report.status, SwarmStatus::Cancelled);
    }

    /// İlerleme olayları raporun progress akışına düşer.
    #[tokio::test]
    async fn progress_events_are_recorded_in_report() {
        let mock = Arc::new(MockAgentRunner::new());
        mock.script_step(
            "a",
            vec![Behavior::Success {
                output: "çıktı".to_owned(),
                facts: BTreeMap::new(),
                turns: 3,
                tokens_per_turn: 1,
                delay_ms: 0,
            }],
        );
        let orchestrator = orchestrator(mock, OrchestrationPolicy::default());
        let plan = PlanDagInput::from_steps(vec![step_input("a", "research", &[])]);

        let report = require_ok(
            orchestrator.run(plan, RunControl::detached()).await,
            "koşu başarısız",
        );

        let turn_events = report
            .progress
            .iter()
            .filter(|tagged| tagged.step == "a")
            .filter(|tagged| matches!(tagged.event, ProgressEvent::TurnCompleted { .. }))
            .count();
        assert_eq!(turn_events, 3);
    }

    /// Boş plan: boş ama başarılı rapor.
    #[tokio::test]
    async fn empty_plan_yields_success_report() {
        let mock = Arc::new(MockAgentRunner::new());
        let orchestrator = orchestrator(mock, OrchestrationPolicy::default());

        let report = require_ok(
            orchestrator
                .run(PlanDagInput::new(), RunControl::detached())
                .await,
            "koşu başarısız",
        );

        assert_eq!(report.status, SwarmStatus::Success);
        assert!(report.steps.is_empty());
        assert!(report.merged_output.is_empty());
        assert_eq!(report.total_tokens, 0);
    }

    /// Spawn öncesi gelen iptal talebi: adım hiç koşmadan Cancelled olur ve
    /// downstream Skipped'a düşer (pending cancel bekletmesi).
    #[tokio::test]
    async fn cancel_before_spawn_marks_step_cancelled() {
        let mock = Arc::new(MockAgentRunner::new());
        mock.set_fallback(Behavior::quick("koştu"));
        let orchestrator = orchestrator(mock, OrchestrationPolicy::default());
        let (control, remote) = control_pair();
        let plan = PlanDagInput::from_steps(vec![
            step_input("a", "research", &[]),
            step_input("b", "coding", &["a"]),
        ]);

        // orchestrator henüz spawn yapmadı; talep pending olarak bekletilir ya da
        // erken spawn durumunda mock ilk turn sınırında iptale uyar — iki yol da
        // aynı terminal durumu üretir.
        assert!(remote.cancel_step(&"a".to_owned()));

        let report = require_ok(orchestrator.run(plan, control).await, "koşu başarısız");

        assert_eq!(step(&report, "a").status, StepStatus::Cancelled);
        assert_eq!(step(&report, "b").status, StepStatus::Skipped);
        assert_eq!(report.status, SwarmStatus::Cancelled);
    }
}
