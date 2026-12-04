# 03 — Agent Engine: Teknik Tasarım

> **Phase 0 tasarım sprinti — Ajan #3 çıktısı.** Kapsam: PLAN.md §3 "Agent Engine: Projenin kalbi" (§18 teknik kararlar ve §20 öncelik sıralaması dikkate alınarak).
> Referans kod tabanı: `base-hermes/` (salt-okunur). Bu belge Python Hermes'in turn loop'unun **gerçek** davranışını koddan çıkarır ve Rust tarafında parity + iyileştirme sunar.

---

## 1. Amaç ve kapsam

Agent Engine, HERMES RUST'ın kalbidir: kullanıcı girdisini bir dizi LLM çağrısı ve tool yürütmesine çeviren, streaming'i tüketen, hataları sınıflandırıp toparlayan, iptal/interrupt'a saygı duyan ve her adımını kalıcı duruma yazan state machine.

Bu belge **loop'un kendisini** tasarlar; provider seçimini (§4 Model Router), tool registry/scheduler'ı (§5), context assembly'yi (§7) ve storage'ı ayrı bölümler ele alır. Agent Engine bu bileşenlere **port trait'leri** üzerinden bağımlıdır (bkz. §4 Crate yapısı).

### 1.1 Zorunlu özellik listesi (PLAN §3)

| # | Özellik | Bu belgedeki yeri |
|---|---------|-------------------|
| 1 | Streaming token consumption | §8 Streaming protokolü, §6.3 `ResponseParser` |
| 2 | Streaming tool-call parsing | §6.3 `ResponseParser::feed_chunk` — kısmi JSON argüman biriktirme |
| 3 | Tool-call ID / correlation | §5.3 `ToolCallId`, §5.1 `TurnRequest::turn_id`, persist-before-execute |
| 4 | Cancellation token | §6.5 `CancellationToken` kararı — tokio-util üstüne |
| 5 | Timeout / retry | §7.2 Retry ladder, §6.4 `RetryPolicy` |
| 6 | Provider fallback | §7.3 Fallback arm, §4 `ModelGateway` port |
| 7 | Idempotency | §7.5 Durable turn lease + tool idempotency key |
| 8 | Session state recovery | §7.4 Recovery, §6.2 `SessionManager::snapshot/restore` |
| 9 | Tool execution checkpoint | §6.7 `CheckpointStore` (shadow-store parity) |
| 10 | Context window yönetimi | §7.6 Basınç tepkileri + §8 (detay §7 belgesinde) |
| 11 | Kullanıcı müdahalesi / interrupt | §6.6 `InterruptHandle`, §7.7 Steer/redirect |
| 12 | Structured output | §5.1 `TurnRequest::response_format`, `ResponseParser` |
| 13 | Parallel tool execution | §6.8 ToolRound — sıralı/kohort paralel, sıraya göre sıralı sonuç |
| 14 | Iteration / bütçe sınırları | §5.4 `Budget`, §6.4 `BudgetLedger` |

### 1.2 Kapsam dışı (başka bölüm / belge)

- Model seçim politikasının *içi* (§4), tool schema registry (§5), memory (§6), compression algoritmasının *kendi* belgesi (§7) — burada yalnızca arayüz noktaları tanımlanır.
- Multi-agent delegation'ın orchestration tarafı (§9) — subagent budget/lease semantiğinin Agent Engine tarafındaki yüzü §7.5'te belirtilir.

---

## 2. Crate yapısı ve bağımlılıklar

Agent Engine dört crate'e bölünür (PLAN §2 adları). Bağımlılık yönü döngüsüzdür: tüm "port" trait'leri **hermes-agent** (veya daha altta hermes-core) içinde tanımlanır; provider/tool crate'leri bunları `impl` eder. Kompozisyon (bağlama) yalnızca `hermes-runtime` veya binary crate'te yapılır.

```text
                 ┌─────────────────┐
                 │   hermes-core   │  ortak tipler: Message, ToolCall, Usage, Bytes tabanlı içerik,
                 │  (shared types) │  AgentError temel biçimi, Chunk akış tipleri
                 └───┬─────┬───────┘
                     │     │
     ┌───────────────┘     └───────────────┐
     ▼                                     ▼
┌───────────────┐  portları implement   ┌──────────────────┐
│hermes-providers│  (ModelGateway vb.)  │   hermes-tools   │
│  (§4 sahibi)  │◀───────── impl ──────│  (§5 sahibi)     │
└───────────────┘                      └──────────────────┘
        ▲                                      ▲
        │ uses ports                           │ uses ports
        │      ┌───────────────────┐           │
        │      │  hermes-agent     │───────────┘
        │      │ loop·parser·ports │
        │      └──┬────────┬───────┘
        │         ▼        ▼
        │  ┌───────────┐ ┌──────────────┐
        │  │hermes-    │ │hermes-       │
        │  │state      │ │planner       │
        │  │session·DB │ │policy·retry  │
        │  └───────────┘ └──────────────┘
        │         ▲        ▲
        │         └───┬────┘
        ▼             │
┌──────────────────────────────┐
│        hermes-runtime        │  tokio kurulumu, channel fabrikaları, composition root,
│ (wiring · clock · backoff)   │  Clock/Deadline soyutlamaları, test harness
└──────────────────────────────┘
```

| Crate | Rol (Agent Engine açısından) | Bağımlılıkları |
|---|---|---|
| `hermes-core` | `Message`, `ToolCallRequest`, `Usage`, `ContentBlock`, ortak hata türevleri. Hiçbir provider/browser/DB bağımlılığı **yok** (PLAN §2 kritik karar). | — |
| `hermes-agent` | Turn state machine (`TurnRunner`), `ResponseParser` (streaming tool-call parsing dahil), port trait'leri (`ModelGateway`, `ToolRuntime`, `PolicyEngine`, `CheckpointStore`), `TurnEvent` akışı. | core, planner, state, runtime |
| `hermes-planner` | Politika katmanı: retry ladder, fallback arm kararı, budget paylaşım politikası, preflight kuralları (salt karar verir, I/O yapmaz — saf fonksiyonlar, deterministik test). | core, runtime |
| `hermes-state` | `SessionManager`, mesaj store'u (SQLite/WAL), `SessionSnapshot`, durable turn lease tablosu, turn receipt kayıtları. | core, runtime |
| `hermes-runtime` | Tokio runtime kurulumu, `Clock`/`Sleep` soyutlaması (test determinizmi), bounded channel fabrikaları, backoff util. Kompozisyon kökü: `ModelGateway` ve `ToolRuntime` impl'lerini `TurnRunner`'a bağlar. | hepsi |

**Kural:** `hermes-agent` hiçbir somut provider/tool tipini bilmez. `hermes-planner` ve `hermes-state` birbirini bilmez (agent ikisini de kullanır). `hermes-runtime` en üstte durur, `hermes-api`/`hermes-gateway` onun üstünde.

---

## 3. Agent loop yaşam döngüsü: state machine

PLAN §3 diyagramındaki akışı (USER INPUT → SESSION MANAGER → CONTEXT BUILDER → MODEL ROUTER → LLM REQUEST → RESPONSE PARSER → [tool calls → POLICY → SCHEDULER → PARALLEL EXEC → NORMALIZER → CONTEXT UPDATE → döngü]) Rust tarafında **açık bir state machine** olarak modelliyoruz. Python tarafındaki `_run_phase(fn, agent, state)` dinamik dağıtımı yerine derleyicinin denetlediği `match (phase, event) → (phase', effect)` geçiş tablosu kullanılır: her faz kendi tipine sarılır, verdict alanlarının manuel kopyalanması kalkar.

