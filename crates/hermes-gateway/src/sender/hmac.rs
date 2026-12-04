//! HMAC-SHA256 (RFC 2104) — yalnız `sha2` ile, ek bağımlılık yok.
//!
//! `hmac` crate'inin `Hmac<Sha256>` türü aynı çıktıyı üretir; burada bağımlılık
//! yüzeyini küçük tutmak için iki-hash adımı elle uygulanır ve RFC 4231
//! sınama vektörleriyle doğrulanır ([`tests`] modülü).
//!
//! Kullanım: [`GenericWebhookSender`](crate::sender::webhook) istek gövdesini
//! imzalar; [`crate::inbound::GenericWebhook`] gelen isteği doğrular. İmza
//! biçimi: `sha256=<64 hex>`, başlık `X-Hermes-Signature`.

use sha2::{Digest, Sha256};

/// SHA-256 blok boyutu (bayt).
const BLOCK_SIZE: usize = 64;

/// HMAC-SHA256 hesaplar.
///
/// Anahtar blok boyutundan uzunsa önce `SHA256(key)` hash'lenir (RFC 2104
/// §2); kısa anahtar sıfırlarla blok boyutuna doldurulur.
#[must_use]
pub fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    // Anahtarı blok boyutuna getir.
    let mut key_block = [0u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        key_block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }

    let mut inner = [0x36u8; BLOCK_SIZE];
    let mut outer = [0x5cu8; BLOCK_SIZE];
    for (index, key_byte) in key_block.iter().enumerate() {
        inner[index] ^= *key_byte;
        outer[index] ^= *key_byte;
    }

    let mut inner_hasher = Sha256::new();
    inner_hasher.update(inner);
    inner_hasher.update(message);
    let inner_digest = inner_hasher.finalize();

    let mut outer_hasher = Sha256::new();
    outer_hasher.update(outer);
    outer_hasher.update(inner_digest);
    outer_hasher.finalize().into()
}

/// Baytları küçük harf hex'e çevirir.
#[must_use]
pub fn to_hex(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        hex.push(char::from_digit(u32::from(byte >> 4), 16).unwrap_or('0'));
        hex.push(char::from_digit(u32::from(byte & 0x0F), 16).unwrap_or('0'));
    }
    hex
}

/// Bayt dizilerini sabit-zaman karşılaştırır (uzunluk sızıntısı hariç).
///
/// Farklı uzunluk ilk farkta `false` döner; eşit uzunlukta tüm baytlar
/// taranır, erken çıkış yan kanalı kapatılır.
#[must_use]
pub fn verify_constant_time(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (l, r) in left.iter().zip(right.iter()) {
        diff |= l ^ r;
    }
    diff == 0
}

/// `sha256=<hex>` imza başlığını doğrular.
///
/// Hex büyük/küçük harf duyarsızdır; önek eksikse/bozuksa `false`.
#[must_use]
pub fn verify_hex_signature(secret: &[u8], message: &[u8], header_value: &str) -> bool {
    let Some(hex) = header_value.strip_prefix("sha256=") else {
        return false;
    };
    let expected = hmac_sha256(secret, message);
    let expected_hex = to_hex(&expected);
    if hex.len() != expected_hex.len() {
        return false;
    }
    verify_constant_time(expected_hex.as_bytes(), hex.to_ascii_lowercase().as_bytes())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// RFC 4231 Test Case 1 — anahtar 0x0b * 20, "Hi There".
    #[test]
    fn rfc4231_test_case_1() {
        let digest = hmac_sha256(&[0x0bu8; 20], b"Hi There");
        assert_eq!(
            to_hex(&digest),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
    }

    /// RFC 4231 Test Case 2 — "Jefe" / "what do ya want for nothing?".
    #[test]
    fn rfc4231_test_case_2() {
        let digest = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        assert_eq!(
            to_hex(&digest),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    /// RFC 4231 Test Case 6 — blok boyutundan uzun anahtar önce hash'lenir.
    #[test]
    fn rfc4231_long_key_case_6() {
        let digest = hmac_sha256(
            &[0xaau8; 131],
            b"Test Using Larger Than Block-Size Key - Hash Key First",
        );
        assert_eq!(
            to_hex(&digest),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn verify_hex_signature_accepts_case_insensitive_hex() {
        let digest = hmac_sha256(b"secret", b"body");
        let upper = format!("sha256={}", to_hex(&digest).to_uppercase());
        assert!(verify_hex_signature(b"secret", b"body", &upper));
        assert!(verify_hex_signature(
            b"secret",
            b"body",
            &format!("sha256={}", to_hex(&digest))
        ));
        assert!(!verify_hex_signature(
            b"other",
            b"body",
            &format!("sha256={}", to_hex(&digest))
        ));
        assert!(!verify_hex_signature(b"secret", b"body", "ed25519=zz"));
        assert!(!verify_hex_signature(b"secret", b"body", "sha256=short"));
    }

    #[test]
    fn constant_time_compare_basic() {
        assert!(verify_constant_time(b"abc", b"abc"));
        assert!(!verify_constant_time(b"abc", b"abd"));
        assert!(!verify_constant_time(b"abc", b"abcd"));
    }
}
