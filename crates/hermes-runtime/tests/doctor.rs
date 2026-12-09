//! Phase 5 N — `hermes doctor` testleri (tamamen çevrimdışı).
//!
//! Snapshot senaryoları deterministiktir: env erişimi enjekte edilir
//! (gerçek süreç env'i okunmaz), sürüm satırı sabit beslenir, geçici
//! dizinler kullanılır. Ağ erişimi yoktur.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::PathBuf;

use hermes_runtime::cli::{DoctorInput, EnvLookup, Severity, run_doctor};

/// Benzersiz geçici dizin (drop'ta silinir).
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let base = std::env::temp_dir();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        for attempt in 0..128u32 {
            let candidate = base.join(format!(
                "hermes-doctor-{tag}-{}-{nanos}-{attempt}",
                std::process::id()
            ));
            match std::fs::create_dir(&candidate) {
                Ok(()) => return Self { path: candidate },
                Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("geçici dizin üretilemedi: {err}"),
            }
        }
        panic!("geçici dizin adı üretilemedi");
    }

    fn path(&self) -> &std::path::Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Sabit env haritasından okuyan enjekte edilebilir lookup.
fn env_lookup(map: HashMap<String, String>) -> EnvLookup {
    Box::new(move |name: &str| map.get(name).cloned())
}

/// Boş env (hiçbir HERMES_* tanımlı değil).
fn empty_env() -> EnvLookup {
    Box::new(|_| None)
}

const SABIT_SURUM: &str = "hermes 0.1.0 (profil=debug) — os=testos arch=testarch";

#[test]
fn default_profile_snapshot_is_deterministic() {
    // Config yok + boş env → tam snapshot (tüm metin sabit).
    let dir = TempDir::new("snapshot");
    let report = run_doctor(DoctorInput {
        config_path: None,
        base_dir: dir.path().to_path_buf(),
        env_lookup: empty_env(),
        version_info: SABIT_SURUM.to_owned(),
    });

    let expected = "hermes doctor — çevrimdışı ortam tanılama\n\
[OK]    surum: hermes 0.1.0 (profil=debug) — os=testos arch=testarch\n\
[UYARI] config: hermes.toml bulunamadı — varsayılan (mock/offline) profil; \
örnek: hermes.toml.example, rehber: docs/quickstart.md\n\
[OK]    model: model=mock\n\
[OK]    base_url: yok — offline mock provider\n\
[OK]    api_key_env: yok (kimlik doğrulamasız/mock uç)\n\
[OK]    checkpoint: dizin yazılabilir: .hermes/checkpoints\n\
[OK]    onay-modu: HERMES_APPROVAL_MODE tanımlı değil (auto)\n\
[OK]    cdp-port: HERMES_CDP_PORT tanımlı değil\n\
Özet: 7 tamam, 1 uyarı, 0 hata → exit kodu 0";
    assert_eq!(report.text, expected, "tam snapshot");
    assert_eq!(report.exit_code, 0, "uyarılar başarı sayılır");
}

#[test]
fn remote_provider_missing_env_is_worst_item_exit_4() {
    // Uzak base_url + api_key_env tanımsız → HATA(4); diğer hatalar 3
    // (approval env bozuk) — en kötü = 4.
    let dir = TempDir::new("remote-env");
    std::fs::write(
        dir.path().join("hermes.toml"),
        "model = \"gpt-yerel\"\nbase_url = \"https://api.ornek.com/v1\"\napi_key_env = \"ORNEK_API_KEY\"\n",
    )
    .unwrap();

    let mut map = HashMap::new();
    map.insert("HERMES_APPROVAL_MODE".to_owned(), "belki".to_owned());
    let report = run_doctor(DoctorInput {
        config_path: None,
        base_dir: dir.path().to_path_buf(),
        env_lookup: env_lookup(map),
        version_info: SABIT_SURUM.to_owned(),
    });

    assert_eq!(
        report.exit_code, 4,
        "en kötü kalem api_key_env(4): {}",
        report.text
    );
    assert!(
        report
            .text
            .contains("[HATA]  api_key_env: env 'ORNEK_API_KEY' tanımlı değil")
    );
    assert!(
        report
            .text
            .contains("[HATA]  onay-modu: HERMES_APPROVAL_MODE geçersiz: 'belki'")
    );
    assert!(report.text.contains("uzak uç: https://api.ornek.com/v1"));
    assert!(report.text.ends_with("exit kodu 4"));
    // Değer ASLA rapora sızmez.
    assert!(!report.text.contains("gizli"));
}

#[test]
fn missing_explicit_config_is_error_exit_3() {
    let dir = TempDir::new("explicit-eksik");
    let missing = dir.path().join("yok.toml");
    let report = run_doctor(DoctorInput {
        config_path: Some(missing),
        base_dir: dir.path().to_path_buf(),
        env_lookup: empty_env(),
        version_info: SABIT_SURUM.to_owned(),
    });
    assert_eq!(report.exit_code, 3);
    assert!(
        report
            .text
            .contains("[HATA]  config: config dosyası bulunamadı")
    );
    assert!(report.text.contains("quickstart.md"));
    // Sonraki kalemler (model/base_url) config olmadan atlanır.
    assert!(!report.text.contains("[UYARI] model"));
}

