//! ACP sunucu tarafı: [`AcpAgentServer`] handler sözleşmesi, `session/update`
//! güncelleme kancaı ([`AcpUpdateSink`]) ve JSONL servis döngüsü.
//!
//! ## hermes-agent bağlantısı (gerçek wiring)
//!
//! Gerçek ajan wiring'i [`crate::agent::HermesAcpAgent`] içinde yaşar:
//! `session/prompt` → [`hermes_agent::run_simple_turn`] → event pompası
//! ([`crate::bridge::turn_event_to_update`] → [`AcpUpdateSink`]). Bu modülün
//! kendisi handler-agnostiktir; test ajanları (`ScriptedAgent` benzeri) de
//! aynı sözleşmeyi uygular:
//!
//! 1. [`crate::bridge::turn_event_to_update`] `hermes_agent::TurnEvent`
//!    akışını [`SessionUpdate`]'e çevirir (text/tool/done eşlemesi).
//! 2. [`HermesAcpAgent::prompt`] turn'i senkron koşturur ve eventleri
//!    sırayla sink'e yazar (pompa görevi streaming'a geçince async göreve
//!    taşınır).
//! 3. Terminal event stop-reason'u belirler (`TurnEvent::TurnCompleted` /
//!    `TurnFailed` / `TurnCancelled` üçlemesi).
//!
//! `hermes-agent`'ın Phase-1 iskeleti streaming üretmediğinden (TextDelta
//! prototipte boş), gerçek chunk akışı streaming parser geldiğinde canlanır;
//! bu crate'in yüzeyi buna hazırdır.

use std::sync::Arc;

use async_trait::async_trait;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::task::JoinHandle;
use tracing::{debug, warn};

use crate::error::AcpError;
use crate::rpc::{self, Incoming, RpcError, RpcId, RpcNotification, RpcRequest, RpcResponse};
use crate::transport::Transport;
use crate::types::{
    CancelParams, InitializeParams, InitializeResponse, METHOD_INITIALIZE, METHOD_SESSION_CANCEL,
    METHOD_SESSION_NEW, METHOD_SESSION_PROMPT, METHOD_SESSION_UPDATE, NewSessionParams,
    NewSessionResponse, PromptRequest, PromptResponse, SessionUpdate, UpdateParams,
};

/// Handler'ın prompt sırasında istemciye `session/update` bildirimi
/// göndermesini sağlayan kanca.
///
/// Sink, servis döngüsüyle aynı transport'u paylaşır; bildirimler tek yazma
/// yolunda sırayla gider. Clone edilebilir; `session_id` sabittir.
#[derive(Clone)]
pub struct AcpUpdateSink {
    transport: Arc<dyn Transport>,
    session_id: String,
}

impl AcpUpdateSink {
    /// Yeni sink kurar (servis döngüsü prompt isteğini dağıtırken oluşturur).
    #[must_use]
    pub fn new(transport: Arc<dyn Transport>, session_id: impl Into<String>) -> Self {
        Self {
            transport,
            session_id: session_id.into(),
        }
    }

    /// Güncellemenin ait olduğu oturum kimliği.
    #[must_use]
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Bir `session/update` bildirimi yazar.
    ///
    /// # Hatalar
    /// Serileştirme ya da transport hataları.
    pub async fn send(&self, update: SessionUpdate) -> Result<(), AcpError> {
        let params = UpdateParams {
            session_id: self.session_id.clone(),
            update,
        };
        let notification =
            RpcNotification::new(METHOD_SESSION_UPDATE, Some(serde_json::to_value(&params)?));
        let line = notification
            .to_line()
            .map_err(|err| AcpError::Protocol(format!("güncelleme serileştirilemedi: {err}")))?;
        self.transport.send_line(&line).await?;
        Ok(())
    }

