//! `web_crawl` tool'u: BFS gezinme — max-depth/max-pages sınırları ve
//! same-host kısıtıyla (docs/05 §10 "web_extract" ailesinin çok sayfalı
//! kardeşi). Ağ katmanı [`HttpTransport`], politika katmanı [`EgressGate`];
//! her ikisi de enjekte edilir (offline test: mock taşıyıcı).
//!
//! Kapsam notu: `robots.txt` ve sitemap gözetimi Phase 2+ kapsamında
//! değerlendirilecektir (base-hermes'te de yoktur); bu sürümde aynı host
//! kısıtı + kapı reddi temel sınırlandırmadır.

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

use async_trait::async_trait;
use hermes_core::{
    RiskClass, Tool, ToolCall, ToolCategory, ToolDefinition, ToolExecContext, ToolOutput,
};
use serde_json::{Value, json};

use crate::egress::EgressGate;
use crate::error::{WebToolError, to_output};
use crate::html::html_to_text;
use crate::transport::HttpTransport;
use crate::url::{ensure_http_scheme, host_of, resolve_url};

/// Derinlik üst sınırı (görev başına maksimum bağlantı sıçraması).
pub const MAX_DEPTH_HARD_CAP: usize = 5;

/// Sayfa üst sınırı (görev başına maksimum ziyaret).
pub const MAX_PAGES_HARD_CAP: usize = 25;

/// Sayfa başına saklanan metin üst sınırı (çıktı şişmesine karşı; toplam
/// çıktıyı `max_result_chars` zaten sınırlar).
const TEXT_PREVIEW_CHARS: usize = 2_000;

/// `web_crawl` tool'u.
pub struct CrawlTool {
    transport: Arc<dyn HttpTransport>,
    gate: Arc<dyn EgressGate>,
    definition: ToolDefinition,
}

impl CrawlTool {
    /// Tool adı (`web_crawl`).
    pub const NAME: &'static str = "web_crawl";

    /// Aktarım + egress kapısıyla tool kurar.
    ///
    /// # Errors
    /// Şema üretimi başarısızsa (pratikte oluşmaz; sözleşme gereği).
    pub fn new(
        transport: Arc<dyn HttpTransport>,
        gate: Arc<dyn EgressGate>,
    ) -> Result<Self, hermes_core::CoreError> {
        let definition = ToolDefinition::new(
            Self::NAME,
            "Bir sayfadan başlayarak aynı ana bilgisayarda kalan bağlantıları \
breadth-first gezer; her sayfanın durumunu ve metin önizlemesini döndürür.",
            json!({
                "type": "object",
                "properties": {
                    "start_url": {
                        "type": "string",
                        "description": "Gezinmenin başladığı mutlak http/https URL'si."
                    },
                    "max_depth": {
                        "type": "integer",
                        "description": "Bağlantı sıçraması sayısı sınırı (varsayılan 1, üst sınır 5)."
                    },
                    "max_pages": {
                        "type": "integer",
                        "description": "Ziyaret edilecek en fazla sayfa (varsayılan 5, üst sınır 25)."
                    }
                },
                "required": ["start_url"],
                "additionalProperties": false
            }),
        )?
        .with_category(ToolCategory::Web)
        .with_risk(RiskClass::ReadOnly)
        .with_read_only(true)
        .with_default_timeout(Some(std::time::Duration::from_secs(60)));
        Ok(Self {
            transport,
            gate,
            definition,
        })
    }

