//! Native backend entegrasyon testleri — gerçek süreçlerle, çapraz platform.
//!
//! docs/10-adapters.md §11.1 conformance setinin Phase 1 çekirdeği:
//! - `test_execute_echo_and_exit_code` → `echo_captures_output`
//! - `test_timeout_kills_tree` → `timeout_terminates_process`
//! - cwd izolasyonu → `cwd_outside_root_refused` / `cwd_inside_root_runs`
//! - env politikası → `env_scrub_leaks_nothing`, `env_allow_passes_requested_var`
//! - `test_background_stream_tail_bounded` → `output_ring_buffer_bounds_and_keeps_tail`
//! - cancel → `cancel_token_terminates_process`
//! - lifecycle → `shutdown_stops_and_rejects`
//!
//! Windows notları: `cmd /C` ham argümanla çağrılır; testler cmd yerleşiklerini
//! kullanır (echo/cd/exit/ping). Unix notları: bash -c ve coreutils.
//! Platform dalları `cfg!` makrosu ile seçilir (derleme-time cfg атribute'u yerine)
//! böylece her platform her dalı derler, yalnızca doğru dal çalışır.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use anyhow::ensure;
use tokio_util::sync::CancellationToken;

use hermes_tool_terminal::backend::{ExecResult, ExecSpec, Health, TerminalBackend, TerminalError};
use hermes_tool_terminal::native::NativeBackend;
use hermes_tool_terminal::stream::MAX_STREAM_BYTES;

/// Sayacı: her test kendi benzersiz geçici kökünü alır (paralel test güvenliği).
static ROOT_SEQ: AtomicU32 = AtomicU32::new(0);

/// temp_dir altında benzersiz bir kök dizin oluşturur ve döndürür.
///
/// Temizlik panik durumunda atlanır (CI geçici dizini kabul eder); normal yolda
/// test sonunda silinir.
fn temp_root(tag: &str) -> PathBuf {
    let seq = ROOT_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "hermes-term-it-{}-{}-{tag}",
        std::process::id(),
        seq
    ));
    match std::fs::create_dir_all(&dir) {
        Ok(()) => dir,
        Err(err) => panic!("test kökü oluşturulamadı: {err}"),
    }
}

/// Backend kurulum yardımcısı (testler için panikli, mesajlı hata dönüşümü).
fn new_backend(root: &std::path::Path) -> NativeBackend {
    match NativeBackend::new(root) {
        Ok(backend) => backend,
        Err(err) => panic!("backend kurulamadı: {err}"),
    }
}

/// Test sonunda kökü silmeye çalışan yardımcı (best-effort).
fn cleanup_root(root: &std::path::Path) {
    let _ = std::fs::remove_dir_all(root);
}

/// Basit echo komutu: Windows'ta cmd yerleşik echo, Unix'te echo ikilisi.
fn echo_spec() -> ExecSpec {
    let mut spec = if cfg!(windows) {
        let mut s = ExecSpec::new("cmd");
        s.args = vec!["/C".to_owned(), "echo merhaba dunya".to_owned()];
        s
    } else {
        let mut s = ExecSpec::new("echo");
        s.args = vec!["merhaba dunya".to_owned()];
        s
    };
    spec.timeout = Duration::from_secs(20);
    spec
}

/// cwd yazdıran komut: Windows'ta `cmd /C cd`, Unix'te `pwd`.
fn print_cwd_spec() -> ExecSpec {
    if cfg!(windows) {
        let mut s = ExecSpec::new("cmd");
        s.args = vec!["/C".to_owned(), "cd".to_owned()];
        s
    } else {
        ExecSpec::new("pwd")
    }
}

/// En az 30 sn süren komut (timeout/cancel testleri için).
/// Windows: `ping -n 30 127.0.0.1` (yaklaşık 29 sn), Unix: `sleep 30`.
fn long_running_spec() -> ExecSpec {
    if cfg!(windows) {
        let mut s = ExecSpec::new("cmd");
        s.args = vec!["/C".to_owned(), "ping -n 30 127.0.0.1 > nul".to_owned()];
        s
    } else {
        let mut s = ExecSpec::new("sleep");
        s.args = vec!["30".to_owned()];
        s
    }
}

