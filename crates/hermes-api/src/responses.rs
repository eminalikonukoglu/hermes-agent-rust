//! `POST /v1/responses` — OpenAI Responses API (v0 alt küme).
//!
//! Bu modül Responses API'nin *wire yüzeyidir*: istek tipleri, çekirdek
//! [`CompletionRequest`]e çeviri, yanıt objesi üretimi ve SSE event
//! çerçeveleri. Anlamsal çekirdek (messages/tools/usage) ADR 0005 gereği
//! `hermes-core`'dadır; buradaki tipler görünüm katmanıdır.
//!
//! ## v0 kapsam kararları (bilinçli sadeleştirmeler)
//!
//! - **Input:** dizge kısayolu + `message` / `function_call` /
//!   `function_call_output` item'ları (tool döngüsü replay'i için yeterli
//!   küme). Bilinmeyen item tipi toleranslı yok sayılmaz: tool döngüsünü
//!   sessizce kaybetmekten kurtulmak için **400** döner.
//! - **`tool_choice`:** `auto` / `none` / `required` / `{"type":"function",
//!   "name":…}`. Çekirdek [`CompletionRequest`] `tool_choice` taşımadığından
//!   (entegratör notu: core'a alan eklenmesi istenir) semantiği burada
//!   uygulanır: `none` → tool listesi çekirdek isteğinden düşürülür;
//!   `required`/specific → tool listesi boşsa ya da ad listede yoksa 400.
//! - **SSE akışı:** `response.created` → metin/argüman deltalari →
//!   `response.completed` (nihai response objesi + usage). Ara
//!   `*_done`/`in_progress` eventleri üretilmez (istemciler zorunlu
//!   görmez); akış **`[DONE]` çerçevesiyle KAPANMAZ** — Chat Completions'ın
//!   aksine Responses API terminal damgası `response.completed`'dir.
//!   Akış-içi hata → `response.failed` (sadece bir kez), akış terminal
//!   olayı ([`StreamEvent::Finish`]) almadan biterse de `response.failed`.
//! - **usage muhasebesi:** non-stream'de [`CompletionResponse::usage`]dan,
//!   akışta [`StreamEvent::Finish`]in usage'ından dolar (`input_tokens`,
//!   `output_tokens`, `total_tokens` + `cached_tokens`/`reasoning_tokens`
//!   kırılımları).
//! - **Item id'leri deterministiktir** (`msg_0`, `fc_{index}`): golden
//!   testlerde çerçeve biçimi zamana/makineye bağlı olmaz. `resp_…`
//!   anahtar id'si isteğe özgü üretilir.

use std::collections::BTreeMap;

use hermes_core::{
    CompletionRequest, CompletionResponse, ContentBlock, Message, Role, ToolCall, ToolSpec, Usage,
};
use serde::{Deserialize, Serialize};

use crate::error::ApiError;

/// Çekirdek `Message` kısayolu.
fn core_message(role: Role, text: String) -> Message {
    Message {
        role,
        content: vec![ContentBlock::text(text)],
        tool_calls: None,
        tool_call_id: None,
        name: None,
        id: None,
    }
}

// ---------------------------------------------------------------------------
// İstek wire tipleri
// ---------------------------------------------------------------------------

/// `POST /v1/responses` istek gövdesi (v0 alt küme; bilinmeyen alanlar
/// toleranslı yok sayılır).
#[derive(Debug, Clone, Deserialize)]
pub struct ResponsesRequest {
    /// Hedef model kimliği (zorunlu; boşsa 400).
    pub model: String,
    /// Girdi: dizge kısayolu veya item dizisi.
    pub input: ResponsesInput,
    /// Sistem/developer yönergesi; ilk system mesajı olarak öne eklenir.
    #[serde(default)]
    pub instructions: Option<String>,
    /// `true` ise yanıt `text/event-stream` olarak akar.
    #[serde(default)]
    pub stream: bool,
    /// Modele sunulacak araçlar (Responses biçimi: düz fonksiyon objeleri).
    #[serde(default)]
    pub tools: Vec<ResponsesTool>,
    /// Araç seçim politikası (`auto`/`none`/`required`/fonksiyon seçimi).
    #[serde(default)]
    pub tool_choice: Option<ResponsesToolChoice>,
    /// Üretilen token üst sınırı.
    pub max_output_tokens: Option<u32>,
    /// Örnekleme sıcaklığı.
    pub temperature: Option<f32>,
}

/// `input` alanı: dizge kısayolu veya item dizisi.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum ResponsesInput {
    /// `"selam"` biçimli kısayol.
    Text(String),
    /// Yapılandırılmış item dizisi.
    Items(Vec<ResponsesInputItem>),
}

