//! The Rust port of `utils/env.py` (safe subset).
//!
//! Soezlesme kaynagi: kayitli vakalar (`cases.jsonl`, 600 vaka). Python
//! semantigi elle taklit edilir: `str.isspace()` kirpilmasi, `str.lower()`,
//! `ipaddress.ip_address` yapi dogrulamasi (CPython 3.14 `ipaddress.py`
//! algoritmasi: maxsplit=9 bolme, 45-karakter siniri, tek `'::'` bos parcasi,
//! v4 kuyrugun iki hexeteye donusumu) ve `\d`'nin Nd (Unicode ondalik hane)
//! kategorisi olmasi. Harici crate YOK — desenler yeterince basitken std ile
//! birebir kontrol daha guvenlidir.

#![forbid(unsafe_code)]

use std::sync::LazyLock;

use serde_json::{Number, Value};

/// Python `str.isspace()` dogru kumesi: Unicode White_Space arti U+001C..001F
/// (Rust `char::is_whitespace` White_Space'i kapsar; dort ayirici fazladir).
fn py_space(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '\u{1C}'..='\u{1F}')
}

/// `text.strip()`.
fn py_strip(text: &str) -> &str {
    text.trim_matches(py_space)
}

const TRUTHY_STRINGS: [&str; 4] = ["1", "true", "yes", "on"];

/// `value.strip().lower() in TRUTHY_STRINGS`.
fn py_truthy_str(text: &str) -> bool {
    TRUTHY_STRINGS.contains(&py_strip(text).to_lowercase().as_str())
}

/// Sayi dogrulugu: `bool(int)` sifir disinda `True`; `bool(float)` 0.0/-0.0
/// disinda `True` (NaN dahil — codec'te NaN bir `$num` marker'idir).
fn number_truthy(number: &Number) -> bool {
    if let Some(i) = number.as_i64() {
        return i != 0;
    }
    if let Some(u) = number.as_u64() {
        return u != 0;
    }
    number.as_f64().is_none_or(|f| f != 0.0)
}

/// Nesne dogrulugu: codec marker'lari turlarini tasir; `bool(dict/tuple/set/
/// bytes)` bosluguna, `Path`/ornek/`$cycle` her zaman `True`'dur.
fn object_truthy(map: &serde_json::Map<String, Value>) -> bool {
    if let Some(mark) = map.get("$num") {
        return mark.as_str() != Some("-0"); // NaN / ±Infinity → True
    }
    if let Some(mark) = map.get("$int") {
        return mark.as_str().is_none_or(|digits| digits != "0");
    }
    if map.contains_key("$utf16") || map.contains_key("$codepoints") {
        // Surrogatli str: kirpilse de truthy kumeye esit olamaz.
        return false;
    }
    for marker in ["$tuple", "$set", "$bytes", "$dict"] {
        if let Some(items) = map.get(marker).and_then(Value::as_array) {
            return !items.is_empty();
        }
    }
    if map.contains_key("$path") || map.contains_key("$object") || map.contains_key("$cycle") {
        return true;
    }
    !map.is_empty() // duz dict
}

/// Port of `is_truthy_value` (`utils/env.py:18`).
///
/// `default` defaults to `False` in the source.
pub fn is_truthy_value(value: Value, default: bool) -> Result<bool, String> {
    Ok(match value {
        Value::Null => default,
        Value::String(text) => py_truthy_str(&text),
        Value::Bool(bit) => bit,
        Value::Number(number) => number_truthy(&number),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => object_truthy(&map),
    })
}

/// Port of `normalize_proxy_url` (`utils/env.py:27`).
pub fn normalize_proxy_url(proxy_url: Option<String>) -> Result<Option<String>, String> {
    // `str(proxy_url or "").strip()`: None ile bos string ayni yolu izler.
    let candidate = py_strip(proxy_url.as_deref().unwrap_or(""));
    if candidate.to_lowercase().starts_with("socks://") {
        // Python dilimi KOD POINT indekslidir: "soc\u{212A}s://" onekinde
        // U+212A iki bayttir; byte dilimi yanlis kuyruk verirdi.
        let tail: String = candidate.chars().skip("socks://".chars().count()).collect();
        return Ok(Some(format!("socks5://{tail}")));
    }
    Ok(if candidate.is_empty() {
        None
    } else {
        Some(candidate.to_owned())
    })
}