### 3.1 Fazlar (TurnPhase)

```rust
pub enum TurnPhase {
    /// Turn henüz admited olmadı: durable lease alınması bekleniyor.
    Admitting,
    /// Turn context'i kuruluyor: system prompt, history, kullanıcı satırı, preflight.
    Preparing,
    /// Preflight gate: taşma riski / politika veto / compression ihtiyacı denetleniyor.
    Preflight,
    /// LLM isteği gövdesi kuruldu ve wire'a çıkıyor (stream dahil).
    Calling,
    /// Provider cevabı normalize ediliyor / finalmişi tespit ediliyor.
    Intaking,
    /// Tool round: validate → persist → policy → execute → normalize → context update.
    ExecutingTools,
    /// Final cevap üretildi, post-turn finalize (persist, hooks, usage).
    Finalizing,
    /// Turn kapandı (başarı, hata, interrupt, budget).
    Done,
    /// Interrupt sinyali alındı, temizlik sürüyor (tool iptalleri, kısmi sonuç).
    Cancelling,
}
```

### 3.2 Geçiş tablosu (normal akış)

```text
Admitting ──lease granted────────────────▶ Preparing
Admitting ──lease busy/interrupted────────▶ Done(early_result)
Preparing ──ok───────────────────────────▶ Preflight
Preparing ──preflight compression timeout─▶ Finalizing(partial, compression_exhausted)
Preflight ──pass──────────────────────────▶ Calling
Preflight ──veto (pre_llm_call block)─────▶ Finalizing(block_message)
Preflight ──compressed, retry prep────────▶ Preparing          (tek istisna cache-break)
Calling ──stream completed, final text────▶ Intaking
Calling ──tool_calls detected─────────────▶ Intaking → ExecutingTools
Calling ──retryable error, repairs remain─▶ Calling            (recovery ladder, retry_count++)
Calling ──fallback armed──────────────────▶ Preparing          (provider/model değişti, cache break bilinçli)
Calling ──retries exhausted───────────────▶ Finalizing(failed)
Calling ──interrupt during call───────────▶ Cancelling
Intaking ──empty response, nudge armed────▶ Calling            (continuation nudge)
Intaking ──overflow/repetition guard──────▶ Preflight          (compression/repair sonrası)
ExecutingTools ──all results normalized───▶ Calling            (sonraki iterasyon)
ExecutingTools ──guardrail halt───────────▶ Finalizing
ExecutingTools ──persistence failure──────▶ Finalizing(failed)  (persist-before-execute ihlali turn'ü bitirir)
ExecutingTools ──interrupt during tools───▶ Cancelling          (koşan tool'lara cancel yayılır)
* ──budget exhausted (+grace call)────────▶ Finalizing
Finalizing ──persisted & finalized────────▶ Done
```

**Hangi hatada ne olur** özeti:

| Hata sınıfı | İlk tepki | Tükenirse |
|---|---|---|
| Taşınabilir ağ hatası, 429, 5xx | Recovery ladder → backoff + retry (`Calling` içinde) | Fallback arm (`Preparing`), sonra `Finalizing(failed)` |
| 401/403 kimlik | Credential refresh (tek atış) → retry | Provider fallback / `Finalizing(auth_failed)` |
| Context overflow (provider-proven) | Compression tetikleme → `Preparing` | Bilinçli `Finalizing(compression_exhausted, partial=true)` — transcript korunur, yeni girdi temiz session'a |
| İçerik reddi / surrogate / bozuk görsel | Request repair (temizleme, görsel düşürme) → retry | `Finalizing(content_policy)` |
| Boş cevap / truncated tool-call | Nudge/continuation, truncated retry sayacı | `Finalizing(empty_response)` |
| Tool persist hatası | Turn'ü güvenle bitir — **tool çalıştırma** | `Finalizing(failed, incremental_persistence_failed)` |
| Guardrail onay reddi | Kalan tool'lara skip sonucu yaz | `Finalizing(guardrail_halt)` |
| Kullanıcı interrupt | `Cancelling`, koşan tool'lar cancel, kısmi mesajlar persist | `Done(interrupted, partial=true)` |

### 3.3 İterasyon döngüsü koşulu (Python parity)

Python'daki döngü koşulu `(api_call_count < max_iterations and iteration_budget.remaining > 0) or _budget_grace_call`; Rust'ta tek ifadenin iki ayrı limitle değişmesi yerine tek `BudgetLedger` kararına indirgenir (§5.4): `iteration` ve `token` limitleri ayrı izlenir, `grace` bayrağı son bir kapanış çağrısına izin verir. `execute_code` tarzı programatik iç iterasyonlar `refund()` ile geri iade edilir (parity).

---

## 4. Diğer engine'lerle entegrasyon — net API noktaları

Agent Engine komşularını trait portları üzerinden çağırır; somut tip import etmez.

### 4.1 ModelRouter (§4) — port: `ModelGateway`

```rust
/// Provider seçimi, fallback zinciri ve rate-limit bilinci §4'ün işidir.
/// Agent Engine yalnızca "şu isteği gönder" der; hangi provider'a gittiğini bilmez.
#[async_trait::async_trait]
pub trait ModelGateway: Send + Sync {
    /// Tek tamamlama (non-streaming). `request.attempt` sıfırdan başlar; gateway içsel
    /// fallback zincirini yürütebilir veya çağırana bırakabilir (crate kararı §4 ile).
    async fn complete(&self, ctx: &TurnCtx, request: LlmRequest) -> Result<LlmResponse, GatewayError>;

    /// Streaming: chunk akışı döner. Akış başladıktan sonra provider değiştirilemez;
    /// erken koptuysa `GatewayError::StreamDied(attempt)` döner, agent ladder'e düşer.
    async fn stream(
        &self,
        ctx: &TurnCtx,
        request: LlmRequest,
    ) -> Result<Pin<Box<dyn ModelChunkStream + Send>>, GatewayError>;
}
```

- Agent, `LlmRequest`'te model adını **istek olarak** taşır ama zorla seçmez; router `ctx`'teki bütçe/yetenek kısıtlarına göre çözebilir.
- Fallback kararı **agent ile planner'dadır** (`RetryPolicy::on_error` → `FallbackDecision`), çünkü fallback sonrası prompt-cache kırılması ve system-prompt senkronizasyonu (Python `_sync_failover_system_message` parity) agent'ın sorumluluğudur; gateway yalnızca "bu denemeyi şu provider'a yap" der.

### 4.2 ToolScheduler (§5) — port: `ToolRuntime`

```rust
/// §5 Tool Engine'in agent tarafından görünen yüzü.
/// Registry, schema validation, dependency graph, sandbox ve rate limit §5'tedir.
#[async_trait::async_trait]
pub trait ToolRuntime: Send + Sync {
    /// Bir tool round'unun tüm çağrılarını yürütür. Paralellik ve dependency
    /// sıralaması scheduler'ın kararıdır; sonuç sırası HER ZAMAN request sırasıyla döner.
    async fn execute_round(
        &self,
        ctx: &TurnCtx,
        calls: Vec<ToolCallRequest>,
        progress: mpsc::Sender<ToolProgressEvent>,
        cancel: CancellationToken,
    ) -> Vec<ToolCallResult>;
}
```

