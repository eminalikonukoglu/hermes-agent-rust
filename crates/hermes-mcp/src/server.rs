//! MCP sunucu tarafı: handler sözleşmesi ([`McpServerHandler`]) ve JSONL servis
//! döngüsü.
//!
//! Servis döngüsü gelen her satırı sınıflandırır; istekler eşzamanlı işlenmek
//! üzere ayrı görevlere sevk edilir (yanıtlar transport üzerinden sırayla
//! yazılır). Handler hataları [`RpcFault`] ile istemciye anlamlı JSON-RPC kodu
//! olarak yansıtılır; bilinmeyen method `METHOD_NOT_FOUND`, bozuk satır
//! `PARSE_ERROR`/`INVALID_REQUEST` döner. Bildirimler yalnız kayda alınır.

use std::sync::Arc;

use async_trait::async_trait;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::task::JoinHandle;
use tracing::{debug, warn};

use crate::rpc::{
    self, INVALID_PARAMS, Incoming, PARSE_ERROR, RpcError, RpcId, RpcRequest, RpcResponse,
};
use crate::transport::Transport;
use crate::types::{
    CallToolParams, CallToolResult, InitializeParams, InitializeResult, ListCursor,
    PROTOCOL_VERSION, PingResult, ResourcesPage, ToolsPage,
};

/// Handler'ların istemciye anlamlı bir JSON-RPC koduyla yükselttiği hata.
///
/// Bu hata servis döngüsü tarafından doğrudan tele yazılır; diğer tüm hatalar
/// `INTERNAL_ERROR`'a indirgenir (ADR-0005: trait sınırında anyhow, sınıflı
/// hata isteyen yer açıkça tip taşır).
#[derive(Debug, thiserror::Error)]
#[error("MCP handler hatası ({code}): {message}")]
pub struct RpcFault {
    /// JSON-RPC hata kodu.
    pub code: i64,
    /// İnsan-okur mesaj.
    pub message: String,
}

impl RpcFault {
    /// `INVALID_PARAMS` fabrikası (ör. bilinmeyen araç adı).
    #[must_use]
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self {
            code: INVALID_PARAMS,
            message: message.into(),
        }
    }

    /// `PARSE_ERROR` fabrikası.
    #[must_use]
    pub fn parse_error(message: impl Into<String>) -> Self {
        Self {
            code: PARSE_ERROR,
            message: message.into(),
        }
    }

    /// Handler hatasını tel hata nesnesine çevirir: [`RpcFault`] korunur,
    /// diğer hatalar `INTERNAL_ERROR` olur.
    #[must_use]
    pub fn from_anyhow(error: &anyhow::Error) -> RpcError {
        match error.downcast_ref::<RpcFault>() {
            Some(fault) => RpcError::new(fault.code, fault.message.clone()),
            None => RpcError::internal(error.to_string()),
        }
    }
}

/// MCP sunucusunun davranış sözleşmesi. Somut handler'lar araç/kaynak
/// kaynağını sağlar; transport ve zarf yönetimi servis döngüsündedir.
///
/// `initialize` ve `list_resources` için makul varsayılanlar tanımlıdır;
/// `list_tools` ve `call_tool` zorunludur.
#[async_trait]
pub trait McpServerHandler: Send + Sync {
    /// Sunucunun kendini tanıttığı zarf (`serverInfo`).
    fn server_info(&self) -> crate::types::Implementation;

    /// Yetenek beyanı (`capabilities`); varsayılan boş kümedir.
    fn capabilities(&self) -> crate::types::ServerCapabilities {
        crate::types::ServerCapabilities::default()
    }

    /// El sıkışmayı yanıtlar; varsayılan uygulama kendi sürüm/yetenek
    /// beyanını yansıtır.
    ///
    /// # Hatalar
    /// Handler'ın seçtiği hata; [`RpcFault`] anlamlı kodla tele yazılır.
    async fn initialize(&self, _params: InitializeParams) -> anyhow::Result<InitializeResult> {
        Ok(InitializeResult {
            protocol_version: PROTOCOL_VERSION.to_owned(),
            capabilities: self.capabilities(),
            server_info: self.server_info(),
            instructions: None,
        })
    }

