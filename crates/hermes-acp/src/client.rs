//! ACP istemci tarafı (test istemcisi + in-process editör benzetimi).
//!
//! İstek/yanıt eşlemesi `hermes-mcp` ile aynı pending haritası desenidir;
//! fark, sunucunun `session/update` **bildirimlerinin** de akmasıdır: okuyucu
//! görevi bildirimleri ayıklayıp güncelleme kanalına yazar. [`AcpClient::
//! connect`] hem istemciyi hem bu kanalın alıcısını döndürür; testler prompt
//! çağrısını arka planda bekletip güncellemeleri alıcıdan tüketir.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tracing::{debug, warn};

use crate::error::AcpError;
use crate::rpc::{self, Incoming, RpcId, RpcNotification, RpcRequest, RpcResponse};
use crate::transport::Transport;
use crate::types::{
    CancelParams, InitializeParams, InitializeResponse, METHOD_SESSION_CANCEL,
    METHOD_SESSION_UPDATE, NewSessionParams, NewSessionResponse, PROTOCOL_VERSION, PromptBlock,
    PromptRequest, PromptResponse, SessionUpdate, UpdateParams,
};

/// Bekleyen istek haritası.
type Pending = Arc<Mutex<HashMap<RpcId, oneshot::Sender<Result<RpcResponse, AcpError>>>>>;

/// Bekleyen güncelleme akışı: `(session_id, SessionUpdate)` çiftleri.
pub type UpdateStream = mpsc::UnboundedReceiver<(String, SessionUpdate)>;

/// Pending haritasının kilidi; zehirlenmede toparlanır.
fn lock_pending(
    pending: &Pending,
) -> std::sync::MutexGuard<'_, HashMap<RpcId, oneshot::Sender<Result<RpcResponse, AcpError>>>> {
    match pending.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// ACP ajanına bağlı istemci.
pub struct AcpClient {
    transport: Arc<dyn Transport>,
    pending: Pending,
    closed: Arc<AtomicBool>,
    next_id: Arc<AtomicI64>,
    reader: JoinHandle<()>,
}

impl AcpClient {
    /// İstemcinin kendini tanıtan adı.
    pub const CLIENT_NAME: &'static str = "hermes";

    /// Taşıyıcıyı devralır; güncelleme akışının alıcısını döndürür.
    ///
    /// Kanal sınırsızdır (istemci yavaşsa bildirimler kaybolmaz); alıcı
    /// düşürüldüğünde okuyucu görevi bildirimleri sessizce yutar.
    #[must_use]
    pub fn connect(transport: Arc<dyn Transport>) -> (Self, UpdateStream) {
        let pending: Pending = Arc::default();
        let closed = Arc::new(AtomicBool::new(false));
        let next_id = Arc::new(AtomicI64::new(1));
        let (update_sender, update_receiver) = mpsc::unbounded_channel();
        let reader = tokio::spawn(read_loop(
            Arc::clone(&transport),
            Arc::clone(&pending),
            Arc::clone(&closed),
            update_sender,
        ));
        let client = Self {
            transport,
            pending,
            closed,
            next_id,
            reader,
        };
        (client, update_receiver)
    }

    /// `initialize` el sıkışması (v0 istemci beyanı boş kümedir).
    ///
    /// # Hatalar
    /// Taşıma, protokol ya da sunucu hataları.
    pub async fn initialize(&self) -> Result<InitializeResponse, AcpError> {
        let params = InitializeParams {
            protocol_version: PROTOCOL_VERSION,
            client_capabilities: Default::default(),
        };
        let raw = self
            .raw_request("initialize", Some(serde_json::to_value(&params)?))
            .await?;
        Ok(serde_json::from_value(raw)?)
    }

