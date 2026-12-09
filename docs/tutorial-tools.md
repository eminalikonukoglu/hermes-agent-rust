# Tutorial — Tool engine: kayıt, politika/onay, audit ve paylaşımlı yazma

> **Amaç:** Hermes'in tool motorunu uçtan uca anlamak: tool setlerini açmak,
> risk/onay politikasını okumak, audit kayıtlarını üretmek ve çoklu-agent
> paylaşımlı yazmalarda kira + CAS (optimistic locking) kapısını kullanmak.
> Tüm API adları bu depodaki gerçek koddandır (`hermes-tools`,
> `hermes-tool-*`, `hermes-runtime`).
>
> Ön koşul: [quickstart.md](quickstart.md). Config referansı:
> [configuration.md](configuration.md).

---

## 1. Executor hattı

Her tool çağrısı tek bir hattan geçer ([`execute_call`], `crates/hermes-tools`):

```text
lookup → şema-lite doğrulama → politika kararı → onay (gerekirse)
       → çalıştırma (timeout + iptal yarışı) → redaction + çıktı kırpma
```

Disiplinler:

- **Tool-düzeyi arızalar `Err` değildir**: bilinmeyen tool, doğrulama hatası,
  politika reti, zaman aşımı — hepsi model-dostu metinle `ToolOutput::Err` /
  `Denied` olarak transcript'e yazılır; turn devam eder. Yalnız beklenmedik iç
  arızalar `Err` yayar.
- **Dispatch sıralıdır** (docs/05 §6.1 Phase-1 sözleşmesi): çağrılar sırayla
  koşar, sonuçlar istek sırasıyla döner. DAG tabanlı paralel scheduling
  orkestrasyon katmanındadır ([tutorial-multiagent.md](tutorial-multiagent.md)).
