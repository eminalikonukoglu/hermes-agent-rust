//! `hermes` ikilisi için std::process tabanlı CLI testleri (Gün 7 demosunun
//! otomatik karşılığı). Tüm vakalar OFFLINE koşar: config'te `base_url`
//! olmadığından mock provider devrededir; ağ erişimi gereksinimi yoktur.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

/// Benzersiz geçici çalışma dizini (CLI'in checkpoint/config yazımları izole).
fn temp_cwd(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "hermes-cli-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// `hermes` ikilisini verilen çalışma dizininde ve argümanlarla koşturur.
fn run_binary(cwd: &std::path::Path, args: &[&str]) -> (String, String, Option<i32>) {
    let output = Command::new(env!("CARGO_BIN_EXE_hermes"))
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("hermes ikilisi koşturulamadı");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let code = output.status.code();
    (stdout, stderr, code)
}

#[test]
fn run_executes_single_turn_offline_and_prints_events() {
    let cwd = temp_cwd("run");

    let (stdout, stderr, code) = run_binary(&cwd, &["run", "Bildirim sistemini derle"]);

    assert_eq!(code, Some(0), "exit kodu 0 olmalı. stderr: {stderr}");
    assert!(
        stdout.contains("sağlayıcı: mock"),
        "mock provider anons edilmeli: {stdout}"
    );
    // Adım adım event basımı: faz geçişleri sırayla görünür.
    assert!(stdout.contains("==> faz: idle -> preparing"));
    assert!(stdout.contains("==> faz: preparing -> awaiting_model"));
    assert!(stdout.contains("==> faz: awaiting_model -> finalizing"));
    assert!(stdout.contains("==> faz: finalizing -> completed"));
    assert!(stdout.contains("==> turn tamamlandı"));
    // Mock yankı yanıtı görev metnini içerir.
    assert!(stdout.contains("MOCK: Bildirim sistemini derle"));
    assert!(stdout.contains("Yanıt:"));
    assert!(stdout.contains("Kullanım: giriş 10 token, çıkış 8 token"));

    // Checkpoint yazılmış olmalı (varsayılan config checkpoint'i açıktır).
    assert!(
        cwd.join(".hermes/checkpoints").exists(),
        "checkpoint dizini oluşmalıydı"
    );
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn run_prints_plan_for_numbered_task() {
    let cwd = temp_cwd("plan");

    let task = "1. Depoyu hazirla\n2. Sonra testleri dogrula";
    let (stdout, _, code) = run_binary(&cwd, &["run", task]);

    assert_eq!(code, Some(0));
    assert!(stdout.contains("Plan: 2 adım"), "plan basılmalı: {stdout}");
    assert!(stdout.contains("[action]"));
    assert!(stdout.contains("[verification]"));
    assert!(
        stdout.contains("(bağımlılık: "),
        "'Sonra' bağımlılığı basılmalı"
    );
    // DAG dalga satırı zinciri gösterir.
    assert!(stdout.contains("DAG dalgaları: "), "dalga satırı basılmalı");
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn run_rejects_empty_task_with_error() {
    let cwd = temp_cwd("empty");

    let (stdout, stderr, code) = run_binary(&cwd, &["run", "   "]);

    assert_ne!(code, Some(0), "boş görev hata vermeli");
    assert!(stdout.is_empty() || !stdout.contains("==> faz: finalizing -> completed"));
    let combined = format!("{stdout}{stderr}");
    assert!(
        combined.contains("görev metni boş"),
        "neden raporlanmalı: {combined}"
    );
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn run_with_explicit_config_honours_max_iterations() {
    let cwd = temp_cwd("config");
    let config_path = cwd.join("ozel.toml");
    std::fs::write(
        &config_path,
        "model = \"mock\"\nmax_iterations = 2\ntools_enabled = false\n",
    )
    .unwrap();

    let (stdout, stderr, code) = run_binary(&cwd, &["--config", "ozel.toml", "run", "görev"]);
    assert_eq!(code, Some(0), "stderr: {stderr}");
    assert!(stdout.contains("sağlayıcı: mock"));
    assert!(stdout.contains("==> turn tamamlandı"));
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn serve_reports_bind_failure_with_context() {
    // `hermes serve` artık gerçek sunucudur: geçersiz adres Türkçe bağlam
    // verir (eski stub davranışı kalktı; olumlu yol `tests/serve.rs`
    // içinde in-process doğrulanır).
    // Phase 5 N exit sözleşmesi: adres/port bağlama kullanım hatasıdır → 2
    // (eski genel hata kodu 1 sözleşmeyle değiştirildi).
    let cwd = temp_cwd("serve-bind-fail");

    let (stdout, stderr, code) = run_binary(&cwd, &["serve", "--bind", "999.999.999.999:1"]);

    assert_eq!(
        code,
        Some(2),
        "geçersiz adres exit 2 (kullanım) olmalı. stdout: {stdout}"
    );
    assert!(
        stderr.contains("dinlenemedi"),
        "bağlanma hatası bağlam içermeli: {stderr}"
    );
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn models_reports_active_surface() {
    let cwd = temp_cwd("models");

    let (stdout, stderr, code) = run_binary(&cwd, &["models"]);

    assert_eq!(code, Some(0), "stderr: {stderr}");
    assert!(stdout.contains("Model:          mock"));
    assert!(stdout.contains("Sağlayıcı:      mock"));
    assert!(stdout.contains("(mock — offline)"));
    assert!(stdout.contains("Maks. iterasyon: 8"));
    assert!(stdout.contains("Tool'lar:       kapalı"));
    assert!(stdout.contains("tool_calling=true"));
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn version_and_help_are_wired() {
    let cwd = temp_cwd("help");

    let (stdout, _, code) = run_binary(&cwd, &["--version"]);
    assert_eq!(code, Some(0));
    // Sürüm dinamik doğrulanır (sürüm yükseltmelerinde test kırılmasın):
    // --version çıktısı "hermes <sürüm> (profil=…)" biçimindedir.
    assert!(
        stdout.contains(concat!("hermes ", env!("CARGO_PKG_VERSION"))),
        "sürüm basılmalı: {stdout}"
    );

    let (help, _, code) = run_binary(&cwd, &["--help"]);
    assert_eq!(code, Some(0));
    assert!(help.contains("run"), "run komutu help'te görünmeli");
    assert!(help.contains("serve"), "serve komutu help'te görünmeli");
    assert!(help.contains("models"), "models komutu help'te görünmeli");
    assert!(help.contains("--config"), "config flag'i help'te görünmeli");
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn run_without_config_file_uses_defaults() {
    // cwd'de hermes.toml YOK: load_optional varsayılana düşer; yine offline.
    let cwd = temp_cwd("noconfig");
    assert!(!cwd.join("hermes.toml").exists());

    let (stdout, _, code) = run_binary(&cwd, &["run", "config'siz görev"]);
    assert_eq!(code, Some(0));
    assert!(stdout.contains("MOCK: config'siz görev"));
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn run_with_broken_config_fails_loudly() {
    let cwd = temp_cwd("brokenconfig");
    std::fs::write(cwd.join("bozuk.toml"), "model = [kesik\n").unwrap();

    let (stdout, stderr, code) = run_binary(&cwd, &["--config", "bozuk.toml", "run", "görev"]);
    assert_ne!(code, Some(0), "bozuk config hata vermeli");
    let combined = format!("{stdout}{stderr}");
    assert!(
        combined.contains("ayrıştırılamadı") || combined.contains("config"),
        "config hatası raporlanmalı: {combined}"
    );
    let _ = std::fs::remove_dir_all(&cwd);
}

/// `--approval deny` bayrağı mevcut offline akışı bozmaz (varsayılan auto
/// davranışı korunur; deny modda onay isteyecek tool çağrısı mock'ta yok).
#[test]
fn approval_deny_flag_is_accepted() {
    let cwd = temp_cwd("approval-deny");

    let (stdout, stderr, code) = run_binary(&cwd, &["--approval", "deny", "run", "onaysız görev"]);
    assert_eq!(code, Some(0), "stderr: {stderr}");
    assert!(stdout.contains("==> turn tamamlandı"));
    let _ = std::fs::remove_dir_all(&cwd);
}

/// Geçersiz onay modu değeri başlangıçta reddedilir (fail-closed).
#[test]
fn approval_invalid_value_fails_at_parse_time() {
    let cwd = temp_cwd("approval-invalid");

    let (stdout, stderr, code) = run_binary(&cwd, &["--approval", "yanlis", "models"]);
    assert_ne!(code, Some(0), "geçersiz onay modu hata vermeli");
    let combined = format!("{stdout}{stderr}");
    assert!(
        combined.contains("auto|deny"),
        "geçerli değerler raporlanmalı: {combined}"
    );
    let _ = std::fs::remove_dir_all(&cwd);
}

/// `--tools filesystem` tool motorunu açar ve models çıktısında registry
/// yüzeyini gösterir (eski `kapalı` satırı açık davranışa döner).
#[test]
fn tools_flag_enables_registry_in_models_output() {
    let cwd = temp_cwd("tools-flag");

    let (stdout, stderr, code) = run_binary(&cwd, &["--tools", "filesystem", "models"]);
    assert_eq!(code, Some(0), "stderr: {stderr}");
    assert!(
        stdout.contains("Tool'lar:       açık") && stdout.contains("read_file"),
        "filesystem tool'ları raporlanmalı: {stdout}"
    );
    let _ = std::fs::remove_dir_all(&cwd);
}

/// Bilinmeyen tool seti adı başlangıçta reddedilir.
#[test]
fn tools_flag_unknown_set_fails_loudly() {
    let cwd = temp_cwd("tools-invalid");

    let (stdout, stderr, code) = run_binary(&cwd, &["--tools", "filesystem,yasak", "models"]);
    assert_ne!(code, Some(0), "bilinmeyen tool seti hata vermeli");
    let combined = format!("{stdout}{stderr}");
    assert!(
        combined.contains("yasak"),
        "hatalı set adı raporlanmalı: {combined}"
    );
    let _ = std::fs::remove_dir_all(&cwd);
}

// ------------------------------------------------------------------
// `hermes bench` — PLAN §13 ilk küme (JSON + markdown rapor e2e)
// ------------------------------------------------------------------

/// `bench --brief`: JSON + markdown dosya yollarıyla koşar ve çıktıyı doğrular.
#[test]
fn bench_subcommand_writes_json_and_markdown_reports() {
    let cwd = temp_cwd("bench-files");
    let json_path = cwd.join("bench.json");
    let md_path = cwd.join("bench.md");
    let (stdout, stderr, code) = run_binary(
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
    assert!(
        stdout.contains("JSON rapor yazıldı"),
        "JSON yolu raporlanmalı: {stdout}"
    );
    assert!(
        stdout.contains("Markdown rapor yazıldı"),
        "markdown yolu raporlanmalı: {stdout}"
    );

    // JSON: 5 senaryo, yüzdelikler tutarlı, ham örnek dolu, meta taşınır.
    let content = std::fs::read_to_string(&json_path).unwrap();
    let report: Value = serde_json::from_str(&content).unwrap();
    let scenarios = report["scenarios"].as_array().unwrap();
    assert_eq!(scenarios.len(), 5, "5 senaryo raporlanmalı");
    let ids: Vec<&str> = scenarios
        .iter()
        .map(|scenario| scenario["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        vec![
            "tool_dispatch",
            "queue_tool_calls",
            "queue_messages",
            "memory_recall",
            "dag_orchestration"
        ]
    );
    for scenario in scenarios {
        let p50 = scenario["p50_ms"].as_f64().unwrap();
        let p95 = scenario["p95_ms"].as_f64().unwrap();
        let p99 = scenario["p99_ms"].as_f64().unwrap();
        assert!(p50 > 0.0, "p50 pozitif olmalı: {scenario:?}");
        assert!(
            p95 >= p50 && p99 >= p95,
            "yüzdelik sırası bozuk: {scenario:?}"
        );
        assert!(
            !scenario["samples"].as_array().unwrap().is_empty(),
            "ham örnek taşınmalı"
        );
    }
    assert_eq!(report["meta"]["profile"].as_str().unwrap(), "debug");
    assert!(
        report["meta"]["generated_at_utc"]
            .as_str()
            .unwrap()
            .ends_with('Z')
    );

    // Markdown: tablo + senaryo adları.
    let markdown = std::fs::read_to_string(&md_path).unwrap();
    assert!(markdown.contains("| Senaryo | Operasyon | Örnek | p50 | p95 | p99 |"));
    assert!(markdown.contains("tool_dispatch"));
    assert!(markdown.contains("memory_recall"));
    assert!(markdown.contains("Yöntem:"));

    let _ = std::fs::remove_dir_all(&cwd);
}

/// `bench --brief` markdown yolu verilmezse tabloyu stdout'a basar.
#[test]
fn bench_subcommand_prints_markdown_to_stdout_by_default() {
    let cwd = temp_cwd("bench-stdout");

    let (stdout, stderr, code) = run_binary(&cwd, &["bench", "--brief"]);
    assert_eq!(code, Some(0), "stderr: {stderr}");
    assert!(
        stdout.contains("## hermes bench raporu"),
        "rapor başlığı basılmalı: {stdout}"
    );
    assert!(stdout.contains("dag_orchestration"));

    let _ = std::fs::remove_dir_all(&cwd);
}

/// Geçersiz JSON yolu CLI hatası üretir (fail-closed yazım davranışı).
#[test]
fn bench_json_write_failure_is_reported() {
    let cwd = temp_cwd("bench-badpath");
    // Var olmayan dizin → yazım hatası, exit 1.
    let (stdout, stderr, code) =
        run_binary(&cwd, &["bench", "--brief", "--json", "yok-dizin/out.json"]);
    assert_ne!(code, Some(0), "yazılamayan yol hata vermeli");
    let combined = format!("{stdout}{stderr}");
    assert!(
        combined.contains("JSON rapor yazılamadı"),
        "hata bağlamı raporlanmalı: {combined}"
    );
    let _ = std::fs::remove_dir_all(&cwd);
}
