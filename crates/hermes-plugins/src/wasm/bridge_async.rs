//! # Async host köprüsü (faz 4 — I maddesinin tasarım planı + gerçekleme)
//!
//! ## Problem
//!
//! WASM yürütmesi senkrondur (bkz. `wasm.rs` "bilinen sınırlar"): host
//! import'ları (`hermes:net.request`, `hermes:fs.access`) wasmtime
//! çağrı çerçevesi İÇİNDE senkron koşar ve senkron [`HostBridge`]
//! taşıyıcısını arar. Gerçek dünya taşıyıcısı ise doğal olarak
//! async'tir (`reqwest`, `tokio::fs`…). Senkron invoke içinde async
//! I/O beklemek ya çalışan thread'i kaba kuvvetle bloke etmektir ya da
//! köprüyü async dünyaya açmaktır.
//!
//! ## Tasarım (faz 4 kararı)
//!
//! 1. [`AsyncHostBridge`] — gömücünün uyguladığı **async port**. Tüm
//!    parametreler owned'dur; çağrı bir tokio görevine taşınabilir.
//! 2. [`AsyncBridgeHost`] — async port'u senkron [`HostBridge`]
//!    yüzeyine çeviren adaptör. Akış:
//!    1. `Handle::try_current` — runtime yoksa **fail-closed** hata
//!       zarfı (misafire `{"ok":false,...}` gider; panik yok).
//!    2. `runtime_flavor` — current-thread runtime ise **fail-closed**
//!       (aşağıdaki kilitlenme analizinde gerekçe).
//!    3. async çağrı `handle.spawn` + `oneshot` ile yaprak göreve
//!       verilir; host import thread'i `tokio::task::block_in_place`
//!       altında `blocking_recv` ile sonucu bekler. `block_in_place`
//!       worker'ı "blocking" sınıfa indirger → worker paralel sınıfı
//!       azalmaz, tokio görevi başka worker'da koşabilir.
//! 3. **Zaman aşımı katmanı:** adaptör `call_timeout` alır; spawned
//!    görev kendi içinde `tokio::time::timeout` ile sarmalanır. Bunun
//!    nedeni: `blocking_recv`'in kendi zaman aşımı yoktur; sınır
//!    gönderici (spawned) tarafta kurulur ve alıcı daima sonlanır.
//!
//! ## Kilitlenme (deadlock) analizi
//!
//! - **current-thread runtime:** `block_in_place` orada PANİK eder ve
//!   spawned görev hiç koşamaz (tek worker host'u bekler, host tek
//!   worker'ı bekler). Bu nedenle flavor denetimi ÇAĞRIDAN ÖNCE yapılır
//!   ve fail-closed hata zarfı döner
//!   (`current_thread_runtime_fails_closed_without_deadlock` testi).
//! - **runtime hiç yok:** fail-closed (`no_runtime_fails_closed` testi).
//! - **takılan await'li köprü:** `call_timeout` sınırlar
//!   (`bridge_call_timeout_bounds_a_hanging_future` testi).
//! - **yield'siz sonsuz döngü:** async köprü gerçeklemesi içinde
//!   await etmeden dönen sonsuz CPU döngüsü kurtarılamaz (timer'ın
//!   ateşleyebilmesi için future'ın yield etmesi gerekir). Sözleşme
//!   bunu yasaklar; aynı sınırlama `tokio::task::spawn_blocking`
//!   için de geçerlidir — bu modül sınırlamayı belgeler.
//!
//! ## İptal güvenliği
//!
//! - `Plugin::call_tool` gövdesi await'siz senkron dilimdir: bir kez
//!   başladıysa sonuna kadar koşar (abort yalnızca await noktalarında
//!   keser). Store kilidi, fuel ve epoch deadline'ı tutarlı bırakılır
//!   (`caller_abort_does_not_break_the_host` testi).
//! - Köprü görevi ayıktır (detached): çağıran düşse bile tamamlanır;
//!   `oneshot` gönderisi alıcı yoksa sessizce başarısız olur (panik
//!   yok, kaynak sızıntısı yok).
//! - Köprü gerçeklemesi paniklerse görev runtime tarafından izole
//!   edilir, oneshot kapanır ve host import **hata zarfı** üretir:
//!   host import yolunda unwinding yasaktır; adaptör bunu garantiye
//!   alır.
//!
//! ## Sözleşme notları
//!
//! - Onay akışı (`RequireApproval`) her iki köprü modunda da REDDedilir
//!   (fail-closed, bkz. `wasm.rs`); async köprüde awaiting-approval
//!   bilinçli kapsam dışıdır (faz 5 işi).
//! - WASM yürütme limitleri (fuel/epoch) yalnızca MİSAFİR kodunu kapsar;
//!   host I/O süresi [`AsyncBridgeHost::with_call_timeout`] ile ayrıca
//!   sınırlandırılır. İki sınır birbirinin yerine geçmez.
//! - Adaptör, [`HostBridge`] sözleşmesini korur: politika denetimi
//!   (`evaluate_egress`/`evaluate_fs`) host import katmanında, köprüye
//!   GİDMEDEN ÖNCE yapılır; async adaptör politikayı atlayamaz.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use tokio::runtime::{Handle, RuntimeFlavor};

