//! Köprü: `hermes-tools` [`ToolRegistry`] kaydını MCP sunucu yüzeyine açan
//! handler.
//!
//! adapter.rs'in **ters yönüdür**: orada uzak MCP aracı çekirdek [`Tool`]
//! sözleşmesine sarılır; burada yerel kayıt defteri MCP istemcilerine
//! (`tools/list` + `tools/call`) sunulur. İki yön çakışmaz — biri istemci,
//! diğeri sunucu yüzeyidir.
//!
//! Eşleme kuralları:
//! - [`ToolDefinition`] → [`ToolDescription`]: `parameters` doğrudan
//!   `inputSchema` olur; `description` opsiyonel taşınır; registry
//!   deterministik sıralı üretir (BTreeMap).
//! - [`ToolOutput::Ok(Value::String)`] → düz metin içerik; diğer `Ok`
//!   gövdeleri hem `structuredContent` hem `json` içerik bloğu olarak taşınır.
//! - [`ToolOutput::Err`]/`Skipped`/`Denied` → `isError: true` gövdesi (spec
//!   uyumu: iş kuralı hatası protokol hatası değildir).
//! - Bilinmeyen araç adı ve şema ihlali [`RpcFault::invalid_params`] olur
//!   (`INVALID_PARAMS`); registry'den gelen diğer hatalar `INTERNAL_ERROR`'a
//!   indirgenir.
//! - Sayfalama: registry tek sayfaya sığar; imleçli ikinci istek boş sayfa
//!   döndürür (honest empty page).

use std::sync::Arc;

use async_trait::async_trait;
use hermes_core::{ToolCall, ToolExecContext, ToolOutput};
use hermes_tools::ToolRegistry;
use serde_json::Value;

use crate::server::McpServerHandler;
use crate::server::RpcFault;
use crate::types::{
    CallToolResult, Implementation, McpContent, ServerCapabilities, ToolDescription, ToolsPage,
};

/// Kayıt defterini MCP araç yüzeyine açan handler.
#[derive(Debug, Clone)]
pub struct RegistryHandler {
    registry: Arc<ToolRegistry>,
    server_name: String,
    server_version: String,
}

impl RegistryHandler {
    /// Kayıt defterini sarar; varsayılan `serverInfo` bu crate sürümüdür.
    #[must_use]
    pub fn new(registry: Arc<ToolRegistry>) -> Self {
        Self {
            registry,
            server_name: "hermes-tools".to_owned(),
            server_version: env!("CARGO_PKG_VERSION").to_owned(),
        }
    }

    /// Sunucu kimliğini özelleştirir (builder üslubu).
    #[must_use]
    pub fn with_server_info(mut self, name: impl Into<String>, version: impl Into<String>) -> Self {
        self.server_name = name.into();
        self.server_version = version.into();
        self
    }
}

#[async_trait]
impl McpServerHandler for RegistryHandler {
    fn server_info(&self) -> Implementation {
        Implementation {
            name: self.server_name.clone(),
            version: self.server_version.clone(),
        }
    }

    fn capabilities(&self) -> ServerCapabilities {
        ServerCapabilities::tools_only()
    }

    async fn list_tools(&self, cursor: Option<String>) -> anyhow::Result<ToolsPage> {
        if cursor.is_some() {
            // Registry tek sayfada açılır: imleçli ikinci istek boş sayfadır.
            return Ok(ToolsPage::default());
        }
        let tools = self
            .registry
            .definitions()
            .into_iter()
            .map(|definition| ToolDescription {
                name: definition.name,
                title: None,
                description: Some(definition.description),
                input_schema: definition.parameters,
            })
            .collect();
        Ok(ToolsPage {
            tools,
            next_cursor: None,
        })
    }

    async fn call_tool(&self, name: &str, arguments: Value) -> anyhow::Result<CallToolResult> {
        let Some(tool) = self.registry.get(name) else {
            return Err(anyhow::Error::new(RpcFault::invalid_params(format!(
                "bilinmeyen araç: {name}"
            ))));
        };
        let definition = tool.definition();
        if let Err(err) = hermes_tools::validate_input(&definition.parameters, &arguments) {
            return Err(anyhow::Error::new(RpcFault::invalid_params(format!(
                "doğrulama hatası: {err}"
            ))));
        }

        let call = ToolCall::new(String::new(), name, arguments.to_string());
        let ctx = ToolExecContext::default();
        let output = tool.call(&call, &ctx).await?;
        Ok(map_tool_output(output))
    }
}

