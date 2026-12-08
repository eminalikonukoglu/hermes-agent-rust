//! Secret redaction kara-liste taraması — PLAN §14 "Secrets" + docs/05
//! §8.4 ("Args da taranır… audit kayıtları da temiz") gereksiniminin
//! kara-kutu doğrulaması.
//!
//! Her örnek gerçek sızıntı sınıfını temsil eder:
//! * **Tool argümanları**: JSON gövdesinde API anahtarı / parola /
//!   Authorization başlığı.
//! * **Provider hata gövdeleri**: OpenAI/Anthropic/OpenRouter tarzı hata
//!   mesajlarında anahtar yankısı.
//! * **Gateway mesajları**: Discord webhook URL'i, Slack `xoxb-` token'ı,
//!   GitHub PAT'i.
//!
//! Sözleşme: [`redact_secrets`] çıktısı **hiçbir** örnek sırı içeremez
//! (kara liste); ayrıca negatif örnekler maskelemenin aşırıya kaçmadığını
//! bağlar (yanlış pozitif bütçesi). Audit entegrasyonu: maskelemenin
//! audit'e **önce** uygulanması (docs/05 §8.4 sırası) örnek akışla test
//! edilir — audit dosyasının baytları ham sırrı taşımamalı.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use hermes_security::{AuditEvent, AuditLog, Decision, redact_secrets};

/// Örnek sır: kara listede her koşumda sabit (deterministik test).
const SECRET_VALUE: &str = "SIZINTI-DEGERI-xyz789";

/// Çıktı ham sırrı içermemeli; ayrıca `[REDACTED]` etiketi konmalı.
fn assert_masked(name: &str, output: &str) {
    assert!(
        !output.contains(SECRET_VALUE),
        "{name}: ham sır sızdı → {output}"
    );
    assert!(
        output.contains("[REDACTED]"),
        "{name}: maskeleme etiketi yok → {output}"
    );
}

// ---------------------------------------------------------------------------
// 1) Tool argümanları
// ---------------------------------------------------------------------------

#[test]
fn tool_args_json_corpus_is_clean() {
    // Tool çağrı argümanı (JSON): api_key + password alanları.
    let args = format!(
        r#"{{"command": "curl -s -H 'Authorization: Bearer {SECRET_VALUE}' https://api.example.com/v1/items", "env": {{"API_KEY": "{SECRET_VALUE}", "DB_PASSWORD": "{SECRET_VALUE}"}}}}"#
    );
    assert_masked("tool-args-json", &redact_secrets(&args));

    // Çıplak CLI argümanı: --token DEĞER
    let cli = format!("deploy --token {SECRET_VALUE} --region eu-west-1");
    assert_masked("tool-args-cli", &redact_secrets(&cli));

    // Çok satırlı YAML benzeri girdi.
    let yaml = format!("deploy:\n  api_key: {SECRET_VALUE}\n  password: '{SECRET_VALUE}'");
    assert_masked("tool-args-yaml", &redact_secrets(&yaml));
}

