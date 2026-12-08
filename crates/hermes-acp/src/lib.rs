//! ACP adaptörü: IDE entegrasyonu (Zed ve uyumlu editörler) — JSONL satır
//! protokolü.
//!
//! Katmanlar:
//! - [`rpc`]: JSON-RPC 2.0 zarf alt kümesi (istek/yanıt/bildirim/hata ve
//!   standart kodlar). `hermes-mcp` ile bilinçli ikizdir; gerekçesi crate
//!   kök dokümanında.
//! - [`types`]: ACP oturum tipleri — `initialize`, `session/new`,
//!   `session/prompt`, `session/cancel` (istemci iptal bildirimi),
//!   `session/update` (`agent_message_chunk`, `tool_call`,
//!   `tool_call_update`, `done`); hatalar standart JSON-RPC error
//!   nesnesidir. Tel adları spec'teki `camelCase`/`snake_case` birebir.
//! - [`transport`]: satır-JSONL taşıyıcı; [`StdioTransport`] (süreç stdio /
//!   test boruları) ve [`in_process_pair`] (tokio mpsc çifti).
//! - [`server`]: [`AcpAgentServer`] handler sözleşmesi + servis döngüsü;
//!   prompt sırasında canlı güncellemeler [`AcpUpdateSink`] kancasıyla
//!   akar. `hermes-agent` loop'una bağlanma kancası modül dokümanındadır
//!   (gerçek wiring Phase sonrası; şimdilik handler tabanlı).
//! - [`agent`]: [`HermesAcpAgent`] — gerçek wiring: `hermes-agent`'ın
//!   portlarını (`ModelGateway`/`ToolRuntime`) kullanan [`AcpAgentServer`]
//!   uygulaması; `run_simple_turn` üzerinden turn koşturur.
//! - [`client`]: test istemcisi — pending id haritası ve güncelleme akışı.
//! - [`bridge`]: [`hermes_agent::TurnEvent`] → [`types::SessionUpdate`]
//!   çevirisi (wiring kancasının çeviri tablosu).
//!
//! Ortak hata tipi [`AcpError`]'dır; trait sınırında anyhow gerekmediği
//! için ACP handler'ları doğrudan [`AcpError`] döndürür.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod agent;
pub mod bridge;
pub mod client;
pub mod error;
pub mod rpc;
pub mod server;
pub mod transport;
pub mod types;

pub use agent::{DEFAULT_MAX_ITERATIONS, HermesAcpAgent};
pub use bridge::turn_event_to_update;
pub use client::{AcpClient, UpdateStream};
pub use error::AcpError;
pub use rpc::{Incoming, RpcError, RpcId, RpcNotification, RpcParseError, RpcRequest, RpcResponse};
pub use server::{AcpAgentServer, AcpServer, AcpUpdateSink};
pub use transport::{InProcessTransport, StdioTransport, Transport, in_process_pair};
pub use types::{
    AcpContent, AgentCapabilities, CancelParams, ClientCapabilities, InitializeParams,
    InitializeResponse, NewSessionParams, NewSessionResponse, PROTOCOL_VERSION, PromptBlock,
    PromptRequest, PromptResponse, SessionUpdate, StopReason, ToolCallKind, ToolCallStatus,
    UpdateParams,
};
