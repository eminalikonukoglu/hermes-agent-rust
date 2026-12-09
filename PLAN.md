# HERMES RUST — Ana Plan (Master Plan)

> **Durum:** Onaylandı — uygulama planı olarak yürürlükte.
> **Tarih:** 2026-12-04
> **Referans kod tabanı:** `base-hermes/` (orijinal Hermes Python projesi, feature inventory ve davranış sözleşmeleri için referans)
> **Not:** Yayın öncesinde Hermes markası ve lisans uyumluluğu ayrıca doğrulanmalı. Bağımsız fork / uyumlu yeniden uygulama olduğu açıkça belirtilecek.

---

## Vizyon

Bu proje sıradan bir Rust portu olarak değil, GitHub'da yayınlandığında insanların incelemek, benchmark sonuçlarını görmek, katkıda bulunmak ve kendi agent altyapılarında kullanmak isteyeceği bir proje olarak tasarlanır.

**Hedef:** Hermes'in bütün yeteneklerini korumak, altyapısını Rust ile yeniden inşa etmek ve üzerine performans, ölçeklenebilirlik, güvenlik ve geliştirici deneyimi açısından yeni özellikler eklemek.

**Üç temel prensip:**

1. **Feature parity** — Mevcut Hermes'in önemli özelliklerini kaybetmemek.
2. **Performance first** — Her katmanda ölçülebilir optimizasyon.
3. **Open ecosystem** — Herkesin kendi adapter'ını, tool'unu, provider'ını ve plugin'ini geliştirebilmesi.

**Geçici isim:** HERMES RUST — *The Native Agent Runtime*

> Fast. Native. Extensible. Autonomous.

**Ana hedefler:**

- Native Rust runtime
- Zero-copy mümkün olan veri yolları
- Async-first execution
- Multi-agent orchestration
- Pluggable provider ecosystem
- Sandboxed plugin execution
- Production-grade observability
- Backward-compatible migration

---

## 1. Önce Hermes'in bütün özelliklerini kapsama al

Resmî Hermes dokümantasyonunu baz alarak feature parity hedefini belirle. Mevcut sistem; agent loop, provider routing, 70+ kayıtlı tool, 28 civarı toolset, memory, skills, MCP, gateway, cron, ACP, browser ve terminal altyapısı gibi geniş bir yüzeye sahiptir. Bu yüzden yalnızca agent loop'u yeniden yazmak yeterli değildir.

| Alan | Hedef |
| --- | --- |
| Agent Core | Tam yeniden implementasyon |
| LLM Providers | Native adapter ekosistemi |
| Tool Runtime | Native tool execution |
| Memory | Çok katmanlı persistent memory |
| Skills | Skills standardı uyumluluğu |
| Context Engine | Pluggable context management |
| Browser | CDP + browser backends |
| Terminal | Çoklu execution backend |
| MCP | Client + server |
| Multi-Agent | Paralel delegation |
| Gateway | Messaging platformları |
| Scheduler | Cron + event-driven jobs |
| Plugin System | WASM sandbox |
| API Server | OpenAI-compatible API |
| Voice | STT + TTS + streaming |
| ACP | IDE entegrasyonu |
| Observability | Metrics + tracing |
| Learning Loop | Skill creation + improvement |

**Learning loop'u özellikle atlama.** Hermes'in önemli farklılaştırıcılarından biri, deneyimlerden skill oluşturması ve bunları zamanla geliştirmesi.

## 2. Hedef mimari: Tek binary, modüler runtime

Tek bir devasa Rust uygulaması yazma. Her sistem ayrı crate olarak tasarla.

```
HERMES RUST RUNTIME
CLI · API · Gateway · Desktop integration

Agent Engine        Loop · Planner · State
Provider Engine     LLM · Routing · Fallback
Tool Engine         Registry · Dispatch · RPC
Memory Engine       Recall · Index · Store
Context Engine      Compress · Cache · Build
Multi-Agent         Delegate · Coordinate
Plugin Engine       WASM · Hooks · SDK
Gateway Engine      Channels · Sessions
Infrastructure      Tokio · SQLite · PostgreSQL · Qdrant · HTTP · Filesystem
```

### Workspace yapısı

```text
hermes-rust/
│
├── Cargo.toml
├── rust-toolchain.toml
├── README.md
├── LICENSE
├── CONTRIBUTING.md
├── SECURITY.md
│
├── crates/
│   ├── hermes-core/
│   ├── hermes-runtime/
│   ├── hermes-agent/
│   ├── hermes-planner/
│   ├── hermes-state/
│   │
│   ├── hermes-providers/
│   ├── hermes-provider-openai/
│   ├── hermes-provider-anthropic/
│   ├── hermes-provider-google/
│   ├── hermes-provider-openrouter/
│   ├── hermes-provider-ollama/
│   ├── hermes-provider-compatible/
│   │
│   ├── hermes-tools/
│   ├── hermes-tool-terminal/
│   ├── hermes-tool-filesystem/
│   ├── hermes-tool-browser/
│   ├── hermes-tool-web/
│   ├── hermes-tool-code/
│   │
│   ├── hermes-memory/
│   ├── hermes-context/
│   ├── hermes-skills/
│   ├── hermes-learning/
│   ├── hermes-mcp/
│   │
│   ├── hermes-multiagent/
│   ├── hermes-scheduler/
│   ├── hermes-gateway/
│   ├── hermes-plugins/
│   ├── hermes-api/
│   ├── hermes-acp/
│   ├── hermes-voice/
│   │
│   ├── hermes-security/
│   ├── hermes-observability/
│   ├── hermes-storage/
│   └── hermes-testing/
│
├── adapters/
│   ├── messaging/
│   ├── browser/
│   ├── sandbox/
│   ├── memory/
│   └── integrations/
│
├── sdk/
│   ├── rust/
│   ├── python/
│   └── typescript/
│
├── benchmarks/
├── examples/
├── docs/
└── tests/
```

