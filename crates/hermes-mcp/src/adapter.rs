//! Köprü: uzak MCP aracını `hermes-core` [`Tool`] sözleşmesine saran adaptör.
//!
//! Eşleme kuralları:
//! - [`ToolDescription::input_schema`] doğrudan [`ToolDefinition::parameters`]
//!   alanına taşınır (JSON Schema 2020-12 zaten ortak sözleşme); modele
//!   giden wire yüzeyi [`ToolDefinition::spec`] üzerinden [`ToolSpec`] olur.
//! - [`RiskClass`] **varsayılan `Medium`**: MCP üzerinden gelen araçlar dış
//!   kaynaklıdır; statik riski istemci tarafında kanıtlanamaz. Orta sınıf,
//!   onay eşiği kararını policy motoruna havale eder.
//! - `read_only` **varsayılan `false`**: uzak tarafın tekrar-güvenliliği
//!   kanıtsız olduğundan executor memoization/retry kapalı kalır. Allowlist
//!   sürecinde operatör `with_risk`/`with_read_only` ile AÇIKÇA gevşetir;
//!   sessiz gevşetme yoktur.
//! - `category` varsayılan [`ToolCategory::System`]; MCP araçları çekirdek
//!   kategorilerden birine güvenle oturtulamaz (yanlış sınıflandırma
//!   limit/izin varsayılanlarını bozar).
//! - Sonuç eşlemesi: `isError: true` → [`ToolOutput::Err`]; tamamen metin
//!   içerik → [`ToolOutput::ok_text`]; karışık/yapılandırılmış içerik → tam
//!   `CallToolResult` gövdesi JSON olarak [`ToolOutput::Ok`].
//! - İptal sözleşmesi: her await noktası `ctx.cancellation`'ı dinler; iptal
//!   edilen çağrı [`ToolOutput::Skipped`] döner (çalıştırılmadı sayılır).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use hermes_core::{
    RiskClass, Tool, ToolCall, ToolCategory, ToolDefinition, ToolExecContext, ToolOutput,
};
use serde_json::Value;

use crate::client::McpClient;
use crate::error::McpError;
use crate::types::{CallToolResult, ToolDescription};

/// Adaptörün tanımda bildirdiği ve çağrı sarmalayıcısının uyguladığı varsayılan
/// zaman aşımı (uzak ağ çağrısı: executor bütçesinden bağımsız alt sınır).
pub const DEFAULT_MCP_TOOL_TIMEOUT: Duration = Duration::from_secs(120);

/// Uzak MCP aracının çekirdek [`Tool`] yüzü.
pub struct McpToolAdapter {
    client: Arc<McpClient>,
    definition: ToolDefinition,
    timeout: Option<Duration>,
}

impl McpToolAdapter {
    /// Uzun yol açıcı: sunucudan gelen [`ToolDescription`]'ı doğrular ve
    /// çekirdek [`ToolDefinition`]'a çevirir.
    ///
    /// # Hatalar
    /// Şema bir JSON nesnesi değilse ([`hermes_core::CoreError::SchemaError`]
    /// üzerinden [`McpError::Core`]) ya da araç adı boşsa [`McpError::Protocol`].
    pub fn new(client: Arc<McpClient>, tool: ToolDescription) -> Result<Self, McpError> {
        if tool.name.trim().is_empty() {
            return Err(McpError::Protocol("MCP araç adı boş olamaz".into()));
        }
        let definition = hermes_core::ToolDefinition::new(
            tool.name.clone(),
            tool.description.clone().unwrap_or_default(),
            tool.input_schema.clone(),
        )?;
        Ok(Self {
            client,
            definition,
            timeout: Some(DEFAULT_MCP_TOOL_TIMEOUT),
        })
    }

    /// Risk sınıfını geçersiz kılar (allowlist sürecinde açıkça verilir).
    #[must_use]
    pub fn with_risk(mut self, risk: RiskClass) -> Self {
        self.definition.risk = risk;
        self
    }

    /// Salt-okunur işaretini geçersiz kılar (retry/memoization açar).
    #[must_use]
    pub fn with_read_only(mut self, read_only: bool) -> Self {
        self.definition.read_only = read_only;
        self
    }

