//! Basit HTML → düz metin sadeleştirme (tag-strip).
//!
//! Amaç **güvenlik filtresi değil, model-dostu önizlemedir**: HTML'i DOM'a
//! kurmadan, tek geçişte betik/stil bloklarını siler, blok düzeyi etiketleri
//! satır sonuyla değiştirir, kalan etiketleri atar ve temel HTML varlıklarını
//! çözer. Karmaşık sayfa düzeni (tablo, çerçeve) korunmaz — bu, `readability`
//! sınıfı bir çıkarım değil, docs/05 §10 "web_extract parity"nin basit
//! ilk sürümüdür.
//!
//! Saldırı yüzeyi notu: çıktı, modele giden tool sonucu içindir ve executor
//! katmanındaki redaction + karakter sınırından geçer; buradan HTML enjekte
//! edilemez (etiketler zaten atılır).

use std::borrow::Cow;

/// Betik/stil gibi tümüyle silinecek blok etiketleri (kapanışa kadar atılır,
/// büyük/küçük harf duyarsız).
const DROP_BLOCKS: [&str; 5] = ["script", "style", "noscript", "template", "svg"];

/// Satır sonu sayılan blok düzeyi etiketler (kapanışı da yeni satır üretir).
const BLOCK_TAGS: [&str; 12] = [
    "p", "div", "br", "li", "ul", "ol", "tr", "table", "h1", "h2", "h3", "section",
];

/// `<head>…</head>` arasını (head etiketi dahil) atar; başlık/meta gürültüsünü
/// metne taşımamak için.
#[must_use]
pub fn strip_head(html: &str) -> &str {
    let lower = html.to_ascii_lowercase();
    let Some(open) = lower.find("<head") else {
        return html;
    };
    // "<head" sonrası '>' ara — nitelikli açılış etiketi olabilir.
    let Some(gt) = lower[open..].find('>') else {
        return html;
    };
    let body_start = open + gt + 1;
    let Some(close) = lower[body_start..].find("</head>") else {
        return html;
    };
    &html[body_start + close + "</head>".len()..]
}

/// HTML'i düz metne indirger.
///
/// Adım sırası: head atma → betik/stil bloklarını silme → etiketleri işleme
/// (blok etiketler satır sonu) → varlık çözümü → boşluk sıkıştırma.
#[must_use]
pub fn html_to_text(html: &str) -> String {
    let body = strip_head(html);
    let without_blocks = drop_script_style_blocks(body);
    let with_breaks = mark_block_breaks(&without_blocks);
    let tags_removed = remove_tags(&with_breaks);
    let decoded = decode_entities(&tags_removed);
    collapse_whitespace(&decoded)
}

/// `<script>…</script>` ve `<style>…</style>` bloklarını (içerikleriyle
/// birlikte) siler; eşleşmeyen kapanışta mevcut metin korunur.
fn drop_script_style_blocks(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(rel) = find_drop_open(&lower[cursor..]) {
        let (tag, open_at, content_start) = rel;
        let close_marker = format!("</{tag}");
        let abs_open = cursor + open_at;
        let abs_content = cursor + content_start;
        let close_at = if let Some(rel_close) = lower[abs_content..].find(&close_marker) {
            // Kapanışın '>' karakterine kadar tüket.
            let after_tag = abs_content + rel_close;
            lower[after_tag..]
                .find('>')
                .map_or(after_tag, |gt| after_tag + gt + 1)
        } else {
            // Kapanış yok: kalan her şey atılır — betik gövdesi metne sızmaz.
            input.len()
        };
        out.push_str(&input[cursor..abs_open]);
        cursor = close_at.max(abs_content);
    }
    out.push_str(&input[cursor..]);
    out
}