    /// Asistan metin parçası yazar.
    ///
    /// # Hatalar
    /// [`AcpUpdateSink::send`] ile aynı.
    pub async fn agent_message_chunk(&self, text: impl Into<String>) -> Result<(), AcpError> {
        self.send(SessionUpdate::agent_message_chunk(text)).await
    }

    /// Araç çağrısı başlangıcı yazar.
    ///
    /// # Hatalar
    /// [`AcpUpdateSink::send`] ile aynı.
    pub async fn tool_call_started(
        &self,
        tool_call_id: impl Into<String>,
        name: impl Into<String>,
    ) -> Result<(), AcpError> {
        self.send(SessionUpdate::tool_call_started(tool_call_id, name))
            .await
    }

    /// Araç çağrısı durum güncellemesi yazar.
    ///
    /// # Hatalar
    /// [`AcpUpdateSink::send`] ile aynı.
    pub async fn tool_call_status(
        &self,
        tool_call_id: impl Into<String>,
        status: crate::types::ToolCallStatus,
        message: Option<String>,
    ) -> Result<(), AcpError> {
        self.send(SessionUpdate::tool_call_status(
            tool_call_id,
            status,
            message,
        ))
        .await
    }

    /// Turn akışının bitiş damgasını yazar.
    ///
    /// # Hatalar
    /// [`AcpUpdateSink::send`] ile aynı.
    pub async fn done(
        &self,
        stop_reason: Option<crate::types::StopReason>,
    ) -> Result<(), AcpError> {
        self.send(SessionUpdate::Done { stop_reason }).await
    }
}

impl std::fmt::Debug for AcpUpdateSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcpUpdateSink")
            .field("session_id", &self.session_id)
            .finish_non_exhaustive()
    }
}

/// ACP ajanının davranış sözleşmesi. Somut uygulama oturum tablosunu ve turn
/// üretimini yönetir; transport ve zarf yönetimi servis döngüsündedir.
///
/// Gerçek ajan wiring'i için modül dokümanındaki "bağlanma kancası"
/// bölümüne bakın.
#[async_trait]
pub trait AcpAgentServer: Send + Sync {
    /// `initialize` el sıkışmasını yanıtlar; varsayılan uygulama kendi
    /// sürüm beyanını yansıtır.
    ///
    /// # Hatalar
    /// [`AcpError::Handler`] `INTERNAL_ERROR` olarak tele yazılır.
    async fn initialize(&self, _params: InitializeParams) -> Result<InitializeResponse, AcpError> {
        Ok(InitializeResponse {
            protocol_version: crate::types::PROTOCOL_VERSION,
            agent_capabilities: Default::default(),
        })
    }

    /// `session/new`: yeni oturum açar ve kimliğini döndürür.
    ///
    /// # Hatalar
    /// [`AcpError::Handler`] `INTERNAL_ERROR` olarak tele yazılır.
    async fn new_session(&self, params: NewSessionParams) -> Result<NewSessionResponse, AcpError>;

    /// `session/prompt`: turn üretimini başlatır. Canlı güncellemeler
    /// (`agent_message_chunk`, `tool_call`, `tool_call_update`, `done`)
    /// dönen yanıt ÖNCE [`AcpUpdateSink`] üzerinden akar; yanıt, akışın
    /// kapanış damgasıdır.
    ///
    /// # Hatalar
    /// [`AcpError::Handler`] `INTERNAL_ERROR` olarak tele yazılır.
    async fn prompt(
        &self,
        session_id: &str,
        prompt: Vec<crate::types::PromptBlock>,
        updates: AcpUpdateSink,
    ) -> Result<PromptResponse, AcpError>;

    /// `session/cancel` bildirimi: istemci bu oturumdaki aktif turn'in
    /// iptalini talep eder. ACP spec'inde bildirimdir — yanıt üretilmez;
    /// hatalar servis döngüsünce loglanır ve döngü devam eder.
    ///
    /// Varsayılan uygulama yok sayar (iptali desteklemeyen ajanlar için
    /// güvenli no-op: aktif turn kendi akışına göre tamamlanır).
    ///
    /// # Hatalar
    /// Uygulama özel hata üretebilir; bu hata yalnız log'a düşer.
    async fn cancel(&self, _session_id: &str) -> Result<(), AcpError> {
        Ok(())
    }
}

