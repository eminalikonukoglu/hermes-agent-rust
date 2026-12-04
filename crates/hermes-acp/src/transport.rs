//! ACP JSONL taşıma katmanı: satır-tabanlı çift yönlü kanal sözleşmesi ve
//! somutlaştırmalar (stdio + in-process çift).
//!
//! `hermes-mcp::transport` ile **bilinçli ikizdir** (ortak jsonrpc/transport
//! crate'ine v1'de terfi edebilir; bkz. crate dokümanı). Taşıyıcı yalnızca
//! satır taşır; ACP anlamları üst katmanlarda yaşar. Satır sonu `\n`;
//! `send_line` yeni satırı kendisi ekler. Boş satırlar tüketiciye
//! iletilmez.

use async_trait::async_trait;
use std::io;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::Mutex;
use tracing::warn;

/// Satır-JSONL taşıyıcı sözleşmesi (istemci ve sunucu ortak kullanır).
#[async_trait]
pub trait Transport: Send + Sync {
    /// Bir satır yazar: gövdeye `\n` ekler ve akışı boşaltır.
    ///
    /// # Hatalar
    /// Altta yatan G/Ç hatası (ör. alıcı kapandı).
    async fn send_line(&self, line: &str) -> io::Result<()>;

    /// Sıradaki boş olmayan satırı okur. `None` akışın kapandığını gösterir.
    async fn read_line(&self) -> Option<String>;
}

/// Stdio taşıyıcı: tokio G/Ç yarıları üzerinde satır çerçeveleme.
///
/// Okuma yarısı [`BufReader`] + tokio `Mutex` ile serileştirilir; yazma yarısı
/// kendi kilidiyledir. IDE sürecinin stdio'su ya da test boruları kabul edilir.
pub struct StdioTransport {
    input: Mutex<BufReader<Box<dyn AsyncRead + Unpin + Send>>>,
    output: Mutex<Box<dyn AsyncWrite + Unpin + Send>>,
}

impl StdioTransport {
    /// Verilen okuma/yazma yarılarından taşıyıcı kurar.
    #[must_use]
    pub fn new(
        input: impl AsyncRead + Unpin + Send + 'static,
        output: impl AsyncWrite + Unpin + Send + 'static,
    ) -> Self {
        Self {
            input: Mutex::new(BufReader::new(Box::new(input))),
            output: Mutex::new(Box::new(output)),
        }
    }

    /// Sürecin standart giriş/çıkışından taşıyıcı kurar (`serve_stdio`
    /// kullanır; IDE, süreci kendisi başlatıp stdio'yu pipe'lar).
    #[must_use]
    pub fn for_current_process() -> Self {
        Self::new(tokio::io::stdin(), tokio::io::stdout())
    }
}

#[async_trait]
impl Transport for StdioTransport {
    async fn send_line(&self, line: &str) -> io::Result<()> {
        let mut output = self.output.lock().await;
        output.write_all(line.as_bytes()).await?;
        output.write_all(b"\n").await?;
        output.flush().await
    }

    async fn read_line(&self) -> Option<String> {
        let mut input = self.input.lock().await;
        loop {
            let mut buffer = String::new();
            match input.read_line(&mut buffer).await {
                Ok(0) => return None,
                Ok(_) => {
                    // Satır sonunu görmeden biten parça (EOF'ta yarımlı kalan
                    // son satır) tamamlanmamış çerçevedir: çöpe gider.
                    if !buffer.ends_with('\n') {
                        return None;
                    }
                    let trimmed = buffer.trim_end_matches(['\r', '\n']);
                    if trimmed.trim().is_empty() {
                        // Yalnız boşluk içeren satır: gürültü, atla.
                        continue;
                    }
                    return Some(trimmed.to_owned());
                }
                Err(err) => {
                    warn!(error = %err, "stdio taşıyıcı okuma hatası; akış kapatılıyor");
                    return None;
                }
            }
        }
    }
}

