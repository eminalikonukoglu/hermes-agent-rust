//! Browser tool'ları: tek CDP bağlantısı üzerinde beş komut.
//!
//! Komut → risk sınıfı eşlemesi (görev sözleşmesi + docs/05 §7.3 tablosu):
//!
//! | Tool | Risk | read_only |
//! | --- | --- | --- |
//! | `browser_navigate` | Medium | false |
//! | `browser_evaluate` | High | false |
//! | `browser_extract_text` | ReadOnly | true |
//! | `browser_screenshot` | ReadOnly | true |
//! | `browser_close` | Low | false |
//!
//! Ortak iskelet: her `call` girdiyi ayrıştırır → keşif + WebSocket bağlantısı
//! açar → komut gövdesini çalıştırır → bağlantıyı düzgün kapatır ve
//! [`BrowserError`] hatalarını [`ToolOutput::Err`] gövdesine indirger.
//! Ayrıksama: şema reddi (`browser_navigate` URL politikası) `Denied` döner.
//!
//! URL savunması: `browser_navigate` yalnızca `http/https` kabul eder;
//! SSRF/private-IP ve URL politikası (`browser_url_policy` parity) Phase 2'de
//! `hermes-security` ile gelir (bkz. `lib.rs` entegrasyon notu).

use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use hermes_core::{
    RiskClass, Tool, ToolCall, ToolCategory, ToolDefinition, ToolExecContext, ToolOutput,
};
use serde_json::{Value, json};

use crate::cdp::{CdpConfig, CdpConnection, CdpTarget, discover_page_target};
use crate::error::BrowserError;

/// Browser tool'larının paylaşılan bağımlılıkları.
#[derive(Debug, Clone)]
pub struct BrowserDeps {
    /// CDP uç noktası (host/port/timeout).
    pub config: CdpConfig,
    /// Hedef keşfi için HTTP istemcisi (loopback `/json`).
    pub http: Arc<reqwest::Client>,
}

impl BrowserDeps {
    /// Keşif + WebSocket bağlantısı açar.
    async fn open(
        &self,
        cancel: tokio_util::sync::CancellationToken,
    ) -> Result<(CdpTarget, CdpConnection), BrowserError> {
        let target = discover_page_target(&self.config, self.http.clone()).await?;
        let connection = CdpConnection::connect(&target.ws_url, cancel).await?;
        Ok((target, connection))
    }
}

/// Paylaşılan şema parametreleri: her tool'un tanımı aynı sınayıcıyla
/// üretilir (sözleşme testi `definition_*` bloklarında doğrulanır).
fn object_schema(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false
    })
}

// ---------------------------------------------------------------------------
// browser_navigate
// ---------------------------------------------------------------------------

/// `browser_navigate`: sayfayı verilen URL'ye taşır (Medium risk).
pub struct NavigateTool {
    deps: BrowserDeps,
    definition: ToolDefinition,
}

impl NavigateTool {
    /// Tool adı.
    pub const NAME: &'static str = "browser_navigate";

    /// Bağımlılıklarla tool kurar.
    ///
    /// # Errors
    /// Şema üretimi başarısızsa (pratikte oluşmaz; sözleşme gereği).
    pub fn new(deps: BrowserDeps) -> Result<Self, hermes_core::CoreError> {
        let definition = ToolDefinition::new(
            Self::NAME,
            "Tarayıcıdaki geçerli sekmeyi verilen URL'ye taşır; yükleme sinyali \
(best-effort) beklendikten sonra hedef bilgisi döner.",
            object_schema(
                json!({
                    "url": {
                        "type": "string",
                        "description": "Gezilecek mutlak http/https URL'si (file:// ve diğer şemalar reddedilir)."
                    }
                }),
                &["url"],
            ),
        )?
        .with_category(ToolCategory::Browser)
        .with_risk(RiskClass::Medium)
        .with_read_only(false)
        .with_default_timeout(Some(std::time::Duration::from_secs(30)));
        Ok(Self { deps, definition })
    }

    async fn run(
        &self,
        connection: &mut CdpConnection,
        input: Value,
        deadline: Option<Instant>,
    ) -> Result<ToolOutput, BrowserError> {
        let Some(url) = input.get("url").and_then(Value::as_str) else {
            return Ok(ToolOutput::Err(
                "'url' alanı string olarak zorunludur".into(),
            ));
        };
        // Minimal URL savunması: yalnızca http/https (dosya/javascript reddi).
        let parsed =
            reqwest::Url::parse(url).map_err(|_| BrowserError::InvalidUrl(url.to_owned()))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Ok(ToolOutput::Denied(format!(
                "gezinme reddedildi: '{url}' şeması izinli değil (yalnızca http/https)"
            )));
        }

