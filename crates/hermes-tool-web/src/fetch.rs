//! `web_fetch` tool'u: HTTP GET, boyut/içerik-tür sınırı, HTML → metin
//! sadeleştirme, zaman aşımı ve yönlendirme limiti (docs/05 §10 web_extract
//! parity'sinin Phase 2 ilk sürümü).
//!
//! Egress denetimi: çağrı öncesi hedef host ve yönlendirme sonrası nihai host
//! [`EgressGate`] üzerinden sınanır; reddedilen istek [`ToolOutput::Denied`]
//! döner (retry edilemez politika reddi). `hermes-security` oturduğunda bu
//! kapı oradaki `EgressPolicy`'ye delege edilecektir (bkz. `egress` modülü).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use hermes_core::{
    RiskClass, Tool, ToolCall, ToolCategory, ToolDefinition, ToolExecContext, ToolOutput,
};
use serde_json::{Value, json};

use crate::egress::EgressGate;
use crate::error::{WebToolError, to_output};
use crate::html::html_to_text;
use crate::transport::{HttpTransport, MAX_PAGE_BYTES};
use crate::url::{ensure_http_scheme, host_of};

/// Varsayılan gövde bayt sınırı: 512 KiB.
pub const DEFAULT_MAX_BYTES: usize = 512 * 1024;

/// `timeout_ms` üst sınırı: 60 sn (executor bütçesinden bağımsız iç sınır).
pub const MAX_FETCH_TIMEOUT: Duration = Duration::from_secs(60);

/// `web_fetch` tool'u.
pub struct WebFetchTool {
    transport: Arc<dyn HttpTransport>,
    gate: Arc<dyn EgressGate>,
    definition: ToolDefinition,
}

impl WebFetchTool {
    /// Tool adı (`web_fetch`).
    pub const NAME: &'static str = "web_fetch";

    /// Aktarım + egress kapısı ile tool kurar.
    ///
    /// # Errors
    /// Şema üretimi başarısızsa (pratikte oluşmaz; sözleşme gereği).
    pub fn new(
        transport: Arc<dyn HttpTransport>,
        gate: Arc<dyn EgressGate>,
    ) -> Result<Self, hermes_core::CoreError> {
        let definition = ToolDefinition::new(
            Self::NAME,
            "Bir web sayfasını HTTP GET ile indirir; HTML'i düz metne indirger ve \
status/boyut/kesilme bilgisiyle döndürür. Yalnızca metin türleri kabul edilir.",
            json!({
                "type": "object",
                "properties": {
                    "url": {
                        "type": "string",
                        "description": "Fetch edilecek mutlak http/https URL'si."
                    },
                    "max_bytes": {
                        "type": "integer",
                        "description": "Gövde için en fazla bayt (varsayılan 524288, üst sınır 8388608)."
                    },
                    "raw_html": {
                        "type": "boolean",
                        "description": "true ise HTML metne indirgenmez; ham gövde döner (varsayılan false)."
                    }
                },
                "required": ["url"],
                "additionalProperties": false
            }),
        )?
        .with_category(ToolCategory::Web)
        .with_risk(RiskClass::ReadOnly)
        .with_read_only(true)
        .with_default_timeout(Some(Duration::from_secs(30)));
        Ok(Self {
            transport,
            gate,
            definition,
        })
    }

    /// İçerik türü metin ailesinde mi? (HTML/düz metin/JSON/XHTML/xml.)
    fn acceptable_content_type(content_type: Option<&str>) -> Result<(), WebToolError> {
        let Some(ct) = content_type else {
            return Ok(()); // başlık yoksa metin varsay
        };
        let media = ct
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let ok = media.starts_with("text/")
            || matches!(
                media.as_str(),
                "application/json"
                    | "application/xhtml+xml"
                    | "application/xml"
                    | "application/rss+xml"
                    | "application/atom+xml"
            );
        if ok {
            Ok(())
        } else {
            Err(WebToolError::UnsupportedContentType(media, ct.to_owned()))
        }
    }

