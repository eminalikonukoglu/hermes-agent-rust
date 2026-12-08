//! `src/port.rs` birim testleri (gate baseline'ini guclendirir; tam soezlesme
//! dogrulamasi `rust-anything diff`/`gate` ile 600 kayitli + held-out vakalar).

use serde_json::{Value, json};
use utils_rs::port::{is_truthy_value, normalize_proxy_url, sanitize_no_proxy_entries};

#[test]
fn truthy_rules() {
    assert!(is_truthy_value(json!("1"), false).unwrap());
    assert!(is_truthy_value(json!("  TRUE "), false).unwrap());
    assert!(is_truthy_value(json!("\tYes\n"), false).unwrap());
    assert!(!is_truthy_value(json!("off"), false).unwrap());
    assert!(!is_truthy_value(json!("  "), false).unwrap());
    assert!(is_truthy_value(json!(1), false).unwrap());
    assert!(!is_truthy_value(json!(0), false).unwrap());
    assert!(!is_truthy_value(json!(0.0), false).unwrap());
    assert!(is_truthy_value(json!([0]), false).unwrap());
    assert!(!is_truthy_value(json!({}), false).unwrap());
    assert!(is_truthy_value(Value::Null, true).unwrap());
    assert!(!is_truthy_value(Value::Null, false).unwrap());
}

#[test]
fn truthy_marker_values() {
    // NaN truthy'dir; -0.0 degildir; buyuk tamsayilar sifir disinda truthy.
    assert!(is_truthy_value(json!({"$num": "NaN"}), false).unwrap());
    assert!(!is_truthy_value(json!({"$num": "-0"}), false).unwrap());
    assert!(is_truthy_value(json!({"$int": "99999999999999999999999"}), false).unwrap());
    assert!(!is_truthy_value(json!({"$int": "0"}), false).unwrap());
    assert!(!is_truthy_value(json!({"$utf16": [0xD800]}), false).unwrap());
    assert!(is_truthy_value(json!({"$tuple": ["x"]}), false).unwrap());
    assert!(!is_truthy_value(json!({"$tuple": []}), false).unwrap());
}

#[test]
fn proxy_url_socks_alias_normalized() {
    assert_eq!(
        normalize_proxy_url(Some("socks://h:1".into())).unwrap(),
        Some("socks5://h:1".into())
    );
    assert_eq!(
        normalize_proxy_url(Some("SOCKS://h:1".into())).unwrap(),
        Some("socks5://h:1".into())
    );
    assert_eq!(
        normalize_proxy_url(Some(" socks://x ".into())).unwrap(),
        Some("socks5://x".into())
    );
    assert_eq!(
        normalize_proxy_url(Some("socks5://h:1".into())).unwrap(),
        Some("socks5://h:1".into())
    );
    assert_eq!(normalize_proxy_url(None).unwrap(), None);
    assert_eq!(normalize_proxy_url(Some("  ".into())).unwrap(), None);
    assert_eq!(
        normalize_proxy_url(Some("http://p:8080".into())).unwrap(),
        Some("http://p:8080".into())
    );
}

#[test]
fn no_proxy_bracketed_ipv6_becomes_bare() {
    assert_eq!(
        sanitize_no_proxy_entries(Some("[::1]:8080, example.com".into())).unwrap(),
        "::1,example.com"
    );
    assert_eq!(
        sanitize_no_proxy_entries(Some("[2001:db8::1]/64".into())).unwrap(),
        "2001:db8::1"
    );
    // Parantez ici metin VERBATIM korunur (::01 normalize edilmez).
    assert_eq!(
        sanitize_no_proxy_entries(Some("[::01]".into())).unwrap(),
        "::01"
    );
    // IPv4 ve IPv4 CIDR dokunulmaz; bos/capraz/karakter durumlar byte-stabil.
    assert_eq!(
        sanitize_no_proxy_entries(Some("192.168.1.0/24".into())).unwrap(),
        "192.168.1.0/24"
    );
    assert_eq!(
        sanitize_no_proxy_entries(Some("[zzz::1]".into())).unwrap(),
        "[zzz::1]"
    );
    assert_eq!(sanitize_no_proxy_entries(Some("".into())).unwrap(), "");
    assert_eq!(sanitize_no_proxy_entries(None).unwrap(), "");
}

#[test]
fn no_proxy_wildcard_and_dedupe() {
    // Wildcard her seyi bypass eder → raw doner.
    assert_eq!(
        sanitize_no_proxy_entries(Some("*,[::1]".into())).unwrap(),
        "*,[::1]"
    );
    // Ay turlu yinelemeler tekillestirilir.
    assert_eq!(
        sanitize_no_proxy_entries(Some("[::1], [::1] ,::1/128".into())).unwrap(),
        "::1"
    );
}
