//! `web_search` tool'u: [`SearchProvider`] sözleşmesi + DuckDuckGo HTML
//! endpoint ayrıştırıcısı.
//!
//! Tasarım: provider **enjekte edilebilir** — [`DuckDuckGoProvider`] bir
//! [`HttpTransport`] üzerinden çalışır; offline testler mock taşıyıcı + sabit
//! HTML fixture'ı kullanır, gerçek ağa bağlanmaz (görev sözleşmesi).
//!
//! Ayrıştırıcı, `https://html.duckduckgo.com/html/?q=…` yanıtındaki
//! `result__a` (başlık/bağlantı) ve `result__snippet` (özet) sınıflarını
//! arar; DuckDuckGo yönlendirme bağlantılarındaki `uddg=` parametresini
//! çözüp gerçek hedef URL'yi çıkarır. Regex bağımlılığı YOKTUR: biçim,
//! sağlanan fixture'la sözleşmeli taramadır; format değişirse fixture
//! testi kırılır (bilinçli erken uyarı mekanizması).

use std::sync::Arc;

use async_trait::async_trait;
use hermes_core::{
    RiskClass, Tool, ToolCall, ToolCategory, ToolDefinition, ToolExecContext, ToolOutput,
};
use serde_json::{Value, json};

use crate::egress::EgressGate;
use crate::error::{WebToolError, to_output};
use crate::transport::HttpTransport;
use crate::url::{ensure_http_scheme, host_of};

/// Tek bir arama sonucu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchResult {
    /// Sonucun başlığı (etiket metni, varlıkları çözülmüş).
    pub title: String,
    /// Gerçek hedef URL (DuckDuckGo yönlendirmesi çözülmüş).
    pub url: String,
    /// Sonucun kısa özeti (varlık çözümü uygulanmış düz metin).
    pub snippet: String,
}

/// Arama sağlayıcı sözleşmesi: sorgu → sıralı sonuç listesi.
///
/// Provider'lar stateless olmalı ve iptal/işbirliği yapmamalıdır (kısa
/// çağrılar); ileride rate-limit metadata'sı eklenecekse yeni bir metodla
/// genişletilir (docs/05 §5.4 rate limiting toplam katmanın işidir).
#[async_trait]
pub trait SearchProvider: Send + Sync {
    /// Sorguyu çalıştırır ve en fazla `limit` sonuç döndürür.
    ///
    /// # Errors
    /// Ağ/ayrıştırma arızaları [`WebToolError`] olarak döner.
    async fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchResult>, WebToolError>;
}

/// DuckDuckGo HTML arama endpoint'i (sabit; tek noktadan güncellenir).
const SEARCH_ENDPOINT: &str = "https://html.duckduckgo.com/html/";

/// DuckDuckGo HTML endpoint sağlayıcısı (`html.duckduckgo.com/html/?q=…`).
pub struct DuckDuckGoProvider {
    transport: Arc<dyn HttpTransport>,
    gate: Arc<dyn EgressGate>,
}

impl DuckDuckGoProvider {
    /// Taşıyıcı + egress kapısıyla sağlayıcı kurar.
    #[must_use]
    pub fn new(transport: Arc<dyn HttpTransport>, gate: Arc<dyn EgressGate>) -> Self {
        Self { transport, gate }
    }

    /// Sorguyu DuckDuckGo HTML endpoint URL'sine çevirir (sorgu
    /// percent-encoded; `url::form_urlencoded` yerine `reqwest::Url`
    /// query-set ile — ekstra bağımlılık yok).
    #[must_use]
    pub fn query_url(query: &str) -> String {
        // Sabit endpoint: ayrıştırma pratikte başarısız olamaz; yine de
        // panik yerine (clippy expect_used yasağı) en kötü durumda ham
        // birleştirme döner.
        match reqwest::Url::parse_with_params(SEARCH_ENDPOINT, &[("q", query)]) {
            Ok(url) => url.to_string(),
            Err(_) => format!("{SEARCH_ENDPOINT}?q={query}"),
        }
    }