        connection
            .send_command("Page.enable", json!({}), deadline)
            .await?;
        let (result, loaded) = connection
            .send_command_awaiting_event(
                "Page.navigate",
                json!({ "url": url }),
                "Page.loadEventFired",
                deadline,
            )
            .await?;
        Ok(ToolOutput::ok_json(json!({
            "url": url,
            "frame_id": result.get("frameId").cloned().unwrap_or(Value::Null),
            "loader_id": result.get("loaderId").cloned().unwrap_or(Value::Null),
            "loaded": loaded,
        })))
    }
}

#[async_trait]
impl Tool for NavigateTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn call(&self, call: &ToolCall, ctx: &ToolExecContext) -> anyhow::Result<ToolOutput> {
        let input = match call.parse_arguments() {
            Ok(value) => value,
            Err(err) => return Ok(ToolOutput::Err(format!("geçersiz argüman JSON'u: {err}"))),
        };
        match self.deps.open(ctx.cancellation.clone()).await {
            Ok((_target, mut connection)) => {
                let result = self.run(&mut connection, input, ctx.deadline).await;
                connection.shutdown().await;
                Ok(result.unwrap_or_else(|err| ToolOutput::Err(err.to_string())))
            }
            Err(err) => Ok(ToolOutput::Err(err.to_string())),
        }
    }
}

// ---------------------------------------------------------------------------
// browser_evaluate
// ---------------------------------------------------------------------------

/// `browser_evaluate`: sayfada JavaScript çalıştırır (High risk).
pub struct EvaluateTool {
    deps: BrowserDeps,
    definition: ToolDefinition,
}

impl EvaluateTool {
    /// Tool adı.
    pub const NAME: &'static str = "browser_evaluate";

    /// Bağımlılıklarla tool kurar.
    ///
    /// # Errors
    /// Şema üretimi başarısızsa.
    pub fn new(deps: BrowserDeps) -> Result<Self, hermes_core::CoreError> {
        let definition = ToolDefinition::new(
            Self::NAME,
            "Geçerli sayfada bir JavaScript ifadesini çalıştırır ve değeri \
JSON'a çevirebilirse döndürür. High risk: onay akışına düşer.",
            object_schema(
                json!({
                    "expression": {
                        "type": "string",
                        "description": "Çalıştırılacak JavaScript ifadesi (tek ifade, awaitPromise yok)."
                    }
                }),
                &["expression"],
            ),
        )?
        .with_category(ToolCategory::Browser)
        .with_risk(RiskClass::High)
        .with_read_only(false)
        .with_default_timeout(Some(std::time::Duration::from_secs(30)));
        Ok(Self { deps, definition })
    }

    async fn run(
        &self,
        connection: &mut CdpConnection,
        input: Value,
        deadline: Option<Instant>,
    ) -> Result<ToolOutput, BrowserError> {
        let Some(expression) = input.get("expression").and_then(Value::as_str) else {
            return Ok(ToolOutput::Err(
                "'expression' alanı string olarak zorunludur".into(),
            ));
        };
        let result = connection
            .send_command(
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": false,
                }),
                deadline,
            )
            .await?;

        if let Some(exception) = result.get("exceptionDetails") {
            let text = exception
                .get("exception")
                .and_then(|e| e.get("description").or_else(|| e.get("value")))
                .and_then(Value::as_str)
                .or_else(|| exception.get("text").and_then(Value::as_str))
                .unwrap_or("bilinmeyen JS hatası");
            return Ok(ToolOutput::Err(format!("JS hatası: {text}")));
        }
        // decode_result zaten JSON-RPC zarfını açar; Runtime.evaluate
        // gövdesindeki "result" alanı RemoteObject'tir (tek seviye erişim).
        let remote = result.get("result").cloned().unwrap_or(Value::Null);
        Ok(ToolOutput::ok_json(json!({
            "type": remote.get("type").cloned().unwrap_or(json!("undefined")),
            "value": remote.get("value").cloned().unwrap_or(Value::Null),
        })))
    }
}

#[async_trait]
impl Tool for EvaluateTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn call(&self, call: &ToolCall, ctx: &ToolExecContext) -> anyhow::Result<ToolOutput> {
        let input = match call.parse_arguments() {
            Ok(value) => value,
            Err(err) => return Ok(ToolOutput::Err(format!("geçersiz argüman JSON'u: {err}"))),
        };
        match self.deps.open(ctx.cancellation.clone()).await {
            Ok((_target, mut connection)) => {
                let result = self.run(&mut connection, input, ctx.deadline).await;
                connection.shutdown().await;
                Ok(result.unwrap_or_else(|err| ToolOutput::Err(err.to_string())))
            }
            Err(err) => Ok(ToolOutput::Err(err.to_string())),
        }
    }
}

// ---------------------------------------------------------------------------
// browser_extract_text
// ---------------------------------------------------------------------------

