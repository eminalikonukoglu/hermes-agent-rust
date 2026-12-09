//! Release smoke suit'i: `cargo build --release` ile üretilen `hermes`
//! ikilisini subprocess olarak çağıran uçtan uca (e2e) OFFLINE testler.
//!
//! Amaç (EKSIKLER-FAZ5 §K): release ikilisinin kullanıcı yüzeyi
//! (`--version`, `run`, `models`, `bench --brief`, `serve`) yayın öncesi
//! gerçek ikili üzerinde doğrulanır. Tüm vakalar offline koşar: provider
//! env'leri test içinde silinir, mock provider devrededir; ağ erişimi yoktur.
//!
//! SKIP davranışı: release ikilisi bulunamazsa test **atlanır** (SKIP) ve
//! nedeni basılır — CI'da yalnız `cargo test` koşulduğunda debug profilde
//! release binary üretilmez; suit yalnız release koşumlarında/dev-release
//! doğrulamasında devreye girer. İkili yolu `HERMES_RELEASE_BIN` env'i ile
//! override edilebilir (ör. paketlenmiş ikilinin duman testi).
//!
//! Çalıştırma:
//! ```text
//! cargo build --release
//! cargo test -p hermes-runtime --test release_smoke
//! ```

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Read as _;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// Serve başlangıcı için tolerans (release'de <1 sn; yavaş CI için pay).
const SERVE_STARTUP_DEADLINE: Duration = Duration::from_secs(30);

/// Kill sonrası sürecin inişine tolerans.
const SERVE_STOP_DEADLINE: Duration = Duration::from_secs(10);

/// Healthz yoklaması tek teketi (bağlantı/okuma zaman aşımı).
const HEALTHZ_TIMEOUT: Duration = Duration::from_secs(5);

/// Release ikilisini bulur; yoksa SKIP notu basıp `None` döner.
///
/// Sıra: `HERMES_RELEASE_BIN` env'i > `<workspace>/target/release/hermes(.exe)`.
fn release_binary(test_name: &str) -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("HERMES_RELEASE_BIN") {
        let path = PathBuf::from(explicit);
        if path.exists() {
            return Some(path);
        }
        println!(
            "SKIP [{test_name}]: HERMES_RELEASE_BIN yolu bulunamadı: {}",
            path.display()
        );
        return None;
    }

    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let file_name = if cfg!(windows) {
        "hermes.exe"
    } else {
        "hermes"
    };
    let path = manifest
        .join("..")
        .join("..")
        .join("target")
        .join("release")
        .join(file_name);
    let path = path.components().collect::<PathBuf>();
    if path.exists() {
        return Some(path);
    }
    println!(
        "SKIP [{test_name}]: release ikilisi yok ({}). Not: CI'da debug `cargo test` \
         koşusunda release binary üretilmez; suit `cargo build --release` sonrası \
         ya da `cargo test --release` ile anlamlıdır.",
        path.display()
    );
    None
}

/// Benzersiz geçici çalışma dizini (checkpoint/config yazımları izole).
fn temp_cwd(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "hermes-release-smoke-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Determinizm için çocuk süreçten silinen provider/çalışma ortamı env'leri:
/// dış oturumda set olsa bile (ör. canlı GLM anahtarı) smoke her zaman
/// offline mock'a düşer.
const SANITIZED_ENV: &[&str] = &[
    "HERMES_PROVIDER_BASE_URL",
    "HERMES_PROVIDER_API_KEY",
    "HERMES_PROVIDER_MODELS",
    "OPENAI_API_KEY",
    "HERMES_API_TOKEN",
    "HERMES_APPROVAL_MODE",
    "HERMES_DB",
    "HERMES_CDP_PORT",
];

/// `hermes` ikilisini verilen çalışma dizininde koşturur; stdout+stderr'i
/// yakalar (çocuk env'ler sanitize edilir).
fn run_binary(bin: &Path, cwd: &Path, args: &[&str]) -> (String, String, Option<i32>) {
    let mut command = Command::new(bin);
    command
        .args(args)
        .current_dir(cwd)
        .env_remove("HERMES_RELEASE_BIN");
    for key in SANITIZED_ENV {
        command.env_remove(key);
    }
    let output = command.output().expect("hermes ikilisi koşturulamadı");
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
        output.status.code(),
    )
}

