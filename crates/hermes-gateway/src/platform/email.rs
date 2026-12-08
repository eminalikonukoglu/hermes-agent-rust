//! E-posta platformu (feature `email`; PLAN §11 "sonraki aşama" listesi).
//!
//! Referanslar: RFC 5321 (SMTP), RFC 3501 (IMAP4rev1), RFC 5322 (mesaj
//! biçimi). v0 iskelet kararları:
//!
//! * **SMTP giden** ([`SmtpSender`]): düz TCP (port 25/loopback); STARTTLS/
//!   AUTH sonraki kampanya. Komut hattı: `EHLO → MAIL → RCPT → DATA →
//!   QUIT`; gövde dot-stuffing ile (RFC 5321 §4.5.2) yazılır. `chat_id`
//!   alıcı e-posta adresidir ('@' doğrulaması client-side).
//! * **IMAP gelen** ([`ImapPoller`]): düz TCP; `LOGIN → SELECT → UID SEARCH
//!   UNSEEN → UID FETCH (BODY.PEEK[]) → UID STORE +FLAGS (\Seen) →
//!   LOGOUT`. UID tabanlı komutlar kullanılır (sıra numaraları oturumlar
//!   arasında kayar). Fetch sonrası `\Seen` işaretlenir — mesaj ikinci
//!   poll'da gelmez (crate-içi dedupe ile birlikte çifte-telsim koruması).
//! * Mesaj ayrıştırma [`crate::payload::email`] (feature'sız parser).
//! * Offline testler: loopback sahte SMTP/IMAP sunucuları
//!   ([`tokio::net::TcpListener`]) — ağ erişimi yok.
//!
//! TLS notu: `rustls` SMTP/IMAP tarafına v0'da bağlanmaz; taşınabilir GNU
//! toolchain'de loopback/kurumsal relay hedeflenir (gerekçe crate-doc).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;
use tracing::warn;

use crate::adapter::{InboundSource, PushInboundSource};
use crate::error::GatewayError;
use crate::message::{IncomingMessage, OutgoingMessage};
use crate::platform::{PlatformAdapter, default_bucket};
use crate::reliable::ReliableOutboundSender;
use crate::sender::{DeliveryReceipt, OutboundSender};
use crate::util::now_unix_ms;

/// SMTP gönderim üst sınırı (connect + el sıkışma + DATA dahil).
const SMTP_TIMEOUT: Duration = Duration::from_secs(30);

/// IMAP poll döngüsü tek tur üst sınırı (connect → logout).
const IMAP_POLL_TIMEOUT: Duration = Duration::from_secs(60);

/// E-posta adapter yapılandırması.
#[derive(Debug, Clone, Deserialize)]
pub struct EmailConfig {
    /// SMTP ana makinesi (ör. `smtp.example.org`).
    pub smtp_host: String,
    /// SMTP portu (varsayılan 25; 587 STARTTLS v0 kapsamı dışı).
    #[serde(default = "default_smtp_port")]
    pub smtp_port: u16,
    /// `EHLO` için duyurulan alan adı.
    #[serde(default = "default_helo")]
    pub smtp_helo: String,
    /// Zarf gönderen adresi (`MAIL FROM:<…>` + `From:` başlığı).
    pub from_address: String,
    /// IMAP poll ayarları; `None` ise yalnız giden (send-only) adapter.
    #[serde(default)]
    pub imap: Option<ImapConfig>,
}

fn default_smtp_port() -> u16 {
    25
}

fn default_helo() -> String {
    "hermes-gateway.local".into()
}

/// IMAP poll yapılandırması.
#[derive(Debug, Clone, Deserialize)]
pub struct ImapConfig {
    /// IMAP ana makinesi.
    pub host: String,
    /// IMAP portu (varsayılan 143; STARTTLS v0 kapsamı dışı).
    #[serde(default = "default_imap_port")]
    pub port: u16,
    /// Oturum açma kullanıcı adı.
    pub user: String,
    /// Oturum açma parolası (env/config'den; kodda gömülmez).
    pub password: String,
    /// Posta kutusu (varsayılan `INBOX`).
    #[serde(default = "default_mailbox")]
    pub mailbox: String,
    /// Yoklama aralığı — saniye (varsayılan 60).
    #[serde(default = "default_poll_interval")]
    pub poll_interval_secs: u64,
}

fn default_imap_port() -> u16 {
    143
}

fn default_mailbox() -> String {
    "INBOX".into()
}

