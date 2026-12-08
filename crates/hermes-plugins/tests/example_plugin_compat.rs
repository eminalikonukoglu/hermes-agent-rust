//! Gerçek Rust→wasm32 örnek plugin'in host uyum testi (I maddesi).
//!
//! `tests/example-plugin/` bağımsız projesi `build-wasm.ps1` ile
//! derlenir; çıktı `tests/example-plugin/artifact/echo.wasm` kayıt
//! edilir. Bu test, ikili VARSA host'a yükleyip tam tool çağrısı
//! döngüsünü doğrular — WAT fixture'larının yerini gerçek derlenmiş
//! modül alabilmelidir.
//!
//! **SKIP sözleşmesi:** ikili yoksa test hata vermez; yeniden derleme
//! komutunu yazan gerekçeli bir mesajla nazikçe geçer (gerekçe:
//! wasm32 hedefi kurulmamış olabilir; hermes testleri offline kalmalı
//! ve ikili kaybı CI'ı kırmamalıdır — karar `example-plugin/README.md`).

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

/// Örnek plugin ikilisinin yolu (crate manifest'ine göre).
fn artifact_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("example-plugin")
        .join("artifact")
        .join("echo.wasm")
}

/// Compat manifest'i: `echo` uygulanmış; `ghost` BİLDİRİLMİŞ ama
/// misafirde uygulanmamış (misafir hata zarfı yolunu sınamak için).
fn manifest() -> PluginManifest {
    PluginManifest::from_toml_str(
        "[plugin]\nname = \"example-echo\"\nversion = \"0.1.0\"\napi_version = \"1\"\n\
         description = \"örnek Rust→wasm32 plugin\"\n\
         [permissions]\nnetwork = false\nfilesystem = false\n\
         [tools]\nenabled = [\"echo\", \"ghost\"]\n",
    )
    .unwrap()
}

fn context() -> PluginContext {
    PluginContext::new(
        "example-echo",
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

#[tokio::test]
async fn real_compiled_plugin_loads_and_round_trips() {
    let path = artifact_path();
    if !path.exists() {
        // SKIP sözleşmesi: gerekçeli, eyleme dönük mesaj; test başarılı biter.
        eprintln!(
            "SKIP: örnek plugin ikilisi yok: {}\n\
             Gerekçe: wasm32-unknown-unknown hedefi bu ortamda derlenmedi.\n\
             Eylem: crates/hermes-plugins/tests/example-plugin/build-wasm.ps1 koşturun.\n\
             Karar notu: example-plugin/README.md (ikili küçük olduğu için commit edilir;\n\
             yokluğunda test offline kalmalı ve CI'ı kırmamalıdır).",
            path.display()
        );
        return;
    }
    let bytes = std::fs::read(&path).unwrap();
    assert!(
        bytes.len() > 8 && bytes.starts_with(&[0x00, 0x61, 0x73, 0x6D]),
        "artifact geçerli wasm ön bilgisi taşımıyor: {}",
        path.display()
    );

    let plugin = WasmPluginHost::new().load(&bytes, &manifest()).unwrap();

    // 1) tools() export'u gerçek modülden okunur.
    let tools = plugin.tools();
    assert_eq!(tools.len(), 1, "tools: {tools:?}");
    assert_eq!(tools[0].name, "echo");
    assert!(tools[0].parameters.is_object(), "şema nesne olmalı");

    // 2) call_tool döngüsü: iç içe argümanlar kayıpsız yankılanır.
    let args = json!({
        "selam": "dunya",
        "sayı": 7,
        "iç": { "dizi": [1, 2, { "k": "v}son" }] }
    });
    let out = plugin
        .call_tool("echo", args.clone(), &context())
        .await
        .unwrap();
    match out {
        ToolOutput::Ok(Value::Object(map)) => {
            assert_eq!(map.get("tool"), Some(&json!("echo")));
            assert_eq!(map.get("args"), Some(&args), "ham yankı kayıpsız olmalı");
        }
        other => panic!("Ok bekleniyordu, geldi: {other:?}"),
    }

    // 3) Bildirilmiş ama misafirde uygulanmamış tool → misafir hata
    //    zarfı → ToolOutput::Err (manifest kapısını GEÇER, misafir ret).
    let out = plugin
        .call_tool("ghost", json!({}), &context())
        .await
        .unwrap();
    match out {
        ToolOutput::Err(reason) => {
            assert!(reason.contains("bilinmeyen tool"), "sebep: {reason}");
            assert!(
                reason.contains("ghost"),
                "sebep tool adını taşımali: {reason}"
            );
        }
        other => panic!("Err bekleniyordu, geldi: {other:?}"),
    }

    // 4) Manifest beyanı dışı çağrı kapıdan önce kesilir (UnknownTool).
    let m = manifest();
    let plugin2 = WasmPluginHost::new().load(&bytes, &m).unwrap();
    let err = plugin2
        .call_tool("yok", json!({}), &context())
        .await
        .unwrap_err();
    assert!(
        matches!(err, hermes_plugins::PluginError::UnknownTool { .. }),
        "gelen: {err:?}"
    );
}
