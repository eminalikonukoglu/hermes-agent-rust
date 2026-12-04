# HERMES RUST — §4 Provider Engine: LLM Adapter Ekosistemi (Teknik Tasarım)

> **Ajan:** #4 (Phase 0 paralel tasarım sprinti)
> **Tarih:** 2026-12-04
> **Referans:** `PLAN.md` §2, §3, §4, §7, §14, §18 · Referans kod tabanı: `base-hermes/` (salt-okunur)
> **Durum:** Tasarım önerisi — uygulama Phase 1'de başlar

---

## 1. Amaç ve kapsam

Provider Engine, agent loop ile LLM uçları arasındaki tüm katmandır: transport (wire format),
auth, streaming, model kataloğu, yetenek bildirimi, token muhasebesi, routing/fallback, sağlık
takibi ve secret yönetimi. Planın "Pluggable provider ecosystem" ve "Provider adapters = P0,
kritik" taahhüdünün karşılığıdır.

**Bu belgenin kapsamı:**

- `hermes-providers` core abstraction crate'i ve 6 P0 provider crate'inin bağımlılık düzeni.
- `ModelProvider` trait'i ve tamamlayıcı veri tipleri (derlenebilir Rust imzaları).
- Provider Router: stratejiler, skor fonksiyonu, fallback semantiği, YAML config şeması.
- Health scoring ve circuit breaker entegrasyonu.
- Streaming normalizasyonu (SSE), tool calling/multimodal yetenek bildirimi.
- Secret yönetimi, prompt caching etkileşimi (§7 ile).
- base-hermes `ProviderProfile` konseptinin parity haritası.
- Test stratejisi ve faz haritası.

**Kapsam dışı:** Agent loop'un kendisi (§3 belgesi, Ajan #1), tool execution (§5), context
compresyonu (§7). Bağımlılık yönü: `hermes-agent → hermes-providers`; `hermes-providers`
agent, tool, memory, browser **ve hiçbir somut provider'a** bağımlı değildir (PLAN §21.3
"bağımlılık saflığı").

### 1.1 Provider tablosu (17 provider, PLAN §4 aynen)