fn default_poll_interval() -> u64 {
    60
}

/// SMTP göndericisi ([`OutboundSender`]; feature `email`).
///
/// Tek bağlantıda tek mesaj yollar (basit ve güvenli v0 hattı); rate
/// limit + retry [`ReliableOutboundSender`] sarmalındadır (adapter).
pub struct SmtpSender {
    host: String,
    port: u16,
    helo: String,
    from: String,
}

impl std::fmt::Debug for SmtpSender {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmtpSender")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("from", &self.from)
            .finish_non_exhaustive()
    }
}

impl SmtpSender {
    /// Yapılandırmayla kurar.
    #[must_use]
    pub fn new(
        host: impl Into<String>,
        port: u16,
        helo: impl Into<String>,
        from: impl Into<String>,
    ) -> Self {
        Self {
            host: host.into(),
            port,
            helo: helo.into(),
            from: from.into(),
        }
    }
}

/// Sunucu yanıtını okur: çok satırlı `250-…` devamlarını yutup son
/// `NNN ` satırının kodunu döndürür.
async fn read_smtp_reply(
    reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
) -> Result<u16, GatewayError> {
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .await
            .map_err(|error| GatewayError::Network(format!("SMTP yanıt okunamadı: {error}")))?;
        if read == 0 {
            return Err(GatewayError::Network("SMTP akışı kapandı".into()));
        }
        let bytes = line.as_bytes();
        if bytes.len() < 4 {
            continue; // bozuk kısa satır: yut
        }
        let code = line[..3]
            .parse::<u16>()
            .map_err(|_| GatewayError::Network(format!("SMTP kodu bozuk: {line}")))?;
        if bytes[3] == b'-' {
            continue; // çok satırlı yanıt devamı
        }
        return Ok(code);
    }
}

/// SMTP komut yazar + tek kod yanıtı bekler.
async fn smtp_exchange(
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
    command: &str,
) -> Result<u16, GatewayError> {
    writer
        .write_all(command.as_bytes())
        .await
        .map_err(|error| GatewayError::Network(format!("SMTP yazma hatası: {error}")))?;
    read_smtp_reply(reader).await
}

/// İlk metin satırından konu üretir (≤78 karakter; kontrol karakterleri
/// boşluğa çevrilir — başlık enjeksiyonu kapısı kapanır).
fn subject_from_text(text: &str) -> String {
    let first = text.lines().next().unwrap_or("");
    let mut subject: String = first
        .chars()
        .take(78)
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect();
    if first.chars().count() > 78 {
        subject.push('…');
    }
    subject
}

/// RFC 5322 mesajı kurar: From/To/Subject/Content-Type başlıkları +
/// gövde (dot-stuffing çağıranın işi — DATA fazında uygulanır).
fn compose_mime(from: &str, to: &str, text: &str) -> String {
    let mut mail = String::with_capacity(text.len() + 256);
    mail.push_str(&format!("From: {from}\r\n"));
    mail.push_str(&format!("To: {to}\r\n"));
    mail.push_str(&format!("Subject: {}\r\n", subject_from_text(text)));
    mail.push_str("MIME-Version: 1.0\r\n");
    mail.push_str("Content-Type: text/plain; charset=utf-8\r\n\r\n");
    mail.push_str(text);
    mail
}

/// Gövdeyi RFC 5321 dot-stuffing ile DATA yüküne çevirir: `.` ile
/// başlayan satırlara ek `.` eklenir; son `\r\n.\r\n` kesicisi eklenir.
fn data_payload(text: &str) -> String {
    let mut payload = String::with_capacity(text.len() + 16);
    for line in text.lines() {
        if line.starts_with('.') {
            payload.push('.');
        }
        payload.push_str(line);
        payload.push_str("\r\n");
    }
    if text.is_empty() {
        payload.push_str("\r\n");
    }
    payload.push_str(".\r\n");
    payload
}

#[async_trait]
impl OutboundSender for SmtpSender {
    fn channel(&self) -> &str {
        "email"
    }

    /// SMTP hattıyla tek mesaj yollar.
    ///
    /// `chat_id` alıcı e-posta adresidir; '@' içermiyorsa hiç bağlanmadan
    /// reddedilir (yapılandırma hatası erken yüzeylenir).
    ///
    /// # Hatalar
    /// * [`GatewayError::Other`] — alıcı e-posta değil,
    /// * [`GatewayError::Network`] — bağlantı/okuma-yazma arızası,
    /// * [`GatewayError::Http`] — sunucu 4xx/5xx kodu (status = SMTP kodu).
    async fn send(&self, message: OutgoingMessage) -> Result<DeliveryReceipt, GatewayError> {
        tokio::time::timeout(SMTP_TIMEOUT, self.send_inner(message))
            .await
            .map_err(|_| GatewayError::Network("SMTP gönderim zaman aşımı".into()))?
    }
}

