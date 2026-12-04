//! GEÇİCİ sözleşme aynası — hermes-core'un gerçek implementasyonu merge edilene dek
//! `hermes-state` ve `hermes-agent`'ın derlemesini sağlar.
//!
//! Paralel Ajan #2 (`phase1/12-core`) `hermes-core`'u aşağıdaki SÖZLEŞMEYLE uygulayacak
//! (çekirdek sözleşme, tüm ajanlara dağıtıldığı haliyle):
//!
//! - `MessageId(uuid::Uuid)`
//! - `Role { System, User, Assistant, Tool }`
//! - `ContentBlock { Text { text }, Image { media_type, data } }`
//! - `ToolCall { id, name, arguments: serde_json::Value }`
//! - `Message { id, role, content, tool_calls, tool_call_id }`
//! - `ToolSpec { name, description, input_schema }`
//! - `Usage { input, output, cache_read, cache_write: u64 }`
//! - `StopReason { EndTurn, ToolUse, MaxTokens, Refusal, Other(String) }`
//! - `CompletionRequest { model, messages, tools, max_tokens, temperature, stream, metadata }`
//! - `CompletionResponse { message, usage, stop_reason, model }`
//! - `StreamEvent { MessageStart, TextDelta, ToolCallDelta, MessageEnd, Error }`
//! - `ProviderCapabilities { tool_calling, streaming, vision, prompt_cache, max_context_tokens }`
//! - `#[async_trait] ModelProvider { complete, stream, capabilities }`
//!
//! Bu modül O sözleşmenin **veri-tipi aynasıdır**; `ModelProvider` trait'i burada
//! aynalanmaz (agent'ın kendi port'u `hermes_agent::ports::ModelGateway` zaten
//! sözleşmedeki ince sarmalayıcıdır).
//!
//! # Merge günü yapılacaklar (tek seam)
//!
//! 1. Bu dosya silinir; `hermes-state/src/lib.rs`'ten `pub mod contract;` kaldırılır.
//! 2. `hermes-agent/src/lib.rs`'teki `pub use hermes_state::contract as core_types;`
//!    satırı `pub use hermes_core as core_types;` olur — başka değişiklik gerekmez.
//! 3. Gerçek `hermes-core` bu aynadan isim/alan olarak saparsa sapmalar **yalnızca
//!    bu iki crate'te** düzeltilir (sahiplik kuralı).

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Mesaj kimliği: UUIDv7 (zamana göre sıralanabilir).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct MessageId(pub Uuid);

impl MessageId {
    /// Yeni, rastgele (v7) mesaj kimliği üretir.
    pub fn new() -> Self {
        Self(Uuid::now_v7())
    }
}

impl Default for MessageId {
    fn default() -> Self {
        Self::new()
    }
}

/// Konuşmacı rolü.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Sistem talimatı.
    System,
    /// Kullanıcı girdisi.
    User,
    /// Model yanıtı.
    Assistant,
    /// Tool sonucu (provider'a göre `tool`/`user` satırına maplenir).
    Tool,
}

/// Mesaj içerik bloğu (metin veya görsel).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    /// Düz metin bloğu.
    Text {
        /// Metin gövdesi.
        text: String,
    },
    /// Görsel bloğu (base64 veri).
    Image {
        /// MIME türü (örn. `image/png`).
        media_type: String,
        /// Base64 kodlu görsel verisi.
        data: String,
    },
}

impl ContentBlock {
    /// Metin bloğu kurar.
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }
}

/// Modelin bir tool çağrısı talebi.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    /// Provider'ın verdiği çağrı kimliği (korelasyon anahtarı).
    pub id: String,
    /// Çağrılan tool adı.
    pub name: String,
    /// JSON argüman gövdesi.
    pub arguments: serde_json::Value,
}

/// Transcript satırı: rol, içerik ve opsiyonel tool çağrıları/sonuç bağlantısı.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    /// Mesaj kimliği.
    pub id: MessageId,
    /// Konuşmacı rolü.
    pub role: Role,
    /// İçerik blokları.
    pub content: Vec<ContentBlock>,
    /// Assistant'ın talep ettiği tool çağrıları.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    /// Bu mesaj bir tool sonucuysa, yanıt verilen çağrının kimliği.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl Message {
    /// Yeni mesaj kurar; kimlik rastgele üretilir.
    pub fn new(role: Role, content: Vec<ContentBlock>) -> Self {
        Self {
            id: MessageId::new(),
            role,
            content,
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }

    /// Kullanıcı mesajı kurar.
    pub fn user(text: impl Into<String>) -> Self {
        Self::new(Role::User, vec![ContentBlock::text(text)])
    }

    /// Sistem mesajı kurar.
    pub fn system(text: impl Into<String>) -> Self {
        Self::new(Role::System, vec![ContentBlock::text(text)])
    }

    /// Düz metin assistant mesajı kurar.
    pub fn assistant(text: impl Into<String>) -> Self {
        Self::new(Role::Assistant, vec![ContentBlock::text(text)])
    }

    /// Tool çağrıları içeren assistant mesajı kurar.
    pub fn assistant_with_tool_calls(text: impl Into<String>, tool_calls: Vec<ToolCall>) -> Self {
        let mut message = Self::new(Role::Assistant, vec![ContentBlock::text(text)]);
        message.tool_calls = tool_calls;
        message
    }

    /// Tool sonucu mesajı kurar (strict alternation: `assistant(tool_calls) → tool`).
    pub fn tool_result(tool_call_id: impl Into<String>, output_text: impl Into<String>) -> Self {
        let mut message = Self::new(Role::Tool, vec![ContentBlock::text(output_text)]);
        message.tool_call_id = Some(tool_call_id.into());
        message
    }

    /// Metin bloklarını tek `String`'de birleştirir (diğer bloklar yoksayılır).
    pub fn text(&self) -> String {
        self.content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text { text } => Some(text.as_str()),
                ContentBlock::Image { .. } => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Modele sunulan tool tanımı.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    /// Tool adı.
    pub name: String,
    /// Model için açıklama.
    pub description: String,
    /// JSON Schema argüman şeması.
    pub input_schema: serde_json::Value,
}

/// Token/maliyet kullanım sayacı.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Usage {
    /// Girdi (prompt) token sayısı.
    pub input: u64,
    /// Çıktı token sayısı.
    pub output: u64,
    /// Prompt cache'ten okunan token sayısı.
    pub cache_read: u64,
    /// Prompt cache'e yazılan token sayısı.
    pub cache_write: u64,
}

