//! [`MockAgentRunner`]: offline testler için script'li runner (LLM yok, ağ yok).
//!
//! Kullanım: adım id başına [`Behavior`] kuyruğu tanımlanır; runner her denemede
//! sıradaki davranışı tüketir, kuyruk boşsa varsayılan tek-turn başarıya düşer.
//! Her çağrı [`CallRecord`] olarak kaydedilir — testler sıralamayı, paralelliği
//! (başlangıç/bitiş damgaları) ve upstream bağlamını buradan doğrular.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;
use std::time::Instant;

use async_trait::async_trait;
use tokio::time::sleep;

use crate::runner::{AgentRunner, EarlyStop, StepContext, StepError, StepOutcome};
use crate::spec::{StepId, SubagentSpec};

/// Mock'un deneme başına ürettiği davranış.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Behavior {
    /// N turn simüle eden normal başarı; token'lar turn başına `tokens_per_turn`.
    Success {
        /// Dönülecek çıktı metni.
        output: String,
        /// Aggregator'a verilecek bulgular.
        facts: BTreeMap<String, String>,
        /// Planlanan turn sayısı (`spec.max_turns` ile kırpılır).
        turns: u32,
        /// Turn başına harcanacak token.
        tokens_per_turn: u64,
        /// Turn başına simülasyon gecikmesi (ms).
        delay_ms: u64,
    },
    /// Bir denemeyi hata ile bitirir.
    Fail {
        /// Üretilecek hata.
        error: StepError,
    },
    /// Tek turda uzun süre bekleyen, iptale duyarlı davranış (cancel testleri).
    LongRunning {
        /// Dönülecek çıktı metni (iptal gelmezse).
        output: String,
        /// Beklenecek süre (ms).
        delay_ms: u64,
        /// Turn başına harcanacak token.
        tokens_per_turn: u64,
    },
}

impl Behavior {
    /// Gecikmesiz, tek turnlik basit başarı.
    #[must_use]
    pub fn quick(output: impl Into<String>) -> Self {
        Behavior::Success {
            output: output.into(),
            facts: BTreeMap::new(),
            turns: 1,
            tokens_per_turn: 1,
            delay_ms: 0,
        }
    }
}

/// Bir denemenin kaydı (test doğrulaması için).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallRecord {
    /// Çağrılan adım.
    pub step_id: StepId,
    /// Adımın rolü.
    pub role: String,
    /// Görev metni.
    pub task: String,
    /// Provider ipucu (varsa).
    pub provider_hint: Option<String>,
    /// Deneme anındaki upstream bağlamı.
    pub upstream: BTreeMap<StepId, String>,
    /// Tool allowlist.
    pub tool_allowlist: Vec<String>,
    /// Deneme sırası (1'den başlar).
    pub attempt: u32,
    /// Başlangıç damgası.
    pub started_at: Instant,
    /// Bitiş damgası.
    pub finished_at: Instant,
}

#[derive(Debug, Default)]
struct MockState {
    /// Adım id → deneme sırasındaki davranışlar.
    behaviors: BTreeMap<StepId, VecDeque<Behavior>>,
    /// Script'siz adımların varsayılanı.
    fallback: Option<Behavior>,
    /// Tüm denemelerin kaydı.
    calls: Vec<CallRecord>,
}

/// Test amaçlı runner: her adım için script'lenen davranışı oynatır.
///
/// İptal saygısı: her turn sınırında [`StepContext::pending_cancel`]
/// denetlenir; `LongRunning` bekleme sırasında select ile iptale uyanır.
#[derive(Debug, Default)]
pub struct MockAgentRunner {
    state: Mutex<MockState>,
}

impl MockAgentRunner {
    /// Boş mock; tüm adımlar varsayılan başarıyla koşar.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adıma deneme sıralı davranış script'i ekler.
    pub fn script_step(&self, step: impl Into<StepId>, behaviors: Vec<Behavior>) {
        let mut state = self.lock_state();
        state
            .behaviors
            .entry(step.into())
            .or_default()
            .extend(behaviors);
    }

    /// Script kuyruğu biten adımlar için varsayılan davranışı ayarlar.
    pub fn set_fallback(&self, behavior: Behavior) {
        self.lock_state().fallback = Some(behavior);
    }

    /// Kayıtların kopyası (test doğrulaması için).
    #[must_use]
    pub fn calls(&self) -> Vec<CallRecord> {
        self.lock_state().calls.clone()
    }

    /// Bir adımın toplam deneme sayısı.
    #[must_use]
    pub fn call_count(&self, step: &str) -> usize {
        self.lock_state()
            .calls
            .iter()
            .filter(|record| record.step_id == step)
            .count()
    }

