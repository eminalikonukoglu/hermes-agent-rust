//! Kaba token tahmini — "rough-first, precise opt-in" kararı (`docs/07-context-engine.md` §7.2).
//!
//! Kural (base-hermes parity, P13): CJK-yoğun kod noktası ≈ 1 token/karakter; kalan metin
//! `ceil(utf8_bayt / 4)`; boş metin 0. `tiktoken` bilinçli olarak bağımlılık DEĞİLDİR;
//! `precise-tokens` feature'ı ileride opsiyonel ikinci uygulama olarak eklenecektir.
//!
//! Doğruluk boşluğu çalışma zamanında [`crate::budget`] bütçelerinin değil, sağlayıcının
//! gerçek kullanım sayacının (UsageAnchor, Phase 2) işidir: kaba tahmin yalnız çapa yokken
//! ve ek-delta hesabında kullanılır.

use hermes_core::{ContentBlock, Message};

/// Görsel blok için varsayılan token maliyeti.
///
/// `docs/07` §7.2 parity: "ilk vizyon turn'üne kadar düz 1.500"; gerçek maliyet UsageAnchor
/// ile sağlayıcıdan öğrenilir (Phase 2). Opaque blob'lar baytına göre ASLA fiyatlanmaz.
pub const DEFAULT_IMAGE_TOKEN_COST: u64 = 1_500;

/// CJK aralıkları: U+2E80..=U+9FFF, U+F900..=U+FAFF, U+FF00..=U+FFEF.
///
/// Bu aralıklar CJK radikallerini, kana'yı, CJK ideograflarını ve tam-genişlik (fullwidth)
/// formlarını kapsar; her biri ≈ 1 token/karakter fiyatlanır.
fn is_cjk(ch: char) -> bool {
    matches!(
        ch,
        '\u{2E80}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' | '\u{FF00}'..='\u{FFEF}'
    )
}

/// Tek metin için kaba tahmin: `cjk_karakter_sayısı + ceil(kalan_utf8_bayt / 4)`.
///
/// CJK karakterlerin UTF-8 baytları "kalan" havuza girmez (yoksa çifte fiyatlanırdı).
/// Fonksiyon saf ve hatasızdır: bu bir tahmindir, ölçüm değil; hata fırlatmaz.
pub fn estimate_str(text: &str) -> u64 {
    let mut cjk_chars: u64 = 0;
    let mut other_bytes: usize = 0;
    for ch in text.chars() {
        if is_cjk(ch) {
            cjk_chars += 1;
        } else {
            other_bytes += ch.len_utf8();
        }
    }
    cjk_chars + (other_bytes.div_ceil(4) as u64)
}

/// Bir wire mesajının kaba tahmini: metin blokları [`estimate_str`] ile, görsel bloklar
/// [`DEFAULT_IMAGE_TOKEN_COST`] ile fiyatlanır.
///
/// Phase 1 dar çekirdek: rol/mesaj-iskeleti ve tool-call JSON yükü fiyatlanmaz; hassas
/// fiyatlandırma UsageAnchor ile sağlayıcı gerçek sayacına bırakılmıştır.
pub fn estimate_message(message: &Message) -> u64 {
    message
        .content
        .iter()
        .map(|block| match block {
            ContentBlock::Text { text } => estimate_str(text),
            ContentBlock::Image { .. } | ContentBlock::Audio { .. } => DEFAULT_IMAGE_TOKEN_COST,
            // Opaque vendor payload'ı baytına göre fiyatlamayız (P13 kuralı):
            // tahmin yalnızca tanımlı bloklar üzerinden yapılır.
            ContentBlock::Extension { .. } => 0,
        })
        .sum()
}

/// Token sayacı sözleşmesi (`docs/07` §7.2). Uygulamalar saf ve `Send + Sync`'tir;
/// sonuçlar tahmindir, hata fırlatmaz.
pub trait TokenEstimator: Send + Sync {
    /// Tek metin için tahmin.
    fn estimate_str(&self, text: &str) -> u64 {
        estimate_str(text)
    }

    /// Bir wire mesajı için tahmin.
    fn estimate_message(&self, message: &Message) -> u64 {
        estimate_message(message)
    }

    /// Liste tahmini: varsayılan uygulama mesaj başına tahminin toplamıdır.
    fn estimate_messages(&self, messages: &[Message]) -> u64 {
        messages.iter().map(|m| self.estimate_message(m)).sum()
    }
}

/// Varsayılan kaba tahminci — trait'in varsayılan metotlarını kullanır; tiktoken YOK.
#[derive(Debug, Clone, Copy, Default)]
pub struct RoughTokenEstimator;

