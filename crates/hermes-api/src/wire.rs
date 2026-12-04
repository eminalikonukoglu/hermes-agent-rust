//! OpenAI Chat Completions wire şeması (serde tipleri).
//!
//! Bu modüldeki tipler *yalnızca* HTTP yüzeyidir; anlamsal doğrulama
//! [`crate::mapping`]'te, çekirdek sözleşme ise `hermes-core`'da yaşar.
//! Serde kasıtlı olarak toleranslıdır: OpenAI istemcileri `n`, `top_p`,
//! `stream_options` gibi ek alanlar gönderir — bilinmeyen alanlar sessizce
//! yok sayılır (`deny_unknown_fields` KULLANILMAZ).

use serde::{Deserialize, Serialize};

/// `POST /v1/chat/completions` istek gövdesi (OpenAI şemasının v0 alt kümesi).
#[derive(Debug, Clone, Deserialize)]
pub struct ChatCompletionRequest {
    /// Hedef model kimliği (zorunlu; boşsa 400).
    pub model: String,
    /// Sohbet geçmişi (en az bir mesaj zorunlu).
    pub messages: Vec<ChatRequestMessage>,
    /// Modele sunulacak araçlar (opsiyonel).
    #[serde(default)]
    pub tools: Vec<ChatTool>,
    /// `true` ise yanıt `text/event-stream` olarak akar.
    #[serde(default)]
    pub stream: bool,
    /// Üretilen token üst sınırı.
    pub max_tokens: Option<u32>,
    /// Örnekleme sıcaklığı.
    pub temperature: Option<f32>,
}

/// Tek bir istek mesajı. `content` OpenAI'da string *veya* content-part
/// dizisi olabilir; iki biçim de kabul edilir.
#[derive(Debug, Clone, Deserialize)]
pub struct ChatRequestMessage {
    /// Rol: `system` | `developer` | `user` | `assistant` | `tool`.
    pub role: String,
    /// Metin (`"…"`) veya content-part dizisi; assistant `tool_calls` satırında
    /// yok olabilir.
    #[serde(default)]
    pub content: Option<serde_json::Value>,
    /// Görüntü adı (OpenAI `name` alanı).
    #[serde(default)]
    pub name: Option<String>,
    /// Assistant mesajının daha önce verdiği tool çağrıları (geçmiş tekrarı).
    #[serde(default)]
    pub tool_calls: Option<Vec<ChatRequestToolCall>>,
    /// `role: "tool"` satırlarında hangi çağrıya yanıt olduğu.
    #[serde(default)]
    pub tool_call_id: Option<String>,
}

/// Assistant mesajındaki replay tool çağrısı.
#[derive(Debug, Clone, Deserialize)]
pub struct ChatRequestToolCall {
    /// Çağrı kimliği.
    #[serde(default)]
    pub id: Option<String>,
    /// OpenAI'da sabit `"function"`.
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
    /// Çağrılan fonksiyon.
    pub function: ChatFunctionCall,
}

/// `{ "name": "…", "arguments": "…" }` — `arguments` ham JSON *metnidir*.
#[derive(Debug, Clone, Deserialize)]
pub struct ChatFunctionCall {
    /// Fonksiyon adı.
    pub name: String,
    /// Ham JSON argüman metni.
    #[serde(default)]
    pub arguments: Option<String>,
}

/// İstekteki tool tanımı: `{ "type": "function", "function": { … } }`.
#[derive(Debug, Clone, Deserialize)]
pub struct ChatTool {
    /// Sabit `"function"` (v0; diğer tipler 400).
    #[serde(rename = "type")]
    pub kind: String,
    /// Fonksiyon tanımı.
    pub function: ChatToolFunction,
}

/// Fonksiyon tanımı: ad + açıklama + JSON Schema parametreleri.
#[derive(Debug, Clone, Deserialize)]
pub struct ChatToolFunction {
    /// Fonksiyon adı.
    pub name: String,
    /// Modele sunulan açıklama (OpenAI'da opsiyonel).
    #[serde(default)]
    pub description: Option<String>,
    /// JSON Schema (2020-12) parametre objesi; yoksa `{}` kabul edilir.
    #[serde(default)]
    pub parameters: Option<serde_json::Value>,
}

/// Non-stream yanıt gövdesi.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ChatCompletionResponse {
    /// `chatcmpl-…` biçiminde tekil kimlik.
    pub id: String,
    /// Sabit `"chat.completion"`.
    pub object: &'static str,
    /// Unix zaman damgası (saniye).
    pub created: u64,
    /// Sunucuda fiilen hizmet veren model.
    pub model: String,
    /// Seçenekler (v0: tek eleman).
    pub choices: Vec<ChatChoice>,
    /// Token muhasebesi.
    pub usage: ChatUsage,
}

/// Yanıt seçeneği.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ChatChoice {
    /// Seçenek indeksi (v0: 0).
    pub index: u32,
    /// Assistant mesajı.
    pub message: ChatResponseMessage,
    /// Bitiş nedeni: `stop` | `tool_calls` | `length` | `content_filter`.
    pub finish_reason: String,
}

/// Yanıt assistant mesajı.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ChatResponseMessage {
    /// Sabit `"assistant"`.
    pub role: &'static str,
    /// Metin içerik; salt tool çağrılı turlarda `null`.
    pub content: Option<String>,
    /// Modelin talep ettiği tool çağrıları.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ChatResponseToolCall>>,
}

