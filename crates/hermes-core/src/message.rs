//! The canonical message type shared by agent, providers and tools.

use crate::{
    content::{ContentBlock, ToolCall},
    error::CoreError,
    ids::MessageId,
    role::Role,
};
use serde::{Deserialize, Serialize};

/// A single conversation message in the canonical, provider-agnostic model.
///
/// Content is carried as an ordered list of [`ContentBlock`]s so multimodal
/// payloads travel unescaped; provider adapters flatten this to their wire
/// format. Optional fields deserialize with defaults so stored transcripts
/// keep loading as the struct grows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    /// Stable identifier when the caller assigned one (persistence, correlation).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<MessageId>,
    /// Participant role.
    pub role: Role,
    /// Ordered content blocks.
    #[serde(default)]
    pub content: Vec<ContentBlock>,
    /// Tool calls issued by an assistant message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    /// For [`Role::Tool`] messages: the id of the tool call this message answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Optional display name of the author (OpenAI `name` field parity).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl Message {
    /// Empty message for incremental construction.
    #[must_use]
    pub fn new(role: Role) -> Self {
        Self {
            role,
            ..Self::default()
        }
    }

    /// Single-text user message.
    #[must_use]
    pub fn user(text: impl Into<String>) -> Self {
        Self::from_blocks(Role::User, vec![ContentBlock::text(text)])
    }

    /// Single-text assistant message.
    #[must_use]
    pub fn assistant_text(text: impl Into<String>) -> Self {
        Self::from_blocks(Role::Assistant, vec![ContentBlock::text(text)])
    }

    /// Assistant message that only issues tool calls (empty content).
    #[must_use]
    pub fn assistant_tool_calls(calls: Vec<ToolCall>) -> Self {
        Self {
            tool_calls: Some(calls),
            ..Self::from_blocks(Role::Assistant, Vec::new())
        }
    }

    /// Tool result answering the given tool-call id with plain text.
    #[must_use]
    pub fn tool_result(call_id: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            tool_call_id: Some(call_id.into()),
            ..Self::from_blocks(Role::Tool, vec![ContentBlock::text(text)])
        }
    }

    /// System (or developer when passed explicitly) instruction message.
    #[must_use]
    pub fn system(text: impl Into<String>) -> Self {
        Self::from_blocks(Role::System, vec![ContentBlock::text(text)])
    }

    /// Strict typed constructor.
    ///
    /// # Errors
    /// - [`CoreError::EmptyContent`] when `text` is empty.
    /// - [`CoreError::InvalidRole`] when `role` is [`Role::Tool`] (tool
    ///   messages must be built with [`Message::tool_result`]).
    pub fn from_role_text(role: Role, text: impl Into<String>) -> Result<Self, CoreError> {
        let text = text.into();
        if text.is_empty() {
            return Err(CoreError::EmptyContent);
        }
        if role == Role::Tool {
            return Err(CoreError::InvalidRole(role));
        }
        Ok(Self::from_blocks(role, vec![ContentBlock::text(text)]))
    }

    /// Concatenated text of all [`ContentBlock::Text`] blocks.
    #[must_use]
    pub fn text(&self) -> String {
        self.content
            .iter()
            .filter_map(ContentBlock::as_text)
            .collect::<String>()
    }

    /// Tool calls issued by this message, if any.
    #[must_use]
    pub fn tool_calls(&self) -> Option<&[ToolCall]> {
        self.tool_calls.as_deref()
    }

    fn from_blocks(role: Role, content: Vec<ContentBlock>) -> Self {
        Self {
            id: None,
            role,
            content,
            tool_calls: None,
            tool_call_id: None,
            name: None,
        }
    }
}

impl Default for Message {
    fn default() -> Self {
        Self {
            id: None,
            role: Role::User,
            content: Vec::new(),
            tool_calls: None,
            tool_call_id: None,
            name: None,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use serde_json::json;

    #[test]
    fn helpers_build_expected_roles() {
        let user = Message::user("hi");
        assert_eq!(user.role, Role::User);
        assert_eq!(user.text(), "hi");

        let assistant = Message::assistant_text("hello");
        assert_eq!(assistant.role, Role::Assistant);
        assert_eq!(assistant.text(), "hello");

        let tool = Message::tool_result("call-1", "result body");
        assert_eq!(tool.role, Role::Tool);
        assert_eq!(tool.tool_call_id.as_deref(), Some("call-1"));
        assert_eq!(tool.text(), "result body");

        let calls = vec![ToolCall::new("call-1", "read_file", "{}")];
        let issuing = Message::assistant_tool_calls(calls);
        assert_eq!(issuing.role, Role::Assistant);
        assert_eq!(issuing.tool_calls().unwrap()[0].name, "read_file");
        assert!(issuing.content.is_empty());
    }

    #[test]
    fn message_json_round_trip() {
        let original = Message::user("ping");
        let json = serde_json::to_string(&original).unwrap();
        assert_eq!(serde_json::from_str::<Message>(&json).unwrap(), original);
    }

    #[test]
    fn message_tool_exchange_round_trip() {
        let exchange = vec![
            Message::assistant_tool_calls(vec![ToolCall::new(
                "call-9",
                "write_file",
                r#"{"path":"a.txt"}"#,
            )]),
            Message::tool_result("call-9", "written"),
        ];
        let json = serde_json::to_string(&exchange).unwrap();
        let back: Vec<Message> = serde_json::from_str(&json).unwrap();
        assert_eq!(back, exchange);

        let value = serde_json::from_str::<serde_json::Value>(&json).unwrap();
        assert_eq!(value[0]["tool_calls"][0]["name"], json!("write_file"));
        assert_eq!(value[1]["tool_call_id"], json!("call-9"));
        assert_eq!(value[1]["role"], json!("tool"));
    }

    #[test]
    fn message_deserializes_minimal_json_with_defaults() {
        let msg: Message = serde_json::from_str(r#"{"role":"assistant"}"#).unwrap();
        assert_eq!(msg.role, Role::Assistant);
        assert!(msg.content.is_empty());
        assert!(msg.tool_calls.is_none());
    }

    #[test]
    fn strict_constructor_validates() {
        let ok = Message::from_role_text(Role::System, "be brief").unwrap();
        assert_eq!(ok.role, Role::System);

        assert_eq!(
            Message::from_role_text(Role::User, ""),
            Err(CoreError::EmptyContent)
        );
        assert_eq!(
            Message::from_role_text(Role::Tool, "not allowed"),
            Err(CoreError::InvalidRole(Role::Tool))
        );
    }

    #[test]
    fn message_text_joins_multiple_text_blocks() {
        let msg = Message {
            content: vec![
                ContentBlock::text("part one"),
                ContentBlock::text(" part two"),
            ],
            ..Message::default()
        };
        assert_eq!(msg.text(), "part one part two");
    }

    #[test]
    fn message_carries_optional_id_and_name() {
        let msg = Message {
            id: Some(MessageId::new()),
            name: Some("hermes".into()),
            ..Message::user("annotated")
        };
        let json = serde_json::to_value(&msg).unwrap();
        assert_eq!(json["name"], json!("hermes"));
        assert!(json["id"].is_string());

        let back: Message = serde_json::from_value(json).unwrap();
        assert_eq!(back, msg);
    }
}
