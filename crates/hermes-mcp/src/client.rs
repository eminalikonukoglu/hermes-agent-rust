//! MCP istemci tarafı: initialize el sıkışması, `tools/list`, `tools/call`,
//! `resources/list`, `ping` ve yanıt-id eşleme.
//!
//! Bekleyen istekler bir pending haritasında (`RpcId → oneshot`) tutulur;
//! tek okuyucu görevi yanıtları geldiği sırayla alır ve kimliğe göre dağıtır.
//! Bu sayede eşzamanlı istekler çakışmaz: yanıtlar sıra dışı gelse bile her
//! çağıran kendi yanıtını alır. Bağlantı kapanınca bekleyen tüm istekler
//! [`McpError::Closed`] ile reddedilir ve istemci kapanmış işaretlenir.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use serde_json::Value;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tracing::{debug, warn};

use crate::error::McpError;
use crate::rpc::{self, Incoming, RpcId, RpcNotification, RpcRequest, RpcResponse};
use crate::transport::Transport;
use crate::types::{
    CallToolParams, CallToolResult, ClientCapabilities, Implementation, InitializeParams,
    InitializeResult, PROTOCOL_VERSION, ResourcesPage, ToolsPage,
};

/// Bekleyen istek haritası: yanıt gelince oneshot üzerinden dağıtılır.
type Pending = Arc<Mutex<HashMap<RpcId, oneshot::Sender<Result<RpcResponse, McpError>>>>>;

/// Pending haritasının kilidini alır. Zehirlenme durumunda toparlanır: kilidi
/// tutarken panikleyen görevin bıraktığı bekleyenler kapatılarak (oneshot
/// düşürülerek) harita kullanılabilir durumda tutulur.
fn lock_pending(
    pending: &Pending,
) -> MutexGuard<'_, HashMap<RpcId, oneshot::Sender<Result<RpcResponse, McpError>>>> {
    match pending.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Bağlı bir MCP sunucusuna karşı konuşan istemci.
pub struct McpClient {
    transport: Arc<dyn Transport>,
    pending: Pending,
    closed: Arc<AtomicBool>,
    next_id: Arc<AtomicI64>,
    reader: JoinHandle<()>,
}

impl McpClient {
    /// İstemcinin kendini tanıtan adı (`clientInfo.name`).
    pub const CLIENT_NAME: &'static str = "hermes";

    /// Taşıyıcıyı devralır ve yanıt okuyucu görevini başlatır.
    #[must_use]
    pub fn connect(transport: Arc<dyn Transport>) -> Self {
        let pending: Pending = Arc::default();
        let closed = Arc::new(AtomicBool::new(false));
        let next_id = Arc::new(AtomicI64::new(1));
        let reader = tokio::spawn(read_loop(
            Arc::clone(&transport),
            Arc::clone(&pending),
            Arc::clone(&closed),
        ));
        Self {
            transport,
            pending,
            closed,
            next_id,
            reader,
        }
    }

    /// `initialize` el sıkışması; başarılıysa `notifications/initialized`
    /// bildirimi gönderilir.
    ///
    /// Sunucu, istenen [`PROTOCOL_VERSION`]'den farklı bir sürüm seçerse
    /// [`McpError::Protocol`] döner (v0 tek sürümü konuşur).
    ///
    /// # Hatalar
    /// Taşıma, protokol ya da sunucu hataları.
    pub async fn initialize(&self) -> Result<InitializeResult, McpError> {
        let params = InitializeParams {
            protocol_version: PROTOCOL_VERSION.to_owned(),
            capabilities: ClientCapabilities::default(),
            client_info: Implementation {
                name: Self::CLIENT_NAME.to_owned(),
                version: env!("CARGO_PKG_VERSION").to_owned(),
            },
        };
        let raw = self
            .request("initialize", Some(serde_json::to_value(&params)?))
            .await?;
        let result: InitializeResult = serde_json::from_value(raw)?;
        if result.protocol_version != PROTOCOL_VERSION {
            return Err(McpError::Protocol(format!(
                "sunucu desteklenmeyen protokol sürümü seçti: {} (beklenen {PROTOCOL_VERSION})",
                result.protocol_version
            )));
        }
        debug!(server = %result.server_info.name, "MCP el sıkışması tamam");
        self.notify("notifications/initialized", None).await?;
        Ok(result)
    }

