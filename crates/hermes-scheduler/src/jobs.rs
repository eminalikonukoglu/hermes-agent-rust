//! Cron iş deposu + tetik→TaskDAG köprüsü + event-driven tetik kayıt API'si
//! (docs/09 §2 `cron.rs` "job store, next_run_at, tick" paritesinin Phase 3
//! dilimi; docs/01 §3.12 invariants).
//!
//! **Taşınan invariants (testlerle sabit):**
//!
//! - **At-most-once:** [`CronJobStore::due`] çağrısı, fire'dan **önce**
//!   `next_run`'ı ilerletir; aynı tick içinde aynı iş ikinci kez fire edilmez
//!   (parity: `tick()` `next_run_at`'ı dispatch'ten ÖNCE ilerler).
//! - **Catch-up penceresi:** `now − scheduled_instant` pencereyi aşarsa
//!   kaçırdığı turlar fire edilmez, yalnız sayılır (`missed`) ve takvim
//!   geleceğe sarılır (parity: period/2, 120 s–2 h).
//! - **Tick atomikliği:** `due` tek kilit altında çalışır; yarım fire yok.
//! - **Zaman kaynağı enjeksiyonu:** [`WallClock`] trait'i; testler
//!   `hermes-testing::clock::FakeClock` ile deterministiktir.
//!
//! **Event-driven tetikler:** dosya/webhook sinyalleri gerçek dinleyicileri
//! gerektirmez — crate, tetik **kaydı** ([`TriggerRegistry::register`]) ve
//! sinyal alımını ([`TriggerRegistry::signal`], aynı tetik için bekleyen
//! sinyal varken coalesce) taşır; gerçek dosya izleme/webhook dinleme
//! entegratördedir. Her fire, [`DagFire::to_dag`] ile yeni bir [`TaskDAG`]
//! örneğine köprülenir (run-scoped benzersiz id'ler; şablon döngüsü
//! kayıtta reddedilir).

use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::cron::CronExpr;
use crate::dag::{SchedulerError, TaskDAG, TaskNode};

/// Duvarkaati kaynağı: unix-epoch milisaniyesi.
///
/// [`crate::clock::Clock`] monotoniktir (kiralar için); cron takvimi duvar
/// saatine ihtiyaç duyar — bu yüzden ayrı trait. Testler `FakeClock`
/// sarmalayıcıyla deterministik ilerletir.
pub trait WallClock: Send + Sync {
    /// Şu anki unix-epoch milisaniyesi.
    fn unix_ms(&self) -> u64;
}

/// Gerçek zamana dayalı duvar saati.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemWallClock;

impl WallClock for SystemWallClock {
    fn unix_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0)
    }
}

/// İş tanımı (serileştirilebilir kalıcılık biçimi; `.json` job store
/// yazımı entegratördedir).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CronJobSpec {
    /// Benzersiz iş kimliği.
    pub id: String,
    /// Cron ifadesi (standart 5 alan veya `@daily`/`@hourly`/`@weekly`).
    pub cron: String,
    /// IANA saat dilimi (ör. `Europe/Istanbul`); `None` = UTC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tz: Option<String>,
    /// Fire edildiğinde kurılacak görev DAG şablonu.
    pub nodes: Vec<TaskNode>,
    /// Duraklatılmış iş fire edilmez.
    #[serde(default)]
    pub enabled: bool,
}

/// Fire kaynağı.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FireSource {
    /// Cron işi.
    Cron {
        /// İş kimliği.
        job_id: String,
    },
    /// Event-driven tetik.
    Trigger {
        /// Tetik kimliği.
        trigger_id: u64,
    },
}

/// Tek fire: köprüye giden DAG şablonu + kimlik bilgileri.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagFire {
    /// Fire kaynağı.
    pub source: FireSource,
    /// Depo çapında artan fire sırası (at-most-once izi).
    pub seq: u64,
    /// Fire anı (unix ms).
    pub fired_at_unix_ms: u64,
    /// Görev DAG şablonu (fire'da kopyalanır; şablon mutasyona uğramaz).
    pub nodes: Vec<TaskNode>,
}

