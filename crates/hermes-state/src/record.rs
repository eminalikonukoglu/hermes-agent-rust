//! Turn kaydı: bir turn'in istek/yanıt/usage özeti (kalıcılık ve telemetri girdisi).

use serde::{Deserialize, Serialize};

use crate::contract::{Message, Usage};

/// Tek bir turn'in kalıcı kaydı.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnRecord {
    /// Turn kimliği (`{session_id}:{turn_seq}` biçimli).
    pub turn_id: String,
    /// Turn'i tetikleyen istek mesajı.
    pub request: Message,
    /// Turn'in model yanıtı (son mesaj).
    pub response: Message,
    /// Turn boyunca biriken usage.
    pub usage: Usage,
}

impl TurnRecord {
    /// Kayıt kurar.
    pub fn new(
        turn_id: impl Into<String>,
        request: Message,
        response: Message,
        usage: Usage,
    ) -> Self {
        Self {
            turn_id: turn_id.into(),
            request,
            response,
            usage,
        }
    }
}