use crate::wasm::{FsAccessOp, HostBridge};

/// Gömücünün uyguladığı async yetki taşıyıcısı portu.
///
/// [`AsyncBridgeHost`] bu portu senkron [`HostBridge`] yüzeyine çevirir;
/// host import'ları (wasmtime geri çağrıları) senkron kaldığı için
/// port'u doğrudan wasm host'u görmez.
///
/// Gerçekleme sözleşmesi: await eden I/O kullanın (socket, timer, kanal…);
/// await'siz sonsuz CPU döngüsü zaman aşımıyla kesilemez (bkz. modül
/// doc'u "Kilitlenme analizi").
#[async_trait]
pub trait AsyncHostBridge: Send + Sync {
    /// Misafirin `hermes:net.request` çağrısını async yürütür.
    ///
    /// # Errors
    /// Taşıyıcı reddi/arızası; metin misafire hata zarfıyla döner.
    async fn network_request(&self, request: Value) -> Result<Value, String>;

    /// Misafirin `hermes:fs.access` çağrısını async yürütür.
    ///
    /// # Errors
    /// Taşıyıcı reddi/arızası; metin misafire hata zarfıyla döner.
    async fn fs_access(
        &self,
        op: FsAccessOp,
        path: String,
        payload: Option<Value>,
    ) -> Result<Value, String>;
}

/// [`AsyncHostBridge`] → senkron [`HostBridge`] adaptörü.
///
/// Her çağrıda: runtime/flavor denetimi (fail-closed) → görev spawn +
/// oneshot → `block_in_place` altında sınırlı bekleme. Panic, düşen
/// çağıran ve takılan future'lar hata zarfına ölçeklenir; host import
/// yolu asla panik etmez.
pub struct AsyncBridgeHost {
    inner: Arc<dyn AsyncHostBridge>,
    call_timeout: Option<Duration>,
}

impl std::fmt::Debug for AsyncBridgeHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AsyncBridgeHost")
            .field("inner", &"<dyn AsyncHostBridge>")
            .field("call_timeout", &self.call_timeout)
            .finish()
    }
}

impl AsyncBridgeHost {
    /// Zaman aşımısız adaptör (köprü gerçeklemesi kendi sınırını
    /// garanti ediyorsa kullanın).
    #[must_use]
    pub fn new(inner: Arc<dyn AsyncHostBridge>) -> Self {
        Self {
            inner,
            call_timeout: None,
        }
    }

    /// Köprü çağrısı başına zaman aşımlı adaptör.
    ///
    /// `call_timeout` sadece host I/O beklemesini sınırlar; WASM
    /// yürütme limitleri (`WasmLimits::timeout`) ile karışmaz.
    #[must_use]
    pub fn with_call_timeout(inner: Arc<dyn AsyncHostBridge>, call_timeout: Duration) -> Self {
        Self {
            inner,
            call_timeout: Some(call_timeout),
        }
    }