impl DagFire {
    /// Şablonu run-scoped benzersiz id'lerle [`TaskDAG`]'e köprüler.
    ///
    /// Düğüm id'leri `{kaynak}#{seq}:{orijinal}` biçimine çevrilir; döngü
    /// denetimi [`TaskDAG::from_nodes`] ile yeniden koşar.
    ///
    /// # Errors
    /// Şablon döngülü/çakışık ise [`SchedulerError`] — fire kaybolmaz,
    /// hata çağıranadır (fail-loud).
    pub fn to_dag(&self) -> Result<TaskDAG, SchedulerError> {
        let prefix = match &self.source {
            FireSource::Cron { job_id } => format!("{job_id}#{}", self.seq),
            FireSource::Trigger { trigger_id } => format!("trigger-{trigger_id}#{}", self.seq),
        };
        let nodes = self
            .nodes
            .iter()
            .map(|node| TaskNode {
                id: format!("{prefix}:{}", node.id),
                depends_on: node
                    .depends_on
                    .iter()
                    .map(|dep| format!("{prefix}:{dep}"))
                    .collect(),
                priority: node.priority,
                weight: node.weight,
            })
            .collect();
        TaskDAG::from_nodes(nodes)
    }
}

/// İş deposu/tetik hataları.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum JobError {
    /// Bilinmeyen iş kimliği.
    #[error("bilinmeyen cron işi: {0}")]
    UnknownJob(String),
    /// Bilinmeyen tetik kimliği.
    #[error("bilinmeyen tetik: {0}")]
    UnknownTrigger(u64),
    /// Cron ifadesi geçersiz.
    #[error("geçersiz cron ifadesi: {0}")]
    InvalidCron(#[from] crate::cron::CronError),
    /// IANA saat dilimi çözülemedi.
    #[error("geçersiz saat dilimi: {0}")]
    InvalidTimezone(String),
    /// DAG şablonu geçersiz (döngü/çakışma).
    #[error("geçersiz DAG şablonu: {0}")]
    InvalidDag(#[from] SchedulerError),
    /// Şablonda düğüm yok.
    #[error("DAG şablonu boş; en az bir düğüm gerekli")]
    EmptyNodes,
    /// Cron ifadesi 5 yıl içinde hiç tetiklenmiyor (ör. 31 şubat).
    #[error("cron ifadesi arama penceresi içinde tetiklenmiyor: {0}")]
    UnreachableSchedule(String),
}

/// Catch-up pencere politikası (docs/01 §3.12: period/2, 120 s–2 h).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CatchupPolicy {
    /// En küçük pencere.
    pub min_window_ms: u64,
    /// En büyük pencere.
    pub max_window_ms: u64,
}

impl Default for CatchupPolicy {
    /// Parite: 120 s – 2 h.
    fn default() -> Self {
        Self {
            min_window_ms: 120_000,
            max_window_ms: 7_200_000,
        }
    }
}

impl CatchupPolicy {
    /// Tahmini period yarısı, sınırlara kırpılır; period bilinmiyorsa en küçük.
    #[must_use]
    pub fn window_for(&self, interval_ms: Option<u64>) -> u64 {
        match interval_ms {
            Some(interval) => (interval / 2).clamp(self.min_window_ms, self.max_window_ms),
            None => self.min_window_ms,
        }
    }
}

/// Depoda kayıtlı cron işinin çalışma durumu.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RegisteredJob {
    spec: CronJobSpec,
    /// Bir sonraki planlanan an (unix ms); `None` = takvim tükendi.
    next_run_ms: Option<u64>,
    /// Önceki planlanan an (catch-up interval tahmini için).
    last_scheduled_ms: Option<u64>,
    /// Catch-up dışı kaçırılan tur sayısı.
    missed: u64,
    /// Duraklatma (fire yok; takvim durmaz, resume'da yeniden hesaplanır).
    paused: bool,
}