/// ACP ajan sunucusu: bir [`Transport`] üzerinden JSONL servis döngüsünü
/// yürütür.
#[derive(Debug, Default)]
pub struct AcpServer;

impl AcpServer {
    /// Servis döngüsünü arka plan görevi olarak başlatır; transport EOF'ta
    /// görev kendiliğinden biter.
    #[must_use]
    pub fn serve(
        transport: Arc<dyn Transport>,
        handler: Arc<dyn AcpAgentServer>,
    ) -> JoinHandle<()> {
        tokio::spawn(Self::run(transport, handler))
    }

    /// Servis döngüsünün gövdesi.
    pub async fn run(transport: Arc<dyn Transport>, handler: Arc<dyn AcpAgentServer>) {
        loop {
            let Some(line) = transport.read_line().await else {
                debug!("ACP sunucu transport kapandı; döngü bitti");
                return;
            };
            match rpc::parse_line(&line) {
                Ok(Incoming::Request(request)) => {
                    // Prompt'lar uzun sürebilir: her istek ayrı görevde
                    // işlenir; okuyucu döngü tıkanmaz.
                    tokio::spawn(handle_request(
                        Arc::clone(&transport),
                        Arc::clone(&handler),
                        request,
                    ));
                }
                Ok(Incoming::Notification(notification)) => {
                    if notification.method == METHOD_SESSION_CANCEL {
                        // `session/cancel`: ACP spec'inde istemci iptal
                        // bildirimi. Params çözümlenemiyorsa bildirim sessizce
                        // düşer (bildirimler yanıt taşımadığından telde hata
                        // bildirme yolu yoktur; log yeterlidir).
                        let parsed = notification
                            .params
                            .as_ref()
                            .map(|raw| serde_json::from_value::<CancelParams>(raw.clone()));
                        match parsed {
                            Some(Ok(params)) => {
                                if let Err(err) = handler.cancel(&params.session_id).await {
                                    warn!(
                                        session = %params.session_id,
                                        error = %err,
                                        "session/cancel işlenemedi"
                                    );
                                }
                            }
                            Some(Err(err)) => {
                                warn!(error = %err, "session/cancel params çözümlenemedi");
                            }
                            None => {
                                warn!("session/cancel bildirimi params'sız geldi");
                            }
                        }
                    } else {
                        debug!(method = %notification.method, "ACP bildirimi kayda alındı (v0 pasif)");
                    }
                }
                Ok(Incoming::Response(response)) => {
                    warn!(id = ?response.id, "ACP sunucusu istemci yanıtı aldı; yok sayıldı");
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
    handler: Arc<dyn AcpAgentServer>,
    request: RpcRequest,
) {
    let outcome: Result<Value, RpcError> = dispatch(&transport, &handler, &request).await;
    let response = match outcome {
        Ok(result) => RpcResponse::success(request.id, result),
        Err(error) => RpcResponse::failure(request.id, error),
    };
    if let Err(err) = write_response(&transport, &response).await {
        warn!(error = %err, "ACP yanıtı yazılamadı");
    }
}

/// Method'u handler çağrısına çevirir. Transport referansı sink kurulumu
/// için geçirilir: prompt güncellemeleri servisin aynı yazma yolundan
/// sırayla gider.
async fn dispatch(
    transport: &Arc<dyn Transport>,
    handler: &Arc<dyn AcpAgentServer>,
    request: &RpcRequest,
) -> Result<Value, RpcError> {
    match request.method.as_str() {
        METHOD_INITIALIZE => {
            let params: InitializeParams = parse_params(request.params.as_ref())?;
            let result = handler.initialize(params).await.map_err(acp_to_rpc)?;
            Ok(serde_json::to_value(result)?)
        }
        METHOD_SESSION_NEW => {
            let params: NewSessionParams = parse_params(request.params.as_ref())?;
            let result = handler.new_session(params).await.map_err(acp_to_rpc)?;
            Ok(serde_json::to_value(result)?)
        }
        METHOD_SESSION_PROMPT => {
            let params: PromptRequest = parse_params(request.params.as_ref())?;
            let sink = AcpUpdateSink::new(Arc::clone(transport), params.session_id.clone());
            let result = handler
                .prompt(&params.session_id, params.prompt, sink)
                .await
                .map_err(acp_to_rpc)?;
            Ok(serde_json::to_value(result)?)
        }
        other => Err(RpcError::method_not_found(other)),
    }
}

/// [`AcpError`]'ı tel hata nesnesine çevirir: iş hataları `INTERNAL_ERROR`,
/// hazır `RequestFailed` yükleri olduğu gibi taşınır.
fn acp_to_rpc(error: AcpError) -> RpcError {
    match error {
        AcpError::RequestFailed {
            code,
            message,
            data,
        } => RpcError {
            code,
            message,
            data,
        },
        other => RpcError::internal(other.to_string()),
    }
}

/// Params bölümünü tipe çözümler; params yoksa boş nesne beklenir ve eksik
/// alanlar serde `default` ile doldurulur.
fn parse_params<T: DeserializeOwned>(params: Option<&Value>) -> Result<T, RpcError> {
    let value = params
        .cloned()
        .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
    serde_json::from_value::<T>(value)
        .map_err(|err| RpcError::invalid_params(format!("params geçersiz: {err}")))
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
    use crate::client::AcpClient;
    use crate::transport::in_process_pair;
    use crate::types::{PROTOCOL_VERSION, PromptBlock, StopReason, ToolCallStatus};
    use serde_json::json;

    /// Senaryolu test ajanı: `session/prompt`'ta iki metin parçası, bir
    /// tool_call + tool_call_update ve done akıtır.
    struct ScriptedAgent {
        chunk_text: String,
    }

    #[async_trait]
    impl AcpAgentServer for ScriptedAgent {
        async fn new_session(
            &self,
            params: NewSessionParams,
        ) -> Result<NewSessionResponse, AcpError> {
            let cwd = params.cwd.clone().unwrap_or_default();
            Ok(NewSessionResponse {
                session_id: format!("oturum-{cwd}"),
            })
        }

        async fn prompt(
            &self,
            session_id: &str,
            prompt: Vec<PromptBlock>,
            updates: AcpUpdateSink,
        ) -> Result<PromptResponse, AcpError> {
            assert_eq!(updates.session_id(), session_id);
            updates.agent_message_chunk("parça-1").await?;
            updates.agent_message_chunk(self.chunk_text.clone()).await?;
            updates.tool_call_started("tc-1", "read_file").await?;
            updates
                .tool_call_status("tc-1", ToolCallStatus::Completed, Some("okundu".into()))
                .await?;
            updates.done(Some(StopReason::EndTurn)).await?;
            // Prompt metninin handler'a ulaştığını da doğrulayalım.
            let first = prompt
                .first()
                .map(crate::types::PromptBlock::as_display_text)
                .unwrap_or_default();
            Ok(PromptResponse {
                stop_reason: Some(if first.is_empty() {
                    StopReason::Other
                } else {
                    StopReason::EndTurn
                }),
            })
        }
    }

    /// Hata fırlatan ajan (iç hata kodunun doğrulanması için).
    struct FailingAgent;

    #[async_trait]
    impl AcpAgentServer for FailingAgent {
        async fn new_session(
            &self,
            _params: NewSessionParams,
        ) -> Result<NewSessionResponse, AcpError> {
            Err(AcpError::Handler("oturum açılamadı".into()))
        }

        async fn prompt(
            &self,
            _session_id: &str,
            _prompt: Vec<PromptBlock>,
            _updates: AcpUpdateSink,
        ) -> Result<PromptResponse, AcpError> {
            Err(AcpError::Handler("turn başarısız".into()))
        }
    }

    /// İstemci ile aynı çifti paylaşan sahte IDE ucu (sunucu tarafı).
    struct FakeIde {
        transport: Arc<dyn Transport>,
    }

    type ClientPair = (Arc<AcpClient>, Arc<FakeIde>, crate::client::UpdateStream);

    fn connect_pair(handler: Arc<dyn AcpAgentServer>) -> ClientPair {
        let (client_end, server_end) = in_process_pair(64);
        let (client, updates) = AcpClient::connect(Arc::new(client_end));
        let ide = Arc::new(FakeIde {
            transport: Arc::new(server_end),
        });
        let _server_task = AcpServer::serve(ide.transport.clone(), handler);
        (Arc::new(client), ide, updates)
    }

    /// prompt → update chunk'ları → done → prompt yanıtı: tam akış.
    #[tokio::test]
    async fn prompt_streams_updates_then_done_then_response() {
        let agent = Arc::new(ScriptedAgent {
            chunk_text: "parça-2".into(),
        });
        let (client, _ide, mut updates) = connect_pair(agent);

        client.initialize().await.unwrap();
        let session = client.new_session(Some("c:\\proj".into())).await.unwrap();
        assert_eq!(session.session_id, "oturum-c:\\proj");

        // Prompt'u arka planda beklet; güncellemeleri sırayla topla.
        let caller = Arc::clone(&client);
        let sid = session.session_id.clone();
        let call = tokio::spawn(async move {
            caller
                .prompt(&sid, vec![PromptBlock::text("merhaba")])
                .await
        });

        let mut chunks = Vec::new();
        let mut tool_calls = Vec::new();
        loop {
            let (_, update) = updates.recv().await.unwrap();
            match update {
                SessionUpdate::AgentMessageChunk { content } => {
                    chunks.push(content.as_text().unwrap_or_default().to_owned());
                }
                SessionUpdate::ToolCall {
                    tool_call_id,
                    status,
                    ..
                }
                | SessionUpdate::ToolCallUpdate {
                    tool_call_id,
                    status,
                    ..
                } => {
                    tool_calls.push((tool_call_id, status));
                }
                SessionUpdate::Done { stop_reason } => {
                    assert_eq!(stop_reason, Some(StopReason::EndTurn));
                    // Akışa `done` damgasıyla çıkıldı; sonraki satırlar
                    // bunun sonucudur.
                    break;
                }
            }
        }
        assert_eq!(chunks, vec!["parça-1", "parça-2"]);
        // started + status güncellemesi sırayla geldi.
        assert_eq!(
            tool_calls,
            vec![
                ("tc-1".to_owned(), Some(ToolCallStatus::InProgress)),
                ("tc-1".to_owned(), Some(ToolCallStatus::Completed)),
            ]
        );

        let response = call.await.unwrap().unwrap();
        assert_eq!(response.stop_reason, Some(StopReason::EndTurn));
        client.shutdown();
    }

    /// Güncellemeler doğru session_id ile taşınır ve tel biçimi spec
    /// uyumludur: ham IDE ucu ilk çıkış satırında `session/update`
    /// bildirimini görür.
    #[tokio::test]
    async fn update_notifications_carry_session_id_on_the_wire() {
        let (ide_end, agent_end) = in_process_pair(64);
        let _server_task = AcpServer::serve(
            Arc::new(agent_end),
            Arc::new(ScriptedAgent {
                chunk_text: "parça-2".into(),
            }),
        );

        // initialize → session/new → session/prompt (ham JSONL).
        ide_end
            .send_line(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#)
            .await
            .unwrap();
        let line = ide_end.read_line().await.unwrap();
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["result"]["protocolVersion"], PROTOCOL_VERSION);

        ide_end
            .send_line(
                r#"{"jsonrpc":"2.0","id":2,"method":"session/new","params":{"cwd":"c:\\proj"}}"#,
            )
            .await
            .unwrap();
        let line = ide_end.read_line().await.unwrap();
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["result"]["sessionId"], "oturum-c:\\proj");
        let session_id = value["result"]["sessionId"].as_str().unwrap().to_owned();

        let prompt_request = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "session/prompt",
            "params": {
                "sessionId": session_id,
                "prompt": [{"type": "text", "text": "selam"}]
            }
        });
        ide_end
            .send_line(&prompt_request.to_string())
            .await
            .unwrap();

        // İlk çıkış satırı: session/update bildirimi (id YOK).
        let line = ide_end.read_line().await.unwrap();
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["method"], "session/update");
        assert!(value.get("id").is_none());
        assert_eq!(value["params"]["sessionId"], session_id);
        assert_eq!(
            value["params"]["update"]["sessionUpdate"],
            "agent_message_chunk"
        );

        // Kalan güncellemeler ve prompt yanıtı sırayla gelir.
        let mut saw_done = false;
        loop {
            let line = ide_end.read_line().await.unwrap();
            let value: serde_json::Value = serde_json::from_str(&line).unwrap();
            if value.get("method") == Some(&serde_json::Value::from("session/update")) {
                if value["params"]["update"]["sessionUpdate"] == "done" {
                    saw_done = true;
                }
                continue;
            }
            // Yanıt satırı: akışın kapanışı.
            assert_eq!(value["id"], 3);
            assert_eq!(value["result"]["stopReason"], "end_turn");
            break;
        }
        assert!(saw_done);
    }