/// Yapılandırılmış input item'ı.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResponsesInputItem {
    /// Sohbet mesajı.
    Message {
        /// Rol: `user` | `assistant` | `system` | `developer`.
        role: String,
        /// İçerik: dizge veya content-part dizisi.
        content: ResponsesContent,
    },
    /// Geçmiş assistant tool çağrısı (replay).
    FunctionCall {
        /// Çağrı kimliği (tool-result eşlemesi için).
        call_id: Option<String>,
        /// Çağrılan fonksiyon.
        name: String,
        /// Ham JSON argüman metni.
        arguments: Option<String>,
    },
    /// Tool sonucu (replay): `call_id`'ye bağlı çıktı.
    FunctionCallOutput {
        /// Hangi çağrının sonucu.
        call_id: String,
        /// Çıktı metni (dizge olmayan JSON'lar kompakt metne düzleştirilir).
        output: Option<serde_json::Value>,
    },
    /// Bilinmeyen item tipi: **400** döner (tool döngüsü sessizce
    /// kaybedilmez; v0 bilinçli kararı — bkz. modül dokümanı).
    #[serde(other)]
    Unknown,
}

/// Mesaj içeriği: dizge veya content-part dizisi.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum ResponsesContent {
    /// `"metin"` kısayolu.
    Text(String),
    /// Content-part dizisi.
    Parts(Vec<ResponsesContentPart>),
}

/// Tek content-part (Responses biçimi).
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResponsesContentPart {
    /// Kullanıcı-kanalı metni.
    InputText {
        /// Metin gövde.
        text: String,
    },
    /// Asistan-kanalı metni (geçmiş turn replay'i).
    OutputText {
        /// Metin gövde.
        text: String,
    },
    /// Tanınmayan part tipi → 400 (v0 metin-kümesi dışı).
    #[serde(other)]
    Unknown,
}

/// Responses araç tanımı: düz fonksiyon objesi (Chat'ten farklı olarak
/// `function` zarfı yoktur).
#[derive(Debug, Clone, Deserialize)]
pub struct ResponsesTool {
    /// Sabit `"function"` (v0; diğer tipler 400).
    #[serde(rename = "type")]
    pub kind: String,
    /// Fonksiyon adı.
    pub name: String,
    /// Modele sunulan açıklama.
    #[serde(default)]
    pub description: Option<String>,
    /// JSON Schema parametre objesi; yoksa `{}` kabul edilir.
    #[serde(default)]
    pub parameters: Option<serde_json::Value>,
}

/// `tool_choice` değeri: mod dizgesi ya da belirli fonksiyon seçimi.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum ResponsesToolChoice {
    /// `auto` | `none` | `required`.
    Mode(ToolChoiceMode),
    /// `{"type": "function", "name": "…"}`.
    Function(ToolChoiceFunction),
}

/// `tool_choice` mod dizgeleri.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ToolChoiceMode {
    /// Model karar verir (varsayılan).
    Auto,
    /// Hiç tool çağrılamaz; istek tool'suz iletilir.
    None,
    /// Model en az bir tool çağırmalıdır.
    Required,
}

/// Belirli fonksiyon seçimi.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolChoiceFunction {
    /// Sabit `"function"`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Seçilen fonksiyon adı.
    pub name: String,
}

// ---------------------------------------------------------------------------
// İstek → çekirdek çevirisi
// ---------------------------------------------------------------------------

/// Responses isteğini çekirdek [`CompletionRequest`]'e çevirir.
///
/// # Hatalar
/// Boş model/input, bilinmeyen rol/part/item tipi, `tool_choice` çelişkileri
/// → [`ApiError::bad_request`] (400).
pub fn to_core_responses_request(
    request: &ResponsesRequest,
) -> Result<CompletionRequest, ApiError> {
    if request.model.trim().is_empty() {
        return Err(ApiError::bad_request("`model` alanı zorunludur"));
    }

    let mut messages: Vec<Message> = Vec::new();
    if let Some(instructions) = &request.instructions {
        messages.push(core_message(Role::System, instructions.clone()));
    }
    match &request.input {
        ResponsesInput::Text(text) => messages.push(core_message(Role::User, text.clone())),
        ResponsesInput::Items(items) => {
            for item in items {
                push_input_item(&mut messages, item)?;
            }
        }
    }
    if messages.is_empty() {
        return Err(ApiError::bad_request("`input` en az bir mesaj içermelidir"));
    }

    let mut tools = Vec::with_capacity(request.tools.len());
    for tool in &request.tools {
        tools.push(parse_tool(tool)?);
    }

    // `tool_choice` muhasebesi: çekirdek isteğin tool kümesi üzerinde uygulanır.
    if let Some(choice) = &request.tool_choice {
        apply_tool_choice(choice, &tools)?;
        if matches!(choice, ResponsesToolChoice::Mode(ToolChoiceMode::None)) {
            tools.clear(); // none: model hiç tool görmez (katman düzeyinde uygulama)
        }
    }

    Ok(CompletionRequest {
        model: request.model.clone(),
        messages,
        tools,
        temperature: request.temperature,
        max_output_tokens: request.max_output_tokens,
        response_schema: None,
        trace_id: None,
    })
}

