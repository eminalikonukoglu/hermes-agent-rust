//! `base-hermes/utils/urls.py` Rust portu.
//!
//! Soezlesme: kayitli vakalar (`cases.jsonl`) — Python `urllib.parse.urlsplit`
//! davranisi elle taklit edilir (harici crate normalization'i soezlesmeyi bozar).
//! Gozelemsel dogrulama: CPython 3.14 probe (bkz. progress.md notlari).
//! Birim testler `tests/port_tests.rs` altindadir (gate boyut sayaci `src/`yi sayar).

#![forbid(unsafe_code)]

use serde_json::{Value, json};

/// `urlsplit` esdegeri: scheme/netloc/path uclusu (query/fragment bu birimin
/// soezlesmesinde kullanilmiyor; path yalniz '?'/'#' oncesi).
struct Split {
    scheme: String,
    netloc: String,
    path: String,
}

/// Python `urlsplit` sema kurali: `i > 0`, ilk karakter ASCII harf ve
/// `url[..i]`nin butun karakterleri `[A-Za-z0-9+.-]`; degilse sema yok.
fn split_scheme(raw: &str) -> (String, &str) {
    if let Some(i) = raw.find(':') {
        let head = &raw[..i];
        let valid = raw.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
            && head
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
        if i > 0 && valid {
            return (head.to_ascii_lowercase(), &raw[i + 1..]);
        }
    }
    (String::new(), raw)
}

/// `_parse_base_url`: seritle, bossa bos split; `"://"` icermiyorsa basina
/// `//` eklenir (bare host bicimi). Ayrica Python `urlsplit`'in guvenlik
/// temizligi (bpo-43882): URL icindeki `\t`, `\r`, `\n` byte'lari cikarilir.
fn parse_base_url(base_url: &str) -> Split {
    let raw = base_url.trim();
    let cleaned = raw.replace(['\t', '\r', '\n'], "");
    if raw.is_empty() {
        return Split {
            scheme: String::new(),
            netloc: String::new(),
            path: String::new(),
        };
    }
    let with_prefix = if cleaned.contains("://") {
        cleaned
    } else {
        format!("//{cleaned}")
    };
    urlsplit(&with_prefix)
}

/// `urlsplit`: ham metinle calisir (`parse_base_url` oneki eklemis olur).
fn urlsplit(raw: &str) -> Split {
    let (scheme, rest) = split_scheme(raw);
    let (netloc, after) = match rest.strip_prefix("//") {
        Some(r) => {
            let end = r.find(['/', '?', '#']).unwrap_or(r.len());
            (&r[..end], &r[end..])
        }
        None => ("", rest),
    };
    let path_end = after.find(['?', '#']).unwrap_or(after.len());
    Split {
        scheme,
        netloc: netloc.to_owned(),
        path: after[..path_end].to_owned(),
    }
}

/// `_hostinfo`: `rpartition('@')[2]`; `[` varsa koseli dal (port None OLAZ,
/// bos string dahi olsa), yoksa ilk `:` bolunur ve bos port `None`.
/// Donus: `(hostname_raw, port_raw: Option<String>)`.
fn hostinfo(netloc: &str) -> (String, Option<String>) {
    let hi = netloc.rsplit_once('@').map_or(netloc, |(_, host)| host);
    if let Some(b0) = hi.find('[') {
        let inside = &hi[b0 + 1..];
        let (host, after) = inside.split_once(']').unwrap_or((inside, ""));
        // `_, _, port = after.partition(':')` — bos da olsa Some doner.
        let port = after
            .split_once(':')
            .map_or(String::new(), |(_, p)| p.to_owned());
        (host.to_owned(), Some(port))
    } else {
        match hi.split_once(':') {
            Some((host, "")) => (host.to_owned(), None),
            Some((host, port)) => (host.to_owned(), Some(port.to_owned())),
            None => (hi.to_owned(), None),
        }
    }
}

/// Python `int(text, 10)` portu: unicode beyaz bosluklar ' ' olur, `Nd` haneler
/// ASCII'ye cevrilir; isaret + haneler arasinda tek `_`. Sozdizimi hatasi ->
/// `Err(())` (cast hatasi); sozdizimi gecerli ama i64'e sigmaz -> `Ok(None)`
/// (Python sinirsiz tam sayidir; port baglaminda bu "aralik disi"dir).
fn py_int_port(raw: &str) -> Result<Option<i64>, ()> {
    // (CPython _PyUnicode_TransformDecimalAndSpaceToDecimal esdegeri.)
    let normalized: String = raw
        .chars()
        .map(|ch| match ch {
            _ if ch.is_whitespace() => ' ',
            _ if ch.is_ascii() => ch,
            _ => unicode_decimal_value(ch).map_or(ch, |d| (b'0' + d) as char),
        })
        .collect();
    let text = normalized.trim();
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    if digits.is_empty() {
        return Err(());
    }
    // Alt cizgi kurallari: haneler arasinda tek `_`; bas/son veya bitisik yasak.
    let mut value: Option<i64> = Some(0);
    let mut prev_underscore = true;
    for ch in digits.chars() {
        match ch {
            '_' if prev_underscore => return Err(()),
            '_' => prev_underscore = true,
            c @ '0'..='9' => {
                value = value
                    .and_then(|v| v.checked_mul(10))
                    .and_then(|v| v.checked_add((c as u8 - b'0') as i64));
                prev_underscore = false;
            }
            _ => return Err(()),
        }
    }
    if prev_underscore {
        return Err(()); // sonda `_` yasak (basta zaten Err)
    }
    let Some(value) = value else {
        return Ok(None); // i64 tasmasi; sozdizimi gecerli (Python sinirsiz int)
    };
    Ok(Some(if negative { -value } else { value }))
}

