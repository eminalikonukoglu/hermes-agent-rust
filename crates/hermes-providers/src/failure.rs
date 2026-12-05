//! Router hata sınıflandırması: `anyhow` sınırdan geçen hataların
//! fallback zincirinde ne yapılacağını belirleyen sınıflar.
//!
//! docs/04 §4.3 ayrımının P0 alt kümesi: retry = aynı rotada zamansal
//! iyileşme beklentisi; rotate = aynı rota, farklı kimlik; failover = farklı
//! rota. P0'da credential havuzu yoktur; bu yüzden sınıflandırma yalnızca
//! **failover mi, zinciri durdur mu** kararını üretir (aynı-rota retry
//! politikası Phase 2'de bu sınıfların üzerine eklenir).
//!
//! Sınıflandırma bağımlılık-yönlüdür: bu crate somut provider hata tiplerini
//! BİLMEZ (docs/04 §2 bağımlılık saflığı). Provider'lar iki yoldan sınıf
//! bildirir:
//!
//! 1. Hatayı [`ClassifiedFailure`] olarak kök error'a gömer (`anyhow::Error::
//!    new(ClassifiedFailure::new(..))`) — deterministik, tercih edilen yol.
//! 2. [`DefaultFailureClassifier`] hata zincirindeki dizgelere ipucu arar
//!    (compatible transport'un Türkçe taksonomi önekleri + yaygın İngilizce
//!    ipuçları) — wire sağlayıcılarının sınıf bildirmediği durumlar için
//!    kaba-ama-işe-yarar son çare.

use std::fmt;

/// Provider hatasının fallback zinciri perspektifinden sınıfı.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FailureClass {
    /// Kimlik doğrulama/kota erişim hatası. P0'da credential havuzu olmadığı
    /// için zincirde bir sonraki hedefe geçiş üretir (başka provider'ın
    /// anahtarı geçerli olabilir).
    Auth,
    /// Hız sınırı (429).
    RateLimited,
    /// Bağlantı/okuma zaman aşımı.
    Timeout,
    /// Ağ hatası (DNS, bağlantı reddi, koptu).
    Network,
    /// Sunucu tarafı hatası (5xx, bozuk gateway).
    Server,
    /// İsteğin reddi (400/404/422 vb.). Farklı wire'lar aynı isteği farklı
    /// kabul edebileceğinden failover eder; son hedefte de reddedilirse
    /// hata yüzeye taşınır.
    InvalidRequest,
    /// Bağlam penceresi aşıldı — docs/04 §4.3 sert kuralı: failover DEĞİLDİR;
    /// context engine'e (compress) iade edilir, zincir durur.
    ContextOverflow,
    /// Sınıflandırılamayan hata — muhafazakâr davranış: failover.
    Other,
}

impl FailureClass {
    /// Zincir kararı: failover mı, zincir sonlandırma mı?
    #[must_use]
    pub const fn chain_action(self) -> ChainAction {
        match self {
            Self::ContextOverflow => ChainAction::Terminal,
            Self::Auth
            | Self::RateLimited
            | Self::Timeout
            | Self::Network
            | Self::Server
            | Self::InvalidRequest
            | Self::Other => ChainAction::Failover,
        }
    }
}

/// [`FailureClass::chain_action`] çıktısı.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChainAction {
    /// Zincirde bir sonraki hedefe geç.
    Failover,
    /// Zinciri durdur; hatayı yüzeye taşı.
    Terminal,
}

/// Provider'ın hatasına sınıf bilgisi gömen zarf: [`FailureClassifier`]
/// sözleşmesinin deterministik taşıyıcısı.
#[derive(Debug)]
pub struct ClassifiedFailure {
    /// Hata sınıfı.
    pub class: FailureClass,
    /// İnsan-okur açıklama.
    pub message: String,
}

impl ClassifiedFailure {
    /// Sınıf + mesajla zarf kurar.
    #[must_use]
    pub fn new(class: FailureClass, message: impl Into<String>) -> Self {
        Self {
            class,
            message: message.into(),
        }
    }
}

impl fmt::Display for ClassifiedFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.class, self.message)
    }
}

impl std::error::Error for ClassifiedFailure {}

/// Hata sınıflandırma sözleşmesi: [`anyhow::Error`]'ı [`FailureClass`]'a
/// çevirir. Topluluk classifier'ları kendi sınıflarını ekleyebilir.
pub trait FailureClassifier: Send + Sync {
    /// Hatayı sınıflandırır.
    fn classify(&self, error: &anyhow::Error) -> FailureClass;
}

/// Varsayılan classifier: önce [`ClassifiedFailure`] downcast'i (deterministik
/// yol), ardından hata zincirinde dizge ipucu araması (kaba son çare),
/// hiçbiri yoksa [`FailureClass::Other`].
#[derive(Debug, Default)]
pub struct DefaultFailureClassifier;

