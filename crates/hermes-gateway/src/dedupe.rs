//! Gelen mesajı tekrar-koruma (idempotency; PLAN §11 "at-least-once"
//! riski): platform tekrar teslimlerinde aynı mesajın engine'e ikinci kez
//! akmasını önler.
//!
//! # Anahtar sözleşmesi ([`inbound_key`])
//!
//! * Platform mesaj kimliği (`IncomingMessage.id`) varsa kanal-özik
//!   doğrulama: `"{channel}:{chat_id}:{id}"` — tekrar tespitinin birincil
//!   yolu.
//! * Kimlik yoksa içerik parmak izi: FNV-1a 64 (channel, chat_id,
//!   user_id, text üzerinde) — HTTP/WS tabanlı kanalların id'siz
//!   mesajlarına yedek savunma. Aynı içerik + aynı kaynak = aynı anahtar.
//!
//! # Saklama ([`MessageDeduper`])
//!
//! Sınırlı bellek: `capacity` kayıt + `ttl_ms` yaşama süresi. Gözlem
//! zamanı çağırandan gelir (`now_ms`) — testler sentetik saatle koşar,
//! üretim [`crate::util::now_unix_ms`] verir. Hub'a [`crate::platform::
//! ChannelHub::with_dedupe`] ile takılır (opt-in; kapatılırsa davranış
//! değişmez).

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use crate::message::IncomingMessage;

/// FNV-1a 64 bit özeti (RFC tabanlı yaygın sabitler; crate-bağımlılığı
/// eklememek için elle uygulanır — dedupe amaçlı çarpışma direnci yeter).
#[must_use]
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Gelen mesajın tekrar-anahtarı: platform kimliği varsa kanal-özik
/// kimlik; yoksa içerik parmak izi (`fnv:` önekli FNV-1a hex).
#[must_use]
pub fn inbound_key(incoming: &IncomingMessage) -> String {
    if let Some(id) = incoming.id.as_deref() {
        if !id.is_empty() {
            return format!("{}:{}:{}", incoming.channel, incoming.chat_id, id);
        }
    }
    let fingerprint = fnv1a64(
        format!(
            "{}:{}:{}:{}",
            incoming.channel, incoming.chat_id, incoming.user_id, incoming.text
        )
        .as_bytes(),
    );
    format!("fnv:{fingerprint:016x}")
}

/// Sınırlı tekrar-aklama defteri: aynı anahtar `ttl_ms` içinde tek kez
/// "yeni" sayılır. Kapasite dolunca en eski kayıt düşer; süresi dolanlar
/// gözlem anında budanır.
#[derive(Debug)]
pub struct MessageDeduper {
    inner: Mutex<DeduperInner>,
    capacity: usize,
    ttl_ms: u64,
}

#[derive(Debug, Default)]
struct DeduperInner {
    seen: HashMap<String, u64>,
    order: VecDeque<String>,
}

impl MessageDeduper {
    /// `capacity` kayıt / `ttl_ms` yaşama süresiyle kurar (kapasite
    /// en az 1'e kırpılır).
    #[must_use]
    pub fn new(capacity: usize, ttl_ms: u64) -> Self {
        Self {
            inner: Mutex::new(DeduperInner::default()),
            capacity: capacity.max(1),
            ttl_ms,
        }
    }

    /// Anahtar ilk kez mi görülüyor? (`true` = yeni; kayıt her durumda
    /// aklanır.) Süresi dolan kayıtlar budanır, kapasite taşınca en eski
    /// düşer.
    pub fn observe(&self, key: &str, now_ms: u64) -> bool {
        let Ok(mut inner) = self.inner.lock() else {
            tracing::error!("dedupe kilidi zehirlendi");
            // Kilitleme bozuksa güvenli taraf: mesajın geçmesine izin ver
            // (çifte-telsim riski, toplu kayıp riskinden ucuzdur).
            return true;
        };
        // TTL budaması (alan-ayrı split borrow: seen ↔ order bağımsız).
        let ttl = self.ttl_ms;
        let DeduperInner { seen, order } = &mut *inner;
        seen.retain(|_, seen_ms| now_ms.saturating_sub(*seen_ms) <= ttl);
        order.retain(|key| seen.contains_key(key));
        let is_new = !seen.contains_key(key);
        if is_new {
            seen.insert(key.to_owned(), now_ms);
            order.push_back(key.to_owned());
            while order.len() > self.capacity {
                if let Some(oldest) = order.pop_front() {
                    seen.remove(&oldest);
                }
            }
        }
        is_new
    }

