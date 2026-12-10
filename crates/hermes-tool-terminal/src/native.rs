//! Native terminal backend: `tokio::process` üzerine spawn-per-call modeli
//! (docs/10-adapters.md §5.1, §5.3 — Phase 1, PTY'siz).
//!
//! Güvenlik mekaniği (görev sözleşmesi + docs/10 §5.3/§5.4/§9 eşlemesi):
//! - **CWD izolasyonu:** her `exec` çağrısında çalışma dizini canonicalize edilir ve
//!   çalışma kökü altında olmadığında [`TerminalError::Policy`] ile reddedilir
//!   (`hermes-security` path-allowlist motorunun Phase 1 yerleşik karşılığı).
//! - **Temiz env:** çocuğa varsayılan olarak yalnızca platform temel seti
//!   ([`base_env_keys`]) geçer; ek değişkenler `ExecSpec::env_allow` beyaz
//!   listesiyle açıkça talep edilir. Provider/agent secret'ları sızamaz.
//! - **Bounded output:** stdout/stderr [`OutputBuffer`] ring buffer'a akar
//!   (akış başına üst sınır, taşarsa baştan atılır — tail korunur).
//! - **Sonlandırma:** timeout ve cancel süreç sonlandırmayı tetikler; Windows'ta
//!   `taskkill /T /F` ile ağaç kill (Job Object Phase 2 plan notu), Unix'te doğrudan
//!   `SIGKILL` (grup kill — setsid + killpg — Phase 2 işi). `kill_on_drop(true)`
//!   son güvenlik ağıdır; exec akışı yine de her süreci `wait` ile reap eder.
//!
//! PTY (ConPTY/ptyprocess) bu sürümde YOKTUR: docs/10 §14 Q2 açık sorusu
//! (`portable-pty` bağımlılığı mı, platform-özel minimal modül mü) Phase 1'de
//! bilinçli olarak ertelendi; interaktif/arkaplan oturumları Phase 2 kapsamıdır.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use async_trait::async_trait;
use tokio::io::AsyncReadExt;

use crate::backend::{ExecResult, ExecSpec, Health, TerminalBackend, TerminalError};
use crate::stream::OutputBuffer;

/// cwd-allowlist ihlalleri için politika kural adı (audit/olay kaydı için sabit).
pub const RULE_CWD_ALLOWLIST: &str = "cwd-allowlist";

/// Windows'ta konsol penceresi açılmasını engelleyen `CREATE_NO_WINDOW` bayrağı
/// (docs/10 §8 "hide flags").
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Süreç sonlandırma sonrası okuma görevlerine tanınan ek boşaltma (drain) süresi.
/// Torun süreçler pipe fd'lerini tutuyorsa EOF gecikebilir; snapshot bu durumda
/// o anki içeriği döndürür, `exec` asla kilitlenmez.
const READER_DRAIN_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// Çocuk süreç okuma taramalarında kullanılan tampon boyutu (8 KiB).
const READ_CHUNK: usize = 8 * 1024;

/// Çocuğa her durumda geçilen platform temel env seti (docs/10 §5.3; görev
/// sözleşmesindeki "varsayılan temiz env" listesi). Windows'ta cmd.exe'nin
/// çalışması için `SYSTEMROOT`/`COMSPEC` zorunludur; Unix'e `TMPDIR` eklenmiştir.
#[must_use]
pub fn base_env_keys() -> &'static [&'static str] {
    #[cfg(windows)]
    {
        &[
            "PATH",
            "LANG",
            "USERPROFILE",
            "HOMEDRIVE",
            "HOMEPATH",
            "TEMP",
            "TMP",
            "SYSTEMROOT",
            "SYSTEMDRIVE",
            "COMSPEC",
            "PATHEXT",
        ]
    }
    #[cfg(not(windows))]
    {
        &["PATH", "LANG", "HOME", "TMPDIR"]
    }
}