impl FailureClassifier for DefaultFailureClassifier {
    fn classify(&self, error: &anyhow::Error) -> FailureClass {
        if let Some(classified) = error.downcast_ref::<ClassifiedFailure>() {
            return classified.class;
        }
        for cause in error.chain() {
            let lowered = cause.to_string().to_lowercase();
            if let Some(class) = sniff_class(&lowered) {
                return class;
            }
        }
        FailureClass::Other
    }
}

/// Zincir-dizgesinden sınıf ipucu araması. Sıra önemlidir: spesifik ipuçları
/// genel olanlardan önce denir (örn. "timeout" ağ ailesine sızmasın).
fn sniff_class(lowered: &str) -> Option<FailureClass> {
    // Bağlam taşması: zinciri durduran tek sınıf; önce bakılır.
    if contains_any(
        lowered,
        &[
            "bağlam penceresi",
            "context_length_exceeded",
            "maximum context length",
            "context window",
        ],
    ) {
        return Some(FailureClass::ContextOverflow);
    }
    // Kimlik doğrulama (compatible Türkçe öneki + İngilizce).
    if contains_any(
        lowered,
        &[
            "kimlik doğrulama",
            "authentication",
            "unauthorized",
            "invalid api key",
        ],
    ) {
        return Some(FailureClass::Auth);
    }
    if contains_any(
        lowered,
        &[
            "hız sınırı",
            "rate limit",
            "rate_limit",
            "resource_exhausted",
            "429",
        ],
    ) {
        return Some(FailureClass::RateLimited);
    }
    // Timeout ağ ailesinden ÖNCE ayrıştırılır ("operation timed out" hem
    // network hem timeout kokusudur; timeout daha spesifik karar üretir).
    if contains_any(lowered, &["zaman aşımı", "timeout", "timed out"]) {
        return Some(FailureClass::Timeout);
    }
    if contains_any(
        lowered,
        &[
            "ağ hatası",
            "network",
            "connection refused",
            "connection reset",
            "dns",
        ],
    ) {
        return Some(FailureClass::Network);
    }
    if contains_any(
        lowered,
        &[
            "sunucu hatası",
            "server error",
            "overloaded",
            "internal error",
        ],
    ) {
        return Some(FailureClass::Server);
    }
    if contains_any(
        lowered,
        &["geçersiz istek", "invalid request", "invalid_argument"],
    ) {
        return Some(FailureClass::InvalidRequest);
    }
    None
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| haystack.contains(needle))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn classified_failure_downcast_is_deterministic() {
        let error =
            anyhow::Error::new(ClassifiedFailure::new(FailureClass::RateLimited, "yavaşla"));
        let classifier = DefaultFailureClassifier;
        assert_eq!(classifier.classify(&error), FailureClass::RateLimited);
    }

    #[test]
    fn sniffs_compatible_turkish_taxonomy_prefixes() {
        let classifier = DefaultFailureClassifier;
        // compatible ProviderError Display önekleri (docs/04 §4.3 Türkçe).
        let cases = [
            ("kimlik doğrulama hatası: bad key", FailureClass::Auth),
            ("hız sınırı: slow down", FailureClass::RateLimited),
            ("geçersiz istek: bad field", FailureClass::InvalidRequest),
            ("bağlam penceresi aşıldı: 8k", FailureClass::ContextOverflow),
            ("sunucu hatası: overloaded", FailureClass::Server),
            ("ağ hatası: dns çöktü", FailureClass::Network),
        ];
        for (message, expected) in cases {
            let error = anyhow::anyhow!(message);
            assert_eq!(classifier.classify(&error), expected, "girdi: {message}");
        }
    }

    #[test]
    fn english_hints_are_recognized_too() {
        let classifier = DefaultFailureClassifier;
        let cases = [
            ("request timeout after 30s", FailureClass::Timeout),
            ("operation timed out", FailureClass::Timeout),
            ("connection refused", FailureClass::Network),
            ("rate limit exceeded", FailureClass::RateLimited),
        ];
        for (message, expected) in cases {
            let error = anyhow::anyhow!(message);
            assert_eq!(classifier.classify(&error), expected, "girdi: {message}");
        }
    }

    #[test]
    fn unclassifiable_errors_fall_back_to_other() {
        let classifier = DefaultFailureClassifier;
        let error = anyhow::anyhow!("tamamen bilinmeyen durum");
        assert_eq!(classifier.classify(&error), FailureClass::Other);
    }

    #[test]
    fn chain_actions_separate_failover_from_terminal() {
        assert_eq!(FailureClass::Server.chain_action(), ChainAction::Failover);
        assert_eq!(FailureClass::Auth.chain_action(), ChainAction::Failover);
        // Sert kural: bağlam taşması failover DEĞİLDİR.
        assert_eq!(
            FailureClass::ContextOverflow.chain_action(),
            ChainAction::Terminal
        );
    }
}
