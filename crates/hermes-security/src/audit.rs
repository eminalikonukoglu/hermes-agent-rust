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

use serde::{Deserialize, Serialize};
use tokio::fs;
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;

/// Varsayılan dosya boyutu sınırı: 8 MiB'yi aşan dosya döndürülür.
pub const DEFAULT_MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// Tek bir denetim olayı.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
        self.append_line(&line).await
    }

    /// Hazır JSONL satırını ekler (crate-internal: [`SealedAuditLog`] zarfı).
    ///
    /// Boyut izleme + rotasyon davranışı [`AuditLog::append`] ile birebir
    /// aynıdır; fark yalnızca satırın dışarıda serileştirilmiş olmasıdır.
    pub(crate) async fn append_line(&self, line: &str) -> io::Result<()> {
        let mut payload = line.as_bytes().to_vec();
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

// ---------------------------------------------------------------------------
// Tamper-evident zincir — PLAN §14 "Audit: Immutable audit events" satırının
// somut karşılığı. Append-only dosya *düzenlemeyi zorlaştırır*; hash zinciri
// düzenlemeyi *tespit edilebilir* kılar: her satır kendi SHA-256 özetini ve
// önceki satırın özetini taşır. Bir satırdaki herhangi bir bayt değişirse
// o satırın özeti, silme/ekleme/sıralama değişirse zincir bağlantısı bozulur.
// ---------------------------------------------------------------------------

/// Zincirin başlangıç bağlantı değeri (ilk satırın `prev_hash` alanı).
pub const CHAIN_GENESIS: &str = "genesis";

/// Zincire eklenmiş tek bir audit kaydı zarfı.
///
/// JSONL satırı bu yapının serileştirilmiş halidir; `hash` alanı
/// [`entry_hash`] ile yeniden üretilebilir (doğrulama bunu yapar).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SealedEntry {
    /// Zincir içi sıra numarası (1'den başlar, dosya rotasyonunda artmaya
    /// devam eder — sıra tek günlük örneğinin yaşamı boyunca monotoniktir).
    pub seq: u64,
    /// Önceki satırın özeti (ilk satırda [`CHAIN_GENESIS`]).
    pub prev_hash: String,
    /// Bu satırın özeti: [`entry_hash`](`Self`'in seq/prev/event alanları).
    pub hash: String,
    /// Asıl audit olayı.
    pub event: AuditEvent,
}

/// Özet hesabı: `SHA-256("{seq}\n{prev_hash}\n{event_json}")` — hex, küçük
/// harf. `event_json` [`AuditEvent`] serileştirmesinin birebir aynıdır
/// (serde struct çıktısı alan sırasına göre deterministiktir).
fn entry_payload(seq: u64, prev_hash: &str, event_json: &str) -> String {
    format!("{seq}\n{prev_hash}\n{event_json}")
}

/// [`SealedEntry`] özetinin doğrulamada yeniden üretilebilmesi için olay
/// JSON'u özet girdisine birebir aynı biçemde girer.
fn entry_hash(seq: u64, prev_hash: &str, event_json: &str) -> String {
    use sha2::{Digest, Sha256};
    let payload = entry_payload(seq, prev_hash, event_json);
    let digest = Sha256::digest(payload.as_bytes());
    format!("{digest:x}")
}

/// Zincir doğrulama raporu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainReport {
    /// Zincir tutarlı mı? (hiçbir satır düzenlenmemiş/silinmemiş/eklenmemiş)
    pub ok: bool,
    /// Okunan satır sayısı.
    pub entries: usize,
    /// Zincirin bozulduğu ilk sıra numarası (`ok == true` ise `None`).
    pub broken_at_seq: Option<u64>,
    /// Model-dostu bozulma nedeni (`ok == true` ise `None`).
    pub problem: Option<String>,
    /// Son geçerli satırın sıra numarası (dosya boşsa `None`).
    pub last_seq: Option<u64>,
    /// Son geçerli satırın özeti (dış bağlama/ankraj için).
    pub last_hash: Option<String>,
}

/// Dosyadaki zincir işaretçisi: son sıra + son özet.
#[derive(Debug)]
struct ChainState {
    seq: u64,
    prev_hash: String,
}