/// Çok satırlı, bilinen tekilleştirilmiş çıktı üreten komut (ring buffer testi).
/// Her satır "0123456789": Windows CRLF ile 12 byte, Unix LF ile 11 byte.
fn noisy_output_spec(lines: u32) -> ExecSpec {
    if cfg!(windows) {
        let mut s = ExecSpec::new("cmd");
        s.args = vec![
            "/C".to_owned(),
            format!("for /L %i in (1,1,{lines}) do @echo 0123456789"),
        ];
        s
    } else {
        let mut s = ExecSpec::new("bash");
        s.args = vec![
            "-c".to_owned(),
            format!("for i in $(seq 1 {lines}); do echo 0123456789; done"),
        ];
        s
    }
}

/// Çocuğun gördüğü env'in TAM listesini basan komut.
fn dump_env_spec() -> ExecSpec {
    if cfg!(windows) {
        let mut s = ExecSpec::new("cmd");
        s.args = vec!["/C".to_owned(), "set".to_owned()];
        s
    } else {
        ExecSpec::new("env")
    }
}

/// Belirli bir env değişkeninin değerini çocuğa yazdıran komut.
fn print_env_value_spec(var: &str) -> ExecSpec {
    if cfg!(windows) {
        let mut s = ExecSpec::new("cmd");
        s.args = vec!["/C".to_owned(), format!("echo %{var}%")];
        s
    } else {
        let mut s = ExecSpec::new("sh");
        s.args = vec!["-c".to_owned(), format!("echo ${var}")];
        s
    }
}

/// Bilinçli 7 çıkış koduyla biten komut.
fn exit_code_spec() -> ExecSpec {
    if cfg!(windows) {
        let mut s = ExecSpec::new("cmd");
        s.args = vec!["/C".to_owned(), "exit 7".to_owned()];
        s
    } else {
        let mut s = ExecSpec::new("bash");
        s.args = vec!["-c".to_owned(), "exit 7".to_owned()];
        s
    }
}

/// stderr'a yazan komut.
fn stderr_spec() -> ExecSpec {
    if cfg!(windows) {
        let mut s = ExecSpec::new("cmd");
        // cmd /C: "echo hata 1>&2" — raw_arg sayesinde yeniden tırnaklama yok.
        s.args = vec!["/C".to_owned(), "echo hata 1>&2".to_owned()];
        s
    } else {
        let mut s = ExecSpec::new("bash");
        s.args = vec!["-c".to_owned(), "echo hata >&2".to_owned()];
        s
    }
}

/// echo komutu çalışır, çıktı yakalanır ve çıkış kodu 0'dır.
#[tokio::test]
async fn echo_captures_output() -> anyhow::Result<()> {
    let root = temp_root("echo");
    let backend = new_backend(&root);
    let result = backend.exec(echo_spec()).await?;
    ensure!(
        result.exit_code == Some(0),
        "çıkış kodu beklenmedik: {:?}",
        result.exit_code
    );
    ensure!(
        result.stdout.contains("merhaba dunya"),
        "stdout çıktıyı yakalamadı: {:?}",
        result.stdout
    );
    ensure!(
        result.stdout_dropped == 0 && result.stderr_dropped == 0,
        "sınırlı olmayan akışta kayıp byte olmamalı"
    );
    cleanup_root(&root);
    Ok(())
}

/// Bilinçli çıkış kodu (0'dan farklı) doğru raporlanır.
#[tokio::test]
async fn exit_code_is_reported() -> anyhow::Result<()> {
    let root = temp_root("exit");
    let backend = new_backend(&root);
    let result = backend.exec(exit_code_spec()).await?;
    ensure!(
        result.exit_code == Some(7),
        "çıkış kodu 7 beklenirdi, gelen: {:?}",
        result.exit_code
    );
    cleanup_root(&root);
    Ok(())
}