    pub(crate) async fn execute(&self, input: Value) -> anyhow::Result<ToolOutput> {
        let Some(start_url) = input.get("start_url").and_then(Value::as_str) else {
            return Ok(ToolOutput::Err(
                "'start_url' alanı string olarak zorunludur".into(),
            ));
        };
        let max_depth = input
            .get("max_depth")
            .and_then(Value::as_u64)
            .map_or(1usize, |v| v.min(MAX_DEPTH_HARD_CAP as u64) as usize);
        let max_pages = input
            .get("max_pages")
            .and_then(Value::as_u64)
            .map_or(5usize, |v| v.min(MAX_PAGES_HARD_CAP as u64) as usize)
            .max(1);

        if let Err(err) = ensure_http_scheme(start_url) {
            return Ok(to_output(&err));
        }
        let Some(root_host) = host_of(start_url) else {
            return Ok(ToolOutput::Err(
                WebToolError::InvalidUrl(start_url.to_owned()).to_string(),
            ));
        };
        if !self.gate.allow_host(&root_host) {
            return Ok(ToolOutput::Denied(format!(
                "egress reddi: '{root_host}' bu oturumun ağ çıkış politikasında izinli değil"
            )));
        }

        let pages = self
            .crawl(start_url, &root_host, max_depth, max_pages)
            .await;
        let visited = pages.len();
        Ok(ToolOutput::ok_json(json!({
            "start_url": start_url,
            "host": root_host,
            "visited": visited,
            "pages": pages,
        })))
    }

    /// BFS gövdesi: sırada bekleyen URL'leri depth sırasıyla ziyaret eder.
    async fn crawl(
        &self,
        start_url: &str,
        root_host: &str,
        max_depth: usize,
        max_pages: usize,
    ) -> Vec<Value> {
        let mut queue: VecDeque<(String, usize)> = VecDeque::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut pages: Vec<Value> = Vec::new();

        queue.push_back((start_url.to_owned(), 0));
        seen.insert(normalize_for_dedup(start_url));

        while let Some((url, depth)) = queue.pop_front() {
            if pages.len() >= max_pages {
                break;
            }
            let response = match self.transport.get_bounded(&url, 512 * 1024).await {
                Ok(response) => response,
                Err(err) => {
                    // Tek sayfanın arızası gezinmeyi durdurmaz; hatayla işaretlenir.
                    tracing::warn!(url = %url, error = %err, "sayfa getirilemedi");
                    pages.push(json!({
                        "url": url,
                        "depth": depth,
                        "error": err.to_string(),
                    }));
                    continue;
                }
            };

            if response.content_type.as_deref().is_none_or(|ct| {
                let media = ct
                    .split(';')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .to_ascii_lowercase();
                !media.starts_with("text/html")
            }) {
                pages.push(json!({
                    "url": url,
                    "depth": depth,
                    "status": response.status,
                    "skipped": true,
                    "reason": "text/html dışı içerik",
                }));
                continue;
            }

            let text = html_to_text(&response.body);
            let preview: String = text.chars().take(TEXT_PREVIEW_CHARS).collect();
            pages.push(json!({
                "url": url,
                "depth": depth,
                "status": response.status,
                "truncated": response.truncated,
                "text": preview,
            }));

            if depth >= max_depth {
                continue;
            }
            for link in extract_links(&response.body) {
                let Ok(absolute) = resolve_url(&url, &link) else {
                    continue;
                };
                if ensure_http_scheme(&absolute).is_err() {
                    continue;
                }
                let Some(link_host) = host_of(&absolute) else {
                    continue;
                };
                // same-host kısıtı: farklı host'a asla çıkılmaz.
                if link_host != root_host {
                    continue;
                }
                if !self.gate.allow_host(&link_host) {
                    continue;
                }
                let key = normalize_for_dedup(&absolute);
                if seen.insert(key) {
                    queue.push_back((absolute, depth + 1));
                }
            }
        }
        pages
    }
}

/// URL'yi künye anahtarına çevirir: fragment atılır, sondaki `/` korunur
/// (path + query eşitliği yeterli; normalize zinciri Phase 2'de genişler).
fn normalize_for_dedup(url: &str) -> String {
    match reqwest::Url::parse(url) {
        Ok(mut parsed) => {
            parsed.set_fragment(None);
            parsed.to_string()
        }
        Err(_) => url.to_owned(),
    }
}

/// `<a href="…">` bağlantılarını sırayla çıkarır; `href` değeri çıplak olamaz
/// (öznitelik değeri tırnaklı/tırnaksız desteklenir).
#[must_use]
pub fn extract_links(html: &str) -> Vec<String> {
    let mut links = Vec::new();
    let mut cursor = 0usize;
    while let Some(anchor) = html[cursor..].find("<a") {
        let abs = cursor + anchor;
        // Anchor sınırlama kontrolü: "<a" sonrası harf gelirse (örn. "<abbr") anchor değil.
        let next_char = html[abs + 2..].chars().next();
        if !next_char.is_none_or(|c| c.is_whitespace() || c == '>' || c == '/') {
            cursor = abs + 2;
            continue;
        }
        let Some(tag_end_rel) = html[abs..].find('>') else {
            break;
        };
        let tag = &html[abs..abs + tag_end_rel];
        if let Some(href) = extract_href(tag) {
            links.push(href);
        }
        cursor = abs + tag_end_rel + 1;
    }
    links
}