    /// Adaptörün köprü zaman aşımı (None = sınırsız).
    #[must_use]
    pub const fn call_timeout(&self) -> Option<Duration> {
        self.call_timeout
    }

    /// Ortak köprü yürütme akışı (modül doc'undaki tasarım adımları).
    ///
    /// `make_future` SAHİPSİZ (self-contained) bir future üretir: Arc
    /// klonu ve tüm argümanlar closure/future içine taşınmış olmalıdır
    /// (async_trait boxed future'ları `&self` ödünç aldığından Arc,
    /// future'ın KENDİ durumuna taşınmalıdır).
    fn drive<F, Fut>(timeout: Option<Duration>, make_future: F) -> Result<Value, String>
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<Value, String>> + Send + 'static,
    {
        // 1) runtime yoksa fail-closed.
        let Ok(handle) = Handle::try_current() else {
            return Err(
                "async köprü için tokio runtime yok; çağrı reddedildi (fail-closed)".to_owned(),
            );
        };
        // 2) current-thread runtime'da block_in_place paniker ve spawned
        //    görev koşamaz → kilitlenme. Önceden fail-closed ret.
        if handle.runtime_flavor() != RuntimeFlavor::MultiThread {
            return Err("async köprü çok-iş-parçacıklı tokio runtime gerektirir; \
                 current-thread runtime'da çağrı reddedildi (fail-closed)"
                .to_owned());
        }
        // 3) Yaprak görev + oneshot; host thread'i blocking bekler.
        let (tx, rx) = tokio::sync::oneshot::channel::<Result<Value, String>>();
        handle.spawn(async move {
            let future = make_future();
            let result = match timeout {
                Some(limit) => match tokio::time::timeout(limit, future).await {
                    Ok(result) => result,
                    Err(_elapsed) => Err(format!(
                        "async köprü çağrısı zaman aşımına uğradı ({limit:?})"
                    )),
                },
                None => future.await,
            };
            // Alıcı düşmüşse (çağıranı iptal edildiyse) gönderim sessizce
            // başarısız olur — iptal güvenliğinin bir parçası.
            let _ = tx.send(result);
        });
        // blocking_recv hata dönerse: görev panikledi ya da
        // runtime kapanıyor → hata zarfı (host import panik ETMEZ).
        tokio::task::block_in_place(|| rx.blocking_recv())
            .unwrap_or_else(|_| Err("async köprü görevi yanıt göndermeden sona erdi".to_owned()))
    }
}

impl HostBridge for AsyncBridgeHost {
    fn network_request(&self, request: &Value) -> Result<Value, String> {
        let inner = Arc::clone(&self.inner);
        let request = request.clone();
        Self::drive(self.call_timeout, move || async move {
            inner.network_request(request).await
        })
    }

    fn fs_access(
        &self,
        op: FsAccessOp,
        path: &str,
        payload: Option<&Value>,
    ) -> Result<Value, String> {
        let inner = Arc::clone(&self.inner);
        let path = path.to_owned();
        let payload = payload.cloned();
        Self::drive(self.call_timeout, move || async move {
            inner.fs_access(op, path, payload).await
        })
    }
}