/// stderr ayrı akışta yakalanır.
#[tokio::test]
async fn stderr_is_captured_separately() -> anyhow::Result<()> {
    let root = temp_root("stderr");
    let backend = new_backend(&root);
    let result = backend.exec(stderr_spec()).await?;
    ensure!(
        result.stderr.contains("hata"),
        "stderr yakalanmadı: {:?}",
        result.stderr
    );
    ensure!(
        !result.stdout.contains("hata"),
        "hata stdout'a karışmış: {:?}",
        result.stdout
    );
    cleanup_root(&root);
    Ok(())
}

/// Zaman aşımı: uyuyan süreç sonlandırılır, `timed_out` işaretlenir, exit None.
#[tokio::test]
async fn timeout_terminates_process() -> anyhow::Result<()> {
    let root = temp_root("timeout");
    let backend = new_backend(&root);
    let mut spec = long_running_spec();
    spec.timeout = Duration::from_millis(700);
    let started = std::time::Instant::now();
    let result = backend.exec(spec).await?;
    let elapsed = started.elapsed();
    ensure!(result.timed_out, "timed_out işaretlenmeli");
    ensure!(
        result.exit_code.is_none(),
        "zorla sonlandırılan sürecin exit kodu None olmalı: {:?}",
        result.exit_code
    );
    ensure!(
        elapsed < Duration::from_secs(15),
        "sonlandırma çok yavaş: {elapsed:?}"
    );
    cleanup_root(&root);
    Ok(())
}

/// cwd kök dışına çıkma: göreli traversal reddedilir.
#[tokio::test]
async fn cwd_outside_root_refused() -> anyhow::Result<()> {
    let root = temp_root("cwd-out");
    let backend = new_backend(&root);

    // Traversal ile kök dışı
    let mut spec = echo_spec();
    spec.cwd = Some(root.join(".."));
    let outcome = backend.exec(spec).await;
    let err = match outcome {
        Err(err) => err,
        Ok(result) => panic!("reddedilmeliydi, dönen: {result:?}"),
    };
    let policy = err.downcast_ref::<TerminalError>();
    ensure!(
        matches!(policy, Some(TerminalError::Policy { .. })),
        "politika hatası beklenirdi: {err:?}"
    );

    // Var olmayan cwd
    let mut spec = echo_spec();
    spec.cwd = Some(root.join("yok-boyle-dizin"));
    let outcome = backend.exec(spec).await;
    let err = match outcome {
        Err(err) => err,
        Ok(result) => panic!("reddedilmeliydi, dönen: {result:?}"),
    };
    ensure!(
        matches!(
            err.downcast_ref::<TerminalError>(),
            Some(TerminalError::Policy { .. })
        ),
        "politika hatası beklenirdi: {err:?}"
    );
    cleanup_root(&root);
    Ok(())
}

/// cwd kök içinde: göreli ve mutlak yollarla çalışır, `cd`/`pwd` konumu doğrular.
#[tokio::test]
async fn cwd_inside_root_runs() -> anyhow::Result<()> {
    let root = temp_root("cwd-in");
    let sub = root.join("alt");
    std::fs::create_dir_all(&sub)?;

    let backend = new_backend(&root);
    let mut spec = print_cwd_spec();
    spec.cwd = Some(PathBuf::from("alt"));
    let result = backend.exec(spec).await?;
    ensure!(
        result.stdout.contains("alt"),
        "komut alt dizinde çalışmalıydı: {:?}",
        result.stdout
    );

    // Mutlak yol da kabul edilir
    let mut spec = print_cwd_spec();
    spec.cwd = Some(sub.clone());
    let result = backend.exec(spec).await?;
    ensure!(
        result.stdout.contains("alt"),
        "mutlak cwd çalışmalıydı: {:?}",
        result.stdout
    );
    cleanup_root(&root);
    Ok(())
}

