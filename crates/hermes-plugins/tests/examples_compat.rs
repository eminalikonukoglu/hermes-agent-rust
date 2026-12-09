//! `examples/` üçlüsünün host uyum testi (L maddesi — compat hattı).
//!
//! `examples/echo`, `examples/greeter`, `examples/text-utils`
//! bağımsız projeleri `examples/build-all.ps1` ile wasm32 hedefine
//! derlenir; çıktılar `examples/<ad>/artifact/<ad>.wasm` olarak commit
//! edilir (karar: ikililer küçük — ≤14 KiB — ve offline test değerli).
//!
//! Bu test, `echo` örneğinden (Phase 4-I) farklı olarak:
//! - **gerçek manifest dosyalarını** (`examples/<ad>/hermes-plugin.toml`)
//!   ayrıştırır (manifest→host hattı uçtan uca),
//! - **import'lu modül yüklemesini** dener: `greeter` misafiri
//!   `hermes:plugin.log` import'unu beyan eder; host bunu her zaman
//!   bağlar (yetki gerektirmez) — yükleme başarılı olmalıdır,
//! - text-utils'ın **hata zarfı sözleşmesini** model-görür mesajla
//!   doğrular (`ToolOutput::Err`).
//!
//! **SKIP sözleşmesi:** ikili yoksa test hata vermez; yeniden derleme
//! komutunu yazan gerekçeli bir mesajla nazikçe geçer (gerekçe:
//! wasm32 hedefi kurulmamış olabilir; hermes testleri offline kalmalı
//! ve ikili kaybı CI'ı kırmamalıdır — bkz. `examples/*/README.md`).

#![cfg(feature = "wasm")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::Arc;

use hermes_core::ToolOutput;
use hermes_plugins::{Plugin, PluginContext, PluginManifest, WasmPluginHost};
use hermes_security::{
    AutoApprove, EgressDefault, ExecutionPolicy, FsAllowlist, MediumAction, NetworkEgress,
    PolicyEngine, ResourceQuotas,
};
use serde_json::{Value, json};

/// `examples/<ad>/artifact/<ad>.wasm` yolu.
fn example_artifact(example: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("examples")
        .join(example)
        .join("artifact")
        .join(format!("{example}.wasm"))
}

/// `examples/<ad>/hermes-plugin.toml` gerçek manifest'ini ayrıştırır.
fn example_manifest(example: &str) -> PluginManifest {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("examples")
        .join(example)
        .join("hermes-plugin.toml");
    let toml = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("manifest okunamadı {}: {e}", path.display()));
    PluginManifest::from_toml_str(&toml)
        .unwrap_or_else(|e| panic!("manifest ayrıştırılamadı {}: {e}", path.display()))
}

fn context() -> PluginContext {
    PluginContext::new(
        "examples-compat",
        "agent-1",
        Arc::new(PolicyEngine::new(
            FsAllowlist::default(),
            NetworkEgress::new(["*"], [], EgressDefault::Allow),
            ExecutionPolicy::new().with_medium(MediumAction::Allow),
        )),
        Arc::new(ResourceQuotas::default()),
        Arc::new(AutoApprove),
    )
}

/// İkili yoksa SKIP sözleşmesini uygular: `Some(bytes)` → test devam;
/// `None` → gerekçeli mesaj yazılıp test başarılı biter.
fn read_artifact_or_skip(example: &str) -> Option<Vec<u8>> {
    let path = example_artifact(example);
    if !path.exists() {
        eprintln!(
            "SKIP: {example} ikilisi yok: {}\n\
             Gerekçe: wasm32-unknown-unknown hedefi bu ortamda derlenmedi.\n\
             Eylem: examples/build-all.ps1 koşturun (repo kökünden).\n\
             Karar notu: examples/*/README.md (ikililer küçük, commit edilir;\n\
             yoklukta test offline kalmalı ve CI'ı kırmamalıdır).",
            path.display()
        );
        return None;
    }
    let bytes = std::fs::read(&path).unwrap();
    assert!(
        bytes.len() > 8 && bytes.starts_with(&[0x00, 0x61, 0x73, 0x6D]),
        "artifact geçerli wasm ön bilgisi taşımıyor: {}",
        path.display()
    );
    Some(bytes)
}

