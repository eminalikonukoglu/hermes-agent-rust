//! Web tool entegrasyon testleri — offline.
//!
//! Ağ katmanı testleri [`wiremock`] ile **loopback** mock sunucu üzerinden
//! koşar; gerçek dış ağa bağlanılmaz (görev sözleşmesi). Search ayrıştırıcı
//! testleri mock taşıyıcı + sabit HTML fixture kullanır.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use hermes_core::{Tool, ToolCall, ToolExecContext, ToolOutput};
use hermes_tool_web::{
    AllowAllGate, DomainGate, DuckDuckGoProvider, HttpTransport, ReqwestTransport, WebFetchTool,
    WebSearchTool,
};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn ctx() -> ToolExecContext {
    ToolExecContext::default()
}

async fn call(tool: &dyn Tool, name: &str, args: &serde_json::Value) -> ToolOutput {
    tool.call(&ToolCall::new("c1", name, args.to_string()), &ctx())
        .await
        .expect("call her zaman döner")
}

// ---------------------------------------------------------------------------
// ReqwestTransport + wiremock (gerçek HTTP yığını, loopback)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn transport_follows_redirect_and_reports_final_url() {
    let server = MockServer::start().await;
    let base = server.uri();
    Mock::given(path("/h1"))
        .respond_with(ResponseTemplate::new(302).insert_header("Location", format!("{base}/h2")))
        .mount(&server)
        .await;
    Mock::given(path("/h2"))
        .respond_with(ResponseTemplate::new(200).set_body_string("son sayfa"))
        .mount(&server)
        .await;

    let transport = ReqwestTransport::new(Duration::from_secs(5)).unwrap();
    let response = transport
        .get_bounded(&format!("{base}/h1"), 1024)
        .await
        .unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.final_url, format!("{base}/h2"));
    assert_eq!(response.body, "son sayfa");
    assert!(!response.truncated);
}

#[tokio::test]
async fn transport_caps_redirects() {
    let server = MockServer::start().await;
    let base = server.uri();
    // 15 atlama: limit (10) aşılır → reqwest hata döndürür.
    for hop in 0..15 {
        Mock::given(path(format!("/hop{hop}")))
            .respond_with(
                ResponseTemplate::new(302)
                    .insert_header("Location", format!("{base}/hop{}", hop + 1)),
            )
            .mount(&server)
            .await;
    }
    let transport = ReqwestTransport::new(Duration::from_secs(5)).unwrap();
    let result = transport.get_bounded(&format!("{base}/hop0"), 1024).await;
    assert!(result.is_err(), "yönlendirme limiti aşılmalıydı");
}

#[tokio::test]
async fn transport_marks_truncation_at_byte_cap() {
    let server = MockServer::start().await;
    let big = "x".repeat(4_096);
    Mock::given(path("/big"))
        .respond_with(ResponseTemplate::new(200).set_body_string(big.clone()))
        .mount(&server)
        .await;

    let transport = ReqwestTransport::new(Duration::from_secs(5)).unwrap();
    let response = transport
        .get_bounded(&format!("{}/big", server.uri()), 1_000)
        .await
        .unwrap();
    assert!(response.truncated, "sınır aşımı işaretlenmeli");
    assert_eq!(response.body.len(), 1_000);
    assert!(response.bytes >= 4_096, "toplam okunan bayt raporlanmalı");
}

#[tokio::test]
async fn transport_maps_http_error_status() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let transport = ReqwestTransport::new(Duration::from_secs(5)).unwrap();
    let err = transport
        .get_bounded(&server.uri(), 1024)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("503"), "{err}");
}

// ---------------------------------------------------------------------------
// web_fetch uçtan uca (wiremock + gerçek transport)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn fetch_end_to_end_over_wiremock() -> anyhow::Result<()> {
    let server = MockServer::start().await;
    let html = r#"<html><head><title>k</title></head><body><p>uygulama <b>metni</b></p><script>ignore()</script></body></html>"#;
    Mock::given(method("GET"))
        .respond_with(
            // set_body_raw: content-type'ı açıkça text/html bildirir
            // (set_body_string text/plain'i zorlar; insert_header ezemez).
            ResponseTemplate::new(200).set_body_raw(html.as_bytes(), "text/html"),
        )
        .mount(&server)
        .await;

    let transport: Arc<dyn HttpTransport> =
        Arc::new(ReqwestTransport::new(Duration::from_secs(5))?);
    let tool = WebFetchTool::new(transport, Arc::new(AllowAllGate))?;
    let out = call(&tool, "web_fetch", &json!({"url": server.uri()})).await;
    match out {
        ToolOutput::Ok(value) => {
            assert_eq!(value["status"], 200);
            let ct = value["content_type"].as_str().unwrap_or_default();
            let text = value["text"].as_str().unwrap_or_default();
            assert!(text.contains("uygulama metni"), "ct={ct:?} metin: {text:?}");
            assert!(!text.contains("ignore"));
        }
        other => panic!("Ok bekleniyordu, geldi: {other:?}"),
    }
    Ok(())
}

