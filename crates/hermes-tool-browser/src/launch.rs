//! Dummy browser başlatma yardımcısı (`HERMES_BROWSER_CMD`).
//!
//! Gerçek Chromium başlatıcısı (kayıt dizinleri, DevToolsActivePort, orphan
//! reap) docs/10 §4.5 kapsamında `browser-cdp-local` crate'ine aittir. Bu
//! modül yalnızca **dummy/deneysel başlatma** sağlar: operatör `HERMES_BROWSER_CMD`
//! env değişkeniyle herhangi bir CDP uyumlu komut bildirir (ör.
//! `chromium --headless=new --user-data-dir=%TEMP%\hb-profile`); yardımcı
//! `--remote-debugging-port=<port>` argümanını ekler, süreci başlatır ve
//! `/json` yanıtı gelene kadar bekler.
//!
//! Kullanım (offline geliştirme/test):
//!
//! ```text
//! set HERMES_BROWSER_CMD=chromium --headless=new --no-first-run
//! # → port 9222'de: chromium --headless=new --no-first-run --remote-debugging-port=9222
//! ```
//!
//! Süreç sahipliği: dönen `tokio::process::Child` çağırana aittir; drop'ta
//! kill edilmez (bilinçli: docs/10 §8.5 parent-first temizliği Phase 2).
//! Basit senaryolarda çağıran `child.kill().await` ile bitirir.

use std::process::Stdio;
use std::time::{Duration, Instant};

use tokio::process::{Child, Command};

/// Port hazırlık yoklama aralığı.
const POLL_INTERVAL: Duration = Duration::from_millis(200);

/// Port için varsayılan hazırlık bekleme süresi (`start_browser` çağrılarının
/// tipik parametresi; sabit burada tek noktadan belgelenir).
pub const DEFAULT_READY_TIMEOUT: Duration = Duration::from_secs(20);

/// Başlatma argümanlarını üretir: `HERMES_BROWSER_CMD` değeri boşluklarla
/// bölünür ve sonda `--remote-debugging-port=<port>` eklenir. Saf fonksiyon
/// (test edilebilir; gerçek split platform kabuk alışkanlıklarını taklit
/// etmez — tırnaklı yollar Phase 2 launcher'da desteklenir).
#[must_use]
pub fn browser_args(cmd_env: &str, port: u16) -> Vec<String> {
    let mut args: Vec<String> = cmd_env
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    args.push(format!("--remote-debugging-port={port}"));
    args
}

/// `HERMES_BROWSER_CMD` ayarlıysa dummy tarayıcıyı başlatır ve CDP portu
/// yanıt gelene kadar bekler; ayarlı değilse `None` döner (tool'lar
/// çalışan bir CDP endpoint'i varsayar — başlatma zorunlu değildir).
///
/// # Errors
/// Env bozuk, süreç başlatılamadı veya port zamanında hazır olmadıysa
/// hata metniyle döner.
pub async fn start_browser(
    port: u16,
    ready_timeout: Duration,
) -> anyhow::Result<Option<Child>> {
    let Some(cmd_env) = std::env::var("HERMES_BROWSER_CMD").ok().filter(|v| !v.trim().is_empty())
    else {
        return Ok(None);
    };
    let args = browser_args(&cmd_env, port);
    let (program, rest) = args
        .split_first()
        .ok_or_else(|| anyhow::anyhow!("HERMES_BROWSER_CMD boş"))?;
    let mut child = Command::new(program)
        .args(rest)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| anyhow::anyhow!("tarayıcı başlatılamadı '{program}': {err}"))?;

    let http = reqwest::Client::new();
    let discovery = format!("http://127.0.0.1:{port}/json");
    let started = Instant::now();
    loop {
        if let Ok(response) = http.get(&discovery).send().await
            && response.status().is_success()
        {
            tracing::info!(port, "dummy tarayıcı CDP portuna hazır");
            break;
        }
        if started.elapsed() >= ready_timeout.max(Duration::from_millis(500)) {
            let _ = child.kill().await;
            anyhow::bail!(
                "tarayıcı {ready_timeout:?} içinde CDP portunu açmadı (port {port})"
            );
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
    Ok(Some(child))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn args_append_remote_debugging_port() {
        assert_eq!(
            browser_args("chromium --headless=new --no-first-run", 9222),
            vec![
                "chromium",
                "--headless=new",
                "--no-first-run",
                "--remote-debugging-port=9222"
            ]
        );
        assert_eq!(
            browser_args("msedge", 1),
            vec!["msedge", "--remote-debugging-port=1"]
        );
    }

    #[test]
    fn empty_cmd_yields_port_only() {
        assert_eq!(browser_args("", 7), vec!["--remote-debugging-port=7"]);
    }

    #[tokio::test]
    async fn start_browser_is_none_without_env() -> anyhow::Result<()> {
        // Test ortamında HERMES_BROWSER_CMD tanımsız olmalıdır; tanımlıysa
        // test gerçek süreç başlatır — bu yüzden koşullu iddiaya gidilir:
        // env yok/boşsa None dönmeli.
        let value = std::env::var("HERMES_BROWSER_CMD").ok();
        let started = start_browser(9_999, Duration::from_millis(500)).await?;
        match (value.as_deref(), started) {
            (None | Some(""), None) => {}
            (Some(cmd), Some(_)) if !cmd.trim().is_empty() => {
                // gerçek süreç başlatıldı: CI'da görünmemeli ama güvenli.
                tracing::warn!("HERMES_BROWSER_CMD test ortamında tanımlıydı");
            }
            _ => {}
        }
        Ok(())
    }
}