    /// Araç listesinin bir sayfasını ister.
    ///
    /// # Hatalar
    /// Taşıma, protokol ya da sunucu hataları.
    pub async fn list_tools(&self, cursor: Option<String>) -> Result<ToolsPage, McpError> {
        let params = cursor.map(|cursor| serde_json::json!({ "cursor": cursor }));
        let raw = self.request("tools/list", params).await?;
        Ok(serde_json::from_value(raw)?)
    }

    /// Bir aracı çağırır; iş kuralı hatası (`isError: true`) **hata değildir**,
    /// sonuç gövdesi içinde döner ([`CallToolResult::is_error`]).
    ///
    /// # Hatalar
    /// Taşıma, protokol ya da sunucu hataları (ör. bilinmeyen araç →
    /// `INVALID_PARAMS`).
    pub async fn call_tool(
        &self,
        name: &str,
        arguments: Value,
    ) -> Result<CallToolResult, McpError> {
        let params = CallToolParams {
            name: name.to_owned(),
            arguments,
        };
        let raw = self
            .request("tools/call", Some(serde_json::to_value(&params)?))
            .await?;
        Ok(serde_json::from_value(raw)?)
    }

    /// Kaynak listesinin bir sayfasını ister (sunucu desteklemiyorsa
    /// `METHOD_NOT_FOUND` döner; arayan istersen boş sayfaya çevirir).
    ///
    /// # Hatalar
    /// Taşıma, protokol ya da sunucu hataları.
    pub async fn list_resources(&self, cursor: Option<String>) -> Result<ResourcesPage, McpError> {
        let params = cursor.map(|cursor| serde_json::json!({ "cursor": cursor }));
        let raw = self.request("resources/list", params).await?;
        Ok(serde_json::from_value(raw)?)
    }

    /// Uçtan uca canlılık yoklaması.
    ///
    /// # Hatalar
    /// Taşıma ya da sunucu hataları.
    pub async fn ping(&self) -> Result<(), McpError> {
        self.request("ping", None).await?;
        Ok(())
    }

    /// Tipizlenmemiş ham istek: v0'daki tipizli yüzün kapsamadığı methodlar
    /// (sunucu uzantıları, testler) için uzantı noktası.
    ///
    /// # Hatalar
    /// [`McpClient::request`] ile aynı.
    pub async fn request_raw(
        &self,
        method: &str,
        params: Option<Value>,
    ) -> Result<Value, McpError> {
        self.request(method, params).await
    }

    /// Bildirim gönderir (yanıt beklenmez).
    ///
    /// # Hatalar
    /// Taşıma hataları.
    pub async fn notify(&self, method: &str, params: Option<Value>) -> Result<(), McpError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(McpError::Closed);
        }
        let notification = RpcNotification::new(method, params);
        let line = notification
            .to_line()
            .map_err(|err| McpError::Protocol(format!("bildirim serileştirilemedi: {err}")))?;
        self.transport.send_line(&line).await?;
        Ok(())
    }

    /// İstemciyi kapatır: okuyucu görevi durdurulur ve kapanış işaretlenir.
    /// Kapanış sonrası yeni istekler [`McpError::Closed`] döndürür; bekleyen
    /// isteklerin bekleyenleri okuyucu düşürüldüğünde kapanır.
    ///
    /// Not: MCP 2025-06-18'de ayrı bir shutdown methodu yoktur; bağlantı
    /// kapanışı transport'a terk edilir (stdio senaryosunda süreci yöneten
    /// taraf child'ı sonlandırır).
    pub fn shutdown(&self) {
        self.closed.store(true, Ordering::Release);
        self.reader.abort();
    }

    /// Bir istek gönderir ve eşleşen yanıtı bekler.
    async fn request(&self, method: &str, params: Option<Value>) -> Result<Value, McpError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(McpError::Closed);
        }
        let id = RpcId::Number(self.next_id.fetch_add(1, Ordering::Relaxed));
        let (sender, receiver) = oneshot::channel();
        lock_pending(&self.pending).insert(id.clone(), sender);

        let request = RpcRequest::new(id.clone(), method, params);
        let send_result = match request.to_line() {
            Ok(line) => self.transport.send_line(&line).await,
            Err(err) => Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("istek serileştirilemedi: {err}"),
            )),
        };

        if let Err(err) = send_result {
            // İstek telde kalmadıysa bekleyeni temizle (sızıntı yok) ve
            // bağlantıyı kapanmış işaretle: yazma yolu ölmüşse okuma yolu da
            // kısa süre içinde ölür; istemci tutarlı biçimde kapanır.
            lock_pending(&self.pending).remove(&id);
            self.closed.store(true, Ordering::Release);
            return Err(McpError::Io(err));
        }

        match receiver.await {
            Ok(Ok(response)) => {
                if let Some(error) = response.error {
                    return Err(McpError::RequestFailed {
                        code: error.code,
                        message: error.message,
                        data: error.data,
                    });
                }
                Ok(response.result.unwrap_or(Value::Null))
            }
            // Okuyucu görev bekleyene hata bıraktı: bağlantı ölü.
            Ok(Err(error)) => Err(error),
            // Bekleyen oneshot düştü: okuyucu görev sonlanmış, bağlantı ölü.
            Err(_) => Err(McpError::Closed),
        }
    }
}