/// [`ToolOutput`] → [`CallToolResult`] eşlemesi (modül dokümanındaki kurallar).
fn map_tool_output(output: ToolOutput) -> CallToolResult {
    match output {
        ToolOutput::Ok(Value::String(text)) => CallToolResult::from_text(text),
        ToolOutput::Ok(value) => CallToolResult {
            content: vec![McpContent::Json {
                data: value.clone(),
            }],
            structured_content: Some(value),
            is_error: false,
        },
        ToolOutput::Err(reason) => error_result(reason),
        ToolOutput::Skipped(reason) => error_result(format!("çağrı yürütülmedi: {reason}")),
        ToolOutput::Denied(reason) => error_result(format!("çağrı reddedildi: {reason}")),
    }
}

/// `isError: true` gövdesi üretir.
fn error_result(text: impl Into<String>) -> CallToolResult {
    CallToolResult {
        content: vec![McpContent::text(text.into())],
        structured_content: None,
        is_error: true,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::time::Duration;

    use async_trait::async_trait;
    use hermes_core::{RiskClass, Tool, ToolCategory, ToolDefinition};
    use serde_json::json;

    use super::*;
    use crate::client::McpClient;
    use crate::error::McpError;
    use crate::rpc::INVALID_PARAMS;
    use crate::transport::{Transport, in_process_pair};

    /// Sabit çıktı döndüren sahte tool (registry.rs Stub üslubu).
    struct Stub {
        def: ToolDefinition,
        output: ToolOutput,
    }

    impl Stub {
        fn text(name: &str, schema: Value) -> Self {
            Self {
                def: ToolDefinition {
                    name: name.to_owned(),
                    description: "stub test aracı".to_owned(),
                    parameters: schema,
                    category: ToolCategory::System,
                    risk: RiskClass::ReadOnly,
                    read_only: true,
                    max_result_chars: 100,
                    default_timeout: Some(Duration::from_secs(5)),
                },
                output: ToolOutput::ok_text(format!("{name} çıktısı")),
            }
        }

        fn json_value(name: &str, schema: Value, output: ToolOutput) -> Self {
            Self {
                def: ToolDefinition {
                    name: name.to_owned(),
                    description: "yapılandırılmış stub".to_owned(),
                    parameters: schema,
                    category: ToolCategory::Data,
                    risk: RiskClass::ReadOnly,
                    read_only: true,
                    max_result_chars: 100,
                    default_timeout: Some(Duration::from_secs(5)),
                },
                output,
            }
        }
    }

    #[async_trait]
    impl Tool for Stub {
        fn definition(&self) -> &ToolDefinition {
            &self.def
        }

        async fn call(
            &self,
            _call: &ToolCall,
            _ctx: &ToolExecContext,
        ) -> anyhow::Result<ToolOutput> {
            Ok(self.output.clone())
        }
    }

    fn pair(handler: RegistryHandler) -> (Arc<McpClient>, Arc<dyn Transport>) {
        let (client_end, server_end) = in_process_pair(32);
        let client = Arc::new(McpClient::connect(Arc::new(client_end)));
        let transport: Arc<dyn Transport> = Arc::new(server_end);
        let _server_task =
            crate::server::McpServer::serve(Arc::clone(&transport), Arc::new(handler));
        (client, transport)
    }

    #[tokio::test]
    async fn registry_tools_appear_in_mcp_list_and_call_flow() {
        let registry = Arc::new(ToolRegistry::new());
        registry
            .register(Arc::new(Stub::text(
                "echo",
                json!({
                    "type": "object",
                    "properties": {"text": {"type": "string"}}
                }),
            )))
            .unwrap();
        registry
            .register(Arc::new(Stub::text("read_file", json!({"type": "object"}))))
            .unwrap();

        let (client, _peer) = pair(RegistryHandler::new(registry));

        let info = client.initialize().await.unwrap();
        assert_eq!(info.server_info.name, "hermes-tools");
        assert!(info.capabilities.tools.is_some());

        let page = client.list_tools(None).await.unwrap();
        let names: Vec<&str> = page.tools.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(names, vec!["echo", "read_file"], "registry sırası korunur");
        assert_eq!(
            page.tools[0].input_schema["properties"]["text"]["type"],
            json!("string")
        );

        let result = client
            .call_tool("echo", json!({"text": "selam"}))
            .await
            .unwrap();
        assert!(!result.is_error);
        assert_eq!(result.joined_text(), "echo çıktısı");
        client.shutdown();
    }

    #[tokio::test]
    async fn unknown_tool_is_invalid_params() {
        let registry = Arc::new(ToolRegistry::new());
        registry
            .register(Arc::new(Stub::text("echo", json!({"type": "object"}))))
            .unwrap();
        let (client, _peer) = pair(RegistryHandler::new(registry));

        let error = client.call_tool("yok_boyle", json!({})).await.unwrap_err();
        match error {
            McpError::RequestFailed { code, message, .. } => {
                assert_eq!(code, INVALID_PARAMS);
                assert!(message.contains("bilinmeyen araç"));
            }
            other => panic!("beklenmedik hata: {other:?}"),
        }
        client.shutdown();
    }

    #[tokio::test]
    async fn schema_violation_is_invalid_params_not_internal_error() {
        let registry = Arc::new(ToolRegistry::new());
        registry
            .register(Arc::new(Stub::text(
                "writer",
                json!({
                    "type": "object",
                    "properties": {"path": {"type": "string"}},
                    "required": ["path"]
                }),
            )))
            .unwrap();
        let (client, _peer) = pair(RegistryHandler::new(registry));

        let error = client.call_tool("writer", json!({})).await.unwrap_err();
        match error {
            McpError::RequestFailed { code, message, .. } => {
                assert_eq!(code, INVALID_PARAMS);
                assert!(message.contains("doğrulama hatası"));
            }
            other => panic!("beklenmedik hata: {other:?}"),
        }
        client.shutdown();
    }

    #[tokio::test]
    async fn structured_tool_output_travels_as_structured_content() {
        let registry = Arc::new(ToolRegistry::new());
        registry
            .register(Arc::new(Stub::json_value(
                "stats",
                json!({"type": "object"}),
                ToolOutput::ok_json(json!({"count": 3})),
            )))
            .unwrap();
        let (client, _peer) = pair(RegistryHandler::new(registry));

        let result = client.call_tool("stats", json!({})).await.unwrap();
        assert!(!result.is_error);
        assert_eq!(result.structured_content, Some(json!({"count": 3})));
        client.shutdown();
    }

    #[tokio::test]
    async fn tool_error_output_becomes_is_error_result() {
        let registry = Arc::new(ToolRegistry::new());
        registry
            .register(Arc::new(Stub::json_value(
                "failing",
                json!({"type": "object"}),
                ToolOutput::Err("dosya bulunamadı".to_owned()),
            )))
            .unwrap();
        let (client, _peer) = pair(RegistryHandler::new(registry));

        let result = client.call_tool("failing", json!({})).await.unwrap();
        assert!(result.is_error);
        assert_eq!(result.joined_text(), "dosya bulunamadı");
        client.shutdown();
    }

    #[tokio::test]
    async fn cursor_page_returns_honest_empty_page() {
        let registry = Arc::new(ToolRegistry::new());
        registry
            .register(Arc::new(Stub::text("echo", json!({"type": "object"}))))
            .unwrap();
        let handler = RegistryHandler::new(registry);

        let first = handler.list_tools(None).await.unwrap();
        assert_eq!(first.tools.len(), 1);
        assert!(first.next_cursor.is_none());

        let second = handler
            .list_tools(Some("ileride".to_owned()))
            .await
            .unwrap();
        assert!(second.tools.is_empty());
        assert!(second.next_cursor.is_none());
    }

    #[test]
    fn server_info_is_customizable() {
        let registry = Arc::new(ToolRegistry::new());
        let handler = RegistryHandler::new(registry).with_server_info("custom", "9.9.9");
        let info = handler.server_info();
        assert_eq!(info.name, "custom");
        assert_eq!(info.version, "9.9.9");
    }
}