/// Yanıt tool çağrısı.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ChatResponseToolCall {
    /// Çağrı kimliği.
    pub id: String,
    /// Sabit `"function"`.
    #[serde(rename = "type")]
    pub kind: &'static str,
    /// Çağrılan fonksiyon.
    pub function: ChatFunctionCallOut,
}

/// Yanıt fonksiyon çağrısı (`arguments` yine ham JSON metni).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ChatFunctionCallOut {
    /// Fonksiyon adı.
    pub name: String,
    /// Ham JSON argüman metni.
    pub arguments: String,
}

/// Kullanım ölçüleri (OpenAI üçlüsü).
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, Default)]
pub struct ChatUsage {
    /// Prompt token sayısı.
    pub prompt_tokens: u64,
    /// Üretilen token sayısı.
    pub completion_tokens: u64,
    /// `prompt_tokens + completion_tokens`.
    pub total_tokens: u64,
}

/// SSE veri çerçevesi gövdesi (`chat.completion.chunk`).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ChatChunk {
    /// Chunk'lar arasında sabit `chatcmpl-…` kimliği.
    pub id: String,
    /// Sabit `"chat.completion.chunk"`.
    pub object: &'static str,
    /// Unix zaman damgası (saniye; istek başına sabit).
    pub created: u64,
    /// Model kimliği (Start olayı varsa sunucudan güncellenir).
    pub model: String,
    /// Delta taşıyan seçenekler (genelde tek eleman).
    pub choices: Vec<ChatChunkChoice>,
    /// Yalnız son çerçevede taşınan kullanım ölçüsü.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<ChatUsage>,
}

/// Chunk seçeneği: `delta` + varsa `finish_reason`.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ChatChunkChoice {
    /// Seçenek indeksi (v0: 0).
    pub index: u32,
    /// Artımsal içerik.
    pub delta: ChatDelta,
    /// Bitiş nedeni; ara chunk'larda `null`.
    pub finish_reason: Option<String>,
}

/// Artımsal delta. Alanlar yalnız doluysa yazılır.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct ChatDelta {
    /// Yalnız ilk chunk'ta `"assistant"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<&'static str>,
    /// Metin parçası.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// Muhakeme parçası (OpenAI-standard-üstü; vLLM uyumlu `reasoning_content`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    /// Artımsal tool çağrıları.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ChatChunkToolCall>>,
}

/// Chunk içindeki artımsal tool çağrısı.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ChatChunkToolCall {
    /// Çağrı sırası (aynı indeksli parçalar birleşir).
    pub index: usize,
    /// Çağrı kimliği (ilk parçada gelir).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Sabit `"function"`; id/ad parçası varsa yazılır.
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<&'static str>,
    /// Ad + argüman parçaları.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub function: Option<ChatFunctionCallDelta>,
}

/// Chunk fonksiyon çağrısı parçası (`arguments` artımsal JSON metnidir).
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct ChatFunctionCallDelta {
    /// Fonksiyon adı (ilk parçada).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Argüman metni parçası.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
}

/// `GET /v1/models` yanıt gövdesi.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ModelListResponse {
    /// Model girdileri.
    pub data: Vec<ModelEntry>,
}

/// Tek model girdisi.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ModelEntry {
    /// Model kimliği.
    pub id: String,
    /// Sabit `"model"`.
    pub object: &'static str,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use serde_json::json;

    use super::*;

    #[test]
    fn request_parses_minimal_body() {
        let req: ChatCompletionRequest =
            serde_json::from_value(json!({"model": "gpt-4o-mini", "messages": []})).unwrap();
        assert_eq!(req.model, "gpt-4o-mini");
        assert!(!req.stream);
        assert!(req.tools.is_empty());
        assert!(req.max_tokens.is_none());
    }

    #[test]
    fn request_tolerates_unknown_fields_and_extra_message_fields() {
        let req: ChatCompletionRequest = serde_json::from_value(json!({
            "model": "m", "messages": [{"role": "user", "content": "selam", "top_p": 9}],
            "n": 3, "stream_options": {"include_usage": true}, "top_p": 0.5
        }))
        .unwrap();
        assert_eq!(req.messages.len(), 1);
        assert_eq!(req.messages[0].role, "user");
    }

    #[test]
    fn request_requires_model_and_messages_fields() {
        let missing_model: Result<ChatCompletionRequest, _> =
            serde_json::from_value(json!({"messages": []}));
        assert!(missing_model.is_err());
        let missing_messages: Result<ChatCompletionRequest, _> =
            serde_json::from_value(json!({"model": "m"}));
        assert!(missing_messages.is_err());
    }

    #[test]
    fn response_message_omits_absent_tool_calls() {
        let message = ChatResponseMessage {
            role: "assistant",
            content: Some("merhaba".to_string()),
            tool_calls: None,
        };
        let value = serde_json::to_value(&message).unwrap();
        assert!(value.get("tool_calls").is_none());
        assert_eq!(value["role"], json!("assistant"));
    }

    #[test]
    fn chunk_serializes_only_filled_delta_fields() {
        let chunk = ChatChunk {
            id: "chatcmpl-1".to_string(),
            object: "chat.completion.chunk",
            created: 1,
            model: "m".to_string(),
            choices: vec![ChatChunkChoice {
                index: 0,
                delta: ChatDelta {
                    content: Some("a".to_string()),
                    ..ChatDelta::default()
                },
                finish_reason: None,
            }],
            usage: None,
        };
        let value = serde_json::to_value(&chunk).unwrap();
        let delta = &value["choices"][0]["delta"];
        assert_eq!(delta, &json!({"content": "a"}));
        assert!(value.get("usage").is_none());
    }
}