/// greeter: import'lu modül yüklemesi + log kanalı + hata zarfı.
///
/// Bu örnek compat hattının GENİŞLETİLMİŞ hâlidir: misafir
/// `hermes:plugin.log` import'unu beyan eder; host bu import'u her
/// zaman bağlar (yetki gerektirmez — deny-by-default zincirinin
/// istisnası) ve yükleme başarılı olmalıdır.
#[tokio::test]
async fn greeter_loads_with_import_and_greets() {
    let Some(bytes) = read_artifact_or_skip("greeter") else {
        return;
    };
    let manifest = example_manifest("greeter");
    let plugin = WasmPluginHost::new().load(&bytes, &manifest).unwrap();

    // tools() export'u gerçek modülden okunur.
    let tools = plugin.tools();
    assert_eq!(tools.len(), 1, "tools: {tools:?}");
    assert_eq!(tools[0].name, "greet");

    // Başarı: import çağrılır (host'a log gider), zarf üretimi sürer.
    let out = plugin
        .call_tool("greet", json!({"name": "Ada"}), &context())
        .await
        .unwrap();
    match out {
        ToolOutput::Ok(Value::Object(map)) => {
            assert_eq!(
                map.get("selam"),
                Some(&json!("Merhaba, Ada!")),
                "greet çıktısı: {map:?}"
            );
        }
        other => panic!("Ok bekleniyordu, geldi: {other:?}"),
    }

    // Sözleşme hatası: boş name → misafir hata zarfı → ToolOutput::Err.
    let out = plugin
        .call_tool("greet", json!({"name": ""}), &context())
        .await
        .unwrap();
    match out {
        ToolOutput::Err(reason) => {
            assert!(
                reason.contains("'name'"),
                "sebep üye adını taşımalı: {reason}"
            );
        }
        other => panic!("Err bekleniyordu, geldi: {other:?}"),
    }
}

/// text-utils: üç tool'un tam döngüsü + model-dostu hata sözleşmesi.
#[tokio::test]
async fn text_utils_tools_follow_contracts() {
    let Some(bytes) = read_artifact_or_skip("text-utils") else {
        return;
    };
    let manifest = example_manifest("text-utils");
    let plugin = WasmPluginHost::new().load(&bytes, &manifest).unwrap();

    // tools() gerçek modülden: üç tool, adlar manifest'le uyumlu.
    let tools = plugin.tools();
    let mut names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, vec!["reverse", "slugify", "word-count"]);

    // word-count: UTF-8 skaler sayımı + satır/kelime sözleşmesi.
    let out = plugin
        .call_tool(
            "word-count",
            json!({"text": "merhaba dunya\nikinci"}),
            &context(),
        )
        .await
        .unwrap();
    match out {
        ToolOutput::Ok(Value::Object(map)) => {
            assert_eq!(map.get("chars"), Some(&json!(20)), "çıktı: {map:?}");
            assert_eq!(map.get("lines"), Some(&json!(2)), "çıktı: {map:?}");
            assert_eq!(map.get("words"), Some(&json!(3)), "çıktı: {map:?}");
        }
        other => panic!("Ok bekleniyordu, geldi: {other:?}"),
    }

    // slugify: Unicode baytlar ayraç, ardışıklar tekilleşir (64 bayt sınırı).
    let out = plugin
        .call_tool("slugify", json!({"text": "Merhaba Dünya"}), &context())
        .await
        .unwrap();
    match out {
        ToolOutput::Ok(Value::Object(map)) => {
            assert_eq!(
                map.get("slug"),
                Some(&json!("merhaba-d-nya")),
                "çıktı: {map:?}"
            );
        }
        other => panic!("Ok bekleniyordu, geldi: {other:?}"),
    }

    // reverse: UTF-8 skaler-farkında ters çevirme (çok baytlı güvenli).
    let out = plugin
        .call_tool("reverse", json!({"text": "ağβc"}), &context())
        .await
        .unwrap();
    match out {
        ToolOutput::Ok(Value::Object(map)) => {
            assert_eq!(map.get("reversed"), Some(&json!("cβğa")), "çıktı: {map:?}");
        }
        other => panic!("Ok bekleniyordu, geldi: {other:?}"),
    }

    // Hata sözleşmesi: 'text' yok → tool-önekli model-dostu ret.
    let out = plugin
        .call_tool("word-count", json!({}), &context())
        .await
        .unwrap();
    match out {
        ToolOutput::Err(reason) => {
            assert!(
                reason.starts_with("word-count: "),
                "hata tool önekli olmalı: {reason}"
            );
            assert!(reason.contains("'text'"), "sebep: {reason}");
        }
        other => panic!("Err bekleniyordu, geldi: {other:?}"),
    }
}

/// echo (commitli örnek): minimal — Phase 4-I testinin `examples/`
/// karşılığı; kayıpsız yankı burada da korunur.
#[tokio::test]
async fn echo_example_round_trips_args() {
    let Some(bytes) = read_artifact_or_skip("echo") else {
        return;
    };
    let manifest = example_manifest("echo");
    let plugin = WasmPluginHost::new().load(&bytes, &manifest).unwrap();

    let args = json!({"selam": "dunya", "sayi": 7});
    let out = plugin
        .call_tool("echo", args.clone(), &context())
        .await
        .unwrap();
    match out {
        ToolOutput::Ok(Value::Object(map)) => {
            assert_eq!(map.get("args"), Some(&args), "ham yankı kayıpsız olmalı");
        }
        other => panic!("Ok bekleniyordu, geldi: {other:?}"),
    }
}