/// Tag metninden `href` öznitelik değerini çıkarır.
fn extract_href(tag: &str) -> Option<String> {
    // Eşleşme büyük/küçük harf duyarsız; sonrasında ham değer alınır.
    let lower = tag.to_ascii_lowercase();
    let at = lower.find("href=")?;
    let rest = &tag[at + "href=".len()..];
    let value = if let Some(stripped) = rest.strip_prefix('"') {
        stripped.split('"').next()?.to_owned()
    } else if let Some(stripped) = rest.strip_prefix('\'') {
        stripped.split('\'').next()?.to_owned()
    } else {
        rest.split_whitespace().next()?.to_owned()
    };
    if value.is_empty() || value.starts_with('#') {
        return None;
    }
    Some(value)
}

#[async_trait]
impl Tool for CrawlTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn call(&self, call: &ToolCall, _ctx: &ToolExecContext) -> anyhow::Result<ToolOutput> {
        let input = match call.parse_arguments() {
            Ok(value) => value,
            Err(err) => return Ok(ToolOutput::Err(format!("geçersiz argüman JSON'u: {err}"))),
        };
        self.execute(input).await
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::egress::AllowAllGate;
    use crate::transport::BoundedResponse;
    use std::collections::HashMap;

    /// URL → yanıt eşlemeli sahte taşıyıcı (offline mini-site).
    struct SiteTransport {
        pages: HashMap<String, (u16, String)>,
    }

    impl SiteTransport {
        fn new() -> Self {
            Self {
                pages: HashMap::new(),
            }
        }

        fn page(&mut self, path: &str, body: &str) {
            self.pages
                .insert(format!("https://site.test{path}"), (200, body.to_owned()));
        }
    }

    #[async_trait]
    impl HttpTransport for SiteTransport {
        async fn get_bounded(
            &self,
            url: &str,
            _max_bytes: usize,
        ) -> Result<BoundedResponse, WebToolError> {
            match self.pages.get(url) {
                Some((status, body)) => Ok(BoundedResponse {
                    status: *status,
                    content_type: Some("text/html".into()),
                    body: body.clone(),
                    truncated: false,
                    final_url: url.to_owned(),
                    bytes: body.len(),
                }),
                None => Err(WebToolError::HttpStatus {
                    status: 404,
                    url: url.to_owned(),
                }),
            }
        }
    }

    fn tool(site: &SiteTransport) -> CrawlTool {
        CrawlTool::new(Arc::new(clone_site(site)), Arc::new(AllowAllGate)).unwrap()
    }

    /// SiteTransport klonlanabilir (HashMap kopyası) — Arc içine almak için.
    fn clone_site(site: &SiteTransport) -> SiteTransport {
        SiteTransport {
            pages: site.pages.clone(),
        }
    }

    #[test]
    fn definition_pins_limits_and_metadata() {
        let tool = CrawlTool::new(Arc::new(SiteTransport::new()), Arc::new(AllowAllGate)).unwrap();
        let def = tool.definition();
        assert_eq!(def.name, "web_crawl");
        assert!(matches!(def.risk, RiskClass::ReadOnly));
        assert!(matches!(def.category, ToolCategory::Web));
        assert_eq!(
            hermes_tools::validate_input(&def.parameters.clone(), &json!({})),
            Err(hermes_tools::ValidationError::MissingField(
                "start_url".into()
            ))
        );
    }

    #[test]
    fn extract_links_only_anchors() {
        let html = r##"<a href="/a">A</a> <abbr title="x">t</abbr> <a class='c' href='/b'>B</a>
            <a href="https://ext.example/z">Z</a> <a href="#frag">F</a> <a name=y>N</a>"##;
        let links = extract_links(html);
        assert_eq!(links, vec!["/a", "/b", "https://ext.example/z"]);
    }

