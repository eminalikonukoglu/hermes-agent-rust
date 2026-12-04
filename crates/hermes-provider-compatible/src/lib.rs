//! # hermes-provider-compatible
//!
//! OpenAI-uyumlu (`/chat/completions`) genel endpoint transport'u — docs/
//! 04-provider-engine.md §1.1'deki kritik gözlemin karşılığı: 17 provider'ın 14'ü
//! aynı wire'ı konuşur; bu crate **tek gerçek transport**, openai/openrouter/
//! ollama/google vb. crate'ler bu çekirdeğin profil + quirk parametrelendirmesidir.
//!
//! Modül düzeni:
//!
//! - [`types`] — çekirdek sözleşme tiplerinin tek kaynak yolu (gerçek
//!   `hermes-core` re-export'u; Ajan #2 sözleşmesi v0 `main`de).
//! - [`wire`] — `CompletionRequest` ⇄ OpenAI JSON (istek inşası, yanıt/usage/tool
//!   çağrısı ayrıştırma).
//! - [`sse`] — elle yazılmış SSE çerçeve çözücü + `StreamEvent` normalizasyonu
//!   (degraded-gateway, `[DONE]`, kesik çerçeve toleransı).
//! - [`transport`] — `CompatibleTransport`: [`ModelProvider`] impl (non-stream
//!   `complete`, pump'lı `stream`, iptal desteği).
//! - [`error`] — [`ProviderError`] taksonomisi + durum sınıflandırma.
//! - [`profile`] — statik [`ProviderProfile`] sabitleri (`OPENAI_PROFILE`).
//! - [`redact`] — secret maskelemenin minimal hali (§8).

pub mod error;
pub mod profile;
pub mod redact;
pub mod sse;
pub mod transport;
pub mod types;
pub mod wire;

// Sözleşme köprüsü: crate tipleri `src/types.rs` üzerinden hermes-core'a
// borçludur; bu re-export bağımlılığın canlı kalmasını ve ileride core
// yüzeyi genişlediğinde tek dosyalık geçişi garanti eder.
pub use hermes_core;

pub use error::ProviderError;
pub use profile::{OPENAI_PROFILE, ProviderProfile};
pub use redact::SimpleSecretRedactor;
pub use transport::CompatibleTransport;
pub use types::{
    CompletionRequest, CompletionResponse, ContentBlock, EventStream, MediaData, Message,
    MessageId, ModelProvider, ProviderCapabilities, Role, StopReason, StreamEvent, ToolCall,
    ToolSpec, Usage,
};