**Kritik tasarım kararı:** Her crate bağımsız test edilebilmeli. `hermes-core`, browser, veritabanı veya belirli bir LLM sağlayıcısına bağımlı OLMAMALI.

## 3. Agent Engine: Projenin kalbi

En fazla mühendislik yatırımı yapılacak bölüm. Agent loop'u "mesaj gönderip cevap alma" olarak değil, şu yaşam döngüsü olarak tasarla:

```text
USER INPUT
    |
    v
SESSION MANAGER
    |
    v
CONTEXT BUILDER
    |
    v
MODEL ROUTER
    |
    v
LLM REQUEST
    |
    v
RESPONSE PARSER
    |
    +---- Normal response ----> FINAL RESPONSE
    |
    +---- Tool calls
              |
              v
        POLICY ENGINE
              |
              v
        TOOL SCHEDULER
              |
              v
        PARALLEL EXECUTION
              |
              v
        RESULT NORMALIZER
              |
              v
        CONTEXT UPDATE
              |
              +----> LLM REQUEST
```

### Olması gereken özellikler

- Streaming token consumption.
- Streaming tool-call parsing.
- Tool-call ID ve correlation yönetimi.
- Cancellation token desteği.
- Timeout ve retry politikaları.
- Provider fallback.
- Idempotency kontrolü.
- Session state recovery.
- Tool execution checkpoint.
- Context window yönetimi.
- Kullanıcı müdahalesi ve interrupt.
- Structured output.
- Parallel tool execution.
- Maksimum iteration ve bütçe sınırları.

### Önemli optimizasyon

Her agent için gereksiz veri kopyalamak yerine immutable `Arc` tabanlı ortak konfigürasyon, uygun yerlerde `Bytes` ve ownership tabanlı veri aktarımı kullan. **Ancak her şeyi zero-copy yapmaya çalışma.** Gereksiz lifetime karmaşıklığı yaratmak yerine gerçek darboğazları benchmark ile belirle.

## 4. Provider Engine: LLM adapter ekosistemi

Her provider ayrı crate, hepsi ortak bir trait üzerinden çalışır:

```rust
#[async_trait::async_trait]
pub trait ModelProvider: Send + Sync {
    async fn complete(
        &self,
        request: CompletionRequest,
    ) -> Result<CompletionResponse>;

    async fn stream(
        &self,
        request: CompletionRequest,
    ) -> Result<ModelStream>;

    async fn models(
        &self,
    ) -> Result<Vec<ModelInfo>>;

    fn capabilities(&self) -> ProviderCapabilities;
}
```

### Provider listesi (geliştirme önceliği)

| Provider | Öncelik |
| --- | --- |
| OpenAI | P0 |
| Anthropic | P0 |
| Google Gemini | P0 |
| OpenRouter | P0 |
| Ollama | P0 |
| OpenAI-compatible | P0 |
| xAI | P1 |
| DeepSeek | P1 |
| Mistral | P1 |
| Groq | P1 |
| Together AI | P1 |
| Fireworks | P1 |
| Cerebras | P1 |
| AWS Bedrock | P2 |
| Azure OpenAI | P2 |
| Vertex AI | P2 |
| Hugging Face | P2 |

Bunlar geliştirme öncelikleridir; her provider'ın API, streaming, tool calling ve multimodal özellikleri ayrı ayrı doğrulanmalıdır.

### Provider Router

Sadece provider seçmek yeterli değil — bir routing engine oluştur:

- En düşük latency.
- En düşük maliyet.
- En yüksek model kalitesi.
- Context window yeterliliği.
- Tool calling desteği.
- Multimodal desteği.
- Rate-limit durumu.
- Sağlayıcı sağlık durumu.
- Kullanıcı tarafından belirlenen öncelik.
- Fallback zinciri.

Örnek yapılandırma (model adları örnektir; gerçek yapılandırma model kataloglarından doğrulanmalı):

```yaml
routing:
  strategy: latency_aware

  primary:
    provider: anthropic
    model: preferred-model

  fallback:
    - provider: openai
      model: fallback-model
    - provider: ollama
      model: local-model

  limits:
    max_retries: 3
    request_timeout_secs: 120
```

**Ekstra özellik:** Provider health scoring — başarısızlık, timeout ve latency verilerine göre routing kararları sürekli güncellenir.

## 5. Tool Engine: Her şeyi tool olarak çalıştırabilen sistem

Tool sistemi agent'ın gerçek dünyayla etkileşim kurduğu katmandır. Üç parça:

1. **Tool Registry**
2. **Tool Scheduler**
3. **Tool Executor**

### Tool kategorileri

| Kategori | Tool'lar |
| --- | --- |
| Filesystem | Read, write, edit, patch, search |
| Terminal | Shell, process, background jobs |
| Browser | Navigate, click, extract, screenshot |
| Web | Search, fetch, crawl |
| Git | Status, diff, commit, branch |
| Memory | Remember, recall, update |
| Delegation | Spawn, monitor, message |
| Code | Execute, test, validate |
| System | Environment, process, diagnostics |
| Data | JSON, CSV, SQL, transformation |
| Communication | Send, receive, notify |

### Tool execution özellikleri

- Schema validation (JSON Schema uyumluluğu).
- Parallel execution.
- Dependency-aware execution.
- Timeout, retry, cancellation.
- Rate limiting.
- Execution tracing.
- Output size limits.
- Tool permission scopes.
- Approval callbacks.
- Idempotency keys.

Bağımsız işlemler paralel çalışmalı; birbirine bağlı olanlar dependency graph üzerinden sıralanmalı:

```text
Agent
  |
  +-- Search web          \
  +-- Read local files     >  paralel
  +-- Query memory        /
          |
          v
    Result aggregator
          |
          v
       LLM
```

### Güvenlik: Tool execution konusunda taviz yok

Terminal ve browser gibi tool'lar gerçek dünyada etkili işlemler yapabilir. İlk sürümden itibaren tasarla:

- Sandbox isolation.
- Filesystem allowlist.
- Network egress policy.
- Command approval.
- Resource limits.
- Secret redaction.
- Process cleanup.
- Audit logs.
- Tenant isolation.

**WASM plugin sandbox'ı tek başına tam güvenlik sınırı kabul edilmez.** Untrusted kod için işletim sistemi seviyesinde izolasyon ve açık yetki politikaları da gerekli.

## 6. Memory Engine: Hermes'ten daha güçlü bir hafıza

Memory'yi tek bir vector database olarak düşünme — beş katmanlı yapı:

| Katman | İçerik |
| --- | --- |
| **L1 — Working Memory** | Aktif konuşma, geçici durum, mevcut task |
| **L2 — Episodic Memory** | Geçmiş konuşmalar, olaylar, session history |
| **L3 — Semantic Memory** | Kişiler, bilgiler, ilişkiler, kavramlar |
| **L4 — Procedural Memory** | Skills, workflow'lar, öğrenilmiş prosedürler |
| **L5 — Organizational Memory** | Projeler, ekip bilgisi, paylaşılan bilgi |

### Teknik yapı

- SQLite: Local-first persistence.
- PostgreSQL: Merkezi ve çok kullanıcılı storage.
- FTS5: Full-text search.
- Qdrant: Vector search.
- Tantivy: İsteğe bağlı native full-text index.
- Embedding adapters: Local ve remote embedding.
- Graph layer: Entity ve ilişki yönetimi.

### Memory retrieval pipeline

```text
User Query
    |
    v
Query Understanding
    |
    v
Hybrid Retrieval
    |
    +-- Keyword Search
    +-- Vector Search
    +-- Temporal Search
    +-- Graph Search
    |
    v
Reranking
    |
    v
Relevance Filtering
    |
    v
Context Injection
```

**Ekstralar:** memory decay, duplicate detection, source provenance ve kullanıcı onaylı memory güncelleme.

**En önemli nokta:** Agent'ın hatalı bir çıkarımı kalıcı hafızaya gerçekmiş gibi yazmasını önle.

## 7. Context Engine: Token verimliliği

Doğrudan maliyet ve performansı etkileyen modül.

- Dynamic context assembly.
- Progressive skill disclosure.
- Context prioritization.
- Conversation summarization.
- Sliding window.
- Semantic compression.
- Tool result compression.
- Prompt caching.
- Token budget allocation.
- Provider-specific cache handling.

Context'i parçalara ayır, her parçanın ayrı token bütçesi olsun:

```text
SYSTEM CONTEXT
    |
USER CONTEXT
    |
MEMORY CONTEXT
    |
TASK CONTEXT
    |
TOOL RESULTS
```

Uzun bir browser çıktısını olduğu gibi modele göndermek yerine önemli bilgileri çıkar, kaynak referanslarını sakla ve gerektiğinde orijinal içeriğe geri dön.

**Büyük optimizasyon:** Değişmeyen prompt bölümlerini mümkün olduğunca stabil tut — sağlayıcıların prompt caching özelliklerinden maksimum yararlan. *(Not: bu, base-hermes'teki "per-conversation prompt caching is sacred" invariant'ı ile birebir örtüşür.)*

## 8. Skills ve Learning Loop

Projenin viral olabilecek en güçlü özelliklerinden biri. Agent yalnızca görev yapmamalı, tekrar kullanılabilir yetenekler de oluşturabilmeli:

```text
TASK COMPLETED
      |
      v
OUTCOME EVALUATION
      |
      v
REUSABLE PATTERN DETECTED?
      |
      v
SKILL DRAFT
      |
      v
VALIDATION
      |
      v
USER / POLICY APPROVAL
      |
      v
SKILL REGISTRY
      |
      v
FUTURE TASK RETRIEVAL
```

### Skill sistemi

Her skill şunları içerir:

- Metadata.
- Description.
- Instructions.
- Input schema.
- Output schema.
- Dependencies.
- Version.
- Test cases.
- Provenance.
- Permissions.

`agentskills.io` standardına uyumluluk hedefle — yalnızca kendi formata bağımlı kalma.

Skill'lerin otomatik değiştirilmesi sınırlı ve denetlenebilir tutulacak: yeni sürüm önce test ortamında doğrulanır, eski sürüm geri alınabilir.

## 9. Multi-Agent Engine

Basit "agent agent çağırır" yeterli değil — bir orchestration sistemi:

```text
Orchestrator Agent    Task decomposition · Budget · Coordination
Research Agent        Information gathering
Coding Agent          Implementation
Review Agent          Quality checking
Testing Agent         Validation
Result Aggregator     Merge · Validate · Report
```

### Özellikler

- Parallel subagents.
- Isolated context.
- Shared task state.
- Inter-agent messaging.
- Task dependency graph.
- Result aggregation.
- Failure recovery.
- Agent cancellation.
- Per-agent token budget.
- Per-agent tool permissions.
- Maximum depth.
- Concurrency limits.

**Önemli ayrıntı:** Agent'ların aynı dosyaya veya aynı kayda eşzamanlı yazması kontrol edilecek — conflict resolution ve optimistic locking kullan.

## 10. Browser, terminal ve sandbox adapter'ları

Bu modüller ayrı projeler gibi tasarlanır.

**Browser:**