/// Env anahtar eşitliği: Windows'ta env adları büyük/küçük duyarsızdır.
fn env_key_eq(a: &str, b: &str) -> bool {
    #[cfg(windows)]
    {
        a.eq_ignore_ascii_case(b)
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

/// Temiz env hesabı: temel set + beyaz liste, üst süreçten lookup ile dolar.
///
/// `lookup` enjeksiyonu bilinçlidir — env scrub davranışı saf fonksiyon olarak
/// sınanabilir (büyüme için gerçek üst süreç env'ine dokunmadan test edilir).
#[must_use]
fn collect_env(
    env_allow: &[String],
    lookup: &dyn Fn(&str) -> Option<std::ffi::OsString>,
) -> Vec<(String, std::ffi::OsString)> {
    let mut out: Vec<(String, std::ffi::OsString)> = Vec::new();
    let push = |name: &str, out: &mut Vec<(String, std::ffi::OsString)>| {
        if out.iter().any(|(k, _)| env_key_eq(k, name)) {
            return;
        }
        if let Some(value) = lookup(name) {
            tracing::debug!(env = %name, "çocuk sürece env geçildi");
            out.push((name.to_owned(), value));
        } else {
            tracing::trace!(env = %name, "üst süreçte bulunmayan env anahtarı atlandı");
        }
    };
    for key in base_env_keys() {
        push(key, &mut out);
    }
    for key in env_allow {
        push(key, &mut out);
    }
    out
}

/// Üst süreçteki gerçek değerlerle çocuk env setini hesaplar.
///
/// Sıra: temel platform seti önce, `env_allow` sonrası; yinelenenler (Windows'ta
/// büyük/küçük duyarsız) tekrar eklenmez. Üst süreçte bulunmayan beyaz liste adları
/// sessizce atlanır.
#[must_use]
pub fn build_child_env(env_allow: &[String]) -> Vec<(String, std::ffi::OsString)> {
    collect_env(env_allow, &|name| std::env::var_os(name))
}

/// Windows canonicalize çıktısındaki `\\?\` önekini spawn-dostu biçime indirger.
///
/// cmd.exe ve birçok araç `\\?\C:\...` verbatim yollarında hatalı davranır;
/// karşılaştırma canonical (önekli) hâlde yapılır, spawn/dönüş değeri sadeleştirilir.
#[must_use]
fn strip_unc(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
        path.to_path_buf()
    }
    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
}

/// cwd çözümleme + allowlist denetimi (saf çekirdek; [`NativeBackend`] sarmalar).
///
/// `cwd=None` → çalışma kökü. Göreli yol köke bağlanır; mutlak yol doğrudan
/// canonicalize edilir. Sonuç kök altında değilse [`TerminalError::Policy`].
/// Symlink/junction kökten dışarı çözümlenirse reddedilir (canonicalize sonrası
/// denetim yapıldığından traversal koruması otomatiktir).
fn resolve_cwd_inner(
    root_display: &Path,
    root_canon: &Path,
    cwd: Option<&Path>,
) -> Result<PathBuf, TerminalError> {
    let Some(rel) = cwd else {
        return Ok(root_display.to_path_buf());
    };
    let absolute = if rel.is_absolute() {
        rel.to_path_buf()
    } else {
        root_display.join(rel)
    };
    let canonical = absolute
        .canonicalize()
        .map_err(|err| TerminalError::Policy {
            rule: RULE_CWD_ALLOWLIST,
            detail: format!(
                "çalışma dizini çözülemedi ({}): {}",
                err,
                absolute.display()
            ),
        })?;
    if !canonical.starts_with(root_canon) {
        return Err(TerminalError::Policy {
            rule: RULE_CWD_ALLOWLIST,
            detail: format!(
                "çalışma dizini çalışma kökünün dışında: {} (izinli kök: {})",
                canonical.display(),
                root_canon.display()
            ),
        });
    }
    Ok(strip_unc(&canonical))
}

/// Program adı Windows cmd yorumcusunu gösteriyor mu?
///
/// cmd.exe kendi komut satırı ayrıştırıcısına sahip olduğu için argümanların
/// yeniden tırnaklanması bozulur; bu durumda argümanlar `raw_arg` ile ham geçilir.
///
/// Windows'a özgüdür (`raw_arg`/`creation_flags` yalnız Windows spawn yolunda
/// çağrılır); diğer platformlarda derlemeye girmez (CI Linux ayağındaki
/// dead_code bulgusunun düzeltmesi).
#[cfg(windows)]
fn is_cmd_program(program: &str) -> bool {
    let lower = program.to_ascii_lowercase();
    lower == "cmd" || lower == "cmd.exe" || lower.ends_with(r"\cmd.exe")
}

/// Native backend: yerel süreçlerde spawn-per-call komut çalıştırma.
#[derive(Debug)]
pub struct NativeBackend {
    /// Spawn ve gösterim için önek-arındırılmış kök (Windows `\\?\`'siz).
    root_display: PathBuf,
    /// Allowlist karşılaştırması için canonical kök.
    root_canon: PathBuf,
    stopped: AtomicBool,
}

impl NativeBackend {
    /// Çalışma köküyle backend oluşturur. Kök diskte var olmalıdır
    /// (canonicalize başarısızsa hata döner — fail-closed).
    ///
    /// # Errors
    /// Kök dizin çözümlenemediğinde (`std::io::Error`) döner.
    pub fn new(working_dir_root: impl Into<PathBuf>) -> std::io::Result<Self> {
        let root = working_dir_root.into();
        let canonical = root.canonicalize()?;
        tracing::debug!(root = %canonical.display(), "native terminal backend başlatıldı");
        Ok(Self {
            root_display: strip_unc(&canonical),
            root_canon: canonical,
            stopped: AtomicBool::new(false),
        })
    }

    /// Çalışma kökü (spawn-dostu gösterim; varsayılan cwd ve göreli çözümleme tabanı).
    #[must_use]
    pub fn working_dir_root(&self) -> &Path {
        &self.root_display
    }

    /// `ExecSpec::cwd`'yi allowlist'e göre çözümler.
    fn resolve_cwd(&self, cwd: Option<&Path>) -> Result<PathBuf, TerminalError> {
        resolve_cwd_inner(&self.root_display, &self.root_canon, cwd)
    }

    async fn exec_inner(&self, spec: ExecSpec) -> Result<ExecResult, TerminalError> {
        if self.stopped.load(Ordering::Acquire) {
            return Err(TerminalError::BackendStopped);
        }
        if spec.cancel.is_cancelled() {
            return Err(TerminalError::Cancelled);
        }
        let cwd = self.resolve_cwd(spec.cwd.as_deref())?;

        let stdout_buf = Arc::new(OutputBuffer::new(spec.stdout_limit));
        let stderr_buf = Arc::new(OutputBuffer::new(spec.stderr_limit));

        // tokio::process::Command doğrudan kurulur (builder metotları &mut döndürdüğü
        // için zincir yerine deyim tarzı kullanılır). Windows'ta cmd için `raw_arg`
        // yeniden tırnaklamayı önler; CREATE_NO_WINDOW konsol penceresi açmaz.
        let mut command = tokio::process::Command::new(&spec.program);
        command.current_dir(&cwd);
        command.env_clear();
        for (key, value) in build_child_env(&spec.env_allow) {
            command.env(key, value);
        }
        command.stdin(Stdio::null());
        command.stdout(Stdio::piped());
        command.stderr(Stdio::piped());
        #[cfg(windows)]
        {
            if is_cmd_program(&spec.program) {
                for arg in &spec.args {
                    command.raw_arg(arg);
                }
            } else {
                command.args(&spec.args);
            }
            command.creation_flags(CREATE_NO_WINDOW);
        }
        #[cfg(not(windows))]
        {
            // Çocuk kendi süreç grubuna izole edilir (torun sinyal patlamasını önler);
            // grup bazlı kill Phase 2'de (setsid + killpg) tamamlanır.
            command.process_group(0);
            command.args(&spec.args);
        }
        // Son güvenlik ağı: exec akışı her süreci wait ile reap etse bile,
        // beklenmedik bir early-return/hatada süreç yetim kalmaz.
        command.kill_on_drop(true);

        let mut child = command.spawn().map_err(TerminalError::Io)?;
        let pid = child.id();
        tracing::debug!(backend = "native", pid = ?pid, program = %spec.program, cwd = %cwd.display(), "süreç başlatıldı");

        let stdout_pipe = child
            .stdout
            .take()
            .ok_or_else(|| TerminalError::Io(std::io::Error::other("stdout pipe alınamadı")))?;
        let stderr_pipe = child
            .stderr
            .take()
            .ok_or_else(|| TerminalError::Io(std::io::Error::other("stderr pipe alınamadı")))?;

        let stdout_task = tokio::spawn(drain_pipe(stdout_pipe, Arc::clone(&stdout_buf)));
        let stderr_task = tokio::spawn(drain_pipe(stderr_pipe, Arc::clone(&stderr_buf)));

        let started = Instant::now();
        enum Outcome {
            Exited,
            TimedOut,
            Cancelled,
        }
        let deadline = tokio::time::Instant::now() + spec.timeout;
        let outcome = tokio::select! {
            status = child.wait() => {
                if let Err(err) = status {
                    tracing::warn!(error = %err, "süreç bekleme hatası");
                }
                Outcome::Exited
            }
            _ = tokio::time::sleep_until(deadline) => Outcome::TimedOut,
            _ = spec.cancel.cancelled() => Outcome::Cancelled,
        };

        if !matches!(outcome, Outcome::Exited) {
            terminate(&mut child, pid).await;
        }
        // Reap garantisi: her yol burada bir kez daha bekler (zombie önleme,
        // docs/10 §7.5 — kill_on_drop yalnızca son güvenlik ağıdır).
        let status = match child.wait().await {
            Ok(status) => Some(status),
            Err(err) => {
                tracing::warn!(error = %err, "süreç reap edilemedi");
                None
            }
        };
        // Sözleşme: timeout/cancel/sinyal sonlanmalarında exit_code None'dır.
        // (Windows'ta TerminateProcess "1" gibi bir kod bırakabilir; doğal çıkışta
        // zaten None olabilir — Unix sinyali.)
        let natural_exit = status.as_ref().and_then(std::process::ExitStatus::code);
        let forced_exit = !matches!(outcome, Outcome::Exited);

        // Okuma görevleri EOF'ta biter; torun süreçler pipe tutuyorsa grace devreye girer.
        let drain = tokio::time::timeout(READER_DRAIN_GRACE, async {
            let _ = stdout_task.await;
            let _ = stderr_task.await;
        })
        .await;
        if drain.is_err() {
            tracing::debug!("okuma görevleri grace süresinde bitmedi; eldeki çıktı ile devam");
        }

        let stdout = String::from_utf8_lossy(&stdout_buf.snapshot()).into_owned();
        let stderr = String::from_utf8_lossy(&stderr_buf.snapshot()).into_owned();
        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let result = ExecResult {
            exit_code: if forced_exit { None } else { natural_exit },
            stdout,
            stderr,
            duration_ms,
            timed_out: matches!(outcome, Outcome::TimedOut),
            stdout_dropped: stdout_buf.dropped_bytes(),
            stderr_dropped: stderr_buf.dropped_bytes(),
        };
        tracing::info!(
            backend = "native",
            pid = ?pid,
            exit_code = ?result.exit_code,
            timed_out = result.timed_out,
            duration_ms = result.duration_ms,
            stdout_dropped = result.stdout_dropped,
            stderr_dropped = result.stderr_dropped,
            "komut tamamlandı"
        );
        Ok(result)
    }
}

/// Pipe'ı sonuna kadar okuyup ring buffer'a yazar (EOF/hata sonrası biter).
async fn drain_pipe<R>(mut pipe: R, buffer: Arc<OutputBuffer>)
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut chunk = vec![0u8; READ_CHUNK];
    loop {
        match pipe.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => buffer.push(&chunk[..n]),
            Err(err) => {
                tracing::debug!(error = %err, "çıkış akışı okunamadı");
                break;
            }
        }
    }
}