/// Sonraki silinecek blok açılışını bulur; `(etiket, açılış başlangıcı,
/// içerik başlangıcı)` döndürür.
fn find_drop_open(lower: &str) -> Option<(&'static str, usize, usize)> {
    let mut best: Option<(&'static str, usize, usize)> = None;
    for tag in DROP_BLOCKS {
        let needle = format!("<{tag}");
        if let Some(at) = lower.find(&needle) {
            // "<script" ile "<scriptx" karışmasın: sonraki karakter sınırlayıcı olmalı.
            let after = lower[at + needle.len()..].chars().next();
            let is_boundary = after.is_none_or(|c| {
                c.is_whitespace() || c == '>' || c == '/' || c == '\t' || c == '\r' || c == '\n'
            });
            if is_boundary {
                let content_start = match lower[at..].find('>') {
                    Some(gt) => at + gt + 1,
                    None => continue,
                };
                if best.is_none_or(|(_, at0, _)| at < at0) {
                    best = Some((tag, at, content_start));
                }
            }
        }
    }
    best
}

/// Blok etiketlerinin açılış/kapanışlarının yerini `\n` işaretiyle değiştirir
/// (etiket gövdesi atılır).
fn mark_block_breaks(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        if bytes[cursor] == b'<' && is_block_opening(&lower[cursor..]) {
            out.push('\n');
            // Etiketi '>' karakterine kadar tüket; bozuk HTML'de en az bir
            // bayt ilerleyerek sonsuz döngüyü önle.
            let skip = lower[cursor..].find('>').map_or(1, |gt| gt + 1);
            cursor += skip;
            continue;
        }
        // UTF-8 güvenli kopya: baş bayttan karakter uzunluğu okunur.
        let ch_len = utf8_len(bytes[cursor]);
        out.push_str(&input[cursor..cursor + ch_len]);
        cursor += ch_len;
    }
    out
}

/// `lower_rest` bir blok etiketinin açılışı (`<tag…`) veya kapanışı
/// (`</tag…`) mı? (etiket adı sınırlayıcıyla bitmelidir: `<param>` ≠ `<pa>`).
fn is_block_opening(lower_rest: &str) -> bool {
    let name = if let Some(rest) = lower_rest.strip_prefix("</") {
        rest
    } else if let Some(rest) = lower_rest.strip_prefix('<') {
        rest
    } else {
        return false;
    };
    BLOCK_TAGS.iter().any(|tag| {
        name.starts_with(tag)
            && name[tag.len()..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_ascii_alphanumeric())
    })
}

/// Kalan tüm `<...>` etiketlerini siler; `<` karakteri etiket başlatmıyorsa
/// düz metin olarak kalır.
fn remove_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match (in_tag, ch) {
            (false, '<') => in_tag = true,
            (true, '>') => in_tag = false,
            (true, _) => {}
            (false, _) => out.push(ch),
        }
    }
    out
}

/// Temel HTML varlıklarını çözer: adlandırılmış set + onaltılık/onluk
/// sayısal varlıklar (her geçerli kod noktası). Bilinmeyen varlıklar olduğu
/// gibi kalır.
#[must_use]
pub fn decode_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < input.len() {
        if bytes[i] != b'&' {
            // UTF-8: tek karakter (ve baytları) kopyala.
            let ch_len = utf8_len(bytes[i]);
            out.push_str(&input[i..i + ch_len]);
            i += ch_len;
            continue;
        }
        match decode_one_entity(&input[i..]) {
            Some((replacement, consumed)) => {
                out.push_str(&replacement);
                i += consumed;
            }
            None => {
                out.push('&');
                i += 1;
            }
        }
    }
    out
}

/// `&…;` biçimindeki tek varlığı çözer; `(metin, tüketilen bayt)` döner.
/// Adlandırılmışlar sabit ödünç, sayısal olanlar hesaplanmış sahiplikli
/// (`Cow::Owned`) döner.
fn decode_one_entity(input: &str) -> Option<(Cow<'static, str>, usize)> {
    let semi = input.find(';')?;
    if !(2..=10).contains(&semi) {
        return None;
    }
    let body = &input[1..semi];
    let named = match body {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" => "\u{00a0}",
        "mdash" => "—",
        "ndash" => "–",
        "hellip" => "…",
        "rsquo" => "’",
        "lsquo" => "‘",
        "ldquo" => "“",
        "rdquo" => "”",
        _ => {
            // Sayısal varlık: boşluk sınıfıysa boş diziyle çözülür
            // (sıkıştırma zaten birleştirir), aksi hâlde karakter olarak.
            match decode_numeric_entity(body, semi + 1) {
                Some((Some(ch), consumed)) => {
                    return Some((Cow::Owned(ch.to_string()), consumed));
                }
                Some((None, consumed)) => return Some((Cow::Borrowed(""), consumed)),
                None => return None,
            }
        }
    };
    Some((Cow::Borrowed(named), semi + 1))
}