/// `browser_extract_text`: sayfa metnini çıkarır (ReadOnly).
pub struct ExtractTextTool {
    deps: BrowserDeps,
    definition: ToolDefinition,
}

impl ExtractTextTool {
    /// Tool adı.
    pub const NAME: &'static str = "browser_extract_text";

    /// Bağımlılıklarla tool kurar.
    ///
    /// # Errors
    /// Şema üretimi başarısızsa.
    pub fn new(deps: BrowserDeps) -> Result<Self, hermes_core::CoreError> {
        let definition = ToolDefinition::new(
            Self::NAME,
            "Geçerli sayfanın görünür metnini (document.body.innerText) çıkarır.",
            object_schema(json!({}), &[]),
        )?
        .with_category(ToolCategory::Browser)
        .with_risk(RiskClass::ReadOnly)
        .with_read_only(true)
        .with_default_timeout(Some(std::time::Duration::from_secs(30)));
        Ok(Self { deps, definition })
    }

    async fn run(
        &self,
        connection: &mut CdpConnection,
        _input: Value,
        deadline: Option<Instant>,
    ) -> Result<ToolOutput, BrowserError> {
        let result = connection
            .send_command(
                "Runtime.evaluate",
                json!({
                    "expression": "document.body ? document.body.innerText : \"\"",
                    "returnByValue": true,
                }),
                deadline,
            )
            .await?;
        // Tek seviye: gövde.result.value (decode_result zarfı açtı).
        let text = result
            .get("result")
            .and_then(|r| r.get("value"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        Ok(ToolOutput::ok_json(json!({
            "length": text.chars().count(),
            "text": text,
        })))
    }
}

#[async_trait]
impl Tool for ExtractTextTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn call(&self, call: &ToolCall, ctx: &ToolExecContext) -> anyhow::Result<ToolOutput> {
        let input = match call.parse_arguments() {
            Ok(value) => value,
            Err(err) => return Ok(ToolOutput::Err(format!("geçersiz argüman JSON'u: {err}"))),
        };
        match self.deps.open(ctx.cancellation.clone()).await {
            Ok((_target, mut connection)) => {
                let result = self.run(&mut connection, input, ctx.deadline).await;
                connection.shutdown().await;
                Ok(result.unwrap_or_else(|err| ToolOutput::Err(err.to_string())))
            }
            Err(err) => Ok(ToolOutput::Err(err.to_string())),
        }
    }
}

// ---------------------------------------------------------------------------
// browser_screenshot
// ---------------------------------------------------------------------------

/// `browser_screenshot`: PNG ekran görüntüsü (base64) alır (ReadOnly).
pub struct ScreenshotTool {
    deps: BrowserDeps,
    definition: ToolDefinition,
}

impl ScreenshotTool {
    /// Tool adı.
    pub const NAME: &'static str = "browser_screenshot";

    /// Bağımlılıklarla tool kurar.
    ///
    /// # Errors
    /// Şema üretimi başarısızsa.
    pub fn new(deps: BrowserDeps) -> Result<Self, hermes_core::CoreError> {
        let definition = ToolDefinition::new(
            Self::NAME,
            "Geçerli sayfanın PNG ekran görüntüsünü base64 olarak döndürür.",
            object_schema(
                json!({
                    "quality": {
                        "type": "integer",
                        "description": "PNG için etkisiz; ileride format=jpeg için 0-100 (opsiyonel)."
                    }
                }),
                &[],
            ),
        )?
        .with_category(ToolCategory::Browser)
        .with_risk(RiskClass::ReadOnly)
        .with_read_only(true)
        .with_default_timeout(Some(std::time::Duration::from_secs(30)));
        Ok(Self { deps, definition })
    }

    async fn run(
        &self,
        connection: &mut CdpConnection,
        _input: Value,
        deadline: Option<Instant>,
    ) -> Result<ToolOutput, BrowserError> {
        let result = connection
            .send_command(
                "Page.captureScreenshot",
                json!({ "format": "png" }),
                deadline,
            )
            .await?;
        let data = result
            .get("data")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        // base64 uzunluğundan kaba boy tahmini (4n/3): metadata amaçlıdır.
        let approx_bytes = data.len() * 3 / 4;
        Ok(ToolOutput::ok_json(json!({
            "format": "png",
            "base64": data,
            "approx_bytes": approx_bytes,
        })))
    }
}

#[async_trait]
impl Tool for ScreenshotTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn call(&self, call: &ToolCall, ctx: &ToolExecContext) -> anyhow::Result<ToolOutput> {
        let input = match call.parse_arguments() {
            Ok(value) => value,
            Err(err) => return Ok(ToolOutput::Err(format!("geçersiz argüman JSON'u: {err}"))),
        };
        match self.deps.open(ctx.cancellation.clone()).await {
            Ok((_target, mut connection)) => {
                let result = self.run(&mut connection, input, ctx.deadline).await;
                connection.shutdown().await;
                Ok(result.unwrap_or_else(|err| ToolOutput::Err(err.to_string())))
            }
            Err(err) => Ok(ToolOutput::Err(err.to_string())),
        }
    }
}

