//! wiremock tabanlı senaryo 7 sözleşme testleri: gerçek
//! [`CompatibleTransport`] arıza eşlemesi + [`FallbackChain`] failover
//! davranışı (PLAN §13 senaryo 7; **gerçek ağ yok** — loopback mock).
//!
//! Kaplanan kesinti biçimleri (docs/16 §4 notuna paralel):
//! (a) anlık 5xx → [`ProviderError::Server`] → zincir bir sonraki hedefe
//!     geçer ve sağlıklı yedeğin yanıtını taşır,
//! (b) bağlantı reddi (kapalı port) → [`ProviderError::Network`] → failover,
//! (c) asılı hedef (2 sn gecikmeli yanıt) → istemci bütçesi penceresinde
//!     yanıt GELMEZ; istemci-taraflı bütçe (`tokio::time::timeout`) gerekliliği
//!     kanıtlanır (transport'un kendi istek bütçesi 120 sn'dir — docs/04 §4.1
//!     — test penceresinden uzundur),
//! (d) yarı-yanıt: akış açılır, bir delta akar, bozuk data çerçevesi hata
//!     öğesi üretir; zincir bu hatayı ÖĞE olarak taşır (orta-akış failover
//!     P0'da yapılmaz — docs/04 §4.3).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use wiremock::{MockServer, ResponseTemplate};

use hermes_core::{CompletionRequest, Message, ModelProvider, StreamEvent};
use hermes_provider_compatible::{CompatibleTransport, ProviderError};
use hermes_providers::{DefaultFailureClassifier, FallbackChain};
use hermes_runtime::mock::MockModelProvider;

fn capabilities() -> hermes_core::ProviderCapabilities {
    hermes_core::ProviderCapabilities {
        tool_calling: true,
        ..hermes_core::ProviderCapabilities::default()
    }
}

fn transport_at(base_url: String) -> CompatibleTransport {
    CompatibleTransport::for_endpoint(base_url, None, capabilities())
}

fn request() -> CompletionRequest {
    CompletionRequest::new("gpt-test", vec![Message::user("fallback sözleşme testi")])
}

async fn mount_chat(server: &MockServer, template: ResponseTemplate) {
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/chat/completions"))
        .respond_with(template)
        .mount(server)
        .await;
}

const NON_STREAM_FIXTURE: &str = r#"{
    "id": "chatcmpl-fault",
    "model": "gpt-test",
    "choices": [{
        "index": 0,
        "message": {"role": "assistant", "content": "SAĞLIKLI"},
        "finish_reason": "stop"
    }],
    "usage": {"prompt_tokens": 3, "completion_tokens": 2}
}"#;

/// Bir akışı hata öğesi görene kadar toplar; (olaylar, hata_var) döner.
async fn collect_until_error(mut stream: hermes_core::EventStream) -> (Vec<StreamEvent>, bool) {
    let mut events = Vec::new();
    let mut saw_error = false;
    while let Some(item) = stream.next().await {
        match item {
            Ok(event) => events.push(event),
            Err(_) => {
                saw_error = true;
                break;
            }
        }
    }
    (events, saw_error)
}

#[tokio::test]
async fn server_5xx_maps_and_chain_fails_over_to_healthy_target() {
    let faulty = MockServer::start().await;
    mount_chat(
        &faulty,
        ResponseTemplate::new(500).set_body_string("overloaded"),
    )
    .await;
    let healthy = MockServer::start().await;
    mount_chat(
        &healthy,
        ResponseTemplate::new(200)
            .insert_header("content-type", "application/json")
            .set_body_string(NON_STREAM_FIXTURE),
    )
    .await;

    let primary = transport_at(faulty.uri());

    // (a) Transport düzeyi: 5xx → Server sınıfı.
    let error = primary.complete(&request()).await.unwrap_err();
    let classified = error.downcast_ref::<ProviderError>().unwrap();
    assert!(
        matches!(classified, ProviderError::Server { .. }),
        "beklenen Server sınıfı: {classified:?}"
    );

    // (b) Zincir düzeyi: gerçek transport arızası → sağlıklı yedek yanıt.
    let chain = FallbackChain::new(
        vec![
            Arc::new(primary) as Arc<dyn ModelProvider>,
            Arc::new(transport_at(healthy.uri())) as Arc<dyn ModelProvider>,
        ],
        std::sync::Arc::new(DefaultFailureClassifier),
    );
    let response = chain.complete(&request()).await.unwrap();
    assert_eq!(response.content, "SAĞLIKLI");
}