/// Süreci zorla sonlandırır. Windows'ta önce ağaç kill (`taskkill /T /F`;
/// Job Object Phase 2 plan notu), ardından doğrudan `kill` her platformda.
async fn terminate(child: &mut tokio::process::Child, pid: Option<u32>) {
    #[cfg(windows)]
    if let Some(pid) = pid {
        let mut killer = tokio::process::Command::new("taskkill");
        killer.args(["/PID", &pid.to_string(), "/T", "/F"]);
        killer.stdin(Stdio::null());
        killer.stdout(Stdio::null());
        killer.stderr(Stdio::null());
        killer.creation_flags(CREATE_NO_WINDOW);
        match killer.output().await {
            Ok(output) if output.status.success() => {
                tracing::debug!(pid, "süreç ağacı taskkill ile sonlandırıldı");
            }
            Ok(output) => {
                tracing::debug!(
                    pid,
                    stderr = %String::from_utf8_lossy(&output.stderr),
                    "taskkill başarısız — doğrudan kill'a düşülüyor"
                );
            }
            Err(err) => {
                tracing::debug!(pid, error = %err, "taskkill çalıştırılamadı — doğrudan kill'a düşülüyor");
            }
        }
    }
    #[cfg(not(windows))]
    {
        // Grup bazlı kill (setsid + killpg) Phase 2 işidir; şu an yalnızca doğrudan
        // çocuk SIGKILL alır. Torun süreçler pipe'ları kapatana kadar yaşayabilir.
        let _ = pid;
    }
    if let Err(err) = child.kill().await {
        tracing::debug!(error = %err, "doğrudan kill başarısız (süreç çoktan çıkmış olabilir)");
    }
}