/// Env scrub: çocuk env'i beyaz liste + temel setle sınırlıdır; üst sürecin
/// cargo/test ortamındaki hiçbir değişken sızamaz.
#[tokio::test]
async fn env_scrub_leaks_nothing() -> anyhow::Result<()> {
    let root = temp_root("env-scrub");
    let backend = new_backend(&root);
    let allowed: Vec<String> = hermes_tool_terminal::native::base_env_keys()
        .iter()
        .map(|k| (*k).to_owned())
        .collect();

    let mut spec = dump_env_spec();
    spec.env_allow = allowed.clone();

    let result = backend.exec(spec).await?;
    let mut leaked: Vec<String> = Vec::new();
    let mut seen = 0usize;
    for line in result.stdout.lines() {
        // Windows `set` çıktısında `=C:` tarzı pseudo-değişkenler '=' ile başlar.
        let Some((name, _)) = line.split_once('=') else {
            continue;
        };
        if name.starts_with('=') || name.is_empty() {
            continue;
        }
        seen += 1;
        // cmd.exe başlangıçta PROMPT'u kendisi ekler ($P$G); üst süreç sızıntısı değildir.
        let known = allowed.iter().any(|a| a.eq_ignore_ascii_case(name))
            || name.eq_ignore_ascii_case("PROMPT");
        if !known {
            leaked.push(name.to_owned());
        }
    }
    ensure!(seen > 0, "env listesi boş geldi: {:?}", result.stdout);
    ensure!(
        leaked.is_empty(),
        "beyaz liste dışı env sızdı: {leaked:?} (çıktı: {:?})",
        result.stdout
    );
    cleanup_root(&root);
    Ok(())
}

/// env_allow: izin listesindeki var olan değişken çocuğa geçer (değer okunur).
#[tokio::test]
async fn env_allow_passes_requested_var() -> anyhow::Result<()> {
    let root = temp_root("env-allow");
    let backend = new_backend(&root);
    let mut spec = print_env_value_spec("PATH");
    spec.env_allow = vec!["PATH".to_owned()];
    let result = backend.exec(spec).await?;
    ensure!(
        !result.stdout.trim().is_empty(),
        "PATH değeri boş geldi: {:?}",
        result.stdout
    );
    cleanup_root(&root);
    Ok(())
}

/// Ring buffer: yüksek hacimli çıktıda baştan atılır, tail korunur, sayaç artar.
#[tokio::test]
async fn output_ring_buffer_bounds_and_keeps_tail() -> anyhow::Result<()> {
    let root = temp_root("ring");
    let backend = new_backend(&root);
    let mut spec = noisy_output_spec(50);
    spec.stdout_limit = 32; // ~600 byte çıktı → kesin taşma
    let result = backend.exec(spec).await?;
    ensure!(
        result.stdout_dropped > 0,
        "taşma kaydedilmeliydi (dropped={})",
        result.stdout_dropped
    );
    // atılan + tutulan, üretilen minimum hacmi (rakamlar) kapsamalı
    let produced_min: u64 = 50 * 10; // satır sonları hariç en az rakam sayısı
    ensure!(
        result.stdout_dropped + result.stdout.len() as u64 >= produced_min,
        "produced/dropped tutarsız: dropped={} len={}",
        result.stdout_dropped,
        result.stdout.len()
    );
    ensure!(
        result.stdout.len() <= 32,
        "arabellek sınırı aşıldı: {}",
        result.stdout.len()
    );
    ensure!(
        result.stdout.trim_end().contains("0123456789"),
        "tail korunmalıydı (yeni veri): {:?}",
        result.stdout
    );
    cleanup_root(&root);
    Ok(())
}

/// Büyük varsayılan limit: 1 MiB içinde kalan çıktı tam iletilir, kayıp yok.
#[tokio::test]
async fn default_limit_passes_small_output_intact() -> anyhow::Result<()> {
    let root = temp_root("limit");
    let backend = new_backend(&root);
    let spec = noisy_output_spec(20);
    ensure!(
        spec.stdout_limit == MAX_STREAM_BYTES,
        "varsayılan limit 1 MiB olmalı"
    );
    let result = backend.exec(spec).await?;
    ensure!(result.stdout_dropped == 0, "küçük çıktıda kayıp olmamalı");
    ensure!(
        result.stdout.matches("0123456789").count() == 20,
        "20 satır beklenirdi, gelen: {:?}",
        result.stdout
    );
    cleanup_root(&root);
    Ok(())
}

