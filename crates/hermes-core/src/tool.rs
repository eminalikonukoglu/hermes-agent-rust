//! Tool abstraction: wire specs, registry definitions, risk classes and the
//! object-safe execution trait.

use crate::{content::ToolCall, error::CoreError};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// Default output-size cap when a definition does not override it
/// (v0 placeholder; tuning belongs to the tool registry layer).
pub const DEFAULT_MAX_RESULT_CHARS: usize = 20_000;

/// Wire-facing tool description handed to the model (provider-agnostic).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    /// Provider-safe tool name (`^[A-Za-z0-9_-]{1,64}$` parity).
    pub name: String,
    /// Human/model-readable description of the tool.
    pub description: String,
    /// JSON Schema (2020-12) object describing the accepted parameters;
    /// an empty object means "no parameters".
    pub parameters: Value,
}

impl ToolSpec {
    /// Builds a spec from name, description and a JSON-Schema parameters object.
    #[must_use]
    pub fn new(name: impl Into<String>, description: impl Into<String>, parameters: Value) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            parameters,
        }
    }
}

/// Coarse static risk class of a tool; the dynamic approval decision belongs
/// to the policy engine. Ordering is meaningful: higher class ⇒ stricter gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskClass {
    /// Pure reads: `read_file`, `search_files`, `web_search`.
    ReadOnly = 0,
    /// Reversible, not touching user data: `todo_list`, memory writes.
    Low = 1,
    /// Writes inside the workspace: `write_file`, `patch`.
    Medium = 2,
    /// Wide impact: terminal commands, file deletion, background processes.
    High = 3,
    /// `sudo`, secret access, out-of-allowlist network, `push`; approval required.
    Critical = 4,
}

/// Category of a tool (design-doc §5 table); used for registry statistics
/// and default limits, not for authorization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCategory {
    /// File read/write/search tools.
    Filesystem,
    /// Shell and process tools.
    Terminal,
    /// Browser automation tools.
    Browser,
    /// Web search/extract tools.
    Web,
    /// Git helpers.
    Git,
    /// Memory store tools.
    Memory,
    /// Subagent delegation.
    Delegation,
    /// Code execution kernels.
    Code,
    /// Host environment/diagnostics tools.
    System,
    /// Structured data (JSON/CSV/SQL) tools.
    Data,
    /// Messaging/communication tools.
    Communication,
}

/// Registry-side record describing a tool in full; the wire sees only the
/// [`ToolSpec`] projection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDefinition {
    /// Provider-safe tool name.
    pub name: String,
    /// Human/model-readable description.
    pub description: String,
    /// JSON Schema object for the parameters (derived from schemars for
    /// static tools; given by MCP/plugins for dynamic ones).
    pub parameters: Value,
    /// Category grouping for statistics and defaults.
    pub category: ToolCategory,
    /// Static approval baseline class.
    pub risk: RiskClass,
    /// `true` allows executor retry/memoization; `false` forbids auto-repeat.
    pub read_only: bool,
    /// Output character cap; exceeding it triggers truncate/spill upstream.
    pub max_result_chars: usize,
    /// Generic executor deadline floor; a call may ask for a longer timeout
    /// (parity: `deadline_floor`) but never shorter than this.
    pub default_timeout: Option<Duration>,
}

impl ToolDefinition {
    /// Validating constructor with conservative defaults
    /// (`category = System`, `risk = Medium`, `read_only = false`).
    ///
    /// # Errors
    /// [`CoreError::SchemaError`] when `parameters` is not a JSON object.
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        parameters: Value,
    ) -> Result<Self, CoreError> {
        if !parameters.is_object() {
            return Err(CoreError::SchemaError(
                "tool parameters must be a JSON object".into(),
            ));
        }
        Ok(Self {
            name: name.into(),
            description: description.into(),
            parameters,
            category: ToolCategory::System,
            risk: RiskClass::Medium,
            read_only: false,
            max_result_chars: DEFAULT_MAX_RESULT_CHARS,
            default_timeout: None,
        })
    }

    /// Overrides the category.
    #[must_use]
    pub const fn with_category(mut self, category: ToolCategory) -> Self {
        self.category = category;
        self
    }

    /// Overrides the risk class.
    #[must_use]
    pub const fn with_risk(mut self, risk: RiskClass) -> Self {
        self.risk = risk;
        self
    }

    /// Marks the tool read-only (eligible for retry/memoization).
    #[must_use]
    pub const fn with_read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    /// Overrides the output character cap.
    #[must_use]
    pub const fn with_max_result_chars(mut self, max_result_chars: usize) -> Self {
        self.max_result_chars = max_result_chars;
        self
    }

    /// Overrides the default executor deadline.
    #[must_use]
    pub const fn with_default_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.default_timeout = timeout;
        self
    }

    /// Wire-facing projection of this definition.
    #[must_use]
    pub fn spec(&self) -> ToolSpec {
        ToolSpec::new(
            self.name.clone(),
            self.description.clone(),
            self.parameters.clone(),
        )
    }
}

/// Per-call execution context handed to every tool invocation.
///
/// The executor builds it; tools consume it read-only. Cloning is cheap
/// (the cancellation token is refcounted).
#[derive(Debug, Clone, Default)]
pub struct ToolExecContext {
    /// Turn cancellation signal; every await point must honour it.
    pub cancellation: CancellationToken,
    /// Absolute deadline for this call, when the executor imposed one.
    pub deadline: Option<Instant>,
    /// Session correlation for tracing.
    pub session_id: Option<String>,
    /// Turn correlation for tracing.
    pub turn_id: Option<String>,
    /// Tool-call correlation (provider `tool_call_id`).
    pub call_id: Option<String>,
}