- Chrome DevTools Protocol.
- Local Chromium.
- Remote browser.
- Browserbase benzeri cloud backend'ler.
- Playwright uyumluluğu için entegrasyon.
- Persistent browser profiles.
- Screenshot ve DOM extraction.
- Download/upload yönetimi.

**Terminal:**

- Native process backend.
- Docker.
- SSH.
- Remote sandbox.
- Background processes.
- Process supervision.
- Output streaming.
- Working directory isolation.

**Sandbox:**

- WASM.
- Container.
- Remote execution.
- CPU/RAM/time quotas.
- Network policy.
- Filesystem mounts.

Her backend aynı ortak interface'i uygular; kullanıcı konfigürasyondan backend değiştirebilir.

## 11. Gateway ve entegrasyon ekosistemi

**İlk aşama:**

- Telegram
- Discord
- Slack
- WhatsApp
- Matrix
- Webhook
- REST API
- WebSocket

**Sonraki aşama:**

- Email
- Signal
- Microsoft Teams
- Google Chat
- Mattermost
- IRC
- Home Assistant
- Diğer messaging platformları

### Gateway'in görevleri

- Identity resolution.
- Session routing.
- Authentication.
- Authorization.
- Message normalization.
- Streaming responses.
- File attachment handling.
- Rate limiting.
- Retry ve delivery tracking.

Bütün kanallar aynı Agent Engine'e bağlanır. Her platform için ayrı agent mantığı yazılmaz.

## 12. Plugin SDK: Ekosistemi büyüten sistem

GitHub topluluğunu büyütmek için en kritik yatırımlardan biri. Plugin geliştiricisinin Rust bilmesi zorunlu olmamalı.

### Üç plugin tipi

| Plugin tipi | Amaç |
| --- | --- |
| Native Rust | Yüksek performanslı entegrasyon |
| WASM | İzole, çok dilli plugin |
| Remote HTTP/MCP | Harici servis entegrasyonu |

### Plugin API

```text
Plugin
  |
  +-- manifest
  +-- metadata
  +-- permissions
  +-- tools
  +-- hooks
  +-- lifecycle
  +-- configuration
  +-- tests
```

### Örnek plugin manifest

```toml
[plugin]
name = "github-tools"
version = "1.0.0"
api_version = "1"
description = "GitHub integration"

[permissions]
network = true
filesystem = false

[tools]
enabled = ["search_repositories", "read_issue"]
```

Plugin registry oluşturulacak; geliştiriciler tek komutla plugin yükleyebilecek:

```bash
hermes plugin install github-tools
```

Ayrıca plugin'ler için compatibility test suite yayınlanacak.

## 13. Performans optimizasyon laboratuvarı

Projenin iddiası ölçülebilir olmalı. "Python'dan 10 kat hızlı" gibi benchmark'sız pazarlama iddiası **kullanma** — yerine gerçek benchmark laboratuvarı oluştur.

### Ölçülecek metrikler

| Alan | Metrik |
| --- | --- |
| Startup | Cold start süresi |
| Idle | RAM tüketimi |
| Runtime | CPU kullanımı |
| Tool Engine | Dispatch latency |
| Scheduler | Task throughput |
| HTTP | Requests/sec |
| Memory | Recall latency |
| Storage | Read/write latency |
| Multi-agent | Eşzamanlı task sayısı |
| Gateway | Message throughput |
| Reliability | Error rate |
| Long-running | RAM ve latency stabilitesi |

### Benchmark senaryoları

1. 1 agent, 100 tool call.
2. 10 agent, 1.000 tool call.
3. 100 agent, paralel task.
4. 1.000 session, persistence testi.
5. 10.000 küçük JSON mesajı.
6. 1 saat kesintisiz çalışma.
7. Provider timeout ve fallback.
8. Memory retrieval yük testi.
9. Browser ve terminal karma yük testi.
10. Cancellation ve recovery testi.

Hepsi mevcut Hermes ile **aynı makine, aynı model, aynı prompt, aynı veri seti ve eşit concurrency** koşullarında karşılaştırılır.

**Benchmark dashboard:** Ölçüm tasarımı — gerçek sonuçlar testlerden sonra doldurulacak (TBD).

| Metrik | Yön | Değer |
| --- | --- | --- |
| Idle RAM | Düşük olması iyi | MB · TBD |
| Tool dispatch | Düşük olması iyi | ms · TBD |
| Throughput | Yüksek olması iyi | tasks/sec · TBD |
| Startup | Düşük olması iyi | ms · TBD |
| Error rate | Düşük olması iyi | % · TBD |

### Optimizasyon sırası

1. Allocation profiling.
2. CPU profiling.
3. Async task scheduling.
4. Connection pooling.
5. Serialization.
6. Database query optimization.
7. Lock contention.
8. Cache effectiveness.
9. Memory layout.
10. Backpressure ve bounded queues.

**Araçlar:** Criterion, iai-callgrind, flamegraph, tokio-console, heaptrack, OpenTelemetry.

**Özellikle p50, p95 ve p99 latency değerlerini raporla. Sadece ortalama süreyi yayınlama.**

## 14. Security ve reliability: Production kalitesi

Sonradan eklenmez — ilk günden tasarlanır.

| Sistem | Gereksinim |
| --- | --- |
| Authentication | API keys, OAuth |
| Authorization | RBAC, tool scopes |
| Secrets | Encrypted credential storage |
| Isolation | Per-agent sandbox |
| Network | Egress restrictions |
| Filesystem | Path allowlists |
| Execution | Approval policies |
| Audit | Immutable audit events |
| Recovery | Crash recovery |
| Persistence | Transactional writes |
| Resilience | Retry, circuit breaker |
| Resource | CPU, RAM, token quotas |

**Autonomous execution için varsayılan politika güvenli tutulur:** Agent her tool'u otomatik çalıştıramaz. Riskli işlemler için açık yetkilendirme mekanizması vardır.

