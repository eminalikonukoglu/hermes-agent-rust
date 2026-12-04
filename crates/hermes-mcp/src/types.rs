//! MCP protokol (spec: 2025-06-18) anlamlı tipleri: el sıkışma, araç
//! listesi/çağrısı, kaynak listesi ve içerik blokları.
//!
//! Tel üzerindeki alan adları spec'teki `camelCase` biçimidir (`inputSchema`,
//! `isError`, `nextCursor`, …); Rust alan adları `snake_case` kalır ve serde
//! rename'i köprü kurar. İstemci ve sunucu bu tipleri paylaşır; zarf katmanı
//! [`crate::rpc`]'ta yaşar.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// İstemcinin konuşabildiği MCP protokol sürümü.
pub const PROTOCOL_VERSION: &str = "2025-06-18";

/// Bir tarafın kendini tanıtan zarf (`clientInfo` / `serverInfo`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Implementation {
    /// Ürün adı (ör. `"hermes"`).
    pub name: String,
    /// Ürün sürümü.
    pub version: String,
}

/// İstemci yetenek beyanı (v0: alan yok; ileride `roots`, `sampling` eklenir).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientCapabilities {}

/// Sunucu yetenek beyanı: yalnızca bildirilen bölümler telde görünür.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerCapabilities {
    /// `tools/*` desteği.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<ToolsCapability>,
    /// `resources/*` desteği.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<ResourcesCapability>,
}

impl ServerCapabilities {
    /// Yalnızca araç desteği bildiren yetenek kümesi.
    #[must_use]
    pub fn tools_only() -> Self {
        Self {
            tools: Some(ToolsCapability::default()),
            resources: None,
        }
    }

    /// Araç + kaynak desteği bildiren yetenek kümesi.
    #[must_use]
    pub fn tools_and_resources() -> Self {
        Self {
            tools: Some(ToolsCapability::default()),
            resources: Some(ResourcesCapability::default()),
        }
    }
}

/// `tools` yetenek bölümü (`listChanged`: sunucu liste değişimini bildirir).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolsCapability {
    /// Sunucu `notifications/tools/list_changed` gönderebilir mi.
    #[serde(default)]
    pub list_changed: bool,
}

/// `resources` yetenek bölümü.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourcesCapability {
    /// Abonelik (`resources/subscribe`) desteği.
    #[serde(default)]
    pub subscribe: bool,
    /// Liste değişim bildirimi desteği.
    #[serde(default)]
    pub list_changed: bool,
}

/// İstemci → sunucu `initialize` isteği.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeParams {
    /// İstemcinin konuşabildiği protokol sürümü.
    pub protocol_version: String,
    /// İstemci yetenekleri.
    #[serde(default)]
    pub capabilities: ClientCapabilities,
    /// İstemci ürün bilgisi.
    pub client_info: Implementation,
}

/// Sunucu → istemci `initialize` yanıtı.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeResult {
    /// Sunucunun seçtiği protokol sürümü.
    pub protocol_version: String,
    /// Sunucu yetenekleri.
    #[serde(default)]
    pub capabilities: ServerCapabilities,
    /// Sunucu ürün bilgisi.
    pub server_info: Implementation,
    /// İnsan-okur kullanım talimatı (opsiyonel).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
}

/// `ping` yanıtı: spec gereği boş nesne.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PingResult {}

/// Sunucunun sunduğu bir araç (name + JSON Schema'lı girdi tanımı).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDescription {
    /// Provider-safe araç adı (`^[A-Za-z0-9_-]{1,64}$` parity).
    pub name: String,
    /// Görüntüleme başlığı (opsiyonel).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// İnsan/.modelo-okur açıklama (opsiyonel).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Girdi parametrelerinin JSON Schema 2020-12 nesnesi.
    pub input_schema: Value,
}

/// `tools/list` yanıt sayfası.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolsPage {
    /// Bu sayfadaki araçlar.
    #[serde(default)]
    pub tools: Vec<ToolDescription>,
    /// Sayfalama imleci; daha fazla sayfa varsa dolu gelir.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// `tools/call` isteğinin params bölümü.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallToolParams {
    /// Çağrılacak araç adı.
    pub name: String,
    /// Aracın JSON girdisi; eksikse boş nesne kabul edilir.
    #[serde(default = "default_arguments")]
    pub arguments: Value,
}