/// `re.split(r"[\s,]+", text)` + `if part` suzgununun esdegeri: ayirici
/// kosulari tek kez keser, bos parca uretmez.
fn split_ws_comma(text: &str) -> Vec<&str> {
    let mut entries = Vec::new();
    let mut start: Option<usize> = None;
    for (index, ch) in text.char_indices() {
        if py_space(ch) || ch == ',' {
            if let Some(begin) = start.take() {
                entries.push(&text[begin..index]);
            }
        } else if start.is_none() {
            start = Some(index);
        }
    }
    if let Some(begin) = start {
        entries.push(&text[begin..]);
    }
    entries
}

/// Regex karakter kumesi `[0-9A-Fa-f:.]`.
fn is_ip_charset_byte(byte: u8) -> bool {
    byte.is_ascii_hexdigit() || matches!(byte, b':' | b'.')
}

/// `re.fullmatch(r"\[([0-9A-Fa-f:.]+)\](?:[/:].*)?", candidate)` — 1. grup:
/// `[`...`]` ici bos olmayan IP kumesi, ardindan `/` ya da `:` ile baslayan
/// (bos olabilen) kuyruk.
fn bracket_group(candidate: &str) -> Option<&str> {
    let rest = candidate.strip_prefix('[')?;
    let end = rest.find(']')?;
    let inner = &rest[..end];
    if inner.is_empty() || !inner.bytes().all(is_ip_charset_byte) {
        return None;
    }
    let after = &rest[end + 1..];
    (after.is_empty() || after.starts_with('/') || after.starts_with(':')).then_some(inner)
}

/// `re.fullmatch(r"([0-9A-Fa-f:.]+)/\d+", candidate)` — 1. grup. Kume `/`
/// icermedigi icin grup ilk `/`'e kadardir; sonrasi tamamen Nd haneler
/// olmalidir (Python `\d` = Nd kategorisi).
fn cidr_group(candidate: &str) -> Option<&str> {
    let slash = candidate.find('/')?;
    let inner = &candidate[..slash];
    if inner.is_empty() || !inner.bytes().all(is_ip_charset_byte) {
        return None;
    }
    let digits = &candidate[slash + 1..];
    (!digits.is_empty() && digits.chars().all(is_py_digit)).then_some(inner)
}

/// Unicode Nd (`\d`) blok baslangiclari: her blok tam 10 kod noktasidir
/// (0-9 hane bloklari); degerler CPython 3.14 `unicodedata` probe'undan.
static ND_STARTS: LazyLock<Vec<u32>> = LazyLock::new(|| {
    "0030 0660 06F0 07C0 0966 09E6 0A66 0AE6 0B66 0BE6 0C66 0CE6 0D66 0DE6 0E50 0ED0 0F20 1040 1090 17E0 1810 1946 19D0 1A80 1A90 1B50 1BB0 1C40 1C50 A620 A8D0 A900 A9D0 A9F0 AA50 ABF0 FF10 104A0 10D30 10D40 11066 110F0 11136 111D0 112F0 11450 114D0 11650 116C0 116D0 11730 118E0 11950 11BF0 11C50 11D50 11DA0 11F50 16130 16A60 16AC0 16B50 16D70 1CCF0 1D7CE 1E140 1E2F0 1E4F0 1E5F1 1E950 1FBF0"
        .split_whitespace()
        .filter_map(|hex| u32::from_str_radix(hex, 16).ok())
        .collect()
});

fn is_py_digit(ch: char) -> bool {
    let cp = ch as u32;
    ND_STARTS
        .iter()
        .any(|start| (*start..start + 10).contains(&cp))
}

/// `_bare_ipv6_literal`: aday `[...]` parantez ya da CIDR bicimlerinden gelen
/// IP kumesinin surumu 6 ise metnin kendisi (port/CIDR atilir), degilse None.
fn bare_ipv6_literal(entry: &str) -> Option<String> {
    let candidate = py_strip(entry);
    let inner = bracket_group(candidate).or_else(|| cidr_group(candidate))?;
    match ip_address_version(inner) {
        Some(6) => Some(inner.to_owned()),
        _ => None,
    }
}