impl Usage {
    /// Faturalanabilir toplam (cache trafiği hariç: girdi + çıktı).
    pub fn billed_total(&self) -> u64 {
        self.input.saturating_add(self.output)
    }

    /// İki usage'ı saturating toplar (taşma tanımsız davranışa yol açmaz).
    pub fn saturating_add(&self, other: &Usage) -> Usage {
        Usage {
            input: self.input.saturating_add(other.input),
            output: self.output.saturating_add(other.output),
            cache_read: self.cache_read.saturating_add(other.cache_read),
            cache_write: self.cache_write.saturating_add(other.cache_write),
        }
    }

    /// Başka bir usage'ı bu kayda biriktirir (saturating).
    pub fn accumulate(&mut self, other: &Usage) {
        *self = self.saturating_add(other);
    }
}

/// Bir API çağrısının neden sonlandığı.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// Model turn'ü bitirdi.
    EndTurn,
    /// Model tool çağrısı talep etti.
    ToolUse,
    /// Maksimum token sınırına takıldı.
    MaxTokens,
    /// Model isteği reddetti.
    Refusal,
    /// Tanımlanmayan diğer sebepler (provider spesifik).
    Other(String),
}

/// Tek tamamlama isteği.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CompletionRequest {
    /// İstenen model; boşsa router/gateway karar verir.
    pub model: String,
    /// Wire-format mesaj listesi.
    pub messages: Vec<Message>,
    /// Sunulacak tool seti.
    pub tools: Vec<ToolSpec>,
    /// Maksimum çıktı token'ı.
    pub max_tokens: Option<u32>,
    /// Örnekleme sıcaklığı.
    pub temperature: Option<f32>,
    /// Streaming isteniyor mu?
    pub stream: bool,
    /// Serbest biçimli metadata (telemetri/idempotency ipuçları).
    pub metadata: serde_json::Value,
}

impl CompletionRequest {
    /// Minimal istek kurar; kalan alanlar varsayılanlara çekilir.
    pub fn new(model: impl Into<String>, messages: Vec<Message>) -> Self {
        Self {
            model: model.into(),
            messages,
            tools: Vec::new(),
            max_tokens: None,
            temperature: None,
            stream: false,
            metadata: serde_json::json!({}),
        }
    }
}

/// Tek tamamlama yanıtı.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompletionResponse {
    /// Modelin ürettiği mesaj.
    pub message: Message,
    /// Bu çağrının usage'ı.
    pub usage: Usage,
    /// Sonlanma sebebi.
    pub stop_reason: StopReason,
    /// Yanıtı üreten model (gateway yeniden çözebilir).
    pub model: String,
}

impl CompletionResponse {
    /// Yanıt kurar.
    pub fn new(
        message: Message,
        usage: Usage,
        stop_reason: StopReason,
        model: impl Into<String>,
    ) -> Self {
        Self {
            message,
            usage,
            stop_reason,
            model: model.into(),
        }
    }
}

/// Streaming olay evreni (provider chunk'larının normalize hali).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamEvent {
    /// Akış başladı.
    MessageStart {
        /// Yanıtı üreten model.
        model: String,
    },
    /// Metin deltası.
    TextDelta {
        /// Eklenen metin parçası.
        delta: String,
    },
    /// Kısmi tool-call parçası; index bazlı biriktirme parser'ın işidir.
    ToolCallDelta {
        /// Tool çağrısının assistant mesajındaki sırası.
        index: usize,
        /// Gelen (opsiyonel) çağrı kimliği parçası.
        id: Option<String>,
        /// Gelen (opsiyonel) tool adı parçası.
        name: Option<String>,
        /// Argüman JSON'unun bu parçadaki delta'sı.
        arguments_delta: String,
    },
    /// Akış bitti; final usage ve sonlanma sebebi taşır.
    MessageEnd {
        /// Toplam usage.
        usage: Usage,
        /// Sonlanma sebebi.
        stop_reason: StopReason,
    },
    /// Akış hatalı sonlandı.
    Error {
        /// Hata açıklaması.
        message: String,
    },
}

/// Provider yetenek beyanı (router/fallback kararlarının girdisi).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCapabilities {
    /// Tool çağrısı desteği.
    pub tool_calling: bool,
    /// Streaming desteği.
    pub streaming: bool,
    /// Görsel girdi desteği.
    pub vision: bool,
    /// Prompt cache desteği.
    pub prompt_cache: bool,
    /// Bildirilen maksimum bağlam penceresi.
    pub max_context_tokens: Option<u64>,
}