    #[tokio::test]
    async fn bfs_respects_max_pages_and_same_host() -> anyhow::Result<()> {
        let mut site = SiteTransport::new();
        site.page(
            "/",
            r#"<a href="/b">b</a> <a href="/c">c</a> <a href="https://other.test/x">ext</a>"#,
        );
        site.page("/b", r#"<a href="/">geri</a> <a href="/d">d</a>"#);
        site.page("/c", "yok");
        site.page("/d", "derin");

        let t = tool(&site);
        let out = t
            .execute(json!({"start_url": "https://site.test/", "max_pages": 3, "max_depth": 2}))
            .await?;
        match out {
            ToolOutput::Ok(value) => {
                assert_eq!(value["visited"], 3);
                let urls: Vec<&str> = value["pages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|p| p["url"].as_str())
                    .collect();
                assert_eq!(
                    urls,
                    vec![
                        "https://site.test/",
                        "https://site.test/b",
                        "https://site.test/c"
                    ]
                );
                // /d limit yüzünden ziyaret edilmedi; other.test hiç ziyaret edilmedi.
            }
            other => panic!("Ok bekleniyordu, geldi: {other:?}"),
        }
        Ok(())
    }

    #[tokio::test]
    async fn depth_zero_visits_only_start() -> anyhow::Result<()> {
        let mut site = SiteTransport::new();
        site.page("/", r#"<a href="/b">b</a>"#);
        site.page("/b", "b");

        let t = tool(&site);
        let out = t
            .execute(json!({"start_url": "https://site.test/", "max_depth": 0}))
            .await?;
        match out {
            ToolOutput::Ok(value) => assert_eq!(value["visited"], 1),
            other => panic!("Ok bekleniyordu, geldi: {other:?}"),
        }
        Ok(())
    }

    #[tokio::test]
    async fn external_host_links_are_not_followed() -> anyhow::Result<()> {
        let mut site = SiteTransport::new();
        site.page("/", r#"<a href="https://outside.test/a">dış</a>"#);

        let t = tool(&site);
        let out = t
            .execute(json!({"start_url": "https://site.test/", "max_depth": 3}))
            .await?;
        match out {
            ToolOutput::Ok(value) => {
                assert_eq!(value["visited"], 1, "dış host ziyaret edilmemeli");
            }
            other => panic!("Ok bekleniyordu, geldi: {other:?}"),
        }
        Ok(())
    }

    #[tokio::test]
    async fn egress_denied_start_host_is_denied() -> anyhow::Result<()> {
        let tool = CrawlTool::new(
            Arc::new(SiteTransport::new()),
            Arc::new(crate::egress::DenyAllGate),
        )
        .unwrap();
        let out = tool
            .execute(json!({"start_url": "https://site.test/"}))
            .await?;
        assert!(matches!(out, ToolOutput::Denied(_)));
        Ok(())
    }

    #[tokio::test]
    async fn broken_page_records_error_and_continues() -> anyhow::Result<()> {
        let mut site = SiteTransport::new();
        site.page("/", r#"<a href="/b">b</a>"#);
        // "/b" kasıtlı kayıtlı DEĞİL: getirme hatası hata kaydına dönüşür,
        // gezinme durmaz.
        let t = tool(&site);
        let out = t
            .execute(json!({"start_url": "https://site.test/", "max_depth": 1}))
            .await?;
        match out {
            ToolOutput::Ok(value) => {
                let pages = value["pages"].as_array().unwrap();
                assert_eq!(pages.len(), 2);
                assert!(pages[1]["error"].as_str().is_some());
            }
            other => panic!("Ok bekleniyordu, geldi: {other:?}"),
        }
        Ok(())
    }

    #[tokio::test]
    async fn malformed_args_rejected() -> anyhow::Result<()> {
        let t = tool(&SiteTransport::new());
        let out = t.execute(json!({})).await?;
        assert!(matches!(out, ToolOutput::Err(_)));
        let out = t.execute(json!({"start_url": "ftp://site.test/x"})).await?;
        assert!(matches!(out, ToolOutput::Err(_)));
        Ok(())
    }
}