    /// Ham HTML'den sonuç listesini ayıklar (saf fonksiyon; test fixture'ları
    /// doğrudan bu fonksiyona girer).
    #[must_use]
    pub fn parse_results(html: &str, limit: usize) -> Vec<SearchResult> {
        let mut results: Vec<SearchResult> = Vec::new();
        let mut cursor = 0usize;
        while results.len() < limit {
            let Some(anchor_at) = find_result_anchor(html, cursor) else {
                break;
            };
            let Some((title, raw_href, next)) = extract_anchor(html, anchor_at) else {
                break;
            };
            let snippet = find_snippet_after(html, next);
            let url = normalize_ddg_href(&raw_href);
            if !url.is_empty() {
                results.push(SearchResult {
                    title,
                    url,
                    snippet,
                });
            }
            cursor = next;
        }
        results
    }
}

/// `class="result__a"` içeren bir sonraki `<a` etiketinin başlangıcını arar.
fn find_result_anchor(html: &str, from: usize) -> Option<usize> {
    let mut cursor = from;
    while let Some(pos) = html[cursor..].find("result__a") {
        let class_at = cursor + pos;
        // Sınıf adını içeren etiketin <a başlangıcına geri sar.
        match html[cursor..class_at].rfind("<a") {
            Some(offset) => return Some(cursor + offset),
            None => cursor = class_at + "result__a".len(),
        }
    }
    None
}

/// Anchor etiketinden `(başlık, ham href, etiket sonrası imleç)` çıkarır.
/// Biçim: `<a class="result__a" href="…">BAŞLIK</a>`.
fn extract_anchor(html: &str, anchor_at: usize) -> Option<(String, String, usize)> {
    let open_end = html[anchor_at..].find('>')? + anchor_at + 1; // metnin başlangıcı
    let closing = html[open_end..].find("</a>")? + open_end; // '</a>' başlangıcı
    let opening_tag = &html[anchor_at..open_end];
    let href = extract_attr(opening_tag, "href")?;
    let title = crate::html::decode_entities(&strip_tags(html[open_end..closing].trim()));
    Some((title, href, closing + "</a>".len()))
}

