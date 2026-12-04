//! Çekirdek sözleşme re-export'u.
//!
//! `main` dalındaki gerçek `hermes-core` (Ajan #2 · phase1/12-core) merge
//! edildi; bu modül artık ikiz DEĞİL, sözleşme tiplerinin tek kaynak
//! yoludur: crate içindeki tüm modüller (`wire`, `sse`, `transport`) tipleri
//! yalnızca buradan görür, böylece ileride sözleşme değişirse geçiş yine tek
//! dosyada kalır.

pub use hermes_core::role::Role;
pub use hermes_core::tool::ToolSpec;
pub use hermes_core::{
    CompletionRequest, CompletionResponse, ContentBlock, EventStream, MediaData, Message,
    MessageId, ModelProvider, ProviderCapabilities, StopReason, StreamEvent, ToolCall, Usage,
};