    /// `tools/list`: kayıtlı şemaların bir sayfası.
    ///
    /// # Hatalar
    /// [`RpcFault`] anlamlı kodla tele yazılır.
    async fn list_tools(&self, cursor: Option<String>) -> anyhow::Result<ToolsPage>;

    /// `tools/call`: çağrıyı gerçek uygulamaya devreder. İş kuralı hatası
    /// **hata değil**, `isError: true` sonuç gövdesidir (spec uyumu).
    ///
    /// # Hatalar
    /// [`RpcFault`] anlamlı kodla tele yazılır.
    async fn call_tool(&self, name: &str, arguments: Value) -> anyhow::Result<CallToolResult>;

    /// `resources/list`: varsayılan uygulama boş sayfa döndürür.
    ///
    /// # Hatalar
    /// [`RpcFault`] anlamlı kodla tele yazılır.
    async fn list_resources(&self, _cursor: Option<String>) -> anyhow::Result<ResourcesPage> {
        Ok(ResourcesPage::default())
    }
}

/// MCP sunucu: bir [`Transport`] üzerinden JSONL servis döngüsünü yürütür.
#[derive(Debug, Default)]
pub struct McpServer;

impl McpServer {
    /// Servis döngüsünü arka plan görevi olarak başlatır. Görev, transport
    /// EOF'a ulaşınca kendiliğinden biter.
    #[must_use]
    pub fn serve(
        transport: Arc<dyn Transport>,
        handler: Arc<dyn McpServerHandler>,
    ) -> JoinHandle<()> {
        tokio::spawn(Self::run(transport, handler))
    }

    /// Servis döngüsünün gövdesi (testler senkron sürümü kullanabilir).
    pub async fn run(transport: Arc<dyn Transport>, handler: Arc<dyn McpServerHandler>) {
        loop {
            let Some(line) = transport.read_line().await else {
                debug!("MCP sunucu transport kapandı; döngü bitti");
                return;
            };
            match rpc::parse_line(&line) {
                Ok(Incoming::Request(request)) => {
                    // Her istek ayrı görevde: yavaş bir çağrı kanalı tıkamaz.
                    tokio::spawn(handle_request(
                        Arc::clone(&transport),
                        Arc::clone(&handler),
                        request,
                    ));
                }
                Ok(Incoming::Notification(notification)) => {
                    debug!(method = %notification.method, "MCP bildirimi kayda alındı");
                }
                Ok(Incoming::Response(response)) => {
                    warn!(id = ?response.id, "MCP sunucusu istemci yanıtı aldı; yok sayıldı");
                }
                Err(parse_error) => {
                    let id = parse_error.id.unwrap_or(RpcId::Null);
                    let response = RpcResponse::failure(id, parse_error.error);
                    if let Err(err) = write_response(&transport, &response).await {
                        warn!(error = %err, "hata yanıtı yazılamadı");
                    }
                }
            }
        }
    }
}

/// Tek bir isteği handler'a çevirir ve yanıtı tele yazar.
async fn handle_request(
    transport: Arc<dyn Transport>,
    handler: Arc<dyn McpServerHandler>,
    request: RpcRequest,
) {
    let outcome: anyhow::Result<Value> = dispatch(&handler, &request).await;
    let response = match outcome {
        Ok(result) => RpcResponse::success(request.id, result),
        Err(error) => RpcResponse::failure(request.id, RpcFault::from_anyhow(&error)),
    };
    if let Err(err) = write_response(&transport, &response).await {
        warn!(error = %err, "MCP yanıtı yazılamadı");
    }
}

/// Method'u handler çağrısına çevirir; params çözümleme hataları
/// `INVALID_PARAMS`, bilinmeyen method `METHOD_NOT_FOUND` olur.
async fn dispatch(
    handler: &Arc<dyn McpServerHandler>,
    request: &RpcRequest,
) -> anyhow::Result<Value> {
    match request.method.as_str() {
        "initialize" => {
            let params: InitializeParams = parse_required_params(request.params.as_ref())?;
            let result = handler.initialize(params).await?;
            Ok(serde_json::to_value(result)?)
        }
        "ping" => {
            let result: PingResult = PingResult {};
            Ok(serde_json::to_value(result)?)
        }
        "tools/list" => {
            let cursor = parse_optional_params::<ListCursor>(request.params.as_ref())?.cursor;
            let page = handler.list_tools(cursor).await?;
            Ok(serde_json::to_value(page)?)
        }
        "tools/call" => {
            let params: CallToolParams = parse_required_params(request.params.as_ref())?;
            let result = handler.call_tool(&params.name, params.arguments).await?;
            Ok(serde_json::to_value(result)?)
        }
        "resources/list" => {
            let cursor = parse_optional_params::<ListCursor>(request.params.as_ref())?.cursor;
            let page = handler.list_resources(cursor).await?;
            Ok(serde_json::to_value(page)?)
        }
        other => Err(anyhow::Error::new(RpcFault {
            code: rpc::METHOD_NOT_FOUND,
            message: format!("method bulunamadı: {other}"),
        })),
    }
}