/// Tamper-evident audit günlüğü: [`AuditLog`] + SHA-256 hash zinciri.
///
/// Her [`append`](SealedAuditLog::append) çağrısı satırı
/// [`SealedEntry`] zarfına sarar; [`verify_audit_chain`] dosyayı okuyup
/// zinciri yeniden hesaplar. Zincir bozuk bir dosyaya **yazım reddedilir**
/// (fail-closed): kurcalanmış günlüğe sessizce devam etmek, kurcalamanın
/// üstünü örtmek olur.
///
/// Sınırlar (dürüst dokümantasyon):
/// * Dosyanın **başından ve sonundan** satır kırpma zincir içi doğrulamayla
///   saptanamaz — kalan zincir kendi içinde tutarlıdır (ilk satır ankrajdır).
///   Saptamak için son bilinen
///   [`ChainReport::last_seq`]/[`last_hash`](ChainReport::last_hash)
///   değerini dışarıda (ör. observability arşivinde) ankorlayın.
/// * Tüm dosyanın yeniden yazılması (tutarlı yeni zincir) ancak dış ankraj
///   ile saptanabilir; tek dosyalık zincir bunu garanti edemez.
/// * Rotasyon tek kademelidir; `.1` yedeği bir sonraki rotasyonda üzerine
///   yazılır. Zincir dosya sınırlıdır; kalıcı bütünlük arşivin işidir.
pub struct SealedAuditLog {
    inner: AuditLog,
    state: tokio::sync::Mutex<ChainState>,
}

impl std::fmt::Debug for SealedAuditLog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Zincir durumunun Debug'a sızmaması gerekmez (özetler zaten
        // dosyada açık), yine de yalnızca yapı bilgisi yazılır.
        f.debug_struct("SealedAuditLog")
            .field("path", &self.inner.path())
            .finish_non_exhaustive()
    }
}

impl SealedAuditLog {
    /// Varsayılan boyut sınırıyla zincirli günlük.
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self::with_max_file_bytes(path, DEFAULT_MAX_FILE_BYTES)
    }

    /// Özel boyut sınırıyla (rotasyon eşiği) zincirli günlük.
    #[must_use]
    pub fn with_max_file_bytes(path: impl Into<PathBuf>, max_file_bytes: u64) -> Self {
        Self {
            inner: AuditLog::with_max_file_bytes(path, max_file_bytes),
            state: tokio::sync::Mutex::new(ChainState {
                seq: 0,
                prev_hash: CHAIN_GENESIS.to_owned(),
            }),
        }
    }

    /// Hedef dosya yolu.
    #[must_use]
    pub fn path(&self) -> &Path {
        self.inner.path()
    }

    /// Olayı zincire ekler: zarf serileştirilir, [`AuditLog`] kanalından
    /// yazılır (boyut izleme + rotasyon aynıdır).
    ///
    /// İlk yazımdan önce dosyadaki zincir senkronize edilir: mevcut satırlar
    /// doğrulanır ve işaretçi son satıra taşınır. Doğrulama başarısızsa
    /// yazım **reddedilir**.
    ///
    /// # Errors
    /// Dosya G/Ç arızaları; mevcut zincir bozuksa fail-closed ret.
    pub async fn append(&self, event: &AuditEvent) -> io::Result<()> {
        let event_json = serde_json::to_string(event)
            .map_err(|err| io::Error::other(format!("audit olayı serileştirilemedi: {err}")))?;

        let mut state = self.state.lock().await;
        if state.seq == 0 && state.prev_hash == CHAIN_GENESIS {
            self.resync_locked(&mut state).await?;
        }

        let seq = state.seq + 1;
        let prev_hash = state.prev_hash.clone();
        let hash = entry_hash(seq, &prev_hash, &event_json);
        let entry = SealedEntry {
            seq,
            prev_hash,
            hash,
            event: event.clone(),
        };
        let line = serde_json::to_string(&entry)
            .map_err(|err| io::Error::other(format!("zarf serileştirilemedi: {err}")))?;

        self.inner.append_line(&line).await?;

        state.seq = seq;
        state.prev_hash = entry.hash;
        Ok(())
    }

    /// Zincir işaretçisini dosyadaki son geçerli satıra taşır.
    ///
    /// Dosyada tek satırlık bozulma bile ret ile döner (fail-closed).
    async fn resync_locked(&self, state: &mut ChainState) -> io::Result<()> {
        let report = verify_audit_chain(self.inner.path());
        if let Some(problem) = &report.problem {
            return Err(io::Error::other(format!(
                "mevcut audit zinciri bozuk ({problem}); append reddedildi (fail-closed)"
            )));
        }
        state.seq = report.last_seq.unwrap_or(0);
        state.prev_hash = report
            .last_hash
            .clone()
            .unwrap_or_else(|| CHAIN_GENESIS.to_owned());
        Ok(())
    }
}

