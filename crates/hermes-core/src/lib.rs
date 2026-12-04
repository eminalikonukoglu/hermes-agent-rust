//! Driver-independent core contracts for HERMES RUST: shared domain types
//! ([`Message`], [`ContentBlock`], [`Usage`], …) and the base traits
//! ([`ModelProvider`], [`Tool`]) every engine crate implements or consumes.
//!
//! This crate has no provider, browser or database dependency; heavier
//! abstractions live one layer up (`hermes-providers`, `hermes-tools`).

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod content;
pub mod error;
pub mod ids;
pub mod message;
pub mod provider;
pub mod role;
pub mod tool;

pub use content::{ContentBlock, MediaData, ToolCall};
pub use error::CoreError;
pub use ids::MessageId;
pub use message::Message;
pub use provider::{
    CompletionRequest, CompletionResponse, EventStream, ModelProvider, ProviderCapabilities,
    StopReason, StreamEvent, Usage,
};
pub use role::Role;
pub use tool::{
    RiskClass, Tool, ToolCategory, ToolDefinition, ToolExecContext, ToolOutput, ToolSpec,
};