    /// `session/new`: yeni oturum açar.
    ///
    /// # Hatalar
    /// Taşıma, protokol ya da sunucu hataları.
    pub async fn new_session(&self, cwd: Option<String>) -> Result<NewSessionResponse, AcpError> {
        let params = NewSessionParams {
            cwd,
            ..NewSessionParams::default()
        };
        let raw = self
            .raw_request("session/new", Some(serde_json::to_value(&params)?))
            .await?;
        Ok(serde_json::from_value(raw)?)
    }

    /// `session/prompt`: turn başlatır ve yanıtını bekler. Canlı güncellemeler
    /// `connect`'ten dönen kanala akar; yanıt kapanış damgasıdır.
    ///
    /// # Hatalar
    /// Taşıma, protokol ya da sunucu hataları.
    pub async fn prompt(
        &self,
        session_id: &str,
        prompt: Vec<PromptBlock>,
    ) -> Result<PromptResponse, AcpError> {
        let params = PromptRequest {
            session_id: session_id.to_owned(),
            prompt,
        };
        let raw = self
            .raw_request("session/prompt", Some(serde_json::to_value(&params)?))
            .await?;
        Ok(serde_json::from_value(raw)?)
    }

    /// Tek satırlık metin promptu için kısayol.
    ///
    /// # Hatalar
    /// [`AcpClient::prompt`] ile aynı.
    pub async fn prompt_text(
        &self,
        session_id: &str,
        text: impl Into<String>,
    ) -> Result<PromptResponse, AcpError> {
        self.prompt(session_id, vec![PromptBlock::text(text)]).await
    }

    /// Tipizlenmemiş ham istek (testler ve uzantı methodları için).
    ///
    /// # Hatalar
    /// Taşıma, protokol ya da sunucu hataları.
    pub async fn raw_request(
        &self,
        method: &str,
        params: Option<Value>,
    ) -> Result<Value, AcpError> {
        self.request(method, params).await
    }

    /// `session/cancel` bildirimi: aktif turn'in iptalini talep eder.
    ///
    /// ACP spec'i gereği **bildirimdir** — yanıt beklenmez (fire-and-forget);
    /// turn'in gerçekten iptal olup olmadığı `session/update` akışındaki
    /// `done` damgasından (stop_reason `cancelled`) okunur.
    ///
    /// # Hatalar
    /// Taşıma veya serileştirme hataları.
    pub async fn cancel(&self, session_id: &str) -> Result<(), AcpError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(AcpError::Closed);
        }
        let params = CancelParams {
            session_id: session_id.to_owned(),
        };
        let notification =
            RpcNotification::new(METHOD_SESSION_CANCEL, Some(serde_json::to_value(&params)?));
        let line = notification.to_line().map_err(|err| {
            AcpError::Protocol(format!("cancel bildirimi serileştirilemedi: {err}"))
        })?;
        self.transport.send_line(&line).await?;
        Ok(())
    }

    /// İstemciyi kapatır: okuyucu görevi durdurulur ve kapanış işaretlenir.
    /// Kapanış sonrası yeni istekler [`AcpError::Closed`] döndürür.
    pub fn shutdown(&self) {
        self.closed.store(true, Ordering::Release);
        self.reader.abort();
    }

    /// Bir istek gönderir ve eşleşen yanıtı bekler.
    async fn request(&self, method: &str, params: Option<Value>) -> Result<Value, AcpError> {
        if self.closed.load(Ordering::Acquire) {
            return Err(AcpError::Closed);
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
            lock_pending(&self.pending).remove(&id);
            self.closed.store(true, Ordering::Release);
            return Err(AcpError::Io(err));
        }

        match receiver.await {
            Ok(Ok(response)) => {
                if let Some(error) = response.error {
                    return Err(AcpError::RequestFailed {
                        code: error.code,
                        message: error.message,
                        data: error.data,
                    });
                }
                Ok(response.result.unwrap_or(Value::Null))
            }
            Ok(Err(error)) => Err(error),
            Err(_) => Err(AcpError::Closed),
        }
    }
}

