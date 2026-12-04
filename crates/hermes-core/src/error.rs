//! Crate-local error helpers.
//!
//! Trait signatures across HERMES use `anyhow::Result`; [`CoreError`] is the
//! small crate-internal contract-violation vocabulary. Because it implements
//! [`std::error::Error`], it converts into `anyhow::Error` with a plain `?`.

use crate::role::Role;
use thiserror::Error;

/// Contract violations raised by validating constructors in this crate.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CoreError {
    /// A constructor was given a role/content combination that cannot be
    /// represented on the wire (e.g. a bare text message with [`Role::Tool`]).
    #[error("invalid role `{0}` for this constructor")]
    InvalidRole(Role),
    /// A text-bearing constructor received empty content.
    #[error("message content must not be empty")]
    EmptyContent,
    /// A JSON Schema document (tool parameters, response schema) is malformed
    /// for its role.
    #[error("schema error: {0}")]
    SchemaError(String),
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn core_error_converts_into_anyhow() {
        let err: anyhow::Error = CoreError::EmptyContent.into();
        assert!(err.to_string().contains("must not be empty"));

        let err: anyhow::Error = CoreError::SchemaError("bad params".into()).into();
        assert!(err.to_string().contains("schema error: bad params"));
    }

    #[test]
    fn core_error_display_reports_invalid_role() {
        assert_eq!(
            CoreError::InvalidRole(Role::Tool).to_string(),
            "invalid role `tool` for this constructor"
        );
    }
}
