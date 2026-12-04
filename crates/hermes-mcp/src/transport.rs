//! JSONL taşıma katmanı: satır-tabanlı çift yönlü kanal sözleşmesi ve
//! somutlaştırmalar (stdio + in-process çift).
//!
//! Taşıyıcı yalnızca **satır** taşır; JSON-RPC/MCP anlamları üst katmanlarda
//! ([`crate::rpc`], [`crate::client`], [`crate::server`]) yaşar. Satır sonu
//! `\n`'dir; `send_line` yeni satırı kendisi ekler ve akışı boşaltır. Boş
//! satırlar tüketiciye iletilmez (çerçeveleme gürültüsüne karşı savunma).

use async_trait::async_trait;
use std::io;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::Child;
use tokio::sync::Mutex;
use tracing::warn;

/// Satır-JSONL taşıyıcı sözleşmesi (istemci ve sunucu ortak kullanır).
///
/// Uygulamalar eşzamanlı okuma+yazmayı desteklemek zorundadır: okuma yarısı
/// ile yazma yarısı aynı anda çağrılabilir. Okuma tarafındaki G/Ç hatası
/// `None`'a indirgenir — ölü bağlantı için hata ayrımı v0'da gereksizdir.
#[async_trait]
pub trait Transport: Send + Sync {
    /// Bir satır yazar: gövdeye `\n` ekler ve akışı boşaltır.
    ///
    /// # Hatalar
    /// Altta yatan G/Ç hatası (ör. alıcı kapandı).
    async fn send_line(&self, line: &str) -> io::Result<()>;

    /// Sıradaki boş olmayan satırı okur. `None` akışın kapandığını (EOF ya da
    /// G/Ç hatası) gösterir.
    async fn read_line(&self) -> Option<String>;
}

/// Stdio taşıyıcı: tokio süreç G/Ç yarısı çifti üzerinde satır çerçeveleme.
///
/// Okuma yarısı [`BufReader`] ile sarılıdır (kısmi satır tamponu okumalar
/// arasında korunur) ve tokio `Mutex` altında serileştirilir; yazma yarısı
/// kendi kilidiyledir. Alt process stdin/stdout'u [`StdioTransport::for_child`]
/// ile devralınır; testler ve yerleşik kullanım için rastgele `AsyncRead`/
/// `AsyncWrite` yarısı kabul edilir.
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

    /// Piped stdin/stdout'u devralır ve taşıyıcıyı kurar; `Child` geri döner
    /// (süreç yönetimi — kill/wait — çağıranın sorumluluğundadır).
    ///
    /// # Hatalar
    /// Süreç `stdin` ya da `stdout` piped olarak başlatılmamışsa G/Ç hatası.
    pub fn for_child(mut child: Child) -> io::Result<(Self, Child)> {
        let input = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "stdout piped değil"))?;
        let output = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "stdin piped değil"))?;
        Ok((Self::new(input, output), child))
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
                // EOF: akış kapandı.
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

/// In-process taşıyıcı: iki uç birbirine tokio `mpsc` kanallarıyla bağlıdır.
///
/// Aynı süreç içindeki istemci-sunucu çiftleri ve offline testler için
/// tasarlandı (ADR-0002 backpressure kuralı: kanal sınırlıdır, yavaş tüketici
/// göndereni tempo tutar).
#[derive(Debug)]
pub struct InProcessTransport {
    sender: tokio::sync::mpsc::Sender<String>,
    receiver: Mutex<tokio::sync::mpsc::Receiver<String>>,
}

/// Birbirine bağlı iki in-process taşıyıcı ucu döndürür: döndürülen ilk uçta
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
        // Duplex borusunun iki yarısı stdio taşıyıcı olarak kullanılır:
        // t_bir ne yazarsa t_iki okur (ve tersi) — alt process'siz stdio
        // çerçeveleme davranışını sınar.
        let (client_io, server_io) = duplex(1024);
        let (client_read, client_write) = tokio::io::split(client_io);
        let (server_read, server_write) = tokio::io::split(server_io);
        let client_side = StdioTransport::new(client_read, client_write);
        let server_side = StdioTransport::new(server_read, server_write);

        client_side.send_line(r#"{"id":1}"#).await.unwrap();
        client_side.send_line(r#"{"id":2}"#).await.unwrap();
        let line = server_side.read_line().await.unwrap();
        assert_eq!(line, r#"{"id":1}"#);

        server_side.send_line(r#"{"result":{}}"#).await.unwrap();
        let line = client_side.read_line().await.unwrap();
        assert_eq!(line, r#"{"result":{}}"#);

        let line = server_side.read_line().await.unwrap();
        assert_eq!(line, r#"{"id":2}"#);
    }

    #[tokio::test]
    async fn stdio_transport_skips_blank_lines_and_detects_eof() {
        let (mut half_a, half_b) = duplex(256);
        // Kısmi satır + boş satır + gerçek satır karışımı.
        half_a
            .write_all(b"\n   \n{\"a\":1}\n{\"b\":")
            .await
            .unwrap();
        drop(half_a); // EOF üretir.

        let transport = StdioTransport::new(half_b, tokio::io::sink());
        let line = transport.read_line().await.unwrap();
        assert_eq!(line, r#"{"a":1}"#);
        // Kısmi satır EOF'ta teslim edilmez (tamamlanmamış çerçeve).
        assert_eq!(transport.read_line().await, None);
        assert_eq!(transport.read_line().await, None);
    }

    #[tokio::test]
    async fn in_process_pair_is_bidirectional_with_backpressure() {
        let (a, b) = in_process_pair(1);
        a.send_line("satır-1").await.unwrap();
        assert_eq!(b.read_line().await.unwrap(), "satır-1");
        b.send_line("yanıt-1").await.unwrap();
        assert_eq!(a.read_line().await.unwrap(), "yanıt-1");

        // Karşı uç düşürüldüğünde yazma hatası ve okuma EOF döner.
        drop(a);
        assert!(b.send_line("ölü hat").await.is_err());
        assert_eq!(b.read_line().await, None);
    }

    /// Gerçek alt process üzerinde stdio çerçeveleme smoke testi: stdin'e
    /// yazılan satır, yankı süreci (`cmd /C more`) üzerinden stdout'tan geri
    /// okunur. Tam test takımı her ortamda alt process varsayamayacağından
    /// kasıtlı olarak `#[ignore]`'dur; ancak DERLENMELİDİR ve `cargo test
    /// -p hermes-mcp stdio -- --ignored` ile elle koşturulabilir.
    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "gerçek alt process gerektirir; manuel: cargo test -p hermes-mcp stdio -- --ignored"]
    async fn stdio_transport_smoke_over_real_child_process() {
        use std::time::Duration;

        let child = tokio::process::Command::new("cmd")
            .args(["/C", "more"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("cmd /C more başlatılamadı");
        let (transport, mut child) =
            StdioTransport::for_child(child).expect("pipe'lar piped değil");

        transport
            .send_line(r#"{"jsonrpc":"2.0","id":1}"#)
            .await
            .unwrap();
        let line = tokio::time::timeout(Duration::from_secs(10), transport.read_line())
            .await
            .expect("yankı 10 sn içinde gelmedi")
            .expect("stdout beklenmedik biçimde kapandı");
        assert_eq!(line, r#"{"jsonrpc":"2.0","id":1}"#);

        child.kill().await.ok();
    }
}