impl SmtpSender {
    /// Zaman aşımı sarmalının gövdesi.
    async fn send_inner(&self, message: OutgoingMessage) -> Result<DeliveryReceipt, GatewayError> {
        let recipient = message.chat_id.trim();
        if !recipient.contains('@') {
            return Err(GatewayError::Other(format!(
                "e-posta alıcısı adres değil: {recipient}"
            )));
        }
        let stream = TcpStream::connect((self.host.as_str(), self.port))
            .await
            .map_err(|error| GatewayError::Network(format!("SMTP bağlanamadı: {error}")))?;
        let (read_half, mut writer) = stream.into_split();
        let mut reader = BufReader::new(read_half);

        // Selamlama: 220.
        let greeting = read_smtp_reply(&mut reader).await?;
        if greeting != 220 {
            return Err(GatewayError::Http {
                status: greeting,
                message: "SMTP selamlaması beklenmedik".into(),
            });
        }
        // EHLO (çok satırlı 250).
        let ehlo = format!("EHLO {}\r\n", self.helo);
        let code = smtp_exchange(&mut writer, &mut reader, &ehlo).await?;
        if code != 250 {
            return Err(GatewayError::Http {
                status: code,
                message: "EHLO reddedildi".into(),
            });
        }
        let mail = format!("MAIL FROM:<{}>\r\n", self.from);
        let code = smtp_exchange(&mut writer, &mut reader, &mail).await?;
        if code != 250 {
            return Err(GatewayError::Http {
                status: code,
                message: "MAIL FROM reddedildi".into(),
            });
        }
        let rcpt = format!("RCPT TO:<{recipient}>\r\n");
        let code = smtp_exchange(&mut writer, &mut reader, &rcpt).await?;
        if code != 250 {
            return Err(GatewayError::Http {
                status: code,
                message: format!("RCPT TO reddedildi: {recipient}"),
            });
        }
        let code = smtp_exchange(&mut writer, &mut reader, "DATA\r\n").await?;
        if code != 354 {
            return Err(GatewayError::Http {
                status: code,
                message: "DATA fazına geçilemedi".into(),
            });
        }
        let payload = data_payload(&compose_mime(&self.from, recipient, &message.text));
        writer
            .write_all(payload.as_bytes())
            .await
            .map_err(|error| GatewayError::Network(format!("DATA yazma hatası: {error}")))?;
        let code = read_smtp_reply(&mut reader).await?;
        if code != 250 {
            return Err(GatewayError::Http {
                status: code,
                message: "DATA kabul edilmedi".into(),
            });
        }
        // QUIT: hatayı yut (yanıt kuyruğa alınmış mesajı etkilemez).
        let _ = smtp_exchange(&mut writer, &mut reader, "QUIT\r\n").await;

        Ok(DeliveryReceipt {
            message_id: None,
            sent_at_ms: now_unix_ms(),
        })
    }
}

/// IMAP poll istemcisi: unseen mesajları çeker, normalize edip kanala
/// yazar, `\Seen` işaretler ve belirli aralıkla yoklar.
///
/// Uzun döngü [`Self::run`]; tek tur [`Self::poll_once`] (testler ve
/// manuel yoklama için ayrı yüzey).
pub struct ImapPoller {
    config: ImapConfig,
    sink: tokio::sync::mpsc::Sender<IncomingMessage>,
}

impl std::fmt::Debug for ImapPoller {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImapPoller")
            .field("host", &self.config.host)
            .field("mailbox", &self.config.mailbox)
            .finish_non_exhaustive()
    }
}

impl ImapPoller {
    /// Poller; normalize edilen mesajlar `sink`'e yazılır.
    #[must_use]
    pub fn new(config: ImapConfig, sink: tokio::sync::mpsc::Sender<IncomingMessage>) -> Self {
        Self { config, sink }
    }

