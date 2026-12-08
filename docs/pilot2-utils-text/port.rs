//! The Rust port of `utils/text.py`: characters that must not reach a terminal
//! or a model — ANSI escapes, bare control characters, Unicode TAG chars and
//! bidi controls.
//!
//! Soezlesme kaynagi: kayitli vakalar (`cases.jsonl`). Python `re` semantigi
//! (leftmost-first alternation + lazy quantifiers) bu desenlerde `regex`
//! crate'i ile birebir; fark dersi `diff`/`gate` vakalarinda yakalanir.

#![forbid(unsafe_code)]

use std::sync::LazyLock;

use regex::{Captures, Regex};
use serde_json::{Map, Value};

/// Full ECMA-48: CSI, OSC (BEL/ST), DCS/SOS/PM/APC, nF, Fp/Fe/Fs, 8-bit C1.
static ANSI_ESCAPE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"\x1B(?:",
        r"\[[\x30-\x3F]*[\x20-\x2F]*[\x40-\x7E]",
        r"|\][\s\S]*?(?:\x07|\x1B\\)",
        r"|[PX^_][\s\S]*?(?:\x1B\\)",
        r"|[\x20-\x2F]+[\x30-\x7E]",
        r"|[\x30-\x7E]",
        r")",
        r"|\x9B[\x30-\x3F]*[\x20-\x2F]*[\x40-\x7E]",
        r"|\x9D[\s\S]*?(?:\x07|\x9C)",
        r"|[\x80-\x9F]",
    ))
    .unwrap()
});

/// Fast-path checks: skip the full regex when no candidate bytes are present.
static HAS_ESCAPE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\x1B\x80-\x9F]").unwrap());
static HAS_CONTROL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\x00-\x08\x0B-\x1F\x7F-\x9F]").unwrap());
static HAS_UNICODE_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\x{E0000}-\x{E007F}]").unwrap());

/// C0 controls (minus tab/newline/CR) plus DEL: dangerous echoed to a terminal.
static CONTROL_CHARS_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\x00-\x08\x0B\x0C\x0E-\x1F\x7F]").unwrap());

/// Valid emoji tag sequence (kept) | any other tag char (stripped).
static UNICODE_TAG_SUB_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(\x{1F3F4}[\x{E0020}-\x{E007E}]+\x{E007F})|[\x{E0000}-\x{E007F}]").unwrap()
});

/// Bidi embedding/override (U+202A-202E) and isolate (U+2066-2069); ZWJ/ZWNJ kept.
static BIDI_CONTROL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\x{202A}-\x{202E}\x{2066}-\x{2069}]").unwrap());

/// Port of `strip_ansi` (`utils/text.py:46`).
pub fn strip_ansi(text: String) -> Result<String, String> {
    Ok(strip_ansi_text(&text))
}

/// Port of `sanitize_display_text` (`utils/text.py:53`).
pub fn sanitize_display_text(text: String) -> Result<String, String> {
    if text.is_empty() || !HAS_CONTROL_RE.is_match(&text) {
        return Ok(text);
    }
    let mut text = strip_ansi_text(&text);
    if text.contains('\r') {
        text = text.replace("\r\n", "\n").replace('\r', "\n");
    }
    Ok(CONTROL_CHARS_RE.replace_all(&text, "").into_owned())
}

/// Port of `strip_unicode_tags` (`utils/text.py:74`).
pub fn strip_unicode_tags(text: String) -> Result<String, String> {
    Ok(strip_unicode_tags_text(&text))
}

/// Port of `strip_tool_metadata_text` (`utils/text.py:92`).
pub fn strip_tool_metadata_text(text: String) -> Result<String, String> {
    let text = strip_unicode_tags_text(&text);
    if text.is_empty() || !BIDI_CONTROL_RE.is_match(&text) {
        return Ok(text);
    }
    Ok(BIDI_CONTROL_RE.replace_all(&text, "").into_owned())
}

/// Port of `strip_unicode_tags_deep` (`utils/text.py:100`).
pub fn strip_unicode_tags_deep(value: Value) -> Result<Value, String> {
    Ok(deep(&value))
}

fn deep(value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(strip_unicode_tags_text(text)),
        Value::Object(map) => map
            .iter()
            .map(|(key, item)| (strip_unicode_tags_text(key), deep(item)))
            .collect::<Map<_, _>>()
            .into(),
        Value::Array(items) => items.iter().map(deep).collect::<Vec<_>>().into(),
        other => other.clone(),
    }
}

fn strip_ansi_text(text: &str) -> String {
    if text.is_empty() || !HAS_ESCAPE_RE.is_match(text) {
        text.to_owned()
    } else {
        ANSI_ESCAPE_RE.replace_all(text, "").into_owned()
    }
}

fn strip_unicode_tags_text(text: &str) -> String {
    if text.is_empty() || !HAS_UNICODE_TAG_RE.is_match(text) {
        text.to_owned()
    } else {
        UNICODE_TAG_SUB_RE
            .replace_all(text, |caps: &Captures| {
                caps.get(1)
                    .map_or(String::new(), |group| group.as_str().to_owned())
            })
            .into_owned()
    }
}