/// `arguments` alanının serde varsayılanı: boş JSON nesnesi
/// (`Value::default()` `Null` döndürdüğü için açık üretici gerekir).
fn default_arguments() -> Value {
    Value::Object(serde_json::Map::new())
}

/// MCP içerik bloğu: bir çağrı sonucunun parçaları.
///
/// `Json` varyantı spec'in `structuredContent` örtüsüne denk gelen pratik
/// uzantıdır; bazı sunucular yapılandırılmış sonucu content olarak taşır.
/// Tanınmayan tipler [`McpContent::Other`]'a düşer (ileri uyumluluk).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum McpContent {
    /// Düz metin.
    Text {
        /// Metin gövde.
        text: String,
    },
    /// Görsel.
    Image {
        /// MIME türü (ör. `image/png`).
        #[serde(rename = "mimeType")]
        mime_type: String,
        /// base64 gövde.
        data: String,
    },
    /// Ses.
    Audio {
        /// MIME türü (ör. `audio/wav`).
        #[serde(rename = "mimeType")]
        mime_type: String,
        /// base64 gövde.
        data: String,
    },
    /// Yapılandırılmış JSON gövde (uzantı).
    #[serde(rename = "json")]
    Json {
        /// JSON gövde.
        data: Value,
    },
    /// Tanınmayan içerik tipi; istemci kırılmaz, ham gösterime düşer.
    #[serde(other)]
    Other,
}

impl McpContent {
    /// Metin bloğu üretir.
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }

    /// Metin görünümü: `Text` gövdesi, `Json` için compact JSON, diğerleri
    /// için yer tutucu.
    #[must_use]
    pub fn as_display_text(&self) -> String {
        match self {
            Self::Text { text } => text.clone(),
            Self::Json { data } => data.to_string(),
            Self::Image { mime_type, .. } | Self::Audio { mime_type, .. } => {
                format!("<{mime_type} içeriği>")
            }
            Self::Other => "<tanınmayan içerik>".to_owned(),
        }
    }
}

/// `tools/list` / `resources/list` istek params bölümü: sayfalama imleci.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListCursor {
    /// Sayfalama imleci (opsiyonel).
    #[serde(default)]
    pub cursor: Option<String>,
}

/// `tools/call` sonucu.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallToolResult {
    /// İçerik blokları (boş olabilir).
    #[serde(default)]
    pub content: Vec<McpContent>,
    /// Yapılandırılmış sonuç (spec `structuredContent`; opsiyonel).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured_content: Option<Value>,
    /// true ise araç iş kuralı hatasıyla döndü (protokol hatası değildir).
    #[serde(default)]
    pub is_error: bool,
}

impl CallToolResult {
    /// Başarılı metin sonucu.
    #[must_use]
    pub fn from_text(text: impl Into<String>) -> Self {
        Self {
            content: vec![McpContent::text(text)],
            structured_content: None,
            is_error: false,
        }
    }

    /// Tüm metin bloklarını yeni satırla birleştirir.
    #[must_use]
    pub fn joined_text(&self) -> String {
        self.content
            .iter()
            .map(McpContent::as_display_text)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// İçerik tamamen metin (ve/veya boş) mı? `Json`/medya blokları
    /// karışınca false döner; adaptör o zaman tam gövdeyi JSON taşır.
    #[must_use]
    pub fn is_text_only(&self) -> bool {
        self.content
            .iter()
            .all(|content| matches!(content, McpContent::Text { .. }))
    }
}

/// Sunucunun sunduğu bir kaynak.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Resource {
    /// Kaynak URI'si (ör. `file:///…`, `postgres://…`).
    pub uri: String,
    /// Kaynak adı.
    pub name: String,
    /// Görüntüleme başlığı (opsiyonel).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Açıklama (opsiyonel).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// MIME türü (opsiyonel).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
}