| # | Provider | Öncelik | Wire | Crate | Not |
|---|----------|---------|------|-------|-----|
| 1 | OpenAI | **P0** | `ChatCompletions` + `Responses` | `hermes-provider-openai` | Referans implementasyon; `prompt_cache_key` |
| 2 | Anthropic | **P0** | `AnthropicMessages` | `hermes-provider-anthropic` | `x-api-key` header, `cache_control` marker'ları, thinking replay |
| 3 | Google Gemini | **P0** | `OpenAiCompat` (v1beta/openai) | `hermes-provider-google` | OpenAI-uyumlu endpoint ile başla; native `generateContent` P2 |
| 4 | OpenRouter | **P0** | `OpenAiCompat` | `hermes-provider-openrouter` | Aggregator; `session_id` sticky routing, provider prefs, katalog klevanları |
| 5 | Ollama | **P0** | `OpenAiCompat` | `hermes-provider-ollama` | Yerel; `num_ctx`, `think`, timeout otomatik yükseltme |
| 6 | OpenAI-compatible | **P0** | `OpenAiCompat` | `hermes-provider-compatible` | Konfigürasyondan türeyen jenerik adapter; P1 listesinin çoğunu budur |
| 7 | xAI | P1 | `OpenAiCompat` | compatible profil | Grok cache scope (`x-grok-conv-id`) quirk'i |
| 8 | DeepSeek | P1 | `OpenAiCompat` | compatible profil | Reasoning content taşıyıcı farkı |
| 9 | Mistral | P1 | `OpenAiCompat` | compatible profil | Katı `extra_body` reddi |
| 10 | Groq | P1 | `OpenAiCompat` | compatible profil | `reasoning_effort` yalnızca `none`/`default` (base-hermes #75089) |
| 11 | Together AI | P1 | `OpenAiCompat` | compatible profil | — |
| 12 | Fireworks | P1 | `OpenAiCompat` | compatible profil | Katalog id biçimi (`accounts/fireworks/models/…`) |
| 13 | Cerebras | P1 | `OpenAiCompat` | compatible profil | — |
| 14 | AWS Bedrock | P2 | `BedrockConverse` | `hermes-provider-bedrock` | SigV4 imzası; ayrı transport |
| 15 | Azure OpenAI | P2 | `OpenAiCompat` | compatible profil | Entra ID token, deployment-id URL'leri |
| 16 | Vertex AI | P2 | `GeminiNative`/`OpenAiCompat` | `hermes-provider-google` altında | GCP OAuth, proje/region parametreleri |
| 17 | Hugging Face | P2 | `OpenAiCompat` | compatible profil | Router endpoint (`router.huggingface.co/v1`) |

**Kritik gözlem:** 17 provider'ın 14'ü OpenAI-uyumlu HTTP konuşur. Bu yüzden
`hermes-provider-compatible` tek gerçek transport, diğerleri profil + quirk; yalnızca Anthropic
(native Messages), Bedrock (Converse + SigV4) ve Google (P2'de native) ayrı wire taşır. P1
kampanyasının maliyeti "yeni transport" değil "yeni `ProviderProfile` sabiti + contract test
fixture" seviyesindedir.

---

## 2. Crate yapısı ve bağımlılık düzeni

```text
crates/
├── hermes-providers/            # core abstraction — BAĞIMSIZLIK KURALI
│   ├── src/
│   │   ├── lib.rs               # facade: pub use types, trait, router, registry
│   │   ├── types.rs             # Message, ContentPart, ToolSpec, CompletionRequest/Response…
│   │   ├── stream.rs            # ModelStream, StreamEvent, SSE parser
│   │   ├── capability.rs        # ProviderCapabilities, ModelInfo, ModelCatalog
│   │   ├── usage.rs             # Usage, TokenAccounting, PricingTable
│   │   ├── error.rs             # ProviderError, FailoverReason, ClassifiedError
│   │   ├── profile.rs           # ProviderProfile (declaratif veri) + ProviderQuirks
│   │   ├── registry.rs          # ProviderRegistry (profile → factory)
│   │   ├── router/              # ProviderRouter + stratejiler
│   │   ├── health/              # HealthTracker, sliding window, CircuitBreaker
│   │   ├── secret.rs            # SecretSource, SecretResolver, redaction
│   │   ├── cache.rs             # CacheDirective, cache breakpoint tipleri
│   │   └── aux.rs               # AuxiliaryTask, AuxiliaryRouter (parite)
│   └── Cargo.toml               # tokio, reqwest, eventsource-stream, serde, thiserror, tracing
├── hermes-provider-openai/      # → hermes-providers
├── hermes-provider-anthropic/   # → hermes-providers
├── hermes-provider-google/      # → hermes-providers
├── hermes-provider-openrouter/  # → hermes-providers (+ openai ayarlarını paylaşabilir)
├── hermes-provider-ollama/      # → hermes-providers
├── hermes-provider-compatible/  # → hermes-providers (genel OpenAI-uyumlu adapter)
└── hermes-provider-bedrock/     # (P2) → hermes-providers
```

**Bağımlılık kuralları:**

1. `hermes-providers` hiçbir `hermes-provider-*` crate'ini bilmez; tersini bilir.
2. Provider crate'leri birbirine bağımlı olmaz. Ortak wire davranışı (OpenAI-uyumlu HTTP
   döngüsü, SSE ayrıştırma, retry iskeleti) `hermes-providers::wire` altında yaşar;
   `hermes-provider-compatible` onun ince bir parametrelendirmesidir, openai/openrouter/ollama
   crate'leri de aynı çekirdeği kullanır.
3. `hermes-core`/`hermes-agent`, provider trait'lerine ve tiplerine karşı kodlanır; somut
   adapter'lar yalnızca binary crate'lerde (`hermes-runtime`, CLI) ve feature flag'lerle
   bağlanır: `default = ["provider-openai", "provider-anthropic", …]`.
4. Registry kaydı **açık** olur (statik kayıt yerine): binary, kullandığı adapter'ları
   `registry.register_factory("openai", openai::factory)` şeklinde kaydeder. Plugin provider
   (Phase 3, WASM/dinamik) aynı `ProviderFactory` arayüzünü uygular.

**Paylaşılan HTTP istemcisi:** Tüm adapter'lar tek `reqwest::Client` havuzunu paylaşır
(connection pooling, PLAN §13 optimizasyon sırası #4). Klient yapımı
`hermes-providers::wire::build_client(profile, timeouts)` üzerinden standarttır: User-Agent
`hermes-rust/<version>` sabitlenir (base-hermes'te WAF'ların varsayılan UA'yı 403'lediği
gözlemlendi — `LazyHeaders`'/`_profile_user_agent` parity), rustls TLS, proxy desteği
konfigürasyondan.

---

## 3. ModelProvider trait'i ve temel tipler

PLAN §4'teki imza korunur ve iki eksik doldurulur: (a) sağlayıcı üstü **metadata** (pricing,
context window, rate limit, latency sınıfı), (b) **gözlemlenebilirlik ve iptal** (trace id,
cancellation). Trait dyn-compatible kalır (`async_trait`), böylece router `Arc<dyn ModelProvider>`
havlusu çalışır.

```rust
use std::sync::Arc;
use async_trait::async_trait;
use hermes_core::{CancellationToken, TraceContext};

/// Bir LLM sağlayıcısına karşı tam bir konuşma yüzeyi.
///
/// Uygulayıcılar (adapter crate'leri) yalnızca wire dönüşümü + HTTP yapar;
/// retry, fallback, health ölçümü ve secret çözümü Router/Registry katmanındadır
/// (base-hermes ayrımı: "transport owns the data path, NOT retries").
#[async_trait]
pub trait ModelProvider: Send + Sync {
    /// Provider'ın registry'deki kimliği (örn. "anthropic").
    fn id(&self) -> &str;

    /// Bu adapter'ın konuştuğu wire protokolü.
    fn wire(&self) -> WireApi;

    /// Tek seferlik tamamlama. Streaming istenmiyorsa bile yanıt `Usage` taşır.
    async fn complete(
        &self,
        request: &CompletionRequest<'_>,
    ) -> Result<CompletionResponse, ProviderError>;

    /// Akışkan tamamlama. Dönen stream zaten normalize edilmiştir:
    /// her olay provider-ag nostiktir (bkz. §6).
    async fn stream(
        &self,
        request: &CompletionRequest<'_>,
    ) -> Result<ModelStream, ProviderError>;

    /// Canlı model kataloğu. Başarısızsa ProfileCatalog.fallback_models'a düşülür
    /// (base-hermes `fetch_models -> None -> _PROVIDER_MODELS` parity).
    /// Uygulayıcı kısa TTL'li önbellekleme yapabilir; çağıran CachePolicy'e uyar.
    async fn models(&self) -> Result<Vec<ModelInfo>, ProviderError>;

    /// Statik yetenek bildirimi (hot path, I/O yok). Model-bazlı ince ayar
    /// `ModelInfo.capabilities` ile gelir ve bunu ezer.
    fn capabilities(&self) -> &ProviderCapabilities;

    /// Profil metadata'sı: pricing, bağlam penceresi, rate limit ipuçları, latency sınıfı.
    fn metadata(&self) -> &ProviderMetadata;

    /// (Opsiyonel) Sağlayıcıya özel araç çağrısı olmayan yardımlar; örn. Bedrock SigV4
    /// yenilemesi, Anthropic OAuth refresh. Varsayılan: None.
    async fn refresh_credentials(&self) -> Result<(), ProviderError> { Err(ProviderError::unsupported()) }
}
```

### 3.1 Wire seçimi

```rust
/// Provider'ın konuştuğu protokol. base-hermes `api_mode` enum karşılığı.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireApi {
    /// OpenAI Chat Completions (`/chat/completions`). Uyumlu herkes için ortak.
    ChatCompletions,
    /// OpenAI Responses API (Codex ailesi). Reasoning item replay davranışı farklıdır.
    Responses,
    /// Anthropic Messages (`/v1/messages`), `x-api-key` + `anthropic-version`.
    AnthropicMessages,
    /// AWS Bedrock Converse (P2).
    BedrockConverse,
    /// Google `generateContent` (P2; P0'da Gemini OpenAiCompat üzerinden).
    GeminiGenerateContent,
}
```

### 3.2 İstek/yanıt tipleri

Canonical mesaj modeli base-hermes'i izler: tel biçim **OpenAI formatı**dır
(`{"role": "system|user|assistant|tool"}`), Anthropic/Gemini adapter'ları buna çevirir.
`provider_data` fikri (transports/types.py) korunur: protokole özel durum ortak tipti
genişletmeden `extensions` alanında taşınır.

```rust
/// Canonical rol. Telde OpenAI sözcük dağılımı; adapter'lar çevirir.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role { System, Developer, User, Assistant, Tool }

/// Çok parçalı içerik. Görsel/ses parçaları yalnızca capability izin veriyorsa üretilir.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentPart {
    Text { text: String },
    Image { media_type: ImageMediaType, data: ImageData },   // base64 veya URL
    Audio { media_type: String, data: ImageData },
    /// Provider-ag genişleme (örn. Gemini thought_signature replayı).
    Extension { vendor: String, payload: serde_json::Value },
}

/// Tek mesaj. `cache_breakpoints` §9'da açıklanır.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    /// Tool sonuçları için çağrı kimliği; diğer rollerde None.
    pub tool_call_id: Option<String>,
    pub name: Option<String>,
    pub parts: Vec<ContentPart>,
    /// Assistant mesajının ürettiği tool çağrıları (argümanlar JSON metni).
    pub tool_calls: Option<Vec<ToolCallRequest>>,
    /// Reasoning taşıyıcısı (Anthropic thinking, OpenAI reasoning content, opaque blob'lar).
    pub reasoning: Option<ReasoningCarrier>,
    /// Bu mesaja iliştirilmiş önbellek kırılım noktaları (§9). Boş = yok.
    pub cache_control: Vec<CacheControl>,
    pub extensions: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallRequest {
    /// Protokolün kanonik id'si (`tool_call_id`/`tool_use_id`). Eksikse agent deterministik id üretir.
    pub id: Option<String>,
    pub name: String,
    /// JSON metni olarak argümanlar (base-hermes ToolCall.arguments parity).
    pub arguments: String,
    /// Codex call_id/response_item_id, Gemini thought_signature gibi protokol durumu.
    pub provider_data: Option<serde_json::Value>,
}

/// Tool şeması: JSON Schema uyumluluğu (PLAN §5).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// JSON Schema (2020-12). Boş object = parametresiz.
    pub parameters: serde_json::Value,
}

/// Reasoning yapılandırması. `Effort::Max` uyumsuzsa adapter clamp eder,
/// `ProviderError::reasoning_configuration` ile raporlar (§4.3).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReasoningConfig {
    pub enabled: bool,
    pub effort: ReasoningEffort, // Minimal | Low | Medium | High | Max
}

/// Sıcaklık üçlüsü: base-hermes `fixed_temperature` + `OMIT_TEMPERATURE` sentinel parity.
/// `Omit`, alanı tele hiç koymamaktır (Kimi sunucu tarafı yönetir); `None` değildir.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TemperatureSetting { Omit, Value(f32) }

/// Yapılandırılmış çıktı tercihi. `strict` yalnızca destekleyenlerde gönderilir.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StructuredOutput {
    pub schema: serde_json::Value,
    pub name: String,
    pub strict: bool,
}

/// Bir tamamlama çağrısının tüm girdisi. `'a` borçlanmaları kopyalamayı önler
/// (PLAN §3 "zero-copy gerçek darboğazlarda" ilkesi).
#[derive(Debug, Clone)]
pub struct CompletionRequest<'a> {
    pub model: Cow<'a, str>,
    pub messages: Cow<'a, [Message]>,
    pub tools: Cow<'a, [ToolSpec]>,
    pub tool_choice: Option<ToolChoice>,
    pub temperature: Option<TemperatureSetting>,
    pub max_output_tokens: Option<u32>,
    pub reasoning: Option<ReasoningConfig>,
    pub structured_output: Option<StructuredOutput>,
    /// Prompt cache yönergesi (§9): kırılım noktası listesi + rota düzeyinde anahtar.
    pub cache: CachePlan,
    /// Paralel tool çağrılarına izin mi? Varsayılan true; desteklemeyenlerde yok sayılır.
    pub parallel_tool_calls: bool,
    /// İsteğe bağlı izleme/ilişkilendirme: trace id, session, turn.
    pub trace: TraceContext,
    /// İptal: token düşürüldüğünde HTTP isteği abort edilir (PLAN §3 cancellation).
    pub cancel: CancellationToken,
    /// Bütçe kalanı; adapter kaba bir üst sınır olarak max_output_tokens'a yansıtabilir.
    pub token_budget: Option<u32>,
    pub deadline: Option<std::time::Duration>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ToolChoice { Auto, None, Required, Specific { name: String } }

/// Tamamlama yanıtı — base-hermes `NormalizedResponse` parity.
#[derive(Debug, Clone)]
pub struct CompletionResponse {
    /// Metin içerik; tool-call turunda boş olabilir.
    pub content: Option<String>,
    pub tool_calls: Option<Vec<ToolCallRequest>>,
    pub finish_reason: FinishReason,
    pub reasoning: Option<ReasoningCarrier>,
    pub usage: Usage,
    /// Anthropic reasoning_details, Codex reasoning item'ları gibi protokol durumu.
    pub provider_data: serde_json::Value,
    /// İsteğin gerçekten konuşulduğu rota (fallback sonrası teşhis için).
    pub route: RouteKey,
    /// Sunucudan gelen gerçek model id (alias çözümü doğrulaması).
    pub model: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason { Stop, ToolCalls, Length, ContentFilter, /* stop_reason haritalaması */ }
```

### 3.3 Usage ve token muhasebesi

```rust
/// Token kullanımı. Önbellek ayrımı zorunludur: §7 prompt caching maliyet matematiği
/// ve health/pahalı route kararları buna dayanır.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct Usage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub reasoning_tokens: u64,
    /// Cache'ten okunan prompt tokenları (indirimli fiyat).
    pub cache_read_tokens: u64,
    /// Cache'e yazılan prompt tokenları (primli fiyat, Anthropic 5m/1h kademeleri).
    pub cache_write_tokens: u64,
    pub total_tokens: u64,
}

impl Usage {
    /// Faturalanabilir maliyet tahmini. `PricingTable` model başına giriş/çıkış/cache
    /// oranlarını tutar (bkz. ModelInfo.pricing). Dönüş tipi tahmindir ("estimate"),
    /// fatura değil — base-hermes `get_usage_cost` ayrımı korunur.
    pub fn cost(&self, pricing: &ModelPricing) -> CostEstimate { /* … */ }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct CostEstimate {
    pub usd_micros: u64,       // mikro-USD (10^-6), f32 birikimi önlenir
    pub basis: CostBasis,      // Estimate | Invoice
}

/// Model fiyatlandırma tablosu girişi (USD / 1M token).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelPricing {
    pub input_per_mtok: f64,
    pub output_per_mtok: f64,
    pub cache_read_per_mtok: f64,
    pub cache_write_per_mtok: f64,
    /// Biliniyorsa provider'ın kendi fatura birimi/kuru.
    pub currency: Option<String>,
}
```

### 3.4 Yetenekler ve model metadata

```rust
/// Provider düzeyi statik yetenek seti. Hot path: kopyalanabilir, I/O yok
/// (base-hermes `supports_*` alanları + `supported_reasoning_efforts` parity).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderCapabilities {
    pub tool_calling: bool,
    pub parallel_tool_calls: bool,
    /// Tool çağrılarının streaming delta'larıyla gelebilmesi (argüman parça parça).
    pub streaming_tool_calls: bool,
    /// Kullanıcı mesajında görsel kabulü (base-hermes supports_vision).
    pub vision: bool,
    /// Tool mesajında liste-tipi (görselli) içerik kabulü
    /// (supports_vision_tool_messages; Xiaomi MiMo kuralı: false).
    pub vision_in_tool_results: bool,
    pub audio_input: bool,
    pub structured_json_schema: bool,
    pub structured_json_mode: bool,
    pub reasoning_control: ReasoningSupport,
    pub prompt_caching: PromptCachingSupport,
    /// Provider'ın reddettiği structured-output biçimleri
    /// (unsupported_response_formats parity: ("json_schema",) vb.).
    pub unsupported_response_formats: Vec<StructuredFlavor>,
    /// Reasoning effort sözlüğü. None = bilinmiyor (transport varsayılanı),
    /// boş = model reasoning almaz (400 atar), dolu = clamp hedefi.
    pub supported_reasoning_efforts: Option<Vec<ReasoningEffort>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ReasoningSupport {
    pub supported: bool,
    /// Kapatma ("disable thinking") isteği kabul mü? Claude 4.6+ gibi zorunlu-reasoning
    /// modellerinde false: disable gönderilmez, hiç göndermemek daha güvenli.
    pub can_disable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PromptCachingSupport {
    pub supported: bool,
    /// `prompt_cache_key`-benzeri istek alanını açıkça kabul ediyor mu?
    /// OpenAI-uyumlu uçlar bilinmeyen alanı 400 ile reddedebilir (opt-in parity).
    pub explicit_cache_key: bool,
    /// Rota tutabileceği en uzun cache TTL ("5m" | "1h"); None = kanıtlanmamış.
    pub max_ttl: Option<CacheTtl>,
    /// Explicit marker (Anthropic cache_control) mı, otomatik mi (OpenAI)?
    pub marker_style: CacheMarkerStyle,
}

/// Tek modelin metadata'sı — katalog canlı çekiminden + statik profilten birleşir.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,                       // teldeki gerçek id ("anthropic/claude-…", "mimo-v2-pro")
    pub display_name: String,
    pub provider: String,
    /// Bağlam penceresi (token). None = bilinmiyor → preflight kontrol atlanır.
    pub context_window: Option<u32>,
    pub max_output_tokens: Option<u32>,
    /// Model-bazlı yetenek ezmesi (provider düzeyi capability'i daraltır/genişletir).
    pub capabilities_patch: CapabilityPatch,
    pub pricing: Option<ModelPricing>,
    /// Statik latency sınıfı ipucu; ölçülen değerler health katmanında ayrı tutulur.
    pub latency_class: LatencyClass,
    /// Aggregator route'larında (OpenRouter) gerçek backend vendor'ı.
    pub vendor: Option<String>,
    /// Alias tablosu: kısa ad → gerçek id (base-hermes model_aliases parity).
    pub aliases: Vec<String>,
    /// Yaşam durumu ipucu (katalogdan): deprecated modeller router'da cezalandırılır.
    pub deprecated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LatencyClass { VeryFast, Fast, Medium, Slow, #[default] Unknown }

/// Router'ın metadata toplulağı: adapter'ın `metadata()` çıktısı.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderMetadata {
    /// Kaba (istek sayısı cinsinden) rate limit beyanı; ölçülen gerçek değerler
    /// HealthTracker'da ayrı tutulur.
    pub rate_limit: RateLimitHint,
    pub default_aux_model: Option<String>,   // §8 parity
    pub signup_url: Option<String>,
    pub docs_url: Option<String>,
    /// Kullanıcının görebileceği kısa açıklama (setup wizard).
    pub description: Option<String>,
    /// Kimlik doğrulama biçimi (§8).
    pub auth_kind: AuthKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AuthKind {
    #[default] ApiKey,
    OAuthDeviceCode,
    OAuthExternal,
    /// stdio üzerinden dış süreç (ACP tabanlı CLI agent'lar).
    ExternalProcess,
    AwsSdk,
    PluginDefined,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RateLimitHint {
    pub requests_per_minute: Option<u32>,
    pub tokens_per_minute: Option<u64>,
    /// Ücretli katman bilgisi; free_only kısıtının (aux chain parity) girdisi.
    pub free_tier: Option<bool>,
}
```

---

## 4. Provider Router

Router tek bir soruyu yanıtlar: **"bu istek, şu an, hangi (provider, model, credential)
üçlüsüyle gitmeli?"** Kimlik seçimi, transport çağrısı ve hata sınıflandırma burada ayrı
sorumluluklardır; router transport'u çağırmaz, Resolution döndürür ve hata sınıflandırıcının
kararıyla sonraki adımı seçer.

### 4.1 Config şeması — PLAN §4 YAML'ının tam açılımı

PLAN'daki örnek YAML'ın serde karşılığı. Her alan için varsayılan tanımlıdır; minimal config
yalnızca `primary` içerir.

```yaml
routing:
  strategy: latency_aware          # latency_aware | cost_aware | quality_aware | capability_filter
  # stratejiye özgü ağırlıklar (topları 1.0'a normalize edilir):
  weights:
    latency: 0.4
    cost: 0.3
    quality: 0.2
    capability_fit: 0.1

  primary:
    provider: anthropic
    model: preferred-model
    # credential pool seçici (§8); boşsa o provider'ın varsayılan havuzu.
    credential: primary-key

  fallback:
    - provider: openai
      model: fallback-model
    - provider: ollama
      model: local-model
      # Yerel uçlar için davranış ince ayarı:
      options:
        num_ctx: 32768             # Ollama quirk (base-hermes CustomProfile parity)

  limits:
    max_retries: 3                 # aynı rotada retry üst sınırı
    request_timeout_secs: 120
    connect_timeout_secs: 10
    # Akış başladıktan sonra token bekleme toleransı (stall algılama).
    stream_stall_timeout_secs: 30
    max_failover_hops: 2           # tek turn'de rota değiştirme üst sınırı

  retry:
    # üstel backoff; Retry-After başlığına saygı şart (max_delay'i aşabilir mi: hayır).
    base_delay_ms: 500
    max_delay_ms: 8000
    jitter: 0.2
    # Bu nedenler retry sayılmaz, direkt sonraki adım (§4.3).
    no_retry_reasons: [context_overflow, content_policy_blocked]

  failover:
    enabled: true
    # Bu nedenlerde zincir durdurulur, hatayı kullanıcıya taşı:
    terminal_reasons: [auth_permanent, data_policy_denied]

  health:
    enabled: true
    window_secs: 120               # kayan pencere uzunluğu
    half_open_probes: 1            # circuit half-open'da izinli prob sayısı
    open_after_failures: 5         # ardışık hata eşiği
    cooldown_secs: 30              # open → half-open bekleme

  # Yardımcı (side-LLM) görevlerin kendi rotaları (§8 parity: auxiliary: config).
  auxiliary:
    title:    { provider: openrouter, model: cheap-model, max_tokens: 64 }
    compress: { model: cheap-long-context }      # provider yoksa main provider'da çöz
    vision:   { strategy: capability_filter }    # vision destekleyen ucuz model ara
```

```rust
/// `routing:` bölümünün serde tipi. Bilinmeyen alanlar `deny_unknown_fields` ile
/// reddedilir — sessiz config yazım hatası kabul edilmez (base-hermes rubric ruhu).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoutingConfig {
    #[serde(default = "default_strategy")]
    pub strategy: RoutingStrategy,
    #[serde(default)]
    pub weights: StrategyWeights,
    pub primary: RouteTarget,
    #[serde(default)]
    pub fallback: Vec<RouteTarget>,
    #[serde(default)]
    pub limits: LimitsConfig,
    #[serde(default)]
    pub retry: RetryConfig,
    #[serde(default)]
    pub failover: FailoverConfig,
    #[serde(default)]
    pub health: HealthConfig,
    #[serde(default)]
    pub auxiliary: BTreeMap<AuxiliaryTask, AuxiliaryRoute>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoutingStrategy { LatencyAware, CostAware, QualityAware, CapabilityFilter }

#[derive(Debug, Clone, Deserialize)]
pub struct StrategyWeights {
    pub latency: f32,        // default 0.4
    pub cost: f32,           // default 0.2
    pub quality: f32,        // default 0.2
    pub capability_fit: f32, // default 0.2
}

#[derive(Debug, Clone, Deserialize)]
pub struct RouteTarget {
    pub provider: String,
    pub model: String,
    pub credential: Option<String>,
    #[serde(default)]
    pub options: serde_json::Value,   // provider-özel (num_ctx vb.)
    #[serde(default = "one")]
    pub weight: f32,                  // fallback sıralamasında ağırlık
    /// quality_aware için hedef kalite sınıfı (1-10, katalogdan).
    pub min_quality: Option<u8>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LimitsConfig {
    pub max_retries: u32,             // default 3
    pub request_timeout_secs: u64,    // default 120
    pub connect_timeout_secs: u64,    // default 10
    pub stream_stall_timeout_secs: u64, // default 30
    pub max_failover_hops: u32,       // default 2
}

#[derive(Debug, Clone, Deserialize)]
pub struct RetryConfig {
    pub base_delay_ms: u64,   // default 500
    pub max_delay_ms: u64,    // default 8000
    pub jitter: f32,          // default 0.2
    #[serde(default)]
    pub no_retry_reasons: Vec<FailoverReason>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct FailoverConfig {
    pub enabled: bool,        // default true
    #[serde(default)]
    pub terminal_reasons: Vec<FailoverReason>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct HealthConfig {
    pub enabled: bool,            // default true
    pub window_secs: u64,         // default 120
    pub half_open_probes: u32,    // default 1
    pub open_after_failures: u32, // default 5
    pub cooldown_secs: u64,       // default 30
}
```

### 4.2 Seçim algoritması (skor fonksiyonu)

`latency_aware`/`cost_aware`/`quality_aware` tek bir parametrik skor fonksiyonunun ağırlık
kombinasyonlarıdır; `capability_filter` ise ön-eleme + kalanlar arasında Nötr skor demektir.

```text
score(route) = w_latency · norm_latency + w_cost · norm_cost + w_quality · norm_quality
             + w_capfit · cap_fit + health_bonus − penalty

norm_latency = 1 − clamp(p50_ms / SOFT_CAP_MS, 0, 1)          # SOFT_CAP ≈ 3000 ms
norm_cost    = 1 − clamp(usd_per_1k_req / SOFT_CAP_USD, 0, 1)  # tipik isteğe normalize
norm_quality = model.quality_score / 10                        # katalog/benchmark kökenli
cap_fit      = (gereksinimleri karşılayan yetenek bit sayısı)/(gereksinim sayısı)
health_bonus = +0.15 · health_score                            # §5
penalty      = 0.4 · circuit_open + 0.2 · rate_limited_now
             + 0.3 · deprecated_model + 0.2 · consecutive_failures
```

Kurallar:

1. **Ön eleme** önce yapılır: context window yetersizliği, capability eksikliği (tool/vision),
   circuit-open, bilinen rate-limit penceresi → aday listesinden çıkar. `capability_filter`
   stratejisi burada biter (kalanlar config sırasıyla).
2. **Sert öncelik:** config'de `primary` tanımlıysa ve sağlıklıysa stratejiden bağımsız primary
   kazanır. Stratejiler primary elde değilken (açılmış breaker, upstream 429 vb.) ve
   `primary: null` konfigürasyonlarında devreye girer — "primary tercih edilir, stratejiler
   yedek seçicidir".
3. **Deterministik tie-break:** eşit skorlarda (provider, model) leksikografik sıra; seeded
   jitter yok — tekrar üretilebilirlik testlerde şart.
4. Skor bileşenleri `Resolution.score_breakdown` ile raporlanır; `/provider stats` CLI çıktısı
   ve benchmark panosu (PLAN §13) bu kırılımı kullanır.

```rust
/// Router'ın çıktısı: agent loop'un çağıracağı somut üçlü.
pub struct Resolution {
    pub provider: Arc<dyn ModelProvider>,
    pub model: ModelInfo,
    pub credential: CredentialHandle,   // §8 — çözülmüş secret'ın opak tutamacı
    pub score_breakdown: ScoreBreakdown,
    /// Zincirde kaç sıçrama yapıldı (turn başına sıfırlanır).
    pub hop: u32,
}

pub trait RouteSelector: Send + Sync {
    /// Adaylar sağlık/kotalar elendikten sonraki sıralı listedir.
    fn select(&self, ctx: &RouteContext, candidates: &[Candidate]) -> Option<usize>;
}

/// context: istek ihtiyaçları (token tahmini, capability maskesi, aux task mi?)
/// + health snapshot + config. Strateji trait'i olduğu için topluluk stratejileri yazabilir.
```

### 4.3 Fallback zinciri semantiği: retry vs failover

Bu ayrım base-hermes `FailoverReason` sınıflandırmasından birebir taşınır (30+ sebepli
sınıflandırma, `ClassifiedError` kurtarma ipuçları: `retryable`, `should_compress`,
`should_rotate_credential`, `should_fallback`). Rust tarafında aynı enum, aynı anlambilim:

```rust
/// API hatası neden failover sınıfı. base-hermes agent/error_classifier.py::FailoverReason
/// taşıması; alan sırası ve anlam korunur, provider-özel olanlar `Vendor(String)`e akar.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailoverReason {
    Auth,                 // 401/403 geçici → refresh/rotate
    AuthPermanent,        // refresh sonrası da auth → abort
    Billing,              // 402 / kredi tükendi → credential rotate (hemen)
    RateLimit,            // 429 → backoff, sonra rotate
    UpstreamRateLimit,    // aggregator'ın upstream'i 429 → model fallback, key sağlıklı
    UpstreamBlocked,      // WAF/CDN 403 → key sağlıklı, fallback
    RegionBlocked,        // bölge politikası 403 → başka provider
    Overloaded,           // 503/529 → backoff
    ServerError,          // 500/502 → retry
    Timeout,              // bağlantı/okuma timeout → klient yenile + retry
    SslCertVerification,  // deterministik TLS hatası → hızlı başarısızlık, rehber mesaj
    ContextOverflow,      // bağlam büyük → COMPRESS, asla failover değil
    PayloadTooLarge,      // 413 → sıkıştır
    ImageTooLarge, ImageCorrupt,
    ModelNotFound,        // 404 → başka model
    ProviderPolicyBlocked, DataPolicyDenied, ContentPolicyBlocked, GuardrailBlocked,
    ModelEntitlement,     // hesap bu modele erişemiyor → rotate, yoksa fallback
    IncompleteResponse,   // Responses turu reasoning-only takıldı → başka provider
    FormatError,          // 400 → alan soyup retry (abort değil)
    RoleAlternation,      // katı şablon aynı-roll komşuları reddetti → birleştirip retry
    InvalidEncryptedContent, MultimodalToolContentUnsupported,
    ReasoningMandatory, ReasoningConfiguration,
    Vendor(String),       // provider-özel sınıflandırma (profil `classify_error` olsun)
    Unknown,
}

/// Sınıflandırılmış hata + kurtarma ipuçları (base-hermes ClassifiedError parity).
#[derive(Debug, Clone)]
pub struct ClassifiedError {
    pub reason: FailoverReason,
    pub status: Option<u16>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub message: String,
    pub retryable: bool,
    pub should_compress: bool,
    pub should_rotate_credential: bool,
    pub should_fallback: bool,
    pub retry_after: Option<Duration>,
}
```

**Karar tablosu (router'ın uyguladığı sözleşme):**

| Durum sınıfı | Aksiyon | Sayar mı? |
|---|---|---|
| `TRANSIENT` (timeout, overloaded, server_error) | **Aynı rota**, backoff'lu retry | `max_retries`'e sayılır |
| `rate_limit` | Aynı rota, `Retry-After`'a saygılı bekleme; aşımda **rotate** | sayılır |
| `auth`, `billing`, `model_entitlement` | **Credential rotate** (havuzda başka anahtar), rota aynı | sayılmaz (turn başına 2 rotate üst sınırı) |
| `upstream_rate_limit`, `upstream_blocked`, `region_blocked`, `model_not_found`, `incomplete_response`, `provider_policy_blocked` | **Failover**: zincirde sonraki hedef | `max_failover_hops`'a sayılır |
| `context_overflow`, `payload_too_large` | **Failover değildir** — context engine'e iade (compress), zincir durur | — |
| `content_policy_blocked`, `data_policy_denied`, `guardrail_blocked` | Deterministik istek reddi: değişmeden retry anlamsız → kullanıcıya taşı | — |
| `format_error`, `role_alternation`, `multimodal_tool_content_unsupported` | **Aynı rota** içinde onarımlı retry (alan soy, rol birleştir, görsel indirger) | sayılır |
| `ssl_cert_verification`, `auth_permanent`, `terminal_reasons` | Zinciri sonlandır, hatayı yüzeye taşı | — |

Ayrımın kısa özeti: **retry = aynı (provider, model, credential) üçlüsünde zamansal iyileşme
beğenisi; rotate = aynı rota, farklı kimlik; failover = farklı rota.** Streaming ortasında
failover ekstra kurala tabidir: ilk delta düştüyse zincir başka rotaya geçebilir; **tampondan
replay edilebilir kısmı kullanıcıya göründüyse** zincir KİLİTLENİR, yalnızca aynı rota retry
yapılabilir (açık protokol sözü verildiği için) — aksi halde çift-cevap ya da yarım-cevap
karışıklığı doğar.

### 4.4 Fallback zincirinin çalışma düzeni

```text
primary → [fallback₁ → fallback₂]      (config sırası, weight kırıcı)
   her hedefte: rotate_kimlikleri (havuz taraması)
   her hedefte: retry_ladder (max_retries)
   hop sayacı ≤ max_failover_hops
   aux görevler kendi zincirlerini kullanır (§8): main → openrouter → nous → native_anthropic → api_key'ler
   402 (billing) aux zincirinde "sonraki hedefe düş" demektir (base-hermes parity)
```

---

## 5. Health scoring ve circuit breaker

base-hermes paralelleri: `doctor` `/models` sağlık sondası, `auxiliary_health.py`,
`auxiliary_rate_limit_backoff.py`, model metadata önbellek TTL'leri (model 1h, endpoint 5m,
prob hatası 5m, blackhole 30s). Rust tarafında bu bilgiler tek `HealthTracker`'da toplanır.

```rust
/// Rota başına (provider_id + model + credential) sağlık durumu. İç durum
/// kilit-çekirdeksizdir: arc-swap snapshot + atomik sayaçlar.
pub struct HealthTracker {
    entries: DashMap<RouteKey, RouteHealth>,
    config: HealthConfig,
}

#[derive(Debug, Clone)]
pub struct RouteHealth {
    /// Kayan pencere olay halkası: (zaman_etiketi, OlayTipi, latency_ms?).
    window: RingBuffer<WindowEvent>,
    /// EWMA latency (ms). α = 0.2; birim pencere içinde en az 1 örnek varsa güncel.
    ewma_latency_ms: f64,
    p50_ms: u64, p95_ms: u64,          // HDR-histogram yaklaşık yüzdelikleri
    consecutive_failures: u32,
    /// Bilinen kota penceresi (429 gövdesinden parse edilir): sıfırlanma anı.
    rate_limited_until: Option<Instant>,
    breaker: BreakerState,
    last_updated: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakerState { Closed, Open { until: Instant }, HalfOpen { probes_used: u32 } }

#[derive(Debug, Clone, Copy)]
pub enum WindowEvent { Success { latency_ms: u64 }, Error { reason: FailoverReason }, Timeout, RateLimited { reset_in: Duration } }

impl HealthTracker {
    /// Her transport çağrısından sonra router tarafından çağrılır (success ve failure dahil).
    pub fn record(&self, key: &RouteKey, event: WindowEvent);

    /// Skor [0,1]: 1 − (0.5·hata_oranı + 0.3·timeout_oranı + 0.2·latency_ceza).
    /// latency_ceza = clamp((p95 − hedef_ms)/hedef_ms, 0, 1); hedef config'den.
    pub fn score(&self, key: &RouteKey) -> f32;

    /// Router çağırır: Open ise aday ele, HalfOpen ise yalnızca `probes_used` kadar istek geçir.
    pub fn admit(&self, key: &RouteKey) -> Admission;
}
```

**Kurallar:**

- **Sliding window:** olaylar zaman damgalı halka tamponunda; `window_secs` dışındaki olaylar
  skordan düşer (kapasite ~512 olay/rota; üstüne EMA ile özetlenir).
- **Ağırlıklandırma:** 5xx > timeout > 429 > kullanıcı iptali (kullanıcı iptali sağlık cezası
  değildir — provider suçlu değil).
- **Circuit breaker:** `open_after_failures` ardışık hata → Open (`cooldown_secs`), sonra
  HalfOpen: `half_open_probes` kadar gerçek istek serbest; başarı → Closed, hata → tekrar
  Open (üstel cooldown, 2× artış, 5 dk tavan). Open iken router adayı elemeye ek olarak
  `penalty` üzerinden de cezalandırır — elemeler "tamamen kapalı" olmayan geçici kotalara
  yumuşak davranır.
- **Blackhole algılama:** tam connect-timeout yaşayan endpoint 30 sn boyunca prob'lanmaz
  (base-hermes `_ENDPOINT_BLACKHOLE_TTL_SECONDS` parity — kurumsal VPN-dışı LAN senaryosu).
- **Kalıcılık:** health durum process-içi kalır (P0). P2'de SQLite'a snapshot düşünülür;
  restart'ta soğuk başlangıç kabul edilir (yanlış-ceza kalıcılığı doğru-seçimden kötüdür).

---

## 6. Streaming: ortak normalizasyon

**Hedef:** agent loop yalnızca bir olay tipini tanır; Anthropic'in `content_block_delta`
dünyası ile OpenAI'in `choices[].delta` dünyası arasındaki farklar adapter'da biter.

```rust
/// Normalize edilmiş akış olayları. Adapter'dan çıkan tek tip.
#[derive(Debug, Clone)]
pub enum StreamEvent {
    /// Akış başlangıcı; provider gerçek model id dönerse düzeltilir.
    Start { model: String, message_id: Option<String> },
    Delta(Delta),
    /// Provider kapanış gerekçesi + toplam usage (bazıları burada, bazıları end'de verir).
    Finish { reason: FinishReason, usage: Option<Usage> },
    /// Reasoning taşıyıcı başlangıcı/bitişi (Anthropic thinking block, Responses item).
    ReasoningBoundary { opened: bool },
    /// Protokol-özel ham olay; saklamak/replay etmek isteyen kodlar için.
    Extension { vendor: String, payload: serde_json::Value },
}

#[derive(Debug, Clone, Default)]
pub struct Delta {
    pub text: Option<String>,
    pub reasoning_text: Option<String>,
    /// Tool çağrı deltaları: index ile birleştirilir (idx, id, name, argument parçası).
    pub tool_call: Option<ToolCallDelta>,
    pub usage_partial: Option<Usage>,   // Gemide usage ara-raporu
}

#[derive(Debug, Clone)]
pub struct ToolCallDelta {
    pub index: u32,
    pub id: Option<String>,
    pub name: Option<String>,
    pub arguments_fragment: Option<String>,   // JSON metni parçası
}

/// Tipalias değil gerçek tip: iptal + stall izleme bağlanmış sarmalayıcı.
pub struct ModelStream(pub Pin<Box<dyn Stream<Item = Result<StreamEvent, ProviderError>> + Send>>);

impl ModelStream {
    /// SSE bayt akışından olaylara çevirir. TÜM adapter'lar bu tek ayrıştırıcıyı kullanır.
    pub fn from_sse(body: impl Stream<Item = reqwest::Result<Bytes>> + Send + 'static) -> Self;

    /// Stall bekçisi: `stream_stall_timeout_secs` boyunca olay gelmezse hata üretir
    /// (reason=Timeout). Cancel token düşerse stream zarifçe kapanır.
    pub fn with_watchdog(self, stall: Duration, cancel: CancellationToken) -> Self;
}
```

**SSE ayrıştırma sözleşmesi (herkes için aynı):**

1. `eventsource-stream` crate'i kullanılır; çok satırlı `data:`, `event:`/`id:` alanları,
   yorum satırları (`:` ping keepalive) standarda göre işlenir.
2. **Boş çerçeve tuzağı** (base-hermes `PROVIDER_STREAM_EMPTY_FRAME_ERROR_CODE` parity):
   boş `data:` / ping-only çerçeveler SPECE göre yasal keepalive'dır; ancak **her** streaming
   isteğine yanıt olarak yalnız keepalive dönen bozuk gateway tespit edilirse (N ardışık boş
   çerçeve + hiç payload yok), adapter `ProviderError::degraded_gateway` üretir ve üst katman
   bu rota için **non-streaming'e düşer** (kalıcı steaking yerine). Aynı şekilde JSON
   olmayan `data:` gövdesi `provider_stream_non_json_data` koduyla ayrışır.
3. `[DONE]` sentinel'i OpenAI ailesinde sonlandırma demektir; Anthropic'te
   `message_stop` + `ping` olayları; Gemini'de yok (akış kapanır).
4. Usage varyasyonu: OpenAI `stream_options.include_usage` ister; Anthropic
   `message_delta.usage`ta gelir; bazı uyumlu uçlar usage vermez → `usage = None` bırakılır ve
   token muhasebesi "estimation" bayrağıyla kaydedilir (kasıtlı eksiklik, uydurma sayı yok).
5. **Delta birleştirme sorumluluğu adapter'dadır:** `index`-li tool deltaları tek
   `ToolCallRequest`'te birleştirilebilir imza sunar (`ModelStream::collect_tool_calls`),
   ancak agent loop kendi FIFO birleştiricisini de yapabilir — ikisi de aynı kuralları izler.
6. Her olay `TraceContext` ile işaretlenir; logging katmanı **gövde içeriğini asla** yazmaz,
   yalnızca uzunluk/event sayısı (secret redaction §8 ile birlikte).

---

## 7. Tool calling + multimodal yetenek bildirimi: agent loop nasıl bilir?

**Zincir:** `agent loop` → `Router.select(needs)` → `Resolution` → capability kontrolü →
request kurulumu.

```rust
/// Agent'ın bu tur için ihtiyaç duyduğu yetenek maskesi. Router ön-eleme bunu kullanır.
#[derive(Debug, Clone, Default)]
pub struct CapabilityRequirements {
    pub tools: bool,
    pub parallel_tool_calls: bool,
    pub streaming_tool_calls: bool,
    pub vision: bool,
    pub vision_in_tool_results: bool,
    pub structured_output: Option<StructuredFlavor>,
    pub min_context_tokens: u32,      // token tahmininden gelir (context engine hesaplar)
    pub reasoning: Option<ReasoningEffort>,
    pub prompt_caching: bool,
}

impl Router {
    /// İhtiyacı karşılamayan adaylar elemeye uğrar; hiçbir aday kalmazsa
    /// `NoCandidate { missing: MissingCaps }` döner — agent loop bu durumda ya
    /// isteği indirger (görsel parçaları metin-altı açıklamaya çevirir gibi, §5 downgrades)
    /// ya da açık hata verir. Sessiz yetenek düşürme yoktur.
    pub async fn resolve(&self, needs: &CapabilityRequirements) -> Result<Resolution, RouteError>;
}
```

Agent loop'un pratik davranışı:

1. **Tur başında** istek içeriğinden (mesajlar + tool set + beklenen çıktı) ihtiyaç maskesi
   çıkarılır. Görsel parça varsa `vision` ve uygunsa `vision_in_tool_results` set edilir.
2. `resolve()` sonucu `Resolution.capabilities` agent'a bildirilir; loop, maskelenmiş
   davranışa geçer: `streaming_tool_calls = false` ise tool argümanlarını non-streaming
   bekler; `parallel_tool_calls = false` ise tool çağrılarını sıralı dispatch eder.
3. **Downgrade mekanizması** hata sonrası da tetiklenir:
   `multimodal_tool_content_unsupported` classified hatası geldiğinde loop, tool sonuçlarındaki
   görselleri metin-placeholder'a indirger ve **aynı rotada** retry eder (base-hermes
   `supports_vision_tool_messages=false` provider'larında otomatik yapılan şey).
4. Yetenekler iki kaynaklıdır: **statik** (`ProviderCapabilities`, adapter kodu) ve **dinamik**
   (`ModelInfo.capabilities_patch`, katalog çekimi + kullanıcı overrides). Birleştirme:
   model patch her zaman kazanır; kullanıcı config overrides her ikisini ezer.
5. Capability değişimleri katalog TTL'i içinde taranır; katalog yenilenince `ModelInfo`
   snapshot'ları tazelenir ve açık bir `CatalogUpdated` tracing olayı yayınlanır.

---

## 8. API key / secret yönetimi

**İlkeler (base-hermes rubric'ten):** `.env` **yalnızca secret** taşır; davranışsal config
YAML'dadır. Secret'lar asla log/metric/error mesajına girmez; agent'ın kendi çıktısında
görünmeleri de sızıntıdır (redaction).

```rust
/// Secret çözüm zinciri: config'de inline yok → env → secret kaynağı → havuz.
#[async_trait]
pub trait SecretSource: Send + Sync {
    async fn resolve(&self, spec: &SecretSpec) -> Result<Option<SecretString>, SecretError>;
}

/// Kaynaklar (base-hermes agent/secret_sources parity): env, keyring, dosya,
/// komut çıktısı (`command:`), Bitwarden/1Password, eklenti kaynakları.
pub struct SecretSpec {
    pub provider: String,        // "openrouter"
    pub credential_id: Option<String>, // havuzdaki adlandırılmış anahtar
    pub env_var: Option<String>, // profile.env_vars'tan
}

/// Zeroizing sarmalı: Debug/Display çıktısı redakte edilir, düşüşte bellek sıfırlanır;
/// düz metne erişim yalnızca açık `expose()` anında ve kısa ömürlüdür.
pub struct SecretString(secrecy::SecretBox<str>);

/// Havuz: aynı provider için birden çok kimlik (rotasyon, tenant). base-hermes
/// credential_pool parity; sıralı tarama + soak-periyodu + cooldown kuralı router'da.
pub struct CredentialPool { /* … */ }

/// Log/trace/error yüzeyi için redaction middleware.
pub struct Redactor {
    patterns: Vec<RedactionPattern>, // sk-…, AKIA…, key=…, Bearer …, uzun base64 blob'lar
}
impl Redactor {
    /// Hata gövdeleri SSE/stream fragmanları ve tool çıktıları üzerinde koşar.
    /// exact_stream fikri (base-hermes redaction/exact_stream) korunur: eşleme
    /// token-dikkatsiz değil, deterministik dizge tabanlıdır.
    pub fn scrub_text(&self, s: &str) -> String;
    pub fn scrub_json(&self, v: &mut serde_json::Value);
}
```

**Env düzeni (base-hermes `.env.example` parity):**

- Pattern: `<PROVIDER>_API_KEY` + `<PROVIDER>_BASE_URL` çiftleri; her `ProviderProfile`
  kendi `env_vars` listesini beyan eder (`("ANTHROPIC_API_KEY", "ANTHROPIC_TOKEN", …)`
  gibi çoklu aday, öncelik sıralı).
- Alias'lar desteklenir (`GOOGLE_API_KEY` = `GEMINI_API_KEY`) — profil içinde alias sırasıyla.
- **Aynı provider'ı kullanan farklı işlevler ayrı env adı alır** (base-hermes
  `VOICE_TOOLS_OPENAI_KEY` kuralı): provider engine bunu şablonlaştırır — bir istemci
  bileşeni `openai` transport'uyla konuşsa bile kendi adlandırılmış credential'ını
  (`credential: voice_tools`) seçebilir. Bu, `CredentialPool` + `SecretSpec.credential_id`
  kombinasyonudur.
- `ambient_credentials: true` profiller (başka aracın login'i, örn. OAuth CLI token'ları)
  **asla otomatik** inference provider'ı olarak algılanmaz; yalnızca kullanıcı açıkça
  yapılandırdığında devreye girer (parity).

**Kullanıcı config'te secret:** YAML'da `provider: openrouter, credential: {env:
OPENROUTER_API_KEY}` biçiminde **referans** olur; düz secret YAML'a yazılamaz (lint kuralı),
`secretfile:`/`keyring:`/`command:` referansları olur. Bu PLAN §14 "Encrypted credential
storage" hedefinin P1'deki formudur (P0: env + dosya; P1: keyring + Bitwarden/1Password; P2: vault backend'ler).

---

## 9. Prompt caching etkileşimi (§7 ile)

Planın en sabit invariant'ı base-hermes'ten gelir: **"Per-conversation prompt caching is
sacred"** — konuşma ortasında geçmişin bozulması, toolset değişimi, system prompt yeniden
kurulumu cache önekini kırar; tek istisna compression'dır. Provider engine'in görevi bu
değişmezliği tele taşımaktır:

```rust
/// Context Engine'in ürettiği cache planı. Provider'a iki kanalla iletilir:
/// (a) mesajlara iliştirilmiş kırılım noktaları, (b) rota düzeyi istek alanları.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CachePlan {
    /// Mesaj index'lerine bağlı kırılım noktaları (anthropic cache_control parity).
    /// Sıra: prefix'ten sona doğru; adapter bunları tele çevirir.
    pub breakpoints: Vec<CacheBreakpoint>,
    /// Rota düzeyinde istikrar anahtarı: OpenAI `prompt_cache_key`, OpenRouter
    /// `session_id` sticky routing, xAI `x-grok-conv-id` header'ı aynı soyutlama.
    pub stability_key: Option<String>,
    /// İstenen TTL kademesi (Anthropic 5m/1h). Profil `max_ttl`'i kısıtlar (clamp).
    pub ttl: Option<CacheTtl>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CacheBreakpoint {
    /// messages dizinindeki index (system prompt sonrası, tool-set bölümü sonrası…).
    pub message_index: usize,
    pub ttl: Option<CacheTtl>,
    pub scope: CacheScope,   // Conversation | SessionFork | Global
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum CacheMarkerStyle { ExplicitMarkers, Automatic, None }
```

**Adapter çevirileri:**

| Provider | Mekanizma | Adapter davranışı |
|---|---|---|
| Anthropic | `cache_control: {type:"ephemeral", ttl}` marker'ları | Marker'ları `breakpoints` index'lerine koyar; TTL'i profil `max_ttl`'e clamp eder. Katalog cache-write fiyatı varsa marker, yoksa otomatik (`prompt_cache_markers_from_catalog` parity) |
| OpenAI (Res/CC) | `prompt_cache_key` alanı | Yalnızca `explicit_cache_key=true` profil/rota çiftinde gönderir; aksi halde alan yok sayılır DEĞİL, **hiç yazılmaz** (katı uçlar 400 atar) |
| OpenRouter | `session_id` + `provider.only` pinleri | Sticky key = affinity scope → conversation → session_id zinciri (base-hermes `_sticky_key` parity); fork cache scope'u korur |
| xAI (Grok) | `x-grok-conv-id` header | Aynı sticky key; fork scope'u parent slot'unu eviktirmesin diye override edilir |
| Ollama/vLLM | bellek-içi prefix cache | stability_key yok sayılır; sadece mesaj ön-ekini sabit tutmak yeter |

**Sözleşme:** Context Engine cache önekini bozmadığı sürece (compression dışı), Provider
Engine `stability_key`'i turn'ler arasında **değiştirmez**. Router failover bile cache'i
korusun istersek: zincirde aynı wire ailesine (OpenAI-uyumlu) geçiş `stability_key`'i taşır;
Anthropic'e geçiş marker'sız başlar (yeni önek, ilk tur yazım maliyeti) — bu bilgilenme
`RouteKey` değişikliğinin tracing'ine yazılır.

---

## 10. base-hermes parity haritası

base-hermes'te provider gerçekliği iki yerde yaşar: **`ProviderProfile`** (providers/base.py —
tek veri sınıfı, ~60 alan + ~25 hook) ve **transports** (agent/transports/ — wire dönüşümü).
"Registry + ABC" düzeni, "her katman profilden okur" ilkesiyle çalışır: auth çözümü, model
listeleme, doctor sağlık sondası, setup wizard env listesi, hostname→provider ters eşleme ve
transport kwargs'ı hepsi profilden türetilir.

### 10.1 `ProviderProfile` bize ne kazandırır, nasıl taşınır?

| base-hermes | Rust karşılığı | Not |
|---|---|---|
| `ProviderProfile` dataclass (identity, auth, endpoints, quirks) | `ProviderProfile` (serde, §3) | Deklaratif kalır; yeni provider = tek `const PROFILE` |
| `api_mode: str` | `WireApi` enum | Tiplendirildi |
| `OMIT_TEMPERATURE` sentinel | `TemperatureSetting::Omit` | "Alanı hiç gönderme" semantiği açık tip oldu |
| `prepare_messages`, `build_extra_body`, `build_api_kwargs_extras` | `ProviderQuirks` + `RequestCustomizer` trait (aşağıda) | Bazı hook'lar saf veriye indirgenebilir; kalanlar trait'te |
| `supported_reasoning_efforts` (tri-state) | `ProviderCapabilities.supported_reasoning_efforts` | None/empty/len tri-state korunur |
| `fetch_models` + `fallback_models` + `model_aliases` | `ModelProvider::models()` + `ModelInfo.aliases` + profil fallback listesi | Katalog TTL + kullanıcı overrides |
| `default_aux_model`, `resolve_aux_model` | `ProviderMetadata.default_aux_model` + `AuxiliaryRouter` | §10.2 |
| `supports_vision`, `supports_vision_tool_messages` | Capability bitleri | §7 downgrade mekanizması |
| `supports_prompt_cache_key`, `prompt_cache_max_ttl`, `prompt_cache_markers_from_catalog` | `PromptCachingSupport` | §9 |
| `auth_type` (api_key/oauth/external_process/aws_sdk) | `AuthKind` + credential pool stratejisi | OAuth PKCE/device akışları P1-P2 |
| `create_client` hook | `ProviderFactory` | Adapter crate kendini kaydeder; dış plugin aynı arayüz |
| `secret_env_vars`, credential refresh seams | `SecretSource` + `refresh_credentials` | §8 |
| `hostnames` / `metadata_hostnames` / `models_dev_id` | `ProviderProfile.hostnames` + katalog kaynak kimliği | URL→provider ters eşleme |
| `hidden`, `listed()` (credential varlığında görünür) | `ProviderProfile.hidden` + registry `listed()` | Katalog/discovery yüzeyleri |
| `LazyHeaders` (gecikmeli UA) | Gerekmez: UA sabit string build-time | Lazy git-subprocess maliyeti Rust'ta yok |

```rust
/// Statik veriye indirgenebilen hook'lar için tipli quirk seti. Complex olanlar trait'te.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProviderQuirks {
    /// Provider'a özel ekstra-body/top-level split. Boş = jenerik davranış.
    pub extra_body_additions: serde_json::Value,
    /// Max_tokens parametre adı tercihi ("max_completion_tokens" vs "max_tokens").
    pub max_tokens_param: Option<MaxTokensParam>,
    /// Provider yanıt stop_reason → FinishReason haritası.
    pub stop_reason_map: BTreeMap<String, FinishReason>,
    /// `temperature` zaten sabitse zorla uygula (fixed_temperature parity).
    pub fixed_temperature: Option<TemperatureSetting>,
}

/// Dinamik istek özelleştirmesi gerektiren profiller için trait.
/// Saf olmalı: I/O yok, hatası loglanıp varsayılana düşer (base-hermes
/// provider_route_hooks fail-open davranışı parity).
pub trait RequestCustomizer: Send + Sync {
    fn customize(&self, req: &mut WireRequest, ctx: &RequestContext);
}
```

### 10.2 Aux model (ikincil model) desteği nasıl taşınır?

base-hermes'te başlık üretimi, compression, vision, MoA, embedding gibi **yardımcı işler**
ana modelden bağımsız ucuz modellerle yapılır ve `auxiliary:` config bölümü task-bazlı
`provider/model/base_url/reasoning_effort` pin'ler. Zincir: `main → OpenRouter → Nous →
custom → native Anthropic → API-key provider'lar → None`; 402 zincirde düşüş sinyalidir.

```rust
/// Yardımcı görev tipleri (base-hermes aux_task değeri parity).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuxiliaryTask { Title, Compression, Vision, Embedding, SessionSearch, Moa, Curator }

/// Aux istekleri için ayrı selector: ana router'ı kullanır ama zincir semantiği farklıdır:
/// (1) ucuzluk + yetenek (vision/embedding) filtresi; (2) free_only kısıtı; (3) 402 = düş.
pub struct AuxiliaryRouter { /* … */ }

impl AuxiliaryRouter {
    /// Task için rota çöz. Öncelik: config pin'i → profile.default_aux_model → zincir.
    pub async fn resolve(&self, task: AuxiliaryTask, needs: &CapabilityRequirements)
        -> Result<Resolution, RouteError>;
}

/// Embedding ayrı trait'tir: ModelProvider'a embedding koymak yetenek listesini şişirir.
/// Memory Engine (§6) `EmbeddingProvider`'ı doğrudan kullanır; router bunu aux olarak
/// yönlendirebilir.
#[async_trait]
pub trait EmbeddingProvider: Send + Sync {
    async fn embed(&self, inputs: &[String], model: &str) -> Result<Vec<Vec<f32>>, ProviderError>;
    fn dimensions(&self) -> Option<u32> { None }
}
```

### 10.3 Alınan diğer dersler (parity listesi)

- **Hata sınıflandırma merkezi** (`error_classifier`): 30+ FailoverReason, kurtarma ipuçları,
  statü→neden tablosu (402→billing, 429→rate_limit, 401/403→auth) — §4.3'e birebir taşındı.
- **Bozuk gateway tespiti**: boş SSE çerçeveleri → non-streaming'e düşüş — §6 madde 2.
- **Aggregator incelikleri**: OpenRouter `supported_efforts` clamp (desteklenmeyen effort 400
  yerine en yakın alt seviyeye), endpoint pin'leri (`-fast`/`-flex`), reasoning-mandatory
  modellerde `reasoning` alanını hiç göndermeme. Bunlar `hermes-provider-openrouter`
  `RequestCustomizer`'ının contract test konularıdır.
- **Kimi/GLM/Qwen quirk'leri**: `reasoning_effort` konum farkları (extra_body vs top-level),
  `think`/`num_ctx` yalnızca gerçekten Ollama-görünümlü endpoint'lerde (port 11434 veya ollama
  hostu) — CustomProfile mantığı compatible adapter'ın `OllamaSignature` algılayıcısı olur.
- **Doctor `/models` sondası**: her `ApiKey` profiline ücretsiz catalog probe → doctor
  karşılığı Rust'ta `hermes doctor`'un provider listesine `models()` çağrısı, sonuçları
  health tracker'ın soğuk-start istatistiği olarak yazması.
- **Model metadata önbellek katmanları** (1h/5m/5m/30s TTL'leri): `ModelCatalog` cache
  süresi + endpoint prob fail TTL + blackhole TTL birebir taşınır.
- **`.env` salt-secrets kuralı**: yeni bir `HERMES_*` env var'ı config olmadan eklenmez;
  provider engine yalnızca secret env'leri okur.

---

## 11. Test stratejisi

**İki halka ayrıdır:** contract testler (offline, deterministik, CI) ve live smoke testler
(manuel/gecelik, gerçek API).

1. **Contract test halkası (recorded-response):**
   - `hermes-testing` crate'i `ProviderContractHarness` sunar: her adapter için, replay
     fixture'ları (ham HTTP gövdeleri + SSE çerçeve dizileri + beklenen `CompletionResponse` /
     `StreamEvent` dizisi) YAML/JSON dosyalarında tutulur (`tests/fixtures/providers/<name>/`).
   - ÖNEMLİ: fixture'lar **base-hermes'in gerçek ağ kayıtlarından** üretilir (PLAN §21.2
     "dokümantasyona bakarak port etme" ilkesi) — gzip/encoding/sık karşılaşılan uç
     davranışlar dahil.
   - Normalizasyon invariants: aynı girdi farklı provider fixture'larında aynı
     `NormalizedResponse` alan kümesini üretmelidir (finish_reason haritası, usage eksikliği,
     tool_call id üretimi, reasoning taşıyıcı yerleşimi).
   - Hata sınıflandırıcı için statü gövdesi tabanlı tablo testleri: her `FailoverReason`
     en az bir gerçek yanıt örneğiyle.
   - SSE kenar durumları: ping keepalive, boş çerçeve serisi (degraded gateway), kesik
     çerçeve (chunk boundary), `[DONE]` öncesi usage, unicode çok-baytlı delta bölünmesi.
   - Router/health testleri: deterministik saat enjeksiyonu (`MockClock`), sıralı hata
     senaryoları → breaker geçişleri; retry-vs-failover karar tablosunun tamamı.
2. **Live smoke test halkası:** `--features live-tests`; env'de gerçek anahtar aranır,
   yoksa test `#[ignore]` ile atlanır. Her provider için: `models()` çağrısı + 16 token'lık
   tek tamamlama + mini stream. Gecelik CI job'ında koşar, sonuç benchmark panosunun
   "provider sağlığı" satırını besler.
3. **Property testler:** SSE ayrıştırıcı için `proptest` (rastgele çerçeve parçalanması
   her zaman aynı olay dizisini vermeli), Usage toplamları taşma-güvenli.
4. **Stub provider:** `MockProvider` (her iki halkada da) — router, agent loop ve
   multi-agent testleri somut ağ olmadan çalışır.

---

## 12. Faz haritası

| Plan fazı | Provider engine içeriği |
|---|---|
| **Phase 1** (Native Core) | `hermes-providers` core (trait, tipler, SSE, error taxonomy); P0 adapter'lar: openai, anthropic, openrouter, ollama, compatible (google OpenAiCompat dahil); temel router (primary + fallback listesi, latency_aware minimal); sağlık penceresi (ölçüm + skor, breaker basit); secret env+file kaynakları; contract test altyapısı + ilk fixture seti |
| **Phase 2** (Full Runtime) | Router stratejileri tamamı (cost/quality/capability + weights); circuit breaker tam sözdizimi (half-open prob sayacı, üstel cooldown); aux router (title/compress/vision/embedding zincirleri); prompt caching tam entegrasyon (§7 context engine ile birlikte); P1 provider'ları compatible profil + quirk'lerle (xAI, DeepSeek, Mistral, Groq, Together, Fireworks, Cerebras); katalog cache + rate-limit penceresi; keyring/Bitwarden/1Password secret kaynakları; retry ladder'ına Retry-After olgunlaştırması |
| **Phase 3** (Advanced) | P2 provider'lar (bedrock/vertex/azure/hf); external-process ve OAuth device/PKCE kimlik akışları; plugin provider SDK (WASM/dinamik `ProviderFactory`); tenant-bazlı kota ve sağlık izolasyonu (multi-home parity); health snapshot kalıcılığı (opsiyonel) |

**P0 kabul kriteri:** aynı agent loop'u, config değişikliğiyle openai ↔ anthropic ↔ ollama
üzerinde **davranış farkı olmadan** (streaming, tool çağrısı, usage, hata kurtarma) çalıştırmak;
fallback zinciri gerçek bir 429/503'i `max_failover_hops` içinde çözmek.

---

## 13. Açık sorular / riskler

1. **async_trait vs native async-fn-in-trait:** `dyn ModelProvider` için async_trait güvenli
   seçim; Rust stabil AFIT + `impl Trait in dyn` geldiğinde geçiş maliyeti düşük tutulur
   (trait method sayısı az). *Karar: v1'de async_trait.*
2. **Pricing doğruluğu:** maliyet tabloları statik + katalog yenilemeli. models.dev benzeri
   topluluk kataloğuna mı, provider resmi fiyat API'lerine mi bağlanacak? (Öneri: statik
   başlangıç + optional live refresh; benchmark maliyet raporları "tahmin" etiketiyle.)
3. **Gemini stratejisi:** P0'da OpenAI-uyumlu uç yeterli mi, yoksa native `generateContent`
   (thinking config, çoklu-mod zenginliği) P0'da mı gerekli? (Öneri: OpenAI-compat P0,
   native P2 — base-hermes de Google profilinde OpenAI-uyumlu uç kullanıyor.)
4. **Responses API ayrımı:** Codex ailesi replay semantiği (reasoning item'ları, encrypted
   content) ChatCompletions'tan apayrı. İkinci wire'ı Phase 1'de mi, 2'de mi önceliklendirmeli?
5. **SSE crate seçimi:** `eventsource-stream` + `reqwest-eventsource` ikilisi mi, tek
   bağımlılık mı? Chunk-boundary davranış farkları contract testle sabitlenmeli.
6. **Health ölçeği:** multi-agent (100 agent) altında DashMap çekişmesi; rota başına değil
   shard-bazlı aggregation gerekebilir (benchmark senaryo 3'te doğrulanır).
7. **Anthropic OAuth (PKCE/device)** Rust'ta loopback listener gerektirir — P1/P2 kimlik
   işlerinde CLI/desktop entegrasyonuyla birlikte tasarlanmalı (base-hermes `PKCESession`
   sözleşmesi referans).
8. **Provider plugin ABI (P2):** `ProviderFactory`'nin WASM sınırını geçebilmesi için
   `CompletionRequest<'a>`'nın borrow'lu tipi `owned` kablo tipe dönüştürülmeli — §3'teki
   `'a` borçlanmalar plugin sınırında kopyalanır (belirlenmiş maliyet).
9. **Rate-limit başlık çeşitlemesi:** Retry-After standart, ama OpenAI `x-ratelimit-*`
   ailesi, Anthropic `anthropic-ratelimit-*`, OpenRouter özel başlıklar var — parse edici
   tablosu profil başına mı, jenerik mi? (Öneri: jenerik fallback + profil override.)
10. **Risk — config patlaması:** 17 provider × quirk seti, base-hermes'te olduğu gibi
    "profil kodu şişmesi" riski taşır. Önlem: quirk alanı eklemek için önce contract
    failure kanıtı şart (dekoratif hook yasağı — base-hermes rubric "hooks with no concrete
    consumer rejected" parity).

---

*Sonraki adım: Ajan #1 (agent loop) ve Ajan #3 (tool engine) ile `CompletionRequest`/`ToolSpec`
tiplerinin ortak kruvası eşleştirilecek; §7 (context engine) ile CachePlan sözleşmesi ortak
ADO'ya dönüşecek.*
