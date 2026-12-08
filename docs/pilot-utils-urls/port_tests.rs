//! `src/port.rs` birim testleri (kayitli soezlesmenin hizli geri bildirim katmani;
//! tam soezlesme dogrulamasi `rust-anything diff`/`gate` ile 255 kayitli + held-out
//! vakalar uzerinden yapilir).

use serde_json::json;
use utils_rs::port::{
    base_url_host_matches, base_url_hostname, base_url_origin, base_url_path, same_base_url_origin,
};

#[test]
fn hostname_basics() {
    assert_eq!(
        base_url_hostname("https://Example.COM/x".into()).unwrap(),
        "example.com"
    );
    assert_eq!(base_url_hostname("hello".into()).unwrap(), "hello");
    assert_eq!(base_url_hostname("".into()).unwrap(), "");
    assert_eq!(base_url_hostname("a:b:c".into()).unwrap(), "a");
}

#[test]
fn hostname_strips_unsafe_bytes_and_trims() {
    assert_eq!(base_url_hostname("  padded  ".into()).unwrap(), "padded");
    assert_eq!(
        base_url_hostname("tab\tseparated".into()).unwrap(),
        "tabseparated"
    );
    assert_eq!(
        base_url_hostname("line1\nline2".into()).unwrap(),
        "line1line2"
    );
}

#[test]
fn origin_ports() {
    assert_eq!(
        base_url_origin("https://h".into()).unwrap(),
        json!({"$tuple": ["https", "h", 443]})
    );
    assert_eq!(
        base_url_origin("h:99999".into()).unwrap(),
        json!({"$tuple": ["", "", 0]})
    );
    assert_eq!(
        base_url_origin("h:080".into()).unwrap(),
        json!({"$tuple": ["", "h", 80]})
    );
    assert_eq!(
        base_url_origin("ftp://h".into()).unwrap(),
        json!({"$tuple": ["ftp", "h", 0]})
    );
}

#[test]
fn port_overflow_is_range_error_not_cast_error() {
    // Python int() sinirsizdir: sozdizimi gecerli buyuk deger aralik hatasidir.
    assert_eq!(
        base_url_origin("h:99999999999999999999999".into()).unwrap(),
        json!({"$tuple": ["", "", 0]})
    );
    assert_eq!(
        base_url_origin("h:-1".into()).unwrap(),
        json!({"$tuple": ["", "", 0]})
    );
}

#[test]
fn same_origin_rules() {
    assert!(same_base_url_origin("https://h".into(), "https://h:443".into()).unwrap());
    assert!(!same_base_url_origin("http://h".into(), "https://h".into()).unwrap());
    assert!(!same_base_url_origin("".into(), "".into()).unwrap());
}

#[test]
fn path_quirks() {
    assert_eq!(
        base_url_path("https://h:443/A/B?q=1#f".into()).unwrap(),
        "/a/b"
    );
    // Bare-host girdiye kod ikinci bir `//` ekler -> netloc bos, hepsi path.
    assert_eq!(base_url_path("//host/p/".into()).unwrap(), "//host/p");
    assert_eq!(base_url_path("////".into()).unwrap(), "");
}

#[test]
fn domain_matching() {
    assert!(
        base_url_host_matches(
            "https://api.minimax.io/anthropic".into(),
            "minimax.io".into()
        )
        .unwrap()
    );
    assert!(
        !base_url_host_matches("https://minimax.io.evil.com".into(), "minimax.io".into()).unwrap()
    );
    assert!(base_url_host_matches("opencode.ai".into(), "opencode.ai".into()).unwrap());
}