/// Tek input item'ını mesaj(ler)a ekler.
fn push_input_item(messages: &mut Vec<Message>, item: &ResponsesInputItem) -> Result<(), ApiError> {
    match item {
        ResponsesInputItem::Message { role, content } => {
            let role = parse_responses_role(role)?;
            let text = content_text(content)?;
            messages.push(core_message(role, text));
            Ok(())
        }
        ResponsesInputItem::FunctionCall {
            call_id,
            name,
            arguments,
        } => {
            let call = ToolCall {
                id: call_id.clone().unwrap_or_default(),
                name: name.clone(),
                arguments: arguments.clone().unwrap_or_default(),
            };
            messages.push(Message {
                role: Role::Assistant,
                content: Vec::new(),
                tool_calls: Some(vec![call]),
                tool_call_id: None,
                name: None,
                id: None,
            });
            Ok(())
        }
        ResponsesInputItem::FunctionCallOutput { call_id, output } => {
            let text = match output {
                Some(serde_json::Value::String(text)) => text.clone(),
                Some(other) => other.to_string(),
                None => String::new(),
            };
            messages.push(Message {
                role: Role::Tool,
                content: vec![ContentBlock::text(text)],
                tool_calls: None,
                tool_call_id: Some(call_id.clone()),
                name: None,
                id: None,
            });
            Ok(())
        }
        ResponsesInputItem::Unknown => Err(ApiError::bad_request(
            "desteklenmeyen input item tipi (v0: message, function_call, function_call_output)",
        )),
    }
}

/// Responses rol yazısını çekirdek [`Role`]'e çözer (`tool` input item
/// olarak ayrı taşındığından kabul edilmez).
fn parse_responses_role(role: &str) -> Result<Role, ApiError> {
    match role {
        "system" => Ok(Role::System),
        "developer" => Ok(Role::Developer),
        "user" => Ok(Role::User),
        "assistant" => Ok(Role::Assistant),
        other => Err(ApiError::bad_request(format!(
            "bilinmeyen input role: `{other}`"
        ))),
    }
}

/// İçeriği tek metne birleştirir (part sırası korunur).
fn content_text(content: &ResponsesContent) -> Result<String, ApiError> {
    match content {
        ResponsesContent::Text(text) => Ok(text.clone()),
        ResponsesContent::Parts(parts) => {
            let mut text = String::new();
            for part in parts {
                match part {
                    ResponsesContentPart::InputText { text: fragment }
                    | ResponsesContentPart::OutputText { text: fragment } => {
                        text.push_str(fragment);
                    }
                    ResponsesContentPart::Unknown => {
                        return Err(ApiError::bad_request(
                            "desteklenmeyen content part tipi (v0: input_text, output_text)",
                        ));
                    }
                }
            }
            Ok(text)
        }
    }
}

/// Responses tool tanımını çekirdek [`ToolSpec`]'e çevirir.
fn parse_tool(tool: &ResponsesTool) -> Result<ToolSpec, ApiError> {
    if tool.kind != "function" {
        return Err(ApiError::bad_request(format!(
            "desteklenmeyen tool tipi: `{}` (v0: yalnız `function`)",
            tool.kind
        )));
    }
    let parameters = match &tool.parameters {
        None | Some(serde_json::Value::Null) => serde_json::json!({}),
        Some(value) if value.is_object() => value.clone(),
        Some(_) => return Err(ApiError::bad_request("`parameters` bir JSON objesi olmalı")),
    };
    Ok(ToolSpec {
        name: tool.name.clone(),
        description: tool.description.clone().unwrap_or_default(),
        parameters,
    })
}