/// Cron iş deposu.
#[derive(Debug)]
pub struct CronJobStore<C: WallClock> {
    clock: C,
    catchup: CatchupPolicy,
    jobs: BTreeMap<String, RegisteredJob>,
    fired_seq: u64,
}

impl<C: WallClock> CronJobStore<C> {
    /// Saat ve catch-up politikasıyla depo kurar.
    #[must_use]
    pub fn new(clock: C, catchup: CatchupPolicy) -> Self {
        Self {
            clock,
            catchup,
            jobs: BTreeMap::new(),
            fired_seq: 0,
        }
    }

    /// Catch-up politikası.
    #[must_use]
    pub fn catchup_policy(&self) -> &CatchupPolicy {
        &self.catchup
    }

    /// Bugüne kadarki fire sayısı (denetim için).
    #[must_use]
    pub fn fired_count(&self) -> u64 {
        self.fired_seq
    }

    /// İş kaydeder: cron + tz + DAG şablonu doğrulanır, ilk `next_run`
    /// hesaplanır.
    ///
    /// # Errors
    /// [`JobError`] — şablon/cron/tz hataları; depo değişmeden döner.
    pub fn register(&mut self, spec: CronJobSpec) -> Result<(), JobError> {
        let expr = CronExpr::parse(&spec.cron)?;
        if spec.nodes.is_empty() {
            return Err(JobError::EmptyNodes);
        }
        // Şablon döngü/çakışma denetimi (fire anında değil, kayıtta reddet).
        TaskDAG::from_nodes(spec.nodes.clone())?;
        let tz = resolve_tz(spec.tz.as_deref())?;
        let now = self.clock.unix_ms();
        let next = next_run_ms(&expr, tz, now)
            .ok_or_else(|| JobError::UnreachableSchedule(spec.cron.clone()))?;
        let spec_enabled = spec.enabled;
        self.jobs.insert(
            spec.id.clone(),
            RegisteredJob {
                spec,
                next_run_ms: Some(next),
                last_scheduled_ms: None,
                missed: 0,
                // Güvenli varsayılan: enabled=false kayıt fire etmez.
                paused: !spec_enabled,
            },
        );
        Ok(())
    }

    /// İşleri duraklatır/etkinleştirir. `resume` takvimi şimdiki zamandan
    /// yeniden hesaplar (duraklamada biriken turlar catch-up kurallarına
    /// tabidir).
    ///
    /// # Errors
    /// Bilinmeyen id [`JobError::UnknownJob`].
    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<(), JobError> {
        let now = self.clock.unix_ms();
        let Some(job) = self.jobs.get_mut(id) else {
            return Err(JobError::UnknownJob(id.to_owned()));
        };
        job.spec.enabled = enabled;
        job.paused = !enabled;
        if enabled {
            let expr = CronExpr::parse(&job.spec.cron)?;
            let tz = resolve_tz(job.spec.tz.as_deref())?;
            job.next_run_ms = next_run_ms(&expr, tz, now);
        }
        Ok(())
    }

    /// Kayıtlı işlerin görünümü (id → sonraki çalışma ms / kaçırılan).
    #[must_use]
    pub fn snapshot(&self) -> Vec<(String, Option<u64>, u64)> {
        self.jobs
            .values()
            .map(|job| (job.spec.id.clone(), job.next_run_ms, job.missed))
            .collect()
    }