    /// Kategoriyi geçersiz kılar.
    #[must_use]
    pub fn with_category(mut self, category: ToolCategory) -> Self {
        self.definition.category = category;
        self
    }

    /// Çağrı zaman aşımını değiştirir (`None` = sınırsız; executor kendi
    /// bütçesini yine uygular).
    #[must_use]
    pub fn with_timeout(mut self, timeout: Option<Duration>) -> Self {
        self.timeout = timeout;
        self
    }
}

impl std::fmt::Debug for McpToolAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpToolAdapter")
            .field("definition", &self.definition)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

/// Zaman aşımı sarmalayıcı: `Some(d)` ise çağrıyı bütçeler.
async fn with_timeout(
    future: impl std::future::Future<Output = Result<CallToolResult, McpError>>,
    timeout: Option<Duration>,
) -> Result<CallToolResult, McpError> {
    match timeout {
        Some(budget) => tokio::time::timeout(budget, future)
            .await
            .map_err(|_| McpError::Timeout)?,
        None => future.await,
    }
}

/// `CallToolResult` → [`ToolOutput`] eşlemesi (modül dokümanındaki kurallar).
fn map_result(result: CallToolResult) -> ToolOutput {
    if result.is_error {
        let text = result.joined_text();
        return ToolOutput::Err(if text.is_empty() {
            "MCP aracı metinsiz hata döndürdü".to_owned()
        } else {
            text
        });
    }
    if result.is_text_only() {
        ToolOutput::ok_text(result.joined_text())
    } else {
        match serde_json::to_value(&result) {
            Ok(value) => ToolOutput::ok_json(value),
            Err(err) => ToolOutput::Err(format!("MCP sonucu serileştirilemedi: {err}")),
        }
    }
}

#[async_trait]
impl Tool for McpToolAdapter {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn call(&self, call: &ToolCall, ctx: &ToolExecContext) -> anyhow::Result<ToolOutput> {
        if ctx.is_cancelled() {
            return Ok(ToolOutput::Skipped(
                "MCP çağrısı iptal edildi (turn)".into(),
            ));
        }
        let arguments = parse_arguments(call)?;
        let name = self.definition.name.clone();
        let client = Arc::clone(&self.client);
        let timeout = self.timeout;

        // Seçim (select): iptal her await noktasında kazançlı çıkabilir;
        // yarışı kaybeden uzak istek düşürülür (bekleyen yanıt temizlenir).
        let outcome = tokio::select! {
            biased;
            _ = ctx.cancellation.cancelled() => {
                return Ok(ToolOutput::Skipped("MCP çağrısı iptal edildi (sinyal)".into()));
            }
            result = with_timeout(client.call_tool(&name, arguments), timeout) => result,
        };

        Ok(map_result(outcome?))
    }
}