## 15. Geliştirme yol haritası

6 büyük aşama. Tek başına geliştirme için ~6–12 aylık hedef takvimi mantıklı; kapsam ve günlük çalışma süresine göre değişir.

### Phase 0 — Architecture & Research (1–2 hafta)

- Hermes feature inventory.
- Mevcut API ve davranış analizi.
- Rust workspace.
- Interface contracts.
- Benchmark baseline.
- Architecture Decision Records (ADR).

### Phase 1 — Native Core (3–6 hafta) — *İlk çalışabilir sürüm*

- Agent loop.
- Session manager.
- Streaming.
- Tool registry.
- Provider abstraction.
- SQLite persistence.
- CLI.
- İlk provider adapter'ları.

### Phase 2 — Full Agent Runtime (5–8 hafta)

- Memory engine.
- Context engine.
- Skills.
- Terminal.
- Filesystem.
- Browser.
- MCP.
- Provider routing.
- Fallback.

### Phase 3 — Advanced Agent Ecosystem (5–8 hafta)

- Multi-agent.
- Scheduler.
- Learning loop.
- WASM plugins.
- Gateway.
- Messaging adapters.
- API server.
- ACP.

### Phase 4 — Production Optimization (4–6 hafta) — *✅ 2026-12-08: tamamlandı*

- Profiling. *(profiling reçetesi + env-override yöntemi: `docs/16` §1)*
- Performance optimization. *(release-profil benchmark yenilemesi; senaryo bazlı p50/p95/p99; darboğaz taban çizgileri `BENCHMARKS.md` §7)*
- Security audit. *(audit hash zinciri, secret redaction, resource kotaları — `hermes-security`)*
- Stress testing. *(10K kural policy stresi, 1000-session persistence profili)*
- Fault injection. *(storage fault injection + crash recovery testleri — `hermes-storage`)*
- Benchmark comparison. *(`hermes-bench-compare/v1` protokolü + `hermes bench --compare` + `scripts/bench-compare.ps1`; base-hermes koşumu manuel)*
- Documentation. *(agent karar doc'ları: `docs/16`, `docs/phase4-g-security-stress-notlari.md`, modül rustdoc'ları)*

### Phase 5 — Public Launch (2–3 hafta) — *v1.0 hedefi*

