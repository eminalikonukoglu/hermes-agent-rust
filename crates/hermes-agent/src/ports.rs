//! Agent motorunun port trait'leri: komşu engine'lere (provider router, tool
//! scheduler, context engine, state katmanı) ait somut tipleri **bilmeden**
//! bağımlı olması için tek yüzey.
//!
//! `docs/03-agent-engine.md` §4 ile hizalıdır; Phase-1 basitleştirmeleri:
//!
//! - [`ModelGateway`]: `ModelProvider`'ın ince sarmalayıcısı. Fallback zinciri
//!   ve kimlik (credential) yönetimi gateway arkasında kalır; agent yalnızca
//!   "şu isteği gönder" der.
//! - [`ToolRuntime`]: bir tool round'unun tüm çağrılarını yürütür. Paralellik,
//!   dependency sıralaması ve onay akışı scheduler'ın (hermes-tools/§5) işidir;
//!   sonuç sırası HER ZAMAN istek sırasıyla döner.
//! - [`ContextProvider`]: Phase-1'de saf (async'siz) arayüz; tam `build_frame`
//!   sözleşmesi hermes-context ile ortak ADR'de sabitlenecek.
//! - [`CheckpointStore`]: session snapshot checkpoint'i (save/load). Tasarım
//!   dokümanındaki §6.7 content-addressed tool checkpoint store'u ayrı bir
//!   port olarak sonradan eklenir.

use async_trait::async_trait;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::core_types::{CompletionRequest, CompletionResponse, StreamEvent, ToolCall};
use hermes_state::SessionSnapshot;

/// Model erişiminin agent tarafından görünen yüzü.
#[async_trait]
pub trait ModelGateway: Send + Sync {
    /// Tek tamamlama (non-streaming). Gateway içsel fallback zincirini ve
    /// credential yenilemeyi yürütebilir; agent bu detayları görmez.
    async fn complete(&self, request: CompletionRequest) -> anyhow::Result<CompletionResponse>;

    /// Streaming: normalize edilmiş [`StreamEvent`] akışı döner. Akış
    /// başladıktan sonra provider değiştirilemez; erken kopma `Error`
    /// event'i veya `Err` ile bildirilir.
    async fn stream(
        &self,
        request: CompletionRequest,
    ) -> anyhow::Result<mpsc::Receiver<StreamEvent>>;
}

/// Bir tool çağrı grubunun yürütme bağlamı.
#[derive(Debug, Clone)]
pub struct ToolExecContext {
    /// Çağrıların ait olduğu session.
    pub session_id: String,
    /// Çağrıların ait olduğu turn (`{session_id}:{turn_seq}`).
    pub turn_id: String,
    /// Turn'in iptal token'ı; koşan tool'lara yayılır (hard interrupt).
    pub cancel: CancellationToken,
}

impl ToolExecContext {
    /// Bağlam kurar.
    pub fn new(
        session_id: impl Into<String>,
        turn_id: impl Into<String>,
        cancel: CancellationToken,
    ) -> Self {
        Self {
            session_id: session_id.into(),
            turn_id: turn_id.into(),
            cancel,
        }
    }

    /// Session/turn kimliği bilinmeyen prototip çağrılar için bağlam; turn
    /// kimliği rastgele UUIDv7'den üretilir.
    pub fn ephemeral(cancel: CancellationToken) -> Self {
        Self::new(String::new(), uuid::Uuid::now_v7().to_string(), cancel)
    }
}

/// Bir tool çağrısının sonucu (istek sırasıyla transcripte yazılır).
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCallResult {
    /// Sonucu üretilen çağrı.
    pub call: ToolCall,
    /// Tool çıktısının transcripte yazılan metin görünümü.
    pub output_text: String,
    /// true ise hata sonucu (model'e hata metni olarak sunulur).
    pub is_error: bool,
}

/// Tool scheduler'ın agent tarafından görünen yüzü.
#[async_trait]
pub trait ToolRuntime: Send + Sync {
    /// Verilen çağrıları yürütür. Sözleşme: dönen sonuçların sırası ve uzunluğu
    /// istekle aynıdır (strict alternation: `assistant(tool_calls) → tool_1..n`).
    async fn execute_calls(
        &self,
        calls: Vec<ToolCall>,
        ctx: ToolExecContext,
    ) -> anyhow::Result<Vec<ToolCallResult>>;
}

/// Context engine'in agent tarafından görünen yüzü (Phase-1 saf arayüz).
pub trait ContextProvider: Send + Sync {
    /// System prompt metni; prompt-cache invariant gereği aynı
    /// `stable_prefix_version` içinde bayt-stabil kalmak ZORUNDADIR.
    fn system_prompt(&self) -> &str;

    /// System prompt'un sürümü; değişince prompt-cache generation yükselir
    /// (cache break bilinçli ve sanctionlıdır).
    fn stable_prefix_version(&self) -> u64;
}

/// Session snapshot checkpoint saklayıcısı (crash recovery / resume girişi).
#[async_trait]
pub trait CheckpointStore: Send + Sync {
    /// Snapshot'ı kalıcı yazar.
    async fn save(&self, snapshot: &SessionSnapshot) -> anyhow::Result<()>;

    /// Kimliğe göre snapshot okur; yoksa `Ok(None)`.
    async fn load(&self, id: &str) -> anyhow::Result<Option<SessionSnapshot>>;
}
