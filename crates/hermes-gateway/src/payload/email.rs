//! E-posta MIME-lite parser'ı: ham RFC 5322 mesaj gövdesini
//! [`IncomingMessage`]'a çevirir (feature'sız — normalizasyon sözleşmesi
//! her platform için çekirdekte yaşar).
//!
//! # v0 kapsam kararları
//!
//! * Başlıklar satır-başına okunur; `From`/`Subject` gibi devamlı satırlar
//!   (boşluk/sekme ile başlayan) tek başlığa katlanır.
//! * `From` adresi `Ad <a@b>` ya da çıplak `a@b` biçimlerinden çıplak
//!   adrese indirgenir (`chat_id` ve `user_id` bu adrestir — e-postada
//!   sohbet kimliği karşı tarafın adresidir).
//! * Gövde: başlık bloğu sonrası ham içerik. `multipart/*` parçaları
//!   ayrıştırılmaz (sınırlı destek — v0; eksiksiz MIME ağacı sonraki
//!   kampanyalar). `Subject` doluysa metnin ilk satırı olarak taşınır.
//! * `id` = IMAP UID'si (dedupe/receipt korelasyonu için).

use crate::error::GatewayError;
use crate::message::IncomingMessage;

/// Ham RFC 5322 baytlarını normalize eder. `uid` platform mesaj kimliğidir.
///
/// `From` başlığı yoksa/bozuksa `Ok(None)` — sessizcilik (bounce/system
/// mesajları model'e akmaz; arşiv `raw` içinde korunur).
pub fn parse_message(raw: &[u8], uid: u64) -> Result<Option<IncomingMessage>, GatewayError> {
    let text = String::from_utf8_lossy(raw);
    let (head, body) = match find_header_end(&text) {
        Some(index) => (text[..index].to_owned(), text[index..].to_owned()),
        None => (text.to_string(), String::new()),
    };

    let mut from = String::new();
    let mut subject = String::new();
    // Devamlı satır katlaması: değer boşluk/sekmeyle başlıyorsa önceki
    // başlığa eklenir (RFC 5322 §2.2.3 unfold).
    let mut current_header: Option<String> = None;
    for line in head.lines() {
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some(name) = &current_header {
                let folded = line.trim();
                if !folded.is_empty() {
                    match name.as_str() {
                        "from" => {
                            from.push(' ');
                            from.push_str(folded);
                        }
                        "subject" => {
                            subject.push(' ');
                            subject.push_str(folded);
                        }
                        _ => {}
                    }
                }
            }
            continue;
        }
        current_header = None;
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim();
            match name.as_str() {
                "from" => {
                    from = value.to_owned();
                    current_header = Some(name);
                }
                "subject" => {
                    subject = value.to_owned();
                    current_header = Some(name);
                }
                _ => {}
            }
        }
    }

    if from.trim().is_empty() {
        return Ok(None);
    }
    let sender = extract_address(from.trim());
    if sender.is_empty() {
        return Ok(None);
    }

    let body = body
        .trim_start_matches(['\r', '\n'])
        .trim_end_matches(['\r', '\n']);
    let text = if subject.trim().is_empty() {
        body.to_owned()
    } else {
        format!("{}\n\n{}", subject.trim(), body)
    };

    Ok(Some(
        IncomingMessage::new("email", sender.clone(), sender, text)
            .with_id(uid.to_string())
            .with_raw(serde_json::json!({
                "uid": uid,
                "from": from,
                "subject": subject,
                "body": body,
            })),
    ))
}

/// Başlık bloğunun bittiği yeri (ilk boş satırdan sonraki konumu) döndürür.
fn find_header_end(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut position = 0usize;
    while position < bytes.len() {
        let offset = bytes[position..].iter().position(|&byte| byte == b'\n')?;
        let line_end = position + offset + 1;
        if text[position..line_end]
            .trim_end_matches(['\r', '\n'])
            .is_empty()
        {
            return Some(line_end);
        }
        position = line_end;
    }
    None
}

/// `Ad <a@b.c>` / `<a@b.c>` / `a@b.c` biçimlerinden çıplak adres.
fn extract_address(value: &str) -> String {
    if let Some(open) = value.rfind('<')
        && let Some(close) = value[open..].find('>')
    {
        let address = value[open + 1..open + close].trim();
        if address.contains('@') {
            return address.to_owned();
        }
    }
    let trimmed = value.trim();
    if trimmed.contains('@') {
        return trimmed.split_whitespace().next().unwrap_or("").to_owned();
    }
    String::new()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// Basit mesaj: From/Subject/body ayrımı, adres indirme, uid → id.
    #[test]
    fn parses_plain_message_with_display_name() {
        let raw = b"From: Ada Lovelace <ada@example.org>\r\nSubject: Merhaba\r\n\r\nGovde birinci satir\r\nikinci satir\r\n";
        let incoming = parse_message(raw, 42).unwrap().expect("mesaj çözülmeli");
        assert_eq!(incoming.channel, "email");
        assert_eq!(incoming.chat_id, "ada@example.org");
        assert_eq!(incoming.user_id, "ada@example.org");
        assert_eq!(
            incoming.text,
            "Merhaba\n\nGovde birinci satir\r\nikinci satir"
        );
        assert_eq!(incoming.id.as_deref(), Some("42"));
    }

    /// Katlanmış (unfold edilen) çok satırlı Subject tek değer olur.
    #[test]
    fn unfolds_folded_subject_header() {
        let raw = b"From: bob@ex.org\r\nSubject: uzun konu\n devami burada\n\nGovde\r\n";
        let incoming = parse_message(raw, 7).unwrap().unwrap();
        assert!(
            incoming
                .text
                .starts_with("uzun konu devami burada\n\nGovde")
        );
    }

    /// From yoksa (bounce/system) sessizce None.
    #[test]
    fn skips_messages_without_from() {
        let raw = b"Subject: bildirim\r\n\r\nFrom'suz govde\r\n";
        assert!(parse_message(raw, 9).unwrap().is_none());
    }

    /// Çıplak adresli From ve konu boşsa metin = gövde.
    #[test]
    fn bare_address_and_empty_subject() {
        let raw = b"From: carol@ex.org\r\n\r\nduz metin\r\n";
        let incoming = parse_message(raw, 11).unwrap().unwrap();
        assert_eq!(incoming.chat_id, "carol@ex.org");
        assert_eq!(incoming.text, "duz metin");
    }
}