/// Boşta kalan bir loopback portunu bulur (dinleyici kapatılır; küçük yarış
/// penceresi kabul edilir — smoke amaçlı yeterli).
fn free_loopback_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("ephemeral port atanamadı")
        .local_addr()
        .expect("local_addr")
        .port()
}

/// Basit HTTP GET: durum satırı + gövde döner (`Connection: close`).
///
/// reqwest'e bağımlılık YOK: tek healthz yoklaması için ham TCP yeterlidir;
/// bağlantı kurulamazsa `None` (sunucu henüz hazır değil sayılır).
fn http_get(host: &str, port: u16, path: &str) -> Option<(String, String)> {
    let mut stream = TcpStream::connect((host, port)).ok()?;
    stream.set_read_timeout(Some(HEALTHZ_TIMEOUT)).ok()?;
    stream.set_write_timeout(Some(HEALTHZ_TIMEOUT)).ok()?;
    let request =
        format!("GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n");
    use std::io::Write as _;
    stream.write_all(request.as_bytes()).ok()?;
    let mut buffer = Vec::new();
    // Sunucu `Connection: close` ile yanıttan sonra akışı kapatır; read
    // zaman aşımı yalnız askıda kalma sigortasıdır.
    let _ = stream.read_to_end(&mut buffer);
    let text = String::from_utf8_lossy(&buffer).into_owned();
    let (head, body) = match text.split_once("\r\n\r\n") {
        Some((head, body)) => (head.to_owned(), body.to_owned()),
        None => (text.clone(), String::new()),
    };
    let status = head.lines().next().unwrap_or_default().to_owned();
    Some((status, body))
}

/// Gövdedeki JSON `ok` alanını boşluk duyarsız arar (`{"ok":true}` veya
/// `{"ok": true}` ikisine de dayanıklı).
fn body_claims_ok(body: &str) -> bool {
    let compact: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    compact.contains("\"ok\":true")
}

// ---------------------------------------------------------------------------
// Smoke vakaları
// ---------------------------------------------------------------------------

