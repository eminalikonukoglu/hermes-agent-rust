//! Fake CDP sunucusu ve uçtan uca tool testleri — GERÇEK CHROME GEREKTİRMEZ.
//!
//! Sunucu: tokio `TcpListener` üzerinde (1) `/json` HTTP keşif yanıtı,
//! (2) WebSocket upgrade (`tokio-tungstenite::accept_async`) ve (3) senaryolu
//! JSON-RPC yanıt/olay üretimi. Her test kendi sahte sunucusunu açar;
//! ağ trafiği yalnızca loopback üzerindedir (offline sözleşme).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::sync::Arc;

use futures_util::{SinkExt, StreamExt};
use hermes_core::{Tool, ToolCall, ToolExecContext, ToolOutput};
use hermes_tool_browser::{BrowserDeps, CdpConfig};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

/// Senaryolu yanıt: komut öncesi/sonrası olaylar + komut sonucu.
#[derive(Clone)]
struct ScriptedReply {
    /// Yanıttan ÖNCE gönderilecek id'siz olaylar (çerçeveleme karışıklığı testi).
    events_before: Vec<String>,
    result: Value,
    /// Yanıttan SONRA gönderilecek id'siz olaylar (örn. Page.loadEventFired).
    events: Vec<String>,
}

/// Komut → senaryo eşlemesi.
type Script = Arc<HashMap<String, ScriptedReply>>;

/// Standart senaryo: navigate/evaluate/extract/screenshot/close hepsi yanıt verir;
/// navigate sonrası `Page.loadEventFired` olayı gönderilir.
fn standard_script() -> Script {
    Arc::new(HashMap::from([
        (
            "Page.enable".to_owned(),
            ScriptedReply {
                events_before: vec![],
                result: json!({}),
                events: vec![],
            },
        ),
        (
            "Page.navigate".to_owned(),
            ScriptedReply {
                events_before: vec![],
                result: json!({"frameId": "F-1", "loaderId": "L-1"}),
                events: vec!["Page.loadEventFired".to_owned()],
            },
        ),
        (
            "Runtime.evaluate".to_owned(),
            ScriptedReply {
                events_before: vec![],
                result: json!({"result": {"type": "string", "value": "metin"}}),
                events: vec![],
            },
        ),
        (
            "Page.captureScreenshot".to_owned(),
            ScriptedReply {
                events_before: vec![],
                result: json!({"data": "UE5HYmFzZTY0"}),
                events: vec![],
            },
        ),
        (
            "Page.close".to_owned(),
            ScriptedReply {
                events_before: vec![],
                result: json!({}),
                events: vec![],
            },
        ),
    ]))
}

/// Sunucu elini tutar (test sonunda drop → listener kapanır).
struct FakeCdp {
    port: u16,
}

impl FakeCdp {
    /// Sahte CDP sunucusunu başlatır ve portunu döndürür.
    async fn start(script: Script) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(serve(listener, script, port));
        Self { port }
    }

    fn deps(&self) -> BrowserDeps {
        BrowserDeps {
            config: CdpConfig::new(self.port),
            http: Arc::new(reqwest::Client::new()),
        }
    }
}

/// Sunucu döngüsü: önce HTTP başlıkları okunur; WebSocket upgrade ise
/// tungstenite'e devredilir, `/json*` istekleri ise yanıtlanır.
async fn serve(listener: TcpListener, script: Script, port: u16) {
    while let Ok((stream, _addr)) = listener.accept().await {
        let script = script.clone();
        tokio::spawn(handle_conn(stream, script, port));
    }
}

