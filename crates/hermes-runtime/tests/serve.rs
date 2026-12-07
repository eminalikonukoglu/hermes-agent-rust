//! `hermes serve` entegrasyon testleri: gerçek HTTP üzerinden (loopback,
//! ephemeral port; harici ağ YOK) healthz / auth / completions doğrulaması.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use hermes_api::{AppState, AuthConfig, ProviderBackend, ProviderBackendConfig, ServerConfig};
use hermes_runtime::mock::MockModelProvider;
use hermes_runtime::serve::{self, BackendChoice, ServeBackend};

const CHAT_BODY: &str =
    r#"{"model":"hermes-mock","messages":[{"role":"user","content":"selam dünya"}]}"#;

fn open_config() -> ServerConfig {
    ServerConfig::open(ProviderBackendConfig {
        base_url: "http://localhost:1/v1".to_owned(),
        api_key: None,
        models: Vec::new(),
    })
}

fn secured_config(token: &str) -> ServerConfig {
    ServerConfig::secured(
        token,
        ProviderBackendConfig {
            base_url: "http://localhost:1/v1".to_owned(),
            api_key: None,
            models: Vec::new(),
        },
    )
}

/// Router'ı ephemeral portta arka plana alır; base URL döner.
async fn spawn(state: AppState) -> (reqwest::Client, String) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("ephemeral bind");
    let addr = listener.local_addr().expect("local_addr");
    tokio::spawn(async move {
        hermes_api::serve(listener, state)
            .await
            .expect("serve bitmedi");
    });
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .expect("client");
    (client, format!("http://{addr}"))
}

#[tokio::test]
async fn healthz_is_open_and_ok() {
    let (state, _) = serve::app_state(BackendChoice::Mock, &open_config());
    let (client, base) = spawn(state).await;

    let response = client.get(format!("{base}/healthz")).send().await.unwrap();
    assert_eq!(response.status(), 200);
    let body: serde_json::Value = response.json().await.unwrap();
    assert_eq!(body["ok"], serde_json::json!(true));
}

#[tokio::test]
async fn secured_mode_rejects_missing_and_wrong_tokens() {
    let (state, _) = serve::app_state(BackendChoice::Mock, &secured_config("gizli-token"));
    let (client, base) = spawn(state).await;

    let missing = client
        .post(format!("{base}/v1/chat/completions"))
        .body(CHAT_BODY)
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 401);

    let wrong = client
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth("yanlis")
        .body(CHAT_BODY)
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), 401);
    let body: serde_json::Value = wrong.json().await.unwrap();
    assert!(body["error"]["message"].is_string(), "OpenAI hata şeması");

    // Models de auth'a tabidir.
    let models = client
        .get(format!("{base}/v1/models"))
        .send()
        .await
        .unwrap();
    assert_eq!(models.status(), 401);
}

#[tokio::test]
async fn secured_mode_accepts_correct_token_and_mock_completes() {
    let (state, _) = serve::app_state(BackendChoice::Mock, &secured_config("test123"));
    let (client, base) = spawn(state).await;
    let auth = reqwest::header::HeaderValue::from_static("Bearer test123");

    let models = client
        .get(format!("{base}/v1/models"))
        .header(reqwest::header::AUTHORIZATION, auth.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(models.status(), 200);
    let list: serde_json::Value = models.json().await.unwrap();
    assert_eq!(list["data"][0]["id"], serde_json::json!("hermes-mock"));

    let completion = client
        .post(format!("{base}/v1/chat/completions"))
        .header(reqwest::header::AUTHORIZATION, auth)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(CHAT_BODY)
        .send()
        .await
        .unwrap();
    assert_eq!(completion.status(), 200, "mock backend tamamlamalı");
    let body: serde_json::Value = completion.json().await.unwrap();
    let content = body["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or("");
    assert!(
        content.contains("MOCK:") && content.contains("selam dünya"),
        "mock yankısı beklenirdi, gelen: {content}"
    );
    assert_eq!(body["object"], serde_json::json!("chat.completion"));
}

#[tokio::test]
async fn unknown_model_is_404_when_catalog_nonempty() {
    let provider = Arc::new(MockModelProvider::new());
    let state = AppState {
        backend: Arc::new(ProviderBackend::new(
            provider,
            vec!["hermes-mock".to_owned()],
        )),
        auth: AuthConfig::open(),
    };
    let (client, base) = spawn(state).await;

    let body = r#"{"model":"yok-boyle-model","messages":[{"role":"user","content":"x"}]}"#;
    let response = client
        .post(format!("{base}/v1/chat/completions"))
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 404);
}

#[test]
fn backend_choice_resolves_without_env_mutation() {
    // Test determinizmi: FromEnv dışı seçimler env'e bakmaz.
    assert_eq!(BackendChoice::Mock.resolve(), ServeBackend::Mock);
    assert_eq!(BackendChoice::Upstream.resolve(), ServeBackend::Upstream);
}