    pub(crate) async fn execute(&self, input: Value) -> anyhow::Result<ToolOutput> {
        let Some(url) = input.get("url").and_then(Value::as_str) else {
            return Ok(ToolOutput::Err(
                "'url' alanı string olarak zorunludur".into(),
            ));
        };
        let max_bytes = input
            .get("max_bytes")
            .and_then(Value::as_u64)
            .map_or(DEFAULT_MAX_BYTES, |v| v.min(MAX_PAGE_BYTES as u64) as usize);
        let raw_html = input
            .get("raw_html")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        if let Err(err) = ensure_http_scheme(url) {
            return Ok(to_output(&err));
        }
        let Some(host) = host_of(url) else {
            return Ok(ToolOutput::Err(
                WebToolError::InvalidUrl(url.to_owned()).to_string(),
            ));
        };
        if !self.gate.allow_host(&host) {
            return Ok(ToolOutput::Denied(format!(
                "egress reddi: '{host}' bu oturumun ağ çıkış politikasında izinli değil"
            )));
        }

        let response = match self.transport.get_bounded(url, max_bytes).await {
            Ok(response) => response,
            Err(err) => return Ok(to_output(&err)),
        };

        // Yönlendirme hedefi başka bir host'a taşındıysa nihai host da kapıdan geçer.
        let final_host = host_of(&response.final_url).unwrap_or(host);
        if !self.gate.allow_host(&final_host) {
            return Ok(ToolOutput::Denied(format!(
                "egress reddi: yönlendirme '{final_host}' hedefine izinli değil"
            )));
        }

        if let Err(err) = Self::acceptable_content_type(response.content_type.as_deref()) {
            return Ok(to_output(&err));
        }

        let text = if raw_html {
            response.body.clone()
        } else if response
            .content_type
            .as_deref()
            .is_some_and(|ct| ct.starts_with("text/html"))
        {
            html_to_text(&response.body)
        } else {
            response.body.clone()
        };

        Ok(ToolOutput::ok_json(json!({
            "url": url,
            "final_url": response.final_url,
            "status": response.status,
            "content_type": response.content_type,
            "bytes": response.bytes,
            "truncated": response.truncated,
            "text": text,
        })))
    }
}

#[async_trait]
impl Tool for WebFetchTool {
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
    use crate::egress::{AllowAllGate, DenyAllGate, DomainGate};
    use crate::transport::BoundedResponse;
    use std::sync::Mutex;

    /// Sabit yanıtlı sahte taşıyıcı (offline).
    struct MockTransport {
        response: BoundedResponse,
        error: Option<WebToolError>,
        seen_urls: Mutex<Vec<String>>,
    }

    impl MockTransport {
        fn ok(body: &str, content_type: Option<&str>) -> Self {
            Self {
                response: BoundedResponse {
                    status: 200,
                    content_type: content_type.map(str::to_owned),
                    body: body.to_owned(),
                    truncated: false,
                    final_url: "https://example.org/".into(),
                    bytes: body.len(),
                },
                error: None,
                seen_urls: Mutex::new(Vec::new()),
            }
        }

