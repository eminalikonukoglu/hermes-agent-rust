# ADR 0002 — Tokio, async-first çalışma zamanı

**Durum:** Kabul edildi · **Tarih:** 2026-12-04 · **Kaynak:** PLAN §18 ("Runtime: Tokio", "Communication: Async channels + RPC"), §3 · **Ajan:** #2 (mimari)

## Bağlam

Agent runtime'ı baskın olarak I/O-bağlıdır: uzun süren LLM akışları, paralel tool yürütme, messaging gateway'leri, zamanlayıcılar ve veritabanı erişimi. Streaming token/tool-call tüketime (PLAN §3), iptal token'larına, timeout/retry'ya ve 100 eşzamanlı agent hedefine (§17 demosu) erişkin bir async ekosistemi gerekir. Alternatifler: senkron çekirdek + thread havuzu; ya da başka async çalışma zamanları (async-std sonlanmış durumda; smol ailesi ekosistem darlığı).

## Karar

**Tokio, tek async çalışma zamanıdır.** Workspace geneli ilkeler:

1. Genel sözleşme trait'leri `#[async_trait]` + `Send + Sync`; nesne kullanımı `Arc<dyn Trait>`.
2. Stream dönen imzalar dyn-uyumlu kutulanır: `Pin<Box<dyn Stream<Item = T> + Send>>`.
3. İptal: `tokio_util::sync::CancellationToken` uzun süren her operasyona parametre; iptal bir **hata değil, sonuç** kategorisidir.
4. Tüm I/O `tokio::time::timeout` sarmalına girer; retry/backoff sahibi katmandadır (`hermes-providers`, `hermes-tools`).
5. Backpressure: sınırlı (`bounded`) mpsc kanalları; `tokio::select!` ile timeout/iptal birleşimi.
6. Async bağlamda bloklayan çağrı yok; zorunlu senkron iş (sync sürücüler, ağır fs) `tokio::task::spawn_blocking`'e.
7. İletişim varsayılanı async kanallardır; RPC (JSON-RPC/HTTP) yalnız süreç dışı sınırlarda (plugin, ACP, MCP, remote backend).

## Sonuçlar

- **Pozitif:** Tek ekosistem (tracing, tower, reqwest, hyper uyumu); streaming/iptal/timeout baştan doğal; yüksek eşzamanlılık ucuz.
- **Pozitif:** async-trait sayesinde dyn-dispatch basit kalır; testlerde `#[tokio::test]` + `hermes-testing` sahteleri.
- **Negatif:** async-trait her çağrıda kutulanmış future maliyeti — sıcak yollarda (tool dispatch, router) enum-dispatch veya somut generic'e geçiş ölçülerek yapılır; genel trait API'ler kutulu kalır.
- **Negatif:** Disiplin gerektirir: `block_on`/`spawn` yanlış kullanımı ve unstructured concurrency; workspace lint'leri + tokio-console ile profil denetimi (PLAN §13 araç listesi).
- **Nötr:** Tokio sürümü workspace'te sabit; özellik seçimi crate'e göre minimal tutulur (`macros`, `rt-multi-thread`, `sync`, `time` temel set).