/// Dosyadaki tamper-evident zinciri doğrular (senkron yardımcı; dış
/// denetçiler döndürülmüş yedek dosyayı da bu fonksiyonla doğrular).
///
/// Denetlenen değişmezler, sırayla:
/// 1. Her satır geçerli [`SealedEntry`] JSON'u.
/// 2. `seq` değerleri **ilk satırdan itibaren** boşluksuz artar (ilk satır
///    ankrajdır: rotasyon devam dosyaları 1'den büyük seq ile başlayabilir).
/// 3. `hash` alanı satır içeriğinden yeniden hesaplanan özetle eşit.
/// 4. Her satırın `prev_hash` alanı bir önceki satırın `hash`'ine eşit.
/// 5. `seq = 1` ile başlayan dosyada ilk satırın `prev_hash` alanı
///    [`CHAIN_GENESIS`] olmak zorundadır.
///
/// # Not
/// Yeni oluşan boş dosya `ok = true` (sıfır giriş) raporlar. Baştan satır
/// kırpma, ilk satır ankrajı yüzünden ancak dış ankrajla saptanabilir —
/// sondaki kırpma gibi bu da belgelenmiş sınırdır.
#[must_use]
pub fn verify_audit_chain(path: &Path) -> ChainReport {
    let Ok(content) = std::fs::read_to_string(path) else {
        return ChainReport {
            ok: true,
            entries: 0,
            broken_at_seq: None,
            problem: None,
            last_seq: None,
            last_hash: None,
        };
    };

    let mut anchored: Option<u64> = None; // ilk satırın seq'i (ankraj)
    let mut prev_hash: Option<String> = None; // beklenen önceki özet (ilk satırda yok)
    let mut entries: usize = 0;
    let mut last_seq: Option<u64> = None;
    let mut last_hash: Option<String> = None;

    for line in content.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<SealedEntry>(line) else {
            return broken(entries, None, "satır serileştirilmiş zarf olarak okunamadı");
        };
        let anchor = match anchored {
            Some(anchor) => anchor,
            None => {
                // İlk satır: ankraj. seq=1 ise prev genesis olmak zorunda;
                // seq>1 rotasyon devam dosyasıdır (prev dış ankraj kabul edilir).
                if entry.seq == 0 {
                    return broken(entries, Some(0), "sıra numarası 0 olamaz");
                }
                if entry.seq == 1 && entry.prev_hash != CHAIN_GENESIS {
                    return broken(
                        entries,
                        Some(1),
                        "ilk satırın prev_hash alanı genesis değil (öncesine sahte giriş?)",
                    );
                }
                anchored = Some(entry.seq);
                entry.seq
            }
        };
        let expected_seq = anchor + entries as u64;
        if entry.seq != expected_seq {
            return broken(
                entries,
                Some(entry.seq),
                &format!("sıra numarası boşluklu/bitişik değil: beklenen {expected_seq}"),
            );
        }
        // Olayın serileştirmesi deterministik olduğundan özet, dosyadaki
        // `event` alanından yeniden üretilerek karşılaştırılır.
        let event_json = match serde_json::to_string(&entry.event) {
            Ok(json) => json,
            Err(_) => return broken(entries, Some(entry.seq), "olay yeniden serileştirilemedi"),
        };
        let recomputed = entry_hash(entry.seq, &entry.prev_hash, &event_json);
        if recomputed != entry.hash {
            return broken(
                entries,
                Some(entry.seq),
                "satır özeti uyuşmuyor (düzenleme?)",
            );
        }
        if let Some(expected_prev) = &prev_hash
            && entry.prev_hash != *expected_prev
        {
            return broken(
                entries,
                Some(entry.seq),
                "önceki satıra zincir bağlantısı kopuk (silme/sıralama değişimi?)",
            );
        }
        prev_hash = Some(entry.hash.clone());
        last_seq = Some(entry.seq);
        last_hash = Some(entry.hash);
        entries += 1;
    }

    ChainReport {
        ok: true,
        entries,
        broken_at_seq: None,
        problem: None,
        last_seq,
        last_hash,
    }
}