#[tokio::test]
async fn connection_refused_maps_to_network_and_chain_recovers() {
    // Kapalı uç: gerçek bir dinleyici bağlanır ve HEMEN düşürülür; port
    // kapalı kalır (wiremock MockServer'ını düşürmek dinleyiciyi kapatmıyor
    // — kapalı-port senaryosu için OS düzeyi garanti kullanılır).
    let address = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap()
    };

    let primary = transport_at(format!("http://{address}"));
    let error = primary.complete(&request()).await.unwrap_err();
    let classified = error.downcast_ref::<ProviderError>().unwrap();
    assert!(
        matches!(classified, ProviderError::Network { .. }),
        "beklenen Network sınıfı: {classified:?}"
    );

    // Zincir: kapalı hedef → sağlıklı yedek (in-process mock).
    let chain = FallbackChain::with_providers(vec![
        Arc::new(primary) as Arc<dyn ModelProvider>,
        Arc::new(MockModelProvider::new()) as Arc<dyn ModelProvider>,
    ]);
    let response = chain.complete(&request()).await.unwrap();
    assert!(
        response.content.starts_with("MOCK: "),
        "yedek yanıt: {response:?}"
    );
}

#[tokio::test]
async fn hung_primary_stays_pending_past_client_budget() {
    let hung = MockServer::start().await;
    mount_chat(
        &hung,
        ResponseTemplate::new(200)
            .set_delay(Duration::from_secs(2))
            .set_body_string(NON_STREAM_FIXTURE),
    )
    .await;

    let chain = FallbackChain::with_providers(vec![
        Arc::new(transport_at(hung.uri())) as Arc<dyn ModelProvider>,
        Arc::new(MockModelProvider::new()) as Arc<dyn ModelProvider>,
    ]);

    // İstemci bütçesi (500 ms) içinde yanıt GELMEZ: bekleyen future kanıtı.
    // (Transport'un kendi istek bütçesi 120 sn — docs/04 §4.1 — test
    // penceresinden uzundur; üretim yolu bench/fallback.rs'teki
    // DeadlineProvider ölçümüdür.)
    let outcome =
        tokio::time::timeout(Duration::from_millis(500), chain.complete(&request())).await;
    assert!(
        outcome.is_err(),
        "asılı hedef bütçe penceresinde yanıt vermemeli; zincir kendisi bütçe uygulamaz"
    );
}

#[tokio::test]
async fn half_stream_surfaces_error_item_without_midstream_failover() {
    let faulty = MockServer::start().await;
    // Yarı-yanıt gövdesi: geçerli bir delta çerçevesi + bozuk data satırı
    // (JSON-olmayan payload → normalizer Server hatası).
    let partial_body = concat!(
        "data: {\"model\":\"gpt-test\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ka\"},\"finish_reason\":null}]}\n\n",
        "data: bozuk-json-değil\n\n",
    );
    mount_chat(
        &faulty,
        ResponseTemplate::new(200)
            .insert_header("content-type", "text/event-stream")
            .set_body_string(partial_body),
    )
    .await;

    let primary = transport_at(faulty.uri());

    // Transport düzeyi: akış AÇILIR (Ok döner), hata ÖĞE olarak yüzeye
    // gelir. Not: wiremock gövdeyi tek HTTP parçasında iletir; pump aynı
    // feed partisinde önceki olayları hatayla birlikte bırakabilir — bu
    // yüzden "hata öncesi delta" iddiası çerçevelemeye bağlıdır ve aranmaz
    // (sözleşme: hata ÖĞE'dir, açılış hatası DEĞİL — docs/04 §4.3).
    let stream = primary.stream(&request()).await.unwrap();
    let (_events, saw_error) = collect_until_error(stream).await;
    assert!(saw_error, "yarı-yanıt hata öğesi üretmeli");

    // Zincir düzeyi: orta-akış hatada failover YOK — aynı hata öğesi
    // zincirin stream'inden de yüzeye akar.
    let chain = FallbackChain::with_providers(vec![
        Arc::new(primary) as Arc<dyn ModelProvider>,
        Arc::new(MockModelProvider::new()) as Arc<dyn ModelProvider>,
    ]);
    let chain_stream = chain.stream(&request()).await.unwrap();
    let (_, chain_saw_error) = collect_until_error(chain_stream).await;
    assert!(
        chain_saw_error,
        "orta-akış hata zincirde öğe olarak akmalı (failover yok sözleşmesi)"
    );
}