#[async_trait]
impl TerminalBackend for NativeBackend {
    fn id(&self) -> &str {
        "native"
    }

    async fn exec(&self, cmd: ExecSpec) -> anyhow::Result<ExecResult> {
        Ok(self.exec_inner(cmd).await?)
    }

    async fn health(&self) -> Health {
        if self.stopped.load(Ordering::Acquire) {
            Health::Stopped
        } else {
            Health::Ready
        }
    }

    /// Backend'i durdurur; sonraki `exec` çağrıları [`TerminalError::BackendStopped]
    /// döner. Idempotenttir — Phase 2'de kayıtlı arkaplan süreçleri de settle eder
    /// (docs/10 §7.2); Phase 1'de spawn-per-call olduğundan kalıcı süreç yoktur.
    async fn shutdown(&self) {
        self.stopped.store(true, Ordering::Release);
        tracing::info!(backend = "native", "backend durduruldu");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Option'ı panik mesajıyla açar (clippy `expect_used` uyarısını atlamadan).
    fn require<T>(value: Option<T>, message: &str) -> T {
        match value {
            Some(value) => value,
            None => panic!("{message}"),
        }
    }

    /// Geçici kök dizini oluşturur (temp_dir altında, benzersiz ad).
    fn temp_root(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("hermes-term-native-{}-{}", std::process::id(), tag));
        let _ = fs::remove_dir_all(&dir);
        require(fs::create_dir_all(&dir).ok(), "test kökü oluşturulamadı");
        dir
    }

