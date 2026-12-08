//! `hermes-agent` loop'unun ACP yüzeyine bağlanması — gerçek ajan wiring'i.
//!
//! [`HermesAcpAgent`], [`crate::server::AcpAgentServer`] sözleşmesini
//! `hermes-agent`'ın portları üzerinden uygular:
//!
//! - `session/new` → UUIDv7 oturum kimliği + boş transcript.
//! - `session/prompt` → prompt blokları tek user satırına çevrilir,
//!   [`hermes_agent::run_simple_turn`] koşturulur, dönen
//!   [`hermes_agent::TurnEvent`] akışı [`crate::bridge::turn_event_to_update`]
//!   ile `session/update` bildirimlerine çevrilip [`AcpUpdateSink`]'e yazılır.
//! - Terminal event (`TurnCompleted`/`TurnFailed`/`TurnCancelled`) hem akışın
//!   `Done` damgası hem de `PromptResponse.stop_reason` kaynağıdır; faz geçişi
//!   eventleri (`PhaseChanged`) köprüce güncelleme üretmez.
//!
//! Loop prototipi TextDelta üretmediğinden final asistan metni doğrudan
//! transcript'ten alınır ve terminal damgasından ÖNCE tek chunk olarak akar
//! (IDE'de yanıt görünür kalır). Oturum transcripti oturumlar arasında korunur
//! ve her prompt önceki turn'in üzerine eklenir (çok-turlu konuşma).
//!
//! İptal sözleşmesi (ACP `session/cancel`): prompt açılırken turn'in
//! CancellationToken'ı `active_turns` tablosuna kaydedilir; istemciden gelen
//! cancel bildirimi tablodan token'ı bularak iptal eder → `run_simple_turn`
//! (model çağrısı sırasında dahi, select üzerinden) `TurnCancelled`
//! üretir → akış `Done { stop_reason: cancelled }` ile, prompt yanıtı
//! `stop_reason: Cancelled` ile kapanır. Turn terminal olunca tablo kaydı
//! düşer; aktif turn'i olmayan oturuma gelen cancel idempotentçe yok sayılır.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use hermes_agent::core_types::{Message, Role};
use hermes_agent::ports::{ModelGateway, ToolRuntime};
use hermes_agent::{BudgetLedger, TurnEvent, run_simple_turn};
use tokio_util::sync::CancellationToken;

use crate::bridge::turn_event_to_update;
use crate::error::AcpError;
use crate::rpc;
use crate::server::{AcpAgentServer, AcpUpdateSink};
use crate::types::{NewSessionParams, NewSessionResponse, PromptBlock, PromptResponse, StopReason};

/// Prompt başına varsayılan iteration bütçesi (prototip; yapılandırma yüzeyi
/// `session/new` params genişlediğinde taşınır).
pub const DEFAULT_MAX_ITERATIONS: u32 = 16;

/// `hermes-agent` loop'unu ACP handler sözleşmesine bağlayan ajan.
pub struct HermesAcpAgent {
    gateway: Arc<dyn ModelGateway>,
    tools: Arc<dyn ToolRuntime>,
    max_iterations: u32,
    sessions: Mutex<HashMap<String, Vec<Message>>>,
    /// Oturum → aktif turn'in iptal token'ı (`session/cancel` giriş noktası).
    active_turns: Mutex<HashMap<String, CancellationToken>>,
}

impl HermesAcpAgent {
    /// Gateway + tool runtime ile ajan kurar (bütçe [`DEFAULT_MAX_ITERATIONS`]).
    #[must_use]
    pub fn new(gateway: Arc<dyn ModelGateway>, tools: Arc<dyn ToolRuntime>) -> Self {
        Self {
            gateway,
            tools,
            max_iterations: DEFAULT_MAX_ITERATIONS,
            sessions: Mutex::new(HashMap::new()),
            active_turns: Mutex::new(HashMap::new()),
        }
    }

    /// Prompt başına iteration bütçesini değiştirir (builder üslubu).
    #[must_use]
    pub fn with_max_iterations(mut self, max_iterations: u32) -> Self {
        self.max_iterations = max_iterations;
        self
    }

    /// Turn token'ını aktif tabloya kaydeder (zehirlenmeli kilit toparlanır).
    fn activate_turn(&self, session_id: &str, token: CancellationToken) {
        match self.active_turns.lock() {
            Ok(mut guard) => {
                guard.insert(session_id.to_owned(), token);
            }
            Err(poisoned) => {
                poisoned.into_inner().insert(session_id.to_owned(), token);
            }
        }
    }