/// In-process taşıyıcı: iki uç tokio `mpsc` kanallarıyla bağlıdır (testler ve
/// aynı süreç içi çiftler için).
#[derive(Debug)]
pub struct InProcessTransport {
    sender: tokio::sync::mpsc::Sender<String>,
    receiver: Mutex<tokio::sync::mpsc::Receiver<String>>,
}

/// Birbirine bağlı iki in-process taşıyıcı ucu döndürür: ilk uçta
/// `send_line` yaptığınız satır ikinci uçta `read_line` ile gelir (ve tersi).
#[must_use]
pub fn in_process_pair(capacity: usize) -> (InProcessTransport, InProcessTransport) {
    // Kanal 1: ilk ucun yazdığı satırlar ikinci ucun alıcısına akar.
    let (to_second, from_first) = tokio::sync::mpsc::channel(capacity);
    // Kanal 2: ikinci ucun yazdığı satırlar ilk ucun alıcısına akar.
    let (to_first, from_second) = tokio::sync::mpsc::channel(capacity);
    (
        InProcessTransport {
            sender: to_second,
            receiver: Mutex::new(from_second),
        },
        InProcessTransport {
            sender: to_first,
            receiver: Mutex::new(from_first),
        },
    )
}

#[async_trait]
impl Transport for InProcessTransport {
    async fn send_line(&self, line: &str) -> io::Result<()> {
        self.sender
            .send(line.to_owned())
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "karşı uç kapandı"))
    }

    async fn read_line(&self) -> Option<String> {
        let mut receiver = self.receiver.lock().await;
        loop {
            match receiver.recv().await {
                Some(line) => {
                    let trimmed = line.trim_end_matches(['\r', '\n']);
                    if trimmed.trim().is_empty() {
                        // Yalnız boşluk içeren satır: gürültü, atla.
                        continue;
                    }
                    return Some(trimmed.to_owned());
                }
                None => return None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use tokio::io::duplex;

    #[tokio::test]
    async fn stdio_transport_frames_lines_over_duplex_pipe() {
        let (client_io, server_io) = duplex(1024);
        let (client_read, client_write) = tokio::io::split(client_io);
        let (server_read, server_write) = tokio::io::split(server_io);
        let client_side = StdioTransport::new(client_read, client_write);
        let server_side = StdioTransport::new(server_read, server_write);

        client_side
            .send_line(r#"{"method":"session/new"}"#)
            .await
            .unwrap();
        let line = server_side.read_line().await.unwrap();
        assert_eq!(line, r#"{"method":"session/new"}"#);

        server_side
            .send_line(r#"{"sessionId":"s1"}"#)
            .await
            .unwrap();
        let line = client_side.read_line().await.unwrap();
        assert_eq!(line, r#"{"sessionId":"s1"}"#);
    }

    #[tokio::test]
    async fn stdio_transport_skips_blank_lines_and_handles_crlf() {
        let (mut writer, reader) = duplex(256);
        writer
            .write_all(b"{'cr':1}\r\n\n{\"json\":1}\n{\"partial\":")
            .await
            .unwrap();
        drop(writer);

        let transport = StdioTransport::new(reader, tokio::io::sink());
        let line = transport.read_line().await.unwrap();
        assert_eq!(line, "{'cr':1}");
        let line = transport.read_line().await.unwrap();
        assert_eq!(line, r#"{"json":1}"#);
        assert_eq!(transport.read_line().await, None);
    }

    #[tokio::test]
    async fn in_process_pair_is_bidirectional() {
        let (a, b) = in_process_pair(4);
        a.send_line("prompt").await.unwrap();
        assert_eq!(b.read_line().await.unwrap(), "prompt");
        b.send_line(r#"{"update":"done"}"#).await.unwrap();
        assert_eq!(a.read_line().await.unwrap(), r#"{"update":"done"}"#);

        drop(a);
        assert!(b.send_line("ölü hat").await.is_err());
        assert_eq!(b.read_line().await, None);
    }
}
