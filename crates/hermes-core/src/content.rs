//! Message content blocks and tool calls.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Payload bytes for binary content blocks: inline base64 or a remote URL.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MediaData {
    /// Inline base64-encoded bytes.
    Base64 {
        /// The base64 payload.
        data: String,
    },
    /// URL reference the provider is expected to fetch.
    Url {
        /// The remote URL.
        url: String,
    },
}

/// One typed piece of message content (provider-agnostic superset).
///
/// The serde representation uses an externally visible `type` tag, e.g.
/// `{"type":"text","text":"hi"}`, so transcripts stay readable on disk.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    /// Plain UTF-8 text.
    Text {
        /// The text payload.
        text: String,
    },
    /// Image content; only produced when the provider declares vision support.
    Image {
        /// MIME type, e.g. `image/png`.
        media_type: String,
        /// The image bytes or URL.
        data: MediaData,
    },
    /// Audio content.
    Audio {
        /// MIME type, e.g. `audio/wav`.
        media_type: String,
        /// The audio bytes or URL.
        data: MediaData,
    },
    /// Provider/vendor-specific payload carried without interpretation
    /// (parity: `provider_data` / `extensions` in the provider design doc).
    Extension {
        /// Vendor namespace, e.g. `"anthropic"`.
        vendor: String,
        /// Opaque vendor payload.
        payload: serde_json::Value,
    },
}

impl ContentBlock {
    /// Convenience constructor for a text block.
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }

    /// Returns the text payload when this block is [`ContentBlock::Text`].
    #[must_use]
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text { text } => Some(text),
            _ => None,
        }
    }
}

impl fmt::Display for ContentBlock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text { text } => f.write_str(text),
            Self::Image { .. } | Self::Audio { .. } => f.write_str("<media>"),
            Self::Extension { vendor, .. } => write!(f, "<extension:{vendor}>"),
        }
    }
}

/// A single tool invocation requested by the model.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ToolCall {
    /// Canonical protocol id (`tool_call_id` / `tool_use_id`).
    pub id: String,
    /// Tool name as presented to the model.
    pub name: String,
    /// Raw JSON object text of the arguments (kept unparsed, base-hermes parity).
    pub arguments: String,
}

impl ToolCall {
    /// Builds a call from raw JSON argument text.
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        arguments: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            arguments: arguments.into(),
        }
    }

    /// Builds a call from a JSON value, serializing it to argument text.
    ///
    /// # Errors
    /// Returns the serialization error if `value` cannot be rendered as JSON
    /// text (practically only for non-string-key maps).
    pub fn from_json(
        id: impl Into<String>,
        name: impl Into<String>,
        value: &serde_json::Value,
    ) -> serde_json::Result<Self> {
        Ok(Self {
            id: id.into(),
            name: name.into(),
            arguments: serde_json::to_string(value)?,
        })
    }

    /// Parses the stored argument text as JSON.
    ///
    /// # Errors
    /// Returns the parse error when the arguments are not valid JSON.
    pub fn parse_arguments(&self) -> serde_json::Result<serde_json::Value> {
        serde_json::from_str(&self.arguments)
    }

    /// Parses the stored argument text into a typed value (serde validation).
    ///
    /// # Errors
    /// Returns the deserialization error when the arguments do not fit `T`.
    pub fn arguments_as<T: serde::de::DeserializeOwned>(&self) -> serde_json::Result<T> {
        serde_json::from_str(&self.arguments)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use serde_json::json;

    #[test]
    fn text_block_json_shape_is_tagged() {
        let block = ContentBlock::text("hi");
        let value = serde_json::to_value(&block).unwrap();
        assert_eq!(value, json!({"type": "text", "text": "hi"}));
    }

    #[test]
    fn content_block_round_trips_every_variant() {
        let blocks = vec![
            ContentBlock::text("hello"),
            ContentBlock::Image {
                media_type: "image/png".into(),
                data: MediaData::Base64 {
                    data: "aGVsbG8=".into(),
                },
            },
            ContentBlock::Audio {
                media_type: "audio/wav".into(),
                data: MediaData::Url {
                    url: "https://example.test/a.wav".into(),
                },
            },
            ContentBlock::Extension {
                vendor: "anthropic".into(),
                payload: json!({"signature": "sig"}),
            },
        ];
        let serialized = serde_json::to_string(&blocks).unwrap();
        let deserialized: Vec<ContentBlock> = serde_json::from_str(&serialized).unwrap();
        assert_eq!(deserialized, blocks);
    }

    #[test]
    fn tool_call_argument_helpers() {
        let call = ToolCall::from_json("call-1", "read_file", &json!({"path": "a.txt"})).unwrap();
        assert_eq!(call.parse_arguments().unwrap(), json!({"path": "a.txt"}));
        let typed: std::collections::BTreeMap<String, String> = call.arguments_as().unwrap();
        assert_eq!(typed["path"], "a.txt");

        let broken = ToolCall::new("call-2", "x", "{not json");
        assert!(broken.parse_arguments().is_err());
    }

    #[test]
    fn content_block_display_summarizes_media() {
        assert_eq!(
            ContentBlock::Extension {
                vendor: "acme".into(),
                payload: json!(1)
            }
            .to_string(),
            "<extension:acme>"
        );
        assert_eq!(ContentBlock::text("plain").to_string(), "plain");
    }
}
