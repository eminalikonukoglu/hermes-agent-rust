//! ACP oturum tipleri: el sıkışma, `session/new`, `session/prompt`,
//! `session/cancel` ve `session/update` güncelleme blokları.
//!
//! Tel adları gerçek ACP spec'iyle hizalıdır: alan adları `camelCase`
//! (`sessionId`, `sessionUpdate`), `sessionUpdate` etiket değerleri
//! `snake_case` (`agent_message_chunk`, `tool_call`, `tool_call_update`).
//! v0 dar küme: güncelleme evreni `agent_message_chunk` / `tool_call` /
//! `tool_call_update` / `done`; prompt içeriği metin ağırlıklıdır ve
//! tanınmayan bloklar [`PromptBlock::Unknown`]'a düşer.

use serde::{Deserialize, Serialize};

/// ACP protokol sürümü (gerçek spec'te tamsayıdır; v1).
pub const PROTOCOL_VERSION: u32 = 1;

/// Sunucu method adları (JSON-RPC `method` alanı).
pub const METHOD_INITIALIZE: &str = "initialize";
/// Yeni oturum açma methodu.
pub const METHOD_SESSION_NEW: &str = "session/new";
/// Turn başlatma methodu.
pub const METHOD_SESSION_PROMPT: &str = "session/prompt";
/// Aktif turn'in iptal talebi (bildirim; yanıt beklenmez).
pub const METHOD_SESSION_CANCEL: &str = "session/cancel";
/// İstemci → sunucu akışındaki güncelleme bildirimi.
pub const METHOD_SESSION_UPDATE: &str = "session/update";

/// İstemci → ajan `initialize` isteği.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeParams {
    /// İstemcinin konuştuğu ACP sürümü.
    #[serde(default = "default_protocol_version")]
    pub protocol_version: u32,
    /// İstemci yetenekleri (v0: opak boş küme).
    #[serde(default)]
    pub client_capabilities: ClientCapabilities,
}

/// `u32` varsayılan üretici (1).
fn default_protocol_version() -> u32 {
    PROTOCOL_VERSION
}

/// İstemci yetenek beyanı (v0: alan yok; ileride `fs`, `terminal` eklenir).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientCapabilities {}

/// Ajan yetenek beyanı (v0: alan yok; ileride `loadSession`, `mcpServers`
/// ve auth methodları eklenir).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCapabilities {}

/// `initialize` yanıtı.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeResponse {
    /// Ajanın seçtiği ACP sürümü.
    pub protocol_version: u32,
    /// Ajan yetenekleri.
    #[serde(default)]
    pub agent_capabilities: AgentCapabilities,
}

/// `session/new` isteği.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewSessionParams {
    /// Çalışma dizini (opsiyonel; ajan desteklemiyorsa yok sayar).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// IDE tarafından bildirilen MCP sunucuları (v0'da opak taşınır ve
    /// yorumlanmaz; yorumlama Phase 3 kapsamıdır).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<serde_json::Value>,
}

/// `session/new` yanıtı.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewSessionResponse {
    /// Yeni oturumun kimliği.
    pub session_id: String,
}

/// Prompt içerik bloğu.
///
/// v0 metin ağırlıklıdır: `Text` yorumlanır, diğer blok tipleri (görsel,
/// kaynak bağlantısı, agent Thought…) [`PromptBlock::Unknown`]'a düşer ve
/// içeriği yorumlanmadan taşınır (ileri uyumluluk).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PromptBlock {
    /// Düz metin.
    Text {
        /// Metin gövde.
        text: String,
    },
    /// Tanınmayan blok tipi; istemci/ajan kırılmaz.
    #[serde(other)]
    Unknown,
}

impl PromptBlock {
    /// Metin bloğu üretir.
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }

    /// Bloğun metin görünümü (`Unknown` için yer tutucu).
    #[must_use]
    pub fn as_display_text(&self) -> String {
        match self {
            Self::Text { text } => text.clone(),
            Self::Unknown => "<bilinmeyen blok>".to_owned(),
        }
    }
}

/// `session/prompt` isteği.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptRequest {
    /// Hedef oturum.
    pub session_id: String,
    /// Prompt içerik blokları.
    pub prompt: Vec<PromptBlock>,
}

/// `session/cancel` bildirimi parametreleri (istemci → ajan).
///
/// ACP spec'inde `session/cancel` bir **bildirimdir**: yanıt üretilmez,
/// ajan aktif turn'i iptal edip akışı `done` damgasıyla kapatır.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelParams {
    /// İptal talebi taşıyan oturum.
    pub session_id: String,
}