/// `IPv4Address._parse_octet` dogrulamasi: bos oktet, >3 karakter, ASCII
/// disi, bastaki sifir (`0`'in kendisi haric) ve >255 hepsi reddedilir.
fn ipv4_octets(text: &str) -> Option<[u8; 4]> {
    let parts: Vec<&str> = text.split('.').collect();
    if parts.len() != 4 {
        return None;
    }
    let mut octets = [0u8; 4];
    for (slot, part) in octets.iter_mut().zip(parts.iter().copied()) {
        if part.is_empty() || part.len() > 3 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        if part != "0" && part.starts_with('0') {
            return None;
        }
        let value: u32 = part.parse().ok()?;
        if value > 255 {
            return None;
        }
        *slot = value as u8;
    }
    Some(octets)
}

/// `IPv6Address._ip_int_from_string` yapi dogrulamasi: 45 karakterden uzun
/// reddedilir; son parca IPv4 kuyrugu olabilir (iki hexeteye donusur); ic
/// parcalarda en fazla bir bos parca (`'::'`) durabilir; endpoint bosluklari
/// `'::'`in uclerinden sayilir; hexetler en fazla 4 hex hanedir.
fn ipv6_valid(text: &str) -> bool {
    if text.chars().count() > 45 {
        return false;
    }
    let mut parts: Vec<&str> = text.splitn(10, ':').collect(); // split(':', maxsplit=9)
    if parts.len() < 3 {
        return false;
    }
    if parts.last().is_some_and(|last| last.contains('.')) {
        let last = parts.pop().unwrap_or_default();
        if ipv4_octets(last).is_none() {
            return false;
        }
        parts.push("0");
        parts.push("0");
    }
    if parts.len() > 9 {
        return false;
    }
    let mut empties = parts
        .iter()
        .enumerate()
        .skip(1)
        .take(parts.len() - 2)
        .filter(|(_, part)| part.is_empty());
    let skip = empties.next().map(|(index, _)| index);
    if empties.next().is_some() {
        return false;
    }
    let (parts_hi, parts_lo) = match skip {
        Some(skip_index) => {
            let mut hi = skip_index;
            let mut lo = parts.len() - skip_index - 1;
            if parts[0].is_empty() {
                hi -= 1;
                if hi != 0 {
                    return false;
                }
            }
            if parts.last().is_some_and(|last| last.is_empty()) {
                lo -= 1;
                if lo != 0 {
                    return false;
                }
            }
            if hi + lo >= 8 {
                return false; // '::' en az bir sifir grubu atlamali
            }
            (hi, lo)
        }
        None => {
            if parts.len() != 8
                || parts[0].is_empty()
                || parts.last().is_some_and(|last| last.is_empty())
            {
                return false;
            }
            (parts.len(), 0)
        }
    };
    let hextet_ok = |hextet: &&str| {
        !hextet.is_empty()
            && hextet.chars().count() <= 4
            && hextet.bytes().all(|b| b.is_ascii_hexdigit())
    };
    parts[..parts_hi].iter().all(hextet_ok) && parts[parts.len() - parts_lo..].iter().all(hextet_ok)
}

/// `ipaddress.ip_address(group)`: once IPv4, sonra IPv6 denenir; ikisi de
/// basarisizsa ValueError. Donus yalniz surum karari — grup metni VERBATIM
/// dondurulur (`::01` → `"::01"` kalir).
fn ip_address_version(text: &str) -> Option<u8> {
    if ipv4_octets(text).is_some() {
        return Some(4);
    }
    ipv6_valid(text).then_some(6)
}

/// Port of `sanitize_no_proxy_entries` (`utils/env.py:61`) — ozel
/// `_bare_ipv6_literal` yardimcisiyla.
pub fn sanitize_no_proxy_entries(no_proxy_value: Option<String>) -> Result<String, String> {
    // `raw = str(no_proxy_value or "")`: None ile bos string ayni; donus
    // hicbir sey yazilmadiysa byte-stabil raw'in kendisidir.
    let raw = no_proxy_value.unwrap_or_default();
    let entries: Vec<&str> = split_ws_comma(py_strip(&raw));
    if entries.is_empty() || entries.contains(&"*") {
        return Ok(raw);
    }
    let mut rewritten: Vec<String> = Vec::new();
    for entry in &entries {
        match bare_ipv6_literal(entry) {
            None => rewritten.push((*entry).to_owned()),
            Some(bare) if !rewritten.contains(&bare) => rewritten.push(bare),
            Some(_) => {}
        }
    }
    let unchanged = rewritten.len() == entries.len()
        && rewritten
            .iter()
            .zip(entries.iter())
            .all(|(kept, entry)| kept == *entry);
    if unchanged {
        return Ok(raw);
    }
    Ok(rewritten.join(","))
}