- `ToolCallResult` sıralıdır çünkü mesaj akışına `assistant(tool_calls) → tool_1..n` düzeninde yazılmalıdır (strict alternation/sonuç hizası parity).
- Onay (approval) akışı §5/§14'ün işidir; agent yalnızca `ToolCallResult::Denied{reason}` görür ve `skip` sonucunu transcripte yazar.

### 4.3 ContextBuilder (§7) — port: `ContextProvider`

```rust
/// §7 Context Engine'in agent tarafından görünen yüzü.
#[async_trait::async_trait]
pub trait ContextProvider: Send + Sync {
    /// Bir API çağrısı için wire-format mesaj listesi ve system prompt üretir.
    /// Prompt-cache invariant: dönen `ContextFrame` sabit bir `cache_generation` taşır;
    /// aynı generation içinde system prompt bayt-stabil kalmak ZORUNDADIR.
    async fn build_frame(&self, ctx: &TurnCtx, budget: &TokenBudget) -> Result<ContextFrame, ContextError>;

    /// Taşma kanıtlanınca çağrılır: compression/scissors kararı §7'de.
    async fn relieve_pressure(
        &self,
        ctx: &TurnCtx,
        evidence: OverflowEvidence,
    ) -> Result<PressureRelief, ContextError>;
}
```

- Agent compression'ı **tetikler** ama **algoritmasını bilmez**; `PressureRelief` ya "yeniden Preparing'e gir" (tek sanctionlı cache-break) ya da "yerinde kırpılmış frame gönder" döner.
- Agent-arity enjeksiyonlar (skill slash komutları, subdirectory ipuçları, run-budget wrap-up duyurusu) system prompt'a **asla** yazılmaz; `ContextFrame::user_side_channel` veya tool-result ekindi olarak taşınır (Python parity: `/steer` user satırı, hint'ler tool-result head+tail truncate).

---

## 5. Veri modelleri

Tipler `hermes-core`'da tanımlanır (agent, provider ve tools aynı tipi paylaşır). İçerik taşımada `Bytes` (`bytes` crate) tercih edilir: SSE chunk'ları ve tool çıktı gövdeleri parse edildikten sonra kopyasız bölünür.

### 5.1 TurnRequest

```rust
/// Bir kullanıcı turn'ünün tam girdisi. `Arc<ArcTurnConfig>` ile paylaşılan sabitler
/// burada kopyalanmaz; sadece bu turn'e özgü değişkenler tutulur.
pub struct TurnRequest {
    /// Turn kimliği: `{session_id}:{turn_seq}` biçimli; her `api_request_id`
    /// bunun altına `{turn_id}:api:{n}` olarak açılır (parity: `_current_api_request_id`).
    pub turn_id: TurnId,
    pub session_id: SessionId,
    /// Gönderilecek kullanıcı içeriği; API-only sentetik ön ek ayrı tutulur.
    pub user_message: MessageContent,
    /// Sadece persistence/display için temiz metin (parity: `persist_user_message`).
    pub persist_view: Option<PersistView>,
    /// Structured output sözleşmesi: yoksa serbest metin.
    pub response_format: Option<ResponseFormat>,
    /// Bu turn'e özel ekstra yönlendirmeler (örn. voice route, MoA agrega).
    pub hints: TurnHints,
}

/// Bir agent örneğinin (parent veya subagent) ömrü boyunca değişmeyen paylaşılan taraf.
/// Bir kez kurulur, her yerde `Arc<AgentConfig>` olarak paylaşılır (PLAN §3 optimizasyon notu).
pub struct AgentConfig { /* model başlangıç tercihleri, toolset filtreleri, callback'ler, … */ }
```

### 5.2 TurnEvent — stream event enum

Loop'un dış dünyaya (CLI/TUI/gateway/API) açtığı tek kanal `TurnEvent` akışıdır. Python'daki dağınık callback'ler (`stream_delta_callback`, `tool_start_callback`, `notice_callback`, `event_callback`, …) tek tip altında toplanır — bu §11/§19 surface'ları için tek sevk noktası demektir.

```rust
#[derive(Debug, Clone)]
pub enum TurnEvent {
    /// Turn kabul edildi (lease alındı). Envelope: `turn_id`.
    TurnStarted { turn_id: TurnId },
    /// Düşük-granüler token deltası (assembled text). `bytes` kopyasız bölünür.
    TextDelta { call_id: ApiCallId, delta: Bytes },
    /// Reasoning/thinking deltası (ayrı tip: UI farklı gösterir).
    ReasoningDelta { call_id: ApiCallId, delta: Bytes },
    /// Kısmi tool-call: index + fragment'lı id/name/args birikimi tamamlandığında kapanır.
    ToolCallStarted { round: u32, index: usize, call: PartialToolCall },
    ToolCallCompleted { round: u32, index: usize, call: ToolCallRequest },
    /// Tool yürütme ilerlemesi (scheduler'dan yükseltilir).
    ToolProgress { call_id: ToolCallId, event: ToolProgressKind },
    /// Assistant'ın ara yorumu tek parça yayınlandı (interim message).
    InterimMessage { text: String },
    /// Sistem duyurusu (fallback bilgilendirmesi, compression uyarısı, wrap-up notice…).
    Notice { kind: NoticeKind, text: String },
    /// Bir API çağrısının usage'ı kapandı (per-call, aggregator'a akar).
    Usage { call_id: ApiCallId, usage: Usage },
    /// Turn bitti; `outcome` success/partial/interrupted/failed taşır.
    TurnFinished { turn_id: TurnId, outcome: TurnOutcome },
}
```

### 5.3 ToolCallRequest / ToolCallResult

```rust
pub struct ToolCallRequest {
    /// Provider'dan gelen çağrı kimliği. Mutlaka benzersiz olmayabilir; correlation
    /// `call_index` (assistan mesajındaki sıra) ile birlikte tutulur (§7.1).
    pub call_id: Option<ToolCallId>,
    pub call_index: usize,
    pub name: String,          // fold edilmiş (parity: `_fold_tool_name`)
    pub arguments: Bytes,      // JSON gövdesi; parse edilmeden de saklanır
    /// Scheduler'a idempotency ipucu: aynı `{turn_id, round, call_index}` tekrar
    /// çalıştırılmaz, kayıtlı sonuç döner.
    pub idempotency_key: IdempotencyKey,
}

pub struct ToolCallResult {
    pub call_index: usize,
    pub call_id: Option<ToolCallId>,
    pub output: ToolOutput,      // Ok(Bytes) | Err(ToolError) | Skipped(reason) | Denied(reason)
    pub trace: ToolTrace,        // süre, retry sayısı, checkpoint referansı
}
```

### 5.4 Budget

```rust
/// Iteration + token + para + duvar saati limitleri tek yerde.
/// Python'daki `IterationBudget` + `run_budget_seconds` + usage gauge'ların birleşimi.
#[derive(Debug, Clone, Copy)]
pub struct Budget {
    pub max_iterations: u32,          // parent: default 500 (PLAN parity); subagent: ayrı
    pub max_total_tokens: Option<u64>,
    pub max_cost_usd: Option<f64>,
    pub run_wall_clock: Option<Duration>,
    /// %80 aşıldığında tek seferlik wrap-up duyurusunun eşiği (parity: 0.8 * run_budget).
    pub wrapup_notice_ratio: f64,     // 0.0 = kapalı
    /// Son istekten sonra tek bir kapanış çağrısına izin (parity: `_budget_grace_call`).
    pub grace_calls: u32,
}

/// Thread-safe (tokio) tüketim defteri. `consume`/`refund` atomik; `execute_code`
/// refund parity korunur.
pub struct BudgetLedger { /* AtomicU64 alanları + watch kanalları */ }
```

