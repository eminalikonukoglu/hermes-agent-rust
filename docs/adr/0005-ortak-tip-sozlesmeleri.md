# ADR 0005 — Ortak tip sözleşmeleri: v0 çekirdek tipleri `hermes-core`'da yaşar

**Durum:** Kabul edildi · **Tarih:** 2026-12-04 · **Kaynak:** docs/03 §13 (soru 1, 9), docs/04 §13, docs/05 §13, docs/07 §14, docs/09 §16, ARCHITECTURE.md §6.2, §9 · **Ajan:** #1 (çapraz sözleşme)

## Bağlam

Phase 0 tasarım sprinti paralel yürüdü ve dört tasarım dokümanı çakışan tip istekleri üretti:

- **Ajan 3 ↔ 4 (`CompletionRequest`/`ToolSpec` kruvası):** docs/03 agent taraflı `LlmRequest`/`LlmResponse` + `hermes-core`'da `Message`/`ToolCallRequest`/`Usage` bekler; docs/04 provider taraflı borrowed `CompletionRequest<'a>`/`CompletionResponse` + `hermes-providers::types` içinde `Message`/`ContentPart`/`ToolSpec`/`StreamEvent`/`FinishReason` tanımlar. Aynı kavram iki isim, iki alan seti ve iki crate'te yaşıyor; her iki doküman da "ortak ADR" beklediğini açıkça yazıyor (docs/03 son satırı, docs/04 son satırı).
- **Ajan 4 ↔ 7 (`CachePlan`):** docs/04 §9 `CachePlan`'ı `hermes-providers`'ta üretir; docs/07 §4.3 aynı kavramı `hermes-context::CacheMarkerPlan` olarak üretir ve provider'ın yalnızca *renderer* olmasını ister. Sahiplik ihtilafı.
- **Ajan 5'in taban ihtiyacı:** `hermes-tools`, registry dışındaki tüketicilerin (runtime kompozisyonu, plugin host) konuşacağı minimal `ToolDefinition`/`ToolOutput`/bağlam sözleşmesini bekler; kendi zengin tipleri (toolset, kategori, availability, policy bağlamı) ayrıdır.
- **Dar bel ekleme barı** (ARCHITECTURE.md §6.2): core'a giren her tipin en az iki bağımsız tüketicisi olmalı. Phase 1 paralel dalları (`phase1/12-core`, `13-agent-skeleton`, `14-provider-compatible`, `15-tools-filesystem`) ortak tip seti olmadan derlenemez; karar gecikmesi tüm hatları bloklar.

## Karar

**Aşağıdaki v0 sözleşmesi `hermes-core`'da yaşar** — çekirdek tip seti ve iki ana trait. Bu, ARCHITECTURE.md §2'deki "dar bel" konumuna birebir uyar: core yalnızca tip + trait tanımlar, hiçbir somut provider/tool/DB bağımlılığı taşımaz (yeni bağımlılıklar yalnız `uuid`, `serde_json`, `async-trait`, `tokio-util`, `anyhow` gibi temel crate'lerdir).

```rust
// --- Konuşma tipleri ---
pub struct MessageId(pub uuid::Uuid);
pub enum Role { System, User, Assistant, Tool }

pub enum ContentBlock {
    Text { text: String },
    Image { media_type: String, data: String }, // base64 gövde; provider adapter çevirir
}

pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: serde_json::Value,
}

pub struct Message {
    pub id: MessageId,
    pub role: Role,
    pub content: Vec<ContentBlock>,
    pub tool_calls: Vec<ToolCall>,
    pub tool_call_id: Option<String>, // Role::Tool satırlarında hangi çağrının sonucu olduğu
}

pub struct ToolSpec { // modele gönderilen wire yüzeyi (PLAN §5 "Tool interface: Typed schemas")
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value, // JSON Schema 2020-12
}

pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,  // §7 prompt-cache ekonomisinin zorunlu kırılımı
    pub cache_write_tokens: u64,
}

pub enum StopReason { EndTurn, ToolUse, MaxTokens, Refusal, Other(String) }

// --- Tamamlama sözleşmesi ---
pub struct CompletionRequest {
    pub model: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    pub stream: bool,
    /// Türleşmiş uzantı noktası (v0): CachePlan, trace, structured-output, provider_data
    /// burada iyi bilinen anahtarlarla taşınır; sıklığı kanıtlanan alan v1'de tip alanına terfi eder.
    pub metadata: serde_json::Value,
}