/// Yaygin Unicode `Nd` hane bloklari: kod noktasi -> 0..9 (yoksa None).
fn unicode_decimal_value(ch: char) -> Option<u8> {
    const BLOCKS: [u32; 14] = [
        0x0030, 0x0660, 0x06F0, 0x07C0, 0x0966, 0x09E6, 0x0A66, 0x0AE6, 0x0B66, 0x0BE6, 0xFF10,
        0x1040, 0x17E0, 0x1810,
    ];
    let cp = ch as u32;
    BLOCKS
        .iter()
        .copied()
        .find(|b| cp.checked_sub(*b).is_some_and(|d| d <= 9))
        .map(|b| (cp - b) as u8)
}

/// `.port` getter: None -> None; sozdizimi hatasi -> cast ValueError; gecerli
/// sozdizimli ama aralik disi deger (i64 tasmasi dahil) -> aralik ValueError.
fn parse_port(port_raw: &Option<String>) -> Result<Option<u32>, String> {
    let Some(raw) = port_raw else {
        return Ok(None);
    };
    match py_int_port(raw) {
        Err(()) => Err(format!(
            "ValueError: Port could not be cast to integer value as '{raw}'"
        )),
        Ok(None) => Err("ValueError: Port out of range 0-65535".to_owned()),
        Ok(Some(value)) if (0..=65535).contains(&value) => Ok(Some(value as u32)),
        Ok(Some(_)) => Err("ValueError: Port out of range 0-65535".to_owned()),
    }
}

/// `_hostname_of`: `(parsed.hostname or "").lower().rstrip(".")`.
fn hostname_of(netloc: &str) -> String {
    let (raw, _) = hostinfo(netloc);
    raw.to_lowercase().trim_end_matches('.').to_owned()
}

fn default_port(scheme: &str) -> u32 {
    match scheme {
        "https" => 443,
        "http" => 80,
        _ => 0,
    }
}

/// `base_url_origin`'in sayisal cekirdegi: `(scheme, hostname, effective_port)`;
/// hostname bos veya parsed.port ValueError -> ("", "", 0) (urls.py try/except).
fn origin_parts(base_url: &str) -> (String, String, u32) {
    let split = parse_base_url(base_url);
    let hostname = hostname_of(&split.netloc);
    if hostname.is_empty() {
        return (String::new(), String::new(), 0);
    }
    let Ok(port) = parse_port(&hostinfo(&split.netloc).1) else {
        return (String::new(), String::new(), 0);
    };
    let effective = port.unwrap_or_else(|| default_port(&split.scheme));
    (split.scheme, hostname, effective)
}

/// Port of `base_url_hostname` (`utils/urls.py:16`).
pub fn base_url_hostname(base_url: String) -> Result<String, String> {
    Ok(hostname_of(&parse_base_url(&base_url).netloc))
}

/// Port of `base_url_path` (`utils/urls.py:26`).
pub fn base_url_path(base_url: String) -> Result<String, String> {
    Ok(parse_base_url(&base_url)
        .path
        .to_lowercase()
        .trim_end_matches('/')
        .to_owned())
}

/// Port of `base_url_origin` (`utils/urls.py:33`).
pub fn base_url_origin(base_url: String) -> Result<Value, String> {
    let (scheme, hostname, effective) = origin_parts(&base_url);
    Ok(json!({"$tuple": [scheme, hostname, effective]}))
}

/// Port of `same_base_url_origin` (`utils/urls.py:53`).
pub fn same_base_url_origin(a: String, b: String) -> Result<bool, String> {
    let origin_a = origin_parts(&a);
    let origin_b = origin_parts(&b);
    Ok(!origin_a.1.is_empty() && origin_a == origin_b)
}

/// Port of `base_url_host_matches` (`utils/urls.py:62`).
pub fn base_url_host_matches(base_url: String, domain: String) -> Result<bool, String> {
    let hostname = base_url_hostname(base_url)?;
    let domain = domain.to_lowercase();
    let domain = domain.trim().trim_end_matches('.');
    Ok(!hostname.is_empty()
        && !domain.is_empty()
        && (hostname == domain || hostname.ends_with(&format!(".{domain}"))))
}