### 5.5 SessionSnapshot

```rust
/// SessionManager'dan çekilen, loop'a giren değişmez görünüm.
pub struct SessionSnapshot {
    pub session_id: SessionId,
    /// Append-only transcript. Satırlar yalnızca eklenir; compression tek
    /// sanctionlı mutasyondur (yeni snapshot üretir).
    pub messages: Arc<[StoredMessage]>,
    pub system_prompt: Arc<str>,          // bayt-stabil; cache_generation ile eşlenir
    pub cache_generation: u64,
    pub turn_boundary: TurnBoundary,      // {turn_id, current_turn_user_idx} parity
}
```

---

## 6. Trait sözleşmeleri (derlenebilir Rust imzaları)

Bu bölümdeki imzalar `cargo check` geçebilecek biçimdedir; `mod` bildirimleri gösterim amaçlıdır.

### 6.1 AgentLoop / TurnRunner

```rust
/// Bir turn'i baştan sona yürüten motor. Python'daki `conversation_loop.run_conversation`
/// + `turn_facade` admission katmanının birleşimi.
pub trait TurnRunner: Send + Sync {
    /// Tek turn yürütür. Dönen akış `TurnEvent` yayınlar; `TurnFinished` mutlaka gelir
    /// (hata yolunda bile). `rx` kapandığında sonuç yok olmaz: `TurnHandle`final'i tutar.
    async fn run_turn(
        &self,
        request: Arc<TurnRequest>,
        events: events::Publisher,       // broadcast + bounded fanout (§8)
        control: &TurnControl,
    ) -> TurnHandle;

    /// Kullanıcı turn sırasında yanıt göndermek isterse (steer). Loop yalnızca
    /// güvenli noktada (tool-result sonrası) kullanıcı satırı olarak alır.
    fn steer_channel(&self) -> mpsc::Receiver<SteerInput>;
}
```

`TurnHandle` → `join` tarzı beklemeye izin verir ve `TurnOutcome` (final_response, messages, api_calls, interrupted, error summary) döner.

### 6.2 SessionManager

```rust
/// Session ve transcript sahipliği. hermes-state'te yaşar; SQLite (WAL) arkasında.
pub trait SessionManager: Send + Sync {
    /// Yeni session veya resume. `resume` crash recovery ile bölüm 7.4'e bağlanır.
    async fn open(&self, session_id: SessionId) -> Result<SessionHandle, StateError>;

    /// Append-only persist. persist-before-execute bunu tool round'da önce çağırır.
    async fn append(&self, h: &SessionHandle, msgs: &[StoredMessage]) -> Result<(), StateError>;

    /// Turn sınırlarını ve usage'ı damgalar (parity: `{turn_id, current_turn_user_idx}`).
    async fn stamp_turn(&self, h: &SessionHandle, boundary: &TurnBoundary) -> Result<(), StateError>;

    /// Durable turn lease: aynı session'da turn zaten koşuyor mu? (§7.5 idempotency)
    async fn admit_turn(&self, h: &SessionHandle, nonce: TurnNonce) -> LeaseGrant;

    /// Session'ın tam durumunu dışa aktar (kontrol noktası/ migrasyon için).
    async fn snapshot(&self, h: &SessionHandle) -> SessionSnapshot;
}
```

### 6.3 TurnState & ResponseParser

`TurnState`, Python `_LoopState`'in tip-versiyonu — fazlar arası taşınan değişkenler (retry_count, api_call_count, active_system_prompt, compression_attempts, truncated_tool_call_retries, current_turn_user_idx, …) tek yapıda, faz geçişlerinde açıkça güncellenir.

```rust
/// Streaming cevap parser'ı: provider chunk'larını (SSE/protocol-generic)
/// TurnEvent'lere ve tam mesajlara çevirir. Kısmi JSON argüman biriktirme dahil.
pub trait ResponseParser: Send {
    /// Yeni bir API çağrısı için parser hazırla.
    fn begin_call(&mut self, call_id: ApiCallId, spec: &ResponseSpec);

    /// Bir wire chunk'ı besle; çıkan event'ler döner. Parser allocation-dostu:
    /// `Bytes::slice_ref` ile kopyasız delta üretir.
    fn feed(&mut self, chunk: &Bytes) -> Vec<TurnEvent>;

    /// Akış kapandı: final mesajı derle (tool_calls listesi, usage, finish_reason).
    fn finish(self: Box<Self>) -> Result<AssembledResponse, ParseError>;
}
```

- **Streaming tool-call parsing:** provider'lar tool-call argümanlarını parça parça gönderir. Parser, her `index` için `delta accumulation buffer` tutar; argüman JSON'unun yarıda kesilmesi sorun değildir — `finish()`'te tam JSON doğrulanır; truncation tespiti Python parity (`truncated_tool_call_retries`) ile sayaçlı nudge yoluna gider.
- Parser'ın soyutluğu provider-spesifik adaptörlerde (§4) implement edilir; agent yalnızca trait'i tüketir.

### 6.4 PolicyEngine (hermes-planner)

```rust
/// Salt-decision politika motoru. Hiçbir I/O yapmaz; her karar deterministiktir
/// (girdi + zaman damgası verilirse aynı çıktı) → tablo testleri mümkün.
pub trait PolicyEngine: Send + Sync {
    /// Bir API hatasını sınıflandırıp karar üretir (Python `error_classifier` + 
    /// `turn_recovery` one-shot zincirlerinin tip versiyonu).
    fn on_api_error(&self, state: &TurnState, err: &GatewayError) -> RecoveryDecision;

    /// Tool round öncesi kapı: hangi çağrılar koşar, hangisi onay bekler (§14 ile ortak).
    fn vet_tool_calls(&self, state: &TurnState, calls: &[ToolCallRequest]) -> Vec<ToolVeto>;

    /// İterasyon başında loop'a devam kararı (budget/grace/stop-gate birleşimi).
    fn should_continue(&self, state: &TurnState, budget: &BudgetLedger) -> ContinueDecision;
}

pub enum RecoveryDecision {
    /// Aynı isteği onarma (ör. credential refresh, içerik temizliği) ve yeniden dene.
    Repair(RepairAction),
    /// Fallback sağlayıcıya geç; `Preparing`'e dön (cache-break bilinçli).
    ArmFallback { provider: ProviderRef, model: ModelRef },
    /// Backoff ile retry (aynı provider).
    BackoffRetry { delay: Duration },
    /// Tükenmiş: turn'ü hatayla bitir.
    Exhausted(FailureClass),
}
```

### 6.5 CancellationToken — karar: tokio-util üstüne

**Karar:** kendi CancellationToken'ımızı yazmayız; `tokio_util::sync::CancellationToken` kullanılır. Gerekçe: (a) tokio seçimli task ağacıyla zaten entegre (`child_token`), (b) `cancel` + `cancelled()` future'i tool düzeyinde `select!` ile doğal, (c) ``is_cancelled`` için O(1) atomic. Üstüne ince bir `InterruptHandle` sarmalayıcısı **sebep** taşır:

```rust
/// Soft/hard interrupt sebepleri. Python parity: USER_INTERRUPT_REASONS (explicit stop,
/// new message, user interrupt) vs sistem üreticisi sebepleri (watchdog, lease loss,
/// lifecycle cancellation) — çıktı mesajlarında kullanıcı durdurması ile sistem durdurması
/// ayrıştırılır (#112647 parity).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InterruptCause {
    UserStop,
    NewUserMessage,
    GatewayShutdown,
    Watchdog(String),
    LeaseLost,
    BudgetExhausted,
}

pub struct InterruptHandle {
    token: CancellationToken,
    cause: Mutex<Option<InterruptCause>>,
}

impl InterruptHandle {
    pub fn cancel(&self, cause: InterruptCause);
    pub fn cause(&self) -> Option<InterruptCause>;   // kullanıcı mı, sistem mi ayırt edilir
    pub fn cancelled(&self) -> WaitForCancellationFuture<'_>;
    pub fn token(&self) -> &CancellationToken;       // alt task'lara dağıtım
}
```

Soft/hard ayrımı Python'daki gibi korunur: soft interrupt tool sınırları arasında bayrak kontrolüdür; hard interrupt koşan tool'lara `token.cancel()` + kısa grace (3 sn parity) uygular.

### 6.6 InterruptHandle / TurnControl

```rust
/// Turn'i dışarıdan yöneten kontrol yüzü (gateway/CLI tutar).
pub struct TurnControl {
    pub interrupt: Arc<InterruptHandle>,
    pub steer: mpsc::Sender<SteerInput>,
}
```

### 6.7 CheckpointStore

```rust
/// Dosya-değiştiren tool'lardan önce transparent snapshot. LLM bunu GÖRMEZ
/// (Python parity: "This is NOT a tool"). Content-addressed shared store:
/// aynı blob'lar tek kopyada durur (Python shadow-git dedup kararının CAS karşılığı).
#[async_trait::async_trait]
pub trait CheckpointStore: Send + Sync {
    /// Turn başına en fazla bir kez (parity: "triggered once per conversation turn").
    async fn snapshot_before(
        &self,
        workdir: &Path,
        operation: MutatingOperation,
    ) -> Result<CheckpointRef, CheckpointError>;

    async fn rollback(&self, workdir: &Path, to: CheckpointRef) -> Result<(), CheckpointError>;

    /// Bakım: orphan/stale temizliği + boyut tavanı (parity: prune_checkpoints).
    async fn maintain(&self, policy: RetentionPolicy) -> Result<PruneReport, CheckpointError>;
}
```

- **Karar:** shadow git yerine kendi content-addressed store (blake3 + zstd). Gerekçe: Rust'ta `git2`/process-spawn bağımlılığı gerekmeden aynı dedup; `.gitignore`-benzeri exclude listesi konfigürasyondan gelir; Phase 1'de basit (full copy + hash), Phase 2'de dedup/limit.

### 6.8 ResponseParser'ın tool tarafı ve ToolRound

```rust
/// Bir tool round'unun faz sırası (Python `run_tool_round` parity). `TurnRunner`'ın
/// ExecutingTools fazı bu sırayı UYGULAR; sıralama değişmez.
pub async fn run_tool_round(
    ctx: &mut TurnState,
    calls: Vec<ToolCallRequest>,
    deps: &TurnDeps,
) -> RoundOutcome {
    // 1. validate: isim/args doğrulama, unknown-name hatası tool-result olarak yazılır
    //    (parity: `_invalid_tool_name_error_content`), dedupe + delegation cap.
    // 2. persist-before-execute: assistant(tool_calls) + TÜM tool-result iskeletleri
    //    side-effect'ten ÖNCE kalıcı yazılır. Canonical append başarısızsa turn biter
    //    (parity: "a failed canonical append ends the turn rather than running tools").
    // 3. policy: PolicyEngine::vet_tool_calls.
    // 4. execute: ToolRuntime::execute_round (paralel kohort + deadline).
    // 5. normalize: sonuçları request sırasına diz, metadata/hint eklerini yapıştır.
    // 6. post-round compression imkânı: Preflight'a "pressure check" sinyali.
    // ...
}
```

---

## 7. Hata yönetimi ve güvenilirlik mekanikleri

### 7.1 AgentError taksonomisi

```rust
pub enum AgentError {
    /// Turn sürdürülebilir: loop içinde tepki verilir.
    Recoverable(RecoverableError),
    /// Turn anlamlı şekilde tamamlanamaz: `Finalizing(failed)` + net exit reason.
    Fatal(FatalError),
}

pub enum RecoverableError {
    /// Ağ/5xx/429 → backoff retry.
    Transient { status: Option<u16>, hint: TransientHint },
    /// 401/403 → credential refresh devrede.
    Auth(AuthFailureKind),
    /// Provider-proven context overflow → compression devrede.
    ContextOverflow { proven: bool },
    /// Stream ortada öldü (partial content var) → devam/nudge kararı.
    StreamDied { partial_len: usize },
    /// Boş cevap / truncation → nudge ladder.
    EmptyOrTruncated(EmptyKind),
    /// İçerik politika/red-flag → sanitization repair.
    ContentRejected(ContentKind),
    /// Provider-spesifik quirk (kodex reasoning replay, vision redaction…).
    ProviderQuirk(QuirkKind),
    /// Rate-limit gate: başka session penceresi aktif → beklet.
    RateWindow(RateWindowInfo),
}

pub enum FatalError {
    /// Onarılamaz kimlik sorunu (fallback da denendi).
    AuthExhausted,
    /// Compression tükendi; transcript korunur, `partial=true`.
    CompressionExhausted,
    /// Persist zinciri koptu (durability invariant ihlali riski).
    PersistenceBroken,
    /// Politika veto ile tam duruş (örn. billing/entitlement terminali).
    PolicyTerminal(PolicyKind),
    /// Beklenmeyen iç hata (bug) — panic'e dönüşmez, turn'ü güvenli kapatır.
    Internal(InternalBug),
}
```

**Fallback tetikleyenler:** `Transient` (ladder tükenince), `Auth` (refresh işe yaramayınca), bazı `ProviderQuirk`ler. `Fatal` asla fallback tetiklemez — failover art arda iki `Fatal` üretirse döngü kısmi sonuçla kapanır (sonsuz fallback-zinciri döngüsü engellenir).

### 7.2 Retry ladder (Python `turn_recovery` zincirinin tip karşılığı)

Her hata türü için **tek atışlık** (one-shot) onarma adımları sıralıdır; aynı onarma ikinci kez denenmez (`TurnRetryState` parity):

1. `auth` → credential refresh / pool rotate
2. `context_overflow` → compression / native provider compaction / window growth (local provider)
3. `content` → non-ASCII/surrogate temizliği, görsel düşürme, düşünce-replay scrubbing
4. `provider_quirk` → sağlayıcıya özgü kalibrasyon (zai overload tavanı, thinking timeout rehberi vb.)
5. `transient` → üstel backoff + jitter, max_retries tükenene kadar

Ladder'dan çıkan her `Repair` eylemi **istişare etmeden** uygulanamaz: system prompt'a dokunan onarımlar (failover sync) cache break sayılır ve `cache_generation` yükseltilir.

### 7.3 Provider fallback arm