    /// Turn'i aktif tablodan düşürür (terminal anı; her çıkış yolunda çağrılır).
    fn deactivate_turn(&self, session_id: &str) {
        match self.active_turns.lock() {
            Ok(mut guard) => {
                let _ = guard.remove(session_id);
            }
            Err(poisoned) => {
                let _ = poisoned.into_inner().remove(session_id);
            }
        }
    }

    /// Prompt bloklarını tek user metnine birleştirir; tanınmayan bloklar
    /// yer tutucu metinle korunur (içerik kaybı yok).
    fn prompt_text(blocks: &[PromptBlock]) -> String {
        blocks
            .iter()
            .map(PromptBlock::as_display_text)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Terminal event'ten ACP stop-reason çıkarır.
    fn stop_reason_of(event: &TurnEvent) -> Option<StopReason> {
        match event {
            TurnEvent::TurnCompleted => Some(StopReason::EndTurn),
            TurnEvent::TurnCancelled => Some(StopReason::Cancelled),
            // TurnFailed köprüce Done { stop_reason: None } olur; yanıt da
            // sessiz kapanır (hata ayrıntısı v0'da taşınmaz — bkz. bridge.rs).
            TurnEvent::TurnFailed { .. } => None,
            _ => None,
        }
    }

    fn is_terminal(event: &TurnEvent) -> bool {
        matches!(
            event,
            TurnEvent::TurnCompleted | TurnEvent::TurnFailed { .. } | TurnEvent::TurnCancelled
        )
    }

    /// Transcript'teki son dolu asistan metnini döndürür.
    fn final_assistant_text(messages: &[Message]) -> Option<String> {
        messages
            .iter()
            .rev()
            .find(|message| message.role == Role::Assistant && !message.text().is_empty())
            .map(Message::text)
    }
}

impl std::fmt::Debug for HermesAcpAgent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let session_count = self.sessions.lock().map_or(0, |guard| guard.len());
        f.debug_struct("HermesAcpAgent")
            .field("max_iterations", &self.max_iterations)
            .field("sessions", &session_count)
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl AcpAgentServer for HermesAcpAgent {
    async fn new_session(&self, _params: NewSessionParams) -> Result<NewSessionResponse, AcpError> {
        let session_id = format!("ses-{}", uuid::Uuid::now_v7());
        match self.sessions.lock() {
            Ok(mut guard) => {
                guard.insert(session_id.clone(), Vec::new());
            }
            Err(poisoned) => {
                poisoned.into_inner().insert(session_id.clone(), Vec::new());
            }
        }
        Ok(NewSessionResponse { session_id })
    }

    async fn prompt(
        &self,
        session_id: &str,
        prompt: Vec<PromptBlock>,
        updates: AcpUpdateSink,
    ) -> Result<PromptResponse, AcpError> {
        // Oturum transcriptini al (yoksa açık hata: ACP istemcisi var olmayan
        // oturuma prompt atmamalıdır).
        let mut messages = match self.sessions.lock() {
            Ok(guard) => guard.get(session_id).cloned(),
            Err(poisoned) => poisoned.into_inner().get(session_id).cloned(),
        }
        .ok_or_else(|| AcpError::RequestFailed {
            code: rpc::INVALID_PARAMS,
            message: format!("bilinmeyen oturum: {session_id}"),
            data: None,
        })?;

        messages.push(Message::user(Self::prompt_text(&prompt)));

        // Turn iptal taşıyıcısı: `session/cancel` bildirimi bu token üzerinden
        // etkir; turn terminal olunca tablo kaydı düşer.
        let token = CancellationToken::new();
        self.activate_turn(session_id, token.clone());

        let mut budget = BudgetLedger::new(self.max_iterations, None);
        let events = match run_simple_turn(
            Arc::clone(&self.gateway),
            Arc::clone(&self.tools),
            &mut messages,
            &mut budget,
            token,
        )
        .await
        {
            Ok(events) => events,
            Err(err) => {
                self.deactivate_turn(session_id);
                return Err(AcpError::Handler(format!("turn çalıştırılamadı: {err}")));
            }
        };
        self.deactivate_turn(session_id);

        // Event pompası: terminal ÖNCESİ eventler → SessionUpdate; terminal
        // anında önce final asistan metni (tek chunk), sonra Done damgası.
        let mut stop_reason = None;
        let mut terminal_seen = false;
        for event in &events {
            if Self::is_terminal(event) {
                terminal_seen = true;
                stop_reason = Self::stop_reason_of(event);
                if let Some(text) = Self::final_assistant_text(&messages) {
                    updates.agent_message_chunk(text).await?;
                }
            }
            if terminal_seen {
                // Terminal event dahil köprüce çevrilir (Done damgası akar);
                // sonrasında terminal event zaten birdir.
                if let Some(update) = turn_event_to_update(event) {
                    updates.send(update).await?;
                }
                break;
            }
            if let Some(update) = turn_event_to_update(event) {
                updates.send(update).await?;
            }
        }

        // Transcript'i oturuma geri yaz (çok-turlu konuşma devamlılığı).
        match self.sessions.lock() {
            Ok(mut guard) => {
                if let Some(slot) = guard.get_mut(session_id) {
                    *slot = messages;
                }
            }
            Err(poisoned) => {
                if let Some(slot) = poisoned.into_inner().get_mut(session_id) {
                    *slot = messages;
                }
            }
        }

        Ok(PromptResponse { stop_reason })
    }

    async fn cancel(&self, session_id: &str) -> Result<(), AcpError> {
        let token = match self.active_turns.lock() {
            Ok(guard) => guard.get(session_id).cloned(),
            Err(poisoned) => poisoned.into_inner().get(session_id).cloned(),
        };
        match token {
            Some(token) => {
                token.cancel();
                Ok(())
            }
            None => {
                // Aktif turn yok: cancel bildirimi idempotenttir — sessizce
                // yok sayılır (zamanlama yarışında istemci tarafı kırılmaz).
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::sync::atomic::{AtomicUsize, Ordering};

    use hermes_agent::core_types::{
        CompletionRequest, CompletionResponse, EventStream, StopReason as CoreStopReason, ToolCall,
        Usage,
    };
    use hermes_agent::ports::{ToolCallResult, ToolExecContext};

    use super::*;
    use crate::client::AcpClient;
    use crate::transport::in_process_pair;
    use crate::types::{SessionUpdate, ToolCallStatus};

    /// Script'li fake gateway: yanıtları sırayla döner, aldığı transcript
    /// boyutlarını kaydeder (çok-turlu devamlılık doğrulaması için).
    struct ScriptedGateway {
        responses: Mutex<std::collections::VecDeque<CompletionResponse>>,
        call_count: AtomicUsize,
        seen_lengths: Mutex<Vec<usize>>,
    }

    impl ScriptedGateway {
        fn new(responses: Vec<CompletionResponse>) -> Self {
            Self {
                responses: Mutex::new(responses.into()),
                call_count: AtomicUsize::new(0),
                seen_lengths: Mutex::new(Vec::new()),
            }
        }

        fn calls(&self) -> usize {
            self.call_count.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl ModelGateway for ScriptedGateway {
        async fn complete(&self, request: CompletionRequest) -> anyhow::Result<CompletionResponse> {
            self.call_count.fetch_add(1, Ordering::SeqCst);
            match self.seen_lengths.lock() {
                Ok(mut guard) => guard.push(request.messages.len()),
                Err(poisoned) => poisoned.into_inner().push(request.messages.len()),
            }
            let mut queue = match self.responses.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            match queue.pop_front() {
                Some(response) => Ok(response),
                None => anyhow::bail!("script bitti: beklenmeyen model çağrısı"),
            }
        }

        async fn stream(&self, _request: CompletionRequest) -> anyhow::Result<EventStream> {
            anyhow::bail!("prototipte stream kullanılmıyor")
        }
    }

    /// Boş tool runtime: çağrıları başarıyla yanıklar.
    struct EchoTools;

    #[async_trait]
    impl ToolRuntime for EchoTools {
        async fn execute_calls(
            &self,
            calls: Vec<ToolCall>,
            _ctx: ToolExecContext,
        ) -> anyhow::Result<Vec<ToolCallResult>> {
            Ok(calls
                .into_iter()
                .map(|call| ToolCallResult {
                    output_text: format!("{} çıktısı", call.name),
                    is_error: false,
                    call,
                })
                .collect())
        }
    }

    fn tool_use_response() -> CompletionResponse {
        CompletionResponse {
            content: String::new(),
            tool_calls: vec![ToolCall::new("tc-1", "search", r#"{"q":"hermes"}"#)],
            stop_reason: CoreStopReason::ToolCalls,
            usage: Usage {
                input_tokens: 10,
                output_tokens: 5,
                ..Usage::default()
            },
            model: Some("fake-model".to_owned()),
        }
    }

    fn final_response(text: &str) -> CompletionResponse {
        CompletionResponse {
            content: text.to_owned(),
            tool_calls: Vec::new(),
            stop_reason: CoreStopReason::Stop,
            usage: Usage {
                input_tokens: 7,
                output_tokens: 3,
                ..Usage::default()
            },
            model: Some("fake-model".to_owned()),
        }
    }

    type Wired = (
        Arc<AcpClient>,
        Arc<HermesAcpAgent>,
        crate::client::UpdateStream,
    );

    fn connect(agent: Arc<HermesAcpAgent>) -> Wired {
        let (client_end, server_end) = in_process_pair(64);
        let (client, updates) = AcpClient::connect(Arc::new(client_end));
        // Not: `Arc::clone(&agent)` doğrudan serve'e/`Arc<dyn>` hedefine
        // verilirse T çıkarımı `dyn`'e sabitlenir ve somut tip uyuşmazlığı
        // çıkar; `as` cast'i coercion'u zorlar.
        let handler = Arc::clone(&agent) as Arc<dyn AcpAgentServer>;
        let _server_task = crate::server::AcpServer::serve(Arc::new(server_end), handler);
        (Arc::new(client), agent, updates)
    }

    fn wired_agent(gateway: Arc<ScriptedGateway>) -> Wired {
        connect(Arc::new(HermesAcpAgent::new(gateway, Arc::new(EchoTools))))
    }

    /// Uçtan uca: prompt → tool_call başlangıç/bitiş güncellemeleri → final
    /// metin chunk'ı → done(end_turn) → stop_reason=end_turn yanıtı.
    #[tokio::test]
    async fn prompt_streams_tool_updates_final_text_and_done() {
        let gateway = Arc::new(ScriptedGateway::new(vec![
            tool_use_response(),
            final_response("tamamdır"),
        ]));
        let gateway_ref = Arc::clone(&gateway);
        let (client, _agent, mut updates) = wired_agent(gateway);

        client.initialize().await.unwrap();
        let session = client.new_session(Some("c:\\proj".into())).await.unwrap();

        let caller = Arc::clone(&client);
        let sid = session.session_id.clone();
        let call = tokio::spawn(async move {
            caller
                .prompt(&sid, vec![PromptBlock::text("hermes'i araştır")])
                .await
        });

        let mut tool_events: Vec<(String, Option<ToolCallStatus>)> = Vec::new();
        let mut chunks: Vec<String> = Vec::new();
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
                    tool_events.push((tool_call_id, status));
                }
                SessionUpdate::Done { stop_reason } => {
                    assert_eq!(stop_reason, Some(StopReason::EndTurn));
                    break;
                }
            }
        }

        // started → completed sırası korunur.
        assert_eq!(
            tool_events,
            vec![
                ("tc-1".to_owned(), Some(ToolCallStatus::InProgress)),
                ("tc-1".to_owned(), Some(ToolCallStatus::Completed)),
            ]
        );
        // Final asistan metni terminal damgasından ÖNCE tek chunk olarak akar.
        assert_eq!(chunks, vec!["tamamdır"]);

        let response = call.await.unwrap().unwrap();
        assert_eq!(response.stop_reason, Some(StopReason::EndTurn));
        assert_eq!(gateway_ref.calls(), 2);
        client.shutdown();
    }

    /// Çok-turlu devamlılık: ikinci prompt, önceki turn'in transcriptini
    /// içerir (user + assistant satırları korunur).
    #[tokio::test]
    async fn prompts_continue_the_session_transcript() {
        let gateway = Arc::new(ScriptedGateway::new(vec![
            final_response("ilk turn yanıtı"),
            final_response("ikinci turn yanıtı"),
        ]));
        let gateway_ref = Arc::clone(&gateway);
        let (client, _agent, _updates) = wired_agent(gateway);

        let session = client.new_session(None).await.unwrap();
        let sid = session.session_id.clone();
        client
            .prompt(&sid, vec![PromptBlock::text("bir")])
            .await
            .unwrap();
        client
            .prompt(&sid, vec![PromptBlock::text("iki")])
            .await
            .unwrap();

        // 1. turn: [user] → 2. turn: [user, assistant, user] = 3 satır.
        let seen = match gateway_ref.seen_lengths.lock() {
            Ok(guard) => guard.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        };
        assert_eq!(seen, vec![1, 3]);
        client.shutdown();
    }

    /// Var olmayan oturuma prompt: `INVALID_PARAMS` kodlu hata.
    #[tokio::test]
    async fn prompt_to_unknown_session_fails_with_invalid_params() {
        let (client, _agent, _updates) = wired_agent(Arc::new(ScriptedGateway::new(vec![])));

        let error = client
            .prompt("ses-yok", vec![PromptBlock::text("selam")])
            .await
            .unwrap_err();
        match error {
            crate::error::AcpError::RequestFailed { code, message, .. } => {
                assert_eq!(code, rpc::INVALID_PARAMS);
                assert!(message.contains("ses-yok"));
            }
            other => panic!("beklenmedik hata: {other:?}"),
        }
        client.shutdown();
    }

    /// Turn hata ile biterse akış Done { stopReason yok } ile kapanır ve
    /// prompt yanıtı stop_reason taşımaz (bridge sözleşmesi).
    #[tokio::test]
    async fn failed_turn_closes_without_stop_reason() {
        struct BozukGateway;
        #[async_trait]
        impl ModelGateway for BozukGateway {
            async fn complete(
                &self,
                _request: CompletionRequest,
            ) -> anyhow::Result<CompletionResponse> {
                anyhow::bail!("patlama")
            }
            async fn stream(&self, _request: CompletionRequest) -> anyhow::Result<EventStream> {
                anyhow::bail!("patlama")
            }
        }
        let (client, _agent, mut updates) = connect(Arc::new(HermesAcpAgent::new(
            Arc::new(BozukGateway),
            Arc::new(EchoTools),
        )));

        let session = client.new_session(None).await.unwrap();
        let response = client
            .prompt(&session.session_id, vec![PromptBlock::text("selam")])
            .await
            .unwrap();

        assert_eq!(response.stop_reason, None);
        loop {
            let (_, update) = updates.recv().await.unwrap();
            if let SessionUpdate::Done { stop_reason } = update {
                assert_eq!(stop_reason, None);
                break;
            }
        }
        client.shutdown();
    }

    /// Prompt metni boş bloklardan oluşuyorsa bile turn çalışır (boş user
    /// satırı loop'u bozmaz) — IDB/IDE tuş davranışına karşı koruma.
    #[tokio::test]
    async fn empty_prompt_blocks_still_run_a_turn() {
        let gateway = Arc::new(ScriptedGateway::new(vec![final_response("boş da olsa")]));
        let (client, _agent, mut updates) = wired_agent(gateway);

        let session = client.new_session(None).await.unwrap();
        let response = client.prompt(&session.session_id, vec![]).await.unwrap();
        assert_eq!(response.stop_reason, Some(StopReason::EndTurn));

        loop {
            let (_, update) = updates.recv().await.unwrap();
            if let SessionUpdate::Done { .. } = update {
                break;
            }
        }
        client.shutdown();
    }

    /// `with_max_iterations` bütçeyi sınırlar: bütçe tükendiğinde turn
    /// `TurnFailed` ile kapanır ve akış `Done` ile kapanış yapar.
    #[tokio::test]
    async fn iteration_budget_limits_the_turn() {
        let responses: Vec<CompletionResponse> = (0..8)
            .map(|i| CompletionResponse {
                content: String::new(),
                tool_calls: vec![ToolCall::new(
                    format!("tc-{i}"),
                    "search",
                    r#"{"q":"hermes"}"#,
                )],
                stop_reason: CoreStopReason::ToolCalls,
                usage: Usage::default(),
                model: Some("fake-model".to_owned()),
            })
            .collect();
        let gateway = Arc::new(ScriptedGateway::new(responses));
        let (client, _agent, mut updates) = connect(Arc::new(
            HermesAcpAgent::new(gateway, Arc::new(EchoTools)).with_max_iterations(2),
        ));

        let session = client.new_session(None).await.unwrap();
        let response = client
            .prompt(&session.session_id, vec![PromptBlock::text("döngü")])
            .await
            .unwrap();
        assert_eq!(response.stop_reason, None);

        loop {
            let (_, update) = updates.recv().await.unwrap();
            if let SessionUpdate::Done { stop_reason } = update {
                assert_eq!(stop_reason, None);
                break;
            }
        }
        client.shutdown();
    }

    /// Session kimliği UUIDv7 biçimli `ses-` önekli üretilir.
    #[tokio::test]
    async fn new_session_generates_prefixed_uuid() {
        let (client, _agent, _updates) = wired_agent(Arc::new(ScriptedGateway::new(vec![])));
        let session = client.new_session(None).await.unwrap();
        assert!(session.session_id.starts_with("ses-"));
        let raw = session.session_id.trim_start_matches("ses-");
        let parsed = uuid::Uuid::parse_str(raw).unwrap();
        assert_eq!(parsed.get_version_num(), 7);
        client.shutdown();
    }

    /// PromptBlock::Unknown yer tutucu metinle korunur (içerik kaybı yok).
    #[test]
    fn unknown_prompt_blocks_become_placeholder_text() {
        let text = HermesAcpAgent::prompt_text(&[PromptBlock::text("selam"), PromptBlock::Unknown]);
        assert_eq!(text, "selam\n<bilinmeyen blok>");
    }

    /// Iptal duyarlı gateway: model çağrısı yavaş; `session/cancel` bildirimi
    /// turn'i ortadan keser (loop, model çağrısı sırasında dahi token'ı
    /// dinler) → akış `Done { cancelled }`, yanıt `stop_reason: cancelled`.
    #[tokio::test]
    async fn session_cancel_interrupts_the_active_turn() {
        struct YavasGateway {
            call_count: AtomicUsize,
        }
        #[async_trait]
        impl ModelGateway for YavasGateway {
            async fn complete(
                &self,
                _request: CompletionRequest,
            ) -> anyhow::Result<CompletionResponse> {
                self.call_count.fetch_add(1, Ordering::SeqCst);
                // Uzun model çağrısı: cancel bu sürede gelirse loop'un select'i
                // çağrıyı düşürür (iptal anında tepki).
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                Ok(final_response("asla"))
            }
            async fn stream(&self, _request: CompletionRequest) -> anyhow::Result<EventStream> {
                anyhow::bail!("prototipte stream kullanılmıyor")
            }
        }

        let gateway = Arc::new(YavasGateway {
            call_count: AtomicUsize::new(0),
        });
        let gateway_ref = Arc::clone(&gateway);
        let (client, _agent, mut updates) =
            connect(Arc::new(HermesAcpAgent::new(gateway, Arc::new(EchoTools))));

        client.initialize().await.unwrap();
        let session = client.new_session(None).await.unwrap();
        let sid = session.session_id.clone();

        // Prompt'u arka planda beklet; turn koşarken cancel gönder.
        let caller = Arc::clone(&client);
        let prompt_task = tokio::spawn(async move {
            caller
                .prompt(&sid, vec![PromptBlock::text("uzun iş")])
                .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        client.cancel(&session.session_id).await.unwrap();

        let response = prompt_task.await.unwrap().unwrap();
        assert_eq!(response.stop_reason, Some(StopReason::Cancelled));

        // Akış da `Done { cancelled }` ile kapanır.
        loop {
            let (_, update) = updates.recv().await.unwrap();
            if let SessionUpdate::Done { stop_reason } = update {
                assert_eq!(stop_reason, Some(StopReason::Cancelled));
                break;
            }
        }
        // Model çağrısı bir kez başladı, iptal sonrası devam etmedi.
        assert_eq!(gateway_ref.call_count.load(Ordering::SeqCst), 1);
        client.shutdown();
    }

    /// Aktif turn'i olmayan oturuma cancel: idempotent no-op — ajan ve
    /// sonraki prompt zarar görmez.
    #[tokio::test]
    async fn cancel_without_active_turn_is_a_noop() {
        let gateway = Arc::new(ScriptedGateway::new(vec![final_response("normal")]));
        let (client, _agent, mut updates) = wired_agent(gateway);

        let session = client.new_session(None).await.unwrap();
        client.cancel(&session.session_id).await.unwrap();
        let response = client
            .prompt(&session.session_id, vec![PromptBlock::text("selam")])
            .await
            .unwrap();
        assert_eq!(response.stop_reason, Some(StopReason::EndTurn));

        loop {
            let (_, update) = updates.recv().await.unwrap();
            if let SessionUpdate::Done { .. } = update {
                break;
            }
        }
        client.shutdown();
    }
}