    /// Handler hatası `INTERNAL_ERROR` JSON-RPC hatası olur.
    #[tokio::test]
    async fn handler_failure_maps_to_internal_error() {
        let (client, _ide, _updates) = connect_pair(Arc::new(FailingAgent));

        let error = client.new_session(None).await.unwrap_err();
        match error {
            crate::error::AcpError::RequestFailed { code, message, .. } => {
                assert_eq!(code, rpc::INTERNAL_ERROR);
                assert!(message.contains("oturum açılamadı"));
            }
            other => panic!("beklenmedik hata: {other:?}"),
        }
        client.shutdown();
    }

    /// Bilinmeyen method `METHOD_NOT_FOUND`, bozuk satır `PARSE_ERROR` döner;
    /// döngü hayatta kalır ve sonraki isteği yanıtlar.
    #[tokio::test]
    async fn unknown_method_and_malformed_line_survive() {
        let (ide_end, agent_end) = in_process_pair(32);
        let _server_task = AcpServer::serve(
            Arc::new(agent_end),
            Arc::new(ScriptedAgent {
                chunk_text: "x".into(),
            }),
        );

        ide_end
            .send_line(r#"{"jsonrpc":"2.0","id":9,"method":"session/yok"}"#)
            .await
            .unwrap();
        let line = ide_end.read_line().await.unwrap();
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["id"], 9);
        assert_eq!(value["error"]["code"], rpc::METHOD_NOT_FOUND);

        // Bozuk satır: id null hata yanıtı döner.
        ide_end.send_line("bozuk satır").await.unwrap();
        let line = ide_end.read_line().await.unwrap();
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["id"], serde_json::Value::Null);
        assert_eq!(value["error"]["code"], rpc::PARSE_ERROR);