    /// Aklanan kayıt sayısı (izleme/raporlama).
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.lock().map(|inner| inner.seen.len()).unwrap_or(0)
    }

    /// Defter boş mu?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// Platform id'si olan mesaj: kanal-özik doğrulama anahtarı.
    #[test]
    fn inbound_key_uses_platform_id_when_present() {
        let message = IncomingMessage::new("telegram", "42", "u1", "selam").with_id("9001");
        assert_eq!(inbound_key(&message), "telegram:42:9001");
    }

    /// id'siz mesaj: içerik parmak izi — aynı içerik aynı anahtar, farklı
    /// içerik farklı anahtar; metin değişimi id'siz anahtarı değiştirir.
    #[test]
    fn inbound_key_fingerprints_content_without_id() {
        let first = IncomingMessage::new("slack", "C1", "U1", "merhaba");
        let same = IncomingMessage::new("slack", "C1", "U1", "merhaba");
        let other = IncomingMessage::new("slack", "C1", "U1", "farklı");
        let key_first = inbound_key(&first);
        assert_eq!(key_first, inbound_key(&same));
        assert!(key_first.starts_with("fnv:"));
        assert_ne!(key_first, inbound_key(&other));
        // Kanal farkı fingerprint'e girer.
        assert_ne!(
            key_first,
            inbound_key(&IncomingMessage::new("discord", "C1", "U1", "merhaba"))
        );
    }

    /// id'li mesajda metin değişikliği anahtarı DEĞİŞTİRMEZ (id birincildir).
    #[test]
    fn platform_id_overrides_content_changes() {
        let base = IncomingMessage::new("whatsapp", "wa-1", "u", "eski metin").with_id("42");
        let edited = IncomingMessage::new("whatsapp", "wa-1", "u", "düzenlenmiş").with_id("42");
        assert_eq!(inbound_key(&base), inbound_key(&edited));
    }

    /// FNV-1a 64 referans vektörü ("a" ve boş dizgi).
    #[test]
    fn fnv1a64_reference_values() {
        // Bilinen FNV-1a 64 değerleri: "" → cbf29ce484222325, "a" →
        // af63dc4c8601ec8c.
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
    }

    /// Deduper: ilk gözlem yeni, tekrarı değil; TTL sonrası yeniden yeni;
    /// kapasite taşması en eskiyi düşürür.
    #[test]
    fn deduper_observe_ttl_and_capacity() {
        let deduper = MessageDeduper::new(2, 1_000);
        assert!(deduper.observe("a", 100));
        assert!(!deduper.observe("a", 500), "TTL içinde tekrar değil");
        assert!(deduper.observe("b", 600));
        assert_eq!(deduper.len(), 2);
        // Kapasite taşması: en eski ("a") düşer → "a" yeniden yeni olur.
        assert!(deduper.observe("c", 700));
        assert!(deduper.observe("a", 800), "kapasite dışına atılan unutuldu");
        // TTL henüz dolmadı (son aklama 800'de).
        assert!(!deduper.observe("a", 1_500), "TTL hâlâ dolmadı");
        // TTL doldu (1100 > 1000): anahtar unutulur ve yeniden kabul edilir.
        assert!(deduper.observe("a", 1_900));
    }

    /// Sıfır kapasite en az 1'e kırpılır (bellek üst sınırı garantisi).
    #[test]
    fn zero_capacity_is_clamped_to_one() {
        let deduper = MessageDeduper::new(0, 100);
        assert!(deduper.observe("a", 0));
        assert!(deduper.observe("b", 1), "kapasite 1: b yenidir, a düşer");
        assert!(deduper.observe("a", 2), "a düşürülmüştü, yeniden yeni");
        assert_eq!(deduper.len(), 1);
    }
}