impl TokenEstimator for RoughTokenEstimator {}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use hermes_core::{MediaData, Message, Role};

    /// Test yardımcıları — `panic!` tabanlı, clippy::unwrap_used temiz.
    fn text_message(role: Role, text: &str) -> Message {
        Message {
            role,
            content: vec![ContentBlock::Text {
                text: text.to_owned(),
            }],
            ..Message::default()
        }
    }

    #[test]
    fn ascii_hello_world_is_three_tokens() {
        // "hello world" = 11 ASCII bayt -> ceil(11/4) = 3
        assert_eq!(estimate_str("hello world"), 3);
    }

    #[test]
    fn cjk_is_one_token_per_char() {
        // 日本語テスト: 6 CJK karakter (kana, U+2E80..=U+9FFF bandında) -> 6 token
        assert_eq!(estimate_str("日本語テスト"), 6);
    }

    #[test]
    fn cjk_bytes_are_not_double_charged() {
        // "日a": CJK 1 token + kalan 1 bayt -> ceil(1/4) = 1 => toplam 2.
        // Bayt havuzu CJK baytlarını içersaydı 4 bayt -> 1 + 1 = aynı görünürdü;
        // "日本a" ile ayrım netleşir: 2 CJK + 1 bayt = 3 (bayt kuralı 7 bayt -> 2 olurdu).
        assert_eq!(estimate_str("日a"), 2);
        assert_eq!(estimate_str("日本a"), 3);
    }

    #[test]
    fn turkish_text_follows_the_byte_rule() {
        // Türkçe metin CJK bandında DEĞİLDİR: bayt/4 kuralı geçerlidir.
        // "Merhaba dünya" -> M,e,r,h,a,b,a(7) + boşluk(1) + d(1),ü(2),n(1),y(1),a(1)=6 => 14 bayt
        assert_eq!(estimate_str("Merhaba dünya"), 4); // ceil(14/4) = 4
        // "ğüşiöçıİĞÜŞÖÇ" -> 13 harf: noktasız ı (U+0131) ve İ dahil 12 harf 2 bayt + ASCII i (1 bayt)
        // => 25 bayt -> ceil(25/4) = 7 (Türkçe bulgusu: byte/4 kuralı Türkçe'de CJK'sız uygulanır).
        let turkish = "ğüşiöçıİĞÜŞÖÇ";
        assert_eq!(estimate_str(turkish), 7);
        // Kendi-tutarlılık: aynı kural string'in gerçek UTF-8 uzunluğundan da üretilir.
        assert_eq!(estimate_str(turkish), (turkish.len() as u64).div_ceil(4));
        assert!(
            turkish.len() > turkish.chars().count(),
            "çok-baytlı Türkçe harfler varsayımı"
        );
    }

    #[test]
    fn mixed_cjk_and_turkish_text() {
        // "Merhaba 日本語 dünya": 3 CJK token + kalan 15 bayt -> ceil(15/4) = 4 => 7
        assert_eq!(estimate_str("Merhaba 日本語 dünya"), 7);
    }

    #[test]
    fn fullwidth_and_compat_ranges_count_as_cjk() {
        // U+FF1A tam-genişlik iki nokta (FF00..=FFEF bandı) ve U+F900 (Uyumlu Ideograf bandı)
        assert_eq!(estimate_str("\u{FF1A}"), 1);
        assert_eq!(estimate_str("\u{F900}"), 1);
    }

    #[test]
    fn empty_text_is_zero() {
        assert_eq!(estimate_str(""), 0);
    }

    #[test]
    fn emoji_is_priced_by_bytes_not_as_cjk() {
        // 🦀 = 4 UTF-8 bayt, CJK bandında değil -> ceil(4/4) = 1
        assert_eq!(estimate_str("🦀"), 1);
    }

    #[test]
    fn estimate_message_sums_text_blocks() {
        let message = text_message(Role::User, "hello world");
        assert_eq!(estimate_message(&message), 3);
    }

    #[test]
    fn estimate_message_prices_images_with_default_cost() {
        let message = Message {
            role: Role::User,
            content: vec![
                ContentBlock::Text {
                    text: "abc".to_owned(), // ceil(3/4) = 1
                },
                ContentBlock::Image {
                    media_type: "image/png".to_owned(),
                    data: MediaData::Base64 {
                        data: "AAAA".to_owned(),
                    },
                },
                ContentBlock::Extension {
                    vendor: "acme".to_owned(),
                    payload: serde_json::json!({"x": 1}),
                },
            ],
            ..Message::default()
        };
        // Extension opaque payload fiyatlanmaz; metin + görsel bedeli.
        assert_eq!(estimate_message(&message), DEFAULT_IMAGE_TOKEN_COST + 1);
    }

    #[test]
    fn estimator_trait_is_object_safe_and_sum_behaves() {
        let estimator: Box<dyn TokenEstimator> = Box::<RoughTokenEstimator>::default();
        let messages = vec![
            text_message(Role::System, "hello world"), // 3
            text_message(Role::User, "日本語テスト"),  // 6
        ];
        assert_eq!(estimator.estimate_messages(&messages), 9);
        assert_eq!(estimator.estimate_str("日本語テスト"), 6);
    }
}
