//! Session anlık görüntüsü: checkpoint/restore ve loop'a giren değişmez görünüm.
//!
//! `docs/03-agent-engine.md` §5.5'teki `SessionSnapshot` sözleşmesinin Phase-1
//! biçimidir: transcript append-only'dir; tek sanctionlı mutasyon compression'dır
//! (yeni snapshot üretir). SQLite/WAL kalıcılığı `hermes-storage`'la hizalanarak
//! sonraki adımda eklenir.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::contract::Message;

/// Bir session'ın tam durum anlık görüntüsü.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSnapshot {
    /// Session kimliği.
    pub session_id: String,
    /// Append-only transcript.
    pub messages: Vec<Message>,
    /// Tamamlanan turn sayısı.
    pub turn_count: u64,
    /// Oluşturulma zamanı (UNIX epoch, milisaniye).
    pub created_at: u64,
    /// Son güncelleme zamanı (UNIX epoch, milisaniye).
    pub updated_at: u64,
}

impl SessionSnapshot {
    /// Yeni, boş snapshot kurar; zaman damgaları şimdiye ayarlanır.
    pub fn new(session_id: impl Into<String>) -> Self {
        let now = now_ms();
        Self {
            session_id: session_id.into(),
            messages: Vec::new(),
            turn_count: 0,
            created_at: now,
            updated_at: now,
        }
    }

    /// Mesaj ekler ve `updated_at`'i tazeler.
    pub fn append_message(&mut self, message: Message) {
        self.messages.push(message);
        self.touch();
    }

    /// Turn sayacını ilerletir ve `updated_at`'i tazeler.
    pub fn advance_turn(&mut self) {
        self.turn_count += 1;
        self.touch();
    }

    fn touch(&mut self) {
        self.updated_at = now_ms();
    }
}

/// Şimdiki zamanın UNIX epoch milisaniyesi; saat geri giderse 0.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}