pub struct CompletionResponse {
    pub message: Message,
    pub usage: Usage,
    pub stop_reason: StopReason,
    pub model: String, // sunucudan dönen gerçek model id (alias doğrulaması)
}

pub enum StreamEvent {
    MessageStart { model: String },
    TextDelta { delta: String },
    ToolCallDelta { index: usize, id: Option<String>, name: Option<String>, arguments_delta: String },
    MessageEnd { usage: Option<Usage>, stop_reason: Option<StopReason> },
    Error { message: String },
}

pub struct ProviderCapabilities {
    pub tool_calling: bool,
    pub streaming: bool,
    pub vision: bool,
    pub prompt_cache: bool,
    pub max_context_tokens: Option<u64>,
}

/// Trait `hermes-core`'da yaşar (ADR 0003'ün kararının imza düzeyinde sabitlenmesi).
/// Somut impl'ler `hermes-provider-*`; retry/fallback/sağlık `hermes-providers`'ta.
#[async_trait]
pub trait ModelProvider: Send + Sync {
    async fn complete(&self, request: CompletionRequest) -> anyhow::Result<CompletionResponse>;
    async fn stream(&self, request: CompletionRequest)
        -> anyhow::Result<tokio::sync::mpsc::Receiver<StreamEvent>>;
    fn capabilities(&self) -> ProviderCapabilities;
}

// --- Tool sözleşmesi ---
pub enum RiskClass { ReadOnly, Low, Medium, High, Critical }

pub struct ToolDefinition { // registry DIŞI tüketicilere verilen taban profil
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
    pub risk_class: RiskClass,
    pub read_only: bool,
    pub timeout: Duration,
    pub max_result_chars: usize,
}

/// Kasıtlı MINIMAL çağrı bağlamı: iptal + tenant + deadline.
/// Zengin bağlam (izinler, allowlist, egress, bütçe, onay, redaksiyon, audit) `hermes-tools`'ta kalır.
pub struct ToolExecContext {
    pub tenant_id: String,
    pub cancel: tokio_util::sync::CancellationToken,
    pub deadline: Option<Instant>,
}

pub enum ToolOutput {
    Inline { text: String, value: Option<serde_json::Value> },
    Truncated { text: String, omitted_bytes: u64 },
    Rejected { reason: String },
}