/// Yanıt/bildirim okuma döngüsü: yanıtlar pending'e, `session/update`
/// bildirimleri güncelleme kanalına gider.
async fn read_loop(
    transport: Arc<dyn Transport>,
    pending: Pending,
    closed: Arc<AtomicBool>,
    updates: mpsc::UnboundedSender<(String, SessionUpdate)>,
) {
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
            Ok(Incoming::Notification(notification))
                if notification.method == METHOD_SESSION_UPDATE =>
            {
                let params = notification.params.as_ref();
                let params: Option<UpdateParams> = params.and_then(|raw| {
                    serde_json::from_value(raw.clone())
                        .inspect_err(
                            |err| warn!(error = %err, "session/update params çözümlenemedi"),
                        )
                        .ok()
                });
                match params {
                    Some(UpdateParams { session_id, update }) => {
                        if updates.send((session_id, update)).is_err() {
                            debug!("güncelleme alıcısı kapandı; bildirim yutuldu");
                        }
                    }
                    None => warn!("session/update bildirimi params'sız geldi"),
                }
            }
            Ok(Incoming::Notification(notification)) => {
                debug!(method = %notification.method, "bilinmeyen bildirim yok sayıldı");
            }
            Ok(Incoming::Request(request)) => {
                warn!(method = %request.method, "ajan-kaynaklı istek v0'da desteklenmez");
            }
            Err(parse_error) => {
                warn!(
                    line = %line,
                    "bozuk satır yok sayıldı: {}",
                    parse_error.error.message
                );
            }
        }
    }
    closed.store(true, Ordering::Release);
    let waiting: Vec<_> = lock_pending(&pending).drain().collect();
    for (_, waiter) in waiting {
        let _ = waiter.send(Err(AcpError::Closed));
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::transport::in_process_pair;
    use serde_json::json;

    /// Kapalı bağlantı ham istekleri `Closed` ile reddeder; bekleyen istek
    /// de kapanışta reddedilir.
    #[tokio::test]
    async fn closed_connection_fails_requests() {
        let (client_end, server_end) = in_process_pair(8);
        let (client, updates) = AcpClient::connect(Arc::new(client_end));
        drop(server_end);
        drop(updates);

        let outcome = client.raw_request("session/new", None).await;
        // Ya send hatası (Io) ya da okuyucunun gördüğü kapanış (Closed).
        assert!(matches!(
            outcome,
            Err(AcpError::Closed) | Err(AcpError::Io(_))
        ));
        client.shutdown();
    }

    /// Yanıt gelmeden önce gelen güncellemeler kanala düşer; yanıt pending'i
    /// çözümler. Sıra dışı karışım kaybolmaz.
    #[tokio::test]
    async fn updates_and_responses_are_demultiplexed() {
        let (client_end, server_end) = in_process_pair(32);
        let (client, mut updates) = AcpClient::connect(Arc::new(client_end));
        let server = Arc::new(server_end);

        // Yanıtın ÖNCE bir güncelleme bildirimi yazılır (kanal tamponlu;
        // istemciye gelen sıra korunur), sonra yanıt.
        let chunk = crate::types::SessionUpdate::agent_message_chunk("parça");
        let notification = rpc::RpcNotification::new(
            crate::types::METHOD_SESSION_UPDATE,
            Some(json!({"sessionId": "s-1", "update": chunk})),
        );
        server
            .send_line(&notification.to_line().unwrap())
            .await
            .unwrap();
        let response = RpcResponse::success(RpcId::Number(1), json!({"stopReason": "end_turn"}));
        server
            .send_line(&response.to_line().unwrap())
            .await
            .unwrap();

        let (raw, update_item) = tokio::join!(client.raw_request("session/prompt", None), async {
            updates.recv().await.unwrap()
        });

        let (sid, update) = update_item;
        assert_eq!(sid, "s-1");
        assert_eq!(
            update,
            crate::types::SessionUpdate::agent_message_chunk("parça")
        );

        let raw = raw.unwrap();
        assert_eq!(raw["stopReason"], json!("end_turn"));
        client.shutdown();
    }
}