#[test]
fn broken_explicit_config_is_error_exit_3() {
    let dir = TempDir::new("explicit-bozuk");
    let path = dir.path().join("bozuk.toml");
    std::fs::write(&path, "model = [kesik\n").unwrap();
    let report = run_doctor(DoctorInput {
        config_path: Some(path),
        base_dir: dir.path().to_path_buf(),
        env_lookup: empty_env(),
        version_info: SABIT_SURUM.to_owned(),
    });
    assert_eq!(report.exit_code, 3);
    assert!(
        report
            .text
            .contains("[HATA]  config: config ayrıştırılamadı")
    );
}

#[test]
fn local_endpoint_missing_env_is_only_warning() {
    // Yerel uç + api_key_env tanımsız → WARN (yeterli; uzak değil).
    let dir = TempDir::new("yerel-uc");
    std::fs::write(
        dir.path().join("hermes.toml"),
        "base_url = \"http://localhost:11434/v1\"\napi_key_env = \"OLLAMA_KEY\"\n",
    )
    .unwrap();
    let report = run_doctor(DoctorInput {
        config_path: None,
        base_dir: dir.path().to_path_buf(),
        env_lookup: empty_env(),
        version_info: SABIT_SURUM.to_owned(),
    });
    assert_eq!(report.exit_code, 0);
    assert!(
        report
            .text
            .contains("[UYARI] api_key_env: env 'OLLAMA_KEY' tanımlı değil"),
        "yerel uç uyarısı: {}",
        report.text
    );
    assert!(report.text.contains("yerel uç: http://localhost:11434/v1"));
}

#[test]
fn defined_env_values_report_ok_without_leaking() {
    // Tanımlı env + geçerli onay modu + geçerli port → tamamen OK.
    let dir = TempDir::new("tamam");
    std::fs::write(
        dir.path().join("hermes.toml"),
        "base_url = \"http://127.0.0.1:9999/v1\"\napi_key_env = \"LOKAL_KEY\"\n",
    )
    .unwrap();
    let mut map = HashMap::new();
    map.insert("LOKAL_KEY".to_owned(), "gizli-deger".to_owned());
    map.insert("HERMES_APPROVAL_MODE".to_owned(), "deny".to_owned());
    map.insert("HERMES_CDP_PORT".to_owned(), "9222".to_owned());
    let report = run_doctor(DoctorInput {
        config_path: None,
        base_dir: dir.path().to_path_buf(),
        env_lookup: env_lookup(map),
        version_info: SABIT_SURUM.to_owned(),
    });
    assert_eq!(report.exit_code, 0);
    assert!(
        report
            .text
            .contains("[OK]    api_key_env: env 'LOKAL_KEY' tanımlı")
    );
    assert!(
        report
            .text
            .contains("[OK]    onay-modu: HERMES_APPROVAL_MODE: Deny")
    );
    assert!(
        report
            .text
            .contains("[OK]    cdp-port: HERMES_CDP_PORT: 9222")
    );
    // Env DEĞERİ raporlanmaz.
    assert!(!report.text.contains("gizli-deger"));
}

#[test]
fn unreadable_checkpoint_dir_warns_and_stays_exit_0() {
    // checkpoint_dir bir DOSYANIN altında → dizin açılamaz → WARN (turn
    // checkpoint arızasını uyarıyla taşır; exit 0 korunur).
    let dir = TempDir::new("ckpt-dosya");
    std::fs::write(dir.path().join("engel.txt"), "bu bir dosya").unwrap();
    std::fs::write(
        dir.path().join("hermes.toml"),
        "checkpoint_dir = \"engel.txt/checkpoints\"\n",
    )
    .unwrap();
    let report = run_doctor(DoctorInput {
        config_path: None,
        base_dir: dir.path().to_path_buf(),
        env_lookup: empty_env(),
        version_info: SABIT_SURUM.to_owned(),
    });
    assert_eq!(report.exit_code, 0);
    assert!(
        report.text.contains("[UYARI] checkpoint: dizin yazılamadı"),
        "checkpoint uyarısı: {}",
        report.text
    );
}

#[test]
fn bad_base_url_scheme_is_config_error() {
    let dir = TempDir::new("sema");
    std::fs::write(
        dir.path().join("hermes.toml"),
        "base_url = \"ftp://yanlis.example\"\n",
    )
    .unwrap();
    let report = run_doctor(DoctorInput {
        config_path: None,
        base_dir: dir.path().to_path_buf(),
        env_lookup: empty_env(),
        version_info: SABIT_SURUM.to_owned(),
    });
    assert_eq!(report.exit_code, 3);
    assert!(
        report
            .text
            .contains("[HATA]  base_url: base_url http(s) bekliyor: 'ftp://yanlis.example'")
    );
}

#[test]
fn doctor_command_via_run_reports_worst_exit() {
    // run() düzeyi: `hermes doctor --config yok.toml` → exit 3.
    let runtime_block = tokio::runtime::Runtime::new().unwrap();
    let code = runtime_block.block_on(hermes_runtime::cli::run([
        "hermes",
        "doctor",
        "--config",
        "yok-doctor.toml",
    ]));
    assert_eq!(code, 3);
}

#[test]
fn severity_marker_roundtrip() {
    // Sözleşme: dokümantasyon davranışı — UYARI exit 0, HATA exit > 0.
    let ok_check = hermes_runtime::cli::Check {
        id: "surum",
        severity: Severity::Ok,
        code: 0,
        message: "ok".to_owned(),
    };
    assert_eq!(hermes_runtime::cli::worst_exit(&[ok_check]), 0);
}
