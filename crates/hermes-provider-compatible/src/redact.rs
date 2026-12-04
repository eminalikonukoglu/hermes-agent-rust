//! Secret maskeleme — docs/04-provider-engine.md §8 redaction düzeninin minimal hali.
//!
//! Kural: secret'lar asla log/metric/error/agent çıktısına sızamaz. Bu redactor
//! deterministik dizge eşlemesiyle çalışır (base-hermes `exact_stream` fikri):
//! verilen secret listesindeki her değer, çıktı metninde geçtiği her yerde
//! `[REDACTED]` ile değiştirilir. Regex tabanlı pattern yakalama (`sk-…`,
//! `AKIA…`) Phase 2'de aynı tipin üzerine eklenir.

/// Maskede görünen sabit.
pub const REDACTED: &str = "[REDACTED]";

/// Bu uzunluğun altındaki secret'lar yok sayılır: 1-3 karakterlik bir dizgeyi
/// maskelemek metni iğdiş ederken güvenlik kazandırmaz (yanlış-pozitif tuzağı).
const MIN_SECRET_LEN: usize = 4;

/// Verilen secret listesini çıktı metninde ve JSON değerlerinde maskeleyen
/// deterministik filtre.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SimpleSecretRedactor {
    secrets: Vec<String>,
}

impl SimpleSecretRedactor {
    /// Secret listesinden redactor kurar. Kısa (4 karakter altı) ve boş
    /// girdiler sessizce yok sayılır.
    #[must_use]
    pub fn new<I, S>(secrets: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let secrets = secrets
            .into_iter()
            .map(|secret| secret.as_ref().to_string())
            .filter(|secret| secret.chars().count() >= MIN_SECRET_LEN)
            .collect();
        Self { secrets }
    }

    /// Maskelenecek secret kalmadı mı? (boş redactor passthrough'tur).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.secrets.is_empty()
    }

    /// Metindeki her secret geçişini maskeler; aynen döndürür (aynı içerik).
    #[must_use]
    pub fn scrub_text(&self, text: &str) -> String {
        let mut scrubbed = text.to_string();
        for secret in &self.secrets {
            if scrubbed.contains(secret.as_str()) {
                scrubbed = scrubbed.replace(secret.as_str(), REDACTED);
            }
        }
        scrubbed
    }

    /// JSON değerini yerinde temizler: string yapraklardaki secret geçişleri
    /// maskelenir; nesne/dizi özyinelemeli taranır.
    pub fn scrub_json(&self, value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Object(map) => {
                for child in map.values_mut() {
                    self.scrub_json(child);
                }
            }
            serde_json::Value::Array(items) => {
                for child in items {
                    self.scrub_json(child);
                }
            }
            serde_json::Value::String(text) => {
                for secret in &self.secrets {
                    if text.contains(secret.as_str()) {
                        *text = text.replace(secret.as_str(), REDACTED);
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use serde_json::json;

    use super::*;

    #[test]
    fn masks_every_occurrence() {
        let redactor = SimpleSecretRedactor::new(["sk-secret-123"]);
        let out = redactor.scrub_text("Authorization: Bearer sk-secret-123 (sk-secret-123)");
        assert_eq!(out, "Authorization: Bearer [REDACTED] ([REDACTED])");
    }

    #[test]
    fn ignores_short_and_absent_secrets() {
        let redactor = SimpleSecretRedactor::new(["ab", ""]);
        assert!(redactor.is_empty());
        assert_eq!(redactor.scrub_text("abcdef"), "abcdef");
    }

    #[test]
    fn scrub_json_walks_nested_values() {
        let mut value = json!({
            "headers": {"authorization": "Bearer sk-live-999"},
            "notes": ["anahtar: sk-live-999"],
            "count": 3
        });
        SimpleSecretRedactor::new(["sk-live-999"]).scrub_json(&mut value);
        assert_eq!(value["headers"]["authorization"], "Bearer [REDACTED]");
        assert_eq!(value["notes"][0], "anahtar: [REDACTED]");
        assert_eq!(value["count"], 3);
    }
}
