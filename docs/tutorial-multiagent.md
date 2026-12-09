# Tutorial — Multi-agent orkestrasyonu

> **Amaç:** `hermes-multiagent` çekirdeğiyle bir planı (TaskDAG) paralel
> subagent'lara dağıtmak, kira gözcüsü (lease watchdog) ile kaynak
> çakışmalarını önlemek ve optimistic locking (CAS) ile eşzamanlı yazmaları
> çözmek. Tüm API adları koddandır: `hermes-multiagent`, `hermes-scheduler`,
> `hermes-agent`.
>
> Ön koşullar: [tutorial-agent-loop.md](tutorial-agent-loop.md) (turn/bütçe),
> [tutorial-tools.md](tutorial-tools.md) §8 (SharedWriteGate — CAS burada
> orkestratörle buluşur).

---

## 1. Üç sözleşme: spec, runner, orchestrator

Çalışma modeli (`crates/hermes-multiagent/src/orchestrator.rs`):

```text
PlanDagInput ──▶ TaskDAG (hermes-scheduler, Kahn) ──▶ dalga dalga spawn
    │                 │
    │                 └── hazır küme: bağımlılıkları tamamlanmış Pending adımlar
    ▼
JoinSet + Semaphore (max_concurrency) ──▶ AgentRunner::run (tokio task)
    │                                        │
    │  agent → orkestratör: progress (mpsc)  │
    │  orkestratör → agent: cancel (mpsc)    │
    ▼                                        ▼
ResultAggregator (merge + conflict) ──▶ OrchestrationReport
```

- [`SubagentSpec`] — **çalıştırma sözleşmesi**: adım kimliği, rol, system
  prompt, görev metni, tool izinleri, token bütçesi, turn sınırı, opsiyonel
  provider ipucu ve kaynak beyanı.
- [`AgentRunner`] — **yürütücü sözleşmesi**: orkestratör spec + [`StepContext`]
  verir, [`StepOutcome`] alır. Gerçek gerçekleme [`HermesAgentRunner`]
  (hermes-agent'ın `run_simple_turn` public API'sini çağırır); offline testler
  için [`MockAgentRunner`].
- [`Orchestrator`] — **sürücü**: planı DAG'e çevirir, dalga dalga spawn eder,
  retry/skip/iptal politikasını uygular, raporu birleştirir.

Rol sabit bir enum değildir: serbest isim uzayıdır (`"research"`, `"coding"`,
`"review"`, …) ve yetki monotoniktir — `tool_allowlist` yalnız **kısıtlar**,
asla genişletmez (docs/09 §7.2).

## 2. Plan girişi: `PlanDagInput`

```rust
use hermes_multiagent::{PlanDagInput, PlanStepInput, SubagentSpec};

let araştır = SubagentSpec::new("ara", "research", "Rust async runtime seçeneklerini özetle")
    .with_tool_allowlist(["web_fetch"])
    .with_token_budget(64_000)
    .with_max_turns(4);

let yaz = SubagentSpec::new("yaz", "coding", "Özetten README taslağı çıkar")
    .with_tool_allowlist(["read_file", "write_file"])
    .with_token_budget(96_000)
    .with_max_turns(6)
    .with_resources([hermes_scheduler::claim::ResourceKey::Path("README-taslagi.md".into())]);

let plan = PlanDagInput::from_steps(vec![
    PlanStepInput::new(araştır, vec![]),            // kök adım
    PlanStepInput::new(yaz, vec!["ara".into()]),    // ara'ya bağımlı
]);
```

Alan tablosu ([`SubagentSpec`]):