        // Sunucu hayatta: sonraki istek yine yanıtlanır.
        ide_end
            .send_line(r#"{"jsonrpc":"2.0","id":10,"method":"session/new","params":{}}"#)
            .await
            .unwrap();
        let line = ide_end.read_line().await.unwrap();
        assert!(line.contains("sessionId"));
    }

    /// `session/prompt` params çözümlemesi: eksik sessionId `INVALID_PARAMS`.
    #[tokio::test]
    async fn invalid_prompt_params_map_to_invalid_params() {
        let (client, _ide, _updates) = connect_pair(Arc::new(ScriptedAgent {
            chunk_text: "x".into(),
        }));

        let error = client
            .raw_request("session/prompt", Some(json!({})))
            .await
            .unwrap_err();
        match error {
            crate::error::AcpError::RequestFailed { code, message, .. } => {
                assert_eq!(code, rpc::INVALID_PARAMS);
                assert!(message.contains("sessionId"));
            }
            other => panic!("beklenmedik hata: {other:?}"),
        }
        client.shutdown();
    }

    /// Iptal kaydı tutan ajan: `session/cancel` bildirimi handler'a düşer.
    struct CancelRecordingAgent {
        cancelled: std::sync::atomic::AtomicBool,
    }

    #[async_trait]
    impl AcpAgentServer for CancelRecordingAgent {
        async fn new_session(
            &self,
            _params: NewSessionParams,
        ) -> Result<NewSessionResponse, AcpError> {
            Ok(NewSessionResponse {
                session_id: "oturum".to_owned(),
            })
        }