/// `tool_choice` sözleşmesini doğrular (none'un tool düşürmesi çağıranın işi).
fn apply_tool_choice(choice: &ResponsesToolChoice, tools: &[ToolSpec]) -> Result<(), ApiError> {
    match choice {
        ResponsesToolChoice::Mode(ToolChoiceMode::Auto) => Ok(()),
        ResponsesToolChoice::Mode(ToolChoiceMode::None) => Ok(()),
        ResponsesToolChoice::Mode(ToolChoiceMode::Required) => {
            if tools.is_empty() {
                return Err(ApiError::bad_request(
                    "`tool_choice: \"required\"` en az bir tool gerektirir",
                ));
            }
            Ok(())
        }
        ResponsesToolChoice::Function(function) => {
            if tools.is_empty() {
                return Err(ApiError::bad_request(
                    "`tool_choice` fonksiyon seçimi tools listesi boşken yapılamaz",
                ));
            }
            if tools.iter().any(|tool| tool.name == function.name) {
                Ok(())
            } else {
                Err(ApiError::bad_request(format!(
                    "`tool_choice` fonksiyonu tool listesinde yok: `{}`",
                    function.name
                )))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Yanıt objesi
// ---------------------------------------------------------------------------

/// Responses kullanım kırılımı (usage muhasebesi; PLAN §3 "token accounting").
#[derive(Debug, Clone, Serialize, PartialEq, Eq, Default)]
pub struct ResponsesUsage {
    /// Prompt token sayısı (cache okumaları dahil).
    pub input_tokens: u64,
    /// Input kırılımı.
    pub input_tokens_details: InputTokensDetails,
    /// Üretilen token sayısı (reasoning dahil).
    pub output_tokens: u64,
    /// Output kırılımı.
    pub output_tokens_details: OutputTokensDetails,
    /// `input_tokens + output_tokens`.
    pub total_tokens: u64,
}

/// Input kırılımı.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, Default)]
pub struct InputTokensDetails {
    /// Cache'ten okunan token.
    pub cached_tokens: u64,
}

/// Output kırılımı.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, Default)]
pub struct OutputTokensDetails {
    /// Reasoning (düşünme) token'ı.
    pub reasoning_tokens: u64,
}

/// Çekirdek [`Usage`] → Responses usage objesi.
#[must_use]
pub const fn usage_object(usage: Usage) -> ResponsesUsage {
    ResponsesUsage {
        input_tokens: usage.input_tokens,
        input_tokens_details: InputTokensDetails {
            cached_tokens: usage.cache_read_tokens,
        },
        output_tokens: usage.output_tokens,
        output_tokens_details: OutputTokensDetails {
            reasoning_tokens: usage.reasoning_tokens,
        },
        total_tokens: usage.total(),
    }
}

/// Çıktı metin parçası (`output_text` content bloğu).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct OutputTextContent {
    /// Sabit `"output_text"`.
    #[serde(rename = "type")]
    pub kind: &'static str,
    /// Metin gövde.
    pub text: String,
    /// Ek açıklamalar (v0: her zaman boş).
    pub annotations: Vec<serde_json::Value>,
}

/// Yanıt output item'ı (v0: message + function_call).
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResponsesOutputItem {
    /// Asistan mesajı.
    Message {
        /// Deterministik item kimliği (`msg_0`).
        id: String,
        /// Sabit `"assistant"`.
        role: &'static str,
        /// Sabit `"completed"`.
        status: &'static str,
        /// Metin blokları.
        content: Vec<OutputTextContent>,
    },
    /// Modelin talep ettiği tool çağrısı.
    FunctionCall {
        /// Deterministik item kimliği (`fc_{index}`).
        id: String,
        /// İstemcinin tool-result'ta geri taşıyacağı çağrı kimliği.
        call_id: String,
        /// Çağrılan fonksiyon.
        name: String,
        /// Ham JSON argüman metni.
        arguments: String,
    },
}

/// Akış-içi/yanıt hatası gövdesi (`response.failed` içi `error` alanı).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ResponsesError {
    /// Makine-okur kod.
    pub code: String,
    /// İnsan-okur açıklama.
    pub message: String,
}

/// `/v1/responses` yanıt objesi (`object: "response"`).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ResponsesResponseBody {
    /// `resp_…` biçiminde tekil kimlik.
    pub id: String,
    /// Sabit `"response"`.
    pub object: &'static str,
    /// Unix zaman damgası (saniye).
    pub created_at: u64,
    /// `in_progress` | `completed` | `failed`.
    pub status: &'static str,
    /// Sunucuda fiilen hizmet veren model (Start bildirimi varsa gerçek).
    pub model: String,
    /// Çıktı item'ları (v0: message/function_call).
    pub output: Vec<ResponsesOutputItem>,
    /// İstekteki `tool_choice` yansıması (yoksa `"auto"`).
    pub tool_choice: serde_json::Value,
    /// Token muhasebesi; `in_progress`/`failed` fazında `None`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<ResponsesUsage>,
    /// Akış hatası; yalnız `failed` fazında doludur.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ResponsesError>,
}

impl ResponsesResponseBody {
    /// `response.created` fazındaki obje: boş output, usage yok.
    #[must_use]
    pub fn in_progress(
        id: &str,
        created_at: u64,
        model: &str,
        tool_choice: serde_json::Value,
    ) -> Self {
        Self {
            id: id.to_owned(),
            object: "response",
            created_at,
            status: "in_progress",
            model: model.to_owned(),
            output: Vec::new(),
            tool_choice,
            usage: None,
            error: None,
        }
    }

    /// Non-stream tamamlama: çekirdek yanıttan `completed` obje kurar.
    #[must_use]
    pub fn from_completion(
        id: &str,
        created_at: u64,
        requested_model: &str,
        outcome: &CompletionResponse,
        tool_choice: serde_json::Value,
    ) -> Self {
        let mut response = Self::in_progress(id, created_at, requested_model, tool_choice);
        response.model = outcome
            .model
            .clone()
            .unwrap_or_else(|| requested_model.to_owned());
        response.status = "completed";
        response.output = output_items_from(outcome);
        response.usage = Some(usage_object(outcome.usage));
        response
    }

    /// Akış kapanışındaki `completed` obje (assembler birikimi + usage).
    #[must_use]
    pub fn completed_from_stream(
        id: &str,
        created_at: u64,
        model: &str,
        text: Option<String>,
        calls: &[AssembledCall],
        usage: Usage,
        tool_choice: serde_json::Value,
    ) -> Self {
        let mut response = Self::in_progress(id, created_at, model, tool_choice);
        response.status = "completed";
        if let Some(text) = text {
            response.output.push(ResponsesOutputItem::Message {
                id: message_item_id(),
                role: "assistant",
                status: "completed",
                content: vec![OutputTextContent {
                    kind: "output_text",
                    text,
                    annotations: Vec::new(),
                }],
            });
        }
        for call in calls {
            response.output.push(ResponsesOutputItem::FunctionCall {
                id: call.item_id.clone(),
                call_id: call.id.clone(),
                name: call.name.clone(),
                arguments: call.arguments.clone(),
            });
        }
        response.usage = Some(usage_object(usage));
        response
    }

    /// `failed` fazındaki obje.
    #[must_use]
    pub fn failed_from(mut self, code: impl Into<String>, message: impl Into<String>) -> Self {
        self.status = "failed";
        self.error = Some(ResponsesError {
            code: code.into(),
            message: message.into(),
        });
        self
    }
}

/// Çekirdek yanıtın çıktı item'ları (non-stream).
fn output_items_from(outcome: &CompletionResponse) -> Vec<ResponsesOutputItem> {
    let mut items = Vec::new();
    if !outcome.content.is_empty() {
        items.push(ResponsesOutputItem::Message {
            id: message_item_id(),
            role: "assistant",
            status: "completed",
            content: vec![OutputTextContent {
                kind: "output_text",
                text: outcome.content.clone(),
                annotations: Vec::new(),
            }],
        });
    }
    for call in &outcome.tool_calls {
        items.push(ResponsesOutputItem::FunctionCall {
            id: function_item_id(0),
            call_id: call.id.clone(),
            name: call.name.clone(),
            arguments: call.arguments.clone(),
        });
    }
    items
}

/// Deterministik message item id (v0: tek mesaj → `msg_0`).
#[must_use]
pub fn message_item_id() -> String {
    "msg_0".to_owned()
}

/// İstekteki `tool_choice` değerini yanıt objesine yansıtılacak JSON'a
/// çevirir (`None` → `"auto"`). Responses sözleşmesi istemcinin seçimi
/// görebilmesini ister; çekirdek isteğe taşınmayan politika bu yüzden
/// burada yankılanır.
#[must_use]
pub fn echoed_tool_choice(choice: Option<&ResponsesToolChoice>) -> serde_json::Value {
    choice.map_or_else(
        || serde_json::json!("auto"),
        |value| serde_json::to_value(value).unwrap_or_else(|_| serde_json::json!("auto")),
    )
}

/// Deterministik function_call item id (`fc_{index}`).
#[must_use]
pub fn function_item_id(index: usize) -> String {
    format!("fc_{index}")
}

// ---------------------------------------------------------------------------
// SSE akışı
// ---------------------------------------------------------------------------

/// Akışta birikmiş tek tool çağrısı.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssembledCall {
    /// Deterministik item id (`fc_{index}`).
    pub item_id: String,
    /// Çağrı kimliği (ilk parçadan; yoksa item id).
    pub id: String,
    /// Fonksiyon adı (ilk parçadan).
    pub name: String,
    /// Birleşen argüman metni.
    pub arguments: String,
    /// `output_item.added` yayımlandı mı?
    pub announced: bool,
}

