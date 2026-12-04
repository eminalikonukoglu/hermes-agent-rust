//! Çıktı metninden secret maskeleme — executor'ın zorunlu son filtresi.
//!
//! Parity: `agent.redaction` (docs/05 §8.4). Redaction truncate'ten ÖNCE
//! uygulanır ki kırpılmış parçalar arasında secret kalmasın; audit kayıtları
//! da bu katmandan geçer.
//!
//! Kalıplar bilinçli olarak dar tutulmuştur (yanlış pozitif gürültüsünü
//! azaltmak için): `sk-…`, GitHub token önekleri, AWS erişim anahtarı, JWT
//! ve "harf+rakam karışık uzun base64 benzeri" bloklar.

use regex::Regex;
use std::sync::OnceLock;

/// Maskeleme yer tutucusu.
pub const MASK: &str = "***REDACTED***";

/// Sabit öneklere dayalı kalıplar (regex kaynakları).
///
/// NOT: `regex` crate'i lookaround desteklemez (`(?<!...)` gibi); sınır
/// garantisi için `\b` kullanılır. Yeni kalıp eklerken bu kurala dikkat.
const SIMPLE_PATTERNS: &[&str] = &[
    // OpenAI tarzı anahtarlar: sk-..., sk-proj-...
    r"\bsk-[A-Za-z0-9_-]{16,}",
    // GitHub token önekleri: ghp_/gho_/ghu_/ghs_/ghr_ + github_pat_
    r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}",
    r"\bgithub_pat_[A-Za-z0-9_]{22,}",
    // AWS erişim anahtarı kimliği
    r"\bAKIA[0-9A-Z]{16}\b",
    // JWT: eyJ... . ... . ...
    r"\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}",
];

/// Uzun, harf+rakam karışık base64 benzeri bloklar (yanlış pozitif filtresi
/// replacement sırasında uygulanır).
const BASE64ISH_PATTERN: &str = r"[A-Za-z0-9+/=_-]{40,}";

/// Metindeki bilinen secret kalıplarını [`MASK`] ile değiştirir.
pub fn redact(text: &str) -> String {
    let mut out = text.to_owned();
    for re in simple_patterns() {
        out = re.replace_all(&out, MASK).into_owned();
    }
    out = mask_base64_like(&out);
    out
}

fn simple_patterns() -> &'static Vec<Regex> {
    static PATTERNS: OnceLock<Vec<Regex>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        let mut compiled = Vec::with_capacity(SIMPLE_PATTERNS.len());
        for source in SIMPLE_PATTERNS {
            match Regex::new(source) {
                Ok(re) => compiled.push(re),
                Err(err) => {
                    // Statik kalıplar derleme zamanında doğrudur; yine de
                    // sessiz delik açmamak için yüksek sesle log'lanır.
                    tracing::warn!(error = %err, "redaction kalıbü derlenemedi");
                }
            }
        }
        compiled
    })
}

fn base64_pattern() -> Option<&'static Regex> {
    static PATTERN: OnceLock<Option<Regex>> = OnceLock::new();
    PATTERN
        .get_or_init(|| match Regex::new(BASE64ISH_PATTERN) {
            Ok(re) => Some(re),
            Err(err) => {
                tracing::warn!(error = %err, "base64 redaction kalıbü derlenemedi");
                None
            }
        })
        .as_ref()
}

fn mask_base64_like(text: &str) -> String {
    let Some(re) = base64_pattern() else {
        return text.to_owned();
    };
    re.replace_all(text, |caps: &regex::Captures<'_>| {
        let segment = caps.get(0).map_or("", |m| m.as_str());
        let has_digit = segment.chars().any(|c| c.is_ascii_digit());
        let has_alpha = segment.chars().any(|c| c.is_ascii_alphabetic());
        if has_digit && has_alpha {
            MASK.to_owned()
        } else {
            segment.to_owned()
        }
    })
    .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_openai_style_keys() {
        let input = "anahtar: sk-proj-abcdef1234567890abcdef12";
        let out = redact(input);
        assert!(out.contains(MASK), "maskelenmedi: {out}");
        assert!(!out.contains("abcdef1234567890"));
    }

    #[test]
    fn masks_github_tokens() {
        let input = "ghp_abcdefghijklmnopqrstuvwx ve github_pat_ABCDEF1234567890abcdef12";
        let out = redact(input);
        assert!(!out.contains("ghp_abcdefghijklmnopqrstuvwx"), "{out}");
        assert!(!out.contains("github_pat_ABCDEF1234567890"), "{out}");
        assert_eq!(out.matches(MASK).count(), 2);
    }

    #[test]
    fn masks_aws_access_key() {
        let out = redact("aws id AKIAIOSFODNN7EXAMPLE bitiş");
        assert!(!out.contains("AKIAIOSFODNN7EXAMPLE"), "{out}");
    }

    #[test]
    fn masks_jwt() {
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N0L";
        let out = redact(&format!("token {jwt}"));
        assert!(!out.contains("eyJhbGciOiJIUzI1NiJ9"), "{out}");
    }

    #[test]
    fn masks_mixed_base64_like_blocks_only() {
        // Harf+rakam karışık uzun blok → maskelenir.
        let secret = "AbC123_-xyz9876543210AbCdEf1234567890ZzQq";
        let out = redact(&format!("payload {secret}"));
        assert!(out.contains(MASK), "maskelenmedi: {out}");

        // Rakamsız uzun kelime → maskelenmez (yanlış pozitif koruması).
        let word = "abcdefghij klmnopqrst uvwxyzabcd efghijklm";
        assert_eq!(redact(word), word);

        // Harfsiz uzun rakam dizisi → maskelenmez.
        let digits = "12345678901234567890123456789012345678901234567890";
        assert_eq!(redact(digits), digits);
    }

    #[test]
    fn leaves_plain_text_untouched() {
        let text = "merhaba dünya: normal bir log satırı, path=/tmp/x, count=42";
        assert_eq!(redact(text), text);
    }

    #[test]
    fn all_declared_patterns_compile() {
        // Kalıbın sessizce düşmesi redaction deliğidir; burada derleme
        // başarısızlığı testte yakalanır.
        assert_eq!(simple_patterns().len(), SIMPLE_PATTERNS.len());
        assert!(base64_pattern().is_some());
    }
}