#[test]
fn tool_args_labeled_private_key_is_masked() {
    // Etiketli anahtar değeri maskelenir (JSON tırnaklı + düz biçimler).
    let quoted = format!(r#"{{"private_key": "{SECRET_VALUE}"}}"#);
    assert_masked("private-key-json", &redact_secrets(&quoted));

    let plain = format!("ssh-key file used: private_key={SECRET_VALUE}");
    assert_masked("private-key-plain", &redact_secrets(&plain));

    // Belgelenmiş sınır: çok satırlı PEM gövdesi (etiketsiz base64 bloğu)
    // satır-içi tarama kural setiyle yakalanamaz; bu sınıf dokümanda
    // "bilinen boşluk" olarak tutulur (bkz. modül raporu). Etiket
    // (-----BEGIN PRIVATE KEY-----) bile kural setinde değildir — v1'de
    // executor katmanı ham PEM'i çıktıdan kırparak bu boşluğu kapatır.
    let pem_block = "-----BEGIN PRIVATE KEY-----";
    assert_eq!(
        redact_secrets(pem_block),
        pem_block,
        "bilinen boşluk: PEM etiketi v1 kural setinde yok"
    );
}

// ---------------------------------------------------------------------------
// 2) Provider hata gövdeleri
// ---------------------------------------------------------------------------

#[test]
fn provider_error_body_corpus_is_clean() {
    // OpenAI tarzı: hata mesajı içinde sk- anahtarı yankısı.
    let openai = format!(
        r#"{{"error": {{"message": "Incorrect API key provided: sk-{SECRET_VALUE}. You can find your API key at https://platform.openai.com/account/api-keys.", "type": "invalid_request_error"}}}}"#
    );
    assert_masked("provider-openai-error", &redact_secrets(&openai));

    // Anthropic tarzı: başlık yankısı (header adı + değer).
    let anthropic = format!(
        r#"{{"error": {{"message": "invalid request", "header": "x-api-key: {SECRET_VALUE}"}}}}"#
    );
    assert_masked("provider-anthropic-error", &redact_secrets(&anthropic));

    // OpenRouter tarzı: sk-or-v1- anahtarı (sk- ön eki ailesi).
    let openrouter = "request failed: invalid key sk-or-v1-AbCdEfGhIjKlMnOpQrStUvWx";
    let out = redact_secrets(openrouter);
    assert!(
        !out.contains("AbCdEfGhIjKlMnOpQrStUvWx"),
        "openrouter anahtarı sızdı: {out}"
    );

    // 401 gövdesinde Bearer başlığı.
    let unauthorized =
        format!("HTTP/1.1 401 Unauthorized\nWWW-Authenticate: Bearer {SECRET_VALUE}");
    assert_masked("provider-401-bearer", &redact_secrets(&unauthorized));
}

// ---------------------------------------------------------------------------
// 3) Gateway mesajları
// ---------------------------------------------------------------------------

#[test]
fn gateway_message_corpus_is_clean() {
    // Discord webhook URL'i (JSON alan + çıplak URL).
    let discord_json = format!(
        r#"{{"webhook_url": "https://discord.com/api/webhooks/123456789012345678/{SECRET_VALUE}"}}"#
    );
    assert_masked(
        "gateway-discord-webhook-json",
        &redact_secrets(&discord_json),
    );

    let discord_bare =
        format!("https://discord.com/api/webhooks/123456789012345678/{SECRET_VALUE}");
    assert_masked(
        "gateway-discord-webhook-bare",
        &redact_secrets(&discord_bare),
    );

    // Slack bot token'ı (xoxb- ön ek ailesi).
    let slack = format!("channel webhook failed: xoxb-123456789-{SECRET_VALUE}-extra");
    let out = redact_secrets(&slack);
    assert!(!out.contains(SECRET_VALUE), "slack token sızdı: {out}");

    // GitHub PAT (ghp_ ön ek ailesi).
    let github = format!("git push rejected for ghp_{SECRET_VALUE}xxxx");
    let out = redact_secrets(&github);
    assert!(!out.contains(SECRET_VALUE), "github pat sızdı: {out}");

    // Gateway mesaj gövdesinde kullanıcı şifresi.
    let message = format!("message: 'login failed with password={SECRET_VALUE}'");
    assert_masked("gateway-message-password", &redact_secrets(&message));
}

// ---------------------------------------------------------------------------
// 4) Negatif örnekler: aşırı maskeleme yok (yanlış pozitif bütçesi)
// ---------------------------------------------------------------------------

#[test]
fn negative_cases_are_left_untouched() {
    let cases = [
        "tokens: 42",                       // çok kısa değer
        "passwordless login akışı",         // anahtar içinde anahtar değil
        "bkz https://example.com/docs?q=1", // sıradan URL
        "task-description yazıldı",         // kelime sınırı yok (sk- değil)
        "webhook sayısı: 12",               // webhook anahtar kelimesi yok
        "süre 42sn, kota %90",              // ayraçsız sayılar
        "sk-abc",                           // kısa devam karakteri
    ];
    for case in cases {
        assert_eq!(
            redact_secrets(case),
            case,
            "negatif örnek bozuldu (aşırı maskeleme): {case}"
        );
    }
}

#[test]
fn keyword_scanning_is_deliberately_aggressive_in_free_text() {
    // Bilinen ve kabul edilmiş davranış: keyword tarayıcı serbest metinde
    // 'token' + ≥4 karakterlik ardını maskeler (fail-safe yönünde aşırı
    // maskeleme, sızıntı riskinden yeğlenir). Değer-şekli doğrulaması
    // (şekil kontrolüyle daraltma) gelecekteki iyileştirme kalemidir.
    let out = redact_secrets("kullanıcı token analizini bitirdi");
    assert_eq!(out, "kullanıcı token [REDACTED] bitirdi");
}

#[test]
fn multibyte_content_is_preserved() {
    // Türkçe gövde + sır: maskelensin ama çevresindeki UTF-8 metin bozulmasın.
    // (Gerçekçi log örneği: anahtar adı İngilizce, çevre metin Türkçe.)
    let text = format!("bildirim: password {SECRET_VALUE} olarak ayarlandı — ğüşıöç");
    let out = redact_secrets(&text);
    assert!(!out.contains(SECRET_VALUE));
    assert!(out.contains("bildirim: password"));
    assert!(out.contains("olarak ayarlandı — ğüşıöç"));
}

// ---------------------------------------------------------------------------
// 5) Audit entegrasyonu: audit dosyasının baytları ham sırrı taşımamaz
// ---------------------------------------------------------------------------

#[tokio::test]
async fn audit_output_is_clean_when_redaction_runs_before_append() {
    // docs/05 §8.4 sırası: redaction, truncate/audit'ten ÖNCE gelir.
    // Aşağıdaki akış tüketicilerin (executor/gateway) sözleşme örneğidir:
    // ham metin → redact_secrets → AuditEvent.reason → AuditLog.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("audit.jsonl");
    let log = AuditLog::new(&path);

    let raw_error = format!("provider 401: api_key={SECRET_VALUE}");
    let redacted = redact_secrets(&raw_error);
    let event = AuditEvent::now(
        "agent-1",
        "web_fetch",
        Decision::Deny {
            reason: "kota".into(),
        }
        .as_label(),
        &redacted,
    );
    log.append(&event).await.unwrap();

    // Dosyanın tüm baytlarını tara: ham sır HİÇBİR satırda olmamalı.
    let content = std::fs::read_to_string(&path).unwrap();
    assert!(
        !content.contains(SECRET_VALUE),
        "audit dosyası ham sırrı taşıyor: {content}"
    );
    assert!(content.contains("[REDACTED]"), "maske audit'e taşınmalı");
}