/// Akış birikimi: metin + tool çağrı parçaları → nihai output item'ları.
#[derive(Debug, Default)]
pub struct ResponsesStreamAssembler {
    /// Birleşen metin.
    text: String,
    /// En az bir metin parçası geldi mi?
    text_seen: bool,
    /// `index → çağrı` birikimi.
    calls: BTreeMap<usize, AssembledCall>,
}

impl ResponsesStreamAssembler {
    /// Boş birikim.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Metin parçası ekler.
    pub fn push_text(&mut self, delta: &str) {
        self.text.push_str(delta);
        self.text_seen = true;
    }

    /// Tool çağrı parçası ekler; `output_item.added` gerekip gerekmediğini
    /// döndürür (ilk parça anı). `arguments_fragment: None` çerçeve
    /// üretmez, yalnız id/ad günceller.
    pub fn push_tool_fragment(
        &mut self,
        index: usize,
        id: Option<&str>,
        name: Option<&str>,
        arguments_fragment: Option<&str>,
    ) -> bool {
        let call = self.calls.entry(index).or_insert_with(|| AssembledCall {
            item_id: function_item_id(index),
            id: function_item_id(index),
            name: String::new(),
            arguments: String::new(),
            announced: false,
        });
        if let Some(id) = id {
            call.id = id.to_owned();
        }
        if let Some(name) = name {
            call.name = name.to_owned();
        }
        if let Some(fragment) = arguments_fragment {
            call.arguments.push_str(fragment);
        }
        !call.announced
    }

