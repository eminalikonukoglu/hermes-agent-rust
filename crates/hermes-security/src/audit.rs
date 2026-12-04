//! Append-only JSONL audit günlüğü — boyut sınırında rotasyonlu.
//!
//! Olaylar tek satırlık JSON nesneleri olarak **yalnızca append** edilir;
//! mevcut satırlar asla değiştirilmez. Dosya [`DEFAULT_MAX_FILE_BYTES`]
//! sınırına ulaşınca `audit.jsonl` → `audit.jsonl.1` olarak döndürülür ve
//! taze dosya başlar (tek kademeli rotasyon; en eski yedek yok olur —
//! kalıcı arşivleme `hermes-observability`'nin işidir).
//!
//! Zaman damgası `std::time` ile (epoch milisaniyesi) üretilir — tarih
//! kütüphanesi bağımlılığı yoktur. Yazma hataları fail-open'tur: audit
//! akışı arızası çağrıyı düşürmez, yüksek sesle log'lanır
//! (`append` yine de hatayı `Result` olarak bildirir; çağıran karar verir).

use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tokio::fs;
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;

/// Varsayılan dosya boyutu sınırı: 8 MiB'yi aşan dosya döndürülür.
pub const DEFAULT_MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// Tek bir denetim olayı.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuditEvent {
    /// Olay zamanı: Unix epoch milisaniyesi.
    pub ts_ms: u64,
    /// Olayı üreten aktör (agent/session/plugin kimliği).
    pub actor: String,
    /// Yapılan işlem (tool çağrısı, plugin aktivasyonu vb.).
    pub action: String,
    /// Karar etiketi: `allow` / `require_approval` / `deny`.
    pub decision: String,
    /// Kararın model-dostu nedeni.
    pub reason: String,
}

impl AuditEvent {
    /// Şimdiki zamanı [`AuditEvent::ts_ms`] alanına taşıyan olay üretir.
    #[must_use]
    pub fn now(
        actor: impl Into<String>,
        action: impl Into<String>,
        decision: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            ts_ms: now_epoch_ms(),
            actor: actor.into(),
            action: action.into(),
            decision: decision.into(),
            reason: reason.into(),
        }
    }
}

/// Şimdiki zamanın epoch milisaniyesi; saat geride kalırsa 0.
#[must_use]
pub fn now_epoch_ms() -> u64 {
    let since_epoch = SystemTime::now().duration_since(UNIX_EPOCH);
    u64::try_from(since_epoch.map_or(0, |d| d.as_millis())).unwrap_or(0)
}

/// Append-only JSONL audit günlüğü.
///
/// Aynı [`AuditLog`] örneği eşzamanlı kullanım içindir (iç `Mutex`);
/// ilk yazıda dosya append modunda açılır ve boyutu bellekte izlenir.
pub struct AuditLog {
    path: PathBuf,
    max_file_bytes: u64,
    inner: Mutex<LogFile>,
}

/// Dosya tanıtıcısı + izlenen boyut.
struct LogFile {
    file: Option<fs::File>,
    written: u64,
}

impl AuditLog {
    /// Varsayılan boyut sınırıyla ([`DEFAULT_MAX_FILE_BYTES`]) günlük.
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self::with_max_file_bytes(path, DEFAULT_MAX_FILE_BYTES)
    }

    /// Özel boyut sınırıyla günlük (rotasyon eşiği).
    #[must_use]
    pub fn with_max_file_bytes(path: impl Into<PathBuf>, max_file_bytes: u64) -> Self {
        Self {
            path: path.into(),
            max_file_bytes: max_file_bytes.max(1),
            inner: Mutex::new(LogFile {
                file: None,
                written: 0,
            }),
        }
    }

    /// Hedef dosya yolu.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Rotasyon eşiği (bayt).
    #[must_use]
    pub const fn max_file_bytes(&self) -> u64 {
        self.max_file_bytes
    }

    /// Olayı JSONL satırı olarak ekler.
    ///
    /// Satır yazıldıktan sonra dosya eşiği aşarsa dosya `.1` yedeğine
    /// döndürülür ve yeni dosya başlar. Mevcut `.1` yedeği üzerine yazılır
    /// (tek kademeli rotasyon).
    ///
    /// # Errors
    /// Dosya açma/yazma/rotasyon G/Ç arızaları; serileştirme arızası
    /// diskte hiçbir iz bırakmaz.
    pub async fn append(&self, event: &AuditEvent) -> io::Result<()> {
        let line = serde_json::to_string(event)
            .map_err(|err| io::Error::other(format!("audit olayı serileştirilemedi: {err}")))?;
        let mut payload = line.into_bytes();
        payload.push(b'\n');

        let mut inner = self.inner.lock().await;

        // Rotasyon: mevcut dosya + yeni satır eşiği aşıyorsa önce döndür.
        if inner.written > 0 && inner.written + payload.len() as u64 > self.max_file_bytes {
            self.rotate_locked(&mut inner).await?;
        }

        if inner.file.is_none() {
            // Mevcut dosyanın boyu izlemeye alınır (append devam eder).
            let existing = fs::metadata(&self.path).await.map_or(0, |m| m.len());
            let file = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)
                .await?;
            inner.file = Some(file);
            inner.written = existing;
            if inner.written > 0 && inner.written + payload.len() as u64 > self.max_file_bytes {
                self.rotate_locked(&mut inner).await?;
            }
        }

        let file = inner
            .file
            .as_mut()
            .ok_or_else(|| io::Error::other("audit dosyası kapandı"))?;
        file.write_all(&payload).await?;
        file.flush().await?;
        inner.written += payload.len() as u64;
        Ok(())
    }

    /// Mevcut dosyayı `.1` yedeğine döndürüp tanıtıcıyı kapatır.
    async fn rotate_locked(&self, inner: &mut LogFile) -> io::Result<()> {
        inner.file = None; // drop → tanıtıcı kapanır
        let backup = backup_path(&self.path);
        let _ = fs::remove_file(&backup).await; // eski yedek üzerine yazılır
        match fs::rename(&self.path, &backup).await {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                // Rotasyon sırası beklenmedik biçimde boş dosya buldu;
                // temiz başlangıç.
            }
            Err(err) => return Err(err),
        }
        inner.written = 0;
        Ok(())
    }
}