/// `resources/list` yanıt sayfası.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourcesPage {
    /// Bu sayfadaki kaynaklar.
    #[serde(default)]
    pub resources: Vec<Resource>,
    /// Sayfalama imleci (opsiyonel).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use serde_json::json;

    #[test]
    fn wire_names_are_camel_case() {
        let tool = ToolDescription {
            name: "read_file".into(),
            title: None,
            description: Some("Bir dosyayı okur".into()),
            input_schema: json!({"type": "object"}),
        };
        let line = serde_json::to_string(&tool).unwrap();
        assert!(line.contains(r#""inputSchema""#));
        assert!(!line.contains("input_schema"));

        let result = CallToolResult::from_text("merhaba");
        let line = serde_json::to_string(&result).unwrap();
        assert!(line.contains(r#""isError":false"#));
        assert!(line.contains(r#""type":"text""#));
    }

    #[test]
    fn tool_description_round_trips() {
        let tool = ToolDescription {
            name: "web_search".into(),
            title: Some("Web Arama".into()),
            description: Some("Web'de arar".into()),
            input_schema: json!({
                "type": "object",
                "properties": {"query": {"type": "string"}},
                "required": ["query"]
            }),
        };
        let back: ToolDescription =
            serde_json::from_str(&serde_json::to_string(&tool).unwrap()).unwrap();
        assert_eq!(back, tool);
    }

    #[test]
    fn capabilities_skip_unset_sections() {
        let caps = ServerCapabilities::tools_only();
        let value = serde_json::to_value(&caps).unwrap();
        assert_eq!(value, json!({"tools": {"listChanged": false}}));

        let both = ServerCapabilities::tools_and_resources();
        let value = serde_json::to_value(&both).unwrap();
        assert_eq!(
            value,
            json!({"tools": {"listChanged": false}, "resources": {"listChanged": false, "subscribe": false}})
        );
    }

    #[test]
    fn initialize_exchange_round_trips() {
        let params = InitializeParams {
            protocol_version: PROTOCOL_VERSION.into(),
            capabilities: ClientCapabilities::default(),
            client_info: Implementation {
                name: "hermes".into(),
                version: "0.1.0".into(),
            },
        };
        let value = serde_json::to_value(&params).unwrap();
        assert_eq!(
            value,
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "hermes", "version": "0.1.0"}
            })
        );

        let result = InitializeResult {
            protocol_version: PROTOCOL_VERSION.into(),
            capabilities: ServerCapabilities::tools_only(),
            server_info: Implementation {
                name: "demo".into(),
                version: "0.1.0".into(),
            },
            instructions: Some("kısa talimat".into()),
        };
        let back: InitializeResult =
            serde_json::from_str(&serde_json::to_string(&result).unwrap()).unwrap();
        assert_eq!(back, result);
    }

    #[test]
    fn call_tool_result_text_helpers() {
        let result = CallToolResult {
            content: vec![McpContent::text("satır 1"), McpContent::text("satır 2")],
            structured_content: None,
            is_error: false,
        };
        assert_eq!(result.joined_text(), "satır 1\nsatır 2");
        assert!(result.is_text_only());

        let mixed = CallToolResult {
            content: vec![McpContent::text("x"), McpContent::Json { data: json!(1) }],
            structured_content: None,
            is_error: false,
        };
        assert!(!mixed.is_text_only());

        let unknown: McpContent = serde_json::from_str(r#"{"type":"future_block"}"#).unwrap();
        assert_eq!(unknown, McpContent::Other);
        assert_eq!(unknown.as_display_text(), "<tanınmayan içerik>");
    }

    #[test]
    fn pages_deserialize_missing_fields_as_defaults() {
        let page: ToolsPage = serde_json::from_value(json!({"tools": []})).unwrap();
        assert!(page.tools.is_empty());
        assert!(page.next_cursor.is_none());

        let page: ResourcesPage = serde_json::from_value(json!({})).unwrap();
        assert!(page.resources.is_empty());
    }

    #[test]
    fn call_tool_params_defaults_arguments_to_empty_object() {
        let params: CallToolParams = serde_json::from_value(json!({"name": "echo"})).unwrap();
        assert_eq!(params.arguments, json!({}));
    }
}
