//! Gateway engine: kanal adaptörleri, kimlik çözümleme, oturum yönlendirme
//! ve mesaj normalizasyonu (PLAN §11).
//!
//! # Katmanlar
//!
//! ```text
//! InboundSource (poll/push) ──► payload parse ──► IncomingMessage
//!                                                     │
//! SessionRouter ((channel,chat|user) → session_id) ◄──┘
//!                                                     │  hermes_core::Message
//! ChannelAdapter::start(outbound pump) ◄─ OutgoingMessage ◄─ TurnEvent/reply
//!         │
//! OutboundSender (telegram/discord/slack/webhook + HMAC)
//!         │
//! ReliableOutboundSender (token bucket + DeliveryTracker retry)
//! ```
//!
//! # Kapsam notları
//!
//! * HTTP sunucu katmanı (axum router) `hermes-api`'nin alanıdır; burada
//!   çerçeve-bağımsız [`inbound::WebhookReceiver`] sözleşmesi yaşar.
//! * Identity resolution/authz v0'da router + webhook secret doğrulamasına
//!   sınırlıdır; tam politika motoru Phase 3 işidir.
//! * API anahtarları yalnızca env/config'den okunur (çağıran sorumluluğu).

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod adapter;
pub mod delivery;
pub mod error;
pub mod inbound;
pub mod message;
pub mod payload;
pub mod rate_limit;
pub mod reliable;
pub mod reply;
pub mod router;
pub mod sender;
pub mod storage;
pub mod util;

pub use adapter::{
    ChannelAdapter, DeliveryOutcome, InboundSource, OutboundCommand, PushInboundSource,
    SimpleChannelAdapter, outbound_pump, poll_pump,
};
pub use delivery::{
    DeliveryId, DeliveryRecord, DeliveryStatus, DeliveryTracker, RetryOutcome, RetryPolicy,
    backoff_ms,
};
pub use error::GatewayError;
pub use inbound::{
    FnWebhookReceiver, GenericWebhook, HandlerFn, TelegramWebhook, WebhookDispatcher,
    WebhookReceiver, WebhookRequest, WebhookResponse, handler_fn,
};
pub use message::{Attachment, IncomingMessage, OutgoingMessage};
pub use rate_limit::{ChannelRateLimiter, RateDecision, TokenBucket};
pub use reliable::{FlushOutcome, ReliableOutboundSender};
pub use reply::assemble_reply;
pub use router::{
    InMemorySessionStore, RoutingContext, RoutingKey, SessionRoute, SessionRouter, SessionScope,
    SessionStore,
};
pub use sender::{
    DeliveryReceipt, OutboundSender,
    discord::DiscordWebhookSender,
    hmac,
    slack::SlackWebhookSender,
    telegram::TelegramSender,
    webhook::{GenericWebhookSender, SIGNATURE_HEADER},
};
pub use storage::KvSessionStore;
pub use util::now_unix_ms;