async fn handle_conn(stream: tokio::net::TcpStream, script: Script, port: u16) {
    let mut stream = stream;
    // İstek başlıklarını peek ile oku (tüketmeden): WebSocket upgrade'de
    // handshake'i tungstenite'in kendisi yapacak ve isteği kendi okuyacak.
    let headers = loop {
        let mut buf = [0u8; 8192];
        let peeked = match stream.peek(&mut buf).await {
            Ok(peeked) => peeked,
            Err(_) => return,
        };
        if peeked >= 4 && buf[..peeked].windows(4).any(|w| w == b"\r\n\r\n") {
            break String::from_utf8_lossy(&buf[..peeked]).to_string();
        }
        if peeked == buf.len() {
            return; // başlıklar aşırı uzun: terk et
        }
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    };
    let request_line = headers.lines().next().unwrap_or_default().to_string();
    let path = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or_default()
        .to_string();
    let is_upgrade = headers.to_ascii_lowercase().contains("upgrade: websocket");

    if is_upgrade && path.starts_with("/devtools/page/") {
        let mut ws = match tokio_tungstenite::accept_async(stream).await {
            Ok(ws) => ws,
            Err(_) => return,
        };
        // Senaryolu mesaj döngüsü.
        while let Some(Ok(message)) = ws.next().await {
            let Message::Text(text) = message else {
                continue;
            };
            let Ok(request) = serde_json::from_str::<Value>(text.as_str()) else {
                continue;
            };
            let id = request.get("id").cloned().unwrap_or(json!(0));
            let method = request
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let Some(reply) = script.get(&method) else {
                // Senaryoda yok: JSON-RPC hatası döndür (negatif yol testi).
                let error = json!({"id": id, "error": {"message": "bilinmeyen komut"}});
                let _ = ws.send(Message::text(error.to_string())).await;
                continue;
            };
            for event in &reply.events_before {
                let event = json!({"method": event, "params": {}});
                if ws.send(Message::text(event.to_string())).await.is_err() {
                    return;
                }
            }
            let response = json!({"id": id, "result": reply.result});
            if ws.send(Message::text(response.to_string())).await.is_err() {
                return;
            }
            for event in &reply.events {
                let event = json!({"method": event, "params": {}});
                if ws.send(Message::text(event.to_string())).await.is_err() {
                    return;
                }
            }
        }
    } else if path == "/json" || path.starts_with("/json?") {
        // Hedef listesi: tek sayfa hedefi (kendimize işaret eden ws URL'si).
        // İsteği tüketip yanıtı yaz (upgrade olmayan yolda read güvenli).
        let mut drain = [0u8; 8192];
        let _ = stream.read(&mut drain).await;
        let targets = json!([
            {
                "id": "T-1",
                "type": "page",
                "url": "about:blank",
                "title": "fake",
                "webSocketDebuggerUrl": format!("ws://127.0.0.1:{port}/devtools/page/T-1")
            }
        ]);
        let body = targets.to_string();
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.flush().await;
    } else {
        let mut drain = [0u8; 8192];
        let _ = stream.read(&mut drain).await;
        let response = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let _ = stream.write_all(response.as_bytes()).await;
    }
}

fn ctx() -> ToolExecContext {
    ToolExecContext::default()
}

async fn call_tool(tool: &dyn Tool, name: &str, args: &Value) -> anyhow::Result<ToolOutput> {
    tool.call(&ToolCall::new("c-test", name, args.to_string()), &ctx())
        .await
}

// ---------------------------------------------------------------------------
// Testler
// ---------------------------------------------------------------------------

#[tokio::test]
async fn navigate_happy_path_with_load_event() -> anyhow::Result<()> {
    let fake = FakeCdp::start(standard_script()).await;
    let tool = hermes_tool_browser::NavigateTool::new(fake.deps())?;
    let out = call_tool(
        &tool,
        "browser_navigate",
        &json!({"url": "https://ornek.test/sayfa"}),
    )
    .await?;
    match out {
        ToolOutput::Ok(value) => {
            assert_eq!(value["frame_id"], "F-1");
            assert_eq!(value["loader_id"], "L-1");
            assert_eq!(value["loaded"], true, "loadEventFired senaryodan gelmeli");
            assert_eq!(value["url"], "https://ornek.test/sayfa");
        }
        other => panic!("Ok bekleniyordu, geldi: {other:?}"),
    }
    Ok(())
}