impl ToolExecContext {
    /// True once cancellation has been requested.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancellation.is_cancelled()
    }
}

/// Result of a single tool execution.
///
/// `Ok` carries a successful JSON body; the other variants never executed the
/// tool or represent surfaced failure — the agent loop renders them as the
/// tool-result content for the model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolOutput {
    /// Successful structured result body.
    Ok(Value),
    /// The tool ran and failed; payload is a model-friendly error body.
    Err(String),
    /// Not executed (superseded, missing dependency, restart repair…).
    Skipped(String),
    /// Refused by policy or approval flow.
    Denied(String),
}

impl ToolOutput {
    /// Successful JSON result.
    #[must_use]
    pub fn ok_json(value: Value) -> Self {
        Self::Ok(value)
    }

    /// Successful plain-text result wrapped as a JSON string value.
    #[must_use]
    pub fn ok_text(text: impl Into<String>) -> Self {
        Self::Ok(Value::String(text.into()))
    }

    /// True when the tool actually produced output.
    #[must_use]
    pub const fn is_success(&self) -> bool {
        matches!(self, Self::Ok(_))
    }
}

/// Object-safe interface every tool exposes to the executor.
///
/// Concrete tools live in `hermes-tool-*` crates and in `hermes-tools`
/// wrappers; this contract is what the scheduler/executor codes against.
#[async_trait]
pub trait Tool: Send + Sync {
    /// Frozen definition (name, schema, risk metadata) presented to the model.
    fn definition(&self) -> &ToolDefinition;

    /// Executes one call.
    ///
    /// Implementations must observe `ctx.cancellation` at every await point
    /// and may return any error; the executor converts failures into
    /// [`ToolOutput::Err`] bodies for the model.
    ///
    /// # Errors
    /// Any execution failure; shaping it into a tool-result body is upstream.
    async fn call(&self, call: &ToolCall, ctx: &ToolExecContext) -> anyhow::Result<ToolOutput>;
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use serde_json::json;

    #[test]
    fn risk_class_orders_from_read_only_to_critical() {
        let ascending = [
            RiskClass::ReadOnly,
            RiskClass::Low,
            RiskClass::Medium,
            RiskClass::High,
            RiskClass::Critical,
        ];
        for window in ascending.windows(2) {
            assert!(window[0] < window[1]);
        }
        assert!(ascending.is_sorted());
    }

    #[test]
    fn tool_definition_requires_object_schema() {
        let def =
            ToolDefinition::new("read_file", "Reads a file", json!({"type": "object"})).unwrap();
        assert_eq!(def.risk, RiskClass::Medium);
        assert!(!def.read_only);
        assert_eq!(def.max_result_chars, DEFAULT_MAX_RESULT_CHARS);

        let hardened = def
            .clone()
            .with_risk(RiskClass::Critical)
            .with_read_only(true)
            .with_max_result_chars(1024)
            .with_category(ToolCategory::Filesystem)
            .with_default_timeout(Some(Duration::from_secs(30)));
        assert_eq!(hardened.risk, RiskClass::Critical);
        assert!(hardened.read_only);
        assert_eq!(hardened.max_result_chars, 1024);

        let err = ToolDefinition::new("bad", "bad", json!([1, 2])).unwrap_err();
        assert!(matches!(err, CoreError::SchemaError(_)));
    }

    #[test]
    fn definition_spec_projection_carries_wire_fields() {
        let def = ToolDefinition::new("web_search", "Searches the web", json!({}))
            .unwrap()
            .with_risk(RiskClass::ReadOnly);
        let spec = def.spec();
        assert_eq!(spec.name, "web_search");
        assert_eq!(spec.description, "Searches the web");
        assert_eq!(spec.parameters, json!({}));
    }

    #[test]
    fn tool_output_serde_round_trip() {
        let outputs = vec![
            ToolOutput::ok_json(json!({"answer": 42})),
            ToolOutput::ok_text("plain"),
            ToolOutput::Err("boom".into()),
            ToolOutput::Skipped("interrupted".into()),
            ToolOutput::Denied("policy".into()),
        ];
        let json = serde_json::to_string(&outputs).unwrap();
        let back: Vec<ToolOutput> = serde_json::from_str(&json).unwrap();
        assert_eq!(back, outputs);
        assert!(back[0].is_success());
        assert!(!back[3].is_success());
    }

    #[test]
    fn exec_context_tracks_cancellation() {
        let ctx = ToolExecContext::default();
        assert!(!ctx.is_cancelled());
        ctx.cancellation.cancel();
        assert!(ctx.is_cancelled());
    }

    #[test]
    fn a_simple_tool_runs_through_the_trait() {
        struct EchoTool;

        #[async_trait]
        impl Tool for EchoTool {
            fn definition(&self) -> &ToolDefinition {
                static DEF: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
                DEF.get_or_init(|| {
                    ToolDefinition::new("echo", "Echoes its input", json!({}))
                        .unwrap()
                        .with_read_only(true)
                })
            }

            async fn call(
                &self,
                call: &ToolCall,
                _ctx: &ToolExecContext,
            ) -> anyhow::Result<ToolOutput> {
                Ok(ToolOutput::ok_text(call.arguments.clone()))
            }
        }

        let tool: Box<dyn Tool> = Box::new(EchoTool);
        assert_eq!(tool.definition().name, "echo");
        let out = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(async {
                tool.call(
                    &ToolCall::new("c1", "echo", r#"{"msg":"hi"}"#),
                    &ToolExecContext::default(),
                )
                .await
            })
            .unwrap();
        assert_eq!(out, ToolOutput::ok_text(r#"{"msg":"hi"}"#));
    }
}