- Public beta. *(2026-12-09: CLI beta kalite kapısı — `hermes doctor`, exit kod sözleşmesi 0/2/3/4/5, friendly errors, help cilası)*
- Release binaries. *(2026-12-09: `scripts/release.ps1` + `packaging/windows/package.ps1` + release smoke suit'i; `docs/release-ci-taslak.md` + `.github/workflows/release.yml`)*
- Docker images. *(2026-12-09: multi-stage `Dockerfile` + compose + `docs/18-docker.md`; docker build --check doğrulamalı)*
- Plugin SDK. *(2026-12-09: `hermes-plugins::sdk` + `::cli` + `hermes plugin` alt komutları + `examples/` 3 örnek + `docs/17-plugin-sdk.md`)*
- Tutorials. *(2026-12-09: quickstart, agent-loop, tools, multi-agent, plugins, configuration, troubleshooting, FAQ)*
- Benchmark report. *(BENCHMARKS.md §7 release ölçümleri + §7.7 bilinen sınırlar; §8 base-hermes protokol iskeleti — sayılar manuel koşumla gelir)*
- Community launch. *(2026-12-09: RELEASE-NOTES-v1.0, CONTRIBUTING, SECURITY, community şablonları, launch checklist; workspace 1.0.0)*

> Phase 5 kampanya kapanışı: 5 iş akışlı paralel düzen (K/L/M/N/O), merge'li —
> `EKSIKLER-FAZ5.md` panosu. Workspace **1673 test / 0 hata**, clippy
> `-D warnings` + fmt temiz.

Bu takvim feature parity ve güvenlik testlerini atlamadan ilerlemek için bir planlama tahminidir; bütün messaging ve provider entegrasyonlarını tek geliştiricinin bu sürede tamamlaması garanti değildir.

## 16. GitHub repository nasıl görünmeli?

İnsanlar projeyi açtığında ilk 10 saniyede ne olduğunu anlamalı.

> **hermes-rust** — Public · Rust · Open Source
> **A native runtime for autonomous AI agents.**
> High-performance. Modular. Extensible. Built in Rust.
> `Rust` `Tokio` `Multi-Agent` `LLM` `WASM` `MCP`

### README bölümleri

- Why this project?
- Features.
- Architecture.
- Performance benchmarks.
- Installation.
- Quick start.
- Provider integrations.
- Plugin development.
- Roadmap.
- Contributing.
- Security.
- FAQ.

### GitHub'da mutlaka bulunması gerekenler

`README.md`, `ARCHITECTURE.md`, `ROADMAP.md`, `BENCHMARKS.md`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, `SECURITY.md`, `CHANGELOG.md`, `LICENSE` (MIT veya Apache-2.0), `GOVERNANCE.md`.

### GitHub Actions

- Linux, macOS ve Windows CI.
- `cargo fmt --check`.
- `cargo clippy`.
- Unit ve integration tests.
- Dependency audit.
- License checks.
- Release builds.
- Automated benchmarks.

Etiketler: `good first issue`, `help wanted`, `architecture discussion`. Yıldız earned, not promised.

## 17. Viral olabilecek GitHub lansman stratejisi

Sadece Rust kullanıyor olmak projeyi viral yapmaz. İnsanların paylaşacağı şey kanıtlanmış bir sonuç, ilginç bir mimari veya kullanabilecekleri bir üründür.

### Aşama 1 — İlk merak

Henüz tamamlanmamış projeyi dürüstçe tanıt:

> What if we rebuilt an entire autonomous AI agent runtime in native Rust?

Paylaş: mimari diyagram, agent loop demosu, ilk RAM ölçümleri, ilk tool dispatch benchmark'ı.

### Aşama 2 — İlk teknik kanıt

En dikkat çekici demo:

> **One runtime. 100 concurrent agents.**

Demo videosunda göster:

1. 100 agent başlat.
2. Her birine farklı görev ver.
3. Paralel tool execution göster.
4. RAM ve CPU grafiklerini canlı göster.
5. Bir agent'ı iptal et.
6. Kalanların çalışmaya devam ettiğini göster.
7. Sonuçları tek dashboard'da birleştir.

Bu, sadece kod göstermekten çok daha etkileyicidir.

### Aşama 3 — Karşılaştırmalı benchmark

Hermes Python ve Rust sürümünü karşılaştır: aynı makine, aynı model, aynı prompt, aynı tool, aynı concurrency, aynı veri, aynı koşullar. Sonuçlar otomatik üretilir, ham benchmark verileri GitHub'a konur.

### Aşama 4 — Topluluk oluştur

Teknik içerik yayınla: Hacker News, Reddit (r/rust, r/LocalLLaMA, r/AI_Agents), X, Discord, Dev.to. İlk katkı sağlayanlara plugin, provider adapter veya benchmark modülü geliştirme görevleri ver.

### Aşama 5 — Launch materyalleri

- 60 saniyelik demo videosu.
- 3 dakikalık mimari tanıtım.
- Gerçek benchmark raporu.
- Installation guide.
- Docker quick start.
- Plugin geliştirme tutorial'ı.
- Roadmap.

Ek olarak `awesome-hermes-rust` gibi bir topluluk deposu oluşturulabilir.

## 18. İlk günden belirlenecek teknik kararlar

| Karar | Seçim |
| --- | --- |
| Runtime | Tokio |
| Architecture | Modular monolith |
| Communication | Async channels + RPC |
| Plugin isolation | WASM + OS sandbox |
| Local storage | SQLite |
| Distributed storage | PostgreSQL |
| Vector database | Pluggable |
| Provider interface | Trait-based |
| Tool interface | Typed schemas |
| Configuration | TOML + environment |
| Serialization | Serde |
| Observability | OpenTelemetry |
| API | Axum |
| CLI | Clap |
| Testing | Criterion + integration suite |

**Modular monolith ile başla.** İlk günden mikroservis mimarisi kurulmaz. Tek binary ile çalışan ama iç modülleri birbirinden bağımsız bir runtime geliştirilir. Dağıtık execution ihtiyacı kanıtlandığında ayrı servisler çıkar.

## 19. Projeyi gerçekten farklılaştıracak 7 özellik

Standart Hermes özelliklerinin üzerine konacak yenilikler:

1. **Adaptive Runtime Scheduler** — Agent yüküne, task önceliğine, latency ve resource budget'a göre dinamik scheduling.
2. **Hybrid Memory Engine** — Vector + keyword + graph + temporal retrieval tek sistemde.
3. **Dynamic Agent Swarm** — Task'ları parçalayan, agent'ları görevlendiren ve sonuçları birleştiren orkestrasyon.
4. **Universal Plugin Runtime** — Rust, WASM ve remote plugin'leri aynı sistemde çalıştırabilme.
5. **Intelligent Model Router** — Maliyet, kalite, latency ve yeteneklere göre model seçimi.
6. **Execution Replay** — Agent'ın geçmiş task'larını, tool çağrılarını ve sonuçlarını tekrar inceleyebilme.
7. **Self-Improving Skills** — Başarılı görevlerden test edilebilir, versiyonlanabilir ve onaylanabilir skill üretimi.

## 20. Nihai öncelik sıralaması

Her şeyi aynı anda geliştirmeye çalışma. Önce çalışan bir ürün, sonra eksiksiz ekosistem.

| Öncelik | Modül | Önem |
| --- | --- | --- |
| P0 | Core + Runtime | Kritik |
| P0 | Provider adapters | Kritik |
| P0 | Tool engine | Kritik |
| P0 | Persistence + Session | Kritik |
| P0 | Security | Kritik |
| P1 | Memory + Context | Çok yüksek |
| P1 | Skills + Learning | Çok yüksek |
| P1 | Browser + Terminal | Çok yüksek |
| P1 | MCP | Çok yüksek |
| P1 | Multi-agent | Çok yüksek |
| P2 | Gateway + Messaging | Yüksek |
| P2 | Plugin SDK | Yüksek |
| P2 | Voice + ACP | Yüksek |
| P2 | Distributed runtime | İleri aşama |

## 21. Başlamadan önce alınacak 5 stratejik karar

1. **Lisans:** Mevcut Hermes MIT lisansı altında görünüyor. Kod doğrudan port edilirse lisans yükümlülükleri, copyright bildirimleri ve türev çalışma koşulları korunmalı. Tamamen bağımsız yeniden uygulama yapılırsa bile uyumluluk ve marka kullanımı ayrı ele alınmalı.
2. **Test fixture stratejisi:** Mevcut Hermes'in davranışları test fixture ve benchmark senaryolarına dönüştürülmeli. Sadece dokümantasyona bakarak port yapılmamalı.
3. **Bağımlılık saflığı:** Rust çekirdeğinin hiçbir provider'a veya browser backend'ine bağımlı olmasına izin verilmez.
4. **Güvenlik + observability ilk sürümün parçasıdır.**
5. **Performans iddiaları yalnızca tekrar üretilebilir benchmark sonuçlarıyla yayınlanır.**

## 22. İlk 7 gün planı

> **Durum işaretleri (2026-12-07 güncel):** `[x]` = tamamlandı · boş = başlanmadı.
> Tüm paralel işler (`phase0/11` + `phase1/12–20`) main'e merge edildi; workspace entegrasyonu tamamlandı — **336 test yeşil** (Ajan 21 turu; bugün **1202 test**).

### Gün 1 — Hermes feature inventory ✅

- [x] Resmî repo ve mimariyi incele — `base-hermes/` referans klon + analiz
- [x] Özellik listesini çıkar — `docs/01-feature-parity.md` (merge'li)
- [x] Lisans ve marka incelemesi — plan §21'de karara bağlandı

### Gün 2 — Architecture ✅

- [x] Crate mimarisini belirle — `ARCHITECTURE.md` + 34 crate workspace iskeleti
- [x] Core trait'lerini tasarla — `crates/hermes-core/src/{provider,tool,message}.rs` (merge'li)
- [x] ADR belgelerini yaz — `docs/adr/` (0001–0004 merge'li; 0005–0007 `phase0/11-cross-cutting`'te merge bekliyor)

### Gün 3 — Workspace ✅

- [x] Cargo workspace oluştur — 34 crate iskeleti (`crates/`)
- [x] CI pipeline kur — GitHub Actions: fmt/clippy/test, 3 OS (merge'li)
- [x] Formatting ve lint kuralları — `rustfmt.toml` + rust-toolchain (merge'li)

### Gün 4 — Agent core ✅

- [x] Session modeli — `hermes-state` (SessionSnapshot/TurnRecord, core'a bağlı)
- [x] Message modeli — `hermes-core/src/message.rs`
- [x] Agent loop prototipi — `hermes-agent::loop` (portlar, TurnPhase state machine, budget, iptal/interrupt; entegre ve testten geçmiş)

### Gün 5 — Provider ✅

- [x] Provider trait'i — hermes-core/src/provider.rs (merge'li)
- [x] İlk API adapter'ı — `hermes-provider-compatible` (wire, SSE parser, transport, redaction + wiremock testleri)
- [x] Streaming — `sse.rs` elle çözücü + `StreamNormalizer` (chunk-boundary, keepalive, degraded-gateway tespiti)

### Gün 6 — Tool engine ✅

- [x] Tool registry — `hermes-tools` (registry/validator/policy/executor + redaction + audit JSONL)
- [x] JSON schema validation — `validate.rs` şema-lite (tam jsonschema crate geçişi Phase 2 hook'u hazır)
- [x] İlk filesystem tool — `hermes-tool-filesystem` (read/write/edit/list/search + allowlist + e2e test)

### Gün 7 — İlk demo ✅

- [x] CLI çalıştır — `hermes` binary'si canlı (`crates/hermes-runtime/Cargo.toml`'da `[[bin]] name = "hermes"`; `run`/`serve`/`models` alt komutları çalışıyor)
- [x] İlk agent task'ını tamamla — CLI kancaları gerçek agent loop'a bağlı; kanıt: `hermes-runtime/tests/cli.rs` + `tests/integration.rs` e2e koşuları
- [x] İlk benchmark raporunu oluştur — `hermes bench` CLI + 4 criterion bench; `BENCHMARKS.md` gerçek ölçümlerle dolduruldu (p50/p95/p99, PLAN §13 senaryo 1–5 ilk küme; 2026-12-08)

---

## 23. Phase 0 doğrulama notları

> **Durum:** Phase 0 envanter + mimari + ADR hattı tamamlandı. Bu bölüm, PLAN §1/§5 iddialarının `docs/01-feature-parity.md` ile **koddan** doğrulanmış karşılıklarını sabitler ("iddia yok, sayım var").

### Doğrulanmış sayılar (kaynak: `docs/01-feature-parity.md`)

| Alan | Doğrulanmış gerçek | Referans |
| --- | --- | --- |
| Tool'lar | **59 statik kayıt** (36 modül; 14 kanban tool'u dahil) · TOOLSETS'te adı geçen benzersiz tool **62**, tool-search köprüsüyle **≈65** · "70+" yalnız MCP/plugin runtime tool'larıyla tutarlı | `tools/registry.py::_TOOL_MODULES`, `tools/toolsets.py` |
| Toolset'ler | **49 statik giriş** (+2 retired: `hermes-weixin`, `hermes-qqbot`) · konfigüratörde **25** (`CONFIGURABLE_TOOLSETS`) — "≈28" iddiasının kaynağı bu 25'tir | `tools/toolsets.py` L90–244, L650–676 |
| Gateway platformları | **≈25 eşsiz ingress**: 21 adapter dizini (`plugins/platforms/`) + 14 çekirdek menü girişi (`hermes_cli/platforms.py::PLATFORMS`) + 11 plugin-only (a2a, buzz, google_chat, irc, line, ntfy, photon, raft, simplex, sms, teams); çakışanlar tekilleştirilince eşsiz toplam ≈23–25 | `hermes_cli/platforms.py`, `plugins/platforms/` |
| Model sağlayıcıları | **38 `ProviderProfile`** (`plugins/model-providers/`) · **4 transport** (`agent/transports/`): `chat_completions`, `codex` (Responses), `anthropic` (native Messages), `bedrock` | `providers/base.py`, `agent/transports/` |
| Skills | **44 paketli** `SKILL.md` (13 kategori) + **141 opsiyonel** (22 kategori) | `skills/`, `optional-skills/` |
| Plugin katalogu | **2.849 YAML** girişi (40-hex SHA pin'li, insan-merge + CI doğrulamalı) | `plugin-catalog/` |
| Dil desteği | **17 dil** | `locales/` |

### Bilinçli fark notları (PLAN §5 tablosunun doğrulanmış hali)

- **Communication kategorisi Hermes'te bilinçli YOK** — agent-çağrılabilir `send_message` tool'u yoktur (`tools/toolsets.py` yorumu: "there is deliberately no agent-callable send_message tool"); bu bir **güvenlik/ilke kararıdır** ve mesaj teslimi platform adapter'ları üzerinden yürür. Rust tarafında aynı kule basamağı reddedilir: PLAN §5 tablosundaki "Communication | Send, receive, notify" satırı gateway katmanının (§11) kapsamına aittir, core tool değildir.
- **Git ve Data core tool yok** — git işlemleri terminal tool'u + approval detection pattern'leriyle (`git push` tespiti), Data (JSON/CSV/SQL) `execute_code` ile karşılanır; ayrı `hermes-tool-git`/`hermes-tool-data` crate'i Phase 1-2'de planlanmaz (docs/05 §2 eşlemesi: git P3'te ancak sözleşme oturursa).

### Durum

- Phase 0 tasarım dokümanları (PLAN §1-§10'ın kapsamındaki `docs/01`–`docs/10` + ADR'ler) **main'de** yayında.
- **Phase 1 implementasyonu paralel dallarda başladı:** `phase1/12-core`, `phase1/13-agent-skeleton`, `phase1/14-provider-compatible`, `phase1/15-tools-filesystem`, `phase1/16-storage-sqlite`, `phase1/17-context`, `phase1/18-skills`, `phase1/19-scheduler`, `phase1/20-terminal-native`.
- Çapraz sözleşme ADR'leri (0005–0007) ortak tip setini (`hermes-core` dar beli), SQLite handle sahipliğini ve execution semantik kesişimlerini sabitler; §22'nin Gün 1-2 maddeleri bu gerçeklerle işaretlendi.

---

## 23. Faz 2 uygulama kampanyası (2026-12-04)

Phase 0-1 merge'leri tamamlandıktan sonra kalan 22 stub crate, 10 paralel worktree/branch'te uygulandı/uygulanıyor:

| # | Branch | Kapsam (crate'ler) | Durum |
| --- | --- | --- | --- |
| 1 | `phase2/22-memory` | hermes-memory (L1-L3, hibrit retrieval, approval gate) | ✅ Merge'li — 68 test yeşil, clippy temiz |
| 2 | `phase2/23-runtime-planner` | hermes-planner, hermes-runtime, `hermes` CLI (Gün 7 demo) | ✅ Merge'li — workspace testi doğrulandı |
| 3 | `phase2/24-providers` | hermes-providers + anthropic/google/ollama/openrouter | ✅ Merge'li — workspace testi doğrulandı |
| 4 | `phase2/25-tools-extended` | hermes-tool-web / -code / -browser (CDP) | ✅ Merge'li — workspace testi doğrulandı |
| 5 | `phase2/26-mcp-acp` | hermes-mcp, hermes-acp | ✅ Merge'li — 64 test yeşil, clippy temiz |
| 6 | `phase2/27-multiagent` | hermes-multiagent (DAG orkestrasyon) | ✅ Merge'li — 40 test yeşil, clippy temiz |
| 7 | `phase2/28-gateway-voice` | hermes-gateway, hermes-voice | ✅ Merge'li — 102 test yeşil, clippy temiz |
| 8 | `phase2/29-plugins-security` | hermes-security, hermes-plugins | ✅ Merge'li — 95 test yeşil, clippy temiz |
| 9 | `phase2/30-api-cli` | hermes-api (OpenAI-uyumlu Axum) | ✅ Merge'li — workspace testi doğrulandı |
| 10 | `phase2/31-learning-obs-bench` | hermes-learning, hermes-observability + ROADMAP/BENCHMARKS/CHANGELOG/CONTRIBUTING/SECURITY | ✅ Merge'li — 34 test yeşil, clippy/fmt temiz |

**Kampanya sonucu (2026-12-05; güncelleme 2026-12-07):** 10/10 branch merge'li · tam workspace **1202 test / 0 hata** · `clippy --workspace --all-targets -D warnings` temiz · `cargo fmt --all` uygulandı (2026-12-07'deki fmt ihlali düzeltildi — CI yeşil) · main GitHub'a pushlandı. **Phase 2 tamamlandı.**

**Entegrasyon kuralları:**
- Her branch yalnız kendi crate'lerine dokunur; root Cargo.toml'a dokunulmaz (crate-local pin konvansiyonu).
- Her agent offline test yazar (`cargo test -p <crate>` yeşil + `clippy -D warnings` temiz zorunlu).
- Merge sırası ve tam workspace testi/fmt/clippy entegratör (bu repo sahibi) tarafından yapılır.
- Yerel Windows test zinciri: `scripts/dev-env.ps1` (GNU toolchain + portable MinGW; MSVC link.exe'siz makineler).

---

## Son karar

Bu proje şu hedefle yayınlanır:

> **"A complete, high-performance, Rust-native runtime for autonomous AI agents — with a modular ecosystem, universal adapters, persistent memory and multi-agent execution."**

En önemli lansman mesajı Rust olmak değil, şu üç iddianın kanıtlamasıdır:

1. Aynı agent yetenekleriyle **daha düşük kaynak tüketimi**.
2. Aynı donanımda **daha yüksek eşzamanlı execution kapasitesi**.
3. Geliştiricilerin kendi provider, tool ve plugin'lerini **kolayca ekleyebildiği açık ekosistem**.

Bunlar gerçekleşirse yalnızca Hermes kullanıcılarının değil, Rust, AI agent ve local LLM topluluklarının da ilgisini çekebilecek bir proje olur.

### Bir sonraki adım

Önce bu plan gerçek bir teknik tasarım belgesine dönüştürülecek: crate bağımlılık grafiği, bütün trait/interface tanımları, veri modelleri, provider sözleşmeleri ve benchmark protokolü netleştirilecek. Kodlamaya bundan sonra başlanacak.