/// [`ToolCall::arguments`] metnini JSON'a çevirir; boş metin boş nesne sayılır.
fn parse_arguments(call: &ToolCall) -> anyhow::Result<Value> {
    let trimmed = call.arguments.trim();
    if trimmed.is_empty() {
        return Ok(Value::Object(serde_json::Map::new()));
    }
    Ok(serde_json::from_str(trimmed)?)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::rpc::{RpcId, RpcResponse};
    use crate::transport::{Transport, in_process_pair};
    use hermes_core::tool::DEFAULT_MAX_RESULT_CHARS;
    use serde_json::json;

    /// Scriptli sahte sunucu: okuduğu istek satırını Value olarak verir ve
    /// verilen yanıtı tele yazar.
    struct ScriptedServer {
        transport: Arc<dyn Transport>,
    }

    impl ScriptedServer {
        /// Sıradaki istek satırını okur ve JSON nesnesi olarak döndürür.
        async fn next_request(&self) -> Value {
            let line = self.transport.read_line().await.unwrap();
            serde_json::from_str(&line).unwrap()
        }

        /// Verilen yanıtı satır olarak yazar.
        async fn send(&self, response: RpcResponse) {
            let payload = response.to_line().unwrap();
            self.transport.send_line(&payload).await.unwrap();
        }
    }

    fn tool_description(name: &str) -> ToolDescription {
        ToolDescription {
            name: name.to_owned(),
            title: None,
            description: Some("uzak test aracı".into()),
            input_schema: json!({
                "type": "object",
                "properties": {"query": {"type": "string"}}
            }),
        }
    }

    fn call_with_args(arguments: &str) -> ToolCall {
        ToolCall::new("c-1", "uzak", arguments)
    }

    fn cancelled_ctx() -> ToolExecContext {
        let ctx = ToolExecContext::default();
        ctx.cancellation.cancel();
        ctx
    }

    /// Beklenen istek methodunu doğrular ve verilen yanıt gövdesiyle aynı id
    /// üzerinden yanıtlar (testler id sayısını sabitlemek zorunda değil).
    async fn answer_to(server: &ScriptedServer, expected_method: &str, result: Value) {
        let request = server.next_request().await;
        assert_eq!(request["method"].as_str(), Some(expected_method));
        let id = request["id"].as_i64().unwrap_or(-1);
        server
            .send(RpcResponse::success(RpcId::Number(id), result))
            .await;
    }

    #[tokio::test]
    async fn adapter_maps_text_content_to_ok_text() {
        let (client_end, server_end) = in_process_pair(16);
        let client = Arc::new(McpClient::connect(Arc::new(client_end)));
        let server = Arc::new(ScriptedServer {
            transport: Arc::new(server_end),
        });

        let adapter = McpToolAdapter::new(Arc::clone(&client), tool_description("echo"))
            .unwrap()
            .with_risk(RiskClass::ReadOnly)
            .with_read_only(true);

        let call = call_with_args(r#"{"query":"merhaba"}"#);
        let ctx = ToolExecContext::default();
        let answer = answer_to(
            &server,
            "tools/call",
            json!({"content": [{"type": "text", "text": "merhaba dünya"}]}),
        );
        // Çağrı ile yanıt koreografisi eşzamanlı yürütülür: future'ın ilk
        // pollemesi isteği tele yazar, koreografi yanıtı getirir.
        let (output, ()) = tokio::join!(adapter.call(&call, &ctx), answer);

        assert_eq!(output.unwrap(), ToolOutput::ok_text("merhaba dünya"));
        client.shutdown();
    }

    #[tokio::test]
    async fn adapter_maps_is_error_to_err_output() {
        let (client_end, server_end) = in_process_pair(16);
        let client = Arc::new(McpClient::connect(Arc::new(client_end)));
        let server = Arc::new(ScriptedServer {
            transport: Arc::new(server_end),
        });

        let adapter =
            McpToolAdapter::new(Arc::clone(&client), tool_description("failing")).unwrap();

        let call = call_with_args("{}");
        let ctx = ToolExecContext::default();
        let answer = answer_to(
            &server,
            "tools/call",
            json!({
                "content": [{"type": "text", "text": "dosya yok"}],
                "isError": true
            }),
        );
        let (output, ()) = tokio::join!(adapter.call(&call, &ctx), answer);

        assert_eq!(output.unwrap(), ToolOutput::Err("dosya yok".into()));
        client.shutdown();
    }

    #[tokio::test]
    async fn adapter_maps_mixed_content_to_full_json_body() {
        let (client_end, server_end) = in_process_pair(16);
        let client = Arc::new(McpClient::connect(Arc::new(client_end)));
        let server = Arc::new(ScriptedServer {
            transport: Arc::new(server_end),
        });

        let adapter = McpToolAdapter::new(Arc::clone(&client), tool_description("rich")).unwrap();

        let call = call_with_args("{}");
        let ctx = ToolExecContext::default();
        let answer = answer_to(
            &server,
            "tools/call",
            json!({
                "content": [
                    {"type": "text", "text": "özet"},
                    {"type": "json", "data": {"count": 3}}
                ]
            }),
        );
        let (output, ()) = tokio::join!(adapter.call(&call, &ctx), answer);

        let output = output.unwrap();
        let ToolOutput::Ok(value) = output else {
            panic!("JSON gövde bekleniyordu: {output:?}");
        };
        assert_eq!(value["content"][1]["data"]["count"], json!(3));
        assert_eq!(value["isError"], json!(false));
        client.shutdown();
    }

    #[tokio::test]
    async fn adapter_honours_cancellation_signal() {
        let (client_end, server_end) = in_process_pair(16);
        let client = Arc::new(McpClient::connect(Arc::new(client_end)));
        let _server = server_end; // Yanıt gelmeyecek.

        let adapter = McpToolAdapter::new(Arc::clone(&client), tool_description("slow")).unwrap();

        let output = adapter
            .call(&call_with_args("{}"), &cancelled_ctx())
            .await
            .unwrap();
        assert!(matches!(output, ToolOutput::Skipped(_)));
        client.shutdown();
    }

    #[tokio::test]
    async fn adapter_applies_timeout_budget() {
        let (client_end, server_end) = in_process_pair(16);
        let client = Arc::new(McpClient::connect(Arc::new(client_end)));
        let _server = server_end; // Yanıt gelmeyecek.

        let adapter = McpToolAdapter::new(Arc::clone(&client), tool_description("slow"))
            .unwrap()
            .with_timeout(Some(Duration::from_millis(50)));

        let output = adapter
            .call(&call_with_args("{}"), &ToolExecContext::default())
            .await;
        // Zaman aşımı McpError::Timeout olur ve anyhow'a yayınlanır.
        assert!(output.is_err());
        client.shutdown();
    }

    #[tokio::test]
    async fn adapter_maps_schema_and_conservative_defaults() {
        let (client_end, _server_end) = in_process_pair(4);
        let client = Arc::new(McpClient::connect(Arc::new(client_end)));
        let adapter =
            McpToolAdapter::new(Arc::clone(&client), tool_description("uzak_arac")).unwrap();

        let definition = adapter.definition();
        assert_eq!(definition.name, "uzak_arac");
        assert_eq!(definition.risk, RiskClass::Medium);
        assert!(!definition.read_only);
        assert_eq!(definition.category, ToolCategory::System);
        assert_eq!(definition.max_result_chars, DEFAULT_MAX_RESULT_CHARS);
        assert_eq!(
            definition.parameters,
            json!({
                "type": "object",
                "properties": {"query": {"type": "string"}}
            })
        );

        // Boş ad reddedilir.
        let bad = McpToolAdapter::new(Arc::clone(&client), tool_description(""));
        assert!(bad.is_err());
        // Şema nesne değilse reddedilir (CoreError::SchemaError).
        let mut bad_schema = tool_description("bozuk");
        bad_schema.input_schema = json!([1, 2]);
        assert!(McpToolAdapter::new(Arc::clone(&client), bad_schema).is_err());
        client.shutdown();
    }

    #[tokio::test]
    async fn adapter_registers_into_tool_registry_with_deterministic_order() {
        let (client_end, server_end) = in_process_pair(16);
        let client = Arc::new(McpClient::connect(Arc::new(client_end)));
        let server = Arc::new(ScriptedServer {
            transport: Arc::new(server_end),
        });

        let registry = hermes_tools::ToolRegistry::new();
        registry
            .register(Arc::new(
                McpToolAdapter::new(Arc::clone(&client), tool_description("zeta")).unwrap(),
            ))
            .unwrap();
        registry
            .register(Arc::new(
                McpToolAdapter::new(Arc::clone(&client), tool_description("alpha")).unwrap(),
            ))
            .unwrap();

        let names: Vec<String> = registry.names();
        assert_eq!(names, vec!["alpha", "zeta"]);

        // Registry üzerinden gerçek çağrı: tools/call telde doğru gider.
        let tool = registry.get("alpha").unwrap();
        let registry_call = ToolCall::new("c-9", "alpha", r#"{"query":"kovan"}"#);
        let registry_ctx = ToolExecContext::default();
        let answer = answer_to(
            &server,
            "tools/call",
            json!({"content": [{"type": "text", "text": "kovan cevap"}]}),
        );
        let (output, ()) = tokio::join!(tool.call(&registry_call, &registry_ctx), answer);
        assert_eq!(output.unwrap(), ToolOutput::ok_text("kovan cevap"));
        client.shutdown();
    }

    #[test]
    fn empty_arguments_text_means_empty_object() {
        let arguments = parse_arguments(&ToolCall::new("c", "t", "  ")).unwrap();
        assert_eq!(arguments, json!({}));
        let arguments = parse_arguments(&ToolCall::new("c", "t", "{\"a\":1}")).unwrap();
        assert_eq!(arguments, json!({"a": 1}));
        assert!(parse_arguments(&ToolCall::new("c", "t", "{bozuk")).is_err());
    }
}