/// Erken dönüş kolaylığı: `ok = false` raporu üretir.
fn broken(entries: usize, seq: Option<u64>, problem: &str) -> ChainReport {
    ChainReport {
        ok: false,
        entries,
        broken_at_seq: seq,
        problem: Some(problem.to_owned()),
        last_seq: None,
        last_hash: None,
    }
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

    // -----------------------------------------------------------------------
    // Tamper-evident zincir testleri — G iş akışı "audit immutability".
    // -----------------------------------------------------------------------

    async fn sealed_events(log: &SealedAuditLog, say: usize) {
        for i in 0..say {
            must(
                log.append(&AuditEvent::now("a", format!("olay-{i}"), "allow", "neden"))
                    .await,
            );
        }
    }

    #[tokio::test]
    async fn sealed_entries_form_verifiable_chain() {
        let dir = TempDir::new();
        let log = SealedAuditLog::new(dir.path().join("audit.jsonl"));
        sealed_events(&log, 5).await;

        let report = verify_audit_chain(log.path());
        assert!(report.ok, "rapor: {report:?}");
        assert_eq!(report.entries, 5);
        assert_eq!(report.last_seq, Some(5));
        assert!(report.last_hash.is_some());

        // Zarf alanları: seq ardışık, prev bağlantılı.
        let content = must(fs::read_to_string(log.path()).await);
        let lines: Vec<&str> = content.lines().collect();
        let first: SealedEntry = must(serde_json::from_str(lines[0]));
        assert_eq!(first.seq, 1);
        assert_eq!(first.prev_hash, CHAIN_GENESIS);
        let last: SealedEntry = must(serde_json::from_str(lines[4]));
        assert_eq!(last.hash, report.last_hash.unwrap());

        // Her olay tek satır; olay verisi zarf içinde korunur.
        let second: SealedEntry = must(serde_json::from_str(lines[1]));
        assert_eq!(second.event.action, "olay-1");
    }

    #[tokio::test]
    async fn sealed_reopen_continues_chain() {
        let dir = TempDir::new();
        let path = dir.path().join("audit.jsonl");

        {
            let log = SealedAuditLog::new(&path);
            sealed_events(&log, 3).await;
        }
        // Yeni örnek: dosyadan zincir senkronu + devam.
        let log = SealedAuditLog::new(&path);
        sealed_events(&log, 2).await;

        let report = verify_audit_chain(&path);
        assert!(report.ok, "rapor: {report:?}");
        assert_eq!(report.entries, 5, "seq yeniden 1'den başlamamalı");
        assert_eq!(report.last_seq, Some(5));
    }

    #[tokio::test]
    async fn sealed_rejects_append_on_corrupted_chain() {
        let dir = TempDir::new();
        let path = dir.path().join("audit.jsonl");
        {
            let log = SealedAuditLog::new(&path);
            sealed_events(&log, 3).await;
        }

        // Kurcalama: ilk satırın action alanını değiştir.
        let content = must(fs::read_to_string(&path).await);
        let tampered = content.replacen("olay-0", "KURCALANDI", 1);
        assert_ne!(tampered, content, "kurcalama uygulanmalı");
        must(fs::write(&path, tampered).await);

        // Fail-closed: bozuk zincire yazım reddedilir.
        let log = SealedAuditLog::new(&path);
        let err = log
            .append(&AuditEvent::now("a", "yeni", "allow", "n"))
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("fail-closed"),
            "hata mesajı: {err}"
        );
        // Ve dosyaya yeni satır yazılmamış.
        let after = must(fs::read_to_string(&path).await);
        assert_eq!(after.lines().count(), 3, "kurcalama sonrası yazım yok");
        assert!(after.contains("KURCALANDI"), "kurcalanan satır yerinde");
    }

    #[tokio::test]
    async fn sealed_rotation_keeps_both_files_verifiable() {
        let dir = TempDir::new();
        let path = dir.path().join("audit.jsonl");
        let log = SealedAuditLog::with_max_file_bytes(&path, 1);

        sealed_events(&log, 3).await;

        let main = verify_audit_chain(&path);
        let backup = verify_audit_chain(&path.with_file_name("audit.jsonl.1"));
        assert!(main.ok, "ana: {main:?}");
        assert!(backup.ok, "yedek: {backup:?}");
        // Zincir seq rotasyonlarda devam eder; ana dosya son olayı taşır.
        assert_eq!(main.last_seq, Some(3));
        // Yedek dosyadaki son olayın prev bağlantısı kendi zinciri içinde geçerli.
        assert!(backup.last_seq.is_some());
    }

    #[test]
    fn chain_report_defaults_are_informative() {
        // Okunamayan yol: boş-başarılı rapor (dosya yok = henüz olay yok).
        let report = verify_audit_chain(Path::new("yok-böyle-bir-dizin/audit.jsonl"));
        assert!(report.ok);
        assert_eq!(report.entries, 0);
        assert!(report.last_seq.is_none());
    }

    #[tokio::test]
    async fn plain_and_sealed_logs_are_distinct_formats() {
        // Düz AuditLog dosyasına SealedAuditLog açılamaz: fail-closed ret.
        let dir = TempDir::new();
        let path = dir.path().join("audit.jsonl");
        let plain = AuditLog::new(&path);
        must(plain.append(&event("düz", Decision::Allow)).await);

        let sealed = SealedAuditLog::new(&path);
        let err = sealed
            .append(&AuditEvent::now("a", "karişik", "allow", "n"))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("fail-closed"), "hata: {err}");
    }
}