    /// `output_item.added` damgasını basar (bir kez).
    pub fn mark_announced(&mut self, index: usize) {
        if let Some(call) = self.calls.get_mut(&index) {
            call.announced = true;
        }
    }

    /// Çağrının anlık bilgisi (delta çerçeveleri için).
    #[must_use]
    pub fn call(&self, index: usize) -> Option<&AssembledCall> {
        self.calls.get(&index)
    }

    /// Nihai çıktı: metin varsa message item, ardından çağrılar.
    #[must_use]
    pub fn finished(&self) -> (Option<String>, Vec<AssembledCall>) {
        let text = self.text_seen.then(|| self.text.clone());
        (text, self.calls.values().cloned().collect())
    }
}

/// Responses SSE event yazıcısı: her event `{type, sequence_number, …}`
/// biçimindedir ve `data: {…}\n\n` çerçevesine yazılır. Sayaç 0'dan başlar
/// ve her eventte bir artar.
#[derive(Debug, Default)]
pub struct ResponsesEventWriter {
    sequence: u64,
}

impl ResponsesEventWriter {
    /// Sıra 0'dan başlayan yazıcı.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Event gövdesine `type` + `sequence_number` damgası basıp SSE
    /// çerçevesine yazar.
    fn frame(&mut self, event_type: &'static str, payload: serde_json::Value) -> String {
        let mut event = payload;
        if let Some(object) = event.as_object_mut() {
            object.insert("type".to_owned(), serde_json::Value::from(event_type));
            object.insert(
                "sequence_number".to_owned(),
                serde_json::Value::from(self.sequence),
            );
        }
        self.sequence += 1;
        format!("data: {event}\n\n")
    }

    /// `response.created` — akış açılışı (in_progress, boş output).
    pub fn created(&mut self, response: &ResponsesResponseBody) -> String {
        self.frame(
            "response.created",
            serde_json::json!({ "response": response }),
        )
    }

    /// `response.output_text.delta`.
    pub fn text_delta(&mut self, delta: &str) -> String {
        self.frame(
            "response.output_text.delta",
            serde_json::json!({
                "item_id": message_item_id(),
                "output_index": 0,
                "content_index": 0,
                "delta": delta,
            }),
        )
    }

    /// `response.reasoning_summary_text.delta` (reasoning akışı).
    pub fn reasoning_delta(&mut self, delta: &str) -> String {
        self.frame(
            "response.reasoning_summary_text.delta",
            serde_json::json!({
                "item_id": message_item_id(),
                "output_index": 0,
                "summary_index": 0,
                "delta": delta,
            }),
        )
    }