#[async_trait]
pub trait Tool: Send + Sync {
    fn definition(&self) -> ToolDefinition;
    async fn execute(&self, input: serde_json::Value, ctx: ToolExecContext) -> anyhow::Result<ToolOutput>;
}
```

### Ek kararlar

1. **`CachePlan` `hermes-context`'te üretilir** (mesaj-index kırılım noktaları + `stability_key`; docs/07 §4.3'ün sahiplik önerisi kazanır). Provider crate'i marker'ı *render eder* (Anthropic `cache_control`, OpenAI otomatik/`prompt_cache_key`, OpenRouter `session_id`). v0'da `CachePlan`, `CompletionRequest.metadata` içinde sabit anahtarla taşınır; kullanım sıklığı kanıtlanınca v1'de ayrı tip alanına terfi eder. Provider cache önekini asla kendi başına değiştirmez.
2. **`ToolExecContext` minimal kalır** (tenant + cancel + deadline). `hermes-tools::ToolContext` (izin seti, fs allowlist, egress, bütçe, approval sink, redactor, audit — docs/05 §3.4) core sözleşmesini sarmalar ve `Tool::execute`'a girmeden önce kendini minimal bağlama projekte eder. Böylece core, güvenlik/audit tiplerine bağımlı olmaz.
3. **Hata modeli:** trait sınırında `anyhow::Result` (obje-güvenli tek hata tipi — plugin/adapter sınırlarında hata-tipi patlamasını önler); crate *içi* hatalar `thiserror` enum'udur ve `From` ile anyhow'a yayınlanır, hata zinciri korunur. ARCHITECTURE.md §7.1'deki "kütüphane public API'sinde somut hata tipi" kuralı crate'in kendi yüzeyi için geçerli kalmaya devam eder; tek istisna core trait sınırlarıdır.
4. **İsim standardı core'un adlarıdır:** `CompletionRequest/Response`, `StreamEvent`, `StopReason`, `ProviderCapabilities`, `ToolSpec`, `Usage`. docs/03'ün `LlmRequest`/`LlmResponse`'u bu tiplere çevrilir; agent'ın `ModelGateway` portu ve `TurnCtx` `hermes-agent`'ta kalır (port = agent'ın kendi yüzü, veri tipleri = core). docs/04'ün borrowed `CompletionRequest<'a>` v0'da reddedildi: dyn-compatible trait sınırında lifetime taşıma plugin ABI'sini karmaşıklaştırır (docs/04 açık soru 8 zaten bu riski raporluyordu); owned tipler + `metadata` uzantı alanı seçildi.
5. **Dar bel disiplini:** core trait'ine `models()`, `metadata()`, `refresh_credentials()` girmedi (tek tüketici alanları). Model kataloğu, profil metadata'sı, credential yenileme `hermes-providers` yüzeyinde kalır (docs/04 §3'ün kalanı). Aynı gerekçeyle `Role` v0'da dört temel roldür; provider-özik rol/genişletme eşlemeleri adapter normalizasyonundadır.
6. **Akış taşıyıcısı `mpsc::Receiver<StreamEvent>`:** bounded kanal ADR 0002'nin backpressure kuralına uyar; `Pin<Box<dyn Stream>>` reddinin gerekçesi core'a `futures-core` bağımlılığı sokmamasıdır. Stall watchdog ve reasoningen ayrı akışı provider adapter + agent katmanlarının işidir; core StreamEvent kasıtlı olarak dardır.

### Eski taslak tiplerin ev sahibi eşlemesi

| Eski taslak (doküman) | v0 çekirdek kararı |
| --- | --- |
| docs/04 `CompletionRequest<'a>`, `Message`, `ContentPart`, `StreamEvent`, `FinishReason`, `Usage` (providers::types) | `hermes-core` sürümleri geçerli; providers::types yalnız re-export + profil/quirk tipleri |
| docs/03 `LlmRequest`/`LlmResponse` | `CompletionRequest`/`CompletionResponse` + agent tarafı `TurnCtx` sarıcısı |
| docs/03 `ToolCallRequest` (call_index, idempotency_key, Bytes args) | core `ToolCall` = mesaj-embedded kanonik hali; call_index/idempotency/raw-argüman akışı `hermes-agent`/`hermes-tools` iç tiplerinde kalır |
| docs/04 `ToolSpec.parameters` | `ToolSpec.input_schema` (docs/05 ile aynı ad) |
| docs/04 `CachePlan` (providers'ta) | `hermes-context::CachePlan`; provider yalnız renderer |
| docs/07 `CacheMarkerPlan` | `CachePlan` ile birleşti (breakpoint + ttl kademesi alanları) |
| docs/05 `ToolDefinition` (toolset, kategori, availability) | zengin tanım `hermes-tools`'ta; core `ToolDefinition` taban profil, projeksiyon `From` ile |
| docs/05 `ToolOutput{state: OutputState}` | core 3 varyant (Inline/Truncated/Rejected); `Persisted` (spill) executor iç ayrıntısıdır, Inline metnin içine preview+path olarak normalize edilir |

## Sonuçlar

- **Pozitif:** `phase1/12-core` dalı tip setini üretip diğer paralel dalları besler; agent/provider/tool crate'leri artık birbirinin taslak tipini import etmek yerine tek sözleşmeye derlenir. `hermes-testing` sahteleri (`FakeProvider`, `FakeTool`) tek tip üzerinden tüm üst katman testlerine yeter.
- **Pozitif:** Prompt-cache ekonomisinin zorunlu kırılımı (`cache_read/write_tokens`) ve risk sınıfı v0'da tiplidir; "sonradan eklenen opsiyonel alan" tuzağı baştan elenir.
- **Negatif:** v0 kasıtlı dardır: reasoning taşıyıcısı, çok-parçalı içerik çeşitliliği, tool-choice, structured-output gibi docs/04 zenginlikleri v0'da `metadata`'ya sığınır ve v1 terfisi ayrı karar ister — her terfi, dar bel ekleme barından (≥2 bağımsız tüketici) geçmek zorundadır.
- **Negatif:** `anyhow` trait sınırında, kütüphane API'lerinde somut tip kuralının istisnasıdır; istisnanın büyümesine izin verilmez (yalnız core trait'leri).
- **Açık:** `metadata` anahtar konvansiyonlarının kayıt defteri (`cache`, `trace`, `structured_output`, …) Phase 1'de `hermes-core` dokümantasyonunda tutulur; anahtar çakışması CI kontrolü konusudur. `Role::Developer` tarzı genişlemeler yalnız gerçek bir tüketici kanıtlanınca değerlendirilir.

## v0 Sapma Notu (2026-12-07)

Bu ADR'nin yukarıdaki v0 tip taslağı ile `phase1/12-core`'da üretilip bugün main'de yaşayan gerçek kod arasında aşağıdaki **bilinçli** farklar vardır. Üst metin ve kod bloğu karar geçmişi olarak aynen korunmuştur; aşağıdaki tablo kodun gerçeğini belgeler (impl, dar bel ilkesiyle uyumlu olarak bilinçli sadeleşme yapmıştır):

| Tip | ADR taslağı | Gerçek kod (v0) | Fark ve gerekçe |
| --- | --- | --- | --- |
| `StopReason` | `EndTurn, ToolUse, MaxTokens, Refusal, Other(String)` | `crates/hermes-core/src/provider.rs` (61-71): `Stop` (`#[default]`), `ToolCalls`, `Length`, `ContentFilter` — 4 varyant, `Other(String)` taşıyıcısı yok; `#[serde(rename_all = "snake_case")]` | Adapter'ların gerçekten normalleştirdiği OpenAI/Anthropic `finish_reason` kümesiyle birebir dört sebep seçildi: `MaxTokens` → `Length`, `Refusal` → `ContentFilter` altına indi. Pratikte `Other(String)` ihtiyacı çıkmadı; serbest metin taşıyıcısı bilinçli olarak kaldırıldı. |
| `ToolOutput` | `Inline { text, value }`, `Truncated { text, omitted_bytes }`, `Rejected { reason }` | `crates/hermes-core/src/tool.rs` (216-225): `Ok(serde_json::Value)`, `Err(String)`, `Skipped(String)`, `Denied(String)` | Sonuç-şekli odaklı sınıflandırma (inline/truncated/rejected), ADR 0007'nin execution semantiğiyle hizalı sonuç-durumu odaklı sözleşmeye evrildi: çalışıp başarısız (`Err`), hiç çalışmadı (`Skipped`), politika/onay reddi (`Denied`). Kesme (truncation) ve metin+JSON çift taşıma, ADR'nin `Persisted` notuyla aynı mantıkla executor katmanının iç ayrıntısı oldu. |
| `MessageId` / `Message.id` | `pub struct MessageId(pub uuid::Uuid)`; `Message.id` zorunlu alan | `crates/hermes-core/src/ids.rs` (13): tuple şekli ADR ile aynı (`pub struct MessageId(pub Uuid)`), üstelik `#[serde(transparent)]`, `Copy`, `Display`, `From<Uuid>` dönüşümleri ve `MessageId::new()` kazandı; `Message.id` ise `Option<MessageId>` (`#[serde(default, skip_serializing_if)]` — `crates/hermes-core/src/message.rs`) | Kimlik tipleri `message.rs` yerine ortak `ids.rs` modülünde yaşar. Asıl sapma opsiyonelliktir: id'siz saklanmış/içeride üretilmiş iletilerin serde ile yüklenmesi gerektiğinden `Message.id` zorunlu alandan `Option`'a indirildi; zorunlu alan saklanan transkript uyumluluğunu kırardı. |

Diğer imza düzeyi rafinasyonlar (borrowed `&CompletionRequest`, `mpsc::Receiver<StreamEvent>` yerine `EventStream` = `Pin<Box<dyn Stream>>`, genişletilmiş `ProviderCapabilities` bayrak seti) ADR 0003'ün "trait'in tam imzaları provider tasarım dokümanının işidir" maddesi kapsamında koda yansımıştır; bu notun kapsamı dışındadır. Yukarıdakilerin hiçbiri dar bel kararını değiştirmez; hepsi "kasıtlı v0 darlığı"nın uygulama tarafındaki devamıdır ve v1 terfileri yine ≥2 bağımsız tüketici barından geçmek zorundadır.