#[test]
fn version_prints_crate_version() {
    let Some(bin) = release_binary("version_prints_crate_version") else {
        return;
    };
    let cwd = temp_cwd("version");

    let (stdout, stderr, code) = run_binary(&bin, &cwd, &["--version"]);

    assert_eq!(code, Some(0), "exit kodu 0 olmalı. stderr: {stderr}");
    // Sürüm iddiası CARGO_PKG_VERSION'dan gelir: entegratör 0.1.0 → 1.0.0
    // geçişi yaptığında test kırılmaz (N'nin çıktı zenginleştirmesi de
    // öneki koruduğu sürece geçer).
    let expected = format!("hermes {}", env!("CARGO_PKG_VERSION"));
    assert!(
        stdout.contains(&expected),
        "crate sürümü ({expected}) basılmalı: {stdout}"
    );
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn run_executes_mock_turn_offline() {
    let Some(bin) = release_binary("run_executes_mock_turn_offline") else {
        return;
    };
    let cwd = temp_cwd("run");

    let (stdout, stderr, code) = run_binary(&bin, &cwd, &["run", "release duman görevi"]);

    assert_eq!(code, Some(0), "turn başarılı olmalı. stderr: {stderr}");
    assert!(
        stdout.contains("sağlayıcı: mock"),
        "mock provider anons edilmeli: {stdout}"
    );
    assert!(
        stdout.contains("==> turn tamamlandı"),
        "turn tamamlanmalı: {stdout}"
    );
    assert!(
        stdout.contains("MOCK: release duman görevi"),
        "mock yankı görevi içermeli: {stdout}"
    );
    assert!(
        stdout.contains("Kullanım:"),
        "token kullanımı raporlanmalı: {stdout}"
    );
    // Checkpoint gerçekten yazılmış olmalı (release ikilisi kalıcı davranışı).
    assert!(
        cwd.join(".hermes/checkpoints").exists(),
        "checkpoint dizini oluşmalıydı"
    );
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn models_reports_mock_surface() {
    let Some(bin) = release_binary("models_reports_mock_surface") else {
        return;
    };
    let cwd = temp_cwd("models");

    let (stdout, stderr, code) = run_binary(&bin, &cwd, &["models"]);

    assert_eq!(code, Some(0), "stderr: {stderr}");
    assert!(
        stdout.contains("Model:"),
        "model satırı basılmalı: {stdout}"
    );
    assert!(
        stdout.contains("(mock — offline)"),
        "offline mock uç noktası raporlanmalı: {stdout}"
    );
    assert!(
        stdout.contains("Sağlayıcı:"),
        "sağlayıcı satırı basılmalı: {stdout}"
    );
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn bench_brief_writes_release_profile_reports() {
    let Some(bin) = release_binary("bench_brief_writes_release_profile_reports") else {
        return;
    };
    let cwd = temp_cwd("bench");
    let json_path = cwd.join("bench.json");
    let md_path = cwd.join("bench.md");

    let (stdout, stderr, code) = run_binary(
        &bin,
        &cwd,
        &[
            "bench",
            "--brief",
            "--json",
            json_path.to_str().unwrap(),
            "--markdown",
            md_path.to_str().unwrap(),
        ],
    );

    assert_eq!(
        code,
        Some(0),
        "bench koşusu başarılı olmalı. stderr: {stderr}"
    );

    // JSON: 5 senaryo + meta.profile == "release" (debug ikilisinde "debug"
    // olurdu; bu suit yalnız release ikilisini çağırdığı için kritik iddia).
    let content = std::fs::read_to_string(&json_path).unwrap();
    let report: serde_json::Value = serde_json::from_str(&content).unwrap();
    let scenarios = report["scenarios"].as_array().unwrap();
    assert_eq!(scenarios.len(), 5, "5 senaryo raporlanmalı");
    assert_eq!(
        report["meta"]["profile"].as_str().unwrap(),
        "release",
        "release ikilisi profili 'release' raporlamalı: {}",
        content
    );

    let markdown = std::fs::read_to_string(&md_path).unwrap();
    assert!(markdown.contains("## hermes bench raporu"));
    assert!(stdout.contains("JSON rapor yazıldı"));
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn serve_loopback_healthz_start_stop() {
    let Some(bin) = release_binary("serve_loopback_healthz_start_stop") else {
        return;
    };
    let cwd = temp_cwd("serve");
    let port = free_loopback_port();
    let stdout_path = cwd.join("serve-stdout.log");
    let stderr_path = cwd.join("serve-stderr.log");

    let mut command = Command::new(&bin);
    command
        .args(["serve", "--bind", &format!("127.0.0.1:{port}")])
        .current_dir(&cwd)
        .stdout(std::fs::File::create(&stdout_path).unwrap())
        .stderr(std::fs::File::create(&stderr_path).unwrap())
        .env_remove("HERMES_RELEASE_BIN");
    for key in SANITIZED_ENV {
        command.env_remove(key);
    }
    let mut child = command.spawn().expect("serve süreci başlatılamadı");

    // Başlat: healthz hazır olana dek yokla (loopback; harici ağ YOK).
    let started = poll_healthz(port, SERVE_STARTUP_DEADLINE);
    assert!(
        started,
        "serve {SERVE_STARTUP_DEADLINE:?} içinde healthz vermedi; stdout: {}, stderr: {}",
        std::fs::read_to_string(&stdout_path).unwrap_or_default(),
        std::fs::read_to_string(&stderr_path).unwrap_or_default()
    );
    // Hazır anonsu stdout'a basılmalı (LineWriter satır satır akıttığından
    // süreç yaşarken de dosya okunabilir).
    let serve_log = std::fs::read_to_string(&stdout_path).unwrap_or_default();
    assert!(
        serve_log.contains("Hermes API hazır"),
        "hazır anonsu basılmalı: {serve_log}"
    );

    // Durdur: kill + beklenen iniş.
    child.kill().expect("serve süreci sonlandırılamadı");
    let stopped = wait_within(&mut child, SERVE_STOP_DEADLINE);
    assert!(stopped, "serve {SERVE_STOP_DEADLINE:?} içinde inmedi");

    let _ = std::fs::remove_dir_all(&cwd);
}

/// Healthz'i başlangıç sonuna dek yoklar; 200 + `"ok":true` görürse `true`.
fn poll_healthz(port: u16, deadline: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < deadline {
        if let Some((status, body)) = http_get("127.0.0.1", port, "/healthz")
            && status.contains(" 200")
            && body_claims_ok(&body)
        {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

/// Sürecin `timeout` içinde inişini bekler (arıza durumunda `false`).
fn wait_within(child: &mut std::process::Child, timeout: Duration) -> bool {
    let start = Instant::now();
    loop {
        match child.try_wait().expect("try_wait başarısız") {
            Some(_) => return true,
            None if start.elapsed() >= timeout => return false,
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}