    /// Yoklama döngüsü: hata `warn` + aralık beklemesiyle aşılır (tek hata
    /// kanalı öldürmez); `cancel` sinyali temiz bitiş.
    pub async fn run(&self, cancel: CancellationToken) -> Result<(), GatewayError> {
        let interval = Duration::from_secs(self.config.poll_interval_secs.max(1));
        loop {
            if cancel.is_cancelled() {
                return Ok(());
            }
            match tokio::time::timeout(IMAP_POLL_TIMEOUT, self.poll_once()).await {
                Ok(Ok(count)) if count > 0 => {
                    tracing::debug!(count, "imap poll: yeni mesaj");
                }
                Ok(Err(error)) => warn!(error = %error, "imap poll hatası; tekrar denenecek"),
                Err(_) => warn!("imap poll zaman aşımı"),
                _ => {}
            }
            tokio::select! {
                _ = cancel.cancelled() => return Ok(()),
                _ = tokio::time::sleep(interval) => {}
            }
        }
    }

    /// Tek yoklama turu: bağlan → unseen çek → yayınla → \Seen işaretle.
    ///
    /// # Hatalar
    /// [`GatewayError::Network`] / [`GatewayError::Http`] (tagged NO/BAD).
    pub async fn poll_once(&self) -> Result<usize, GatewayError> {
        let stream = TcpStream::connect((self.config.host.as_str(), self.config.port))
            .await
            .map_err(|error| GatewayError::Network(format!("IMAP bağlanamadı: {error}")))?;
        let (read_half, mut writer) = stream.into_split();
        let mut reader = BufReader::new(read_half);

        // Selamlama: `* OK …`.
        let greeting = imap_line(&mut reader).await?;
        if !greeting.starts_with("* OK") {
            return Err(GatewayError::Http {
                status: 0,
                message: format!("IMAP selamlaması beklenmedik: {greeting}"),
            });
        }

        let login = format!(
            "A1 LOGIN {} {}\r\n",
            quote(&self.config.user),
            quote(&self.config.password)
        );
        imap_command(&mut writer, &mut reader, "A1", &login).await?;
        let select = format!("A2 SELECT {}\r\n", quote(&self.config.mailbox));
        imap_command(&mut writer, &mut reader, "A2", &select).await?;

        let search = "A3 UID SEARCH UNSEEN\r\n";
        let lines = imap_command(&mut writer, &mut reader, "A3", search).await?;
        let uids = parse_search_uids(&lines);

        let mut delivered = 0usize;
        for uid in uids {
            let fetch = format!("A4 UID FETCH {uid} (BODY.PEEK[])\r\n");
            let raw = imap_fetch(&mut writer, &mut reader, "A4", &fetch).await?;
            match crate::payload::email::parse_message(&raw, uid) {
                Ok(Some(incoming)) => {
                    if self.sink.send(incoming).await.is_err() {
                        return Err(GatewayError::Other("email arabelleği kapandı".into()));
                    }
                    delivered += 1;
                }
                Ok(None) => warn!(uid, "imap mesajı From'suz; atlandı"),
                Err(error) => warn!(uid, error = %error, "imap mesajı çözülemedi"),
            }
            let store = format!("A5 UID STORE {uid} +FLAGS (\\Seen)\r\n");
            imap_command(&mut writer, &mut reader, "A5", &store).await?;
        }
        // Logout: hata yutulur (mesajlar zaten teslim).
        let _ = imap_command(&mut writer, &mut reader, "A6", "A6 LOGOUT\r\n").await;
        Ok(delivered)
    }
}

/// IMAP satırı okur (CRLF/LF soyutlanır).
async fn imap_line(
    reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
) -> Result<String, GatewayError> {
    let mut line = String::new();
    let read = reader
        .read_line(&mut line)
        .await
        .map_err(|error| GatewayError::Network(format!("IMAP satır okunamadı: {error}")))?;
    if read == 0 {
        return Err(GatewayError::Network("IMAP akışı kapandı".into()));
    }
    Ok(line.trim_end_matches(['\r', '\n']).to_owned())
}

/// Tagged komut yürütür: tag ile biten satıra dek untagged satırları
/// toplar; `NO`/`BAD` yanıt hata sayılır.
async fn imap_command(
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
    tag: &str,
    command: &str,
) -> Result<Vec<String>, GatewayError> {
    writer
        .write_all(command.as_bytes())
        .await
        .map_err(|error| GatewayError::Network(format!("IMAP yazma hatası: {error}")))?;
    let mut untagged = Vec::new();
    loop {
        let line = imap_line(reader).await?;
        if line.starts_with(tag) {
            if line.contains(" OK") {
                return Ok(untagged);
            }
            return Err(GatewayError::Http {
                status: 0,
                message: format!("IMAP komutu reddedildi: {line}"),
            });
        }
        untagged.push(line);
    }
}