/// Metinden tüm etiketleri siler (başlık/özet metnini düzleştirir).
fn strip_tags(input: &str) -> String {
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

/// `attr="değer"` ya da `attr='değer'` ya da `attr=değer` biçimindeki ilk
/// eşleşmeyi çıkarır.
fn extract_attr(tag: &str, attr: &str) -> Option<String> {
    let pattern = format!("{attr}=");
    let at = lowercase_find(tag, &pattern)?;
    let rest = &tag[at + pattern.len()..];
    let value = if let Some(stripped) = rest.strip_prefix('"') {
        stripped.split('"').next()?.to_owned()
    } else if let Some(stripped) = rest.strip_prefix('\'') {
        stripped.split('\'').next()?.to_owned()
    } else {
        rest.split_whitespace().next()?.to_owned()
    };
    Some(value)
}

/// Küçük harf duyarsız bulma (ASCII).
fn lowercase_find(haystack: &str, needle: &str) -> Option<usize> {
    let lower = haystack.to_ascii_lowercase();
    lower.find(needle)
}

/// Anchor'dan SONRA gelen ilk `result__snippet` bloğunun düz metni (yoksa boş).
fn find_snippet_after(html: &str, from: usize) -> String {
    let Some(class_at) = lowercase_find(&html[from..], "result__snippet") else {
        return String::new();
    };
    let abs = from + class_at;
    // Sınıfı taşıyan etiketin '>' karakterine kadar tara, ardından metni 'a' kapanışına kadar al.
    let content_start = html[abs..].find('>').map_or(abs, |gt| abs + gt + 1);
    let end = html[content_start..]
        .find("</a>")
        .map_or(html.len(), |e| content_start + e);
    crate::html::decode_entities(&strip_tags(&html[content_start..end]))
}

/// DuckDuckGo sonuç href'i gerçek hedefe çevrilir:
/// `//duckduckgo.com/l/?uddg=<percent-encoded>&rut=…` → decoded hedef.
#[must_use]
pub fn normalize_ddg_href(href: &str) -> String {
    let trimmed = href.trim();
    if let Some(pos) = trimmed.find("uddg=") {
        let encoded = &trimmed[pos + "uddg=".len()..];
        let encoded = encoded.split('&').next().unwrap_or(encoded);
        let decoded = percent_decode(encoded);
        if decoded.starts_with("http") {
            return decoded;
        }
    }
    // Doğrudan bağlantı olabilir.
    if trimmed.starts_with("//") {
        return format!("https:{trimmed}");
    }
    trimmed.to_owned()
}

/// Yalnızca percent-encoding çözümü; '+' boşluk DEĞİLDİR (uddg değeri
/// form-urlencoded değil, path/query kodlamasıdır).
#[must_use]
pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex_hi = bytes.get(i + 1).copied().and_then(|b| u8_hex_value(&b));
            let hex_lo = bytes.get(i + 2).copied().and_then(|b| u8_hex_value(&b));
            match (hex_hi, hex_lo) {
                (Some(hi), Some(lo)) => {
                    out.push(hi * 16 + lo);
                    i += 3;
                }
                _ => {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Tek ASCII hex basamağının değeri.
fn u8_hex_value(byte: &u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[async_trait]
impl SearchProvider for DuckDuckGoProvider {
    async fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchResult>, WebToolError> {
        let url = Self::query_url(query);
        ensure_http_scheme(&url)?;
        if !self.gate.allow_host(&host_of(&url).unwrap_or_default()) {
            return Err(WebToolError::EgressDenied("html.duckduckgo.com".into()));
        }
        let response = self.transport.get_bounded(&url, 512 * 1024).await?;
        if response.truncated {
            // Yarım HTML ayrıştırmaya çalışmak yanıltıcı sonuç üretir.
            return Err(WebToolError::Parse(
                "arama yanıtı boyut sınırına takıldı".into(),
            ));
        }
        Ok(Self::parse_results(&response.body, limit))
    }
}

/// `web_search` tool'u: enjekte edilmiş [`SearchProvider`] sarmalayıcısı.
pub struct WebSearchTool {
    provider: Arc<dyn SearchProvider>,
    max_limit: usize,
    definition: ToolDefinition,
}

impl WebSearchTool {
    /// Tool adı (`web_search`).
    pub const NAME: &'static str = "web_search";

    /// Çağrı başına izin verilen azami sonuç sayısı (şema üst sınırı).
    pub const HARD_LIMIT: usize = 25;

    /// Sağlayıcıyla tool kurar.
    ///
    /// # Errors
    /// Şema üretimi başarısızsa (pratikte oluşmaz; sözleşme gereği).
    pub fn new(provider: Arc<dyn SearchProvider>) -> Result<Self, hermes_core::CoreError> {
        Self::with_limit(provider, Self::HARD_LIMIT)
    }

    /// Özelleştirilmiş azami sonuç sayısıyla tool kurar.
    ///
    /// # Errors
    /// Şema üretimi başarısızsa.
    pub fn with_limit(
        provider: Arc<dyn SearchProvider>,
        max_limit: usize,
    ) -> Result<Self, hermes_core::CoreError> {
        let definition = ToolDefinition::new(
            Self::NAME,
            "Web araması yapar; başlık/URL/özet üçlüsü listesi döndürür.",
            json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Arama sorgusu."
                    },
                    "limit": {
                        "type": "integer",
                        "description": "İstenen azami sonuç sayısı (varsayılan 10)."
                    }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
        )?
        .with_category(ToolCategory::Web)
        .with_risk(RiskClass::ReadOnly)
        .with_read_only(true)
        .with_default_timeout(Some(std::time::Duration::from_secs(20)));
        Ok(Self {
            provider,
            max_limit: max_limit.max(1),
            definition,
        })
    }

    pub(crate) async fn execute(&self, input: Value) -> anyhow::Result<ToolOutput> {
        let Some(query) = input.get("query").and_then(Value::as_str) else {
            return Ok(ToolOutput::Err(
                "'query' alanı string olarak zorunludur".into(),
            ));
        };
        if query.trim().is_empty() {
            return Ok(ToolOutput::Err("'query' boş olamaz".into()));
        }
        let limit = input
            .get("limit")
            .and_then(Value::as_u64)
            .map_or(10usize, |v| v.min(self.max_limit as u64) as usize)
            .max(1);

        match self.provider.search(query, limit).await {
            Ok(results) => {
                let items: Vec<Value> = results
                    .into_iter()
                    .map(|r| {
                        json!({
                            "title": r.title,
                            "url": r.url,
                            "snippet": r.snippet,
                        })
                    })
                    .collect();
                Ok(ToolOutput::ok_json(json!({
                    "query": query,
                    "count": items.len(),
                    "results": items,
                })))
            }
            Err(err) => Ok(to_output(&err)),
        }
    }
}

#[async_trait]
impl Tool for WebSearchTool {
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
    use std::sync::Arc;

    /// Sabit gövde döndüren mock taşıyıcı (unit testler offline).
    struct StaticTransport;

    #[async_trait]
    impl HttpTransport for StaticTransport {
        async fn get_bounded(
            &self,
            url: &str,
            _max_bytes: usize,
        ) -> Result<BoundedResponse, WebToolError> {
            Ok(BoundedResponse {
                status: 200,
                content_type: Some("text/html".into()),
                body: "<a class=\"result__a\" href=\"https://tek.test\">Tek</a>".into(),
                truncated: false,
                final_url: url.to_owned(),
                bytes: 64,
            })
        }
    }

    fn provider() -> Arc<dyn SearchProvider> {
        Arc::new(DuckDuckGoProvider::new(
            Arc::new(StaticTransport),
            Arc::new(AllowAllGate),
        ))
    }

    #[test]
    fn percent_decode_handles_utf8_and_invalid_sequences() {
        assert_eq!(
            percent_decode("https%3A%2F%2Fa.test%2F%C3%A7"),
            "https://a.test/ç"
        );
        assert_eq!(percent_decode("%zz"), "%zz");
        assert_eq!(percent_decode("%4"), "%4");
        assert_eq!(percent_decode("düz"), "düz");
    }

    #[test]
    fn normalize_ddg_href_resolves_redirect_and_direct() {
        assert_eq!(
            normalize_ddg_href("//duckduckgo.com/l/?uddg=https%3A%2F%2Fx.test%2Fa&rut=z"),
            "https://x.test/a"
        );
        assert_eq!(
            normalize_ddg_href("https://direkt.test"),
            "https://direkt.test"
        );
        assert_eq!(
            normalize_ddg_href("//protokol-goreli.test/x"),
            "https://protokol-goreli.test/x"
        );
    }

    #[test]
    fn definition_pins_metadata_and_schema() {
        let tool = WebSearchTool::new(provider()).unwrap();
        let def = tool.definition();
        assert_eq!(def.name, "web_search");
        assert!(matches!(def.risk, RiskClass::ReadOnly));
        assert!(matches!(def.category, ToolCategory::Web));
        assert_eq!(def.parameters["required"][0], "query");
    }

    #[tokio::test]
    async fn execute_rejects_missing_and_empty_query() {
        let tool = WebSearchTool::new(provider()).unwrap();
        let out = tool.execute(json!({})).await.unwrap();
        assert!(matches!(out, ToolOutput::Err(_)));
        let out = tool.execute(json!({"query": ""})).await.unwrap();
        assert!(matches!(out, ToolOutput::Err(_)));
    }

    #[tokio::test]
    async fn execute_maps_provider_results() {
        let tool = WebSearchTool::new(provider()).unwrap();
        let out = tool
            .execute(json!({"query": "tek", "limit": 5}))
            .await
            .unwrap();
        match out {
            ToolOutput::Ok(value) => {
                assert_eq!(value["count"], 1);
                assert_eq!(value["results"][0]["title"], "Tek");
                assert_eq!(value["results"][0]["url"], "https://tek.test");
            }
            other => panic!("Ok bekleniyordu, geldi: {other:?}"),
        }
    }
}
