//! `src/port.rs` birim testleri (gate baseline'ini guclendirir; tam soezlesme
//! dogrulamasi `rust-anything diff`/`gate` ile 970 kayitli + held-out vakalar).

use serde_json::{Value, json};
use utils_rs::port::{
    sanitize_display_text, strip_ansi, strip_tool_metadata_text, strip_unicode_tags,
    strip_unicode_tags_deep,
};

#[test]
fn ansi_sequences_removed() {
    assert_eq!(strip_ansi("\u{1B}[31mred\u{1B}[0m".into()).unwrap(), "red");
    assert_eq!(strip_ansi("\u{1B}]0;title\u{7}".into()).unwrap(), "");
    assert_eq!(strip_ansi("\u{1B}]0;no-term".into()).unwrap(), "0;no-term");
    assert_eq!(strip_ansi("plain".into()).unwrap(), "plain");
    assert_eq!(strip_ansi("\u{9B}31m".into()).unwrap(), "");
    assert_eq!(strip_ansi("\u{9B}31mx".into()).unwrap(), "x");
}

#[test]
fn display_text_neutralizes_controls() {
    assert_eq!(
        sanitize_display_text("line1\r\nline2\rline3".into()).unwrap(),
        "line1\nline2\nline3"
    );
    assert_eq!(
        sanitize_display_text("a\u{0}b\u{7}c".into()).unwrap(),
        "abc"
    );
    assert_eq!(
        sanitize_display_text("tab\tkept".into()).unwrap(),
        "tab\tkept"
    );
}

#[test]
fn unicode_tag_smuggling_stripped_flags_kept() {
    let smuggle = "\u{E0069}\u{E0067}".to_owned();
    assert_eq!(strip_unicode_tags(smuggle).unwrap(), "");
    let flag = "\u{1F3F4}\u{E0067}\u{E0062}\u{E007F}".to_owned();
    assert_eq!(strip_unicode_tags(flag.clone()).unwrap(), flag);
    assert_eq!(strip_unicode_tags("plain".into()).unwrap(), "plain");
}

#[test]
fn tool_metadata_strips_bidi_keeps_zwj() {
    assert_eq!(
        strip_tool_metadata_text("\u{202A}evil\u{202C}".into()).unwrap(),
        "evil"
    );
    assert_eq!(
        strip_tool_metadata_text("zwj \u{200D} stays".into()).unwrap(),
        "zwj \u{200D} stays"
    );
    assert_eq!(
        strip_tool_metadata_text("\u{2066}iso\u{2069}".into()).unwrap(),
        "iso"
    );
}

#[test]
fn deep_walks_nested_containers() {
    let input = json!({"a": ["x\u{E0000}", {"b": ["y\u{E0001}"]}], "n": 42});
    let output = strip_unicode_tags_deep(input).unwrap();
    assert_eq!(output, json!({"a": ["x", {"b": ["y"]}], "n": 42}));
    assert_eq!(strip_unicode_tags_deep(Value::Null).unwrap(), Value::Null);
    assert_eq!(
        strip_unicode_tags_deep(json!([["deep\u{E007F}"]])).unwrap(),
        json!([["deep"]])
    );
}