    /// Temiz env: beyaz liste dışındaki secret benzeri değişken çocuğa GEÇMEZ.
    #[test]
    fn env_scrub_hides_unlisted_vars() {
        let parent = |name: &str| match name {
            "PATH" => Some(std::ffi::OsString::from("/usr/bin")),
            "HERMES_TEST_SECRET" => Some(std::ffi::OsString::from("hunter2")),
            _ => None,
        };
        let clean = collect_env(&[], &parent);
        assert!(
            clean.iter().any(|(k, _)| k == "PATH"),
            "PATH temel setten geçmeli"
        );
        assert!(
            !clean.iter().any(|(k, _)| k == "HERMES_TEST_SECRET"),
            "beyaz liste dışındaki secret çocuğa sızmamalı"
        );

        let allowed = collect_env(&["HERMES_TEST_SECRET".to_owned()], &parent);
        let pair = allowed
            .iter()
            .find(|(k, _)| k == "HERMES_TEST_SECRET")
            .map(|(k, v)| (k.clone(), v.clone()));
        let (key, value) = require(pair, "izinli secret env'de bulunmalıydı");
        assert_eq!(key, "HERMES_TEST_SECRET");
        assert_eq!(value, "hunter2");
    }

    /// cwd allowlist: kök içinde çözümlenir, dışarı ve varolmayan yol reddedilir.
    #[test]
    fn cwd_allowlist_rules() {
        let root = temp_root("cwd");
        let sub = root.join("alt");
        require(fs::create_dir_all(&sub).ok(), "alt dizin oluşturulamadı");
        let root_canon = require(root.canonicalize().ok(), "kök canonicalize");
        let root_display = strip_unc(&root_canon);

        // None → kök
        let resolved = require(
            resolve_cwd_inner(&root_display, &root_canon, None).ok(),
            "varsayılan cwd çözümlenmeli",
        );
        assert!(resolved.starts_with(&root_display));

        // Göreli alt dizin → kök içinde
        let resolved = require(
            resolve_cwd_inner(&root_display, &root_canon, Some(Path::new("alt"))).ok(),
            "göreli alt dizin çözümlenmeli",
        );
        assert!(resolved.ends_with("alt"));

        // Göreli traversal kök dışına → reddedilir
        let outside = resolve_cwd_inner(&root_display, &root_canon, Some(Path::new("..")));
        match outside {
            Err(TerminalError::Policy { rule, .. }) => assert_eq!(rule, RULE_CWD_ALLOWLIST),
            other => panic!("kök dışı cwd reddedilmeliydi, gelen: {other:?}"),
        }

        // Var olmayan yol → reddedilir
        let missing = resolve_cwd_inner(&root_display, &root_canon, Some(Path::new("yokboyle")));
        assert!(matches!(missing, Err(TerminalError::Policy { .. })));

        // Mutlak kök dışı → reddedilir
        let parent_of_root = root.parent().unwrap_or_else(|| Path::new("/"));
        let absolute_outside = resolve_cwd_inner(&root_display, &root_canon, Some(parent_of_root));
        assert!(matches!(
            absolute_outside,
            Err(TerminalError::Policy { .. })
        ));

        let _ = fs::remove_dir_all(&root);
    }
}
