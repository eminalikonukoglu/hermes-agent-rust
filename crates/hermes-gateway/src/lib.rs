//! Gateway engine: kanal adaptörleri, kimlik çözümleme, oturum yönlendirme
//! ve mesaj normalizasyonu (PLAN §11).
//!
//! # Katmanlar
//!
//! ```text
//! InboundSource (poll/push) ──► payload parse ──► IncomingMessage
//!                                                     │
//! ChannelHub: identity → policy → SessionRouter ◄─────┘
//!         │  RoutedMessage (session_id + IncomingMessage)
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
pub mod dedupe;
pub mod delivery;
pub mod error;
pub mod identity;
pub mod inbound;
#[cfg(feature = "discord")]
pub mod interactions;
pub mod message;
pub mod payload;
pub mod platform;
pub mod rate_limit;
pub mod reliable;
pub mod reply;
pub mod rest;
pub mod router;
pub mod sender;
pub mod storage;
pub mod util;
pub mod ws;

pub use adapter::{
    ChannelAdapter, DeliveryOutcome, InboundSource, OutboundCommand, PushInboundSource,
    SimpleChannelAdapter, outbound_pump, poll_pump,
};
pub use dedupe::{MessageDeduper, fnv1a64, inbound_key};
pub use delivery::{
    DeliveryId, DeliveryRecord, DeliveryStatus, DeliveryTracker, RetryOutcome, RetryPolicy,
    backoff_ms,
};
pub use error::GatewayError;
pub use identity::{
    AccessPolicy, ChatKind, DefaultIdentityResolver, IdentityResolver, ResolvedIdentity,
};
pub use inbound::{
    FnWebhookReceiver, GenericWebhook, HandlerFn, TelegramWebhook, WebhookDispatcher,
    WebhookReceiver, WebhookRequest, WebhookResponse, handler_fn,
};
#[cfg(feature = "discord")]
pub use interactions::{DEFAULT_MAX_SKEW, DiscordInteractions, InteractionError};
pub use message::{Attachment, GatewayMessage, IncomingMessage, OutgoingMessage};
#[cfg(feature = "discord")]
pub use platform::discord::{DiscordAdapter, DiscordBotSender, DiscordConfig, DiscordGateway};
#[cfg(feature = "email")]
pub use platform::email::{EmailAdapter, EmailConfig, ImapConfig, ImapPoller};
#[cfg(feature = "matrix")]
pub use platform::matrix::{
    MatrixAdapter, MatrixConfig, MatrixSender, MatrixSync, encode_path_segment,
};
#[cfg(feature = "slack")]
pub use platform::slack::{SlackAdapter, SlackApiSender, SlackConfig, SlackEventsWebhook};
#[cfg(feature = "telegram")]
pub use platform::telegram::{TelegramAdapter, TelegramConfig, TelegramLongPoll};
pub use platform::webhook::{WebhookChannel, WebhookChannelConfig};
#[cfg(feature = "whatsapp")]
pub use platform::whatsapp::{
    WhatsAppAdapter, WhatsAppCloudSender, WhatsAppConfig, WhatsAppWebhook,
};
pub use platform::{
    ChannelHub, PlatformAdapter, RoutedMessage, default_bucket, pump_inbound, spawn_inbound_pumps,
};
pub use rate_limit::{ChannelRateLimiter, RateDecision, TokenBucket};
pub use reliable::{FlushOutcome, ReliableOutboundSender};
pub use reply::assemble_reply;
pub use rest::RestChannel;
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
pub use ws::{TungsteniteWs, WebSocketChannel, WsChannel};
