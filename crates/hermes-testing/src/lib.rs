//! Test yardımcıları: sahte provider-tool-memory uygulamaları, fixture'lar ve
//! entegrasyon yardımcıları.
//!
//! Bu crate, `hermes-agent/src/ports.rs`'teki port sözleşmelerinin **test
//! gerçeklemelerini** tek yüzeyde toplar; her engine crate'i kendi sahtesini
//! yeniden yazmak yerine buradakileri dev-dependency olarak kullanır
//! (Adopsyon: sonraki adımda crate'lere dev-bağımlılık eklenir).
//!
//! Bileşenler:
//!
//! - [`ScriptedModelGateway`]: sırayla [`CompletionResponse`](hermes_core::
//!   CompletionResponse) döndüren, istekleri ve çağrı sayılarını kaydeden
//!   model gateway sahtesi; opsiyonel stream scriptleri kutulanmış
//!   `EventStream` olarak akar.
//! - [`RecordingToolRuntime`]: çağrılan tool adı + girdiyi kaydedip
//!   script'lenmiş `ToolOutput`'u `ToolCallResult`'a çeviren tool
//!   scheduler sahtesi (istek sırası korunur).
//! - [`StaticContextProvider`]: sabit system prompt + sürüm (prompt-cache
//!   invariant testleri için bayt-stabil).
//! - [`InMemoryCheckpointStore`]: `SessionSnapshot`'ı bellekte tutan
//!   checkpoint sahtesi (crash-recovery testleri).
//! - [`FakeClock`]: elle ilerletilebilir sanal saat (deadline/test
//!   determinizmi).

pub mod checkpoint;
pub mod clock;
pub mod context;
pub mod gateway;
pub mod tools;

pub use checkpoint::InMemoryCheckpointStore;
pub use clock::FakeClock;
pub use context::StaticContextProvider;
pub use gateway::ScriptedModelGateway;
pub use tools::{RecordedToolCall, RecordingToolRuntime, tool_output_text};

/// Standart kilit erişimi: zehirlenmiş mutex'te veriyi kurtarır (sahte
/// implementasyonlar panik bulaşıcılığıyla test akışını bozmamalıdır;
/// `hermes-agent` test sahteleriyle aynı kural). Crate-içeri yardımcıdır.
pub(crate) fn lock_guard<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}