/// Params bölümünü zorunlu tipe çözümler; params yok/eksikse `INVALID_PARAMS`.
fn parse_required_params<T: DeserializeOwned>(params: Option<&Value>) -> anyhow::Result<T> {
    let value = params
        .cloned()
        .ok_or_else(|| anyhow::Error::new(RpcFault::invalid_params("params bölümü zorunludur")))?;
    serde_json::from_value::<T>(value).map_err(|err| {
        anyhow::Error::new(RpcFault::invalid_params(format!("params geçersiz: {err}")))
    })
}

/// Params bölümünü opsiyonel tipe çözümler; params yoksa `T::default()`
/// beklenir (sayfalama params'ı opsiyoneldir).
fn parse_optional_params<T: DeserializeOwned + Default>(
    params: Option<&Value>,
) -> anyhow::Result<T> {
    let value = params
        .cloned()
        .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
    serde_json::from_value::<T>(value).map_err(|err| {
        anyhow::Error::new(RpcFault::invalid_params(format!("params geçersiz: {err}")))
    })
}

/// Yanıtı tele yazar; serileştirme hatası pratikte imkansızdır ama sessizce
/// loglanır (sunucu döngüsü asla paniklemez).
async fn write_response(
    transport: &Arc<dyn Transport>,
    response: &RpcResponse,
) -> std::io::Result<()> {
    let line = response.to_line().map_err(|err| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("yanıt serileştirilemedi: {err}"),
        )
    })?;
    transport.send_line(&line).await
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::client::McpClient;
    use crate::error::McpError;
    use crate::transport::{Transport, in_process_pair};
    use crate::types::{Resource, ToolDescription};
    use serde_json::json;

    /// Test handler'ı: kayıtlı araçları döndürür, çağrıları senaryoya göre
    /// yanıtlar.
    struct DemoHandler {
        tools: Vec<ToolDescription>,
        fail_unknown_tool: bool,
    }

    impl DemoHandler {
        fn with_tools(tools: Vec<ToolDescription>) -> Self {
            Self {
                tools,
                fail_unknown_tool: true,
            }
        }
    }

    #[async_trait]
    impl McpServerHandler for DemoHandler {
        fn server_info(&self) -> crate::types::Implementation {
            crate::types::Implementation {
                name: "demo-sunucu".into(),
                version: "0.1.0".into(),
            }
        }

        fn capabilities(&self) -> crate::types::ServerCapabilities {
            crate::types::ServerCapabilities::tools_only()
        }

        async fn list_tools(&self, _cursor: Option<String>) -> anyhow::Result<ToolsPage> {
            Ok(ToolsPage {
                tools: self.tools.clone(),
                next_cursor: None,
            })
        }

        async fn call_tool(&self, name: &str, arguments: Value) -> anyhow::Result<CallToolResult> {
            if self.fail_unknown_tool && name != "echo" {
                return Err(anyhow::Error::new(RpcFault::invalid_params(format!(
                    "bilinmeyen araç: {name}"
                ))));
            }
            let text = format!(
                "yankı: {}",
                arguments.get("text").and_then(Value::as_str).unwrap_or("")
            );
            Ok(CallToolResult::from_text(text))
        }
    }

    /// İstemci ile aynı çifti paylaşan sahte sunucu ucu.
    struct FakePeer {
        transport: Arc<dyn Transport>,
    }

    fn connect_pair(handler: Arc<dyn McpServerHandler>) -> (Arc<McpClient>, Arc<FakePeer>) {
        let (client_end, server_end) = in_process_pair(32);
        let client = Arc::new(McpClient::connect(Arc::new(client_end)));
        let peer = Arc::new(FakePeer {
            transport: Arc::new(server_end),
        });
        let _server_task = McpServer::serve(peer.transport.clone(), handler);
        (client, peer)
    }

    fn echo_tool() -> ToolDescription {
        ToolDescription {
            name: "echo".into(),
            title: None,
            description: Some("Metni yankılar".into()),
            input_schema: json!({
                "type": "object",
                "properties": {"text": {"type": "string"}}
            }),
        }
    }

    /// Tam istemci-sunucu akışı: initialize → tools/list → tools/call.
    #[tokio::test]
    async fn in_process_client_server_initialize_list_call_flow() {
        let handler = Arc::new(DemoHandler::with_tools(vec![echo_tool()]));
        let (client, _peer) = connect_pair(handler);

        let info = client.initialize().await.unwrap();
        assert_eq!(info.protocol_version, PROTOCOL_VERSION);
        assert_eq!(info.server_info.name, "demo-sunucu");
        assert!(info.capabilities.tools.is_some());

        let page = client.list_tools(None).await.unwrap();
        assert_eq!(page.tools.len(), 1);
        assert_eq!(page.tools[0].name, "echo");
        assert_eq!(page.tools[0].input_schema["type"], json!("object"));

        let result = client
            .call_tool("echo", json!({"text": "selam"}))
            .await
            .unwrap();
        assert!(!result.is_error);
        assert_eq!(result.joined_text(), "yankı: selam");

        let pong = client.ping().await;
        assert!(pong.is_ok());
        client.shutdown();
    }

    /// İstekler eşzamanlı işlenir: yavaş yanıt ikinciyi tıkamaz (id eşleme
    /// sunucu tarafında da çalışır).
    #[tokio::test]
    async fn server_handles_requests_concurrently() {
        struct SlowEcho;
        #[async_trait]
        impl McpServerHandler for SlowEcho {
            fn server_info(&self) -> crate::types::Implementation {
                crate::types::Implementation {
                    name: "slow".into(),
                    version: "0.0.1".into(),
                }
            }
            async fn list_tools(&self, _cursor: Option<String>) -> anyhow::Result<ToolsPage> {
                Ok(ToolsPage::default())
            }
            async fn call_tool(
                &self,
                _name: &str,
                arguments: Value,
            ) -> anyhow::Result<CallToolResult> {
                if arguments["delay"].as_bool() == Some(true) {
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
                Ok(CallToolResult::from_text("bitti"))
            }
        }

        let (client_end, server_end) = in_process_pair(32);
        let client = Arc::new(McpClient::connect(Arc::new(client_end)));
        let peer = Arc::new(FakePeer {
            transport: Arc::new(server_end),
        });
        let _server_task = McpServer::serve(peer.transport.clone(), Arc::new(SlowEcho));

        let slow = Arc::clone(&client);
        let fast = Arc::clone(&client);
        let started = std::time::Instant::now();
        let (slow_out, fast_out) = tokio::join!(
            slow.call_tool("echo", json!({"delay": true})),
            fast.call_tool("echo", json!({"delay": false}))
        );
        let elapsed = started.elapsed();
        assert!(slow_out.is_ok() && fast_out.is_ok());
        // Eşzamanlı işlenmeseydi toplam süre 2×50 ms olurdu.
        assert!(
            elapsed < std::time::Duration::from_millis(90),
            "istekler sıralı işlendi: {elapsed:?}"
        );
        client.shutdown();
    }

    /// İş kuralı hatası `isError: true` gövdesiyle döner; bilinmeyen araç
    /// JSON-RPC hatası olur (`INVALID_PARAMS`).
    #[tokio::test]
    async fn business_error_returns_result_but_unknown_tool_is_rpc_error() {
        let handler = Arc::new(DemoHandler::with_tools(vec![echo_tool()]));
        let (client, _peer) = connect_pair(handler);

        let result = client
            .call_tool("echo", json!({"text": "x"}))
            .await
            .unwrap();
        assert!(!result.is_error);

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

    /// `resources/list` handler'ın sayfasını taşır.
    #[tokio::test]
    async fn resources_list_returns_handler_page() {
        struct Resourceful;
        #[async_trait]
        impl McpServerHandler for Resourceful {
            fn server_info(&self) -> crate::types::Implementation {
                crate::types::Implementation {
                    name: "kaynakli".into(),
                    version: "0.0.1".into(),
                }
            }
            fn capabilities(&self) -> crate::types::ServerCapabilities {
                crate::types::ServerCapabilities::tools_and_resources()
            }
            async fn list_tools(&self, _cursor: Option<String>) -> anyhow::Result<ToolsPage> {
                Ok(ToolsPage::default())
            }
            async fn call_tool(
                &self,
                _name: &str,
                _arguments: Value,
            ) -> anyhow::Result<CallToolResult> {
                Ok(CallToolResult::default())
            }
            async fn list_resources(
                &self,
                _cursor: Option<String>,
            ) -> anyhow::Result<ResourcesPage> {
                Ok(ResourcesPage {
                    resources: vec![Resource {
                        uri: "file:/// proje/okubeni.md".replace(' ', ""),
                        name: "oku-beni".into(),
                        title: None,
                        description: None,
                        mime_type: Some("text/markdown".into()),
                    }],
                    next_cursor: None,
                })
            }
        }

        let (client, _peer) = connect_pair(Arc::new(Resourceful));
        let page = client.list_resources(None).await.unwrap();
        assert_eq!(page.resources.len(), 1);
        assert_eq!(
            page.resources[0].mime_type.as_deref(),
            Some("text/markdown")
        );
        client.shutdown();
    }

    /// Handler varsayılan `list_resources` boş sayfa döndürür; desteklenmeyen
    /// kaynak bölümü yetenek beyanında yoktur.
    #[tokio::test]
    async fn default_resources_capability_is_absent() {
        let handler = Arc::new(DemoHandler::with_tools(vec![]));
        let (client, _peer) = connect_pair(handler);
        let info = client.initialize().await.unwrap();
        assert!(info.capabilities.resources.is_none());
        let page = client.list_resources(None).await.unwrap();
        assert!(page.resources.is_empty());
        client.shutdown();
    }

    /// Sunucu, bilinmeyen methoda `METHOD_NOT_FOUND`, bozuk satıra
    /// `PARSE_ERROR` döner; ikisi de id'li yanıt taşır.
    #[tokio::test]
    async fn unknown_method_and_malformed_line_get_standard_errors() {
        let handler = Arc::new(DemoHandler::with_tools(vec![]));
        let (client, peer) = connect_pair(handler);

        let error = client.request_raw("tools/yok", None).await.unwrap_err();
        match error {
            McpError::RequestFailed { code, .. } => assert_eq!(code, rpc::METHOD_NOT_FOUND),
            other => panic!("beklenmedik hata: {other:?}"),
        }

        // Bozuk satır: id'siz ham metin yazılır; sunucu id=null hata yanıtı
        // üretir (istemci pending'siz yanıtı sessizce yutar — davranışsal
        // doğrulama sızma testinde ayrıca yapılır).
        peer.transport
            .send_line("bu satır json değil")
            .await
            .unwrap();

        // Sunucu hâlâ yaşıyor: sonraki istek yine yanıtlanır.
        let pong = client.ping().await;
        assert!(pong.is_ok());
        client.shutdown();
    }

    /// Bozuk istek params `INVALID_PARAMS` döner.
    #[tokio::test]
    async fn missing_call_params_get_invalid_params() {
        let handler = Arc::new(DemoHandler::with_tools(vec![echo_tool()]));
        let (client, _peer) = connect_pair(handler);

        let error = client.request_raw("tools/call", None).await.unwrap_err();
        match error {
            McpError::RequestFailed { code, message, .. } => {
                assert_eq!(code, INVALID_PARAMS);
                assert!(message.contains("params"));
            }
            other => panic!("beklenmedik hata: {other:?}"),
        }
        client.shutdown();
    }

    /// Bildirimler (notifications/initialized) yanıt üretmez ve döngüyü
    /// bozmaz; akış sonrasında istekler çalışmaya devam eder.
    #[tokio::test]
    async fn notifications_are_silent_but_harmless() {
        let handler = Arc::new(DemoHandler::with_tools(vec![]));
        let (client, _peer) = connect_pair(handler);

        client
            .notify("notifications/initialized", None)
            .await
            .unwrap();
        client
            .notify("notifications/ser_besteci", None)
            .await
            .unwrap();

        let pong = client.ping().await;
        assert!(pong.is_ok());
        client.shutdown();
    }
}