        fn failing(err: WebToolError) -> Self {
            Self {
                response: BoundedResponse {
                    status: 200,
                    content_type: None,
                    body: String::new(),
                    truncated: false,
                    final_url: String::new(),
                    bytes: 0,
                },
                error: Some(err),
                seen_urls: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl HttpTransport for MockTransport {
        async fn get_bounded(
            &self,
            url: &str,
            _max_bytes: usize,
        ) -> Result<BoundedResponse, WebToolError> {
            if let Ok(mut seen) = self.seen_urls.lock() {
                seen.push(url.to_owned());
            }
            match &self.error {
                Some(err) => Err(err.clone()),
                None => Ok(self.response.clone()),
            }
        }
    }

    fn ctx() -> ToolExecContext {
        ToolExecContext::default()
    }

    fn call_args(json_text: &str) -> ToolCall {
        ToolCall::new("c1", WebFetchTool::NAME, json_text)
    }

    #[test]
    fn definition_pins_schema_and_metadata() {
        let tool = WebFetchTool::new(
            Arc::new(MockTransport::ok("", None)),
            Arc::new(AllowAllGate),
        )
        .unwrap();
        let def = tool.definition();
        assert_eq!(def.name, "web_fetch");
        assert_eq!(def.parameters["type"], "object");
        assert_eq!(def.parameters["required"][0], "url");
        assert!(def.read_only);
        assert!(matches!(def.risk, RiskClass::ReadOnly));
        assert!(matches!(def.category, ToolCategory::Web));
        // Kök nesne dışı girdi executor doğrulamasına takılır (sözleşme testi).
        let schema = def.parameters.clone();
        assert_eq!(
            hermes_tools::validate_input(&schema, &json!({})),
            Err(hermes_tools::ValidationError::MissingField("url".into()))
        );
    }

    #[tokio::test]
    async fn fetch_converts_html_to_text() -> anyhow::Result<()> {
        let html =
            "<html><head><title>t</title></head><body><p>Selam <b>dünya</b></p></body></html>";
        let tool = WebFetchTool::new(
            Arc::new(MockTransport::ok(html, Some("text/html; charset=utf-8"))),
            Arc::new(AllowAllGate),
        )?;
        let out = tool
            .call(&call_args(r#"{"url":"https://example.org/a"}"#), &ctx())
            .await?;
        match out {
            ToolOutput::Ok(value) => {
                assert_eq!(value["status"], 200);
                assert!(value["text"].as_str().unwrap().contains("Selam dünya"));
                assert!(!value["text"].as_str().unwrap().contains('<'));
            }
            other => panic!("Ok bekleniyordu, geldi: {other:?}"),
        }
        Ok(())
    }

    #[tokio::test]
    async fn egress_denied_host_maps_to_denied_output() -> anyhow::Result<()> {
        let tool = WebFetchTool::new(
            Arc::new(MockTransport::ok("x", None)),
            Arc::new(DomainGate::new(["allowed.example"])),
        )?;
        let out = tool
            .call(&call_args(r#"{"url":"https://evil.example/page"}"#), &ctx())
            .await?;
        match out {
            ToolOutput::Denied(reason) => assert!(reason.contains("egress reddi")),
            other => panic!("Denied bekleniyordu, geldi: {other:?}"),
        }
        Ok(())
    }

    #[tokio::test]
    async fn egress_default_is_deny_all() -> anyhow::Result<()> {
        let tool = WebFetchTool::new(
            Arc::new(MockTransport::ok("x", None)),
            Arc::new(DenyAllGate),
        )?;
        let out = tool
            .call(&call_args(r#"{"url":"https://example.org/"}"#), &ctx())
            .await?;
        assert!(
            matches!(out, ToolOutput::Denied(_)),
            "varsayılan kapalı olmalı"
        );
        Ok(())
    }

    #[tokio::test]
    async fn binary_content_type_is_rejected() -> anyhow::Result<()> {
        let tool = WebFetchTool::new(
            Arc::new(MockTransport::ok(
                "\x00\x01",
                Some("application/octet-stream"),
            )),
            Arc::new(AllowAllGate),
        )?;
        let out = tool
            .call(&call_args(r#"{"url":"https://example.org/bin"}"#), &ctx())
            .await?;
        match out {
            ToolOutput::Err(reason) => assert!(reason.contains("içerik türü")),
            other => panic!("Err bekleniyordu, geldi: {other:?}"),
        }
        Ok(())
    }

    #[tokio::test]
    async fn non_http_scheme_is_rejected() -> anyhow::Result<()> {
        let tool = WebFetchTool::new(
            Arc::new(MockTransport::ok("", None)),
            Arc::new(AllowAllGate),
        )?;
        for url in ["file:///etc/passwd", "javascript:1", "example.org"] {
            let call_text = serde_json::to_string(&json!({ "url": url })).unwrap();
            let out = tool.call(&call_args(&call_text), &ctx()).await?;
            assert!(matches!(out, ToolOutput::Err(_)), "{url} reddedilmeliydi");
        }
        Ok(())
    }

    #[tokio::test]
    async fn transport_error_maps_to_err_output() -> anyhow::Result<()> {
        let tool = WebFetchTool::new(
            Arc::new(MockTransport::failing(WebToolError::HttpStatus {
                status: 404,
                url: "https://example.org/404".into(),
            })),
            Arc::new(AllowAllGate),
        )?;
        let out = tool
            .call(&call_args(r#"{"url":"https://example.org/404"}"#), &ctx())
            .await?;
        match out {
            ToolOutput::Err(reason) => assert!(reason.contains("404")),
            other => panic!("Err bekleniyordu, geldi: {other:?}"),
        }
        Ok(())
    }

    #[tokio::test]
    async fn malformed_arguments_yield_err_not_panic() -> anyhow::Result<()> {
        let tool = WebFetchTool::new(
            Arc::new(MockTransport::ok("", None)),
            Arc::new(AllowAllGate),
        )?;
        // bozuk JSON
        let out = tool.call(&call_args("{bozuk"), &ctx()).await?;
        assert!(matches!(out, ToolOutput::Err(_)));
        // url yok
        let out = tool.call(&call_args("{}"), &ctx()).await?;
        assert!(matches!(out, ToolOutput::Err(_)));
        Ok(())
    }

    #[tokio::test]
    async fn raw_html_flag_skips_stripping() -> anyhow::Result<()> {
        let html = "<p>özel</p>";
        let tool = WebFetchTool::new(
            Arc::new(MockTransport::ok(html, Some("text/html"))),
            Arc::new(AllowAllGate),
        )?;
        let out = tool
            .call(
                &call_args(r#"{"url":"https://example.org/","raw_html":true}"#),
                &ctx(),
            )
            .await?;
        match out {
            ToolOutput::Ok(value) => assert_eq!(value["text"], html),
            other => panic!("Ok bekleniyordu, geldi: {other:?}"),
        }
        Ok(())
    }
}