// ---------------------------------------------------------------------------
// browser_close
// ---------------------------------------------------------------------------

/// `browser_close`: hedef sayfayı kapatır (Low risk).
pub struct CloseTool {
    deps: BrowserDeps,
    definition: ToolDefinition,
}

impl CloseTool {
    /// Tool adı.
    pub const NAME: &'static str = "browser_close";

    /// Bağımlılıklarla tool kurar.
    ///
    /// # Errors
    /// Şema üretimi başarısızsa.
    pub fn new(deps: BrowserDeps) -> Result<Self, hermes_core::CoreError> {
        let definition = ToolDefinition::new(
            Self::NAME,
            "Bağlı olduğu tarayıcı sekmesini (CDP sayfa hedefini) kapatır.",
            object_schema(json!({}), &[]),
        )?
        .with_category(ToolCategory::Browser)
        .with_risk(RiskClass::Low)
        .with_read_only(false)
        .with_default_timeout(Some(std::time::Duration::from_secs(15)));
        Ok(Self { deps, definition })
    }

    async fn run(
        &self,
        connection: &mut CdpConnection,
        _input: Value,
        deadline: Option<Instant>,
    ) -> Result<ToolOutput, BrowserError> {
        // Page.close hedefi kapatır; bağlantı sonrası düşürülür.
        let _result = connection
            .send_command("Page.close", json!({}), deadline)
            .await?;
        Ok(ToolOutput::ok_json(json!({ "closed": true })))
    }
}

#[async_trait]
impl Tool for CloseTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn call(&self, call: &ToolCall, ctx: &ToolExecContext) -> anyhow::Result<ToolOutput> {
        let input = match call.parse_arguments() {
            Ok(value) => value,
            Err(err) => return Ok(ToolOutput::Err(format!("geçersiz argüman JSON'u: {err}"))),
        };
        match self.deps.open(ctx.cancellation.clone()).await {
            Ok((_target, mut connection)) => {
                let result = self.run(&mut connection, input, ctx.deadline).await;
                connection.shutdown().await;
                Ok(result.unwrap_or_else(|err| ToolOutput::Err(err.to_string())))
            }
            Err(err) => Ok(ToolOutput::Err(err.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn deps(port: u16) -> BrowserDeps {
        BrowserDeps {
            config: CdpConfig::new(port),
            http: Arc::new(reqwest::Client::new()),
        }
    }

    /// Komut → risk tablosu sözleşmesi (görev: navigate=Medium, evaluate=High).
    #[test]
    fn risk_classes_match_contract() {
        for (port, name, risk, read_only) in [
            (9301, NavigateTool::NAME, RiskClass::Medium, false),
            (9302, EvaluateTool::NAME, RiskClass::High, false),
            (9303, ExtractTextTool::NAME, RiskClass::ReadOnly, true),
            (9304, ScreenshotTool::NAME, RiskClass::ReadOnly, true),
            (9305, CloseTool::NAME, RiskClass::Low, false),
        ] {
            let definition = match name {
                "browser_navigate" => NavigateTool::new(deps(port)).unwrap().definition().clone(),
                "browser_evaluate" => EvaluateTool::new(deps(port)).unwrap().definition().clone(),
                "browser_extract_text" => ExtractTextTool::new(deps(port))
                    .unwrap()
                    .definition()
                    .clone(),
                "browser_screenshot" => ScreenshotTool::new(deps(port))
                    .unwrap()
                    .definition()
                    .clone(),
                "browser_close" => CloseTool::new(deps(port)).unwrap().definition().clone(),
                other => panic!("bilinmeyen tool: {other}"),
            };
            assert_eq!(definition.name, name);
            assert_eq!(definition.risk, risk, "{name} risk sınıfı");
            assert_eq!(definition.read_only, read_only, "{name} read_only");
            assert!(matches!(definition.category, ToolCategory::Browser));
            assert_eq!(definition.parameters["type"], "object");
        }
    }

    #[test]
    fn schemas_declare_required_fields() {
        let navigate = NavigateTool::new(deps(9321)).unwrap();
        assert_eq!(navigate.definition().parameters["required"][0], "url");
        let evaluate = EvaluateTool::new(deps(9322)).unwrap();
        assert_eq!(
            evaluate.definition().parameters["required"][0],
            "expression"
        );
        // Parametresiz tool'lar boş required taşır.
        let extract = ExtractTextTool::new(deps(9323)).unwrap();
        assert_eq!(extract.definition().parameters["required"], json!([]));
    }
}