Python `_arm_fallback_restart` parity: fallback devreye alındığında (i) provider/model/api_mode değişir, (ii) system message senkronize edilir, (iii) prompt cache re-decorate edilir (`_redecorate_prompt_cache_for_provider` parity → `ContextProvider`'a `invalidate_cache_generation` sinyali), (iv) aynı kullanıcı turn'ü `Preparing`'ten yeniden akar, (v) codex app-server tarzı transport fallback'i de aynı noktadan girer.

### 7.4 Session state recovery (crash sonrası)

- Her turn `SessionManager::admit_turn` ile **durable lease** alır: `session_id` başına tek aktif turn; lease `heartbeat` + `ttl` taşır.
- Tool round **persist-before-execute** olduğundan crash anında transcript ya "tool çağrıldı ama sonucu yok" ya "sonuç tamam" durumundadır. Resume sırasında sonuçsuz tool satırları `ToolCallResult::Skipped("interrupted by restart")` ile doldurulur (parity: stale marker repair), loop kaldığı yerden devam edebilir.
- Turn receipt (parity `persisted_turn_receipt.py`): her persist edilen grup için `{turn_id, seq, hash}` kaydı — replay/yarım-yazım tespiti.

### 7.5 Idempotency

- **Turn düzeyi:** `TurnNonce` (istemci üretir, örn. gateway message id). Lease zaten aktifse aynı nonce için `early_result` (parity: `admission.early_result`) döner — çift sevk aynı yanıtı üretir, çift turn başlatmaz.
- **Tool düzeyi:** `IdempotencyKey = {turn_id, round, call_index}`. `ToolRuntime` aynı key'i yeniden görürse (restart recovery) kayıtlı sonucu döner; yan etkili tool'lar (terminal, write) key'i kendi katmanında da doğrular.
- **Subagent budget/lease:** parent'a ait `BudgetLedger`'ın ayrı bir çocuk ledger'ı açılır (Python parity: parent 500 default, subagent 50 default — toplam kapasite parent sınırını aşabilir).

### 7.6 Context window yönetimi (agent tarafı)

- Loop, her `Preparing` öncesi `ContextProvider::build_frame`'den frame+usage tahmini alır; `Preflight` fazı taşma riskinde compression'ı çağırır (Python mid-turn pre-API compression guard parity).
- Taşma **provider tarafından kanıtlanırsa** (gerçek 400 overflow) `ContextOverflow{proven:true}` → compression tek sanctionlı cache-break olarak çalışır.
- Run budget %80 aşıldığında loop, en yeni tool satırına tek seferlik wrap-up duyurusu ekler (parity: `_maybe_inject_run_budget_wrapup`, cache-safe ek noktası).

### 7.7 Interrupt, steer, redirect

- `InterruptCause` kaydedilir; exit reason'a yansır (`interrupted_during_api_call([issuer])` parity).
- **Steer** (`/steer` parity): kullanıcı yeni mesajı yalnızca tool-result sonrası güvenli noktada **ayrı bir user satırı** olarak akışa girer; `assistant(tool_calls) → tool → user` her provider yolunda legal dizilimdir. Asla persist edilmiş tool satırına yapıştırılmaz (divergence koruması).
- **Redirect** (parity: `_apply_active_turn_redirect`): loop içinde modelin kendi çağrısı ile yarışan bir "aktif turn" çıkışı tespit edilirse rebuild gecikmesiyle yeniden hizalanır; Rust'ta bu `TurnControl::steer` + `Cancelling` fazının birleşimiyle modellenir.

### 7.8 Liveness ve stop gates

- `Calling` fazında stream watchdog: N saniye byte gelmezse stream iptal + ladder (Python `stream_max_lifetime`/`auxiliary_stream_watchdog` parity).
- Stop gates (Python `turn_stop_gates`): turn sonlandırma ön koşulları (mesaj hizası, bekleyen persist) `Finalizing` öncesi denetlenir; liveness heartbeat thread'i yerine tokio `select!` tabanlı tek task.

---

## 8. Streaming protokolü: turn event akışı dış dünyaya nasıl açılır

### 8.1 Channel topolojisi

```text
TurnRunner (loop)
   │
   ├─ broadcast::Sender<TurnEvent>          (fan-out: N abone, lag toleranslı)
   │      ├─ CLI/TUI subscriber             (render)
   │      ├─ Gateway subscriber             (platform stream)
   │      └─ Telemetry subscriber           (OTel)
   │
   ├─ mpsc::channel<TurnEvent>(bound=1024)  (tek "yazar" kanalı — final cevap
   │                                         sekans disiplinini garantiler)
   └─ watch::Sender<TurnSummary>            (son durum anlık görünümü: UI durum çubuğu)
```

**Kararlar:**

- **broadcast + bounded mpsc kombinasyonu:** broadcast esnek fan-out sağlar ama lag'li abone event kaçırmaya mahkûmdur (`Lagged`). Görsel aboneler kaçırmayı tolere eder (text delta yine de final'de tam metin gelir); **persist/telemetry-critical** aboneler bounded mpsc'de `send().await` ile backpressure yaşar — loop gerektiğinde yavaşlamayı kabul eder. Bu, Python `stream_single_writer.py`'nin "tek yazıcı disiplinini" tip ile çözer: sadece mpscConsumer persist kararını verebilir.
- **Backpressure politikası:** event üretimi tool-progress gibi yüksek frekanslı yerlerde coalescing yapar (`ToolProgress` eventleri 50 ms pencerede birleştirilir). `TextDelta` asla birleştirilmez.
- **WebSocket/SSE köprüsü:** `hermes-api` (§11), `TurnEvent`'i doğrudan SSE/WebSocket frame'lerine mapler; event enum serde ile `#[serde(tag = "type")]` taglenir.
- **Hold-stream transforms** (parity `held_stream_transforms`): abonelerin öncesi/sonrası transformatörleri event pipeline'ına önceden takılır; plugin reload'u turn ortasında aktif transform setini değiştirmez (turn başında snapshot).

### 8.2 Chunk kaynağı

`ModelChunkStream` (§4.1) provider SSE'sini `Bytes` chunk'larına sayfa; `ResponseParser` bunları event'lere çevirir. Parser state machine'dir: `[DONE]`, tool-call delta framing'i, reasoning field ayırımı provider adaptöründe çözülür; ortak çıktı `TurnEvent`'tir.

---

## 9. base-hermes parity haritası

Aşağıdaki tablo, Python loop'un her gözlemlenebilir davranışını Rust yerleşimiyle eşler. "Bilinçli fark" sütunu, davranışın neden değiştiğini/derinleştiğini belgeler.