    /// Vadesi gelen işleri fire eder (tick).
    ///
    /// Sıra: her iş için `next_run <= now` olduğu sürece catch-up kararı:
    /// pencere dışıysa `missed` artar ve takvim ilerler (fire yok); pencere
    /// içindeyse **önce** `next_run` ilerler, sonra fire üretilir. Aynı tick
    /// içinde bir iş en fazla bir kez fire edilir.
    #[must_use]
    pub fn due(&mut self) -> Vec<DagFire> {
        let now = self.clock.unix_ms();
        let mut fires = Vec::new();
        let ids: Vec<String> = self.jobs.keys().cloned().collect();
        for id in ids {
            let Some(job) = self.jobs.get_mut(&id) else {
                continue;
            };
            if job.paused {
                continue;
            }
            // Kayıt anında doğrulandı; burada ayrışma başarısız olamaz.
            let (Ok(expr), Ok(tz)) = (
                CronExpr::parse(&job.spec.cron),
                resolve_tz(job.spec.tz.as_deref()),
            ) else {
                continue;
            };
            while job.next_run_ms.is_some_and(|next_run| next_run <= now) {
                let scheduled = job.next_run_ms.unwrap_or(now);
                let interval = job
                    .last_scheduled_ms
                    .map(|previous| scheduled.saturating_sub(previous));
                let window = self.catchup.window_for(interval);
                if now.saturating_sub(scheduled) > window {
                    // Catch-up dışı: kaçırılan tur fire edilmez, takvim sarılır.
                    job.missed += 1;
                    job.last_scheduled_ms = Some(scheduled);
                    job.next_run_ms = next_run_ms(&expr, tz, scheduled);
                    continue;
                }
                // At-most-once: takvim fire'dan ÖNCE ilerler.
                job.last_scheduled_ms = Some(scheduled);
                job.next_run_ms = next_run_ms(&expr, tz, scheduled);
                self.fired_seq += 1;
                fires.push(DagFire {
                    source: FireSource::Cron { job_id: id.clone() },
                    seq: self.fired_seq,
                    fired_at_unix_ms: now,
                    nodes: job.spec.nodes.clone(),
                });
                break;
            }
        }
        fires
    }
}

/// IANA saat dilimi çözümü (`None` = UTC).
fn resolve_tz(tz: Option<&str>) -> Result<chrono_tz::Tz, JobError> {
    match tz {
        None => Ok(chrono_tz::UTC),
        Some(name) => name
            .parse()
            .map_err(|_| JobError::InvalidTimezone(name.to_owned())),
    }
}

/// Unix ms → Utc anı (chrono aralığı dışına kırpılır).
fn unix_ms_to_utc(ms: u64) -> DateTime<Utc> {
    // 9999-12-31T23:59:59.999Z: chrono NaiveDateTime üst sınırı.
    const MAX_MS: i64 = 253_402_300_799_999;
    let millis = i64::try_from(ms).unwrap_or(MAX_MS).min(MAX_MS);
    Utc.timestamp_millis_opt(millis)
        .single()
        .unwrap_or(DateTime::UNIX_EPOCH)
}

/// `after_ms`'den kesinlikle sonra ilk tetikleme anı (unix ms).
fn next_run_ms(expr: &CronExpr, tz: chrono_tz::Tz, after_ms: u64) -> Option<u64> {
    let after = unix_ms_to_utc(after_ms);
    let next = expr.next_after(&after.with_timezone(&tz))?;
    let millis = next.timestamp_millis();
    u64::try_from(millis).ok()
}

/// Event-driven tetik türü (sinyal üreten yüzey; dinleyici entegratördedir).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventTriggerKind {
    /// Dosya sinyali (yol izleme entegratörde).
    File {
        /// İzlenen yol.
        path: String,
    },
    /// Webhook sinyali (rota dinleme entegratörde).
    Webhook {
        /// Webhook rotası.
        route: String,
    },
    /// Serbest adlandırılmış özel sinyal.
    Custom {
        /// Sinyal adı.
        name: String,
    },
}

/// Event tetik tanımı.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventTriggerSpec {
    /// Tetik türü.
    pub kind: EventTriggerKind,
    /// Sinyal geldiğinde kurulacak DAG şablonu.
    pub nodes: Vec<TaskNode>,
    /// Sinyal geldiğinde tetik etkin mi?
    #[serde(default = "crate::jobs::default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

/// Event-driven tetik kayıt defteri.
///
/// Sinyal koalesans: aynı tetik için bekleyen sinyal varken gelen yeni
/// sinyaller tek fire'a iner (sinyal fırtınasını DAG şamandırasına çevirir).
#[derive(Debug, Default)]
pub struct TriggerRegistry {
    triggers: BTreeMap<u64, EventTriggerSpec>,
    pending: BTreeSet<u64>,
    next_id: u64,
    fired_seq: u64,
}