        async fn prompt(
            &self,
            _session_id: &str,
            _prompt: Vec<PromptBlock>,
            updates: AcpUpdateSink,
        ) -> Result<PromptResponse, AcpError> {
            updates.agent_message_chunk("tamam").await?;
            updates.done(Some(StopReason::EndTurn)).await?;
            Ok(PromptResponse {
                stop_reason: Some(StopReason::EndTurn),
            })
        }

        async fn cancel(&self, _session_id: &str) -> Result<(), AcpError> {
            self.cancelled
                .store(true, std::sync::atomic::Ordering::Release);
            Ok(())
        }
    }

    /// `session/cancel` bildirimi servis döngüsünden handler'a düşer
    /// (params'lı bildirim yönlendirmesinin dispatch-seviyesi kanıtı).
    #[tokio::test]
    async fn cancel_notification_routes_to_handler() {
        use std::sync::atomic::Ordering;
        use std::time::Duration;

        let agent = Arc::new(CancelRecordingAgent {
            cancelled: std::sync::atomic::AtomicBool::new(false),
        });
        let (client, _ide, _updates) = connect_pair(Arc::clone(&agent) as Arc<dyn AcpAgentServer>);
        let session = client.new_session(None).await.unwrap();

        client.cancel(&session.session_id).await.unwrap();

        // Bildirim asenkron işlenir; kısa aralıklarla bekleyip doğrula.
        let mut routed = false;
        for _ in 0..200 {
            if agent.cancelled.load(Ordering::Acquire) {
                routed = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(routed, "cancel bildirimi handler'a ulaşmadı");
        client.shutdown();
    }

    /// Params'sız/bozuk `session/cancel` bildirimi döngüyü çökertmez:
    /// uyarı loglanır, sonraki istekler normal işlenir.
    #[tokio::test]
    async fn malformed_cancel_notification_is_survived() {
        let (ide_end, agent_end) = in_process_pair(32);
        let _server_task = AcpServer::serve(
            Arc::new(agent_end),
            Arc::new(ScriptedAgent {
                chunk_text: "x".into(),
            }),
        );

        ide_end
            .send_line(r#"{"jsonrpc":"2.0","method":"session/cancel"}"#)
            .await
            .unwrap();
        // Bildirime yanıt gelmez; döngü hayattadır — doğrulaması sonraki
        // isteğin yanıtlanmasıdır.
        ide_end
            .send_line(r#"{"jsonrpc":"2.0","id":11,"method":"session/new","params":{}}"#)
            .await
            .unwrap();
        let line = ide_end.read_line().await.unwrap();
        assert!(line.contains("sessionId"));
    }
}
