# 05 — Tool Engine: Teknik Tasarım

> **Phase 0 paralel tasarım sprinti — Ajan #5**
> Kapsam: `PLAN.md` §5 "Tool Engine", §3 (agent loop sözleşmesi), §10 (adapter'lar), §12 (plugin SDK), §14 (security), §15 (phase'ler), §20 (öncelik).
> Referans gerçeklik: `base-hermes/` → `tools/` (registry, toolsets, schemas, calls, results, MCP), `approval/` (gate, floors, detection, smart, yolo), `terminal_backends/`, `agent/inline_tool_executors.py`, `agent/subagents/`.
> Durum: TASLAK (Phase 0 çıktısı — uygulanabilir Rust imzaları, parity analizi, açık sorular).

---

## 1. Amaç ve kapsam

Tool engine, agent'ın gerçek dünyayla etkileşim kurduğu katmandır. PLAN §5 bu sistemi **üç parçaya** ayırır ve her parça Rust tarafında ayrı bir modül/sorumluluk olur:

| Parça | Sorumluluk | base-hermes karşılığı |
| --- | --- | --- |
| **Tool Registry** | Tool tanımlarının kaydı, şema toplama, toolset seçimi, kullanılabilirlik (`check_fn`), isim çakışması çözümü | `tools/registry.py` + `tools/toolsets.py` + `tools/schemas.py` |
| **Tool Scheduler** | Bir turda gelen çoklu tool çağrısının sıralanması: bağımsızlar paralel, bağımlılar dependency graph ile dizilir; concurrency + rate limit | *yok* — base-hermes tool çağrılarını **sırayla** (`for tc in response.tool_calls`) çalıştırır; paralellik yalnızca prompt önerisi (`parallel_tool_call_guidance`) |
| **Tool Executor** | Tek bir çağrının yaş döngüsü: argüman onarımı, validation, approval, timeout/retry/cancellation, çıktı sınırlama, tracing, audit | `tools/calls.py::handle_function_call` + `tools/results.py` + registry'nin deadline mantığı |

Kapsam içi: tool trait'i ve şema üretimi, registry/scheduler/executor, PolicyEngine sözleşmesi, güvenlik katmanı (sandbox, allowlist, egress, redaction, audit), MCP/plugin kaynaklı dinamik tool'ların kayıt yolu, agent loop entegrasyonu, test ve phase planı.

Kapsam dışı (başka ajan/sprint): terminal/docker/ssh backend'lerinin iç mimarisi (§10 ajanı), provider engine, memory engine'in kendi veri modeli, plugin SDK manifest formatının tamamı (§12 ajanı) — ama bu belge onlarla **sözleşme imzalar**.

### 1.1 Temel tasarım ilkeleri

1. **"Her şey tool olarak çalıştırılabilir" = her engine kendi tool yüzeyini publish eder.** `hermes-tools` yalnızca soyutlama (trait, registry, scheduler, executor) tutar; memory, delegation, data gibi engine'lere içsel yetenekler kendi crate'lerinde `Tool` implementasyonu olarak yaşar ve registry'ye kaydolur. Core, hiçbir somut tool'u bilmez (§2 kritik kararının paralelliği).
2. **Toolset, Hermes'in kimliğidir — korunur.** Toolset hem "modele sunulan yüzey" (schema seçimi) hem güvenlik sınırı (webhook-safe set) hem topoloji kapısıdır (GUI-only toolset). Rust tarafında da tek `TOOLSETS` tablosu + platform resolver korunur.
3. **Paralellik yeni bir yetenektir, bedava gelmez.** base-hermes'te yoktur; Rust'ta varsayılan olacak. Bu yüzden scheduler, çakışma çıkarımı (aynı dosyaya iki yazma) ve approval-gating ile birlikte tasarlanır; "paralel çalıştır, patlamayı sonra düşün" değil.
4. **Onay (approval) registry'de değil, policy'de; policy executor yolunda.** base-hermes'te onay, command detection + session state'in perde arkasına gömülüdür; Rust'ta açık bir `PolicyEngine` sözleşmesi olur (§7). Bu, hem §14 "Execution: Approval policies" satırını hem `tools[]` yüzey testi tarzı regresyonları mümkün kılar.
5. **Şema doğrulama tek noktada.** Base-hermes'te şema doğrulama `arg_validation.py` + `arg_coercion.py`'da dağınıktır ve handler'lar `args.get(...)` ile esnek davranır. Rust'ta tip sistemi validation'ı üstlenir; coercion katmanı yalnızca LLM'ten gelen düzeltilmeye değer girdiler için (legacy alias, yanlış tip) dar bir normalizasyon olarak kalır.
6. **Güvenlik tavizi yok (§5):** sandbox, allowlist, egress, redaction, process cleanup, audit, tenant isolation ilk sürümün parçasıdır (§21 karar 4).

---

## 2. Crate yapısı

PLAN §2 workspace'indeki isimler esas alınır:

```text
crates/
├── hermes-tools/            # SOYUTLAMA: Tool trait, ToolDefinition, ToolRegistry,
│                            # ToolScheduler, ToolExecutor, PolicyEngine sözleşmesi,
│                            # ToolContext, budget/redaction arayüzleri. Yeni bağımlılık eklemez:
│                            # tokio, serde, schemars, tracing dışına çıkamaz.
├── hermes-tool-filesystem/  # read_file, write_file, patch, search_files + allowlist engine'i
├── hermes-tool-terminal/    # terminal, process_manage (+ §10 backend trait'ine bağlanır)
├── hermes-tool-browser/     # browser_* tool'ları (§10 browser adapter'larını kullanır)
├── hermes-tool-web/         # web_search, web_extract (+ çıktı Cache & truncate parity)
├── hermes-tool-code/        # execute_code (kernel yaşam döngüsü parity)
```

**Diğer kategoriler hangi crate'e düşecek?** Kategori tablosundaki (§5) geri kalan satırlar şöyle yerleşir — karar kuralı: *yetenek bir backend/product ise `hermes-tool-*` crate'i, bir engine'in yüzeyi ise engine crate'inin içinde `tools` modülü*:

| §5 kategorisi | Yerleşim | Gerekçe |
| --- | --- | --- |
| Git | **Phase 1–2'de ayrı crate YOK**: `hermes-tool-terminal` üstünde gözetimli yardımcı modül (`hermes-tool-terminal::git` — `git push`, `git clean` gibi riskli alt komutların risk sınıflandırması) | base-hermes'te git tool'u yoktur; git terminal üzerinden çalışır ve approval detection'ı (`approval/detection/git_options.py`) terminal komutunu sınıflandırır. Dedicated `hermes-tool-git` ancak P3'te, contract'ı oturunca düşünülür |
| Memory | `hermes-memory::tools` (trait'i `hermes-tools`'ten implement eder) | memory tool'u memory store'a içsel; hermes-memory §6 ajanının tasarımı |
| Delegation | `hermes-multiagent::tools` (`delegate_task`) | subagent yaşam döngüsü multiagent crate'inin konusu; tool ince bir yüzeydir |
| System | `hermes-core::tools` (environment/diagnostics) | host bilgi sorguları `hermes-platform`'a bağlanır (parity: `hermes_platform`) |
| Data (JSON/CSV/SQL) | `hermes-tool-data` — **P2+**, başta yok | base-hermes'te bu kategoride core tool yok; ihtiyaç skill/execute_code ile karşılanıyor |
| Communication | `hermes-gateway::tools` (send_message, react) + platform plugin'leri | messaging §11'in konusu; webhook-safe toolset sınırlaması burada da geçerli |
| MCP/plugin tool'ları | `hermes-mcp` / `hermes-plugins` → registry'ye **dinamik** kayıt | MCP trust modeli parity korunur (§4.4) |

Bağımlılık yönü: `hermes-tool-* → hermes-tools → hermes-core`. `hermes-tools` asla bir backend crate'ine bağımlı olamaz (§21 karar 3'ün tool tarafı).

---

## 3. Tool trait — tipli şema yaklaşımı

### 3.1 Karar: şema üretimi `schemars` (derive) + serde validation

Base-hermes her şemayı elle JSON dict olarak yazar ve description'ları import zamanında kurar; bu, şema–kod sapmasına açıktır (`check_tool_discovery.py` yalnızca *kayıt*完整性 kontrol eder, şema-doğruluğu değil). Rust'ta:

- **Girdi tipleri**: her tool'un input'u bir Rust struct; `#[derive(Deserialize, JsonSchema)]`. JSON Schema **derleme zamanında türetilir**, kayıt anında bir kez üretip cache'lenir (LLM'e gönderilen `parameters` budur).
- **Doğrulama çift katmanlı**:
  1. **Birincil otorite: serde.** `Value → Input` deserialize başarısızsa çağrı validation hatasıyla reddedilir. Tip güvenliği derleyiciden gelir; `jsonschema` crate'ine runtime bağımlılığı *statik* tool'lar için gerekmez.
  2. **İkincil: JSON Schema.** (a) LLM'e gönderilen şemanın kendisinin geçerliliği için contract test'lerde, (b) **dinamik** tool'lar (MCP/plugin) için ki onların Rust tipi yoktur — `serde_json::Value` + `jsonschema` validator ile doğrulanır.
- `schemars` 1.x seçilir (`JsonSchema` derive'sı 2018 edition uyumlu, attribute desteği tam: `#[serde(rename_all = "snake_case")]` şemaya da yansır).
- Doc comment'ler `#[doc = include_str!]`/`schemars(description = "...")` ile description'a taşınır — elle description yazmak istisna olur, kural değildir.

### 3.2 Çekirdek tipler (derlenebilir imzalar, `hermes-tools`)

```rust
// crates/hermes-tools/src/definition.rs
use std::{sync::Arc, time::Duration};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Tek bir tool'un modele sunulan, provider-agnostik tanımı.
/// Parity: `tools/registry.py::ToolEntry.schema` + kayıt alanları.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolDefinition {
    /// Provider-safe isim; `^[A-Za-z0-9_-]{1,64}$` (parity: `_repair_invalid_tool_call_names`).
    pub name: Arc<str>,
    pub description: String,
    /// JSON Schema: `{"type":"object","properties":{...},"required":[...]}`
    /// Statik tool'larda schemars'tan türetilir; dinamikte MCP/plugin verir.
    pub parameters: Value,
    pub toolset: Arc<str>,
    pub category: ToolCategory,
    /// Generic executor deadline'ı tool'un kendi timeout'unu ezemesin diye:
    /// tool çağrıya göre daha uzun süre talep edebilir (parity: `deadline_floor`).
    pub default_timeout: Option<Duration>,
    /// Çıktı karakter üst sınırı; aşıldığında truncate/spill (§3.5).
    pub max_result_chars: usize,
    pub risk: RiskClass,
    /// true ise executor retry/memoization serbesttir; false ise asla otomatik tekrarlanmaz.
    pub read_only: bool,
    /// Kullanılabilirlik probe'u başarısızsa tool yüzeyden düşer (parity: `check_fn`).
    pub availability: Availability,
}

/// §5 kategori tablosunun enum karşılığı; registry istatistiği ve varsayılan limitler için.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ToolCategory {
    Filesystem, Terminal, Browser, Web, Git, Memory,
    Delegation, Code, System, Data, Communication,
}

/// Onay gereksiniminin statik taban sınıfı; dinamik kısım PolicyEngine'de (§7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum RiskClass {
    /// Salt okuma: read_file, search_files, web_search.
    ReadOnly = 0,
    /// Tersine çevrilebilir, kullanıcı verisi değil: todo_list, memory yazma.
    Low = 1,
    /// Workspace içine yazma: write_file, patch.
    Medium = 2,
    /// Terminal komutu, dosya silme, background process: geniş etki.
    High = 3,
    /// sudo, secrets'a dokunma, allowlist dışı ağ, push. Varsayılan onay zorunlu.
    Critical = 4,
}

/// Parity: `check_fn` → reachability/opt-in probe'u, TTL cache'li.
#[derive(Debug, Clone)]
pub enum Availability {
    Always,
    /// Probe kayıt anında değil, `definitions_for()` anında koşar; sonuç TTL cache'lenir.
    Probe(Arc<dyn Fn() -> AvailabilityVerdict + Send + Sync>),
}

pub enum AvailabilityVerdict { Available, Unavailable { reason: Arc<str> } }
```

### 3.3 Tool trait'i

```rust
// crates/hermes-tools/src/tool.rs
use async_trait::async_trait;
use serde_json::Value;

/// Registry'nin tuttuğu, nesne-güvenli (object-safe) tool arayüzü.
#[async_trait]
pub trait Tool: Send + Sync + 'static {
    /// Kayıt zamanında çözülmüş, donmuş tanım.
    fn definition(&self) -> &ToolDefinition;

    /// Çağrı gövdesi. `ctx` çağrı başına klonlanabilir (ucuz: Arc alanlar).
    /// Uygulama `ToolError::NeedsApproval` döndürerek policy akışına çıkabilir;
    /// çoğu tool bunun yerine PolicyEngine'e risk sınıfı bildirir (§7).
    async fn call(&self, call: &ToolCall, ctx: &ToolContext) -> Result<ToolOutput, ToolError>;

    /// Çağrıya bağlı deadline önerisi: bir `terminal` çağrısı `timeout` argümanıyla
    /// generic deadline'ı yukarı çekebilir (parity: `deadline_floor`).
    fn deadline_floor(&self, call: &ToolCall) -> Option<std::time::Instant> { None }

    /// Scheduler'ın paralellik/çakışma analizine verdiği anahtarlar (§5.3).
    fn conflicts(&self, call: &ToolCall) -> Vec<ConflictKey> { Vec::new() }
}

/// Statik, tipli tool'lar için ergonomik sarmalayıcı.
/// `T::schema()` bir kez üretilip `ToolDefinition.parameters`'a yazılır.
pub trait TypedTool: Send + Sync + 'static {
    type Input: serde::de::DeserializeOwned + schemars::JsonSchema + Send;
    type Output: serde::Serialize + Send;
    fn def(&self) -> ToolDefinition;
    fn call_typed(
        &self,
        input: Self::Input,
        ctx: &ToolContext,
    ) -> impl std::future::Future<Output = Result<Self::Output, ToolError>> + Send;
}

/// Blanket impl: her `TypedTool` otomatik olarak `dyn Tool` olur.
/// Serde burada birincil doğrulayıcıdır; Value→Input dönüşümü `ToolError::Validation` üretir.
#[async_trait]
impl<T: TypedTool> Tool for T {
    fn definition(&self) -> &ToolDefinition { &self.def_cached() }
    async fn call(&self, call: &ToolCall, ctx: &ToolContext) -> Result<ToolOutput, ToolError> {
        let input: T::Input = serde_json::from_value(call.args.clone())
            .map_err(|e| ToolError::Validation { tool: call.name.to_string(), source: e.to_string() })?;
        let out = self.call_typed(input, ctx).await?;
        Ok(ToolOutput::from_value(serde_json::to_value(&out)?))
    }
}
```

`ToolCall` ve sonuç tipleri:

```rust
// crates/hermes-tools/src/call.rs
/// Modelden gelen tek çağrı. `call_id` provider tool_call_id'den gelir; correlation §9.
#[derive(Debug, Clone)]
pub struct ToolCall {
    pub call_id: Arc<str>,
    pub name: Arc<str>,
    /// Ham argümanlar (henüz doğrulanmamış).
    pub args: Value,
    /// Scheduler'a açık bağımlılık bildirimi (boş = serbest; §5.2).
    pub depends_on: Vec<Arc<str>>,
    /// Idempotency: model/opsiyonel katman sağlarsa kullanılır; yoksa türetilir (§6.4).
    pub idempotency_key: Option<Arc<str>>,
    pub turn_id: Arc<str>,
}

#[derive(Debug, Clone)]
pub struct ToolOutput {
    /// Provider'a JSON string olarak giden gövde (parity: handler → JSON string).
    pub value: Value,
    /// Görsel içeren sonuç (parity: `{"_multimodal": true, ...}` zarfı). Tek izinli şekil.
    pub multimodal: Option<MultimodalEnvelope>,
    pub state: OutputState,
}

#[derive(Debug, Clone, PartialEq)]
pub enum OutputState {
    /// Sınırlar içinde, doğrudan modele gider.
    Inline,
    /// Head/tail truncate uygulandı (40% baş / 60% kuyruk, tek marker — parity `tools/results.py`).
    Truncated { omitted: u64, total: u64 },
    /// Eşiği aştı: tam çıktı diske döküldü, yerine preview + path gitti (parity: spillover).
    Persisted { path: PathBuf, preview_chars: usize },
    /// Onay bekliyor/düştü/red — `value` model-dostu hata gövdesidir (≤ 2048 karakter, parity `_MAX_TOOL_ERROR_CHARS`).
    Rejected { reason: Rejection },
}

#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    #[error("validation failed for {tool}: {source}")]
    Validation { tool: String, source: String },
    #[error("permission denied: requires {required:?} ({reason})")]
    Permission { required: PermissionScope, reason: String },
    #[error("denied by policy {policy}: {message}")]
    Denied { policy: Arc<str>, message: String },
    /// Tool kendi onay akışını tetiklemek istedi (PolicyEngine dolaşmadan).
    #[error("approval required")]
    NeedsApproval(crate::approval::ApprovalRequest),
    #[error("deadline exceeded after {elapsed_ms} ms")]
    Timeout { elapsed_ms: u64 },
    #[error("cancelled")]
    Cancelled,
    #[error("rate limited on {bucket}, retry after {retry_after_ms} ms")]
    RateLimited { bucket: Arc<str>, retry_after_ms: u64 },
    #[error("backend failure: {0}")]
    Backend(#[from] Arc<dyn std::error::Error + Send + Sync>),
}
```

### 3.4 ToolContext — çağrı başına yetki ve bütçe taşıyıcısı

Parity notu: base-hermes'te bu bağlamın parçaları contextvars + config + process state'e dağılıktır (`session_tool_scope`, `secret_scope`, approval contextvars). Rust'ta tek, açık, `Send` bir struct:

```rust
// crates/hermes-tools/src/context.rs
use tokio_util::sync::CancellationToken;
use std::{sync::Arc, time::Instant};

/// Tool execution'ın tüm yetki/limit bağlamı. Executor tarafından kurulur,
/// tool'lar salt-okunur kullanır. Clone ucuzdur (Arc alanlar).
#[derive(Clone)]
pub struct ToolContext {
    pub session: SessionRef,          // session_id + profile/home referansı (tenant kökü)
    pub tenant: TenantId,             // çok kiracılı çalıştırmada izolasyon etiketi (§8.7)
    pub turn: TurnRef,                // turn_id + api_request_id (tracing correlation)
    /// Tool permission scopes (§14 "Authorization: RBAC, tool scopes").
    pub permissions: Arc<PermissionSet>,
    /// Filesystem allowlist: mutlak kökler + write ayrımı (§8.2).
    pub fs: Arc<fs::Allowlist>,
    /// Ağ egress politikası: alan adı/IP/CIDR kuralları, proxy hedefi (§8.3).
    pub net: Arc<net::EgressPolicy>,
    /// Bu turn için karakter/token/süre bütçesi (parity: `enforce_turn_budget`).
    pub budget: Arc<Budget>,
    /// Onay kararı nereden gelir (CLI prompt, gateway kuyruğu, otomatik) — §7.4.
    pub approvals: Arc<dyn ApprovalSink>,
    /// Turn iptali: her await noktası bunu saygı duyar (§3 agent loop sözleşmesi).
    pub cancellation: CancellationToken,
    /// Bu çağrı için mutlak son dakika (executor koyar).
    pub deadline: Instant,
    /// Çıktı redaction pipeline'ı (§8.4) — tool yerine executor uygular.
    pub redactor: Arc<Redactor>,
    /// Audit olayları (§8.6) — executor yazar, tool çağırmaz.
    pub audit: Arc<dyn AuditSink>,
}
```

`PermissionSet` taneleri toolset + kategori çaprazında tanımlanır (`Scope::FsWriteWorkspace`, `Scope::NetEgress`, `Scope::ProcessSpawn`, `Scope::SecretsRead` …). Bir tool'un ihtiyaç duyduğu scope'lar `ToolDefinition.risk` ile birlikte kayıt metadata'sında bildirilir.

### 3.5 Çıktı sınırlama — parity kuralları

`tools/results.py`'daki tablo Rust'ta tek `LimitResolver`'a iner:

| Kural | base-hermes | Rust kararı |
| --- | --- | --- |
| Araç bazlı eşik | `max_result_size_chars` kayıtta | `ToolDefinition.max_result_chars` |
| Varsayılan | 100 000 karakter | `DEFAULT_RESULT_CHARS = 100_000` |
| Turn bütçesi | 200 000 karakter | `DEFAULT_TURN_BUDGET_CHARS = 200_000` |
| Preview boyu | 1 500 karakter | `DEFAULT_PREVIEW_CHARS = 1_500` |
| MCP sonuçları | 50 000 (daha sıkı) | dinamik tool'larda `definition.max_result_chars` kayıtta 50 000'e sabitlenir |
| `read_file` | `inf` — persist→read→persist döngüsünü kırmak için asla spillover'a gitmez | `read_only && tool == "read_file"` için sabit `Pinned` limit |
| Truncate şekli | %40 baş / %60 kuyruk, tek marker | `truncate_head_tail()` — byte değil karakter tabanlı, UTF-8 güvenli |
| Hata gövdesi | 2 048 karakter (log 8 192) | `ToolError` Display zaten sınırlı; executor ek hata bindirme yapar |

---

## 4. ToolRegistry

### 4.1 Yapı

```rust
// crates/hermes-tools/src/registry.rs
use dashmap::DashMap; // ya da RwLock<HashMap> — karar: RwLock, deterministik tarama için
use std::sync::atomic::AtomicU64;

pub struct ToolRegistry {
    /// Derleme zamanında bağlanan core tool'lar. Anahtar: tool adı.
    static_tools: RwLock<HashMap<Arc<str>, Arc<dyn Tool>>>,
    /// Plugin/MCP/session kaynaklı kayıtlar; scope'a göre katmanlanır.
    dynamic: RwLock<ScopeTable>,
    toolsets: RwLock<ToolsetTable>,
    /// Her kayıt/deregister'da artar; agent loop şema setini bu üretim numarasıyla pin'ler.
    generation: AtomicU64,
}

/// Dinamik kayıt kapsamı. Parity: `session_tool_scope` (session overlay) +
/// plugin scope + MCP server scope tek mekanizmada birleşir.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ScopeKey {
    /// MCP sunucusu: bağlantı kimliğiyle dilimlenir; reconnect aynı scope'a yazar.
    McpServer { server_id: Arc<str>, connection: u64 },
    /// Plugin: plugin manifest kimliği.
    Plugin { plugin_id: Arc<str> },
    /// Oturum-özel yüzey tool'ları (parity: GUI `desktop_ui`/`project` toolset'leri).
    Session { session_id: Arc<str> },
}

pub struct RegisterOpts {
    /// Parity: `override=True` + `allow_tool_override` operatör opt-in'i.
    pub allow_override: bool,
    pub default_platforms: BTreeSet<Platform>,
    pub deferred: bool, // parity: tool_search deferral (browser_vault)
}
```

### 4.2 Kayıt yolları

**Statik kayıt — macro'suz, açık ve test edilebilir.** Base-hermes'te keşif `_TOOL_MODULES` import listesi + `check_tool_discovery.py` çetesidir. Rust'ta aynı disiplin daha ucuz:

```rust
// crates/hermes-tool-filesystem/src/lib.rs
/// Bu crate'in ürettiği tüm tool'ları registry'ye ekler.
/// Contract test: `TOOL_NAMES` ile `register()` sonrası registry görüntüsü karşılaştırılır.
pub const TOOL_NAMES: &[&str] = &["read_file", "write_file", "patch", "search_files"];

pub fn register(reg: &mut ToolRegistry, deps: FilesystemDeps) -> Result<(), RegistrationError> {
    reg.register_static(Arc::new(ReadFile::new(deps.clone())))?;
    reg.register_static(Arc::new(WriteFile::new(deps.clone())))?;
    reg.register_static(Arc::new(Patch::new(deps.clone())))?;
    reg.register_static(Arc::new(SearchFiles::new(deps)))?;
    Ok(())
}
```

`hermes-runtime` bunları tek bir `register_all_tools()` içinde, **sabit sırayla** çağırır (sıra, isim çakışması çözümünde anlamlıdır — aşağıda). Bir crate tool kaydedip `TOOL_NAMES`'ini güncellemezse `test_all_tools_registered` derleme hatası değil ama CI hatası olur — base-hermes'in `just check` çetesinin karşılığı.

**Dinamik kayıt** (`McpServer`, `Plugin`, `Session` scope) `register_dynamic` ile olur; kurallar §4.4'te.

### 4.3 Toolset tablosu — Hermes konsepti korunur

```rust
// crates/hermes-tools/src/toolsets.rs
/// Parity: `tools/toolsets.py::TOOLSETS` — tek tablo, `includes` ile bileşik setler.
pub struct ToolsetTable {
    entries: BTreeMap<Arc<str>, ToolsetEntry>,
    /// Parity: `_HERMES_CORE_TOOLS` — her platform tabanının kalıttığı demet.
    core_tools: BTreeSet<Arc<str>>,
    /// Parity: `_HERMES_WEBHOOK_SAFE_TOOLS` — üçüncü parti webhook içeriği
    /// dosya/sistem çalıştıramaz: sadece bu set kullanılır.
    webhook_safe: BTreeSet<Arc<str>>,
    /// Parity: `CLIENT_SURFACE_TOOLSETS` — istemcinin kendi eklediği yüzey setleri.
    client_surface: BTreeSet<Arc<str>>,
}

pub struct ToolsetEntry {
    pub description: String,
    pub tools: Vec<Arc<str>>,
    pub includes: Vec<Arc<str>>, // bileşik toolset (parity: `_ts(..., includes=...)`)
    pub posture: Option<Posture>, // parity: coding/webhook gibi "duruş" işaretleri
}

/// Bir oturumun göreceği tool kümesi (availabilty filtresinden ÖNCE).
pub struct ToolsetSelection {
    pub enabled: BTreeSet<Arc<str>>,
    pub disabled: BTreeSet<Arc<str>>,
    pub platform: Platform,
}
```

Çözüm sırası (parity `_select_tool_names` → `_get_platform_tools`): config'deki platform toolset listesi → `includes` genişletme → `disabled` çıkarma → core_webhook vs. duruş filtreleri → availability probe → `definitions_for()`.

**Muhafazakâr kural korunur:** registry'de kayıtlı olmak yüzeyde olmak değildir; bir tool ancak adı geçen bir toolset'teyse modele sunulur (base-hermes'in "discovery registers the schema, but a tool is only exposed if a toolset names it" kuralı).

### 4.4 İsim çakışması çözümü

Base-hermes `registry.py::register` kuralları birebir taşınır:

1. Aynı ad + aynı scope'ta yeniden kayıt **izinli** (MCP reconnect parity).
2. **Çapraz-scope gölgeleme reddedilir**: `Plugin` scope'undan gelen `read_file` statik tool'u ezemez; `override=false` ile sessizce red değil, `RegistrationError::WouldShadow` döner (base-hermes ERROR log + ret).
3. `allow_override=true` ancak operatör konfigürasyonundaki `plugins.entries.<id>.allow_tool_override: true` ile geçer (parity: `_PluginOverridePolicy`). Bu karar audit log'una yazılır.
4. **Global→scope yönü tek yönlü:** scope'taki tool, çözümlemede global'in üstüne *eklenir*; session scope kalkınca global yeniden görünür (parity: "additive overlay").
5. Statik tool'lar arası çakışma **derleme sırasında** yakalanır: `register_all_tools()` sıralı koşar ve ilk `WouldShadow` panik yerine açık `RegistrationError` döner — hangi crate'in hangisini geçtiği mesajda yazar.

Ek Rust-özel kural: `ScopeKey::Session` kayıtları yalnızca o session'ın `ToolContext`'inde çözülür; registry `definitions_for(sel, scope)` imzasında bunu tip düzeyinde zorlar.

### 4.5 Kullanılabilirlik (availability) cache'i

Parity: 30 s TTL + 60 s "grace" (başarısız probe, son başarılı `true`'yu 60 sn boyunca flake sayar) + profil başına anahtar + epoch invalidation. Rust karşılığı `AvailabilityCache { ttl: Duration, grace: Duration, by_tenant: DashMap<(TenantId, Arc<str>), Verdict> }`. Kritik parity ilkesi korunur: **probe, yüzey değil erişilebilirlik yanıtlar** — "GUI'de miyim?" sorusu toolset seçimiyle (surface gate) yanıtlanır, probe ile değil.

---

## 5. ToolScheduler

### 5.1 Sorumluluk

Bir assistant mesajının taşıdığı N tool çağrısını alır; policy ön kontrolünden geçenleri bir **plan** halinde düzenler ve execute eder. Çıktı: her `call_id` için bir `ToolOutcome`, orijinal sırayla (provider mesaj düzeni korunur).

### 5.2 Dependency graph

§5 diyagramındaki "bağımsızlar paralel, bağımlılar sıralı" davranışı iki kaynaktan kurulur:

1. **Açık bağımlılık:** `ToolCall.depends_on` — agent loop'a extension olarak gelen call metadata'sı (OpenAI `custom` alanı / Anthropic çağrı metadata'sı taşımazsa provider adapter boş kabul eder). Zaman zaman `delegate_task` gibi tools'lar bunu şemada opsiyonel parametre olarak da isteyebilir.
2. **Çıkarılan çakışma:** her tool `conflicts(&call) -> Vec<ConflictKey>` bildirir:

```rust
/// Scheduler'ın sıralama kararını değiştiren paylaşılan kaynak etiketleri.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ConflictKey {
    /// Aynı dosya/soyut yol (canonical, tenant çapında değil — allowlist köküyle nişanlanır).
    Path(Arc<Path>),
    /// Aynı terminal/PTY oturumu veya process registry sahipliği.
    ProcessSession { session_key: Arc<str> },
    /// Aynı tarayıcı sekmesi/hedef çerez kabı.
    BrowserTarget { target_key: Arc<str> },
    /// Aynı toolset üzerinde seri yürütme zorunluluğu (rate limit birimi de bu).
    Toolset(Arc<str>),
}
```

DAG kuralı: iki çağrı aynı `ConflictKey`'i paylaşıyorsa ve en az biri yazma/etkili (read_only=false) ise **kenar çizilir** (ok: erken → geç, declaration sırası kullanılır; eşitlikte call_id kırar). Graf döngüye girerse (model kötü `depends_on` verdiyse) döngüyü kıran kenarlar **bildirilir** ve o çağrılar seri akar — sessizce paralelleştirme yok.

Plan üretimi Kahn katmanlarıdır:

```rust
pub struct SchedulerPlan {
    /// Her dalga içindeki çağrılar paralel koşar; dalgalar sıralıdır.
    waves: Vec<Vec<Arc<ScheduledCall>>>,
    /// Onay bekleyenler: policy kararı gelmeden dalga kurulmaz (§7).
    gated: Vec<Arc<ScheduledCall>>,
}

impl ToolScheduler {
    /// Turn başına bir plan. `max_parallel` global tavan (§5.4), `budget.turn_char` koruması §6'da.
    pub fn plan(&self, calls: Vec<ToolCall>, ctx: &TurnContext) -> Result<SchedulerPlan, PlanError>;

    /// Planı çalıştırır: her dalga için `JoinSet`, sonuçlar orijinal call sırasına dizilir.
    pub async fn run(
        &self,
        plan: SchedulerPlan,
        ctx: TurnContext,
    ) -> Result<Vec<ToolOutcome>, SchedulerError>;
}
```

### 5.3 Paralellik varsayılanları ve güvenlik etkileşimi

- **Salt-okuma çağrıları** (`RiskClass::ReadOnly`, `read_only=true`) ve farklı `ConflictKey` taşıyanlar varsayılan paralel.
- **High/Critical riskli çağrılar** plan anında `gated`'e ayrılır: onay akışı çözülmeden dalga kurulmaz. Paralel yığın içinde tek bir "kullanıcı onayı bekliyor" diğerlerini bloklamaz; onaysızlar koşmaya devam eder.
- base-hermes'in **sıralı** yürütmesi bir uyumluluk modu (`scheduler.mode = sequential`) olarak kalır: (a) provider'lar bazı modeller için çağrı sırasına duyarlı davranış gösterir, (b) benchmark sırasında iki modu A/B etmemizi sağlar (§13 performans lab). Varsayılan: `parallel` (bütçe/token kaygısı hariç — `strict_order` toolset'lerde seri).

### 5.4 Concurrency limitleri ve rate limiting

```rust
pub struct ConcurrencyLimits {
    /// Turn başına global eşzamanlılık tavanı (varsayılan 8; config `tools.max_parallel`).
    pub global: Arc<tokio::sync::Semaphore>,
    /// Tool adı başına tavan (örn. `terminal`: 2 — process registry çakışmaları).
    pub per_tool: BTreeMap<Arc<str>, Arc<tokio::sync::Semaphore>>,
    /// Toolset başına tavan (örn. `browser`: 1 — tek tarayıcı oturumu parity).
    pub per_toolset: BTreeMap<Arc<str>, Arc<tokio::sync::Semaphore>>,
}

/// Token-bucket; anahtar genelde `ConflictKey::Toolset` veya provider hesabı.
pub struct RateLimiter {
    buckets: DashMap<Arc<str>, TokenBucket>,
}
pub struct RateLimitPolicy { pub capacity: u32, pub refill_per_sec: f64 }
```

Rate limit aşıldığında çağrı **reddedilmez**, `ToolError::RateLimited` ile kısa bekleme planlanır ve scheduler dalga içinde yeniden dener (bütçe ve turn deadline'a tabi). Parity kararı: base-hermes'te rate limiting yoktur; bu tamamen yeni bir katmandır ve provider-side rate limit'lerle (§4 provider engine) bilgi paylaşmalıdır — ayrıntı Açık sorular Q3.

---

## 6. ToolExecutor

### 6.1 Çağrı boru hattı

`handle_function_call` parity — aşamalar ve bunların hangi katmanda olduğu:

| Aşama | Katman | base-hermes parity |
| --- | --- | --- |
| 1. Ad çözümleme + legacy alias | Executor | `_LEGACY_TOOL_ALIASES` |
| 2. Inline executor kesmesi | Agent loop (§9) | `INLINE_TOOL_EXECUTORS` (todo, memory agent-state'e bağlı) |
| 3. Argüman normalizasyonu | Executor | `arg_coercion.py` |
| 4. Validation (serde/jsonschema) | Executor/Tool | `arg_validation.py` |
| 5. Policy authorize (§7) | PolicyEngine | `approval.gate` üç guard girişi |
| 6. Availability son kontrol | Registry | `check_fn` TTL |
| 7. Deadline & idempotency memo | Executor | `execution_timeout` + `deadline_floor` |
| 8. `tool.call()` | Tool | handler |
| 9. Çıktı sınırlama + redaction + spill | Executor | `tools/results.py` |
| 10. Audit + tracing + post-hook | Executor/Observability | `post_tool_call` hook |

### 6.2 Timeout / retry / cancellation

```rust
pub struct ExecutionPolicy {
    /// Definition.default_timeout'un üzerine config overriding'i (pinned > config > registry).
    pub timeout: Duration,
    /// Retry yalnızca `read_only` tool'larda ve geçici hata sınıflarında:
    /// `Backend`, `RateLimited`. Yazma/effect tool'ları ASLA otomatik tekrarlanmaz
    /// (parity yok — base-hermes tool retry yapmaz; bunu bilinçli ekliyoruz ve dar tutuyoruz).
    pub retry: Option<RetryPolicy>, // max_attempts, backoff (jitter'lı exponential)
    /// Cancellation: ctx.cancellation + turn deadline'ı tokio::select! ile yarıştır.
    pub cancel_on_disconnect: bool,
}

impl ToolExecutor {
    pub async fn execute(
        &self,
        tool: Arc<dyn Tool>,
        call: Arc<ToolCall>,
        ctx: ToolContext,
    ) -> ToolOutcome {
        // deadline = min(ctx.deadline, policy.timeout, tool.deadline_floor(call))
        // tokio::select! { sleep(deadline) => Timeout, token.cancelled() => Cancelled, call => ... }
        unimplemented!()
    }
}
```

**Cancellation semantiği:** `ctx.cancellation` tetiklendiğinde executor future'ı düşürür; **arka plan process'i ve tarayıcı oturumu gibi dış kaynaklar** tool'un `Drop`'undan değil, her kategorik crate'in kayıt ettiği **cleanup hook**'undan kapanır (§8.5). Future'ın düşmesi sinyal değildir; spawned process'i öldürmek executor'un işidir.

### 6.3 Execution tracing

Her çağrı bir tracing span açar:

```text
span: tool.execute
  fields: tool.name, tool.toolset, tool.category, call.id, turn.id, session.id, tenant.id,
          risk.class, attempt, plan.wave, deadline.ms
  events: policy.decision (allow|require_approval|deny, policy_id), approval.wait_ms,
          output.state (inline|truncated|persisted|rejected), output.chars, error.class
```

`middleware_trace` parity: policy/limit/redaction katmanlarının sırası ve süresi span alanlarına işlenir; `post_tool_call` gözlemci hook'u (parity) bir `HookRegistry` üzerinden publisher olur, hook hatası asla çağrıyı etkilemez (fail-open).

### 6.4 Idempotency key semantiği

- **Anahtar üretimi:** `sha256(tool_name ‖ canonical_json(args) ‖ tenant ‖ turn_id)`; model `idempotency_key` verdiyse o önceliklidir. Canonical JSON = anahtar-sıralı, boşluksız serileştirme.
- **Memo:** `read_only=true` tool'lar için turn içinde memo → ikinci aynı çağrı cache'ten döner (LLM'in tekrar eden read'leri için token tasarrufu; turn sınırında atılır — session kesişmesin).
- **Single-flight:** aynı anahtarlı iki *in-flight* çağrı tek future'a katılır (yazma tool'larında çift yürütmeyi önler; örn. model aynı `write_file`'ı iki kez gönderdiğinde ikinci sonuç ilkini bekler ve memo'ya yazar).
- **Yazma tool'larında memo yok:** sonuç yeniden oynatılmaz; yalnızca single-flight ve audit. Persist edilmiş yan etkiler (dosya değişti) tool result'ta `state` ile raporlanır.

---

## 7. Approval & Policy

### 7.1 base-hermes gerçekliği (özet)

- **Gate** (`approval/gate.py`): üç guard girişi — `check_all_command_guards` (terminal komutları), `check_execute_code_guard`, `request_tool_approval`. Session state: `session_approved`, `yolo` setleri, gateway kuyruğu, **ardışık ret devre kesici** (3 ret → "STOP attempting variations" sert metni).
- **Detection** (`approval/detection/*`): tehlikeli/hardline komut pattern tabloları — sudo+stdin, `git push`, remote VCS yazma, fetch-pipe-exec, heredoc, ANSI-C tırnak kaçırma, Windows `Remove-Item -WhatIf` taklidi, osascript, wmic. **İşletim sistemi bazlı** sınıflandırma.
- **Floors** (`approval/floors.py`): gate'e girmeden kalıcı engeller — kalıcı allowlist eşleşmesi, kullanıcı deny kuralı, sudo-stdin bloğu.
- **Smart** (`approval/smart.py`): guardian LLM verdiği verdict; ret tallies devre kesiciyi besler.
- **YOLO** import anında dondurulur (`HERMES_YOLO_MODE`) — runtime env değişimiyle bypass edilemez (prompt-injection savunması).
- **Provenance:** allowlisted/preapproved sonuçlar kaynağını taşır.
- **Gateway wait:** gateway modunda onay, insan kararına kadar bloklayan bir round-trip kuyruğudur; `human_wait` CLI yolu.

### 7.2 PolicyEngine sözleşmesi

```rust
// crates/hermes-tools/src/policy.rs
#[async_trait]
pub trait PolicyEngine: Send + Sync {
    /// Tek karar noktası. Statik risk sınıfı + dinamik içerik analizi (komut metni!)
    /// burada birleşir. `ToolContext.permissions` birincil, bu ikincil katmandır.
    async fn authorize(
        &self,
        req: &AuthorizationRequest<'_>,
        ctx: &ToolContext,
    ) -> PolicyDecision;
}

pub struct AuthorizationRequest<'a> {
    pub tool: &'a ToolDefinition,
    pub call: &'a ToolCall,
    /// Tool'un kendi risk değerlendirmesi (örn. terminal komutunun tespit sınıfı).
    pub assessed_risk: Option<RiskAssessment>,
}

pub enum PolicyDecision {
    /// Statik izin/probe/source ile geçti; provenance audit'e yazılır.
    Allow { provenance: Provenance },
    /// Onay akışı başlat: sink karar verene kadar executor bekler (veya timeout'a düşer).
    RequireApproval { flow: ApprovalFlow },
    Deny { code: DenyCode, message: String },
}

pub struct RiskAssessment {
    pub class: RiskClass,
    /// Neden bu sınıf: pattern kimliği (parity: detection tablo girdileri).
    pub evidence: Vec<Evidence>, // Evidence { rule: Arc<str>, span: (usize, usize) }
}

pub enum DenyCode {
    HardlinePattern,          // parity: hardline — tartışmasız engel
    UserDenyRule,             // parity: `_match_user_deny_rule`
    NotInAllowlist,           // fs/net allowlist dışı
    TenantBoundary,           // §8.7
    RateBudgetExceeded,
    ConsecutiveDenialBreaker, // parity: devre kesici — araç sonucuna sert metin
}
```

### 7.3 Risk sınıflandırma tablosu (statik + dinamik)

| Tool/kalip | Statik sınıf | Dinamik yükseltme |
| --- | --- | --- |
| `read_file`, `search_files`, `web_search` | ReadOnly | allowlist dışı yol okuma → Medium |
| `write_file`, `patch` | Medium | allowlist dışı hedef, `~/.ssh`, `*.env` → Critical |
| `terminal` | High | sudo/pipe-to-shell/remote-vcs/fetch-exec pattern → Critical (hardline deny ise anında `DenyCode::HardlinePattern`) |
| `process_manage` (kill, handoff) | Medium | kritik pid / sahiplik dışı → High |
| `browser_exec` | Medium | URL policy ihlali (§10 `browser_url_policy` parity) → High |
| `execute_code` | High | egress'i kapalı olmayan kernel + ağ erişimi → Critical |
| `web_extract` | ReadOnly | hedef domain politika dışı → High |
| `delegate_task` | Medium | `subagent_auto_approve` kapalıysa child tool çağrıları kendi policy'sinden geçer |

Terminal komut taraması Rust'a **veri olarak** port edilir: pattern tabloları (`approval/detection/patterns.py` ailesi) derlenmiş bir kural/regex tablosuna (`hermes-tool-terminal::approval_patterns`) dönüşür; yeni pattern = tablo girdisi, kod dalı değil. Test fixture'ları (§21 karar 2) aynı tabloyu her iki dilde paylaştırır.

### 7.4 ApprovalSink — callback akışı

```rust
#[async_trait]
pub trait ApprovalSink: Send + Sync {
    /// Bloklayan karar noktası: CLI prompt, gateway kuyruğu, TUI bildirimi, otomatik onay.
    /// Uygulama `ApprovalVerdict::TimedOut` ile akıllı zaman aşımı koyabilir.
    async fn request(&self, req: ApprovalRequest) -> ApprovalVerdict;
}

pub struct ApprovalRequest {
    pub tool: Arc<str>,
    pub args_digest: String,          // ham args log'a gitmez, digest + maske yapılmış özet
    pub risk: RiskAssessment,
    pub session: SessionRef,
    /// Parity: `approval_prompt.py::_transport_choice` — yüzeye göre transport seçimi.
    pub transport: ApprovalTransport, // Cli | GatewayQueue | McpElicitation | AutoPolicy
}

pub enum ApprovalVerdict {
    ApprovedOnce,
    /// Parity: session_approved seti — aynı kalıp (command fingerprint) tur içinde bir daha sorulmaz.
    ApprovedSession,
    /// Parity: kalıcı allowlist — tenant/profile başına kalıcı kayıt.
    ApprovedPermanent { entry_id: Arc<str> },
    Denied { reason: Arc<str> },
    TimedOut,
}
```

State sahipliği: `session_approved` / `yolo` / kalıcı allowlist, registry'de **değil**, `PolicyState`'te (session başına) yaşar ve `PolicyEngine` implementasyonu bunu kullanır. Base-hermes'teki "yolo import'ta dondurulur" kuralına karşılık: yolo flag'i **turn başında** çözülür ve `ToolContext.permissions` içine mühürlenir; tool çalışırken hiçbir kod onu gevşetemez.

---

## 8. Güvenlik

### 8.1 Sandbox isolation

§10 sandbox adapter trait'i tool engine'in tek temizlik yüzeyi:

```rust
// hermes-tools/src/sandbox.rs — uygulama §10 crate'lerinde (local | docker | ssh | wasm)
#[async_trait]
pub trait Sandbox: Send + Sync {
    async fn spawn(&self, spec: ProcessSpec) -> Result<ProcessHandle, SandboxError>;
    async fn wait(&self, h: &mut ProcessHandle) -> Result<ExitStatus, SandboxError>;
    fn capabilities(&self) -> SandboxCaps; // fs mounts, net policy, quotas destek düzeyi
}
```

PLAN §5'teki uyarı korunur: **WASM tek başına güvenlik sınırı değildir**; untrusted plugin kodu için OS seviyesi izolasyon (container/VM/backend) + açık yetki politikası zorunludur. `SandboxCaps` bu gerçeği tip düzeyinde taşır: wasm backend `net_policy`'yi "best effort" raporlarsa policy engine Critical sınıfını uzlaştıramaz ve onay zorlar.

### 8.2 Filesystem allowlist

`hermes-tool-filesystem` crate'inde yaşar, `hermes-tools` yalnızca arayüzü döndürür:

- `Allowlist::roots() -> &[AllowRoot]` — her kök `read: bool, write: bool, follow_symlinks: bool` taşır.
- Kanonicalizasyon: Windows `\\?\` önekleri, symlink çözümü, case-folding; **her tool kendi açtığı path'i `ctx.fs.check(path, mode)`'dan geçirmek zorunda** — bu bir linter kuralı ve contract test'idir ("file tool'ları doğrudan `std::fs`/`tokio::fs` açamaz").
- Parity: `tools/path_security.py` + `file_tools_write_guards.py`; workspace dışı yazma `High`'a çıkar (tablo §7.3).

### 8.3 Network egress policy

- `EgressPolicy { default: Deny, allow: Vec<HostRule> }`; `HostRule` domain suffix/CIDR/port.
- Uygulama noktası iki katman: (1) tool düzeyi — `web_tools`, `browser` URL policy ön kontrolü; (2) **backend düzeyi** — docker backend'de egress zinciri zaten var (parity `terminal_backends/docker_egress.py`); local backend'de aynı politikayı uygulayabilmek için proxy zorunlu (Açık sorular Q5).
- Varsayılan Deny'dir; allowlist'e girmeyen hedef `DenyCode::NotInAllowlist`.

### 8.4 Secret redaction — çıktı filtresi olarak

- Redaction **tool'ların değil executor'un işidir**: her `ToolOutput`, `ctx.redactor` üzerinden geçer (parity: `agent.redaction.exact_stream::redact_exact_values` + tool error sanitizasyonu).
- Kaynaklar: `secret_scope`'tan bilinen aktif secret değerleri + config pattern'leri (AWS key, JWT, private key blokları).
- Sıra: truncate'ten **önce** redaction (truncate edilmiş parça arasında secret kalmasın), audit'ten önce (audit kayıtları da temiz).
- Args da taranır: tool *girdisinde* secret geçiyorsa audit digest'ine maske yapılmış özet gider (§7.4).

### 8.5 Process cleanup

Parity, `terminal_backends/process_registry_termination.py` kuralı korunur:

1. Arka plan process'leri process registry'de oturum/tenant anahtarıyla izlenir.
2. Kapatma: **önce parent'a SIGTERM**, `daemon_term_grace_seconds` bekle, snapshot'taki hayatta kalanlara SIGTERM, inatçılara SIGKILL. Descendant'lara önce sinyal **yasak** (tarayıcı zygote'ı SIGTRAP core-dump vakası).
3. Turn/session kapanışı: `ctx.cancellation` + executor cleanup hook'u — sahada kalan process `orphaned_processes` olarak result'a işaretlenir (parity).
4. Crashed-owner reaping: backend'in her başlattığı process kayıt defterine (0700 dir) yazılır; sonraki süreçler pid + start_time + argv token doğrulamasıyla ölü sahibin çocuğunu toplar (parity: chromium-records).

### 8.6 Audit log olay şeması

```json
{
  "ts": "2026-12-04T10:00:00.123Z",
  "event": "tool.execution",            // | "tool.approval.request" | "tool.approval.decision"
                                        // | "tool.deny" | "tool.override" | "sandbox.spawn"
  "tenant": "t_default", "session": "s_...", "turn": "u_...", "call_id": "c_...",
  "tool": { "name": "terminal", "toolset": "terminal", "category": "Terminal", "risk": "High" },
  "decision": { "outcome": "allow|require_approval|deny", "policy_id": "terminal.sudo_stdin",
                "provenance": "allowlist|preapproved|session|user|null" },
  "args_digest": "sha256:…",            // ham args asla düz metin
  "outcome": { "state": "ok|error|timeout|cancelled", "duration_ms": 812, "output_chars": 4300,
               "output_state": "inline|truncated|persisted|rejected" },
  "actor": { "kind": "agent|user|guardian", "id": "…" },
  "env": { "platform": "cli", "sandbox": "docker", "egress_default": "deny" }
}
```

Kayıt yolu: `AuditSink` trait + `hermes-observability` crate'inde append-only/immutable depolama (§14 "Audit: Immutable audit events"). Redaction §8.4'te garanti edilir.

### 8.7 Tenant isolation

- `TenantId` her `ToolContext`'te; registry `AvailabilityCache`, `PolicyState`, process registry, spillover dizinleri tenant anahtarlıdır.
- Cross-tenant erişim `DenyCode::TenantBoundary`; fs allowlist kökleri tenant köküyle kesişmelidir (kesişmiyorsa config hatası — boot'ta reddedilir).
- Parity genelleme: base-hermes'in "tek süreç çok profil" (`hermes_home_key` anahtarlı cache'ler, `secret_scope` kapsama disiplini) ilkesinin Rust'taki adı tenant'tır; multiplex profil = tenant'ın özel hali.

---

## 9. Diğer engine'lerle entegrasyon

### 9.1 Agent loop sözleşmesi (§3)

§3 diyagramındaki `RESPONSE PARSER → POLICY ENGINE → TOOL SCHEDULER → PARALLEL EXECUTION → RESULT NORMALIZER` akışının tool tarafındaki net sözleşme:

```rust
// hermes-agent turn_tool_round içinden beklenen arayüz:
pub struct ToolSurface { /* registry + scheduler + executor + policy'yi birleştirir */ }

impl ToolSurface {
    /// 1) Turn başında: bu turn'ün tool şema setini pin'ler (generation). Prompt cache
    ///    değişmezliği (agent/AGENTS.md) nedeniyle turn ortası set değişimi yasaktır;
    ///    MCP/plugin kaydı yeni generation üretir ama etkisi SONRAKİ turn'de görünür.
    pub fn pinned_definitions(&self, sel: &ToolsetSelection) -> Arc<[ToolDefinition]>;

    /// 2) Parser'dan gelen çağrı yığını: policy → plan → execute → normalize.
    pub async fn run_calls(
        &self,
        calls: Vec<ToolCall>,
        ctx: TurnContext,
    ) -> Vec<NormalizedToolResult>;
}
```

- **Tool-call ID ve correlation** (§3 gereksinim): `call.id` hem scheduler planında hem tracing'de hem audit'te aynı değerdir; provider adapter'ın tool_call_id eşlemesi burada biter.
- **Interrupt:** kullanıcı iptali `ctx.cancellation` ile planan tüm dalgalara yayılır; ancak §tools AGENTS.md parity'sinde **arka plan delegation birimi turn iptalinden bağımsızdır** — `delegate_task(background)` ÇAĞRISININ kendisi iptal edilebilir, başlatılmış background çocuk kuyruğu ayrı yaşam döngüsüdür (multiagent ajanıyla ortak karar; Q7).
- **Checkpoint (§3 "Tool execution checkpoint"):** executor her başlayan çağrıyı `state` motoruna (hermes-state ajanının sözleşmesi) `Running{call_id, started_at}` olarak yazar; crash sonrası replay tamamlanmamış çağrıları "bilinmeyen durum" olarak raporlar (idempotent olanları güvenle yeniden koşabilir).
- **Bütçe:** §3 "iteration budget" ile §5 turn char budget ayrı sayaçlardır; ikisi de executor önünde son kontrol noktasına sahiptir.

### 9.2 §10 adapter backend'leriyle ilişki

- `terminal`/`execute_code` tool'ları `Sandbox` trait'i üzerinden backend seçer (local/docker/ssh/…); tool katmanı backend adını `ToolContext`'ten okur, `elif backend == …` yazmaz (base-hermes'in "backend = tablo girdisi" kuralı).
- `browser_*` tool'ları §10 browser adapter'ının session yönetimini tüketir; CDP endpoint çözümleme zinciri adapter'ın işidir, tool yalnızca hedef seçer.
- MCP: `hermes-mcp` bağlantıları `register_dynamic(ScopeKey::McpServer…)` ile registry'ye yazar; MCP şema → `ToolDefinition.parameters` (jsonschema doğrulama yolu §3.1(2b)); trust gate kayıt anında değil **çağrı anında** session profile'ına bakar (parity `_trust_gate_check`).

### 9.3 §12 Plugin SDK

Plugin tool'u = manifest + shared library (wasm/native) → `Plugin` scope kaydı; plugin'in ürettiği toolset otomatik toggling'e girer. Plugin asla core registry'yi doğrudan mutasyonlayamaz; `PluginHandle::register_tool()` API'si §4.4 kurallarına tabidir.

---

## 10. base-hermes parity haritası

### 10.1 Tool envanteri ve kategori dağılımı

Kayıt noktası sayımı: `tools/` altında ~52 `registry.register()` çağrı noktası; kanban tek noktadan 14 tool kaydeder; vision/web/skills/connectors birden fazla kaydeder. Statik yüzey ≈ **58–62 tool**; MCP/plugin/sunucu dinamik tool'larıyla birlikte "70+" tabanlı envanter tutarlıdır (kesin sayı runtime registry envanterinden çıkar; §21 fixture kararı uyarınca bir parity betiği üretecek).

| §5 kategorisi | base-hermes tool'ları | Adet |
| --- | --- | --- |
| Filesystem | `read_file`, `write_file`, `patch`, `search_files` | 4 |
| Terminal | `terminal`, `process_manage`, `close_terminal`, `read_terminal` | 4 |
| Browser | `browser_exec`, `browser_cdp`, `browser_dialog`, `browser_vault` (deferred) | 4 |
| Web | `web_search`, `web_extract` (+ opt-in `x_search`) | 2–3 |
| Git | **yok** — terminal üzerinden + detection pattern'leri | 0 |
| Memory | `memory` (inline executor) | 1 |
| Delegation | `delegate_task` (inline; single/batch, unit/group, leaf/orchestrator rolleri) | 1 |
| Code | `execute_code` (kernel havuzu, `<owner>::child::<session>` anahtarlı) | 1 |
| System | `manage_connections` (status/link) + diagnostics agent-state'te | 1–2 |
| Data | **yok** (execute_code/skills karşılar) | 0 |
| Communication | `react_to_message`, mesaj-agent yolu (messaging toolset) | 2 |
| Vision/multimodal | `vision_analyze` (+ multimodal zarf üreten her tool) | 1 |
| Üretim (gen) | `image_generate`, `video_generate`, `xai_video_edit`, `xai_video_extend` | 4 |
| Ses | `text_to_speech` | 1 |
| Zamanlama | `cronjob_manage` | 1 |
| Görev panosu | `kanban_*` (show/list/complete/block/request_review/request_changes/heartbeat/comment/create/link/unblock/attach/attach_url/attachments) | 14 |
| Skills | `skills_list`, `skill_view`, `skill_manage` | 3 |
| Clarify/insan | `clarify` | 1 |
| Görev listesi | `todo_list` (inline) | 1 |
| Oturum arama | `session_search` | 1 |
| GUI/yüzey | `computer_use`, `focus_pane`, `read_window`, `set_theme`, `gui_tour`, `show_tip`, `annotate_preview`, `open_preview`, `read_preview`, `drive_preview` (toolset: `desktop_ui`/`project` — **session-scoped**) | ~10 |
| MCP | dinamik `mcp_*` (sunucu başına) | +N |

### 10.2 Toolset yapısı — birebir korunacak

- Tek `TOOLSETS` tablosu, ~26 anahtar (browser, clarify, code_execution, cronjob, debugging, delegation, discord, discord_admin, file, image_gen, kanban, memory, messaging, moa, rl, safe, search, session_search, skills, terminal, todo, tts, video, vision, web…).
- `_HERMES_CORE_TOOLS` (40 isim) → `ToolsetTable::core_tools`.
- `_HERMES_WEBHOOK_SAFE_TOOLS` → `webhook_safe` (webhook payload'ı = güvenilmeyen içerik; dosya/sistem yasağı).
- `_CODING_TOOLS` → `Posture::Coding` (mesajlaşma/tts/gen/kanban/computer-use düşer).
- `CLIENT_SURFACE_TOOLSETS` → `client_surface` — **yetenek oturumun malıdır, process env'inin değil**; bu ilke §4.5'te availability cache'iyle birlikte taşındı.

### 10.3 Approval davranışı — taşınan/eklenen

| base-hermes davranışı | Rust'ta nerede |
| --- | --- |
| Terminal/execute_code guard'ları, detection tabloları | `PolicyEngine` + `hermes-tool-terminal::approval_patterns` (§7.3) |
| YOLO dondurma | Turn başında permissions mühürleme (§7.4) |
| Session/kalıcı onay setleri, devre kesici | `PolicyState` (session) + tenant kalıcı allowlist |
| Gateway onay kuyruğu + human wait | `ApprovalSink` implementasyonları (gateway crate) |
| Guardian LLM (smart) verdict | `PolicyEngine`'in ikincil danışmanı — ayrı crate değil, policy kompozisyonu; LLM çağrısı provider engine aux yolunu kullanır |
| `subagent_auto_approve` | delegation tool'unun policy yolvermesi: child turn'lerinde `PolicyEngine::delegate(policy_for_child)` |

### 10.4 Bilinçli kopuşlar (parity ≠ kopya)

1. **Paralel execution ekleniyor** (base-hermes sıralı) — scheduler'ın tüm gerekçesi.
2. **Elle JSON şemalar → schemars türetimi**; şema sapması contract test'le yakalanır.
3. **Handler → JSON string** kuralı → `ToolOutput{Value}` + multimodal zarf (tek istisna parity).
4. **`override=True` sessiz log-ret yerine tip düzeyinde `RegistrationError`**; override yine audit'lenir.
5. Rate limiting ve idempotency memo **yeni**; base-hermes'te yok.

---

## 11. Test stratejisi ve kabul kriterleri

### 11.1 Katmanlar

1. **Tool contract testi (her tool için, veri güdümlü):**
   - Kayıt integrity: tool adlı bir toolset'te; şema JSON Schema Draft uyumlu; `name` regex'e uyar; description başka toolset'ten tool adı **zimmetlemez** (parity contract: `no schema description names a tool from another toolset`).
   - Input roundtrip: golden argüman setleri serde'dan geçer; şemaya aykırı girdi `Validation` üretir.
   - Çıktı sınırları: büyük çıktı truncate/spill doğru state ile; `read_file` asla spill'e düşmez (pinned inf).
   - Redaction: bilinen secret'lı çıktı maskelenir.
   - Konum: her kategorik crate'in kendi `tests/` dizini; fixture'lar §21 karar 2 uyarınca base-hermes davranışından türetilir.
2. **Registry testleri:** sıralı kayıt/çakışma matrisi (static-static, plugin-static ±override, MCP reconnect, session overlay eklenip çıkması); generation monotonluğu; `definitions_for` yüzey filtresi (webhook-safe, coding posture, disabled toolset).
3. **Scheduler testleri:** Tokio test saatiyle deterministik — bağımsız N çağrı paralel (süre < toplam), aynı `ConflictKey`'li iki yazma seri, `depends_on` döngüsü kırılması + uyarı, onay bekleyen çağrının dalga dışı kalması, semaphore/rate-limit tavanları.
4. **Executor testleri:** timeout (deadline_floor etkileşimi), cancellation yarışı, retry yalnızca `read_only` + geçici hata sınıfında, single-flight aynı anahtar, memo turn sonrası sıfırlanır.
5. **Policy/positif-negatif güvenlik testleri (zorunlu):**
   - Sandbox negatifleri: allowlist dışı path yazma → deny; symlink ile kök kaçışı → deny; egress allowlist dışı fetch → deny.
   - Approval negatifleri: hardline pattern'ler (sudo stdin, `git push --force`, fetch|sh) her platformda deny — base-hermes `approval/detection` fixture'larından port.
   - YOLO mühürleme: turn ortasında gevşetme girişimi etkisiz.
   - Tenant: tenant A tool bağlamı, tenant B yolunu göremez.
   - E2E approval akışı temp-home ile gerçek import (parity `tests/approval/test_approval_config_readonly.py` ruhu).
6. **Audit testleri:** her deny/approval olayı şemaya uygun + redaction'lı; immutable depo için append-only doğrulaması.

### 11.2 Kabul kriterleri (Phase çıkışı için tanımlı)

- [ ] `hermes-tools` bağımlılık grafiği: yalnızca tokio/serde/schemars/jsonschema/tracing/thiserror/tokio-util; backend crate'lerine sıfır bağımlılık.
- [ ] İlk 4 filesystem tool'u contract testleriyle geçer; terminal tool'u docker backend'le E2E'de approval akışı çalışır.
- [ ] Paralel scheduler: 3 bağımsız read çağrısı tek dalga; aynı dosyaya iki yazma seri; benchmark'ta sequential moda karşı ölçüm var.
- [ ] Turn char budget'ı uygulanan sonuçta; error gövdesi ≤ 2048 karakter.
- [ ] Tüm deny/onay olayları audit şemasında; redaction testi negatifte bile sızma göstermiyor.
- [ ] Parity envanter betiği: base-hermes registry adları ↔ Rust registry adları fark raporu üretiyor (amaç: statik core setin %100'ü, GUI'ler hariç).

---

## 12. Phase haritası

PLAN §15'in kelimesiyle §22 "Gün 6" listesi arasında küçük gerilim vardır: §15 Phase 1'e "Tool registry" yazar, filesystem/terminal'i Phase 2'ye koyar; Gün 6 (Phase 1'in parçası) ise "registry + JSON schema validation + **ilk filesystem tool**" der. Tasarım kararı: **registry + executor iskeleti ve filesystem çekirdeği Phase 1'de biter; terminal Phase 1'in kuyruğunda/Phase 2'nin başında; browser kesinlikle Phase 2.**

| Phase | Tool engine işleri |
| --- | --- |
| **P0** (bu sprint) | Bu tasarım + ADR'ler; parity envanter betiği; approval pattern fixture'larının çıkarımı |
| **Phase 1 — Native Core** | `hermes-tools` (trait, registry, toolsets, availability cache), executor (timeout/limit/redaction/truncation/spill), PolicyEngine sözleşmesi + statik risk tablosu, audit sink, `hermes-tool-filesystem` (read/write/patch/search + allowlist), **terminal tool + local backend** (Gün 6 hattı), scheduler'ın sequential + tek-dalga paralel modu, contract test çerçevesi |
| **Phase 2 — Full Agent Runtime** | Scheduler'ın tam DAG/çıkarım modu, rate limiting, `hermes-tool-browser` (§10 adapter entegrasyonu), `hermes-tool-web`, `hermes-tool-code` (kernel yaşam döngüsü), `hermes-mcp` dinamik kayıt + trust gate, delegation tool yüzeyi (multiagent ile), memory tool (hermes-memory ile), guardian LLM policy kompozisyonu |
| **Phase 3+** | Plugin SDK tool API'si (§12), kanban/messaging/communication tool'ları (gateway ile), `hermes-tool-data` (talep doğarsa), git sarmalayıcı modülünün olgunlaştırılması, multi-tenant dağıtık scheduler (distributed runtime) |

P0 core tool'lar: Phase 1'in "tool registry + ilk filesystem tool" kalemi, §20'de Tool Engine'in genel P0 "Kritik" statüsünü aynı fikirde somutlaştırır.

---

## 13. Açık sorular ve riskler

| # | Soru / risk | Etki | Öneri |
| --- | --- | --- | --- |
| Q1 | **Paralel yazma çakışmalarının geri bildirimi:** model, iki `write_file`'ın seriye çekildiğini nasıl öğrenir? Sessiz sıralama modelin planını bozabilir. | Orta | Sonuç normalizasyonunda `deferred_until: <call_id>` alanı; agent ajanıyla (§3) sözleşme |
| Q2 | **schemars 1.x ekosistemi olgunluğu** (opsiyonel alanlar, enum tagging, doc → description). | Düşük-Orta | İlk hafta spike; sorun çıkarsa küçük bir derive katmanı (`hermes-tools-macros`) yazılır |
| Q3 | **Rate limiter ile provider engine rate limit bilgisi paylaşımı** (429/Retry-After'ı tool çağrılarına yansıtmak). | Orta | Provider ajanıyla ortak `RateLimitAdvisor` sözleşmesi; P2'ye ertelenebilir |
| Q4 | **Approval pattern tablolarının Python→Rust portu tamlığı** (20+ detection modülü, platform-özel sınıflar). Kaçırılan pattern güvenlik deliğidir. | Yüksek | Fixture tabanlı port: her Python test vakası bir Rust golden test olur; %100 vakalar geçmeden terminal tool ship olmaz |
| Q5 | **Local backend'de egress politikası zorlaması** (docker'da var, local'de proxy'siz zor). | Orta-Yüksek | P1'de local = varsayılan Deny + config ile istisna; proxy zorlaması P2 |
| Q6 | **Idempotency memo ile yan etkili "read" tool'ları** (okuma gibi görünen ama state tutan tool'lar, örn. `clarify` insan etkileşimi). Yanlış memo = çift bilgi isteme atlanır ya da yanıt donar. | Orta | `read_only` yanına `side_effect_free: bool`; clarify insan etkileşimli → memo dışı |
| Q7 | **Background delegation + turn cancellation kesişimi** (base-hermes'te bilinçli ayrım var). | Orta | Multiagent ajanıyla ortak ADR; tool engine tarafında `Detached` plan modu tanımı |
| Q8 | **MCP şema kalitesi:** MCP sunucuları şemaları serde ile tam eşleşmeyebilir (eksik required, ek alanlar). jsonschema serbest modu gürültü üretir. | Düşük-Orta | MCP şemalarına tolerans profili (ek alanlara izin, required boşsa kabul) + uyarı metrikleri |
| Q9 | **Turn char budget'ı paralel yürütmede aşım** (dalga biterken bütçe doldu → hangi sonuç düşer?). | Düşük | Bütçe kontrollü dalga kapatma: en küçük/earliest-first truncate |
| Q10 | **Kanban'ın 14 tool'u** her platformda yüklü; prompt cache yüzeyini şişirir (agent/AGENTS.md değişmezliği). Rust'ta toolset seçimi aynı sorumluluğu taşır. | Düşük | Core demetten `kanban`'ı ayırıp platform resolver'da bırakmak (base-hermes ile aynı davranış — `_core_without` zaten bazı setlerde çıkarıyor) |

---

## 14. Kaynaklar

- `PLAN.md` §5, §3, §10, §12, §14, §15, §20, §21, §22 (Gün 6).
- base-hermes: `tools/AGENTS.md`, `tools/registry.py` (ToolEntry, register/override kuralları, check_fn TTL cache, session_tool_scope), `tools/toolsets.py` (TOOLSETS, `_HERMES_CORE_TOOLS`, webhook-safe, CLIENT_SURFACE_TOOLSETS), `tools/calls.py` (handle_function_call, legacy alias, inline kesme), `tools/results.py` (budget/truncate/spill/sınıflandırma), `tools/mcp/*`, `approval/` (gate, floors, detection/*, smart, yolo, gateway_wait), `terminal_backends/` (backends tablosu, process registry + parent-first termination, docker_egress), `agent/inline_tool_executors.py`, `agent/subagents/`.
