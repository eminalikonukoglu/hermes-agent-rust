# 09 — Multi-Agent Engine ve Scheduler (Teknik Tasarım)

> Phase 0 paralel tasarım sprinti — Ajan #9.
> Kapsam: PLAN.md §9 "Multi-Agent Engine" (tamamı), §1 tablosundaki Multi-Agent ve Scheduler
> satırları, §19.1 "Adaptive Runtime Scheduler", §19.3 "Dynamic Agent Swarm",
> §13'teki multi-agent benchmark metrikleri ve senaryoları, §17.2 lansman demosunun
> iptal senaryosu.
> Referans kod tabanı (salt-okunur): `base-hermes/` — delegation gerçekliği
> `agent/subagents/` + `tools/delegate_task_tool.py`, scheduler gerçekliği `cron/`,
> iş kuyruğu gerçekliği `hermes_cli/kanban_*.py`.

---

## 1. Amaç ve kapsam

Hermes RUST'ta multi-agent motoru "bir agent başka agent'ı çağırır"dan ibaret değildir;
baştan sona bir **orkestrasyon sistemi**dir. PLAN.md §9'daki özellik listesi, bu dokümanın
teklif ettiği bileşenlere şu şekilde dağılır:

| §9 özelliği | Tek karşılık |
| --- | --- |
| Parallel subagents | Swarm runner: her subagent bağımsız tokio task + kendi `SessionHandle`'ı |
| Isolated context | Her subagent kendi session kaydı + kendi context window'u (§7 Context Engine) |
| Shared task state | `SwarmStore`: swarm bazlı task tablosu (SQLite, §3 state modeliyle uyumlu) |
| Inter-agent messaging | `InterAgentMailbox`: typed event kuyrukları (mpsc) + topic broadcast |
| Task dependency graph | `TaskDAG`: Kahn ile cycle-check'li, topolojik sıralı bağımlılık grafiği |
| Result aggregation | `ResultAggregator`: merge → validate → report hattı |
| Failure recovery | Heartbeat + lease + yeniden atama; §3 CheckpointStore'dan devam |
| Agent cancellation | Token ağacı (parent → child cascade), scope'lu iptal |
| Per-agent token budget | `ResourceBudget` ağırlığı, spawn sırasında çocuk ≤ parent kısıtı |
| Per-agent tool permissions | `PermissionSet` inherit/restrict semantiği (§5 Policy Engine'e bağlanır) |
| Maximum depth | Spawn derinliği limiti, registry'de parent-child ağacı ile denetim |
| Concurrency limits | Hem token hemaliyeti hem limit: admission control semaphore'ları |

Kapsam **dışındadır**: provider seçimi mantığı (Ajan: Provider Engine), tool implementasyonları
(§5 Tool Engine), session persistence'ın düşük seviye şeması (Ajan: Persistence/State).
Bu iki modülle yalnızca **trait sözleşmeleri** üzerinden konuşuruz (bkz. §8, §11, §12).

Hedef çift katmanlıdır:

1. **Parity katmanı** — base-hermes'in `delegate_task`'ının yaptığı her şey (tek/batch spawn,
   background completion queue, rol bazlı toolset kısıtlama, depth limiti, child timeout,
   output_schema doğrulaması) Rust'ta eşdeğer semantikle yapılabilmeli.
2. **Farklılaştırma katmanı** — §19.3 Dynamic Agent Swarm (planlı DAG orkestrasyonu) ve
   §19.1 Adaptive Runtime Scheduler (yük/öncelik/latency/bütçe duyarlı zamanlama). Hermes'te
   bunların yokluğu bilinçli bir eksik; bizim birincil ayırt edici alanlarımız.

---

## 2. Crate yapısı: `hermes-multiagent` ve `hermes-scheduler`

```text
crates/
├── hermes-scheduler/        # zamana dayalı iş motoru: cron + tick loop + adaptive scheduling
│   ├── policy.rs            # SchedulerPolicy, PriorityClass, FairShareConfig
│   ├── budget.rs            # ResourceBudget, UsageDelta, Reservation
│   ├── clock.rs             # schedule parser (duration/every/cron/one-shot), timezone, catch-up
│   ├── queue.rs             # priority + fair-share görev kuyrukları, admission control
│   ├── cron.rs              # Hermes cron parity: job store, next_run_at, pending_slot, tick lock
│   └── adaptive.rs          # §19.1: yük/latency/bütçe sinyallerinden karar
│
└── hermes-multiagent/       # orkestrasyon: swarm, DAG, mailbox, claim, aggregation
    ├── orchestrator.rs      # Orchestrator trait + LLM-backed planlayıcı
    ├── dag.rs               # TaskDAG (Kahn cycle check, ready-set, topo sıra)
    ├── swarm.rs             # SwarmSpec, SwarmRunner, spawn/monitor/event pompası
    ├── descriptor.rs        # AgentDescriptor, RoleTemplate (rol = konfigüre profil)
    ├── mailbox.rs           # InterAgentMailbox, AgentEvent (typed events)
    ├── claims.rs            # ClaimRegistry: dosya/kaynak kiralama + optimistic locking
    ├── cancel.rs            # CancelScope, token ağacı
    ├── aggregate.rs         # ResultAggregator, SwarmReport
    ├── recovery.rs          # heartbeat/lease dedektörü, yeniden atama, checkpoint restore
    └── depth.rs             # spawn ağacı kaydı + max_depth/max_concurrency denetimi
```

**Bağımlılık yönü (kritik karar):**

```text
hermes-multiagent ──▶ hermes-scheduler
      │                      │
      ▼                      ▼
hermes-agent (loop)    hermes-state (yalnız deps/types)
hermes-state                │
hermes-provider             ▼
hermes-observability   (scheduler core'a agent/provider bağımlılığı YOK)
```

- `hermes-scheduler` alt seviyededir ve **hermes-agent'a, provider'lara bağımlı DEĞİLDİR**;
  §21.3 "bağımlılık saflığı" kuralına uygun. Yalnızca `hermes-state` tip tanımlarını ve
  `hermes-observability` metrik arayüzlerini kullanır. Cron job store burada yaşar.
- `hermes-multiagent` üst katmandır: agent loop'u çalıştırmak için `hermes-agent`'ı, spawn
  admission ve bütçe muhasebesi için `hermes-scheduler`'ı kullanır. Orkestrasyon sırasında
  `hermes-scheduler`'ın `RuntimeScheduler` trait'ine bağlanır; cron tarafı ise `SwarmJob`
  adapter'ı üzerinden bir swarm'ı tek bir "job" olarak tetikleyebilir.
- Böylece scheduler'ı multi-agent olmadan da (saf cron) kullanmak, ve multi-agent'ı scheduler
  olmadan da (basit delegate, sabit concurrency) kullanmak mümkündür — Phase 3'te ikisi ayrı
  olgunlaşır, Phase 4'te adaptive katman ikisini birden yükseltir.

---

## 3. Orkestrasyon modeli: roller = konfigüre edilmiş agent profilleri

PLAN.md §9 diyagramındaki roller (Orchestrator / Research / Coding / Review / Testing /
Result Aggregator) **sabit agent türleri DEĞİL, rol şablonlarıdır**. Hermes'in "capability is
a property of the SESSION" ilkesinin genellemesi olarak: **rol, agent'ın konfigürasyonunun
adıdır; davranış, konfigürasyondan gelir.**

```rust
/// Bir rol şablonu: config'de tanımlanan, spawn sırasında AgentDescriptor'a
/// çözülen profil. Sabit bir enum DEĞİL — kullanıcı kendi rolünü tanımlayabilir.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoleTemplate {
    /// "research", "coding", "review", "testing", "orchestrator" — serbest isim uzayı.
    /// Built-in adları yalnızca defaults/"preset" niteliğindedir, ayrıcalıklı değildir.
    pub name: RoleName,
    /// Provider rota tercihleri (§4 Provider Router ile aynı şema: primary + fallback).
    pub route: RoutePreference,
    /// Rolün varsayılan tool izinleri (bkz. §7 inherit/restrict semantiği).
    pub permissions: PermissionTemplate,
    /// Varsayılan token bütçe oranı ve deadline.
    pub budget: BudgetTemplate,
    /// Sistem prompt ekleri, skill pinleri, context şablonu.
    pub persona: PersonaSpec,
    /// Bu rolün spawn yetkisi var mı? (Hermes'teki leaf/orchestrator ayrımının generalizasyonu)
    pub can_spawn: bool,
}

/// Spawn anında rol şablonunun çağrı bağlamına "buckle" edilmiş hali.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentDescriptor {
    pub id: AgentId,
    pub role: RoleName,
    pub parent: Option<AgentId>,          // spawn ağacı; kökte None
    pub depth: u32,                        // kök=0
    pub route: ResolvedRoute,              // model/provider/base_url/api_mode çözülmüş
    pub permissions: PermissionSet,        // parent ∩ rol ∩ task talebi (§7)
    pub budget: ResourceBudget,            // çocuk ≤ parent (§7)
    pub max_iterations: u32,
    pub heartbeat_interval: Duration,
    pub deadline: Option<Deadline>,        // inaktivite + wall-clock ayrımı (§6)
    pub output_schema: Option<JsonSchema>, // sonuç sözleşmesi
}
```

Base-hermes'ten gelen ders (tools/AGENTS.md "Delegation"): Hermes'in rol modeli iki sabit
roldur (`leaf`, `orchestrator`) ve yetenek **derinlikten türetilir** — leaf çocuklara
`delegate_task`, `clarify`, `memory`, `send_message`, `cronjob` verilmemesi derinlik
kuralıyla garanti edilir. Bu güvenlik çekirdeğini koruyoruz: *yetki teslimi derinlikten
türetilmeye devam eder*; rol şablonları yalnızca bunun ÜZERİNE kısıt ekleyebilir, asla
genişletemez (monotonic restrict — bkz. §7). "Aggregator" da dahil §9 diyagramındaki
rollere karşılık gelen preset'ler varsayılan config ile gelir, ancak sistem enum'a kilitli
değildir.

Orkestratörün kendisi de bir agenttır: `Orchestrator` rol şablonuyla çalışır, decomposition
kararını LLM'e verdirebilir (§4) ya da yapılandırılmış `SwarmSpec` ile tamamen
belirlenimci koşabilir. Her iki mod da aynı trait'i kullanır (§12).

---

## 4. Dynamic Agent Swarm (§19.3)

§19.3: "Task'ları parçalayan, agent'ları görevlendiren ve sonuçları birleştiren
orkestrasyon." Yaşam döngüsü:

```text
TASK
 │
 ▼
DECOMPOSITION ── orchestrator, task'ı alt görevlere böler
 │                (LLM planı VEYA structured spec; her düğüm: goal, output sözleşmesi,
 │                 öncelik, paylaşılan kaynak ihtiyacı, tahmini maliyet)
 ▼
DEPENDENCY GRAPH ── TaskDAG kurulur; cycle check (Kahn, Hermes kanban_db_graph ile aynı
 │                  algoritma ailesi) reddeder; hazir küme (ready set) hesaplanır
 ▼
ASSIGNMENT ── hazır düğümler, admission control'den kota alır → agent havuzundan
 │            (RoleTemplate → AgentDescriptor) seçilir → subagent spawn
 ▼
EXECUTION ── her agent kendi context'inde koşar; heartbeat + progress event'leri;
 │           dosya claim'leri alınır (§8); bütçe sayaçları scheduler'a akar
 ▼
REPLANNING ── başarısızlık/gecikme/bütçe/yeni bilgi event'leri → lokal veya global
 │            replan kararı (bkz. aşağıda)
 ▼
AGGREGATION ── DAG kökünde merge → validate → report (§10)
```

### 4.1 Planlama algoritması

Belirlenimci çekirdek, LLM'i yalnızca ihtiyaç duyulan yerde kullanır:

1. **DAG kurulumu:** Decompozisyon çıktısı (`Vec<PlannedTask>`, her biri `parents: Vec<usize>`
   indeks listesiyle) TaskDAG'e çevrilir; Kahn cycle check'i hemen koşar. base-hermes'teki
   `decompose_triage_task` + `_validate_children_graph` (hermes_cli/kanban_db_graph.py)
   bunun kanıtlanmış öncüsüdür: tek transaction'da atomik fan-out, cycle'da tüm plan red.
   Aynı sözleşmeyi taşıyoruz: **geçersiz plan hiç yarı yolda bırakılmaz**.
2. **List scheduling (hazır küme üretimi):** her adımda `ready = nodes whose deps all done`;
   ready kümesi, `priority` (statik) + **kritik yol uzunluğu** (dinamik: düğümün kendisi +
   transitive successors'ın beklenen süresi) bileşik anahtarıyla sıralanır. Kritik yoldaki
   iş önce atanır — makespan minimize eden klasik sezgisel.
3. **Atama:** sıradaki iş için agent havuzunda rol uyumu + affinite etiketleri + bütçe
   yeterliliği + claim çakışması (§8) filtreleri uygulanır. Uygun agent yoksa iş kuyrukta
   bekler (fair-share devreye girer, §5).
4. **Spawn öncesi admission:** `scheduler.admit()` max_concurrency ve ResourceBudget
   rezervasyonunu yapar; reddedilirse iş kuyrukta kalır (Hermes'in background pool doluyken
   "reject, don't queue" davranışından farklı olarak, orkestratör kendi kuyruğunu yönettiği
   için queued-model doğrudur; kullanıcı yüzeyindeki tekil `delegate` çağrılarında Hermes
   semantiği korunur — bkz. §13 parity haritası).
5. **Gerçek zamanlı yeniden planlama (replan) tetikleyicileri:**
   - `Failure` event'i → Politika: `Retry{n}` (aynı agent, backoff), `Reassign{agent}`
     (farklı agent, §11), `Split` (görevi küçültüp yeniden dekompoze et), `GiveUp`
     (kök raporuna kısmi başarısızlık yaz, §10).
   - `BudgetExhausted` → düşük öncelikli kalan düğümler daha ucuz rotaya (route downgrade,
     Model Router ile el sıkışma) veya iptale; kritik yol düğümleri öncekiyenir.
   - `Progress` event'lerinde **sürü öngörüsü**: kalan tahmini süre > deadline →
     paralellik artırımı (havuzda boş agent varsa) veya deadline alarmı.
   - Yeni bilgi (örn. bir research agent'ının bulgusu Coding agent'ının kapsamını değiştirirse)
     → DAG'e **dinamik düğüm ekleme** yalnızca eklenen düğümün hiçbir mevcut düğümün ebeveyni
     olmadığı yönündeki monotonic kısıtla (mevcut tamamlanmış işlerin bağımlılıkları asla
     geriye dönük değişmez). Bu, replan'ın patolojik "her şeyi iptal et" uçlarına savrulmasını
     engeller.
   - Replan kararları tümü kayda geçer (`ReplanAudit`), çünkü §19.6 Execution Replay bu
     kayıtların tüketecisidir.

### 4.2 SwarmSpec ve koşucu

```rust
pub struct SwarmSpec {
    pub goal: TaskGoal,
    pub dag: TaskDAG,
    pub pool: Vec<RoleTemplate>,       // role → kaç instance, hangi rotalar
    pub policy: SwarmPolicy,           // max_depth, max_concurrency, replan sınırları
    pub aggregation: AggregationSpec,  // §10
    pub budget: ResourceBudget,        // swarm geneli tavan; çocuklar buradan dilimlenir
}
```

`SwarmRunner`, DAG'i sürer: hazır düğüm → admission → descriptor üret → `hermes-agent`
session'ı aç → task çalıştır → sonuçları `SwarmStore`'a yaz → bağımlı düğümlerin ready
kümesini tazele. Runner'ın kendisi tek tokio task'tır; spawn'lar `JoinSet` ile yönetilir
(§6, §9).

---

## 5. Adaptive Runtime Scheduler (§19.1)

§19.1: "Agent yüküne, task önceliğine, latency ve resource budget'a göre dinamik
scheduling." Bunun konumu: scheduler **kaba kuvvet iş dağıtıcısı değil, kaynak
muhasebecisi + politika motorudur**. Karar girdileri:

| Sinyal | Kaynak | Örnek karar |
| --- | --- | --- |
| Agent yükü | aktif session/llm call sayaçları (her agent, scheduler'a `UsageDelta` bildirir) | global concurrency azalt, yeni spawn'ı kuyruğa al |
| Task önceliği | `PriorityClass` (Interactive > Batch > Scheduled(cron) > Maintenance) | kuyruk sırası + fair-share ağırlığı |
| Latency hedefi | provider ölçümleri (p50/p95, §13 "p50, p95, p99" kuralı) + SLO haritası | SLO'ya yakın risk: düşük önceliği ertele, rota iyileştir |
| Resource budget | `ResourceBudget` rezervasyon tablosu | bütçesi bitmiş swarm'un admission'ı reddedilir |

### 5.1 Preemptive mi cooperative mi?

**Cooperative çekirdek, preemptive eskalasyon.** Gerekçe tokio task modeliyle birebir:

- Rust async'te task'lar yalnızca `.await` noktalarında denetimi bırakır; gerçek preemptive
  kesme YOKTUR. Zaten agent loop'u doğal yapısal yield noktalarıyla doludur: her tool call
  sınırı, her token akışı parçası, her heartbeat — bir `cancel_token` ve `budget_check`
  değerlendirme noktasıdır. (§3'teki "tool execution checkpoint" ile aynı sınırlar.)
- Bu nedenle "preemption" üç basamaklı eskalasyondur:
  1. **Graceful:** `CancellationToken.cancel()` → agent bir sonraki yield'da temiz sarar,
     checkpoint yazar (§11), çıkış kodu `Cancelled` döner.
  2. **Forced:** grace süresi (varsayılan 10s) içinde yanıt yoksa `JoinHandle::abort()`.
     Uygulama içi durum bozulabilir; bu yüzden abort edilebilir durumlar yalnızca
     "yeniden başlatılabilir iş" olarak işaretlenir (§11 ile birleşir).
  3. **Terminal çocuklar:** terminal backend'inde koşan process'ler için Hermes'in
     parent-first teardown mirası korunur: önce parent'a SIGTERM, grace, sonra kalanlara
     (tools/AGENTS.md "Background-process teardown" davranışının Rust karşılığı).
- Preemptive **yeniden çizelgeleme** (yeniden konumlandırma): graceful cancel + checkpoint +
  task'ın ready kuyruğuna geri bırakılması = " preemptive migrate". Uzun LLM çağrısının ortası
  asla kesilmez; çağrı sonunda taşınır.

### 5.2 Fair-share

- Varsayılan politika **weighted deficit round-robin**: kuyruklar `(swarm_id, priority)`
  başına; her swarm ağırlık alır (`SchedulerPolicy.fair_share.weights`). Tek bir 100-agent'lık
  swarm'ın diğer session'ları açlıktırması engellenir — bu, §13 benchmark 3'te (100 agent
  paralel) ölçülecek adaletin teknik karşılığıdır.
- Fair-share, **concurrency semaphore'larıyla** uygulanır: global token bucket (spawn hızı)
  + per-swarm permit havuzu + per-provider rate-limit bütçesi (Provider Router'ın rate-limit
  sinyaliyle beslenir).
- Cron job'ları `PriorityClass::Scheduled` sınıfında aynı kuyruk sistemine girer; gece
  batch'i interaktif oturumu bloklamaz.

### 5.3 SchedulerPolicy sözleşmesi

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchedulerPolicy {
    pub strategy: Strategy,                 // FairShare{weights} | Priority | LatencyAware{slo}
    pub preemption: Preemption,             // Off | Graceful{grace} | Forced{after}
    pub tick_interval: Duration,            // cron tick (parity: varsayılan davranış korunur)
    pub max_concurrency_global: usize,
    pub spawn_rate: TokenBucket,            // örn. 5 spawn/saniye burst 20
    pub fair_share: FairShareConfig,
}

#[async_trait]
pub trait RuntimeScheduler: Send + Sync {
    /// Yeni bir birim iş için izin iste. Kota/bütçe uygunsa `Lease` döner.
    async fn admit(&self, req: AdmissionRequest) -> Result<Lease, AdmitError>;
    /// Çalışan işten kullanım raporu (token, tool call, maliyet).
    async fn report(&self, lease: &Lease, delta: UsageDelta);
    /// Zamanlayıcının işe verdiği öneri: devam / graceful preempt / checkpoint+relinquish.
    async fn advise(&self, lease: &Lease) -> Advise;
    async fn release(&self, lease: Lease, final_delta: UsageDelta);
    /// §13 benchmark dashboard'ının besleneceği anlık görüntü.
    fn snapshot(&self) -> SchedulerSnapshot;
}
```

`AdmissionRequest` alanları: `swarm_id`, `node: Option<TaskNodeId>`, `priority`,
`budget: ResourceBudget talebi`, `affinity`, `deadline`. `Advise::CheckpointAndRelinquish`
yanıtı §11 recovery hattını tetikler.

---

## 6. İzolasyon, parent-child protokolü, spawn ağacı

### 6.1 Context ve session izolasyonu

- **Her subagent kendi context penceresine sahiptir.** Parent konuşma geçmişi paylaşılmaz;
  child'a yalnızca spawn payload'ı (goal + seçili context özeti) gider. Hermes'teki
  `_run_single_child` davranışının Rust karşılığı: child session kendi `SessionId`'siyle
  `hermes-state`'te **kendi session kaydını** açar (`parent_session_id` alanıyla bağlı);
  böylece §19.6 replay ve §3 checkpoint perspektifinden her agent bağımsız izlenebilir.
- Ortak, immutable parçalar (`Arc` system prompt şablonu, rol persona metni) kopyalanmaz
  (§3 "optimizasyon" notu); child'ın kendi state'i yazılabilir ve izoledir.
- Tool state'i de izoledir: child'ın background process'leri child teardown'da sonlanır;
  `handoff` (child → parent devri) Hermes'teki `process_manage(action="handoff")`
  semantiğiyle desteklenir.
- **Prompt cache hijeni:** batch sibling'leri Hermes'teki `prefix_stagger_seconds`
  (prefix_gate) mantığıyla ilk child'ın cache'i ısıtmasını bekleyebilir; multi-agent
  tarafında bu, aynı `SwarmSpec`'i paylaşan kardeşler için `StaggerPolicy` ile modellenir.
  Aynı rol şablonunu kullanan kardeşler, özdeş prefix'i paylaşıp provider cache isabetini
  birlikte yükseltir.

### 6.2 Parent-child mesajlaşma: typed events

Tüm haberleşme tek event modelinden geçer; serbest metin RPC'si yoktur (§18 "async
channels + RPC" kararının typed yüzü):

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum AgentEvent {
    /// Orkestratör → agent: görev emri.
    TaskAssigned { task_id: TaskNodeId, goal: String, context_digest: ContextDigest },
    /// Agent → orkestratör: ilerleme; UI'ya da proje notu.
    Progress { task_id: TaskNodeId, note: String, fraction: Option<f32> },
    /// Liveness: iterasyon sayacı ile; eksikse recovery devreye girer (§11).
    Heartbeat { task_id: TaskNodeId, iteration: u32 },
    /// Görev tamam: `TaskOutcome` (success | failed | cancelled | partial).
    ResultReady { task_id: TaskNodeId, outcome: TaskOutcome },
    /// Yapılandırılmış hata sınıfı — retry/reassign politikası buna bakar (§11).
    Failure { task_id: TaskNodeId, class: FailureClass, detail: String },
    BudgetExhausted { agent: AgentId, spent: TokenUsage },
    /// İptal (§9). Scope'lu; parent'tan child'a cascade edilir.
    CancelRequested { scope: CancelScope, reason: CancelReason },
    /// §8 claim protokolü event yüzü (çoğunlukla doğrudan trait çağrısı kullanılır).
    ClaimGranted { grants: Vec<ResourceKey>, denials: Vec<ResourceKey> },
    /// Parent → child yönlendirme ("steer"); Hermes'teki `delegate_task(action="steer")`.
    Directive { text: String },
}

#[async_trait]
pub trait InterAgentMailbox: Send + Sync {
    /// Agent'a kuyruk. Kuyruk doluysa backpressure hatası — sessiz kayıp yoktur.
    async fn send(&self, to: AgentId, event: AgentEvent) -> Result<(), MailboxError>;
    /// Denemeli gönder (öncelikli event'ler için; doluysa hata).
    fn try_send(&self, to: AgentId, event: AgentEvent) -> Result<(), MailboxError>;
    /// Kendi kuyruğundan bekle.
    async fn recv(&self) -> Option<AgentEvent>;
    /// Topic aboneliği (örn. "swarm.{id}.progress") — broadcast, izleyiciler için.
    fn subscribe(&self, topic: Topic) -> mpsc::Receiver<AgentEvent>;
    /// Posta kutusunu kapatma (drain sonrası recv None döner).
    fn close(&self, to: AgentId);
}
```

Bounded kanallar zorunludur (§13 optimizasyon sırasının "backpressure ve bounded queues"
maddesi): bir child'ın tıkanması orkestratörü bloklayamaz.

### 6.3 Spawn ağacı ve max depth

- `SwarmStore`'da `agents(id, parent_id, depth, role, status, spawned_at, ...)` tablosu;
  her spawn bir kayıt, her terminal durum bir kapanış kaydı.
- `max_depth` default **1** (Hermes parity: düz parent→child), config ile yükseltilebilir;
  floor 1, tavan yok ama her seviye maliyet çarpanı olduğundan >2 için uyarı log'u.
- `max_concurrency`: (a) orchestrator başına `max_concurrent_children` (default 10, Hermes
  parity), (b) runtime global `max_concurrency_global`. Spawn denemesi ikisini de
  admission'dan sormak zorundadır.
- Depth limit aşıldığında davranış Hermes parity: **açık hata mesajı** (hangi config
  yükseltilmeli), sessiz truncate yok.

---

## 7. Budget ve tool izinleri

### 7.1 Per-agent token budget

```rust
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ResourceBudget {
    pub max_prompt_tokens: Option<u64>,
    pub max_completion_tokens: Option<u64>,
    pub max_total_tokens: Option<u64>,
    pub max_cost_milli_usd: Option<u64>,
    pub max_wall_clock: Option<Duration>,
    pub max_tool_calls: Option<u64>,
    pub max_concurrent_llm: Option<u32>,
}

impl ResourceBudget {
    /// Çocuk bütçesi, ebeveynin kalan bütçesinden AŞAĞI sınırlanır (monotonik küçülme).
    /// `delegation.children.budget_fraction: 0.3` gibi oranlar veya mutlak değerler.
    pub fn child_of(parent_remaining: &ResourceBudget, requested: &Self)
        -> Result<ResourceBudget, BudgetError>;
    /// Rezervasyon: admission sırasında üst sınır tahsisi, `report` ile güncellenir.
    pub fn reserve(&self, delta: UsageDelta) -> Result<Reservation, BudgetError>;
}
```

- **Bütçe bitince ne olur?** Token/maliyet tavanı dolan agent `BudgetExhausted` event'i
  üretir; agent'a "son turda özetle ve kapan" directive'i verilir (graceful wrap-up).
  Sonuç `partial` statüsüyle aggregator'a düşer (§10) — Hermes'in "output_schema miss
  olsa bile child'ın çalışması asla çöpe gitmez" ilkesinin bütçe versiyonu.
- Wall-clock ile inaktivite AYRIDIR (Hermes'in önemli dersi, `child_timeout_seconds`):
  default zaman sınırı **inaktivite** bazlıdır (progress yoksa), uzun ama canlı iş
  kesilmez. `max_wall_clock` açıkça opt-in'dir.
- Swarm bütçesi → çocuk bütçeleri spawn'da `child_of` ile bağlanır; toplam çocuk rezervi
  swarm kalanını aşamaz.

### 7.2 Tool izinleri: inherit/restrict semantiği

Kural seti (Hermes'in `_resolve_child_toolsets` davranışının formalizasyonu):

1. **Çocuk asla ebeveynden fazlasını alamaz** (monotonik restrict). Explicit toolset
   talebi, parent'ın etkin setiyle **kesişim**dir.
2. **Deny listesi kalır:** her child'da `delegate` (yetkisi olmayanlar için), `kanban`
   (dispatch-owned işaretleme kanalları) ve `DELEGATE_BLOCKED_TOOLS` karşılığı tool'lar
   düşürülür.
3. **Rol hibesi:** `RoleTemplate.permissions.can_spawn=true` olan rollere spawn yetkisi
   *rol tarafından verilir*, inheritance ile karışmaz ("role-granted, not inherited" —
   Hermes orchestrator'ının delegation toolset'ini koşulsuz geri eklemesinin aynısı).
4. **Endpoint güveni:** parent'ın provider capability/trust seti, çocuk **birebir aynı
   rota** üzerindeyse miras kalır; rota override'ı varsa default-deny (Hermes'in
   `_inherit_parent_capabilities` güven kararı, #94036/#97292 dersleri).
5. **Approval:** child'ın riskli tool çağrıları için approval callback'i parent politikasından
   gelir; default deny (Hermes'te `subagent_auto_approve: false` defaultu korunur).
6. **Sözleşme:** tüm bu semantik §5 Policy Engine'in `PermissionSet` tipiyle paylaşılır;
   multiagent crate'i kendi izin mantığını işlemez, yalnızca kompoze eder.

```rust
pub struct PermissionSet {
    pub allowed_toolsets: BTreeSet<ToolsetName>,
    pub denied_tools: BTreeSet<ToolName>,       // set düzeyinde düşürme
    pub may_spawn: bool,
    pub fs_roots: BTreeSet<PathBuf>,            // filesystem allowlist (§14 güvenlik)
    pub network: NetworkPolicy,
}

impl PermissionSet {
    /// `self = parent ∩ role_template`, sonra task talebiyle kısıtla. Genişletme imkânsızdır:
    /// union hiçbir yerde çağrılmaz; test bunu tip düzeyinde şart koşar (bkz. §14).
    pub fn restrict_to(&mut self, narrower: &PermissionSet);
    pub fn for_child(parent: &PermissionSet, role: &RoleTemplate, task: &TaskConstraint) -> PermissionSet;
}
```

---

## 8. Conflict resolution: aynı dosyaya/kayda eşzamanlı yazma

PLAN.md §9'un vurguladığı kritik ayrıntı. Model: **claim (kiralama) + optimistic locking +
retry/backoff**; §5 Tool Engine ile üç temas noktası var.

```rust
/// Normalize edilmiş kaynak anahtarı: dosya yolu (canonical), DB kaydı (table+pk),
/// veya logical kaynak ("env:production", "branch:main").
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ResourceKey {
    Path { root: PathBuf, rel: Utf8PathBuf },   // canonical; ".." reddedilir
    Record { table: SmolStr, pk: String },
    Logical { namespace: SmolStr, name: SmolStr },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claim {
    pub key: ResourceKey,
    pub owner: AgentId,
    pub mode: ClaimMode,          // Exclusive | SharedRead
    pub issued_at: Instant,
    pub lease_until: Instant,     // TTL kira; heartbeat ile yenilenir
    pub seq: u64,                 // optimistic versiyon sayacı
}

#[async_trait]
pub trait ClaimRegistry: Send + Sync {
    /// Atomik talep: verilen anahtarların hepsi boşsa grant, değilse denial listesi döner.
    /// Ölü/kirasi dolmuş claim'ler anında geri kazanılabilir.
    async fn acquire(&self, owner: AgentId, keys: Vec<ResourceKey>,
                     mode: ClaimMode, ttl: Duration) -> ClaimResult;
    async fn renew(&self, owner: AgentId, keys: &[ResourceKey], ttl: Duration) -> Result<(), ClaimError>;
    async fn release(&self, owner: AgentId, keys: &[ResourceKey]);
    async fn inspect(&self, key: &ResourceKey) -> Option<Claim>;
}
```

**Sözleşmeler:**

1. **Tool Engine'e giriş kapısı:** `Write`/`Edit`/`Patch` sınıfı tool çağrıları, dispatch
   öncesi multiagent'ın claim kontrolüne gider. Agent claim'siz yazmaya kalkarsa tool
   hatası döner; agent protokolü gereği önce `acquire` çağırır (tool seviyesinde ayrı bir
   "claim" tool'u, Policy Engine'de varsayılan izinli).
2. **Optimistic versiyon kontrolü:** claim verildiğinde kaydın `seq`'i Tool Engine'in
   `WriteGuard{key, expected_seq}`'ine yansır; gerçek yazma anında dosya mtime+içerik
   hash'i (veya DB satır versiyonu) hâlâ `expected_seq` ile aynıysa yazma uygulanır.
   Değişmişse `ConflictDetected` hatası → agent'a geri besleme; agent diff'i okuyup
   yeniden patch üretir.
3. **Retry/backoff:** claim reddi, jitter'lı üstel backoff ile otomatik yeniden denenir
   (orkestratörde, model token'ı yakmadan); KIRALAMA kirası dolan agent'ın çalışması
   `ClaimExpired` hatasıyla durur ve işi §11 yeniden atama akışına düşer.
4. **Deadlock önleme:** aynı anda birden fazla claim isteyen agent'lar anahtarları
   **kanonik sırayla** ister (toplam sıra → döngüsel bekleme imkânsız). 3+ anahtarlı
   taleplerde "hepsini birden al ya da hiç alma" (atomic all-or-nothing) uygulanır.
5. **Kapsam:** claim'ler swarm içi kayıt havuzunda yaşar; farklı swarm'lar arası çakışma,
   ortak claim registry'nin (ve gerektiğinde worktree izolasyonunun — Hermes'in
   `worktree_isolation` davranışının devamı) işidir.

Bu model Hermes'te yoktur; Hermes'te bu sınıf çakışma yalnızca worktree izolasyonuyla
ya da tek-yazıcı konvansiyonuyla önlenir. Fark **bilinçli bir ek özellik**tir (§19.3
swarm'ının doğal gereği): paralel coding agent'ları aynı depoda çalışabilmelidir.

---

## 9. Cancellation: parent cancel → child cascade

**Teknik şart (§17.2 demo + §13 senaryo 10):** 100 agent koşarken bir agent'ın iptali
diğer 99'u etkilememeli; bir swarm'ın iptali onun ağacını komple kapatmalı; cron/adaptive
scheduler'ın diğer işleri etkilenmemeli.

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum CancelScope {
    /// Tek agent (demo senaryosu: "bir agent'ı iptal et").
    One(AgentId),
    /// Bir agent ve tüm torunları (subtree).
    Subtree(AgentId),
    /// Tüm swarm (kök cancel).
    Swarm(SwarmId),
    /// Runtime geneli acil durum (admission kontrolünü de boşaltır).
    Runtime,
}

pub enum CancelReason { UserRequest, Deadline, BudgetExhausted, ParentFailed, SchedulerPreempt }
```

- **Mekanizma: token ağacı.** Her agent task'ı bir `tokio_util::sync::CancellationToken`
  taşır; child token'ı parent token'ından türetilir (`child_token()`): parent iptal olursa
  çocuklar otomatik iptal olur — cascade, kütüphane ilkelidir, elle yazılan fan-out hatası
  imkânsızlaşır. Scope'a göre: `One` yalnızca o agent'ın token'ı; `Subtree` agent'ın
  token'ı (çocukları ondan türediği için otomatik cascade); `Swarm` kök token.
- **Graceful akış:** cancel → agent loop cancel noktasında (tool sınırı/await) durur,
  checkpoint yazar, `ResultReady{status: cancelled}` üretir; DAG'deki bağımlıları
  politikaya göre ya iptal edilir ya `SkipDependency` ile devam eder (opsiyonel politikada
  bağımsız dal çalışmaya **devam etmek zorundadır** — demo şartının DAG karşılığı).
- **Turn-stop ayrımı (Hermes'ten alınan önemli davranış):** kullanıcı arayüzündeki "turn
  durdur" hard-interrupt'ı yalnızca aktif (senkron) çocukları kapatır; background
  birimleri kasıtlı olarak hayatta bırakır. Bizde eşleniği: `CancelScope::One` arayüz
  iptalidir, `Swarm` kök iptalidir; ikisi karıştırılmaz.
- **Denetim:** her iptal, `CancelRequested` event'i + kime iletildiği + her agent'ın son
  durumu raporlanır; iptal edilen agent'ın session kaydı `cancelled_by` ile kapanır.

---

## 10. Result aggregation

§9 diyagramındaki "Result Aggregator — Merge · Validate · Report" ve DAG kökü birleşir:

1. **Merge:** her `ResultReady`, node çıktısını `SwarmStore`'a yazar; bağımlı node'lar
   çıktıyı payload olarak alır (büyük çıktılar referansla — content-addressed blob, §3
   storage). Kök node'ın "merge" adımı, aggregator'ın merge stratejisini çalıştırır:
   `Concat`, `Structured{schema}`, `Vote{majority}`, `Diff` (aynı görevi koşan çift
   agent'ların diff'i), veya orkestratör agent'ın kendisinin LLM ile sentezlemesi.
2. **Validate:** node output_schema'ları tek tek doğrulanır (Hermes output_schema
   semantiği: bir retry hakkı; ardından `schema_valid: false` ama sonuç **saklanır**).
   Kök rapor şeması da doğrulanır.
3. **Report:** `SwarmReport` üretir: node başına status/duration/token/maliyet, genel
   `success | partial | failed`, replay için event akışı referansı, kısmi başarılı
   detayları.

```rust
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwarmReport {
    pub swarm_id: SwarmId,
    pub status: SwarmStatus,                 // Success | Partial | Failed | Cancelled
    pub nodes: BTreeMap<TaskNodeId, NodeReport>,
    pub totals: TokenUsage,
    pub warnings: Vec<String>,               // schema_valid:false, claim çatışmaları, replan kaydı
    pub event_log_ref: StoreRef,             // §19.6 replay için
}

#[async_trait]
pub trait ResultAggregator: Send + Sync {
    async fn accept(&self, node: TaskNodeId, outcome: TaskOutcome) -> Result<(), AggregateError>;
    /// Tüm kök girdileri gelince tam rapor; bekleyen olmadan çağrılırsa kısmi rapor.
    async fn finalize(&self) -> Result<SwarmReport, AggregateError>;
    fn snapshot(&self) -> SwarmReport;       // anlık (kısmi dahil) — canlı dashboard besler
}
```

**Kısmi başarılı durumlar birinci sınıftır:** `Partial` statüsü hangi dalların
başarılı/başarısız/iptal olduğunu net listeler; caller (CLI, gateway, cron job)
kısmi raporu kabul edip "kalanı sonra sürdür" (`SwarmHandle::resume_partial`) kararı
alabilir.

---

## 11. Failure recovery

- **Crash tespiti:** heartbeat sözleşmesi — her agent `heartbeat_interval` (default 15s)
  aralığında `Heartbeat` yayınlar; `recovery::watchdog` kaç heartbeat kaçırınca lease'i
  düşürür? Varsayılan: 3 ardışık eksik (≈45s) → lease düşer, node `ready` kuyruğuna geri
  döner. Bu, Hermes cron'undaki "pending_slot + dead-owner restore ONCE" ve kanban'daki
  "stale claim reclaim (pid, started_at parmak iziyle)" kombinasyonunun tek-process
  (tokio) karşılığıdır: liveness parmak izi `JoinHandle` + son heartbeat zamanıdır,
  PID yoktur (aynı process içi), çapraz-process modunda (ileride) `(pid, start_time)`
  parmak izi devreye girer.
- **Yeniden atama politikası:** `ReassignPolicy { max_attempts: 3, backoff: Exponential{base: 2s, jitter: 0.3},
  prefer_same_role: true, forbid_agents: [crash edenler] }`. Her yeniden deneme yeni
  `AgentDescriptor` ile taze spawn'dır (çürüyen durum taşınmaz), ama **checkpoint'ten
  devam** opsiyonu vardır:
- **Checkpoint entegrasyonu (§3 CheckpointStore):** agent loop her tool çağrısı sınırında
  yapılandırılabilir checkpoint yazar (§3'ün "tool execution checkpoint" özelliği).
  `ReassignPolicy.resume_from_checkpoint: true` ise yeni agent aynı session checkpoint'ini
  yükleyip kaldığı yerden devam eder; `false` (default) ise taze başlar ve checkpoint yalnızca
  audit/replay içindir. Kron işi benzeri kalıcılık isteyen swarm'lar için: swarm spec
  `durable: true` → swarm çalışması scheduler job store'a yazılır ve runtime restart'ında
  `ready` durumundaki node'lardan otomatik sürdürülür (Hermes'te "background delegation
  process-local'dır; kalıcılık için cronjob kullan" doktrininin Rust'taki tek çatı
  cevabı).
- **Sonsuz döngü koruması:** kanban'daki `failure_limit` auto-block (default 2 ardışık
  hata → task bloke) burada `node.blocked` statüsüdür; terminal hata sınıfları
  (credential revoked, provider yok — Hermes'in exit-78 sınıfı) ilk denemede sticky
  bloke tetikler.
- **Parent crash'i:** parent ölürse tüm token ağacı drop olur (cascade); `durable: true`
  ise watchdog parent'ın yarım kalan DAG'ini "yetim" işaretler ve configurable: default
  olarak yetim swarm durdurulur (güvenli varsayım), `orphan_policy: adopt` ile üst
  orkestratör/devralan devralabilir.

---

## 12. Trait sözleşmeleri (derlenebilir Rust imzaları)

Aşağıdaki imzalar crate'lerin iskeletidir; tümü `hermes-core` temel tiplerine dayanır
(`Result<T,E>`, `Arc`, `tokio::sync` kanalları, `serde`). Her trait `Send + Sync` ve
`#[async_trait]`.

```rust
use std::{collections::{BTreeMap, BTreeSet}, path::PathBuf, sync::Arc, time::Duration};
use serde::{Serialize, Deserialize};
use async_trait::async_trait;

pub type AgentId = SmolStr;
pub type TaskNodeId = SmolStr;
pub type SwarmId = SmolStr;
pub type RoleName = SmolStr;

/// Orkestrasyonun giriş noktası. İki somutlaştırma planlanır:
/// `LlmOrchestrator` (dec. dön. kararları modele verir) ve `StaticOrchestrator`
/// (yapılandırılmış SwarmSpec'i aynen koşar). Her ikisi aynı trait'i uygular.
#[async_trait]
pub trait Orchestrator: Send + Sync {
    /// Task'ı dekompoze edip DAG üretir. Dönen plan henüz çalışmaz.
    async fn plan(&self, goal: TaskGoal, budget: ResourceBudget) -> Result<SwarmSpec, PlanError>;
    /// Swarm'ı başlatır; canlı kontrol için handle döner.
    async fn execute(&self, spec: SwarmSpec) -> Result<SwarmHandle, OrchestratorError>;
    /// Çalışan swarm'a gelen bir event (failure, budget, progress) için replan kararı.
    async fn replan(&self, handle: &SwarmHandle, event: AgentEvent) -> Result<ReplanDecision, OrchestratorError>;
    /// Scope'lu iptal (§9). Kullanıcı yüzeyi ve scheduler preempt bu yolu kullanır.
    async fn cancel(&self, handle: &SwarmHandle, scope: CancelScope, reason: CancelReason) -> Result<(), OrchestratorError>;
}

/// Kullanıcının/konfigürasyonun tanımladığı çalıştırma birimi (§4.2).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SwarmSpec {
    pub goal: TaskGoal,
    pub dag: TaskDAG,
    pub pool: Vec<RoleTemplate>,
    pub policy: SwarmPolicy,
    pub aggregation: AggregationSpec,
    pub budget: ResourceBudget,
    pub durable: bool,
}

/// Agent profili: rol şablonunun spawn anındaki çözümlenmiş hali (§3).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentDescriptor {
    pub id: AgentId,
    pub role: RoleName,
    pub parent: Option<AgentId>,
    pub depth: u32,
    pub route: ResolvedRoute,
    pub permissions: PermissionSet,
    pub budget: ResourceBudget,
    pub max_iterations: u32,
    pub heartbeat_interval: Duration,
    pub deadline: Option<Deadline>,
    pub output_schema: Option<schemars::Schema>,
}

/// Bağımlılık grafiği: Kahn cycle-check, ready-set, topo sıra, kritik yol.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TaskDAG {
    nodes: BTreeMap<TaskNodeId, TaskNode>,
    edges: BTreeMap<TaskNodeId, BTreeSet<TaskNodeId>>, // dep → ona bağlı olanlar
}

impl TaskDAG {
    /// Düğüm ekle; aynı id iki kez eklenemez.
    pub fn add_node(&mut self, node: TaskNode) -> Result<(), DagError>;
    /// Kenar ekle (from: bağımlılık, to: bağımlı). Cycle yaratıyorsa Kahn ile RED.
    pub fn add_edge(&mut self, from: &TaskNodeId, to: &TaskNodeId) -> Result<(), DagError>;
    /// Bağımlılıkları tamamlanmış düğümler — atanmaya hazır küme.
    pub fn ready_set(&self, done: &BTreeSet<TaskNodeId>) -> Vec<TaskNodeId>;
    /// Topolojik sıra (deterministik: id sırasıyla tie-break) veya cycle hatası.
    pub fn topological_order(&self) -> Result<Vec<TaskNodeId>, CycleError>;
    /// Kritik yol ağırlığı (list scheduling için); `estimate` node başına beklenen süre.
    pub fn critical_path_from(&self, id: &TaskNodeId, estimate: &dyn Fn(&TaskNode) -> Duration) -> Duration;
    /// Monotonik replan için: SALT yaprak ekleme (mevcut düğüme bağımlılık eklenemez).
    pub fn attach_leaf(&mut self, node: TaskNode, deps: BTreeSet<TaskNodeId>) -> Result<(), DagError>;
}

/// Agent'lar arası posta: typed event kuyruğu + topic broadcast (§6.2).
#[async_trait]
pub trait InterAgentMailbox: Send + Sync {
    async fn send(&self, to: AgentId, event: AgentEvent) -> Result<(), MailboxError>;
    fn try_send(&self, to: AgentId, event: AgentEvent) -> Result<(), MailboxError>;
    async fn recv(&self) -> Option<AgentEvent>;
    fn subscribe(&self, topic: Topic) -> tokio::sync::mpsc::Receiver<AgentEvent>;
    fn close(&self, to: AgentId);
}

/// §19.1 politika + admission sözleşmesi (§5.3'ten).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SchedulerPolicy {
    pub strategy: Strategy,
    pub preemption: Preemption,
    pub tick_interval: Duration,
    pub max_concurrency_global: usize,
    pub spawn_rate: TokenBucket,
    pub fair_share: FairShareConfig,
}

#[async_trait]
pub trait RuntimeScheduler: Send + Sync {
    async fn admit(&self, req: AdmissionRequest) -> Result<Lease, AdmitError>;
    async fn report(&self, lease: &Lease, delta: UsageDelta);
    async fn advise(&self, lease: &Lease) -> Advise;
    async fn release(&self, lease: Lease, final_delta: UsageDelta);
    fn snapshot(&self) -> SchedulerSnapshot;
}

/// Bütçe muhasebesi (§7.1).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ResourceBudget {
    pub max_prompt_tokens: Option<u64>,
    pub max_completion_tokens: Option<u64>,
    pub max_total_tokens: Option<u64>,
    pub max_cost_milli_usd: Option<u64>,
    pub max_wall_clock: Option<Duration>,
    pub max_tool_calls: Option<u64>,
    pub max_concurrent_llm: Option<u32>,
}

impl ResourceBudget {
    /// Çocuk bütçesi kısıtı: her alan, parent kalanının altında sınırlandırılır;
    /// istek parent'ı aşıyorsa `BudgetError::ExceedsParent` (sessiz kırpma yok —
    /// config hatası erken görünür olmalı).
    pub fn child_of(parent_remaining: &ResourceBudget, requested: &Self) -> Result<Self, BudgetError>;
    /// Rezervasyon: `Ok(Reservation)` toplam tavanı aşmadıysa.
    pub fn reserve(&self, delta: &UsageDelta) -> Result<Reservation, BudgetError>;
    pub fn remaining(&self) -> ResourceBudget;
}

/// §10 aggregation sözleşmesi.
#[async_trait]
pub trait ResultAggregator: Send + Sync {
    async fn accept(&self, node: TaskNodeId, outcome: TaskOutcome) -> Result<(), AggregateError>;
    async fn finalize(&self) -> Result<SwarmReport, AggregateError>;
    fn snapshot(&self) -> SwarmReport;
}
```

İlave yardımcı tipler (uygulamada tanımlanacak, burada sözleşme düzeyinde adlandırılır):
`TaskGoal`, `TaskNode{goal, priority, role_hint, output_schema, estimated, resource_needs}`,
`SwarmPolicy{max_depth, max_concurrency, reassign: ReassignPolicy, stagger: StaggerPolicy,
claim_default_ttl, orphan_policy}`, `ReplanDecision{Proceed, Retry{backoff}, Reassign{hint},
Split{children}, GiveUp{reason}, Extend{leaves}}`, `FailureClass{ProviderError, PolicyDenial,
ToolCrash, SchemaMismatch, Budget, Timeout, Unknown}`, `TaskOutcome`, `ClaimResult`,
`CancelScope`/`CancelReason` (§9), `Lease`, `UsageDelta{prompt, completion, tool_calls,
cost_milli_usd}`, `Advise{Continue, GracefulPreempt{deadline}, CheckpointAndRelinquish}`.

---

## 13. base-hermes parity haritası

| Hermes (base-hermes) | Konum | HERMES RUST karşılığı | Parite durumu |
| --- | --- | --- | --- |
| `delegate_task` tool (spawn/list/steer/stop/continue) | `tools/delegate_task_tool.py`, `agent/subagents/spawn.py` | `multiagent::spawn` araç yüzü + `Orchestrator::cancel/replan` | Parity (aynı 5 aksiyon) |
| Tek/batch spawn, `tasks:[...]` | `spawn.py::delegate_task` | `SwarmSpec.dag` (batch = bağımsız düğümler) | Genişletilmiş: DAG bağımlılık ekler |
| `delegation.max_concurrent_children` (default 10, reject-don't-queue background'ta) | `subagents/config.py` | `SwarmPolicy.max_concurrency` + admission | Parity; orkestratör içi kuyruk ekstra |
| Roller: leaf/orchestrator, derinlikten türeyen capability | `subagents/toolsets.py` | `RoleTemplate.can_spawn` + monotonic restrict | Genelleştirilmiş; güvenlik semantiği korunur |
| `max_spawn_depth` default 1 | `subagents/config.py` | `SwarmPolicy.max_depth` | Parity |
| `background` completion queue, `independent_completions`/`group` birimleri | `subagents/background.py`, `batch.py` | Mailbox event akışı + `AggregationSpec.delivery` | Parity; event modeli typed |
| `child_timeout_seconds` (inaktivite, progress'te sıfırlanan) | `subagents/config.py` | `Descriptor.deadline` (inactivity) | Parity; default sınırsız korunur |
| `heartbeat=N` event'i | `process_registry._heartbeat_loop` | `AgentEvent::Heartbeat` + recovery watchdog | Genişletilmiş: recovery için de kullanılır |
| `output_schema` + tek retry + `schema_valid:false` sakla | `subagents/output_schema.py` | `AggregationSpec.validate` | Parity birebir |
| Stop fan-out: hard-interrupt yalnız `_active_children`; background bağımsız; `/stop` hepsini bitirir | `tools/AGENTS.md Delegation` | `CancelScope::One` vs `CancelScope::Swarm` ayrımı | Parity (anlam ayrımı korunur) |
| Child toolset: parent kesişimi, blocked list, orchestrator'a delegation role-granted | `subagents/toolsets.py` | `PermissionSet::for_child` | Parity formalize |
| Credential/route mirası; endpoint-scoped trust; api_mode re-derive | `subagents/config.py::_resolve_child_runtime` | `ResolvedRoute` çözümleyicisi (Provider Engine ile) | Parity; karar rust tarafında tek yerde |
| `subagent_auto_approve` default deny | `subagents/config.py` | Approval callback default deny | Parity |
| `worktree_isolation` | `subagents/config.py`, `subagents/worktree.py` | Worktree isolation backend (Tool Engine/adapter) | Parity opsiyon |
| auto-resume (`auto_resume.py`, `continuation.py`) — duran child'ı deadline'a kadar sürdürme | `agent/subagents/` | `ReassignPolicy` + `resume_partial` | Genişletilmiş (checkpoint devamlı) |
| `delegation.pause` operatör kill-switch | TUI/RPC | Runtime admission kapısı (`Runtime` scope'a önlem) | Parity |
| `DELEGATED_CHILD_ENV_MARKER` + kanban fence | `agent/delegation_context.py` | Spawn descriptor'da lineage bağlamı; path-fence | Parity (env değil, yapılandırılmış alan) |
| Cron: job store + tick, schedule tipleri (duration/every/cron/ISO), timezone, grace, catch-up, `next_run_at` before dispatch, `pending_slot`, tick lock, headless refuse, inflight (home,job) | `cron/jobs.py`, `cron/scheduler.py`, `job_definition.py` | `hermes-scheduler::cron` modülü — invariants aynen taşınır | Parity (davranış sözleşmeleri testle sabitlenir) |
| Cron `context_from` (önceki job çıktısını sonrakine ver) | `JOB_DEFINITION_FIELDS` | Scheduler job zinciri; DAG ile birlikte kullanılabilir | Parity |
| Kanban board: SQLite, dispatcher (reclaim/promote/claim/spawn), failure auto-block, `(pid,started_at)` liveness | `hermes_cli/kanban_*.py` | `SwarmStore` + admission; liveness tokio içi | Genişletilmiş; tek runtime içinde yerel sürüm |
| Checkpoint sistemi (`agent/checkpoints/`) | manager/refs/pruning | §3 CheckpointStore sözleşmesi; recovery `resume_from_checkpoint` | Parity + multi-agent entegrasyonu |

**Bilinçli farklar:** (1) conflict resolution/claim sistemi Hermes'te yok — yeni özellik;
(2) DAG'li swarm Hermes'te yok (kanban graph yalnızca kalıcı iş kuyruğu tarafında) — yeni
özellik; (3) adaptive scheduler Hermes'te yok — yeni özellik; (4) Hermes'in "background
delegation process-local, kalıcılık için cron" bölünmesi, Rust'ta `durable: true` seçeneğiyle
tek çatıya alınır; (5) Hermes'in kanban'ı ayrı CLI/board ürünü kalır; bizim swarm store
onun yerine geçmez, farklı problemi çözer (kalıcı çok-profil iş tahtası vs. tek run
orkestrasyonu).

---

## 14. Test stratejisi ve kabul kriterleri

### Test stratejisi

1. **Deterministik DAG testleri (unit):** `TaskDAG` için tablo-testli durumlar — cycle
   reddi, self-edge reddi, ready-set doğruluğu, topo sıra determinizmi, `attach_leaf`
   monotoniği. Saat bağımlılığı yok (sanal saat); LLM yok.
2. **Runner simülasyonu:** `hermes-testing` crate'inden fake `ModelProvider` (script'li
   yanıt kuyruğu) + fake scheduler ile swarm koşturma: all-success, fail→retry→success,
   fail→reassign→success, fail×N→block, budget-exhaust→partial, deadline-exceed→cancel.
   Her senaryo event log'unun tam sırası doğrulanır (event-sourcing test).
3. **Cancellation testleri:** (a) tek agent iptal → diğerleri tamamlanır (demo şartının
   otomatik karşılığı; 100 agent'lık küçük ölçekli varyantı integration'da); (b) subtree
   iptal → yalnız torunlar `cancelled`; (c) graceful → abort eskalasyon zamanı; (d) token
   drop cascade.
4. **Conflict testleri:** iki agent aynı kaynağa claim → biri denial; TTL dolması →
   reclaim; optimistic write çatışması → `ConflictDetected` → agent yeniden patch akışı;
   sıralı talep ile deadlock impossible kanıtı (property-based test: rastgele claim
   sıraları, sonsuz bekleme yok).
5. **Recovery testleri:** heartbeat kesme (tokio time pause ile), lease düşüşü, checkpoint
   resume'un session'ı doğru yüklediği, durable swarm'ın "restart" (runner'ı düşürüp yeni
   runner ile aynı store'u açma) sonrası kaldığı yerden devamı.
6. **Scheduler testleri:** fair-share adaleti (iki swarm yarışı, dönüşüm oranları beklenen
   aralıkta), admission limitleme, spawn rate bucket, cron invariants (next_run before
   dispatch, pending_slot restore-once, timezone pin — Hermes invariant'larının 1:1
   portları, `cron/AGENTS.md` listesine test testi).
7. **Benchmark entegrasyonu (§13):** senaryo 3 (100 agent paralel) ve senaryo 10
   (cancellation & recovery) — `benchmarks/` altında tekrarlanabilir koşucular; multi-agent
   metriği "eşzamanlı task sayısı" + p50/p95/p99 spawn-to-first-token ve tamamlama
   latency'ları. Hermes Python ile aynı makine/veri/eşit concurrency protokolü.

### Kabul kriterleri (Phase 3 çıkış)

- [ ] Tek `delegate` çağrısı (tek + batch) Hermes semantiğiyle çalışır: konfigüre
      `max_concurrent_children` saygısı, background/inline, output_schema davranışı.
- [ ] `SwarmSpec` ile DAG'li koşu: bağımlılık sırası bozulmadan, kritik-yol önceliğiyle
      atama; cycle kabul etmez.
- [ ] Demo şartı otomasyonu: N≥2 eşzamanlı agent'tan biri `CancelScope::One` ile iptal
      edilir, diğerleri etkilenmez ve rapor `Partial`/`Success` doğru statülenir.
- [ ] Per-agent budget ihlali graceful kapanış üretir; sonuç çöpe gitmez (`partial` + özet).
- [ ] Tool permission monotonic restrict: hiçbir test senaryosu child'a parent'tan fazla
      izin veremez (property-based test ile aranır).
- [ ] Claim registry: aynı kaynağa paralel yazma girişimi en az birinde `ConflictDetected`
      üretir ve veri kaybı olmaz (iki patch'in çakışan hunk'ı asla sessiz üzerine yazılmaz).
- [ ] Crash recovery: heartbeat kaybı ≤ watchdog eşiği + backoff içinde yeniden atamayla
      sonuçlanır; toplam iş kaybı = 0 (durable modda restart dahil).
- [ ] Cron invariants test paketi yeşil (Hermes'ten port edilen davranış sözleşmeleri).
- [ ] p50/p95/p99 ölçümleri benchmark dashboard'ına akar (§13 raporlama kuralı: yalnız
      ortalama yayınlanmaz).

---

## 15. Phase haritası

| Öğe | Phase | Not |
| --- | --- | --- |
| `TaskDAG`, mailbox, swarm store şeması | Phase 0 (bu doküman) → Phase 1'de tipler | Trait'ler `hermes-multiagent` iskeletinde derlenebilir olmalı |
| Basit delegation (tek + batch, roles, depth, budget) | **Phase 3** | Hermes delegate_task parity; §9'un 8 özelliği |
| Conflict resolution + claim registry | **Phase 3** | Tool Engine `WriteGuard` hattıyla birlikte |
| Cancellation cascade + recovery v1 (heartbeat/reassign) | **Phase 3** | Demo şartı Phase 3 çıkışında kanıtlanır |
| `hermes-scheduler` cron + event-driven jobs (parity) | **Phase 3** | `cron/AGENTS.md` invariant'ları port edilir |
| Dynamic Agent Swarm full (replan, split, aggregation stratejileri) | **Phase 3 sonu → Phase 4** | LLM-backed decomposition + replan audit |
| Adaptive Runtime Scheduler (fair-share, latency-aware, preemption ladder) | **Phase 4** | §15'te Phase 4 = optimization; adaptive scheduling buradadır. Girdi sinyalleri Phase 3'ten toplanmaya başlar (metrics instrumentation şimdiden yazılır) |
| Benchmark: 100-agent senaryosu + cancellation/recovery senaryosu | Phase 4 → Phase 5 raporu | §13 protokolü |

Kesişen takvim notu: §15'te Phase 3 "Multi-agent, Scheduler, Learning loop, WASM plugins,
Gateway, Messaging adapters, API server, ACP" içerir — multi-agent ve scheduler aynı
phaseta eşzamanlı gelişir; bu yüzden §2'deki bağımlılık yönü (scheduler altta) kritiktir:
multiagent, scheduler'ın ilk sürümünü `SchedulerPolicy` arayüzüyle tüketebilir, cron olgunlaşması
onları bloklamaz.

---

## 16. Açık sorular ve riskler

1. **Cross-process swarm (açık):** v1 tek-process (modular monolith, §18) varsayar. İleride
   dağıtık execution gerekirse claim registry ve lease tablosu PostgreSQL'e taşınabilir
   (§3 storage); trait'ler buna uygun tasarlandı ama wire protokolü tanımlı değil. Dağıtık
   ihtiyaç kanıtlanana kadar ertelenir (PLAN.md §18 uyarısı).
2. **Abort anında tutarlılık (risk):** `JoinHandle::abort()` mid-tool-call durumda Tool
   Engine yan etkilerini gerialamaz. Risk azaltımı: abort yalnızca idempotent/idempotency-key
   sahipli tool'lar için escalation'da; Tool Engine'in idempotency key özelliğiyle sözleşme
   (Ajan #Tool Engine ile teyit gerekli).
3. **Fair-share parametreleri (açık):** ağırlık default'ları ve starvation ölçütü
   benchmark'larla kalibre edilmeli; Phase 4 öncesi preliminary değerler (weights eşit,
   aging ile starvation önleme) yerleşiktir.
4. **LLM decomposition kalitesi (risk):** orkestratörün ürettiği DAG hatalı/büyük olabilir.
   Mitigation: node sayısı ve derinlik üst sınırları, `Split` yerine `GiveUp` default'u,
   replan audit + §19.6 replay ile inceleme. Decomposition prompt'unun eval seti Phase 3
   başında kurulmalı.
5. **Claim TTL ve uzun tool'lar (açık):** uzun süreli terminal/browser işlemlerinde claim
   yenileme ile tool çalışması arasında yarış var; çözüm adayı: Tool Engine dispatch'i
   claim'i otomatik renew ederek çağrı boyunca tutar. Tool Engine ajanıyla netleştirilecek.
6. **`output_schema` doğrulama crate'i (açık):** JSON Schema doğrulaması için
   `jsonschema` crate'i mi, kendi minimal doğrulayıcı mı? Provider tarafının structured
   output yetenekleriyle ortak karar (Ajan #Provider ile).
7. **Kanban ile ilişki (açık):** base-hermes kanban'ı "kalıcı çok-profil iş tahtası" olarak
   feature parity listesindedir (§1'de ayrı satır değil ama cron/AGENTS.md kapsamında).
   `hermes-multiagent`'ın `SwarmStore`'u kanban'ı yerine koymaz; kalıcı tahta ayrı modül
   olarak Phase 3'te değerlendirilmeli — hangi ajana ait olduğu (scheduler mı ayrı mı)
   netleştirilmeli.
8. **Provider rate-limit sinyali (bağımlılık):** adaptive scheduler'ın spawn-rate kararları
   Provider Router'ın rate-limit/health sinyaline bağlı; o ajandaki trait'in alan adlarıyla
   eşleşmesi için ortak tip (`ProviderHealthSnapshot`) core'a alınmalı.
9. **Windows platform (risk):** terminal teardown semantiği (parent-first sinyal) Windows'ta
   POSIX sinyalleri karşılığıyla (job object / taskkill tree) farklıdır; Hermes'in
   `gateway_windows*` deneyimi referans. Çapraz platform test matrisi Phase 3'te şart.
10. **Token hesap doğruluğu (risk):** bütçe kesintisi, streaming sırasında tam token sayısı
    ancak yanıt sonunda kesinleşir; rezervasyon + mutabakat (reconcile) modeli seçildi —
    provider usage raporlamasındaki boşluklar (cache read/write ayrımı) hesap hatası
    kaynağı; Provider Engine usage normalizasyonuyla ortak tip gerekli.