/// Yanıt okuma döngüsü: satırları sınıflandırır ve pending haritasına dağıtır.
async fn read_loop(transport: Arc<dyn Transport>, pending: Pending, closed: Arc<AtomicBool>) {
    while let Some(line) = transport.read_line().await {
        match rpc::parse_line(&line) {
            Ok(Incoming::Response(response)) => {
                let waiter = lock_pending(&pending).remove(&response.id);
                match waiter {
                    Some(waiter) => {
                        let _ = waiter.send(Ok(response));
                    }
                    None => warn!(id = ?response.id, "bilinmeyen id'li yanıt yok sayıldı"),
                }
            }
            Ok(Incoming::Request(request)) => {
                warn!(method = %request.method, "sunucu-kaynaklı istek v0'da desteklenmez");
            }
            Ok(Incoming::Notification(notification)) => {
                debug!(method = %notification.method, "sunucu bildirimi yok sayıldı");
            }
            Err(parse_error) => {
                warn!(
                    line = %line,
                    "bozuk yanıt satırı yok sayıldı: {}",
                    parse_error.error.message
                );
            }
        }
    }
    closed.store(true, Ordering::Release);
    let waiting: Vec<_> = lock_pending(&pending).drain().collect();
    for (_, waiter) in waiting {
        let _ = waiter.send(Err(McpError::Closed));
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::transport::in_process_pair;
    use serde_json::json;
    use std::time::Duration;

    /// İki eşzamanlı isteğin sıra dışı yanıtları doğru çağırana yönlendirilir:
    /// pending haritasının temel sözleşmesi.
    #[tokio::test]
    async fn parallel_requests_match_responses_by_id() {
        let (client_end, server_end) = in_process_pair(64);
        let client = Arc::new(McpClient::connect(Arc::new(client_end)));
        let server = Arc::new(server_end);

        // Sunucu tarafı koreografisi arka planda: iki istek satırını okur,
        // ikinciye ÖNCE yanıt yazar (sıra dışı geliş).
        let choreography = tokio::spawn({
            let server = Arc::clone(&server);
            async move {
                let line_one = server.read_line().await.unwrap();
                let line_two = server.read_line().await.unwrap();
                let id_one = extract_id(&line_one);
                let id_two = extract_id(&line_two);
                assert_ne!(id_one, id_two);
                let second_payload =
                    RpcResponse::success(RpcId::Number(id_two), json!({"who": "second"}))
                        .to_line()
                        .unwrap();
                server.send_line(&second_payload).await.unwrap();
                let first_payload =
                    RpcResponse::success(RpcId::Number(id_one), json!({"who": "first"}))
                        .to_line()
                        .unwrap();
                server.send_line(&first_payload).await.unwrap();
            }
        });

        let one = Arc::clone(&client);
        let two = Arc::clone(&client);
        let (first, second) = tokio::join!(
            one.request("slow", Some(json!({"who": "first"}))),
            two.request("fast", Some(json!({"who": "second"})))
        );

        choreography.await.unwrap();
        assert_eq!(first.unwrap(), json!({"who": "first"}));
        assert_eq!(second.unwrap(), json!({"who": "second"}));
        client.shutdown();
    }

    /// Gerçek sunucu gecikmesiyle: yavaş olan id=1 yanıtı, id=2 yanıtından
    /// sonra gelse bile eşleşme doğru kalır.
    #[tokio::test]
    async fn out_of_order_arrival_is_resolved_via_pending_map() {
        let (client_end, server_end) = in_process_pair(64);
        let client = Arc::new(McpClient::connect(Arc::new(client_end)));
        let server = Arc::new(server_end);

        // Koreografi: id=1 gecikmeli, id=2 hemen.
        let choreography = tokio::spawn({
            let server = Arc::clone(&server);
            async move {
                let _request_one = server.read_line().await.unwrap();
                let _request_two = server.read_line().await.unwrap();
                let quick_payload = RpcResponse::success(RpcId::Number(2), json!("ikinci"))
                    .to_line()
                    .unwrap();
                server.send_line(&quick_payload).await.unwrap();
                tokio::time::sleep(Duration::from_millis(20)).await;
                let slow_payload = RpcResponse::success(RpcId::Number(1), json!("birinci"))
                    .to_line()
                    .unwrap();
                server.send_line(&slow_payload).await.unwrap();
            }
        });

        let one = Arc::clone(&client);
        let two = Arc::clone(&client);
        let (first, second) = tokio::join!(
            one.request("op", Some(json!(1))),
            two.request("op", Some(json!(2)))
        );

        choreography.await.unwrap();
        assert_eq!(first.unwrap(), json!("birinci"));
        assert_eq!(second.unwrap(), json!("ikinci"));
        client.shutdown();
    }

    /// Bilinmeyen id'li yanıt yutulur (çökmez, zehirlenmez) ve sonraki gerçek
    /// yanıt yine doğru eşleşir.
    #[tokio::test]
    async fn unknown_response_id_is_ignored_without_poisoning() {
        let (client_end, server_end) = in_process_pair(64);
        let client = Arc::new(McpClient::connect(Arc::new(client_end)));
        let server = Arc::new(server_end);

        let caller = Arc::clone(&client);
        let call = tokio::spawn(async move { caller.request("op", None).await });
        wait_for_pending(&client, 1).await;

        let stray_payload = RpcResponse::success(RpcId::Number(999), json!("yabancı"))
            .to_line()
            .unwrap();
        server.send_line(&stray_payload).await.unwrap();
        let real_payload = RpcResponse::success(RpcId::Number(1), json!("gerçek"))
            .to_line()
            .unwrap();
        server.send_line(&real_payload).await.unwrap();

        assert_eq!(call.await.unwrap().unwrap(), json!("gerçek"));
        client.shutdown();
    }

    /// Bağlantı kapanınca bekleyen istek `Closed` ile reddedilir ve sonraki
    /// istekler anında `Closed` döner.
    #[tokio::test]
    async fn closed_connection_fails_pending_and_future_requests() {
        let (client_end, server_end) = in_process_pair(8);
        let client = Arc::new(McpClient::connect(Arc::new(client_end)));

        let caller = Arc::clone(&client);
        let call = tokio::spawn(async move { caller.request("op", None).await });
        wait_for_pending(&client, 1).await;

        drop(server_end); // Karşı uç kapandı: okuyucu EOF görür.

        let outcome = call.await.unwrap();
        assert!(matches!(outcome, Err(McpError::Closed)));

        let after = client.request("op", None).await;
        assert!(matches!(after, Err(McpError::Closed)));
        client.shutdown();
    }
    /// Yazma yolu kırıldığında istek `Io` hatasıyla döner ve istemci kapanmış
    /// işaretlenir; sonraki istek `Closed` döner.
    #[tokio::test]
    async fn broken_write_marks_client_closed() {
        let (client_end, server_end) = in_process_pair(8);
        let client = Arc::new(McpClient::connect(Arc::new(client_end)));
        drop(server_end); // Alıcı yok: ilk yazma BrokenPipe döner.

        let outcome = client.request("op", None).await;
        assert!(matches!(outcome, Err(McpError::Io(_))));

        let after = client.request("op", None).await;
        assert!(matches!(after, Err(McpError::Closed)));
        client.shutdown();
    }

    /// Pending haritasında beklenen sayıda bekleyen olana dek kısa bekler;
    /// istek satırının telde göründüğünü deterministik kılan test yardımcısı.
    async fn wait_for_pending(client: &McpClient, expected: usize) {
        for _ in 0..200 {
            if lock_pending(&client.pending).len() >= expected {
                return;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        panic!("bekleyen istek zamanında görülmedi");
    }

    fn extract_id(line: &str) -> i64 {
        let value: Value = serde_json::from_str(line).unwrap();
        value["id"].as_i64().unwrap_or(-1)
    }
}