#[tokio::test]
async fn navigate_rejects_non_http_schemes() -> anyhow::Result<()> {
    let fake = FakeCdp::start(standard_script()).await;
    let tool = hermes_tool_browser::NavigateTool::new(fake.deps())?;
    for url in ["file:///C:/Windows", "javascript:alert(1)", "ftp://x.test"] {
        let out = call_tool(&tool, "browser_navigate", &json!({"url": url})).await?;
        match out {
            ToolOutput::Denied(reason) => assert!(reason.contains("reddedildi"), "{url}"),
            other => panic!("Denied bekleniyordu ({url}), geldi: {other:?}"),
        }
    }
    Ok(())
}

#[tokio::test]
async fn evaluate_returns_value_and_maps_js_errors() -> anyhow::Result<()> {
    let fake = FakeCdp::start(standard_script()).await;
    let tool = hermes_tool_browser::EvaluateTool::new(fake.deps())?;
    let out = call_tool(&tool, "browser_evaluate", &json!({"expression": "1+1"})).await?;
    match out {
        ToolOutput::Ok(value) => {
            assert_eq!(value["type"], "string");
            assert_eq!(value["value"], "metin");
        }
        other => panic!("Ok bekleniyordu, geldi: {other:?}"),
    }

    // JS istisnası → Err gövdesi.
    let error_script: Script = Arc::new(HashMap::from([(
        "Runtime.evaluate".to_owned(),
        ScriptedReply {
            events_before: vec![],
            result: json!({"exceptionDetails": {"text": "Uncaught", "exception": {"description": "ReferenceError: x"}}}),
            events: vec![],
        },
    )]));
    let fake_err = FakeCdp::start(error_script).await;
    let tool_err = hermes_tool_browser::EvaluateTool::new(fake_err.deps())?;
    let out = call_tool(&tool_err, "browser_evaluate", &json!({"expression": "x"})).await?;
    match out {
        ToolOutput::Err(reason) => assert!(reason.contains("ReferenceError"), "{reason}"),
        other => panic!("Err bekleniyordu, geldi: {other:?}"),
    }
    Ok(())
}

#[tokio::test]
async fn extract_text_returns_inner_text() -> anyhow::Result<()> {
    let fake = FakeCdp::start(standard_script()).await;
    let tool = hermes_tool_browser::ExtractTextTool::new(fake.deps())?;
    let out = call_tool(&tool, "browser_extract_text", &json!({})).await?;
    match out {
        ToolOutput::Ok(value) => {
            assert_eq!(value["text"], "metin");
            assert_eq!(value["length"], 5);
        }
        other => panic!("Ok bekleniyordu, geldi: {other:?}"),
    }
    Ok(())
}

#[tokio::test]
async fn screenshot_returns_base64_payload() -> anyhow::Result<()> {
    let fake = FakeCdp::start(standard_script()).await;
    let tool = hermes_tool_browser::ScreenshotTool::new(fake.deps())?;
    let out = call_tool(&tool, "browser_screenshot", &json!({})).await?;
    match out {
        ToolOutput::Ok(value) => {
            assert_eq!(value["format"], "png");
            assert_eq!(value["base64"], "UE5HYmFzZTY0");
            assert!(value["approx_bytes"].as_u64().unwrap() > 0);
        }
        other => panic!("Ok bekleniyordu, geldi: {other:?}"),
    }
    Ok(())
}

#[tokio::test]
async fn close_reports_closed() -> anyhow::Result<()> {
    let fake = FakeCdp::start(standard_script()).await;
    let tool = hermes_tool_browser::CloseTool::new(fake.deps())?;
    let out = call_tool(&tool, "browser_close", &json!({})).await?;
    match out {
        ToolOutput::Ok(value) => assert_eq!(value["closed"], true),
        other => panic!("Ok bekleniyordu, geldi: {other:?}"),
    }
    Ok(())
}

