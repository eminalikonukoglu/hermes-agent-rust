//! Canlı GLM duman testi: `hermes.toml.example` profilindeki OpenAI-uyumlu
//! uca gerçek bir turn atar (`hermes run` CLI yolunun aynısı:
//! `Runtime::from_config` → `build_gateway` → compatible transport).
//!
//! Test **koşulludur**: `HERMES_GLM_API_KEY` env'i dolu değilse sessizce
//! geçer — CI ve offline geliştirme bu dosyayı koşmaz. Anahtar ivmeX
//! credential store'undan beslenir:
//!
//! ```powershell
//! $env:HERMES_GLM_API_KEY = .\scripts\ivme-token.ps1
//! cargo test -p hermes-runtime --test glm_live -- --nocapture
//! ```
//!
//! Uç/model `HERMES_GLM_BASE_URL` ve `HERMES_GLM_MODEL` ile ezilebilir;
//! `HERMES_GLM_EXPECT_SUBSTRING` verilirse yanıtın o alt dizeyi (büyük/
//! küçük harf duyarsız) içerdiği de doğrulanır.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use hermes_runtime::RuntimeConfig;

fn base_url() -> String {
    std::env::var("HERMES_GLM_BASE_URL")
        .unwrap_or_else(|_| "https://api.yapayzekamerkezi.tr/genel/v1".to_owned())
}

fn model() -> String {
    std::env::var("HERMES_GLM_MODEL").unwrap_or_else(|_| "genel".to_owned())
}

#[tokio::test]
async fn live_glm_turn_completes_with_nonempty_response() {
    let Some(api_key) = std::env::var("HERMES_GLM_API_KEY")
        .ok()
        .map(|key| key.trim().to_owned())
        .filter(|key| !key.is_empty())
    else {
        eprintln!("atlandı: HERMES_GLM_API_KEY boş (canlı duman testi koşullu)");
        return;
    };

    // CLI yolu birebir: config'teki `api_key_env` ADI, değer env'de.
    // `build_gateway` bu env'i burada okur; değeri asla loglamıyoruz.
    let config = RuntimeConfig {
        model: model(),
        base_url: Some(base_url()),
        api_key_env: Some("HERMES_GLM_API_KEY".to_owned()),
        checkpoint_dir: Some(std::env::temp_dir().join("hermes-glm-live-ckpt")),
        ..RuntimeConfig::default()
    };
    let runtime = hermes_runtime::Runtime::from_config(config).unwrap();

    let report = runtime
        .run_turn("glm-live-smoke", "Tek cümleyle: 2+2 kaçtır?")
        .await
        .expect("canlı turn başarısız");

    assert!(
        report.is_completed(),
        "turn tamamlanmadı: events={:?}",
        report.events
    );
    assert!(
        !report.final_response.trim().is_empty(),
        "final yanıt boş"
    );

    if let Ok(expected) = std::env::var("HERMES_GLM_EXPECT_SUBSTRING") {
        if !expected.trim().is_empty() {
            let haystack = report.final_response.to_lowercase();
            let needle = expected.trim().to_lowercase();
            assert!(
                haystack.contains(&needle),
                "yanıt beklenen alt dizeyi içermiyor: {needle:?} / {haystack:?}"
            );
        }
    }
}