/// Rotasyon yedeğinin yolu: `audit.jsonl` → `audit.jsonl.1`.
fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().map_or_else(
        || std::ffi::OsString::from("audit.jsonl"),
        std::ffi::OsStr::to_os_string,
    );
    name.push(".1");
    path.with_file_name(name)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::policy::Decision;
    use crate::test_support::{TempDir, must};

    fn event(action: &str, decision: Decision) -> AuditEvent {
        AuditEvent::now("agent-1", action, decision.as_label(), "test nedeni")
    }

    #[tokio::test]
    async fn appends_parseable_jsonl_lines() {
        let dir = TempDir::new();
        let log = AuditLog::new(dir.path().join("audit.jsonl"));

        must(log.append(&event("write_file", Decision::Allow)).await);
        must(
            log.append(&event(
                "sudo",
                Decision::Deny {
                    reason: "yasak".into(),
                },
            ))
            .await,
        );

        let content = must(fs::read_to_string(log.path()).await);
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 2, "her olay tek satır: {content}");
        for line in &lines {
            let parsed: serde_json::Value = must(serde_json::from_str(line));
            assert_eq!(parsed["actor"], "agent-1");
            assert!(parsed["ts_ms"].as_u64().is_some());
            assert!(parsed["decision"].as_str().is_some());
        }
        // İkinci satır deny etiketli.
        let second: serde_json::Value = must(serde_json::from_str(lines[1]));
        assert_eq!(second["decision"], "deny");
        assert_eq!(second["action"], "sudo");
    }

    #[tokio::test]
    async fn rotates_at_size_cap_and_keeps_backup() {
        let dir = TempDir::new();
        let path = dir.path().join("audit.jsonl");
        // Çok küçük eşik: her olay döndürmeye zorlar.
        let log = AuditLog::with_max_file_bytes(&path, 1);

        for i in 0..4 {
            must(
                log.append(&AuditEvent::now("a", format!("işlem-{i}"), "allow", "x"))
                    .await,
            );
        }

        // Ana dosya: yalnızca son olay (rotasyon her seferinde tetiklenir).
        let content = must(fs::read_to_string(&path).await);
        assert_eq!(
            content.lines().count(),
            1,
            "taze dosya tek satır: {content}"
        );
        assert!(content.contains("işlem-3"));

        // Yedek: son rotasyonda kalan olay.
        let backup = must(fs::read_to_string(path.with_file_name("audit.jsonl.1")).await);
        assert_eq!(backup.lines().count(), 1, "yedek tek satır: {backup}");
        assert!(backup.contains("işlem-2"));
    }

    #[tokio::test]
    async fn rotation_threshold_respects_line_sizes() {
        let dir = TempDir::new();
        let path = dir.path().join("audit.jsonl");
        let log = AuditLog::with_max_file_bytes(&path, 200);

        // İlk olaydan sonra dosya eşiği aşar → bir kez döner.
        must(
            log.append(&AuditEvent::now(
                "a",
                "uzun-işlem-adı-xxxxxxxxxxxx",
                "allow",
                "neden",
            ))
            .await,
        );
        must(
            log.append(&AuditEvent::now("a", "kısa", "allow", "neden"))
                .await,
        );
        must(
            log.append(&AuditEvent::now("a", "kısa2", "allow", "neden"))
                .await,
        );

        let content = must(fs::read_to_string(&path).await);
        assert!(content.contains("kısa2"));
        assert!(
            !content.contains("uzun-işlem-adı"),
            "ilk olay döndürülmüş olmalı: {content}"
        );
        let backup = must(fs::read_to_string(path.with_file_name("audit.jsonl.1")).await);
        assert!(backup.contains("uzun-işlem-adı"));
    }

    #[tokio::test]
    async fn resume_appends_existing_file_without_rotation() {
        let dir = TempDir::new();
        let path = dir.path().join("audit.jsonl");
        must(fs::write(&path, "{\"mevcut\":true}\n").await);

        let log = AuditLog::new(&path);
        must(log.append(&event("resume", Decision::Allow)).await);

        let content = must(fs::read_to_string(&path).await);
        assert!(
            content.starts_with("{\"mevcut\":true}"),
            "mevcut satır korunmalı: {content}"
        );
        assert!(content.contains("resume"));
    }

    #[test]
    fn backup_path_appends_single_suffix() {
        assert_eq!(
            backup_path(Path::new("/var/log/audit.jsonl")),
            Path::new("/var/log/audit.jsonl.1")
        );
        assert_eq!(
            backup_path(Path::new("audit.jsonl")),
            Path::new("audit.jsonl.1")
        );
    }

    #[test]
    fn now_epoch_ms_is_plausible() {
        let ts = now_epoch_ms();
        // 2026-01-01 civarı: ~1.76e12 ms. Aşırı küçük/taşma değerleri hata.
        assert!(ts > 1_700_000_000_000, "ts={ts}");
    }
}