| Alan | Varsayılan | Anlam |
| --- | --- | --- |
| `id` | (zorunlu) | Plan içinde benzersiz; DAG düğüm id'siyle aynı uzay |
| `role` | (zorunlu) | Serbest isim uzayı; raporlarda/agregasyonda görünür |
| `system_prompt` | `""` (gönderilmez) | Adımın system prompt'u |
| `task` | (zorunlu) | Görev metni (user mesajı) |
| `tool_allowlist` | `[]` = kısıt yok | İzinli tool adları; dışına çıkan çağrı model-hatası döner |
| `token_budget` | `128_000` (`DEFAULT_TOKEN_BUDGET`) | Aşılırsa agent **erken durur**, kısmi çıktı korunur |
| `max_turns` | `8` (`DEFAULT_MAX_TURNS`) | Maks. model çağrısı (`BudgetLedger` iteration limitine bağlanır) |
| `provider_hint` | `None` | Yalnızca ipucu; rota kararı provider router'ın |
| `resources` | `[]` | Kira alınacak kaynaklar (§4) |

**Geçersiz plan hiç yarı yolda bırakılmaz** (docs/09 §4.1): duplicate id,
bilinmeyen bağımlılık ve döngü anında tüm planı reddeder
(`OrchestratorError::InvalidPlan`). Builder yardımcıları
(`with_system_prompt`, `with_tool_allowlist`, `with_token_budget`,
`with_max_turns`, `with_provider_hint`, `with_resources`) zincirlenebilir.

## 3. Orkestratörü koşturmak

```rust
use hermes_multiagent::{HermesAgentRunner, Orchestrator, OrchestrationPolicy, control_pair};
use std::sync::Arc;
use std::time::Duration;

// Her adım gerçek agent turn'i koşar. HermesAgentRunner iki port ister:
//   gateway: hermes_agent::ModelGateway gerçeklemesi (ör. RuntimeModelGateway),
//   tools:   hermes_agent::ToolRuntime gerçeklemesi (ör. RuntimeToolRuntime).
// Adaptasyon haritası (spec→transcript, allowlist→kepenk, bütçe→BudgetHandle)
// crates/hermes-multiagent/src/adapter.rs modül dokümanındadır.
let runner: Arc<dyn hermes_multiagent::AgentRunner> =
    Arc::new(HermesAgentRunner::new(gateway, tools));

let policy = OrchestrationPolicy {
    max_concurrency: 4,          // eşzamanlı adım tavanı (Semaphore)
    max_retries: 2,              // geçici hata yeniden denemesi
    retry_backoff: Duration::from_millis(200),
    max_depth: 1,                // v0: subagent-in-subagent yasak
};
let orchestrator = Orchestrator::new(runner, policy)?;

let (control, remote) = control_pair();   // (orkestratöre verilen, sizin kumandanız)

// İsteğe bağlı: tek adım ya da tüm swarm'ı dışarıdan iptal edin.
// remote.cancel_step(&"ara".to_string());
// remote.cancel_root();

let report = orchestrator.run(plan, control).await?;
println!("status: {:?}", report.status);
println!("toplam token: {}", report.total_tokens);
println!("{}", report.merged_output);
```

`OrchestrationPolicy` varsayılanları: `max_concurrency: 4`, `max_retries: 0`,
`retry_backoff: ZERO`, `max_depth: 1` ([`MAX_ORCHESTRATION_DEPTH`]). Politika
kuruluşta doğrulanır: `max_concurrency` ≥ 1 ve `max_depth == 1` (v0 derinlik
kuralı — politika bunu üretim anında zorlar).

### Rapor: `OrchestrationReport`

| Alan | Anlam |
| --- | --- |
| `status` | `Success` (tümü başarılı) / `Partial` / `Failed` (hiçbiri değil, iptal dışı) / `Cancelled` |
| `steps` | Adım başına `StepReport`: `status` (`Succeeded/Failed/Skipped/Cancelled`), `attempts`, `tokens_spent`, `turns_used`, `output`, `facts`, `stopped_early`, `error`, `skip_reason` |
| `merged_output` | Başarılı çıktıların topolojik sıralı birleşimi |
| `conflicts` | `ConflictNote` listesi — fact çelişkileri; **çözüm kullanıcıya ertelenir** (otomatik merge yapılmaz) |
| `total_tokens` | Başarılı adımların toplam harcaması |
| `warnings` | Erken duruşlar, atlamalar, kırpılmış ilerleme … |
| `progress` | İlerleme olayları (en fazla 512 kayıt; taşanlar en eskiden atılır) |