- **Sabit sınırlar** (`hermes-tools` crate kökü):
  - `DEFAULT_MAX_RESULT_CHARS = 100_000` (sonuç metni; head/tail truncate,
    `ExecOutcome.truncated` + `omitted_bytes` metadata'sı),
  - `DEFAULT_TOOL_TIMEOUT = 120 s` (tanımında `default_timeout: None` bildiren
    tool'lar için; tool'ların çoğu kendi süresini bildirir — `write_file`
    30 s, `shell` kendi sabiti),
  - `MAX_ERROR_CHARS = 2_048` (hata gövdesi üst sınırı),
  - `AUDIT_SUMMARY_CHARS = 512` (audit/onay özeti).

## 2. Tool setlerini açma

Tool'lar varsayılan **kapalıdır**. İki açma yolu:

**Config** (`hermes.toml`):

```toml
tools_enabled = true
workspace_root = "."          # izin kökü; tool'lar buranın dışına yazamaz
tools = "filesystem,terminal" # virgülle ayrık; yoksa yalnız filesystem
```

**CLI** (`--tools` global bayrak; verildiğinde `tools_enabled` zorunlu açılır):

```console
hermes run "Raporu yaz" --tools filesystem,terminal
hermes run "Siteyi tara" --tools web          # egress izni için bkz. §6
```

Geçerli set adları: `filesystem,terminal,web,code,browser`. Bilinmeyen ad
**fail-closed** hatadır: `bilinmeyen tool seti '<ad>'; geçerli adlar: …`
(runtime kurulmaz). `hermes models` kayıtlı tool listesini raporlar.

| Set | Tool'lar | Risk (statik) |
| --- | --- | --- |
| `filesystem` | `read_file`, `list_dir`, `search` | `read_only` |
| `filesystem` | `write_file`, `edit_file` | `medium` |
| `terminal` | `shell` | `high` |
| `code` | `execute_code` | terminal backend'ini paylaşır |
| `web` | `web_fetch`, `web_search`, `web_crawl` | egress kapısı ayrıca denetler (§6) |
| `browser` | `browser_navigate`, `browser_evaluate`, `browser_extract_text`, `browser_screenshot`, `browser_close` | CDP portu ayrı kurulum |

`filesystem` setinin tamamı `workspace_root` altındaki `FsRoot` izin köküyle
çalışır: kök dışına/`..` yoluyla yukarı çıkışa izin yoktur; `write_file`
varsayılan olarak var olan dosyayı **ezmez** (`overwrite=true` gerekir),
`write_file` ve `edit_file` kök dizinin kendisine yazmayı reddeder.

## 3. Risk sınıfları ve politika karar tablosu

Her tool tanımı bir statik `RiskClass` taşır: `read_only`, `low`, `medium`,
`high`, `critical`. Politika ([`ApprovalPolicy::decide`]) kararını üç değerle
verir:

- `Allow` — doğrudan çalışır,
- `RequireApproval` — onay sink'ine gider (§4),
- `Deny { reason }` — çalışmaz; neden metni model-result'a gider.

Tabloya ek olarak **içerik-temelli dinamik risk yükseltme** çalışır
([`scan_content`]): girdi gövdesi sabit regex tablosuyla taranır ve tehlikeli
içerik saptanırsa statik sınıf yükseltilir. Tablodaki kurallar (kimlik →
sınıf):

| Kural kimliği | Yakaladığı kalıp | Yükseltme |
| --- | --- | --- |
| `sudo` | `sudo` kelimesi | `critical` |
| `rm_recursive_force` | `rm -rf` / `rm -fr` / `rm -r -f` / `rm --recursive --force` | `high` |
| `pipe_to_shell` | `curl … \| sh`, `wget … \| bash` | `high` |
| `chmod_777` | `chmod 777` | `high` |
| `credential_path` | `.ssh/…`, `/etc/shadow`, `id_rsa`, `.aws/credentials`, `.netrc`, `.gnupg/…` | `critical` |
| `powershell_destructive` | `Remove-Item … -Recurse/-Force` | `high` |

Tarama derinliği sınırı 32 JSON seviyesidir (DoS koruması); tarama asla
paniklemez, kararın kendisi state tutmaz (kalıcı onaylar `ApprovedSet`'te
yaşar: oturum-onayı turn sonunda düşer, kalıcı allowlist ayrı kümedir).

## 4. Onay akışı (`--approval auto | deny`)

Karar `RequireApproval` olduğunda [`ApprovalSink`] devreye girer. Sink
seçiminin önceliği: CLI bayrağı > `HERMES_APPROVAL_MODE` env'i > config
`approval_mode` > `auto` (bkz. [configuration.md](configuration.md) §7).

- **`auto`** (`ConsoleAutoApprove`): her istek onaylanır; **High/Critical**
  çağrılarda stderr uyarısı basılır:
  ```text
  uyarı: 'shell' tool'u 'high' risk sınıfında; onay otomatik veriliyor (--approval auto)
  ```
  (docs/05 §7.4: otomatik modun bilgilendirme yükümlülüğü.)
- **`deny`** (`hermes_tools::DenyAll`): her istek reddedilir. Ret turn'i
  öldürmez — model `onay reddedildi: onay akışı reddetti` hata sonucu alır.

Onay istek zarfı ([`ApprovalRequest`]) ham girdi taşımaz: maskeli + kırpılmış
`input_summary` (≤512 karakter), tool adı, risk sınıfı ve `session_id` içerir.
Kendi sink'inizi bağlamak (TUI/gateway onayı) `RuntimeToolRuntime::new(registry,
approver)` — sink açık parametredir; sessiz bir otomatik-onay varsayılanı
**yoktur**.

## 5. Audit katmanı

Her `execute_call` sonucu ([`ExecOutcome`]) [`AuditEvent::from_outcome`] ile
tek denetim kaydına çevrilir:

```json
{
  "timestamp_ms": 1765000000123,
  "tenant": "t1",
  "tool_name": "write_file",
  "decision": "allow",
  "ok": true,
  "duration_ms": 3,
  "redacted_input_summary": "{\"path\":\"rapor.md\",\"content\":\"…\"}"
}
```

Kurallar:

- `redacted_input_summary` **her zaman** redaction'dan geçer; ham girdi asla
  audit'e girmez.
- Sink sözleşmesi fail-open'tur ([`AuditSink::record`]): kayıt hatası akışı
  bozmaz, `tracing::warn` loglanır.
- Yerleşik sink'ler: [`JsonlAuditSink`] (append-only JSONL dosya) ve
  [`MemoryAuditSink`] (testler). Gömücü sink'i bağlar — CLI bugün her çağrıya
  otomatik audit dosyası eklemez; aşağıdaki gibi birkaç satırla kendiniz
  bağlarsınız.

## 6. Web egress: deny-by-default

`web` seti kayıtlı olsa bile ağ çıkışı **varsayılan tamamen kapalıdır**
([`hermes_tool_web::DenyAllGate`]). İzin, operatör yapılandırmasıyla açılır:

```powershell
$env:HERMES_WEB_DOMAINS = "docs.rust-lang.org,crates.io"
hermes run "Rust async kitabını özetle" --tools web
```

Env boş/yok ⇒ `DenyAllGate` (fail-closed); doluysa [`DomainGate`] virgülle
ayrık alan adı izin kümesi uygular. `web` transport zaman aşımı 30 s'dir
(runtime `WEB_TRANSPORT_TIMEOUT`).

## 7. Browser seti: CDP kurulumu

`browser` seti kaydı saf kuraldır (şemalar + keşif portu); tarayıcı süreci
`hermes run` başlangıcında [`ensure_browser_cdp`] ile hazırlanır:

- `HERMES_CDP_PORT` (varsayılan `9222`) keşif portu,
- `HERMES_BROWSER_CMD` set ise süreç `--remote-debugging-port=<port>`
  argümanıyla başlatılır ve `/json` yanıtı gelene kadar beklenir;
  set değilse hiçbir şey başlatılmaz — tool çağrıları keşif anında kibarca
  hata verir.

Kurulum bozuksa turn başlamadan döner: `CDP tarayıcısı başlatılamadı
(HERMES_BROWSER_CMD): …`.

## 8. Paylaşımlı yazma: kira + CAS (`SharedWriteGate`)

Çoklu-agent koşularında iki birimin aynı dosyaya yazması veri kaybının 1 numaralı
yoludur. Hermes bunu **iki katmanla** çözer (ADR 0007 §4 + docs/09 §8):

1. **Exclusive kira** — [`ClaimRegistry`] (hermes-scheduler): aynı anahtarda
   eşzamanlı yazıcıyı daha kapıda engeller. Anahtar tipleri [`ResourceKey`]:
   `Path(String)` (dosya), `Record { table, id }` (SQLite satırı),
   `Logical(String)` ("branch:main" gibi mantıksal kaynak). Çoklu kira
   all-or-nothing'tir ve kanonik sırayla alınır (deadlock önleme).
2. **Optimistic locking (CAS)** — [`VersionLedger`] (hermes-multiagent): kaynak
   başına sürüm sayacı. Yazıcı okuduğu sürümü [`WriteGuard::expected_seq`]'e
   taşır; commit anında sürüm değişmişse [`ConflictDetected`] döner ve **hiçbir
   şey yazılmamış sayılır** (defter değişmez).

İkisinin birleşimi tools katmanındaki [`SharedWriteGate`]'tir:

```rust
use std::sync::Arc;
use std::time::Duration;