#[cfg(all(test, feature = "wasm"))]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use async_trait::async_trait;
    use serde_json::{Value, json};

    use super::AsyncBridgeHost;
    use crate::plugin::{Plugin, PluginContext};
    use crate::wasm::fixtures;
    use crate::wasm::{AsyncHostBridge, FsAccessOp, HostBridge, WasmPluginHost};
    use hermes_core::ToolOutput;
    use hermes_security::{
        AutoApprove, EgressDefault, ExecutionPolicy, FsAllowlist, MediumAction, NetworkEgress,
        PolicyEngine, ResourceQuotas,
    };

    use crate::manifest::PluginManifest;

    /// Uzun I/O'yu taklit eden beklemeli async köprü.
    struct TimedAsyncBridge {
        delay: Duration,
        result: Value,
    }

    #[async_trait]
    impl AsyncHostBridge for TimedAsyncBridge {
        async fn network_request(&self, _request: Value) -> Result<Value, String> {
            tokio::time::sleep(self.delay).await;
            Ok(self.result.clone())
        }

        async fn fs_access(
            &self,
            _op: FsAccessOp,
            path: String,
            _payload: Option<Value>,
        ) -> Result<Value, String> {
            tokio::time::sleep(self.delay).await;
            Ok(json!({ "path": path }))
        }
    }

    /// Kanalla dizginlenen köprü: `release` sinyali gelene kadar bekler
    /// (iptal güvenliği testi için). `Notify` hem Clone hem Sync'tir;
    /// `oneshot::Receiver` ikisini de sağlamaz.
    struct HeldBridge {
        release: std::sync::Arc<tokio::sync::Notify>,
        calls: AtomicUsize,
    }

    #[async_trait]
    impl AsyncHostBridge for HeldBridge {
        async fn network_request(&self, _request: Value) -> Result<Value, String> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.release.notified().await;
            Ok(json!("bırakıldı"))
        }

        async fn fs_access(
            &self,
            _op: FsAccessOp,
            _path: String,
            _payload: Option<Value>,
        ) -> Result<Value, String> {
            Err("test köprüsünde fs kapalı".to_owned())
        }
    }

    impl HeldBridge {
        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    fn manifest(name: &str, tools: &[&str], network: bool, filesystem: bool) -> PluginManifest {
        let text = format!(
            "[plugin]\nname = \"{name}\"\nversion = \"1.0.0\"\napi_version = \"1\"\n\
             [permissions]\nnetwork = {network}\nfilesystem = {filesystem}\n\
             [tools]\nenabled = [{enabled}]\n",
            enabled = tools
                .iter()
                .map(|t| format!("\"{t}\""))
                .collect::<Vec<_>>()
                .join(", ")
        );
        PluginManifest::from_toml_str(&text).unwrap()
    }

    fn permissive_ctx() -> PluginContext {
        PluginContext::new(
            "wasm-async-test",
            "agent-1",
            std::sync::Arc::new(PolicyEngine::new(
                FsAllowlist::default(),
                NetworkEgress::new(["*"], [], EgressDefault::Allow),
                ExecutionPolicy::new().with_medium(MediumAction::Allow),
            )),
            std::sync::Arc::new(ResourceQuotas::default()),
            std::sync::Arc::new(AutoApprove),
        )
    }

    fn net_plugin_with(bridge: std::sync::Arc<dyn HostBridge>) -> crate::wasm::WasmPlugin {
        let m = manifest("net-async", &["echo"], true, false);
        WasmPluginHost::new()
            .with_bridge(bridge)
            .load(&fixtures::net_bridge(), &m)
            .unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn async_bridge_round_trips_under_multi_thread_runtime() {
        let inner: std::sync::Arc<dyn AsyncHostBridge> = std::sync::Arc::new(TimedAsyncBridge {
            delay: Duration::from_millis(20),
            result: json!({ "async": true }),
        });
        let plugin = net_plugin_with(std::sync::Arc::new(AsyncBridgeHost::new(inner)));
        let out = plugin
            .call_tool("echo", json!({}), &permissive_ctx())
            .await
            .unwrap();
        match out {
            ToolOutput::Ok(value) => assert_eq!(value, json!({ "async": true })),
            other => panic!("Ok bekleniyordu, geldi: {other:?}"),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn async_bridge_error_becomes_tool_err_output() {
        struct RejectingBridge;
        #[async_trait]
        impl AsyncHostBridge for RejectingBridge {
            async fn network_request(&self, _request: Value) -> Result<Value, String> {
                Err("yapılandırılmamış egress".to_owned())
            }
            async fn fs_access(
                &self,
                _op: FsAccessOp,
                _path: String,
                _payload: Option<Value>,
            ) -> Result<Value, String> {
                Err("kapalı".to_owned())
            }
        }
        let plugin = net_plugin_with(std::sync::Arc::new(AsyncBridgeHost::new(
            std::sync::Arc::new(RejectingBridge),
        )));
        let out = plugin
            .call_tool("echo", json!({}), &permissive_ctx())
            .await
            .unwrap();
        match out {
            ToolOutput::Err(reason) => {
                assert!(reason.contains("yapılandırılmamış"), "sebep: {reason}")
            }
            other => panic!("Err bekleniyordu, geldi: {other:?}"),
        }
    }

    /// Kilitlenme güvenliği: current-thread runtime'da fail-closed hızlı
    /// ret; test dönerse kilitlenmedi demektir.
    #[tokio::test]
    async fn current_thread_runtime_fails_closed_without_deadlock() {
        let inner: std::sync::Arc<dyn AsyncHostBridge> = std::sync::Arc::new(TimedAsyncBridge {
            delay: Duration::from_secs(30),
            result: json!("asla"),
        });
        let plugin = net_plugin_with(std::sync::Arc::new(AsyncBridgeHost::new(inner)));
        let started = std::time::Instant::now();
        let out = plugin
            .call_tool("echo", json!({}), &permissive_ctx())
            .await
            .unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "hızlı ret olmalı"
        );
        match out {
            ToolOutput::Err(reason) => {
                assert!(reason.contains("çok-iş-parçacıklı"), "sebep: {reason}")
            }
            other => panic!("Err bekleniyordu, geldi: {other:?}"),
        }
    }

    /// Runtime hiç yokken (adaptör doğrudan senkron çağrılır) fail-closed.
    #[test]
    fn no_runtime_fails_closed() {
        let host = AsyncBridgeHost::new(std::sync::Arc::new(TimedAsyncBridge {
            delay: Duration::from_millis(1),
            result: json!("x"),
        }));
        let err = host
            .network_request(&json!({"url": "https://api.example.com"}))
            .unwrap_err();
        assert!(err.contains("runtime yok"), "sebep: {err}");
        let err = host
            .fs_access(FsAccessOp::Read, "/data/x", None)
            .unwrap_err();
        assert!(err.contains("runtime yok"), "sebep: {err}");
    }

    /// Kilitlenme sınırı: takılan await'li köprü, `call_timeout` ile
    /// kesilir; host thread'i ve test kurtulur.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn bridge_call_timeout_bounds_a_hanging_future() {
        let inner: std::sync::Arc<dyn AsyncHostBridge> = std::sync::Arc::new(TimedAsyncBridge {
            delay: Duration::from_secs(30),
            result: json!("asla"),
        });
        let host = AsyncBridgeHost::with_call_timeout(inner, Duration::from_millis(60));
        let plugin = net_plugin_with(std::sync::Arc::new(host));
        let started = std::time::Instant::now();
        let out = plugin
            .call_tool("echo", json!({}), &permissive_ctx())
            .await
            .unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "zaman aşımı sınırlı olmalı"
        );
        match out {
            ToolOutput::Err(reason) => {
                assert!(reason.contains("zaman aşımı"), "sebep: {reason}")
            }
            other => panic!("Err bekleniyordu, geldi: {other:?}"),
        }
    }

    /// İptal güvenliği: çağıran görev iptal edilse bile host tutarlı
    /// kalır; sonraki çağrı çalışır; ayık köprü görevi sessizce biter.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn caller_abort_does_not_break_the_host() {
        let release = std::sync::Arc::new(tokio::sync::Notify::new());
        let held = std::sync::Arc::new(HeldBridge {
            release: std::sync::Arc::clone(&release),
            calls: AtomicUsize::new(0),
        });
        // Arc<Concrete> → Arc<dyn …> küçülmesi let ek açıklamasında yapılır.
        let inner: std::sync::Arc<dyn AsyncHostBridge> = held.clone();
        let plugin = std::sync::Arc::new(net_plugin_with(std::sync::Arc::new(
            AsyncBridgeHost::new(inner),
        )));

        let task = tokio::spawn({
            let plugin = std::sync::Arc::clone(&plugin);
            let ctx = permissive_ctx();
            async move { plugin.call_tool("echo", json!({}), &ctx).await }
        });
        // Köprü görevi spawn edilip beklemeye geçsin.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(held.calls(), 1, "köprü bir kez çağrılmış olmalı");
        task.abort(); // çağıranı kes (await noktasında ya da hemen sonra)
        release.notify_one(); // köprü görevini serbest bırak
        // Ayık görev bitebilir; kısa sabırla tamamlanmasını gözetle.
        tokio::time::sleep(Duration::from_millis(50)).await;

        // Host sağkalım: yeni bir yük/çağrı sorunsuz çalışır.
        let m = manifest("after-abort", &["echo"], false, false);
        let healthy = WasmPluginHost::new().load(&fixtures::hello(), &m).unwrap();
        let out = healthy
            .call_tool("echo", json!({"selam": "dunya"}), &permissive_ctx())
            .await
            .unwrap();
        assert!(out.is_success(), "çıktı: {out:?}");
    }

    /// Eşzamanlı çağrılar: iki ayrı plugin çağrısı köprüyü paralel
    /// kullanabilir (store kilidi çağrı başına izole).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_async_bridge_calls_are_isolated() {
        let inner: std::sync::Arc<dyn AsyncHostBridge> = std::sync::Arc::new(TimedAsyncBridge {
            delay: Duration::from_millis(20),
            result: json!("paralel"),
        });
        let plugin = std::sync::Arc::new(net_plugin_with(std::sync::Arc::new(
            AsyncBridgeHost::new(inner),
        )));
        let (a, b) = tokio::join!(
            {
                let plugin = std::sync::Arc::clone(&plugin);
                let ctx = permissive_ctx();
                async move { plugin.call_tool("echo", json!({}), &ctx).await }
            },
            {
                let plugin = std::sync::Arc::clone(&plugin);
                let ctx = permissive_ctx();
                async move { plugin.call_tool("echo", json!({}), &ctx).await }
            }
        );
        assert!(a.unwrap().is_success());
        assert!(b.unwrap().is_success());
    }

    /// fs yolu async köprüden akar (allowlist → köprü → yanıt).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn async_fs_bridge_flows_after_allowlist() {
        struct FsSpyBridge {
            seen: Mutex<Vec<String>>,
        }
        #[async_trait]
        impl AsyncHostBridge for FsSpyBridge {
            async fn network_request(&self, _request: Value) -> Result<Value, String> {
                Err("kapalı".to_owned())
            }
            async fn fs_access(
                &self,
                _op: FsAccessOp,
                path: String,
                _payload: Option<Value>,
            ) -> Result<Value, String> {
                self.seen.lock().unwrap().push(path.clone());
                Ok(json!({ "okuma": path }))
            }
        }
        let spy = std::sync::Arc::new(FsSpyBridge {
            seen: Mutex::new(Vec::new()),
        });
        let m = manifest("fs-async", &["echo"], false, true);
        let plugin = WasmPluginHost::new()
            .with_bridge(std::sync::Arc::new(AsyncBridgeHost::new(
                std::sync::Arc::clone(&spy) as std::sync::Arc<dyn AsyncHostBridge>,
            )))
            .load(&fixtures::fs_access(), &m)
            .unwrap();

        // fs izni olan manifest + /data/** allowlist → köprüye ulaşır.
        let ctx = PluginContext::new(
            "wasm-async-test",
            "agent-1",
            std::sync::Arc::new(PolicyEngine::new(
                FsAllowlist::from_patterns(["/data/**"]).unwrap(),
                NetworkEgress::deny_all(),
                ExecutionPolicy::new().with_medium(MediumAction::Allow),
            )),
            std::sync::Arc::new(ResourceQuotas::default()),
            std::sync::Arc::new(AutoApprove),
        );
        let out = plugin.call_tool("echo", json!({}), &ctx).await.unwrap();
        assert!(out.is_success(), "çıktı: {out:?}");
        let seen = spy.seen.lock().unwrap();
        assert_eq!(
            seen.as_slice(),
            ["/data/wasm-fixture.txt"],
            "köprü yolu görmeli: {seen:?}"
        );
    }
}