Recovery semantiği: geçici hata `retry_backoff` ile en fazla `max_retries`
kez denenir; kalıcı başarısızlıkta **downstream adımlar `Skipped`** olur ve
raporda gerekçesiyle listelenir. Tek adım iptali yalnız o adımı ve
downstream'ini etkiler; kök iptal (token ağacı cascade'i) tüm swarm'ı kapatır.
Bütçe tavanını aşan agent erken durur (`stopped_early`) — kısmi çıktı saklanır,
DAG devam eder (graceful wrap-up, docs/09 §7.1).

## 4. Kaynak kiraları: `resources` + `LeaseGuardian`

`SubagentSpec::resources` beyan eden her adım, koşmadan önce kaynaklarına
**exclusive kira** alır ([`ClaimLeases`]):

- Red ("kaynak başka bir adımda") [`StepError::Retryable`] davranışıyla
  retry/backoff döngüsünde bekler — **model çağrısı yapılmadan** (token yakma
  yok; docs/09 §8.3).
- Kira süresince arka plan görevi [`LeaseGuardian::heartbeat_renew`] ile
  kirayı uzatır (ADR 0007 §4: uzun çağrıda otomatik uzatma).
- Adım terminal olunca kiralar usulünce bırakılır ([`ClaimRegistry::release`]).

Kira gözcüsü (crash tespiti, docs/09 §11): her adım `heartbeat_interval`
aralığında canlılık damgası basar; **3 ardışık eksik heartbeat (≈45 s)**
sonunda sahibin kiraları defterden düşer ve kaynak `ready` kuyruğuna geri
döner — bekleyen adımın retry döngüsü onu yeniden alır.

```rust
use hermes_multiagent::{ClaimLeases, LeaseGuardian};
use hermes_scheduler::claim::ClaimRegistry;
use hermes_scheduler::clock::SystemClock;
use std::sync::Arc;
use std::time::Duration;

let registry = Arc::new(ClaimRegistry::new(Arc::new(SystemClock::new())));
let guardian = Arc::new(LeaseGuardian::new(
    Arc::clone(&registry),
    Arc::new(SystemClock::new()),
));
let leases = ClaimLeases::new(registry, guardian, Duration::from_secs(30))?; // TTL; yenileme aralığı ttl/3

let orchestrator = Orchestrator::new(runner, policy)?.with_claims(leases);
```

Gözcü kira GERÇEĞİNİ değiştirmez — kiralar `ClaimRegistry`'de yaşar (tek
yazıcı); gözcü yalnız (a) canlılık damgası tutar, (b) sessiz kalan sahiplerin
kiralarını bırakmayı talep eder ([`LeaseGuardian::sweep`] → `ReclaimReport`).
TTL ayrıca çalışır: hiç heartbeat almayan sahipler bile TTL dolunca defterden
geri kazanılabilir; gözcünün katkısı geri kazanımı TTL'den bağımsız 45 s'ye
sabitlemektir. Varsayılanlar: `DEFAULT_HEARTBEAT_INTERVAL = 15 s`,
`DEFAULT_TOLERATED_MISSES = 3`.

## 5. Eşzamanlı yazma çakışması: optimistic locking

Kira, meşru yazıcıları dışlar; ama okuma–yazma arasında kaynak yine de
değişmiş olabilir (kira çalınması, kira-dışı yazım). İkinci katman
[`VersionLedger`]'dır: kaynak başına sürüm sayacı (`0` = hiç yazılmamış), her
başarılı commit bir artar, başarısız commit defteri **değiştirmez** (atomik
reddetme).

```rust
use hermes_multiagent::conflict::{VersionLedger, WriteGuard};

let ledger = VersionLedger::new();
let key = hermes_scheduler::claim::ResourceKey::Path("ttrack.md".into());

// Okuma anında bilet al:
let guard: WriteGuard = ledger.write_guard(&key, "agent-1");

// Yazma anında CAS: sürüm hâlâ beklenen ise uygula ve artır.
match ledger.commit(&guard) {
    Ok(new_version) => println!("yazıldı, yeni sürüm {new_version}"),
    Err(conflict) => {
        // ConflictDetected { key, expected_seq, actual_seq }
        // Hiçbir şey yazılmadı; diff'i yeniden oku, patch'i yeniden üret.
        eprintln!("{conflict}");
    }
}
```

