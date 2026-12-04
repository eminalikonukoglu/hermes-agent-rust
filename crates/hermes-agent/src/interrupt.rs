//! İnterrupt yönetimi: `tokio_util::sync::CancellationToken` üstüne sebep taşıyan
//! ince sarmalayıcı.
//!
//! Karar (docs/03-agent-engine.md §6.5): kendi cancellation token'ımız yazılmaz;
//! tokio-util token'ı task ağacıyla entegredir (`child_token`), `cancelled()`
//! future'i `select!` ile doğal çalışır ve `is_cancelled` O(1) atomiktir.
//! Üstteki sarmalayıcı **sebebi** taşır: kullanıcı mı, sistem mi durdurdu
//! ayrımı çıktı mesajlarında korunur (parity: `USER_INTERRUPT_REASONS`).

use std::sync::Mutex;

use tokio_util::sync::CancellationToken;

/// İnterrupt sebebi.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InterruptCause {
    /// Kullanıcı açıkça durdurdu.
    UserRequested,
    /// Bütçe tükendi (sistem kaynaklı durdurma).
    BudgetExhausted,
    /// Politika ihlali tespit edildi.
    PolicyViolation,
}

/// Sebep taşıyan iptal tutamacı.
///
/// `cancel` çağrısı token'ı iptal eder ve sebebi kaydeder; **ilk sebep kazanır**
/// (sonraki çağrılar sebebi ezmez). Koşan tool'lara token dağıtımı
/// [`InterruptHandle::token`] / [`InterruptHandle::child_token`] ile yapılır.
#[derive(Debug)]
pub struct InterruptHandle {
    token: CancellationToken,
    cause: Mutex<Option<InterruptCause>>,
}

impl InterruptHandle {
    /// Yeni, iptal edilmemiş tutamak.
    pub fn new() -> Self {
        Self {
            token: CancellationToken::new(),
            cause: Mutex::new(None),
        }
    }

    /// Turn'i `cause` sebebiyle iptal eder; ilk çağrının sebebi kayıtta kalır.
    pub fn cancel(&self, cause: InterruptCause) {
        if let Ok(mut slot) = self.cause.lock()
            && slot.is_none()
        {
            *slot = Some(cause);
        }
        self.token.cancel();
    }

    /// Kayıtlı iptal sebebi; henüz iptal edilmediyse veya token doğrudan
    /// (sebepsiz) iptal edildiyse `None`.
    pub fn cause(&self) -> Option<InterruptCause> {
        match self.cause.lock() {
            Ok(slot) => *slot,
            Err(poisoned) => *poisoned.into_inner(),
        }
    }

    /// Token iptal edildi mi? (O(1) atomic okuma)
    pub fn is_cancelled(&self) -> bool {
        self.token.is_cancelled()
    }

    /// İptal edilene kadar bekler (`select!` ile yarıştırılabilir).
    pub async fn cancelled(&self) {
        self.token.cancelled().await;
    }

    /// Alt task'lara dağıtılacak token referansı.
    pub fn token(&self) -> &CancellationToken {
        &self.token
    }

    /// Alt task'lara dağıtılacak çocuk token (parent iptal olunca çocuk da iptal olur).
    pub fn child_token(&self) -> CancellationToken {
        self.token.child_token()
    }
}

impl Default for InterruptHandle {
    fn default() -> Self {
        Self::new()
    }
}