#[tokio::test]
async fn fetch_denied_by_domain_gate() -> anyhow::Result<()> {
    // Gate loopback'i reddediyor: transport'a hiç gitmemeli.
    let transport: Arc<dyn HttpTransport> =
        Arc::new(ReqwestTransport::new(Duration::from_secs(5))?);
    let tool = WebFetchTool::new(transport, Arc::new(DomainGate::new(["ornek.test"])))?;
    let out = call(&tool, "web_fetch", &json!({"url": "http://127.0.0.1:1/x"})).await;
    match out {
        ToolOutput::Denied(reason) => assert!(reason.contains("127.0.0.1")),
        other => panic!("Denied bekleniyordu, geldi: {other:?}"),
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// web_search: mock taşıyıcı + DuckDuckGo HTML fixture
// ---------------------------------------------------------------------------

/// DuckDuckGo HTML yanıtının sadeleştirilmiş fixture'ı (gerçek biçim).
const DDG_FIXTURE: &str = r##"<html><body>
<div class="results">
  <div class="result">
    <h2 class="result__title"><a rel="nofollow" class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fornek.test%2Fbir&amp;rut=abc">Birinci &amp; sonu</a></h2>
    <a class="result__snippet" href="#">İlk sonucun <b>özeti</b> &amp; detayı</a>
  </div>
  <div class="result">
    <h2 class="result__title"><a rel="nofollow" class="result__a" href="https://dogrudan.test/iki">İkinci sonuç</a></h2>
    <a class="result__snippet" href="#">İkinci özet</a>
  </div>
  <div class="result result--ad">
    <h2 class="result__title"><a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fads.test%2Fx">Reklam</a></h2>
  </div>
</div>
</body></html>"##;

/// Sabit HTML döndüren mock taşıyıcı.
struct FixtureTransport {
    body: String,
    seen: Arc<std::sync::Mutex<Vec<String>>>,
}

impl FixtureTransport {
    fn new(body: &str) -> (Self, Arc<std::sync::Mutex<Vec<String>>>) {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        (
            Self {
                body: body.to_owned(),
                seen: Arc::clone(&seen),
            },
            seen,
        )
    }
}

#[async_trait::async_trait]
impl HttpTransport for FixtureTransport {
    async fn get_bounded(
        &self,
        url: &str,
        _max_bytes: usize,
    ) -> Result<hermes_tool_web::BoundedResponse, hermes_tool_web::WebToolError> {
        if let Ok(mut seen) = self.seen.lock() {
            seen.push(url.to_owned());
        }
        Ok(hermes_tool_web::BoundedResponse {
            status: 200,
            content_type: Some("text/html".into()),
            body: self.body.clone(),
            truncated: false,
            final_url: url.to_owned(),
            bytes: self.body.len(),
        })
    }
}

#[test]
fn ddg_parser_fixture_extracts_results() {
    let results = hermes_tool_web::DuckDuckGoProvider::parse_results(DDG_FIXTURE, 10);
    assert_eq!(results.len(), 3, "üç sonuç (reklam dahil) ayrışmalı");
    // uddg redirect çözümü.
    assert_eq!(results[0].url, "https://ornek.test/bir");
    assert_eq!(results[0].title, "Birinci & sonu");
    assert!(
        results[0].snippet.contains("İlk sonucun özeti & detayı"),
        "{}",
        results[0].snippet
    );
    // doğrudan href.
    assert_eq!(results[1].url, "https://dogrudan.test/iki");
    assert_eq!(results[1].title, "İkinci sonuç");
    assert_eq!(results[1].snippet, "İkinci özet");
}

#[test]
fn ddg_parser_respects_limit() {
    let results = hermes_tool_web::DuckDuckGoProvider::parse_results(DDG_FIXTURE, 2);
    assert_eq!(results.len(), 2);
}

#[test]
fn ddg_provider_query_url_encodes_query() {
    let url = hermes_tool_web::DuckDuckGoProvider::query_url("rust async kitabı");
    assert!(url.starts_with("https://html.duckduckgo.com/html/?q="));
    assert!(url.contains("%20") || url.contains('+'), "{url}");
}

#[tokio::test]
async fn search_tool_via_fixture_transport() -> anyhow::Result<()> {
    let (transport, seen) = FixtureTransport::new(DDG_FIXTURE);
    let provider = DuckDuckGoProvider::new(Arc::new(transport), Arc::new(AllowAllGate));
    let tool = WebSearchTool::new(Arc::new(provider))?;

    let out = call(&tool, "web_search", &json!({"query": "hermes rust"})).await;
    match out {
        ToolOutput::Ok(value) => {
            assert_eq!(value["count"], 3);
            assert_eq!(value["results"][0]["url"], "https://ornek.test/bir");
            assert_eq!(value["results"][0]["title"], "Birinci & sonu");
        }
        other => panic!("Ok bekleniyordu, geldi: {other:?}"),
    }
    // Sorgu URL'si sabit endpoint'e gitti.
    let seen_urls = seen.lock().unwrap().clone();
    assert_eq!(seen_urls.len(), 1);
    assert!(seen_urls[0].starts_with("https://html.duckduckgo.com/html/?q="));

    // limit clamp: 999 → HARD_LIMIT.
    let out = call(&tool, "web_search", &json!({"query": "x", "limit": 999})).await;
    assert!(matches!(out, ToolOutput::Ok(_)));

    // boş sorgu → Err.
    let out = call(&tool, "web_search", &json!({"query": "   "})).await;
    assert!(matches!(out, ToolOutput::Err(_)));
    Ok(())
}

#[tokio::test]
async fn search_egress_denied_stops_before_transport() -> anyhow::Result<()> {
    let (transport, seen) = FixtureTransport::new(DDG_FIXTURE);
    let provider = DuckDuckGoProvider::new(
        Arc::new(transport),
        Arc::new(DomainGate::new(["baskasi.test"])),
    );
    let tool = WebSearchTool::new(Arc::new(provider))?;
    let out = call(&tool, "web_search", &json!({"query": "hermes"})).await;
    match out {
        // Egress reddi sözleşmesi: transport'a gidilmeden Denied döner.
        ToolOutput::Denied(reason) => assert!(reason.contains("egress"), "{reason}"),
        other => panic!("Denied bekleniyordu, geldi: {other:?}"),
    }
    assert!(seen.lock().unwrap().is_empty(), "taşıyıcı çağrılmamalıydı");
    Ok(())
}

// ---------------------------------------------------------------------------
// web_crawl: wiremock mini-site (aynı host + sınırlar)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn crawl_walks_same_host_pages_within_limits() -> anyhow::Result<()> {
    let server = MockServer::start().await;
    let base = server.uri();
    let html_with_links = |links: &[&str]| {
        let anchors: String = links
            .iter()
            .map(|l| format!(r#"<a href="{l}">l</a>"#))
            .collect();
        format!("<html><body>{anchors}</body></html>")
    };
    // Not: set_body_raw content-type'ı text/html yapar
    // (set_body_string text/plain'i zorlar) — crawl text/html kontrolü için.
    let html_response =
        |body: String| ResponseTemplate::new(200).set_body_raw(body.as_bytes(), "text/html");
    Mock::given(path("/"))
        .respond_with(html_response(html_with_links(&[
            "/a",
            "/b",
            "https://diger.test/x",
        ])))
        .mount(&server)
        .await;
    Mock::given(path("/a"))
        .respond_with(html_response(html_with_links(&["/b", "/c"])))
        .mount(&server)
        .await;
    Mock::given(path("/b"))
        .respond_with(html_response("b sayfası".into()))
        .mount(&server)
        .await;
    Mock::given(path("/c"))
        .respond_with(html_response("c sayfası".into()))
        .mount(&server)
        .await;

    let transport: Arc<dyn HttpTransport> =
        Arc::new(ReqwestTransport::new(Duration::from_secs(5))?);
    let tool = hermes_tool_web::CrawlTool::new(transport, Arc::new(AllowAllGate))?;
    let out = call(
        &tool,
        "web_crawl",
        &json!({"start_url": base, "max_depth": 2, "max_pages": 5}),
    )
    .await;
    match out {
        ToolOutput::Ok(value) => {
            assert_eq!(value["host"], "127.0.0.1");
            let pages = value["pages"].as_array().unwrap();
            let urls: Vec<&str> = pages.iter().filter_map(|p| p["url"].as_str()).collect();
            assert!(
                urls.iter().all(|u| u.starts_with(&base)),
                "same-host kısıtı ihlal edildi: {urls:?}"
            );
            assert!(
                !urls.iter().any(|u| u.contains("diger.test")),
                "dış host ziyaret edilmemeli"
            );
            // BFS: kök → a,b → c; hepsi aynı host.
            assert!(
                pages.len() >= 3,
                "en az kök+a+b ziyaret edilmeli: {pages:?}"
            );
        }
        other => panic!("Ok bekleniyordu, geldi: {other:?}"),
    }
    Ok(())
}

#[tokio::test]
async fn crawl_hard_caps_enforced() -> anyhow::Result<()> {
    let server = MockServer::start().await;
    // Tek yanıt 30 benzersiz bağlantı üretir; hard cap (25) gezinmeyi keser.
    let links: String = (0..30)
        .map(|i| format!(r#"<a href="/p{i}">p{i}</a>"#))
        .collect();
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_raw(format!("<body>{links}</body>").as_bytes(), "text/html"),
        )
        .mount(&server)
        .await;

    let transport: Arc<dyn HttpTransport> =
        Arc::new(ReqwestTransport::new(Duration::from_secs(5))?);
    let tool = hermes_tool_web::CrawlTool::new(transport, Arc::new(AllowAllGate))?;
    // Kullanıcı sınırsız ister (999) → hard cap 25 sayfa uygulanmalı.
    let out = call(
        &tool,
        "web_crawl",
        &json!({"start_url": server.uri(), "max_depth": 1, "max_pages": 999}),
    )
    .await;
    match out {
        ToolOutput::Ok(value) => {
            assert_eq!(value["visited"], 25, "hard cap (25 sayfa) uygulanmalıydı");
        }
        other => panic!("Ok bekleniyordu, geldi: {other:?}"),
    }
    Ok(())
}