/// Turn'un bitiş nedeni (gerçek ACP `stopReason` değerleri).
///
/// `Deserialize` elle yazılmıştır: bilinmeyen spec değerleri (ileri
/// sürümler) kırılmak yerine [`StopReason::Other`]'a düşer; serde'nin
/// `#[serde(other)]` özelliği yalnızca etiketli enum'larda geçerli olduğu
/// için düz (dizge) enum'da bu eşleme elle yapılır.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// Doğal turn sonu.
    EndTurn,
    /// Token bütçesi doldu.
    MaxTokens,
    /// Turn istek sayısı sınırına takıldı.
    MaxTurnRequests,
    /// Ajan isteği reddetti.
    Refusal,
    /// İstemci iptal etti.
    Cancelled,
    /// Spec'in gelecekte ekleyebileceği değerler için esnek kuyruk.
    Other,
}

impl<'de> Deserialize<'de> for StopReason {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Ok(match raw.as_str() {
            "end_turn" => Self::EndTurn,
            "max_tokens" => Self::MaxTokens,
            "max_turn_requests" => Self::MaxTurnRequests,
            "refusal" => Self::Refusal,
            "cancelled" => Self::Cancelled,
            // Bilinmeyen değerler esnek kuyruğa düşer (ileri uyumluluk).
            _ => Self::Other,
        })
    }
}

/// `session/prompt` yanıtı (tüm güncellemeler aktıktan sonra döner).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptResponse {
    /// Bitiş nedeni (opsiyonel; v0 ajanlar doldurabilir).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<StopReason>,
}

/// Ajan içeriği bloğu (istemciye giden güncellemelerde taşınır).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AcpContent {
    /// Düz metin.
    Text {
        /// Metin gövde.
        text: String,
    },
    /// Tanınmayan içerik tipi; alıcı kırılmaz.
    #[serde(other)]
    Unknown,
}

impl AcpContent {
    /// Metin bloğu üretir.
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }

    /// Metin gövdesi; `Text` değilse `None`.
    #[must_use]
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text { text } => Some(text),
            _ => None,
        }
    }
}

/// Araç güncellemesinin kategorisi (gerçek ACP `kind` değerleri).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallKind {
    /// Okuma etkisi (read, search).
    Read,
    /// Dosya düzenleme.
    Edit,
    /// Silme.
    Delete,
    /// Taşıma/ yeniden adlandırma.
    Move,
    /// Arama.
    Search,
    /// Komut çalıştırma.
    Execute,
    /// Düşünme/plan adımı.
    Think,
    /// Ağ çekme.
    Fetch,
    /// Diğer.
    Other,
}

/// Araç yürütme durumu (gerçek ACP `status` değerleri).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallStatus {
    /// Kuyruğa alındı.
    Pending,
    /// Yürütülüyor.
    InProgress,
    /// Tamamlandı.
    Completed,
    /// Hata ile bitti.
    Failed,
}

/// `session/update` bildiriminin params gövdesi.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateParams {
    /// Güncellemenin ait olduğu oturum.
    pub session_id: String,
    /// Güncelleme bloğu.
    pub update: SessionUpdate,
}

/// Ajanın istemciye aktardığı canlı güncelleme.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "sessionUpdate", rename_all = "snake_case")]
pub enum SessionUpdate {
    /// Asistan metin parçası.
    #[serde(rename_all = "camelCase")]
    AgentMessageChunk {
        /// İçerik bloğu.
        content: AcpContent,
    },
    /// Bir araç çağrısının başlangıcı.
    #[serde(rename_all = "camelCase")]
    ToolCall {
        /// Çağrı kimliği.
        tool_call_id: String,
        /// Araç adı.
        name: String,
        /// Etki kategorisi (opsiyonel).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kind: Option<ToolCallKind>,
        /// Durum (opsiyonel; eksikse `pending` varsayılır).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<ToolCallStatus>,
    },
    /// Var olan araç çağrısının güncellenmesi.
    #[serde(rename_all = "camelCase")]
    ToolCallUpdate {
        /// Çağrı kimliği.
        tool_call_id: String,
        /// Yeni durum (opsiyonel).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<ToolCallStatus>,
        /// Kısa insan-okur özet (opsiyonel).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// Turn akışının bitiş damgası (v0 uzantısı: gerçek ACP bunu
    /// `session/prompt` yanıtının `stopReason` alanıyla ifade eder; akışı
    /// bekleyen istemciler için burada da açık bir kapanış taşınır).
    #[serde(rename_all = "camelCase")]
    Done {
        /// Bitiş nedeni (opsiyonel).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stop_reason: Option<StopReason>,
    },
}

impl SessionUpdate {
    /// Metin parçası güncellemesi üretir.
    #[must_use]
    pub fn agent_message_chunk(text: impl Into<String>) -> Self {
        Self::AgentMessageChunk {
            content: AcpContent::text(text),
        }
    }