/// `#NNN` veya `#xHH` sayısal varlık gövdesini çözer; geçerliyse
/// `Some(char)` (boşluk sınıfı için `None`), geçersizse `None` döner.
fn decode_numeric_entity(body: &str, consumed: usize) -> Option<(Option<char>, usize)> {
    let (radix, digits) = match body.strip_prefix("#x").or_else(|| body.strip_prefix("#X")) {
        Some(hex) => (16u32, hex),
        // "#..." onluk biçim; '#' yoksa varlık değildir.
        None => (10u32, body.strip_prefix('#')?),
    };
    if digits.is_empty() || digits.len() > 6 || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let code = u32::from_str_radix(digits, radix).ok()?;
    // Kontrol karakterleri ve vekil aralığı harf harfine çevrilmez.
    let ch = if code == 0 || code > 0x10_FFFF || (0xD800..0xE000).contains(&code) {
        '\u{fffd}'
    } else {
        char::from_u32(code)?
    };
    // Boşluk sınıfı karakterler metne taşınmaz (sıkıştırma birleştirir).
    if ch.is_whitespace() {
        return Some((None, consumed));
    }
    Some((Some(ch), consumed))
}

/// UTF-8 baş baytından karakter uzunluğu.
fn utf8_len(first: u8) -> usize {
    match first {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF7 => 4,
        _ => 1, // bozuk bayt: tek karakter ilerle
    }
}

/// Art arda boşluk/satır sonlarını en fazla bir satır sonuna ve tek boşluğa
/// indirger; satır başı/sonu boşlukları atar.
fn collapse_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut pending_break = false;
    let mut pending_space = false;
    for ch in input.chars() {
        if ch == '\n' {
            pending_break = true;
            pending_space = false;
            continue;
        }
        if ch.is_whitespace() {
            if !pending_break {
                pending_space = true;
            }
            continue;
        }
        if pending_break {
            // Başta satır sonu üretilmez (lider/trailer boş satır olmasın).
            if !out.is_empty() {
                out.push('\n');
            }
        } else if pending_space && !out.is_empty() {
            out.push(' ');
        }
        pending_break = false;
        pending_space = false;
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn strips_tags_and_scripts() {
        let html = r#"<html><head><title>t</title></head><body>
            <script>evil()</script>
            <style>.x{}</style>
            <h1>Başlık</h1>
            <p>Merhaba <b>dünya</b> &amp; gezegen.</p>
        </body></html>"#;
        let text = html_to_text(html);
        assert!(text.contains("Başlık"));
        assert!(text.contains("Merhaba dünya & gezegen."));
        assert!(!text.contains("evil"));
        assert!(!text.contains(".x{}"));
        assert!(!text.contains("title"));
        assert!(!text.contains('<'));
    }

    #[test]
    fn unscripted_script_boundary_is_kept() {
        // "<scripty" bir betik bloğu başlatmaz: içerik atılmaz, düz metin
        // olarak kalır (etiket kendisi tag-strip ile sökülür).
        let text = html_to_text("<p>a</p><scripty>alert(1)</scripty>");
        assert!(text.contains("alert(1)"), "{text}");
        assert!(!text.contains('<'), "{text}");
    }

    #[test]
    fn decodes_named_and_numeric_entities() {
        assert_eq!(
            decode_entities("a&amp;b &lt;c&gt; &quot;q&quot; &apos;"),
            "a&b <c> \"q\" '"
        );
        assert_eq!(decode_entities("&#72;i"), "Hi");
        assert_eq!(decode_entities("&#x41;&#x42;"), "AB");
        assert_eq!(decode_entities("bozuk &xyz; kalır"), "bozuk &xyz; kalır");
        assert_eq!(decode_entities("a&nbsp;b"), "a\u{00a0}b");
    }

    #[test]
    fn numeric_entity_whitespace_collapses() {
        // &#9; (tab) whitespace sayılır; sıkıştırma birleştirir.
        assert_eq!(decode_entities("a&#9;b"), "ab");
    }

    #[test]
    fn utf8_survives_decoding() {
        let text = html_to_text("<p>ğüşöçı İ</p>");
        assert!(text.contains("ğüşöçı İ"));
    }

    #[test]
    fn strip_head_removes_metadata() {
        let out = strip_head("<html><head><meta x=1></head><body>ok</body></html>");
        assert_eq!(out, "<body>ok</body></html>");
        // head yoksa metin aynen döner.
        assert_eq!(strip_head("<p>head yok</p>"), "<p>head yok</p>");
    }

    #[test]
    fn block_tags_force_new_lines() {
        let text = html_to_text("<div>bir</div><div>iki</div><ul><li>a</li><li>b</li></ul>");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines, vec!["bir", "iki", "a", "b"]);
    }
}