| base-hermes davranışı | Kaynak (Python) | Rust yerleşimi | Fark bilinçli mi |
|---|---|---|---|
| AIAgent facade ~60 parametre, 13 mixin | `run_agent.py`, mixins | `AgentConfig` (Arc) + `TurnDeps` (trait object'leri) | ✔ Bilinçli: mixin ağacı → enjekte edilmiş port'lar; test edilebilirlik |
| Faz başına ~600 satırlık sibling dosya, `_run_phase` verdict copy-back | `conversation_loop._run_phase` | `TurnPhase` enum + `match` geçiş tablosu, fazlar fonksiyon değil state-machine adımı | ✔ Bilinçli: derleyici denetimli geçişler, copy-back kalkar |
| Senkron loop + interrupt check | `conversation_loop` while | async tokio task, `select!` ile interrupt | ✔ Bilinçli (async-first hedef) |
| `max_iterations` + `IterationBudget.remaining` + `_budget_grace_call` | `iteration_budget.py` | `Budget` + `BudgetLedger` (token/cost/wall-clock dahil genişletme) | ✔ Bilinçli iyileştirme: para/token/duvar saati birleşik |
| `execute_code` iteration refund | `IterationBudget::refund` | `BudgetLedger::refund` | Parity |
| Retry ladder: credential refresh → overflow → sanitization → quirk → backoff | `turn_recovery*.py`, `TurnRetryState` | `PolicyEngine::on_api_error` + `RecoveryDecision`, one-shot guard `TurnRetryState` karşılığı | Parity (ladder sırası korunur) |
| Fallback arm + system message sync + cache re-decorate | `_arm_fallback_restart`, `_redecorate_prompt_cache_for_provider` | `ArmFallback` → `Preparing` + `ContextProvider::invalidate_cache_generation` | Parity |
| Streaming kararı (`_should_stream`) | `turn_api_call.py` | `ModelGateway::stream` + `TurnRequest.hints.stream_policy` (ACP/process provider opt-out korunur) | Parity |
| Persist-before-execute tool round | `turn_tool_round.run_tool_round` | `run_tool_round` 2. adım hard invariant + `SessionManager::append` | Parity (dokümanda hard invariant) |
| Tool sonuçları request sırasıyla | `execute_tool_calls_concurrent` docstring | `ToolRuntime::execute_round` sözleşmesinde | Parity |
| Paralel tool batch, max 8 worker, batch deadline, image-gen cap | `tool_executor.py` | §5 ToolScheduler'a delegated; agent yalnızca `progress` kanalı dinler | Parity (sahiplik §5) |
| Tool-call id normalization + coalesce | `message_sanitization`, `session_rules.turns` | `ResponseParser::finish` + `TurnState::normalize_ids` | Parity |
| Unknown tool name → tool-result hata mesajı (turn ölmez) | `_invalid_tool_name_error_content` | `run_tool_round` 1. adım | Parity |
| Run-budget %80 wrap-up notice (en yeni tool satırına) | `_maybe_inject_run_budget_wrapup` | `TurnState` latch + `ContextFrame::user_side_channel` | Parity |
| `/steer` ayrı user satırı, tool-result sonrası | AGENTS.md invariants | `SteerInput` güvenli nokta kuralı | Parity |
| Byte-stable system prompt; tek mutasyon compression | AGENTS.md invariants | `ContextFrame.cache_generation` sözleşmesi | Parity (tip ile zorlanır) |
| Preflight compression timeout → partial final | `_preflight_timeout_result` | `Preparing` hata yolu tablodaki satır | Parity |
| Boş cevap nudge'ları + length continuation stub'ları | `session_rules.turns`, `turn_empty_response` | `EmptyOrTruncated` ladder + nudge metinleri fixture'la taşınır | Parity |
| Repetition guard (runaway tespit) | `repetition_guard.py` | `Intaking` fazında checker hook | Parity |
| Turn lease (durable, cross-process) + early result | `turn_facade_lease.py` | `SessionManager::admit_turn` + `TurnNonce` | Parity + iyileştirme (nonce tabanlı idempotency) |
| Turn boundary export `{turn_id, current_turn_user_idx}` | `run_conversation` docstring | `TurnBoundary` stamp | Parity |
| Checkpoint: shadow git shared store, once-per-turn | `checkpoints/manager.py` | `CheckpointStore` (CAS store, blake3+zstd) | ✔ Bilinçli: git sürecine bağımlılık yerine native CAS; davranış aynı |
| Auxiliary (side-LLM) ayrı hook'lar; main-loop event'leri ateşlenmez | AGENTS.md (`aux_*`, #79733) | Aux çağrılar `AuxRuntime` portundan, event Publisher'a `Aux` tagli ayrı akış | Parity |
| Compression iki katman (gateway 85% / agent 50%) + stall ladder | `compression_*`, AGENTS.md | §7 Context Engine'e ait; agent yalnız `PressureRelief` tetikler | Parity (sınır korunur) |
| MoA (mixture-of-agents) prepared request + alternation | `moa_*` | Phase 3 kapsamı; `TurnHints::moa` uzantı noktası ayrılmış | Bilinçli erteleme |
| Codex app-server transport turn'ü | `_codex_app_server_turn` | `ModelGateway` arkasında transport detayı; fallback aktivasyonu agent'ta | Parity |
| `_last_resolved_tool_names` process-global save/restore | AGENTS.md | Global yok: tool name seti `TurnCtx` içinde taşınır | ✔ Bilinçli iyileştirme (global state kalkar) |
| `stream_single_writer` tek-yazıcı disiplini | `stream_single_writer.py` | mpsc-critical abone + broadcast görsel abone | ✔ Bilinçli (tip güvenceli) |
| Empty-response guard, bounded response | `empty_response_guard.py`, `bounded_response.py` | `Intaking`/`ResponseParser::finish` kontrolleri | Parity |

---

## 10. Performans notları (PLAN §3 optimizasyon notu)

1. **`Arc<ArcTurnConfig>` paylaşılan konfigürasyon:** agent başına bir kez kurulan immutable config (`AgentConfig`) her turn'e `Arc` klonuyla girer; turn başına alan kopyalaması yok. Callback tabloları `Arc<[Callback]>` — 100 agent senaryosunda (PLAN §17 demo) paylaşılan read-only veri.
2. **`Bytes` ile zero-copy dilimleme:** SSE chunk'ları ve tool çıktı gövdeleri `Bytes`; `ResponseParser` delta üretirken `slice`/`slice_ref` kullanır, `String` toplama yalnızca kullanıcıya giden assembled text'te olur. Tool sonuçları `Bytes` olarak transcripte yazılır, display'de lazy decode.
3. **Allocation'ı azaltan pattern'ler:**
   - Turn event'leri `SmallVec<TurnEvent; 4>` batch halinde emit edilir (parser feed başına tek vec).
   - `Arc<str>` system prompt; `ContextFrame` içinde `Cow<'_, str>` geçici bölümler için.
   - JSON parse: `serde_json::from_slice` (string'e aracı kopya yok); tool args validasyonu streaming buffer üzerinde incremental.
   - Kanallar: `mpsc::channel(capacity)` ön-tahsisli; `Bytes` klonlar refcount'tur.
4. **Ama her şey zero-copy olmaz (PLAN uyarısı):** prompt-cache gerekçesiyle transcript satırları owned `Arc<Message>` olarak saklanır; borrow-dolan liftime karmaşıklığı yerine refcount. Darboğazlar Phase 4 profiling (criterion/flamegraph) ile doğrulanır; tahminle premature optimize edilmez.
5. **Tek tokio runtime, çok agent:** 100 paralel agent tek multi-thread runtime'da; turn başına task maliyeti ~KB düzeyinde stack yerine heap task'tır. Kanal bant genişliği backpressure ile doğal sınır.

---

## 11. Test stratejisi ve kabul kriterleri

### 11.1 Test piramidi

| Katman | Ne test eder | Araç |
|---|---|---|
| Planner unit (saf) | `PolicyEngine` karar tabloları: her `GatewayError` türü → beklenen `RecoveryDecision` | plain unit, tablo testleri |
| Parser unit | Streaming chunk dizisi → event dizisi (tool-call parça biriktirme dahil) | golden chunk fixture'ları |
| Loop deterministik testi | `TurnRunner` + fake `ModelGateway` + fake `ToolRuntime` + injected `Clock` → senaryo başına birebir event trace | `hermes-testing` crate |
| State/integration | `SessionManager` SQLite (tempdir), persist-before-execute invariant'ı, lease idempotency | integration suite |
| Parity regression | Python davranışından dönüştürülmüş fixture'lar (§21.2 stratejik karar): alternation, byte-stable prompt, steer dizilimi | fixture tabanlı |
| Load/benchmark | 100 concurrent agent; tool dispatch p50/p95/p99; backpressure altında kayıpsızlık | criterion + smoke bench |

### 11.2 Fake provider sözleşmesi

`hermes-testing::FakeGateway`: script'li chunk dizileri (text delta, reasoning delta, tool-call argüman parçaları, sonlanma, yarım kesme, 429, 500, stream-death) ve `FakeToolRuntime`: delays, panics, cancel-triggered aborts. Tüm loop davranışı **saat enjeksiyonuyla** deterministik test edilir (backoff gerçek uyumaz).

### 11.3 Kabul kriterleri (Phase 1 çıkışı)

1. `TurnRunner` bir turn'ü: preflight → N tool round → final → finalize akışıyla tamamlar; her adım `TurnEvent` üretir.
2. Streaming tool-call parsing: parçalı argümanlarla 3 tool çağrısı içeren akış doğru `ToolCallRequest` listesi üretir (golden test).
3. Persist-before-execute: `FakeToolRuntime` panic attığında transcriptte assistant(tool_calls) + skip sonuçları **zaten** kalıcıdır.
4. Interrup: `cancel(UserStop)` çağrısı streaming ortasında turn'i `interrupted, partial=true` ile kapatır; koşan tool'lara cancel yayılır; exit reason issuer'ı yansıtır.
5. Retry ladder: 429 → backoff; 401 → refresh; overflow → compression arm; tükenme → fallback; fallback tükenme → `failed` + net hata sınıfı.
6. Idempotency: aynı `TurnNonce` ile ikinci çağrı yeni turn başlatmaz, early result döner.
7. Budget: iteration sınırı + grace call davranışı Python parity'siyle birebir; refund testi.
8. `cargo clippy -D warnings` temiz; `hermes-agent` crate'i provider/tool crate'lerine **hiç** bağımlı değil (dep graph lint'i).

---

## 12. Phase haritası

### Phase 1 — Native Core (PLAN §15, "ilk çalışabilir sürüm")

- `hermes-core` veri modelleri + `hermes-agent` state machine iskeleti (`Admitting→Preparing→Calling→Intaking→ExecutingTools→Finalizing→Done`).
- `SessionManager` SQLite/WAL + durable lease + persist-before-execute.
- `ModelGateway` port'u + 2–3 P0 provider (openai, anthropic, compatible) **non-fallback**.
- Streaming: `TextDelta`/`ReasoningDelta`/`ToolCall*` event'leri, `ResponseParser` core.
- Cancellation (tokio-util), basit retry ladder (transient/auth), `BudgetLedger` (iteration+token).
- Deterministik loop testleri + `FakeGateway`/`FakeToolRuntime`.
- CLI üzerinden uçtan uca ilk turn (PLAN §22 Gün 7 hedefi).

### Phase 2 — Full Agent Runtime

- Tam recovery ladder: provider-quirk onarımları, content sanitization ladder'ı, overflow-proven compression tetikleme.
- Provider fallback arm + cache-generation invalidasyon akışı (§4 router ile ortak).
- `CheckpointStore` CAS implementasyonu + maintenance/prune.
- Structured output sözleşmeleri + usage accounting tamamlama.
- Steer/redirect tam semantiği, run-budget wrap-up, repetition guard, empty-response ladder.
- Parity regression fixture seti genişletilir (§21.2 strateji).
- Performance: event coalescing, Bytes tabanlı hot path profilleri (ilk ölçüm raporu).

### Phase 3+

- MoA alternation, delegation/subagent budget federasyonu, aux-call event ayrıştırma genişlemesi, gateway/API üzerinde `TurnEvent` SSE/WebSocket yüzeylerinin sertleştirilmesi.

---

## 13. Açık sorular / riskler

1. **`ModelGateway` fallback mülkiyeti:** §4 sahibi router'ın fallback'i kendi içinde yürütmesi ile agent'in `ArmFallback` ile yönetmesi arasında sınır henüz kesin değil. Öneri: transport-düzeyi yeniden deneme gateway'de, **turn-yapısını** etkileyen fallback (prompt-cache break, system message sync) agent'ta. §4 ajanı ile ortak ADR gerekli. **(ADR bekleniyor)**
2. **`PolicyEngine` yeri:** tool onay politikası (§14 security) ile retry/fallback politikası aynı trait'te mi olmalı? Risk: `hermes-planner`'ın güvenlik kararlarına bağımlılığı katman ihlali yaratır. Alternatif: `vet_tool_calls` ayrı `ApprovalPolicy` portuna taşınır (§14 ile ortak).
3. **Steering güvenli noktası tanımı:** "tool-result sonrası" Python'da yeterliydi; parallel tool round'unda steer'in hangi kohort sınırında alınacağı netleşmeli (öneri: round sınırı, kohort içi değil).
4. **Checkpoint CAS vs git parity:** Python tarafı `git` araçlarını kullanır ve `.gitignore` kombinasyonları hazır gelir; kendi CAS'ımızın exclude/pattern desteği Phase 2'de tamamlanmalı. Geçiş döneminde ikisi bir arada mı, tek mi? (öneri: tek CAS, pattern seti compat testiyle).
5. **Aux (side-LLM) event izolasyonu:** main-loop event stream'inde aux çağrıların ne kadar görünür olacağı (observability abonelik ayrımı) §19/observability ajanı ile hizalanmalı (#79733 parity şartı).
6. **Compression sahipliği sınırı:** agent `PressureRelief` çağırır; ama gateway-hygiene (85%) compression'ın loop dışında tetiklenmesi — bu turn dışı tetiklemenin lease ile etkileşimi risk taşır. §7 ajanı ile ortak karar.
7. **Risk — tek bounded mpsc'ye bağımlılık:** persist-critical abone yavaşlarsa loop geriler; kötü bir gateway tüketicisi tüm agent'ı bloklayabilir. Mitigasyon: persist abonesine ayrı yüksek-öncelikli kanal + deadline; risk Phase 4 stress testinde ölçülür.
8. **Risk — provider parser çeşitliliği:** streaming tool-call framing'i provider'a göre ciddi farklılaşır (OpenAI deltas vs Anthropic content-block events vs Responses item streams). `ResponseSpec` soyutlaması yetersiz kalırsa parser'ı provider crate'lerine taşımak gerekebilir — trait'i zaten buna açık tasarlandı, ama Phase 1'de 3 provider ile erken doğrulama şart.
9. **`hermes-state` vs `hermes-storage` sınırı:** PLAN workspace'inde `hermes-storage` da var; SQLite handle'ı kim açar? Öneri: `hermes-storage` fiziksel driver, `hermes-state` domain store — §persistence ajanıyla hizalanacak.
10. **Structured output ↔ parser etkileşimi:** JSON-schema zorlamalı çıktıda parse hatası retry policy'nin hangi sınıfına girer (öneri: `ContentRejected` alt türü, repair = schema-violation feedback satırı).

---

*Belge sonu. Sonraki adım: §4 (Provider Engine) ve §5 (Tool Engine) tasarımlarıyla port imzalarının ortak ADR'de sabitlenmesi.*