    /// `response.output_item.added` — yeni tool çağrı item'ının duyurusu.
    pub fn function_call_added(&mut self, call: &AssembledCall) -> String {
        self.frame(
            "response.output_item.added",
            serde_json::json!({
                "output_index": 0,
                "item": {
                    "type": "function_call",
                    "id": call.item_id,
                    "call_id": call.id,
                    "name": call.name,
                    "arguments": "",
                    "status": "in_progress",
                },
            }),
        )
    }

    /// `response.function_call_arguments.delta`.
    pub fn function_arguments_delta(&mut self, call: &AssembledCall, delta: &str) -> String {
        self.frame(
            "response.function_call_arguments.delta",
            serde_json::json!({
                "item_id": call.item_id,
                "output_index": 0,
                "delta": delta,
            }),
        )
    }

    /// `response.completed` — akış kapanışı (nihai obje + usage).
    pub fn completed(&mut self, response: &ResponsesResponseBody) -> String {
        self.frame(
            "response.completed",
            serde_json::json!({ "response": response }),
        )
    }

    /// `response.failed` — akış-içi hata kapanışı (`[DONE]` yoktur).
    pub fn failed(&mut self, response: &ResponsesResponseBody) -> String {
        self.frame(
            "response.failed",
            serde_json::json!({ "response": response }),
        )
    }

