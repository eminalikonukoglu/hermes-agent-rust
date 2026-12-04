//! Canonical conversation roles.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Canonical participant role of a [`crate::Message`].
///
/// The wire spelling follows the OpenAI vocabulary (`system`, `developer`,
/// `user`, `assistant`, `tool`); provider adapters translate to their own
/// protocol vocabulary when needed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Persistent instructions standing outside the conversation.
    System,
    /// Provider-specific instruction overlay (OpenAI o-series `developer` role).
    Developer,
    /// End-user input.
    User,
    /// Model output.
    Assistant,
    /// Tool result fed back to the model.
    Tool,
}

impl Role {
    /// Lowercase wire spelling of the role.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Developer => "developer",
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Tool => "tool",
        }
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn role_serde_uses_snake_case() {
        let pairs = [
            (Role::System, "\"system\""),
            (Role::Developer, "\"developer\""),
            (Role::User, "\"user\""),
            (Role::Assistant, "\"assistant\""),
            (Role::Tool, "\"tool\""),
        ];
        for (role, wire) in pairs {
            assert_eq!(serde_json::to_string(&role).unwrap(), wire);
            assert_eq!(serde_json::from_str::<Role>(wire).unwrap(), role);
        }
    }

    #[test]
    fn role_serde_rejects_unknown_spelling() {
        assert!(serde_json::from_str::<Role>("\"wizard\"").is_err());
    }

    #[test]
    fn role_display_matches_wire_spelling() {
        assert_eq!(Role::Tool.to_string(), "tool");
        assert_eq!(Role::Assistant.as_str(), "assistant");
    }
}
