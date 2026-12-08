//! # hermes-api
//!
//! OpenAI-uyumlu HTTP API sunucusu: HERMES runtime'ın dış yüzü.
//!
//! ## Endpoint'ler
//!
//! - `POST /v1/chat/completions` — OpenAI ChatCompletion şeması. Non-stream
//!   isteklerde tek `chat.completion` JSON'u; `stream:true` isteklerinde
//!   `text/event-stream` (SSE: `data: {…}` çerçeveleri + terminal
//!   `data: [DONE]`).
//! - `POST /v1/responses` — OpenAI Responses API (v0 alt küme; bkz.
//!   [`responses`]). SSE'de terminal damgası `response.completed`'tir,
//!   `[DONE]` üretilmez.
//! - `GET /v1/models` — backend'in model kataloğu: `{ "data": [{"id": …,
//!   "object": "model"}] }`.
//! - `GET /healthz` — `{ "ok": true }` (auth'suz liveness).
//!
//! ## Mimari
//!
//! - Wire şeması yalnızca bu crate'in görünüm katmanıdır ([`wire`]);
//!   anlamsal tipler ADR 0005 gereği `hermes-core`'dadır ve API handler'ları
//!   çekirdek [`CompletionRequest`](hermes_core::CompletionRequest) /
//!   [`StreamEvent`](hermes_core::StreamEvent) sözleşmesine map eder
//!   ([`mapping`]).
//! - [`ApiBackend`] trait'i somut sağlayıcıyı gizler; varsayılan
//!   [`ProviderBackend`], config'ten (base_url + API anahtarı) kurulan
//!   `hermes-provider-compatible` transport'unu sarmalar.
//! - Testler harici ağa **bağlanmaz**: `tower::ServiceExt::oneshot` ile
//!   Router doğrudan sevk edilir, backend script'li sahtedir.
//!
//! ## Kimlik doğrulama (ÖNEMLİ)
//!
//! Mod sırası:
//!
//! 1. **RBAC modu** — API anahtar tablosu kuruluysa ([`AuthConfig::with_keys`])
//!    Bearer, tablodaki bir anahtarla eşleşmek zorundadır; kapsamı olmayan
//!    endpoint 403 (`permission_error`), hız sınırı aşımı 429
//!    (`rate_limit_error` + `Retry-After`) döner (PLAN §14; bkz. [`rbac`]).
//! 2. `HERMES_API_TOKEN` env değişkeni **set** ise istekler
//!    `Authorization: Bearer <token>` taşımak zorundadır; aksi hâlde 401
//!    döner (tüm kapsamlar açık tekil yetki).
//! 3. Değişken **unset** (veya boş) ise sunucu **dev modunda** açık
//!    erişimle çalışır — bilinçli bir geliştirme kolaylığıdır ve crate
//!    dokümantasyonunda açıkça bildirilir; prodüksiyon dağıtımlarında
//!    token/anahtar tablosu mutlaka kurulmalıdır (bkz. [`config`]).
//!
//! ## Hata şeması
//!
//! Tüm hatalar OpenAI uyumludur: `{"error": {"message", "type", "code"}}`
//! + doğru HTTP kodu (400/401/403/404/429/500) — bkz. [`error`].
//!
//! ## v0 kapsam notları
//!
//! `n`, `top_p`, `logprobs`, görsel/ses content part'ları ve `stream_options`
//! gibi ek OpenAI alanları kabul edilir (toleranslı parse) ancak henüz
//! uygulanmaz; her istek tek `choice` döner. `/v1/responses` tarafında
//! `previous_response_id` gibi alanlar toleranslı yok sayılır (bkz.
//! [`responses`]).

pub mod auth;
pub mod backend;
pub mod config;
pub mod ct;
pub mod error;
pub mod mapping;
pub mod rbac;
pub mod responses;
pub mod server;
pub mod wire;

pub use auth::{ApiAuth, AuthConfig};
pub use backend::{ApiBackend, ProviderBackend};
pub use config::{ProviderBackendConfig, ServerConfig};
pub use error::ApiError;
pub use rbac::{Admission, ApiKey, ApiScope, Principal, RateLimit, RateLimiter};
pub use responses::{
    AssembledCall, ResponsesEventWriter, ResponsesRequest, ResponsesResponseBody,
    ResponsesStreamAssembler, ResponsesUsage, to_core_responses_request, usage_object,
};
pub use server::{AppState, build_router, serve};
pub use wire::{
    ChatChunk, ChatCompletionRequest, ChatCompletionResponse, ChatUsage, ModelListResponse,
};