use hermes_multiagent::conflict::VersionLedger;
use hermes_scheduler::claim::{ClaimRegistry, ResourceKey};
use hermes_scheduler::clock::SystemClock;
use hermes_tools::cas::{SharedWriteGate, conflict_tool_message};

let registry = Arc::new(ClaimRegistry::new(Arc::new(SystemClock::new())));
let ledger = Arc::new(VersionLedger::new());
let gate = SharedWriteGate::new(Arc::clone(&registry), Arc::clone(&ledger));

// 1) Exclusive kira al (TTL; varsayılanlar DEFAULT_LEASE_TTL=30s, heartbeat=15s)
let key = ResourceKey::Path("rapor.md".to_owned());
let lease = gate.acquire(key.clone(), "agent-1", Duration::from_secs(30))?;

// 2) Doğrula → yaz → sürümü artır (tek çağrı; dosya yoksa ebeveyn dizinler üretilir)
let expected = gate.version(&key);           // 0 = hiç yazılmamış
let new_version = lease.write_file(expected, "rapor.md", b"v1").await?;

// 3) Kira usulünce bırakılır (drop yerine açık release; sessiz kayıp yoktur)
lease.release()?;
```

Davranış notları (hepsi kod sözleşmesidir):

- [`LeaseKeeper`], dispatch boyunca kiraları heartbeat aralıklarıyla uzatır;
  her uzatma `min(deadline'a kalan süre, ttl + heartbeat)`'i hedefler ve
  **deadline'ı asla aşmaz** — parent bütçesi üst sınırdır.
- [`SharedLease::commit`]/`write_with` önce **canlı kira** denetimi yapar:
  TTL dolup başkası kira aldıysa `SharedWriteError::LeaseLost` döner.
- Çakışma model-dostu metne çevrilir ([`conflict_tool_message`]):
  ```text
  çakışma: path:rapor.md bu arada başka bir birim tarafından değişti
  (beklenen sürüm 0, gerçek 1); kaynağı yeniden okuyup yazmayı tekrarlayın
  ```
  Böylece model token'ı yakmadan "yeniden oku → tekrar yaz" döngüsüne girer
  (docs/09 §8.3).
- CAS, kira **dışındaki** yazımlara karşı ikinci emniyet ağıdır; doğrulama ile
  sürüm artışı arasında tool'un gerçek yazımı yaşanır — bu bilinçli, belgelenmiş
  çakışma penceresidir ve commit CAS'ı kira dışı yazımı *yazımdan sonra*
  yakalar (çağıran çatışma alır, yeniden dener).

Orkestratör tarafında aynı koruma otomatiktir: `SubagentSpec::resources`
beyan eden adımlar, koşmadan önce kaynaklarına exclusive kira alır
([tutorial-multiagent.md](tutorial-multiagent.md) §4).

## 9. Kendi tool'unuzu yazmak (kısa tur)

Bir tool = [`hermes_core::Tool`] gerçeklemesi + [`ToolRegistry::register`].
Tanım alanları (`ToolDefinition`): `name`, `description`, `parameters` (JSON
şema; `validate_input` bunu şema-lite denetler), `category`, `risk`,
`read_only`, `max_result_chars`, `default_timeout`. Gövde `ToolOutput` döner;
exec'ün tamamı [`ToolExecContext`] alır (session/turn kimliği, cancellation
token, deadline). Referans okuma: `crates/hermes-tool-filesystem/src/write_file.rs`
(85 satırlık, iyi yorumlu örnek) ve `hermes-tools` modül dokümanları.