#[tokio::test]
async fn cdp_rpc_error_maps_to_err_output() -> anyhow::Result<()> {
    // Senaryoda olmayan komut → fake sunucu JSON-RPC error döndürür.
    let empty_script: Script = Arc::new(HashMap::new());
    let fake = FakeCdp::start(empty_script).await;
    let tool = hermes_tool_browser::CloseTool::new(fake.deps())?;
    let out = call_tool(&tool, "browser_close", &json!({})).await?;
    match out {
        ToolOutput::Err(reason) => assert!(reason.contains("bilinmeyen komut"), "{reason}"),
        other => panic!("Err bekleniyordu, geldi: {other:?}"),
    }
    Ok(())
}

#[tokio::test]
async fn connection_refused_maps_to_err_output() -> anyhow::Result<()> {
    // Kapanmış bir portu dinleyen sunucu yok: keşif arızası.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let deps = BrowserDeps {
        config: CdpConfig::new(port),
        http: Arc::new(reqwest::Client::new()),
    };
    let tool = hermes_tool_browser::NavigateTool::new(deps)?;
    let out = call_tool(&tool, "browser_navigate", &json!({"url": "https://x.test"})).await?;
    match out {
        ToolOutput::Err(reason) => assert!(reason.contains("keşfi"), "{reason}"),
        other => panic!("Err bekleniyordu, geldi: {other:?}"),
    }
    Ok(())
}

#[tokio::test]
async fn no_page_target_maps_to_err_output() -> anyhow::Result<()> {
    // /json boş liste döner: NoPageTarget.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let mut stream = stream;
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf).await;
            let body = "[]";
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes()).await;
        }
    });
    let deps = BrowserDeps {
        config: CdpConfig::new(port),
        http: Arc::new(reqwest::Client::new()),
    };
    let tool = hermes_tool_browser::ExtractTextTool::new(deps)?;
    let out = call_tool(&tool, "browser_extract_text", &json!({})).await?;
    match out {
        ToolOutput::Err(reason) => assert!(reason.contains("bulunamadı"), "{reason}"),
        other => panic!("Err bekleniyordu, geldi: {other:?}"),
    }
    Ok(())
}

#[tokio::test]
async fn malformed_arguments_yield_err_not_panic() -> anyhow::Result<()> {
    let fake = FakeCdp::start(standard_script()).await;
    let tool = hermes_tool_browser::NavigateTool::new(fake.deps())?;
    let out = tool
        .call(&ToolCall::new("c", "browser_navigate", "{bozuk"), &ctx())
        .await?;
    assert!(matches!(out, ToolOutput::Err(_)));
    let out = tool
        .call(&ToolCall::new("c", "browser_navigate", "{}"), &ctx())
        .await?;
    assert!(matches!(out, ToolOutput::Err(_)));
    Ok(())
}

#[tokio::test]
async fn json_rpc_framing_matches_ids_under_noise() -> anyhow::Result<()> {
    // Karışıklık senaryosu: sunucu yanıttan ÖNCE id'siz olay gönderir;
    // istemci doğru id'yi seçmeli (çerçeveleme sözleşmesi).
    let script: Script = Arc::new(HashMap::from([(
        "Page.close".to_owned(),
        ScriptedReply {
            events_before: vec![
                "Noise.unsolicited".to_owned(),
                "Page.frameStartedLoading".to_owned(),
            ],
            result: json!({"ok": true}),
            events: vec![],
        },
    )]));
    let fake = FakeCdp::start(script).await;
    let tool = hermes_tool_browser::CloseTool::new(fake.deps())?;
    let out = call_tool(&tool, "browser_close", &json!({})).await?;
    match out {
        ToolOutput::Ok(value) => assert_eq!(value["closed"], true),
        other => panic!("Ok bekleniyordu, geldi: {other:?}"),
    }
    Ok(())
}