impl TriggerRegistry {
    /// Tetik kaydeder; DAG şablonu kayıtta doğrulanır.
    ///
    /// # Errors
    /// [`JobError`] — boş şablon/şablon döngüsü; kayıt yapılmaz.
    pub fn register(&mut self, spec: EventTriggerSpec) -> Result<u64, JobError> {
        if spec.nodes.is_empty() {
            return Err(JobError::EmptyNodes);
        }
        TaskDAG::from_nodes(spec.nodes.clone())?;
        self.next_id += 1;
        let id = self.next_id;
        self.triggers.insert(id, spec);
        Ok(id)
    }

    /// Sinyal alır: tetik yoksa `Ok(false)`; bekleyen sinyal zaten varsa
    /// coalesce (`Ok(true)`); aksi hâlde pending'e ekler.
    ///
    /// # Errors
    /// Bilinmeyen tetik [`JobError::UnknownTrigger`].
    pub fn signal(&mut self, trigger_id: u64) -> Result<bool, JobError> {
        let Some(spec) = self.triggers.get(&trigger_id) else {
            return Err(JobError::UnknownTrigger(trigger_id));
        };
        if !spec.enabled {
            return Ok(false);
        }
        Ok(self.pending.insert(trigger_id))
    }

    /// Tetiği etkinleştirir/devre dışı bırakır; devre dışı tetik sinyali
    /// yutar (sessiz, kayıtsız — sinyal bir üretim olayıdır).
    ///
    /// # Errors
    /// Bilinmeyen tetik [`JobError::UnknownTrigger`].
    pub fn set_enabled(&mut self, trigger_id: u64, enabled: bool) -> Result<(), JobError> {
        let Some(spec) = self.triggers.get_mut(&trigger_id) else {
            return Err(JobError::UnknownTrigger(trigger_id));
        };
        spec.enabled = enabled;
        if !enabled {
            self.pending.remove(&trigger_id);
        }
        Ok(())
    }

    /// Tetik tanımını döner.
    #[must_use]
    pub fn spec(&self, trigger_id: u64) -> Option<&EventTriggerSpec> {
        self.triggers.get(&trigger_id)
    }