/// Cancel token: iptal sinyali süreci sonlandırır ve exec hızla döner.
#[tokio::test]
async fn cancel_token_terminates_process() -> anyhow::Result<()> {
    let root = temp_root("cancel");
    let backend = new_backend(&root);
    let mut spec = long_running_spec();
    let token = CancellationToken::new();
    spec.cancel = token.clone();
    let canceller = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(250)).await;
        token.cancel();
    });
    let started = std::time::Instant::now();
    let result = backend.exec(spec).await?;
    canceller.await?;
    let elapsed = started.elapsed();
    ensure!(
        result.exit_code.is_none(),
        "iptal edilen sürecin exit kodu None olmalı: {:?}",
        result.exit_code
    );
    ensure!(!result.timed_out, "iptal, timeout değildir");
    ensure!(
        elapsed < Duration::from_secs(15),
        "iptal çok yavaş: {elapsed:?}"
    );
    cleanup_root(&root);
    Ok(())
}

/// Yaşam döngüsü: health Ready → shutdown → Stopped, exec reddedilir, ikinci
/// shutdown idempotenttir.
#[tokio::test]
async fn shutdown_stops_and_rejects() -> anyhow::Result<()> {
    let root = temp_root("shutdown");
    let backend = new_backend(&root);
    ensure!(backend.health().await == Health::Ready, "başlangıç Ready");

    // Normal çalışma
    let _ = backend.exec(echo_spec()).await?;

    backend.shutdown().await;
    ensure!(
        backend.health().await == Health::Stopped,
        "shutdown sonrası Stopped"
    );
    let err = backend.exec(echo_spec()).await;
    match err {
        Err(e) => {
            ensure!(
                matches!(
                    e.downcast_ref::<TerminalError>(),
                    Some(TerminalError::BackendStopped)
                ),
                "BackendStopped beklenirdi: {e:?}"
            );
        }
        Ok(result) => panic!("durdurulmuş backend exec döndürmemeliydi: {result:?}"),
    }

    // İkinci shutdown: idempotent (panik/hata yok)
    backend.shutdown().await;
    ensure!(backend.health().await == Health::Stopped);
    cleanup_root(&root);
    Ok(())
}

/// Backend kimliği sözleşmesi.
#[test]
fn backend_id_is_native() {
    let root = temp_root("id");
    let backend = new_backend(&root);
    assert_eq!(backend.id(), "native");
    cleanup_root(&root);
}

/// ExecSpec varsayılanları sözleşmesi: 30 sn timeout, 1 MiB sınırlar, yeni token.
#[test]
fn exec_spec_defaults_match_contract() {
    let spec = ExecSpec::new("true");
    assert_eq!(spec.timeout, Duration::from_secs(30));
    assert_eq!(spec.stdout_limit, MAX_STREAM_BYTES);
    assert_eq!(spec.stderr_limit, MAX_STREAM_BYTES);
    assert!(spec.env_allow.is_empty());
    assert!(!spec.cancel.is_cancelled());
}

/// Sonuç, kırpılan akışta düşen byte metaverisini taşır (Truncated eşlemesi).
#[tokio::test]
async fn exec_result_carries_drop_metadata() -> anyhow::Result<()> {
    let root = temp_root("meta");
    let backend = new_backend(&root);
    let mut spec = noisy_output_spec(30);
    spec.stdout_limit = 16;
    let result: ExecResult = backend.exec(spec).await?;
    ensure!(result.stdout_dropped > 0, "dropped > 0 beklenirdi");
    ensure!(
        result.stdout.len() <= 16,
        "stdout sınırı aşmamalı: {}",
        result.stdout.len()
    );
    cleanup_root(&root);
    Ok(())
}