/// `UID FETCH n (BODY.PEEK[])` yanıtındaki literal gövdeyi döndürür:
/// `* n FETCH (BODY[] {len}` bildiriminin ardından tam `len` bayt okunur;
/// `)` kapanışı ve tagged satır ham metne karışmaz.
async fn imap_fetch(
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
    tag: &str,
    command: &str,
) -> Result<Vec<u8>, GatewayError> {
    writer
        .write_all(command.as_bytes())
        .await
        .map_err(|error| GatewayError::Network(format!("IMAP yazma hatası: {error}")))?;
    let mut raw: Vec<u8> = Vec::new();
    loop {
        let line = imap_line(reader).await?;
        if line.starts_with(tag) {
            if line.contains(" OK") {
                return Ok(raw);
            }
            return Err(GatewayError::Http {
                status: 0,
                message: format!("IMAP FETCH reddedildi: {line}"),
            });
        }
        // Literal bildirimi: satır sonundaki `{N}` → tam N bayt oku.
        if let Some(length) = literal_size(&line) {
            let mut bytes = vec![0u8; length];
            reader.read_exact(&mut bytes).await.map_err(|error| {
                GatewayError::Network(format!("IMAP literal okunamadı: {error}"))
            })?;
            raw.extend_from_slice(&bytes);
        }
        // Literal dışı untagged satırlar (`)` kapanışı vb.) ham metne
        // karışmaz — gövde yalnız literal baytlardan oluşur.
    }
}

/// Satır sonundaki `{N}` literal bildirimini çözer.
fn literal_size(line: &str) -> Option<usize> {
    let open = line.rfind('{')?;
    let close = line.rfind('}')?;
    if close != line.len() - 1 || open + 1 >= close {
        return None;
    }
    line[open + 1..close].parse::<usize>().ok()
}

/// `* SEARCH 3 7 …` satırından UID listesi.
fn parse_search_uids(lines: &[String]) -> Vec<u64> {
    for line in lines {
        if let Some(rest) = line.strip_prefix("* SEARCH ") {
            return rest
                .split_whitespace()
                .filter_map(|token| token.parse::<u64>().ok())
                .collect();
        }
    }
    Vec::new()
}

/// IMAP string atom'u: boşluklu değerleri tırnaklar (LOGIN argümanları).
fn quote(value: &str) -> String {
    if value.contains(' ') || value.contains('"') {
        format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        value.to_owned()
    }
}

/// E-posta adapter'ı: SMTP giden + (opsiyonel) IMAP poll gelen.
#[derive(Debug)]
pub struct EmailAdapter {
    source: Arc<PushInboundSource>,
    sender: Arc<ReliableOutboundSender>,
    poller: Option<ImapPoller>,
}

impl EmailAdapter {
    /// Yapılandırmayla kurar: giden her zaman SMTP; gelen `imap`
    /// yapılandırılmışsa poller açılır.
    ///
    /// # Hatalar
    /// Şu an yok — imza ileriye dönük (yapılandırma doğrulaması eklenirse
    /// çağıranın `?` hattı bozulmasın).
    pub fn new(config: EmailConfig) -> Result<Self, GatewayError> {
        let source = Arc::new(PushInboundSource::new("email", 32));
        let smtp = SmtpSender::new(
            config.smtp_host,
            config.smtp_port,
            config.smtp_helo,
            config.from_address,
        );
        let sender = Arc::new(ReliableOutboundSender::new(
            Arc::new(smtp),
            default_bucket("email"),
            crate::delivery::RetryPolicy::default(),
        ));
        let poller = config
            .imap
            .map(|imap| ImapPoller::new(imap, source.sender()));
        Ok(Self {
            source,
            sender,
            poller,
        })
    }
}

#[async_trait]
impl PlatformAdapter for EmailAdapter {
    fn channel(&self) -> &str {
        "email"
    }

    fn source(&self) -> Option<Arc<dyn InboundSource>> {
        Some(Arc::clone(&self.source) as Arc<dyn InboundSource>)
    }

    fn sender(&self) -> Arc<dyn OutboundSender> {
        Arc::clone(&self.sender) as Arc<dyn OutboundSender>
    }