    /// Terminal olayı almadan kapanan akış için standart hata çerçevesi.
    pub fn premature_close(&mut self, base: &ResponsesResponseBody) -> String {
        let failed = base
            .clone()
            .failed_from("api_error", "backend akışı terminal olayı olmadan kapandı");
        self.failed(&failed)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use hermes_core::StopReason;
    use serde_json::json;

    use super::*;

    fn request_from(value: serde_json::Value) -> ResponsesRequest {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn string_input_and_instructions_map_to_messages() {
        let request = request_from(json!({
            "model": "gpt-5-mini",
            "instructions": "kısa cevap ver",
            "input": "selam"
        }));
        let core = to_core_responses_request(&request).unwrap();
        assert_eq!(core.model, "gpt-5-mini");
        assert_eq!(core.messages.len(), 2);
        assert_eq!(core.messages[0].role, Role::System);
        assert_eq!(core.messages[0].text(), "kısa cevap ver");
        assert_eq!(core.messages[1].role, Role::User);
        assert_eq!(core.messages[1].text(), "selam");
    }

    #[test]
    fn tool_loop_items_replay_as_messages() {
        let request = request_from(json!({
            "model": "m",
            "input": [
                {"type": "message", "role": "user", "content": "dosyayı oku"},
                {"type": "function_call", "call_id": "call-9", "name": "read_file",
                 "arguments": "{\"path\":\"a.txt\"}"},
                {"type": "function_call_output", "call_id": "call-9", "output": "içerik"},
                {"type": "message", "role": "assistant",
                 "content": [{"type": "output_text", "text": "bitti"}]}
            ]
        }));
        let core = to_core_responses_request(&request).unwrap();
        assert_eq!(core.messages.len(), 4);
        let calls = core.messages[1].tool_calls().unwrap();
        assert_eq!(calls[0].id, "call-9");
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(core.messages[2].role, Role::Tool);
        assert_eq!(core.messages[2].tool_call_id.as_deref(), Some("call-9"));
        assert_eq!(core.messages[3].text(), "bitti");
    }

    #[test]
    fn tool_choice_semantics_are_enforced_at_the_layer() {
        // none: tools çekirdek isteğe hiç geçmez.
        let none = request_from(json!({
            "model": "m",
            "input": "selam",
            "tools": [{"type": "function", "name": "read_file", "parameters": {}}],
            "tool_choice": "none"
        }));
        let core = to_core_responses_request(&none).unwrap();
        assert!(core.tools.is_empty());

        // required: tools boşken 400.
        let required =
            request_from(json!({"model": "m", "input": "selam", "tool_choice": "required"}));
        assert!(to_core_responses_request(&required).is_err());

        // specific: ad listede yoksa 400.
        let specific = request_from(json!({
            "model": "m",
            "input": "selam",
            "tools": [{"type": "function", "name": "read_file", "parameters": {}}],
            "tool_choice": {"type": "function", "name": "write_file"}
        }));
        let error = to_core_responses_request(&specific).unwrap_err();
        assert!(error.message().contains("tool_choice"));

        // specific: listede varsa kabul.
        let specific_ok = request_from(json!({
            "model": "m",
            "input": "selam",
            "tools": [{"type": "function", "name": "read_file", "parameters": {}}],
            "tool_choice": {"type": "function", "name": "read_file"}
        }));
        assert!(to_core_responses_request(&specific_ok).is_ok());
    }

    #[test]
    fn unknown_input_items_are_rejected_not_silently_dropped() {
        let request = request_from(json!({
            "model": "m",
            "input": [{"type": "web_search_call", "query": "hermes"}]
        }));
        let error = to_core_responses_request(&request).unwrap_err();
        assert!(error.message().contains("desteklenmeyen input item tipi"));
    }

    #[test]
    fn usage_object_carries_breakdowns() {
        let usage = usage_object(Usage {
            input_tokens: 10,
            output_tokens: 5,
            reasoning_tokens: 2,
            cache_read_tokens: 4,
            ..Usage::default()
        });
        let value = serde_json::to_value(&usage).unwrap();
        assert_eq!(value["input_tokens"], json!(10));
        assert_eq!(value["input_tokens_details"]["cached_tokens"], json!(4));
        assert_eq!(value["output_tokens"], json!(5));
        assert_eq!(value["output_tokens_details"]["reasoning_tokens"], json!(2));
        assert_eq!(value["total_tokens"], json!(15));
    }

    #[test]
    fn non_stream_response_object_matches_official_shape() {
        let outcome = CompletionResponse {
            content: "Merhaba dünya".to_owned(),
            tool_calls: vec![ToolCall::new("call-1", "read_file", "{}")],
            stop_reason: StopReason::ToolCalls,
            usage: Usage {
                input_tokens: 7,
                output_tokens: 3,
                ..Usage::default()
            },
            model: Some("served-model".to_owned()),
        };
        let response = ResponsesResponseBody::from_completion(
            "resp_1",
            42,
            "requested-model",
            &outcome,
            json!("auto"),
        );
        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(value["object"], json!("response"));
        assert_eq!(value["status"], json!("completed"));
        assert_eq!(value["model"], json!("served-model"));
        assert_eq!(value["output"][0]["type"], json!("message"));
        assert_eq!(
            value["output"][0]["content"][0]["type"],
            json!("output_text")
        );
        assert_eq!(value["output"][1]["type"], json!("function_call"));
        assert_eq!(value["output"][1]["call_id"], json!("call-1"));
        assert_eq!(value["usage"]["total_tokens"], json!(10));
    }

    #[test]
    fn sse_writer_frames_are_typed_and_sequential() {
        let mut writer = ResponsesEventWriter::new();
        let base = ResponsesResponseBody::in_progress("resp_1", 1, "m", json!("auto"));

        let created = writer.created(&base);
        let created_value: serde_json::Value =
            serde_json::from_str(created.trim_start_matches("data: ").trim_end()).unwrap();
        assert_eq!(created_value["type"], json!("response.created"));
        assert_eq!(created_value["sequence_number"], json!(0));
        assert_eq!(created_value["response"]["status"], json!("in_progress"));
        assert!(created.ends_with("\n\n"));

        let delta = writer.text_delta("Mer");
        let delta_value: serde_json::Value =
            serde_json::from_str(delta.trim_start_matches("data: ").trim_end()).unwrap();
        assert_eq!(delta_value["type"], json!("response.output_text.delta"));
        assert_eq!(delta_value["sequence_number"], json!(1));
        assert_eq!(delta_value["item_id"], json!("msg_0"));
        assert_eq!(delta_value["delta"], json!("Mer"));
    }

    #[test]
    fn assembler_merges_fragments_into_final_output() {
        let mut assembler = ResponsesStreamAssembler::new();
        assembler.push_text("Mer");
        assembler.push_text("haba");

        let first =
            assembler.push_tool_fragment(0, Some("call-7"), Some("read_file"), Some("{\"p\""));
        assert!(first, "ilk parça output_item.added gerektirir");
        assembler.mark_announced(0);
        let again = assembler.push_tool_fragment(0, None, None, Some(":1}"));
        assert!(!again, "devam parçası duyuru gerektirmez");

        let (text, calls) = assembler.finished();
        assert_eq!(text.as_deref(), Some("Merhaba"));
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call-7");
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].arguments, "{\"p\":1}");
        assert_eq!(calls[0].item_id, "fc_0");

        let response = ResponsesResponseBody::completed_from_stream(
            "resp_1",
            1,
            "m",
            text,
            &calls,
            Usage::default(),
            json!("auto"),
        );
        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(value["status"], json!("completed"));
        assert_eq!(value["output"][0]["type"], json!("message"));
        assert_eq!(value["output"][1]["id"], json!("fc_0"));
    }
}