    /// Tüm kayıtların zaman aralıklarını tarayarak azami eşzamanlı çağrı sayısını döndürür.
    #[must_use]
    pub fn max_concurrent_calls(&self) -> usize {
        let state = self.lock_state();
        let records = &state.calls;
        let mut starts: Vec<(Instant, usize)> = Vec::new();
        let mut ends: Vec<(Instant, usize)> = Vec::new();
        for (index, record) in records.iter().enumerate() {
            starts.push((record.started_at, index));
            ends.push((record.finished_at, index));
        }
        starts.sort_by_key(|(instant, _)| *instant);
        ends.sort_by_key(|(instant, _)| *instant);
        let mut active = 0usize;
        let mut max_active = 0usize;
        let mut start_index = 0usize;
        let mut end_index = 0usize;
        while start_index < starts.len() {
            if starts[start_index].0 <= ends[end_index].0 {
                active += 1;
                max_active = max_active.max(active);
                start_index += 1;
            } else {
                active = active.saturating_sub(1);
                end_index += 1;
            }
        }
        max_active
    }

    /// İlk çağrı sırasına göre adım id listesi (yürütme sırası kanıtı).
    #[must_use]
    pub fn execution_order(&self) -> Vec<StepId> {
        let state = self.lock_state();
        let mut seen: BTreeMap<StepId, ()> = BTreeMap::new();
        let mut order = Vec::new();
        for record in &state.calls {
            if seen.insert(record.step_id.clone(), ()).is_none() {
                order.push(record.step_id.clone());
            }
        }
        order
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, MockState> {
        match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

#[async_trait]
impl AgentRunner for MockAgentRunner {
    async fn run(
        &self,
        spec: SubagentSpec,
        ctx: &mut StepContext,
    ) -> Result<StepOutcome, StepError> {
        let behavior = {
            let mut state = self.lock_state();
            state
                .behaviors
                .get_mut(&spec.id)
                .and_then(|queue| queue.pop_front())
                .or_else(|| state.fallback.clone())
                .unwrap_or_else(|| Behavior::Success {
                    output: format!("{} tamamlandı", spec.id),
                    facts: BTreeMap::new(),
                    turns: 1,
                    tokens_per_turn: 1,
                    delay_ms: 0,
                })
        };
        let started_at = Instant::now();
        let result = play_behavior(&behavior, &spec, ctx).await;
        let finished_at = Instant::now();
        {
            let mut state = self.lock_state();
            let attempt = state
                .calls
                .iter()
                .filter(|record| record.step_id == spec.id)
                .count()
                .try_into()
                .unwrap_or(u32::MAX)
                .saturating_add(1);
            state.calls.push(CallRecord {
                step_id: spec.id.clone(),
                role: spec.role.clone(),
                task: spec.task.clone(),
                provider_hint: spec.provider_hint.clone(),
                upstream: ctx.upstream.clone(),
                tool_allowlist: spec.tool_allowlist.clone(),
                attempt,
                started_at,
                finished_at,
            });
        }
        result
    }
}

/// Script davranışını yürütür: turn simülasyonu, bütçe kepengi, iptal denetimi.
async fn play_behavior(
    behavior: &Behavior,
    spec: &SubagentSpec,
    ctx: &mut StepContext,
) -> Result<StepOutcome, StepError> {
    match behavior {
        Behavior::Fail { error } => Err(error.clone()),
        Behavior::LongRunning {
            output,
            delay_ms,
            tokens_per_turn,
        } => {
            if ctx.budget.try_charge(*tokens_per_turn).is_err() {
                return Ok(StepOutcome {
                    output: String::new(),
                    facts: BTreeMap::new(),
                    tokens_spent: ctx.budget.spent(),
                    turns_used: 0,
                    stopped_early: Some(EarlyStop::BudgetExhausted),
                });
            }
            if !sleep_until_cancellable(*delay_ms, ctx).await {
                return Err(StepError::Cancelled);
            }
            Ok(StepOutcome {
                output: output.clone(),
                facts: BTreeMap::new(),
                tokens_spent: ctx.budget.spent(),
                turns_used: 1,
                stopped_early: None,
            })
        }
        Behavior::Success {
            output,
            facts,
            turns,
            tokens_per_turn,
            delay_ms,
        } => {
            let planned = (*turns).min(spec.max_turns);
            let mut completed: u32 = 0;
            let mut early_stop: Option<EarlyStop> = None;
            for _turn in 0..planned {
                if ctx.pending_cancel().is_some() {
                    return Err(StepError::Cancelled);
                }
                if ctx.budget.try_charge(*tokens_per_turn).is_err() {
                    early_stop = Some(EarlyStop::BudgetExhausted);
                    break;
                }
                if *delay_ms > 0 && !sleep_until_cancellable(*delay_ms, ctx).await {
                    return Err(StepError::Cancelled);
                }
                completed += 1;
                ctx.turn_completed(completed);
            }
            let early_stop =
                early_stop.or_else(|| (completed < planned).then_some(EarlyStop::TurnLimit));
            Ok(StepOutcome {
                output: output.clone(),
                facts: facts.clone(),
                tokens_spent: ctx.budget.spent(),
                turns_used: completed,
                stopped_early: early_stop,
            })
        }
    }
}

/// `ms` kadar bekler; iptal gelirse erken döner (`false` = iptal edildi).
async fn sleep_until_cancellable(ms: u64, ctx: &mut StepContext) -> bool {
    if ms == 0 {
        return !ctx.token.is_cancelled();
    }
    tokio::select! {
        biased;
        _ = ctx.token.cancelled() => false,
        _ = sleep(std::time::Duration::from_millis(ms)) => true,
    }
}