    /// IMAP poll döngüsü; `imap` yapılandırılmamışsa anında biter.
    async fn run_inbound(&self, cancel: CancellationToken) -> Result<(), GatewayError> {
        match &self.poller {
            Some(poller) => poller.run(cancel).await,
            None => {
                let _ = cancel;
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    // --- Sahte SMTP sunucusu -----------------------------------------------

    /// Tek oturumluk sahte SMTP: komutları kaydeder, DATA gövdesini
    /// satır satır toplar (`.` tek başına kesici).
    async fn fake_smtp_session(
        listener: &TcpListener,
        log: Arc<Mutex<Vec<String>>>,
        reject_rcpt: bool,
    ) {
        let (stream, _) = listener.accept().await.unwrap();
        let (read_half, mut write_half) = stream.into_split();
        let mut reader = BufReader::new(read_half);
        write_half
            .write_all(b"220 fake ESMTP ready\r\n")
            .await
            .unwrap();
        let mut in_data = false;
        let mut data_lines: Vec<String> = Vec::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                break;
            }
            let trimmed = line.trim_end_matches(['\r', '\n']).to_owned();
            if in_data {
                if trimmed == "." {
                    log.lock().unwrap().extend(data_lines.drain(..));
                    log.lock().unwrap().push("<DATA-END>".into());
                    write_half.write_all(b"250 queued\r\n").await.unwrap();
                    in_data = false;
                } else {
                    data_lines.push(trimmed);
                }
                continue;
            }
            let upper = trimmed.to_ascii_uppercase();
            log.lock().unwrap().push(trimmed.clone());
            if upper.starts_with("EHLO") {
                write_half
                    .write_all(b"250-fake greets\r\n250 OK\r\n")
                    .await
                    .unwrap();
            } else if upper.starts_with("MAIL FROM") {
                write_half.write_all(b"250 ok\r\n").await.unwrap();
            } else if upper.starts_with("RCPT TO") {
                if reject_rcpt {
                    write_half
                        .write_all(b"550 mailbox unavailable\r\n")
                        .await
                        .unwrap();
                } else {
                    write_half.write_all(b"250 ok\r\n").await.unwrap();
                }
            } else if upper.starts_with("DATA") {
                write_half.write_all(b"354 go\r\n").await.unwrap();
                in_data = true;
            } else if upper.starts_with("QUIT") {
                write_half.write_all(b"221 bye\r\n").await.unwrap();
                break;
            } else {
                write_half.write_all(b"500 unknown\r\n").await.unwrap();
            }
        }
    }

    // Sahte SMTP sunucusu yardımcıları aşağıdadır.

    /// Sahte SMTP sunucusunu dinlemede başlatır: (port, komut günlüğü).
    async fn spawn_fake_smtp(reject_rcpt: bool) -> (u16, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let log: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let task_log = Arc::clone(&log);
        tokio::spawn(async move {
            fake_smtp_session(&listener, task_log, reject_rcpt).await;
        });
        (port, log)
    }

    /// Sahte IMAP sunucusunu başlatır: (port, komut günlüğü).
    /// `unseen` SEARCH yanıtı; `messages` uid → ham RFC 5322 gövdesi.
    async fn spawn_fake_imap(
        unseen: Vec<u64>,
        messages: HashMap<u64, String>,
    ) -> (u16, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let log: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let task_log = Arc::clone(&log);
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read_half, mut write_half) = stream.into_split();
            let mut reader = BufReader::new(read_half);
            write_half
                .write_all(b"* OK fake IMAP ready\r\n")
                .await
                .unwrap();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                    break;
                }
                let trimmed = line.trim_end_matches(['\r', '\n']).to_owned();
                task_log.lock().unwrap().push(trimmed.clone());
                let Some((tag, command)) = trimmed.split_once(' ') else {
                    continue;
                };
                let command_upper = command.to_ascii_uppercase();
                if command_upper.starts_with("LOGIN") {
                    write_half
                        .write_all(format!("{tag} OK logged\r\n").as_bytes())
                        .await
                        .unwrap();
                } else if command_upper.starts_with("SELECT") {
                    write_half
                        .write_all(b"* 5 EXISTS\r\nA2 OK [READ-WRITE] selected\r\n")
                        .await
                        .unwrap();
                } else if command_upper.starts_with("UID SEARCH") {
                    let list = unseen
                        .iter()
                        .map(u64::to_string)
                        .collect::<Vec<_>>()
                        .join(" ");
                    let reply = if list.is_empty() {
                        format!("* SEARCH\r\n{tag} OK search done\r\n")
                    } else {
                        format!("* SEARCH {list}\r\n{tag} OK search done\r\n")
                    };
                    write_half.write_all(reply.as_bytes()).await.unwrap();
                } else if let Some(uid_text) = command_upper
                    .strip_prefix("UID FETCH ")
                    .and_then(|rest| rest.split(' ').next())
                {
                    let uid: u64 = uid_text.parse().unwrap_or(0);
                    if let Some(body) = messages.get(&uid) {
                        let body = body.replace('\n', "\r\n");
                        let reply = format!(
                            "* {uid} FETCH (UID {uid} BODY[] {{{}}}\r\n{}\r\n)\r\n{tag} OK fetch done\r\n",
                            body.len(),
                            body
                        );
                        write_half.write_all(reply.as_bytes()).await.unwrap();
                    } else {
                        write_half
                            .write_all(format!("{tag} OK no such message\r\n").as_bytes())
                            .await
                            .unwrap();
                    }
                } else if command_upper.starts_with("UID STORE") {
                    write_half
                        .write_all(format!("{tag} OK stored\r\n").as_bytes())
                        .await
                        .unwrap();
                } else if command_upper.starts_with("LOGOUT") {
                    write_half
                        .write_all(format!("* BYE\r\n{tag} OK\r\n").as_bytes())
                        .await
                        .unwrap();
                    break;
                } else {
                    write_half
                        .write_all(format!("{tag} BAD unknown\r\n").as_bytes())
                        .await
                        .unwrap();
                }
            }
        });
        (port, log)
    }

    /// Komut günlüğünde aranan dizenin varlığı (büyük/küçük duyarsız).
    fn log_contains(log: &Arc<Mutex<Vec<String>>>, needle: &str) -> bool {
        let needle_upper = needle.to_ascii_uppercase();
        log.lock()
            .unwrap()
            .iter()
            .any(|line| line.to_ascii_uppercase().contains(&needle_upper))
    }

    /// Uçtan uca SMTP: EHLO/MAIL/RCPT/DATA hattı, Subject üretimi ve
    /// dot-stuffing sahte sunucu tarafında doğrulanır.
    #[tokio::test]
    async fn smtp_send_round_trip_composes_and_stuffs_dots() {
        let (port, log) = spawn_fake_smtp(false).await;
        let sender = SmtpSender::new("127.0.0.1", port, "hermes.test", "bot@hermes.test");
        let message = OutgoingMessage::new(
            "email",
            "alice@example.org",
            "Rapor başlıyor\n.satır nokta ile başlar\n...zaten üç nokta\nson",
        );
        let receipt = sender.send(message).await.unwrap();
        assert!(receipt.sent_at_ms > 0);

        let recorded = log.lock().unwrap().clone();
        assert!(recorded.iter().any(|line| line == "EHLO hermes.test"));
        assert!(
            recorded
                .iter()
                .any(|line| line == "MAIL FROM:<bot@hermes.test>")
        );
        assert!(
            recorded
                .iter()
                .any(|line| line == "RCPT TO:<alice@example.org>")
        );
        // DATA gövdesi: başlık bloğu + subject ilk satırdan + dot-stuffing.
        let data_start = recorded
            .iter()
            .position(|line| line.starts_with("From:"))
            .unwrap();
        let data_end = recorded
            .iter()
            .position(|line| line == "<DATA-END>")
            .unwrap();
        let payload = &recorded[data_start..data_end];
        assert!(
            payload
                .iter()
                .any(|line| line.starts_with("Subject: Rapor"))
        );
        assert!(
            payload
                .iter()
                .any(|line| line == "..satır nokta ile başlar")
        );
        assert!(payload.iter().any(|line| line == "....zaten üç nokta"));
        // Kesici tek nokta satırı gövdeye karışmamış.
        assert!(!payload.contains(&".".to_owned()));
    }

    /// Alıcı '@' içermiyorsa hiç bağlanmadan reddedilir.
    #[tokio::test]
    async fn smtp_rejects_non_address_recipient_before_connecting() {
        let sender = SmtpSender::new("127.0.0.1", 1, "hermes.test", "bot@hermes.test");
        let message = OutgoingMessage::new("email", "alice-slack-kimligi", "selam");
        let error = sender.send(message).await.unwrap_err();
        assert!(error.to_string().contains("adres değil"));
    }

    /// Sunucu RCPT reddi (550) [`GatewayError::Http`]a çevrilir.
    #[tokio::test]
    async fn smtp_server_rejection_maps_to_http_error() {
        let (port, _log) = spawn_fake_smtp(true).await;
        let sender = SmtpSender::new("127.0.0.1", port, "hermes.test", "bot@hermes.test");
        let message = OutgoingMessage::new("email", "bob@example.org", "selam");
        let error = sender.send(message).await.unwrap_err();
        assert!(matches!(error, GatewayError::Http { status: 550, .. }));
    }

    /// IMAP poll: LOGIN → SELECT → UID SEARCH UNSEEN → UID FETCH →
    /// UID STORE hattı; mesajlar normalize edilip kanala yazılır.
    #[tokio::test]
    async fn imap_poll_fetches_unseen_marks_seen_and_normalizes() {
        let mail_one = "From: Ada Lovelace <ada@example.org>\nSubject: Rapor\n\nvücut bir\n";
        let mail_two = "From: bob@example.org\nSubject: Soru\n\nvücut iki\n";
        let mut messages = HashMap::new();
        messages.insert(3u64, mail_one.to_owned());
        messages.insert(7u64, mail_two.to_owned());
        let (port, log) = spawn_fake_imap(vec![3, 7], messages).await;

        let config = ImapConfig {
            host: "127.0.0.1".into(),
            port,
            user: "bot@example.org".into(),
            password: "top-secret".into(),
            mailbox: "INBOX".into(),
            poll_interval_secs: 60,
        };
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let poller = ImapPoller::new(config, tx);
        let delivered = poller.poll_once().await.unwrap();
        assert_eq!(delivered, 2);

        let first = rx.recv().await.unwrap();
        assert_eq!(first.chat_id, "ada@example.org");
        assert_eq!(first.text, "Rapor\n\nvücut bir");
        assert_eq!(first.id.as_deref(), Some("3"));
        let second = rx.recv().await.unwrap();
        assert_eq!(second.chat_id, "bob@example.org");
        assert_eq!(second.id.as_deref(), Some("7"));

        // \Seen işaretleri verildi mi?
        assert!(log_contains(&log, "A1 LOGIN bot@example.org top-secret"));
        assert!(log_contains(&log, "A5 UID STORE 3 +FLAGS (\\Seen)"));
        assert!(log_contains(&log, "A5 UID STORE 7 +FLAGS (\\Seen)"));
        assert!(log_contains(&log, "A6 LOGOUT"));
    }

    /// Unseen yoksa sessiz tur (0 mesaj) ve yine LOGOUT.
    #[tokio::test]
    async fn imap_poll_without_unseen_is_quiet() {
        let (port, log) = spawn_fake_imap(Vec::new(), HashMap::new()).await;
        let config = ImapConfig {
            host: "127.0.0.1".into(),
            port,
            user: "bot@example.org".into(),
            password: "pw".into(),
            mailbox: "INBOX".into(),
            poll_interval_secs: 60,
        };
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let poller = ImapPoller::new(config, tx);
        let delivered = poller.poll_once().await.unwrap();
        assert_eq!(delivered, 0);
        assert!(rx.try_recv().is_err());
        assert!(log_contains(&log, "A6 LOGOUT"));
    }

    /// SEARCH yanıtı çözümlemesi: boş/çoklu UID.
    #[test]
    fn search_uid_parsing_variants() {
        let lines = vec!["* SEARCH 3 7 12".to_owned(), "A3 OK done".to_owned()];
        assert_eq!(parse_search_uids(&lines), vec![3, 7, 12]);
        assert!(parse_search_uids(&["* SEARCH".to_owned()]).is_empty());
        assert!(parse_search_uids(&["A3 OK".to_owned()]).is_empty());
    }

    /// Dot-stuffing ve konu üretiminin birim sözleşmesi.
    #[test]
    fn data_payload_and_subject_rules() {
        assert_eq!(data_payload(".gizli"), "..gizli\r\n.\r\n");
        assert_eq!(data_payload("iki\nsatır"), "iki\r\nsatır\r\n.\r\n");
        assert_eq!(data_payload(""), "\r\n.\r\n");
        assert_eq!(subject_from_text("Konu burada\ngövde"), "Konu burada");
        // Kontrol karakteri satır içinde boşluğa düşer (başlık temizliği).
        assert_eq!(subject_from_text("kötü\u{7}zil"), "kötü zil");
        // 78 sınırı + üç nokta.
        let long = "a".repeat(100);
        let subject = subject_from_text(&long);
        assert_eq!(subject.chars().count(), 79);
        assert!(subject.ends_with('…'));
    }
}