    /// Araç başlangıç güncellemesi.
    #[must_use]
    pub fn tool_call_started(tool_call_id: impl Into<String>, name: impl Into<String>) -> Self {
        Self::ToolCall {
            tool_call_id: tool_call_id.into(),
            name: name.into(),
            kind: None,
            status: Some(ToolCallStatus::InProgress),
        }
    }

    /// Araç durum güncellemesi.
    #[must_use]
    pub fn tool_call_status(
        tool_call_id: impl Into<String>,
        status: ToolCallStatus,
        message: Option<String>,
    ) -> Self {
        Self::ToolCallUpdate {
            tool_call_id: tool_call_id.into(),
            status: Some(status),
            message,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use serde_json::json;

    use super::*;

    #[test]
    fn session_update_wires_match_acp_spec_shapes() {
        let chunk = SessionUpdate::agent_message_chunk("selam");
        let value = serde_json::to_value(&chunk).unwrap();
        assert_eq!(
            value,
            json!({
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": "selam"}
            })
        );

        let tool_call = SessionUpdate::tool_call_started("tc-1", "read_file");
        let value = serde_json::to_value(&tool_call).unwrap();
        assert_eq!(
            value,
            json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "tc-1",
                "name": "read_file",
                "status": "in_progress"
            })
        );

        let done = SessionUpdate::Done {
            stop_reason: Some(StopReason::EndTurn),
        };
        let value = serde_json::to_value(&done).unwrap();
        assert_eq!(
            value,
            json!({"sessionUpdate": "done", "stopReason": "end_turn"})
        );
    }

    #[test]
    fn update_params_round_trips() {
        let params = UpdateParams {
            session_id: "s-1".into(),
            update: SessionUpdate::tool_call_status(
                "tc-1",
                ToolCallStatus::Failed,
                Some("dosya yok".into()),
            ),
        };
        let line = serde_json::to_string(&params).unwrap();
        assert!(line.contains(r#""sessionUpdate":"tool_call_update""#));
        let back: UpdateParams = serde_json::from_str(&line).unwrap();
        assert_eq!(back, params);
    }

    #[test]
    fn unknown_prompt_blocks_fall_back_without_breaking() {
        let blocks: Vec<PromptBlock> = serde_json::from_value(json!([
            {"type": "text", "text": "merhaba"},
            {"type": "image", "data": "…"},
            {"type": "future_block_kind"}
        ]))
        .unwrap();
        assert_eq!(blocks[0], PromptBlock::text("merhaba"));
        assert_eq!(blocks[1], PromptBlock::Unknown);
        assert_eq!(blocks[2], PromptBlock::Unknown);
        assert_eq!(blocks[2].as_display_text(), "<bilinmeyen blok>");
    }

    #[test]
    fn prompt_request_uses_camel_case_session_id() {
        let request = PromptRequest {
            session_id: "ses-9".into(),
            prompt: vec![PromptBlock::text("çalıştır")],
        };
        let value = serde_json::to_value(&request).unwrap();
        assert_eq!(
            value,
            json!({
                "sessionId": "ses-9",
                "prompt": [{"type": "text", "text": "çalıştır"}]
            })
        );
    }

    #[test]
    fn initialize_params_default_version_is_one() {
        let params: InitializeParams = serde_json::from_value(json!({})).unwrap();
        assert_eq!(params.protocol_version, PROTOCOL_VERSION);

        let response = InitializeResponse {
            protocol_version: PROTOCOL_VERSION,
            agent_capabilities: AgentCapabilities::default(),
        };
        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(
            value,
            json!({"protocolVersion": 1, "agentCapabilities": {}})
        );
    }

    #[test]
    fn stop_reason_reads_all_spec_values() {
        for raw in [
            "\"end_turn\"",
            "\"max_tokens\"",
            "\"max_turn_requests\"",
            "\"refusal\"",
            "\"cancelled\"",
        ] {
            let reason: StopReason = serde_json::from_str(raw).unwrap();
            assert_ne!(reason, StopReason::Other);
        }
        let reason: StopReason = serde_json::from_str("\"yeni_bir_sey\"").unwrap();
        assert_eq!(reason, StopReason::Other);
    }
}