    /// Bekleyen sinyal sayısı.
    #[must_use]
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// Bekleyen sinyalleri fire'lara boşaltır (at-most-once: sinyal başına
    /// tek fire; bekleyen sinyal tüketilir).
    #[must_use]
    pub fn drain(&mut self) -> Vec<DagFire> {
        let drained: Vec<u64> = std::mem::take(&mut self.pending).into_iter().collect();
        drained
            .into_iter()
            .filter_map(|trigger_id| {
                let spec = self.triggers.get(&trigger_id)?;
                self.fired_seq += 1;
                Some(DagFire {
                    source: FireSource::Trigger { trigger_id },
                    seq: self.fired_seq,
                    fired_at_unix_ms: 0,
                    nodes: spec.nodes.clone(),
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use chrono::NaiveDate;
    use hermes_testing::clock::FakeClock;
    use std::sync::Arc;

    /// FakeClock sarmalayıcı (WallClock gerçeklemesi).
    #[derive(Debug, Clone)]
    struct FakeWall(Arc<FakeClock>);

    impl WallClock for FakeWall {
        fn unix_ms(&self) -> u64 {
            self.0.unix_millis()
        }
    }

    fn node(id: &str, deps: &[&str]) -> TaskNode {
        TaskNode {
            id: id.to_owned(),
            depends_on: deps.iter().map(|dep| (*dep).to_owned()).collect(),
            priority: crate::priority::Priority::Scheduled,
            weight: 1,
        }
    }

    fn spec(id: &str, cron: &str) -> CronJobSpec {
        CronJobSpec {
            id: id.to_owned(),
            cron: cron.to_owned(),
            tz: None,
            nodes: vec![node("tek", &[])],
            enabled: true,
        }
    }

    /// 2026-01-01 00:00 UTC'den başlayan saat (unix ms).
    fn fake_clock() -> (Arc<FakeClock>, FakeWall) {
        let clock = Arc::new(FakeClock::starting_at(1_767_225_600_000));
        let wall = FakeWall(clock.clone());
        (clock, wall)
    }

    #[test]
    fn register_ilk_next_run_hesaplanir() {
        let (clock, wall) = fake_clock();
        let mut store = CronJobStore::new(wall, CatchupPolicy::default());
        store.register(spec("gunluk", "0 6 * * *")).unwrap();
        let jobs = store.snapshot();
        // 2026-01-01 06:00 UTC = 1767247200 s.
        assert_eq!(jobs[0].1, Some(1_767_247_200_000));
        assert_eq!(jobs[0].2, 0);
        // Vadesi gelmeden due boş.
        assert!(store.due().is_empty());
        clock.advance(std::time::Duration::from_secs(1));
        drop(store);
    }

    #[test]
    fn at_most_once_next_run_invarianti() {
        let (clock, wall) = fake_clock();
        let mut store = CronJobStore::new(wall, CatchupPolicy::default());
        store.register(spec("her-dakika", "* * * * *")).unwrap();
        clock.advance(std::time::Duration::from_secs(61));

        let fires = store.due();
        assert_eq!(fires.len(), 1);
        assert_eq!(
            fires[0].source,
            FireSource::Cron {
                job_id: "her-dakika".to_owned()
            }
        );
        // Aynı tick'te ikinci çağrı fire üretmez (at-most-once).
        assert!(store.due().is_empty());
        assert_eq!(store.fired_count(), 1);
        drop(clock);
    }

    #[test]
    fn ayni_tick_icinde_birden_fazla_vade_tek_fire() {
        let (clock, wall) = fake_clock();
        let mut store = CronJobStore::new(wall, CatchupPolicy::default());
        store.register(spec("her-dakika", "* * * * *")).unwrap();
        // 110 sn ilerle: 00:01 vadesi pencere içinde geçti → tek fire.
        clock.advance(std::time::Duration::from_secs(110));
        let fires = store.due();
        assert_eq!(fires.len(), 1);
        assert_eq!(store.snapshot()[0].2, 0);
        // Aynı tick'te ikinci çağrı boş.
        assert!(store.due().is_empty());

        // 200 sn daha: 00:02 vadesi pencere dışı (210 sn gecikme > 120 sn),
        // takvim sarılır: 00:03 de dışarıda (150 sn) → 00:04 pencere içinde
        // (90 sn) → tek fire + missed=2.
        clock.advance(std::time::Duration::from_secs(200));
        let fires = store.due();
        assert_eq!(fires.len(), 1);
        assert_eq!(store.snapshot()[0].2, 2);
        drop(clock);
    }

    #[test]
    fn catchup_disi_kacirma_fire_uretmez() {
        let (clock, wall) = fake_clock();
        let mut store = CronJobStore::new(wall, CatchupPolicy::default());
        store.register(spec("gunluk", "0 6 * * *")).unwrap();
        // 10 gün atla (pencere ~30 dk < 10 gün): kaçırılan turlar sayılır.
        clock.advance(std::time::Duration::from_secs(10 * 24 * 3600));
        let fires = store.due();
        assert!(fires.is_empty(), "pencere dışı fire olmamalı: {fires:?}");
        let (_, next_run, missed) = store.snapshot()[0].clone();
        assert!(missed >= 9, "missed={missed}");
        assert!(next_run.is_some_and(|nr| nr > 1_767_225_600_000 + 10 * 24 * 3600 * 1000));
        drop(clock);
    }
    #[test]
    fn catchup_icinde_gecikme_fire_uretir() {
        let (clock, wall) = fake_clock();
        // Pencere min 10 dk: saatlik işin ilk vadesi 5 dk gecikirse fire.
        let mut store = CronJobStore::new(
            wall,
            CatchupPolicy {
                min_window_ms: 600_000,
                max_window_ms: 7_200_000,
            },
        );
        store.register(spec("saatlik", "0 * * * *")).unwrap();
        // 65 dk atla: 01:00 vadesi 5 dk gecikmiş, pencere içinde → fire.
        clock.advance(std::time::Duration::from_secs(65 * 60));
        let fires = store.due();
        assert_eq!(fires.len(), 1, "{fires:?}");
        drop(clock);
    }

    #[test]
    fn pause_resume_akisi() {
        let (clock, wall) = fake_clock();
        let mut store = CronJobStore::new(wall, CatchupPolicy::default());
        store.register(spec("gunluk", "0 6 * * *")).unwrap();
        store.set_enabled("gunluk", false).unwrap();
        clock.advance(std::time::Duration::from_secs(2 * 24 * 3600));
        assert!(store.due().is_empty(), "duraklatılmış iş fire etmez");
        // Resume: takvim şimdiki zamandan yeniden hesaplanır.
        store.set_enabled("gunluk", true).unwrap();
        let (_, next_run, missed) = store.snapshot()[0].clone();
        assert!(next_run.is_some(), "resume sonrası next_run dolu");
        assert_eq!(missed, 0, "resume catch-up üretmez (yeniden hesap)");

        let err = store.set_enabled("yok", true).err().unwrap();
        assert!(matches!(err, JobError::UnknownJob(_)), "{err}");
        drop(clock);
    }

    #[test]
    fn dag_koprusu_run_scoped_id_uretir() {
        let (clock, wall) = fake_clock();
        let mut store = CronJobStore::new(wall, CatchupPolicy::default());
        let mut job = spec("rapor", "@daily");
        job.nodes = vec![node("topla", &[]), node("yaz", &["topla"])];
        store.register(job).unwrap();
        clock.advance(std::time::Duration::from_secs(24 * 3600 + 60));
        let fires = store.due();
        assert_eq!(fires.len(), 1);
        let dag = fires[0].to_dag().unwrap();
        let ids: Vec<String> = dag.ready_set();
        assert!(ids.iter().all(|id| id.starts_with("rapor#1:")), "{ids:?}");
        drop(clock);
    }

    #[test]
    fn dongulu_sablon_kayitta_reddedilir() {
        let (clock, wall) = fake_clock();
        let mut store = CronJobStore::new(wall, CatchupPolicy::default());
        let mut bad = spec("dongu", "@daily");
        bad.nodes = vec![node("a", &["b"]), node("b", &["a"])];
        let err = store.register(bad).err().unwrap();
        assert!(matches!(err, JobError::InvalidDag(_)), "{err}");
        assert!(
            store.snapshot().is_empty(),
            "başarısız kayıt depoyu bozmamalı"
        );
        drop(clock);
    }

    #[test]
    fn gecersiz_cron_ve_saatin_bulunamaz_ifade_reddedilir() {
        let (clock, wall) = fake_clock();
        let mut store = CronJobStore::new(wall, CatchupPolicy::default());
        let err = store.register(spec("kotu", "60 * * * *")).err().unwrap();
        assert!(matches!(err, JobError::InvalidCron(_)), "{err}");
        let err = store
            .register(spec("olmayan-gun", "0 0 31 2 *"))
            .err()
            .unwrap();
        assert!(matches!(err, JobError::UnreachableSchedule(_)), "{err}");
        let mut empty = spec("bos", "* * * * *");
        empty.nodes.clear();
        let err = store.register(empty).err().unwrap();
        assert!(matches!(err, JobError::EmptyNodes), "{err}");
        drop(clock);
    }

    #[test]
    fn iana_saatinde_next_run_hesaplanir() {
        let (clock, wall) = fake_clock();
        let mut store = CronJobStore::new(wall, CatchupPolicy::default());
        let mut job = spec("istanbul", "0 9 * * *");
        job.tz = Some("Europe/Istanbul".to_owned());
        store.register(job).unwrap();
        // Europe/Istanbul = UTC+3 (DST yok): 09:00 TR = 06:00 UTC.
        assert_eq!(store.snapshot()[0].1, Some(1_767_247_200_000));
        drop(clock);
    }

    #[test]
    fn store_dst_boslugu_isi_kosmaz() {
        // Uçtan uca DST invariantı: Berlin'de 02:30'luk günlük iş, ileri
        // kayma gününde (2026-03-29) koşmaz; sıradaki fire 2026-03-30'da.
        let base_ms = NaiveDate::from_ymd_opt(2026, 3, 28)
            .unwrap()
            .and_hms_opt(11, 0, 0) // 12:00 Berlin = 11:00 UTC
            .unwrap()
            .and_utc()
            .timestamp_millis();
        let clock = Arc::new(FakeClock::starting_at(u64::try_from(base_ms).unwrap()));
        let mut store = CronJobStore::new(FakeWall(clock.clone()), CatchupPolicy::default());
        let mut job = spec("berlin-gece", "30 2 * * *");
        job.tz = Some("Europe/Berlin".to_owned());
        store.register(job).unwrap();

        // 2026-03-30 02:31 Berlin'e kadar ilerle (boşluk günü dahil).
        let target_ms = NaiveDate::from_ymd_opt(2026, 3, 30)
            .unwrap()
            .and_hms_opt(0, 31, 0) // 02:31 Berlin = 00:31 UTC
            .unwrap()
            .and_utc()
            .timestamp_millis();
        clock.advance(std::time::Duration::from_millis(
            u64::try_from(target_ms - base_ms).unwrap(),
        ));

        let fires = store.due();
        assert_eq!(fires.len(), 1, "{fires:?}");
        assert_eq!(store.snapshot()[0].2, 0, "boşluk günü catch-up sayılmaz");
        drop(clock);
    }

    #[test]
    fn tetik_kayit_signal_coalesce_ve_drain() {
        let mut registry = TriggerRegistry::default();
        let id = registry
            .register(EventTriggerSpec {
                kind: EventTriggerKind::File {
                    path: "/veri/gelen.csv".to_owned(),
                },
                nodes: vec![node("is", &[])],
                enabled: true,
            })
            .unwrap();
        assert_eq!(registry.pending_count(), 0);
        assert!(registry.signal(id).unwrap());
        assert_eq!(registry.pending_count(), 1);
        // Aynı tetiğe ikinci sinyal coalesce olur (pending değişmez).
        assert!(!registry.signal(id).unwrap());
        assert_eq!(registry.pending_count(), 1);

        let fires = registry.drain();
        assert_eq!(fires.len(), 1);
        assert_eq!(fires[0].source, FireSource::Trigger { trigger_id: id });
        assert_eq!(registry.pending_count(), 0);
        // Boş drain fire üretmez.
        assert!(registry.drain().is_empty());

        let err = registry.signal(999).err().unwrap();
        assert!(matches!(err, JobError::UnknownTrigger(999)), "{err}");
    }

    #[test]
    fn devre_disi_tetik_sinyali_yutar() {
        let mut registry = TriggerRegistry::default();
        let id = registry
            .register(EventTriggerSpec {
                kind: EventTriggerKind::Webhook {
                    route: "/hooks/x".to_owned(),
                },
                nodes: vec![node("is", &[])],
                enabled: true,
            })
            .unwrap();
        registry.set_enabled(id, false).unwrap();
        assert!(
            !registry.signal(id).unwrap(),
            "devre dışı tetik sinyali yutar"
        );
        assert!(registry.drain().is_empty());
    }

    #[test]
    fn tetik_dag_koprusu_dongu_reddi() {
        let mut registry = TriggerRegistry::default();
        let err = registry
            .register(EventTriggerSpec {
                kind: EventTriggerKind::Custom {
                    name: "hatalı".to_owned(),
                },
                nodes: vec![node("a", &["b"]), node("b", &["a"])],
                enabled: true,
            })
            .err()
            .unwrap();
        assert!(matches!(err, JobError::InvalidDag(_)), "{err}");
    }

    #[test]
    fn spec_serilestirme_round_trip() {
        let job = spec("rapor", "@daily");
        let json = serde_json::to_string(&job).unwrap();
        let back: CronJobSpec = serde_json::from_str(&json).unwrap();
        assert_eq!(job, back);
    }
}