Kurallar: adlar registry'de tekildir (`RegistrationError::Duplicate`), risk
sınıfını dürüst bildirin (içerik taraması sizi kurtarmaz, sadece yükseltir),
uzun sonuçlar için `max_result_chars`'ı tanımda daraltın.

---

[`execute_call`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-tools/src/executor.rs
[`ApprovalPolicy::decide`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-tools/src/policy.rs
[`scan_content`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-tools/src/policy.rs
[`ApprovalSink`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-tools/src/executor.rs
[`ApprovalRequest`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-tools/src/executor.rs
[`AuditEvent::from_outcome`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-tools/src/audit.rs
[`AuditSink::record`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-tools/src/audit.rs
[`JsonlAuditSink`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-tools/src/audit.rs
[`MemoryAuditSink`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-tools/src/audit.rs
[`ExecOutcome`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-tools/src/executor.rs
[`hermes_tool_web::DenyAllGate`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-tool-web/src
[`DomainGate`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-tool-web/src
[`ensure_browser_cdp`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-runtime/src/runtime.rs
[`ClaimRegistry`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-scheduler/src/claim.rs
[`ResourceKey`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-scheduler/src/claim.rs
[`VersionLedger`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-multiagent/src/conflict.rs
[`WriteGuard::expected_seq`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-multiagent/src/conflict.rs
[`ConflictDetected`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-multiagent/src/conflict.rs
[`SharedWriteGate`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-tools/src/cas.rs
[`SharedLease::commit`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-tools/src/cas.rs
[`LeaseKeeper`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-tools/src/cas.rs
[`conflict_tool_message`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-tools/src/cas.rs
[`hermes_core::Tool`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-core/src
[`ToolRegistry::register`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-tools/src/registry.rs
[`ToolExecContext`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-core/src
