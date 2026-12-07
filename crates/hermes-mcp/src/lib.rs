//! MCP (Model Context Protocol) istemci ve sunucu; MCP tool'larını çekirdek
//! `Tool` trait'ine köprüler.
//!
//! Katmanlar:
//! - [`rpc`]: JSON-RPC 2.0 zarfı (istek/yanıt/bildirim/hata + id eşleme
//!   sözlüğü [`RpcId`]).
//! - [`types`]: MCP 2025-06-18 protokol tipleri (el sıkışma, araçlar,
//!   kaynaklar, içerik blokları). Tel adları spec'teki `camelCase`,
//!   Rust adları `snake_case`'tir.
//! - [`transport`]: satır-JSONL taşıyıcı sözleşmesi; [`StdioTransport`] (alt
//!   process stdio) ve [`in_process_pair`] (tokio mpsc çifti, testler/dahili).
//! - [`client`]: pending id haritası ile eşzamanlı istek/yanıt eşleme;
//!   `initialize` → `notifications/initialized` el sıkışması.
//! - [`server`]: [`McpServerHandler`] sözleşmesi + servis döngüsü (istekler
//!   eşzamanlı işlenir; hata kodları [`RpcFault`] ile taşınır).
//! - [`adapter`]: [`McpToolAdapter`] — uzak aracı `hermes_core::Tool`
//!   sözleşmesine saran köprü (varsayılan risk `Medium`, `read_only=false`;
//!   politika notu modül dokümanında).
//! - [`registry`]: [`RegistryHandler`] — `hermes-tools` [`ToolRegistry`]
//!   kaydını MCP sunucu yüzeyine açan adapter (`tools/list` + `tools/call`;
//!   adapter.rs'in ters yönü).
//!
//! Ortak hata tipi [`McpError`]'dır; trait sınırında anyhow kullanılır
//! (ADR-0005).
//!
//! Not: JSON-RPC zarfı bu crate ile `hermes-acp` arasında **bilinçli olarak
//! ikizlenmiştir** — 34-crate workspace kısıtı altında ortak bir jsonrpc
//! crate'i eklemek yerine her protokol kendi dar zarfını taşır; ikizlik
//! v1'de ortak crate'e terfi edebilir.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod adapter;
pub mod client;
pub mod error;
pub mod registry;
pub mod rpc;
pub mod server;
pub mod transport;
pub mod types;

pub use adapter::{DEFAULT_MCP_TOOL_TIMEOUT, McpToolAdapter};
pub use client::McpClient;
pub use error::McpError;
pub use registry::RegistryHandler;
pub use rpc::{Incoming, RpcError, RpcId, RpcNotification, RpcParseError, RpcRequest, RpcResponse};
pub use server::{McpServer, McpServerHandler, RpcFault};
pub use transport::{InProcessTransport, StdioTransport, Transport, in_process_pair};
pub use types::{
    CallToolParams, CallToolResult, ClientCapabilities, Implementation, InitializeParams,
    InitializeResult, ListCursor, McpContent, PROTOCOL_VERSION, PingResult, Resource,
    ResourcesCapability, ResourcesPage, ServerCapabilities, ToolDescription, ToolsCapability,
    ToolsPage,
};