Tools katmanındaki tam kapı ([`SharedWriteGate`] — kira + CAS birleşimi,
`write_file` kolaylaştırıcısı ve model-dostu `conflict_tool_message` metni):
[tutorial-tools.md](tutorial-tools.md) §8. Orkestratör tarafındaki kira
katmanı ile tools katmanındaki CAS aynı `ResourceKey` uzayını paylaşır;
dosya akışında sürüm = **başarılı yazım sayacı** (kira seq'i sürüm tabanı
alınmaz — reclaim sonrası sürümü geriye sarmak kayıp güncellemeyi maskeler).

## 6. Offline örnek: `MockAgentRunner`

Test/demo'da gerçek agent istemezseniz script'li runner kullanın:

```rust
use hermes_multiagent::mock::{Behavior, MockAgentRunner};
use hermes_multiagent::runner::StepError;

let runner = MockAgentRunner::new();
runner.script_step("ara", vec![Behavior::quick("Özet: …")]); // gecikmesiz tek turn başarı
runner.script_step(
    "yaz",
    vec![
        // Birinci deneme geçici hata üretir (retry döngüsünü görürsünüz),
        // ikinci deneme başarıya döner.
        Behavior::Fail {
            error: StepError::Retryable {
                detail: "geçici ağ arızası".to_owned(),
            },
        },
        Behavior::quick("README taslağı yazıldı"),
    ],
);
```

Davranış kataloğu: [`Behavior::Success`] (output + facts + turns +
tokens_per_turn + delay_ms), `Fail { error: StepError }`, `LongRunning`
(iptale duyarlı uzun koşu). Deneme kayıtları `runner.calls()`,
`call_count("ara")`, `execution_order()`, `max_concurrent_calls()`
ile doğrulanabilir (`hermes-multiagent/src/mock.rs`). Tüm bu akış ağ erişimi
olmadan koşar.

## 7. Bilinen v0 sınırları

- `provider_hint` yalnızca ipucudur; rota kararı gateway/router'a aittir.
- Bütçe kepengi streaming (`stream`) tüketimini saymaz (yalnız `complete`).
- Tool şemaları subagent isteğine eklenmez (hermes-agent Phase-1 loop kapsamı).
- Fact çıkarımı yapılmaz; çelişki tespiti runner'ın ürettiği `facts`
  üzerinden çalışır ve çözüm kullanıcıya ertelenir.
- Checkpoint/reassign v1 ve LLM-backed decomposition/replan sonraki aşama
  kapsamıdır (crate modül dokümanındaki kapsam notu).

---

[`SubagentSpec`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-multiagent/src/spec.rs
[`Behavior::Success`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-multiagent/src/mock.rs
[`AgentRunner`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-multiagent/src/runner.rs
[`StepContext`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-multiagent/src/runner.rs
[`StepOutcome`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-multiagent/src/runner.rs
[`HermesAgentRunner`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-multiagent/src/adapter.rs
[`MockAgentRunner`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-multiagent/src/mock.rs
[`Orchestrator`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-multiagent/src/orchestrator.rs
[`OrchestrationPolicy`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-multiagent/src/orchestrator.rs
[`MAX_ORCHESTRATION_DEPTH`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-multiagent/src/orchestrator.rs
[`OrchestrationReport`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-multiagent/src/orchestrator.rs
[`ClaimLeases`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-multiagent/src/orchestrator.rs
[`LeaseGuardian::heartbeat_renew`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-multiagent/src/recovery.rs
[`LeaseGuardian::sweep`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-multiagent/src/recovery.rs
[`ClaimRegistry::release`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-scheduler/src/claim.rs
[`VersionLedger`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-multiagent/src/conflict.rs
[`SharedWriteGate`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-tools/src/cas.rs
[`StepError::Retryable`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-multiagent/src/runner.rs
