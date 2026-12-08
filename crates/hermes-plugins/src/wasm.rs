//! # WASM plugin host (ADR 0004 — iki katmanlı izolasyon)
//!
//! ## Motor kararı: wasmtime (wasmi fallback'i değerlendirildi, seçilmedi)
//!
//! ADR 0004, WASM çalışma zamanının ayrı bir teknik çalışma olduğunu söyler;
//! bu modül o çalışmanın kararını taşır:
//!
//! 1. **Seçim: `wasmtime`** (crate-yerel pin, `feature = "wasm"`).
//!    Gerekçeler: (a) fuel + epoch kesintisi ikisini de *yerleşik* sağlar —
//!    EKSIKLER.md B maddesinin istediği CPU (instruction) limiti ve duvar
//!    saati zaman aşımı için ek mekanizma gerektirmez; (b) bellek limanı
//!    (`ResourceLimiter`) ile `max_memory_bytes` doğrudan uygulanır;
//!    (c) ADR 0004'ün "her plugin izole Engine + Module" şartını karşılar
//!    (her [`WasmPluginHost::load`] kendi `Engine`'ini kurar).
//! 2. **Fallback adayı: `wasmi`** (yorumlanan, saf Rust). Bu ortamda
//!    (Windows, `x86_64-pc-windows-gnu`, MinGW linker) denenmiş ve wasmtime
//!    derlenip bağlanabildiği için fallback gerekmemiştir. Not: wasmi'de
//!    epoch/duvar-saat kesintisi yoktur; yalnızca fuel vardır. GNU zincirinde
//!    wasmtime bağlanamazsa fallback planı: `wasmi` + fuel-tabanlı CPU
//!    limiti ve duvar-saat zaman aşımının fuel dilimleriyle yaklaşıklanması
//!    (bu durumda bu doc ve [`WasmError::Timeout`] anlamsı güncellenir).
//! 3. **Kapsam kararı:** v0 bileşen modeli (component-model/WIT) DEĞİL,
//!    core modül + JSON zarfları kullanır (aşağıdaki ABI). WIT'e geçiş yol
//!    haritası maddesidir; [`WasmError::Unsupported`] bu sınırın hata türüdür.
//!
//! ## Tool ABI v0 (serialize request/response sözleşmesi)
//!
//! Host ile misafir (plugin) arasında tek veri tipi JSON'dur; tüm aktarım
//! misafirin **dışa açılmış lineer belleği** üzerinden yapılır. Misafirin
//! uygulaması zorunlu export'ları:
//!
//! | Export       | İmza               | Anlam |
//! | ------------ | ------------------ | ----- |
//! | `memory`     | lineer bellek      | aktarım alanı |
//! | `alloc(len) -> ptr` | `[i32]->[i32]` | host→misafir tampon ayırma |
//! | `tools() -> packed` | `[]->[i64]`    | tool listesi JSON'u (ptr,uzunluk) |
//! | `call_tool(ptr, len) -> packed` | `[i32,i32]->[i64]` | tek tool çağrısı |
//!
//! `packed = (ptr: u32 << 32) \| len: u32` — tek i64 dönüş hem işaretçiyi
//! hem uzunluğu taşır. İstek gövdesi `{"name": "<tool>", "args": {...}}`
//! (host serileştirir, `alloc` ile ayrılan adrese yazar); yanıt gövdesi
//! PLAN §12 uzak plugin protokolüyle AYNI zarftır: `{"ok": true, "value": …}`
//! ya da `{"ok": false, "error": "…"}` (host çözümler,
//! [`hermes_core::ToolOutput`]a çevirir).
//!
//! ## İzin eşlemesi (deny-by-default)
//!
//! Manifest `[permissions]` alanları, host import yüzeyini kapı numarası
//! gibi kullanır: **izin yoksa import linker'a hiç tanımlanmaz** ve izinsiz
//! bir import beyan eden modül [`WasmError::MissingImport`] ile yüklenmez
//! (yükleme zamanında, instantiation'dan önce — fail-closed):
//!
//! | Import (modül, ad)        | Şart                            | Davranış |
//! | ------------------------- | ------------------------------- | -------- |
//! | `hermes:plugin.log(p, l)` | her zaman                       | güvenli: yalnız `tracing` |
//! | `hermes:net.request(...)` | `permissions.network = true`    | politika + köprü |
//! | `hermes:fs.access(...)`   | `permissions.filesystem = true` | politika + köprü |
//!
//! Tanımsız/mizinahlı her import reddedilir. `hermes:plugin.log` yetki
//! gerektirmez çünkü ambient yetki taşımaz: çıktısı host'a gider, host
//! tarafından kayda geçer. Yetki import'larında üç katman vardır:
//! (1) bağlama (link) zamanı manifest şartı, (2) çağrı zamanı
//! [`hermes_security::PolicyEngine`] kapısı (egress/fs allowlist; onay
//! akışı senkron köprüde desteklenmediğinden `RequireApproval` da REDDdir),
//! (3) [`HostBridge`] — gerçek dünya taşıyıcısı; varsayılan uygulama her
//! şeyi REDDeder. Yani manifest izni bile tek başına hiçbir dış etkiyi
//! açmaz; gömücü (embedder) açıkça köprü takmak zorundadır.
//!
//! ## Kaynak limitleri ve fail-closed hata türleri
//!
//! [`WasmLimits`] üç bağımsız sınır taşır; her biri ayrı hata türüne
//! ölçeklenir (hiçbiri sessiz kırpılmaz):
//!
//! - `fuel` (instruction bütçesi) → [`WasmError::FuelExhausted`];
//!   çağrı sonunda kullanım [`crate::plugin::PluginMetricEvent::Fuel`]
//!   ile muhasebe edilir (hata yolunda dahi)
//! - `timeout` (duvar saati, epoch kesintisiyle) → [`WasmError::Timeout`]
//! - `max_memory_bytes` (lineer bellek limanı) → [`WasmError::MemoryLimit`]
//! - ABI ihlalleri → [`WasmError::Protocol`]; trap'ler → [`WasmError::Trap`]
//! - bileşen-model ikilisi → [`WasmError::Unsupported`]
//!
//! ## Sınır notu (PLAN §5 / ADR 0004)
//!
//! WASM sandbox'ı **tek başına tam güven sınırı değildir**: host tarafı (bu
//! crate'in [`crate::plugin::PluginContext`] kapısı ve köprüler) her zaman
//! politikadan geçer; ayrıca *untrusted* plugin dağıtımında OS seviyesi
//! izolasyon (konteyner/job object — PLAN §10) zorunludur. Bu modülün
//! sunduğu katman "yetki modeli" katmanıdır (ADR 0004 kararının 1. maddesi
//! + WASM yürütme izolasyonu); OS katmanının yerine geçmez.
//!
//! ## Faz 4 kararı: release/LTO link doğrulaması
//!
//! - `cargo check --release -p hermes-plugins --features wasm` → **YEŞİL**
//!   (iki kez doğrulandı, 2026-12-08; lint + tip düzeyi, LTO profiliyle).
//! - **Tam link doğrulaması** (`cargo test --release … --no-run`, gerçek
//!   GNU linker + thin-LTO) üç denemede de *derleyici hatası olmadan*
//!   ortam kesintisiyle (harici süreç sonlandırma — kampanya makinesindeki
//!   CPU-delta taraması, uzun süren tek rustc LTO job'ını sonlandırdı)
//!   yarıda kesildi. Bu bir **ortam olayıdır, araç zinciri arızası değil**;
//!   debug + release-check + tüm test koşumları (dev profili, tam link)
//!   yeşildir.
//! - **Entegratör kararı (CI):** tam LTO link kanıtı CI'da, release-LTO
//!   derlemesinin **en az ÜÇ ORTAMDA** doğrulanmasıyla alınmalıdır —
//!   `cargo test --release -p hermes-plugins --features wasm --no-run`:
//!   (1) `x86_64-pc-windows-gnu` (bu kampanyanın zinciri — GNU/MinGW
//!   linker), (2) `x86_64-pc-windows-msvc` (link.exe yolu), (3) bir
//!   unix hedefi (`x86_64-unknown-linux-gnu`). Üçünde de link başarılı
//!   ise LTO profili (`lto = "thin"` + `codegen-units = 1`) wasm
//!   crate'i için kanıtlanmış sayılır; herhangi birinde GNU/MSVC
//!   linker arızası çıkarsa karar (bu doc bölümü) güncellenir ve
//!   profile gevşetmesi ROOT-Cargo.toml düzeyinde tartışılır (crate
//!   profile override edemez).
//!
//! ## Bilinen sınırlar (faz 4 güncel durumu)
//!
//! - Yürütme senkrondur; async yürütücü `block_in_place` ile kısa süre
//!   bloke olabilir (fuel + epoch zaten üst sınır koyar). **Async host
//!   köprüsü** artık vardır: gömücü [`AsyncHostBridge`] port'unu
//!   uygular ve [`WasmPluginHost::with_async_bridge`] ile takar; köprü
//!   çok-iş-parçacıklı runtime gerektirir, aksi hâlde fail-closed
//!   ret (bkz. [`bridge_async`] modül doc'u — tasarım planı orada).
//! - Yetki import'larının kalıcı audit yazımı `PluginContext::audit_event`
//!   async olduğundan runtime varken tokio task'ı, yoksa `tracing` ile
//!   yapılır (fail-open log; PLAN §5 audit disiplini korunur).
//! - Lifecycle export'ları (`on_init`/`on_shutdown`) henüz ABI'de yok.
//! - Onay akışı (`RequireApproval`) senkron ve async köprü modlarında
//!   da REDDedilir (fail-closed); await'li onay faz 5 işidir.

// ─────────────────────────────────────────────────────────────────────────────
// Ortak tipler (feature'dan bağımsız; her iki derleme modunda da vardır)
// ─────────────────────────────────────────────────────────────────────────────

/// Bir WASM sayfasının bayt boyutu (64 KiB — spesifikasyon sabiti).
#[cfg(feature = "wasm")]
const WASM_PAGE_BYTES: u64 = 65_536;

/// WASM plugin yürütme limitleri. Üç mekanizma bağımsızdır ve hepsi
/// fail-closed'dur: aşım hiçbir durumda sessiz geçilmez.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WasmLimits {
    /// Misafir başına instruction (fuel) bütçesi.
    pub fuel: u64,
    /// Tek çağrının duvar-saat üst sınırı (epoch kesintisiyle uygulanır).
    pub timeout: std::time::Duration,
    /// Lineer bellek üst sınırı (bayt; en az bir sayfa olmalıdır).
    pub max_memory_bytes: u64,
    /// Misafir yanıtının bayt üst sınırı (host belleğine kopyalanmadan
    /// önce denetlenir).
    pub max_result_bytes: usize,
}

impl Default for WasmLimits {
    /// Muhafazakâr varsayılanlar: 100M instruction, 5 sn, 16 MiB bellek,
    /// 1 MiB yanıt.
    fn default() -> Self {
        Self {
            fuel: 100_000_000,
            timeout: std::time::Duration::from_secs(5),
            // 256 sayfa = 16 MiB (doc ile aynı). Tarihsel not: eskiden
            // `16 * WASM_PAGE_BYTES` (16 SAYFA = 1 MiB) yazıyordu — gerçek
            // rustc çıktısı (ör. tests/example-plugin) en az 17 sayfa
            // beyan eder (1 MiB wasm-ld yığını + veri) ve varsayılan
            // limitle yüklemede MemoryLimit'e takılırdı; gerçek-modül
            // compat testi bu birim yanlışını yakaladı (faz 4 I).
            max_memory_bytes: 16 * 1024 * 1024,
            max_result_bytes: 1024 * 1024,
        }
    }
}

/// Yetki köprüsü işlemleri (`hermes:fs.access` op alanı).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FsAccessOp {
    /// Dosya içeriği okuma.
    Read,
    /// Dosyaya içerik yazma (payload = içerik).
    Write,
}

impl FsAccessOp {
    /// Tel adı (`"read"` / `"write"`); bilinmeyen ad reddedilir.
    /// Yalnız gerçek host (wasm feature) kullanır; stub modunda ölü kod
    /// olarak kalır (ortak tip ungated derlendiği için).
    #[cfg_attr(not(feature = "wasm"), allow(dead_code))]
    fn from_wire(text: &str) -> Option<Self> {
        match text.trim() {
            "read" => Some(Self::Read),
            "write" => Some(Self::Write),
            _ => None,
        }
    }
}

/// Host tarafı yetki taşıyıcısı: WASM misafiri adına gerçek dünya
/// etkilerini (ağ çağrısı, dosya işlemi) yürüten soyutlama.
///
/// Güvenlik sözleşmesi: yalnızca manifest izni + politika motoru kapısından
/// GEÇEN çağrılar buraya ulaşır; köprü ek denetim yapmaz ama **varsayılan
/// uygulama her şeyi reddeder** (deny-by-default). Üretimde gömücü,
/// egress/allowlist zaten politika motorunda tanımlıyken gerçek transport'u
/// takmakla sorumludur.
pub trait HostBridge: Send + Sync {
    /// Misafirin `hermes:net.request` çağrısını yürütür.
    ///
    /// # Errors
    /// Taşıyıcı yoksa/reddediyse hata metni misafire hata zarfıyla döner.
    fn network_request(&self, _request: &serde_json::Value) -> Result<serde_json::Value, String> {
        Err("ağ köprüsü takılı değil (deny-by-default)".to_owned())
    }

    /// Misafirin `hermes:fs.access` çağrısını yürütür.
    ///
    /// # Errors
    /// Taşıyıcı yoksa/reddediyse hata metni misafire hata zarfıyla döner.
    fn fs_access(
        &self,
        _op: FsAccessOp,
        _path: &str,
        _payload: Option<&serde_json::Value>,
    ) -> Result<serde_json::Value, String> {
        Err("dosya köprüsü takılı değil (deny-by-default)".to_owned())
    }
}

/// WASM host hataları — her fail-closed durumu AYRI bir türdür; aşım,
/// trap ve desteklenmeyen durumlar asla tek bir "genel hata"ya ezilmez.
#[derive(Debug, thiserror::Error)]
pub enum WasmError {
    /// Modül ayrıştırma/derleme/doğrulama arızası.
    #[error("wasm modülü yüklenemedi: {0}")]
    Load(String),
    /// ABI sözleşmesi ihlali (eksik/hatalı imzalı export, bozuk zarf…).
    #[error("ABI sözleşmesi ihlali: {0}")]
    Protocol(String),
    /// Manifest izni olmayan (veya bilinmeyen) host import'u beyan edildi.
    #[error("izin verilmeyen import: {module}::{name}")]
    MissingImport {
        /// Import'un modül adı (ör. `hermes:net`).
        module: String,
        /// Import'un öğe adı (ör. `request`).
        name: String,
    },
    /// Instruction (fuel) bütçesi tükendi.
    #[error("instruction bütçesi tükendi (fuel limiti)")]
    FuelExhausted,
    /// Duvar-saat zaman aşımı (epoch kesintisi).
    #[error("yürütme zaman aşımı")]
    Timeout,
    /// Bellek limanı reddetti (büyüme izin verilmedi).
    #[error("bellek limiti aşıldı")]
    MemoryLimit,
    /// Misafir yanıtı bütçeyi aştı.
    #[error("yanıt çok büyük: {size} > {cap} bayt")]
    OutputTooLarge {
        /// Misafirin bildirdiği yanıt uzunluğu.
        size: usize,
        /// İzinli üst sınır.
        cap: usize,
    },
    /// Misafir trap'ledi (unreachable, bölme sıfırı, OOB…).
    #[error("wasm trap: {0}")]
    Trap(String),
    /// Desteklenmeyen ikili/durum (ör. component-model bileşeni).
    #[error("desteklenmeyen wasm durumu: {0}")]
    Unsupported(String),
}

// ─────────────────────────────────────────────────────────────────────────────
// Feature KAPALI: mevcut stub davranışı korunur (geriye uyumluluk)
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(not(feature = "wasm"))]
mod stub {
    use crate::plugin_error::PluginError;

    /// WASM plugin host stub'ı (feature kapalı derleme): her yükleme
    /// denemesi [`PluginError::Unsupported`] ile reddeder. Gerçek host
    /// `--features wasm` ile derlenir (modül doc'undaki motor kararı).
    #[derive(Debug, Clone, Copy, Default)]
    pub struct WasmPluginHost;

    impl WasmPluginHost {
        /// Stub host.
        #[must_use]
        pub fn new() -> Self {
            Self
        }

        /// WASM modülü yüklemeyi dener; her zaman
        /// [`PluginError::Unsupported`] döner.
        ///
        /// # Errors
        /// Daima [`PluginError::Unsupported`] — gerçek host
        /// `--features wasm` gerektirir.
        pub fn load(&self, _module_bytes: &[u8]) -> Result<(), PluginError> {
            Err(PluginError::Unsupported(
                "WASM plugin host bu derlemede kapalı (feature 'wasm'); \
                 gerçek host --features wasm ile açılır"
                    .to_owned(),
            ))
        }
    }
}

#[cfg(not(feature = "wasm"))]
pub use stub::WasmPluginHost;

// ─────────────────────────────────────────────────────────────────────────────
// Feature AÇIK: gerçek wasmtime host'u
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(feature = "wasm")]
mod imp {
    use std::sync::Arc;
    use std::time::Duration;

    use hermes_security::{AuditEvent, Decision};
    use serde::Deserialize;
    use serde_json::{Value, json};
    use wasmtime::{
        Caller, Config, Engine, Extern, ExternType, Linker, Memory, Module, ResourceLimiter, Store,
        Trap, ValType,
    };

    use crate::manifest::PluginManifest;
    use crate::plugin::Plugin;
    use crate::plugin::PluginContext;
    use crate::plugin::PluginMetricEvent;
    use crate::plugin_error::PluginError;
    use crate::remote::url_host;
    use crate::wasm::{FsAccessOp, HostBridge, WASM_PAGE_BYTES, WasmError, WasmLimits};

    /// Duvar-saat zaman aşımı tik aralığı (epoch sayaç periyodu).
    /// Bundan küçük zaman aşımları bir tike yuvarlanır.
    const EPOCH_TICK: Duration = Duration::from_millis(50);

    /// WASM ikili ön bilgisi (`\0asm`).
    const WASM_MAGIC: [u8; 4] = [0x00, 0x61, 0x73, 0x6D];

    /// Bellek limanı: misafir bellek büyümesini cap'ler ve ihbarı tutar.
    struct GuestLimiter {
        max_bytes: u64,
        hit: bool,
    }

    impl ResourceLimiter for GuestLimiter {
        fn memory_growing(
            &mut self,
            _current: usize,
            desired: usize,
            _maximum: Option<usize>,
        ) -> Result<bool, wasmtime::Error> {
            let ok = u64::try_from(desired).is_ok_and(|d| d <= self.max_bytes);
            if !ok {
                // Yumuşak red (memory.grow misafire -1 döner); ihbar host'ta
                // kalır ve çağrı sonunda [`WasmError::MemoryLimit`] olur.
                self.hit = true;
            }
            Ok(ok)
        }

        fn table_growing(
            &mut self,
            _current: usize,
            desired: usize,
            _maximum: Option<usize>,
        ) -> Result<bool, wasmtime::Error> {
            // Tablo büyümesi v0'da sınırlandırılmaz (bellek asıl vektör).
            Ok(desired <= usize::MAX / 2)
        }
    }

    /// `Store` verisi: yetki bağlamı + köprü + liman durumu.
    struct GuestState {
        limiter: GuestLimiter,
        bridge: Arc<dyn HostBridge>,
        plugin_name: String,
        /// Çağrı sırasında doldurulan güvenlik bağlamı; `None` iken yetki
        /// import'ları REDDeder (fail-closed).
        call_ctx: Option<PluginContext>,
    }

    /// `Caller` üzerinden misafir `memory` export'unu döner.
    fn caller_memory(caller: &mut Caller<'_, GuestState>) -> Option<Memory> {
        match caller.get_export("memory") {
            Some(Extern::Memory(memory)) => Some(memory),
            _ => None,
        }
    }

    /// Misafir belleğinden `[ptr, ptr+len)` aralığını okur; sınır aşımı
    /// ya da okuma arızası `None` (arama katmanı deny zarfı üretir).
    fn read_guest(
        memory: &Memory,
        ctx: impl wasmtime::AsContext,
        ptr: usize,
        len: usize,
    ) -> Option<Vec<u8>> {
        if ptr.saturating_add(len) > memory.data_size(&ctx) {
            return None;
        }
        let mut buf = vec![0u8; len];
        memory.read(&ctx, ptr, &mut buf).ok()?;
        Some(buf)
    }

    /// `i32` (ptr, len) çiftini güvenli `usize` aralığına çevirir.
    fn buffer_span(ptr: i32, len: i32) -> Option<(usize, usize)> {
        if ptr < 0 || len < 0 {
            return None;
        }
        Some((ptr as usize, len as usize))
    }

    /// Hata zarfı metni (`{"ok":false,"error":"…"}`).
    fn error_envelope(reason: &str) -> String {
        json!({"ok": false, "error": reason}).to_string()
    }

    /// Yanıt zarfını misafir tamponuna yazar; sığmazsa `-1` döner.
    fn write_envelope(
        caller: &mut Caller<'_, GuestState>,
        memory: &Memory,
        ptr: i32,
        cap: i32,
        bytes: &[u8],
    ) -> i32 {
        let Some((ptr, cap)) = buffer_span(ptr, cap) else {
            return -1;
        };
        if bytes.len() > cap || ptr.saturating_add(bytes.len()) > memory.data_size(&*caller) {
            return -1;
        }
        match memory.write(caller, ptr, bytes) {
            Ok(()) => i32::try_from(bytes.len()).unwrap_or(-1),
            Err(_) => -1,
        }
    }

    /// Yetki denemesini audit'e yazar: runtime varken tokio task'ı
    /// (fail-open), yoksa yalnız tracing uyarısı.
    fn audit_attempt(ctx: &PluginContext, action: &str, decision: &Decision, reason: &str) {
        let action = format!("{}/{}", ctx.plugin_name, action);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            // Audit yazımı yangın-unut tarzıdır: host import'u senkron wasm
            // yürütmesi içinde olduğu için beklenemez; runtime'a devredilir.
            // Tüketici tarafı dosyayı "sonunda" okur (bkz. audit testleri).
            let Some(audit) = ctx.audit.clone() else {
                return;
            };
            let event = AuditEvent::now(
                ctx.actor.clone(),
                action,
                decision.as_label(),
                reason.to_owned(),
            );
            handle.spawn(async move {
                if let Err(err) = audit.append(&event).await {
                    tracing::warn!(error = %err, "wasm yetki audit yazımı başarısız");
                }
            });
        } else {
            tracing::warn!(
                target: "hermes::plugin::wasm",
                action = %action,
                decision = decision.as_label(),
                reason = %reason,
                "wasm yetki import denemesi (audit runtime yok)"
            );
        }
    }

    /// Ağ kapısı: istek zarfından host çıkar, egress politikasına sorar.
    /// `Err` → misafire deny zarfı gider.
    fn evaluate_egress(ctx: &PluginContext, request: &Value) -> Result<(), String> {
        let host = request
            .get("url")
            .and_then(Value::as_str)
            .and_then(url_host)
            .ok_or_else(|| "istekte çözümlenebilir 'url' alanı yok".to_owned())?;
        match ctx.policy.check_egress(&host) {
            Decision::Allow => Ok(()),
            Decision::RequireApproval => {
                Err("senkron wasm köprüsünde onay akışı desteklenmiyor; reddedildi".to_owned())
            }
            Decision::Deny { reason } => Err(reason),
        }
    }

    /// Dosya kapısı: allowlist denetimi. `Err` → misafire deny zarfı gider.
    fn evaluate_fs(ctx: &PluginContext, path: &str) -> Result<(), String> {
        match ctx.policy.check_fs(path) {
            Decision::Allow => Ok(()),
            Decision::RequireApproval => {
                Err("senkron wasm köprüsünde onay akışı desteklenmiyor; reddedildi".to_owned())
            }
            Decision::Deny { reason } => Err(reason),
        }
    }

    /// Host import handler'ları: asla trap etmez; her arıza misafire
    /// hata zarfı olarak döner (`{"ok":false,"error":"…"}`).
    mod bridges {
        use super::*;

        /// `hermes:plugin.log(ptr, len)` — güvenli kanal: yalnız `tracing`.
        pub(super) fn guest_log(mut caller: Caller<'_, GuestState>, ptr: i32, len: i32) {
            let plugin = caller.data().plugin_name.clone();
            let Some(memory) = caller_memory(&mut caller) else {
                return;
            };
            let Some((ptr, len)) = buffer_span(ptr, len) else {
                return;
            };
            match read_guest(&memory, &caller, ptr, len) {
                Some(bytes) => {
                    let text = String::from_utf8_lossy(&bytes);
                    tracing::debug!(target: "hermes::plugin::wasm", plugin = %plugin, "{text}");
                }
                None => {
                    tracing::warn!(target: "hermes::plugin::wasm", plugin = %plugin,
                        "log import'u geçersiz tampon gönderdi");
                }
            }
        }

        /// `hermes:net.request(req, reqLen, resp, respCap) -> n`.
        /// Zincir: bağlam yok → deny; politika egress deny → deny;
        /// köprü yok/hata → hata zarfı; başarı → değer zarfı.
        pub(super) fn guest_net_request(
            mut caller: Caller<'_, GuestState>,
            req_ptr: i32,
            req_len: i32,
            resp_ptr: i32,
            resp_cap: i32,
        ) -> i32 {
            let Some(memory) = caller_memory(&mut caller) else {
                return -1;
            };
            let bridge = Arc::clone(&caller.data().bridge);
            let ctx = caller.data().call_ctx.clone();

            let request: Option<Result<Value, String>> =
                buffer_span(req_ptr, req_len).and_then(|(ptr, len)| {
                    read_guest(&memory, &caller, ptr, len).map(|bytes| {
                        serde_json::from_slice::<Value>(&bytes).map_err(|err| err.to_string())
                    })
                });

            let envelope = match (ctx, request) {
                (Some(ctx), Some(Ok(request))) => match evaluate_egress(&ctx, &request) {
                    Ok(()) => {
                        audit_attempt(&ctx, "net.request", &Decision::Allow, "köprüye aktarıldı");
                        match bridge.network_request(&request) {
                            Ok(value) => json!({ "ok": true, "value": value }).to_string(),
                            Err(err) => error_envelope(&err),
                        }
                    }
                    Err(reason) => {
                        audit_attempt(
                            &ctx,
                            "net.request",
                            &Decision::Deny {
                                reason: reason.clone(),
                            },
                            &reason,
                        );
                        error_envelope(&reason)
                    }
                },
                (Some(_), Some(Err(err))) => error_envelope(&format!("istek okunamadı: {err}")),
                (_, None) => error_envelope("istek tamponu okunamadı"),
                (None, Some(_)) => error_envelope("güvenlik bağlamı yok; yetki çağrısı reddedildi"),
            };

            write_envelope(
                &mut caller,
                &memory,
                resp_ptr,
                resp_cap,
                envelope.as_bytes(),
            )
        }

        /// `hermes:fs.access(op, opLen, path, pathLen, data, dataLen, resp, respCap) -> n`.
        /// Parametre sayısı TEL ABI sözleşmesidir (misafir import imzasıyla
        /// birebir) — paketleme yapılmaz.
        #[allow(clippy::too_many_arguments)]
        pub(super) fn guest_fs_access(
            mut caller: Caller<'_, GuestState>,
            op_ptr: i32,
            op_len: i32,
            path_ptr: i32,
            path_len: i32,
            data_ptr: i32,
            data_len: i32,
            resp_ptr: i32,
            resp_cap: i32,
        ) -> i32 {
            let Some(memory) = caller_memory(&mut caller) else {
                return -1;
            };
            let bridge = Arc::clone(&caller.data().bridge);
            let ctx = caller.data().call_ctx.clone();

            let op = buffer_span(op_ptr, op_len).and_then(|(ptr, len)| {
                read_guest(&memory, &caller, ptr, len)
                    .and_then(|bytes| FsAccessOp::from_wire(&String::from_utf8_lossy(&bytes)))
            });
            let path: Option<String> = buffer_span(path_ptr, path_len).and_then(|(ptr, len)| {
                read_guest(&memory, &caller, ptr, len)
                    .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            });

            // Politika katmanı + köprü katmanı.
            let envelope = match (ctx, op, path) {
                (Some(ctx), Some(op), Some(path)) => match evaluate_fs(&ctx, &path) {
                    Ok(()) => {
                        audit_attempt(&ctx, "fs.access", &Decision::Allow, &format!("yol: {path}"));
                        let payload = match op {
                            FsAccessOp::Read => None,
                            // Tel sözleşmesi: her şey JSON; write içerik
                            // JSON-değer olarak taşınır.
                            FsAccessOp::Write => {
                                buffer_span(data_ptr, data_len).map(|(ptr, len)| {
                                    match read_guest(&memory, &caller, ptr, len) {
                                        Some(bytes) => serde_json::from_slice::<Value>(&bytes)
                                            .unwrap_or_else(|err| {
                                                Value::String(format!(
                                                    "yazı verisi JSON değil: {err}"
                                                ))
                                            }),
                                        None => Value::String("yazı verisi okunamadı".to_owned()),
                                    }
                                })
                            }
                        };
                        match bridge.fs_access(op, &path, payload.as_ref()) {
                            Ok(value) => json!({ "ok": true, "value": value }).to_string(),
                            Err(err) => error_envelope(&err),
                        }
                    }
                    Err(reason) => {
                        audit_attempt(
                            &ctx,
                            "fs.access",
                            &Decision::Deny {
                                reason: reason.clone(),
                            },
                            &format!("{reason} (yol: {path})"),
                        );
                        error_envelope(&reason)
                    }
                },
                (_, None, _) => error_envelope("bilinmeyen fs işlemi (read|write)"),
                (_, _, None) => error_envelope("yol tamponu okunamadı"),
                (None, Some(_), Some(_)) => {
                    error_envelope("güvenlik bağlamı yok; yetki çağrısı reddedildi")
                }
            };

            write_envelope(
                &mut caller,
                &memory,
                resp_ptr,
                resp_cap,
                envelope.as_bytes(),
            )
        }
    }

    /// Misafir yanıt zarfı.
    #[derive(Deserialize)]
    struct GuestEnvelope {
        ok: bool,
        #[serde(default)]
        value: Option<Value>,
        #[serde(default)]
        error: Option<String>,
    }

    /// Misafir tool listesi girdisi.
    #[derive(Deserialize)]
    struct GuestTool {
        name: String,
        #[serde(default)]
        description: String,
        #[serde(default = "empty_object")]
        parameters: Value,
    }

    fn empty_object() -> Value {
        json!({})
    }

    /// Yaşayan epoch ticker'ı: her tikte motor sayacını artırır; duvar-saat
    /// zaman aşımını mümkün kılar. Host tarafı bırakıldığında son Arc
    /// referansı ticker'da kalır ve thread bir tik içinde sessizce çıkar.
    fn spawn_epoch_ticker(engine: Arc<Engine>) {
        let _ = std::thread::Builder::new()
            .name("hermes-wasm-epoch".to_owned())
            .spawn(move || {
                loop {
                    std::thread::sleep(EPOCH_TICK);
                    if Arc::strong_count(&engine) <= 1 {
                        return; // yalnız ticker kalmışsa motor bırakılmış demektir
                    }
                    engine.increment_epoch();
                }
            });
    }

    /// Zaman aşımını epoch tick sayısına çevirir (en az 1 tik).
    fn epoch_ticks(timeout: Duration) -> u64 {
        let millis = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
        millis / u64::try_from(EPOCH_TICK.as_millis()).unwrap_or(1) + 1
    }

    /// wasmtime hatasını fail-closed [`WasmError`] türüne ölçekler.
    /// Öncelik: bellek ihbarı → Interrupt (zaman aşımı) → fuel → trap.
    fn classify(err: &wasmtime::Error, state: &GuestState) -> WasmError {
        if state.limiter.hit {
            return WasmError::MemoryLimit;
        }
        if let Some(trap) = err.downcast_ref::<Trap>() {
            return match trap {
                Trap::Interrupt => WasmError::Timeout,
                Trap::OutOfFuel => WasmError::FuelExhausted,
                _ => WasmError::Trap(err.to_string()),
            };
        }
        let message = err.to_string();
        if message.contains("fuel") {
            WasmError::FuelExhausted
        } else {
            WasmError::Trap(message)
        }
    }

    /// Export imzası beklenen fonksiyon tipiyle uyuşuyor mu?
    /// (`FuncType::params`/`results` bu sürümde iterator döndüren alan;
    /// `ValType` Copy/PartialEq olmadığından Debug gösterimiyle
    /// karşılaştırılır.)
    fn func_matches(ty: ExternType, params: &[ValType], results: &[ValType]) -> bool {
        fn same(actual: impl ExactSizeIterator<Item = ValType>, expected: &[ValType]) -> bool {
            actual.len() == expected.len()
                && actual
                    .zip(expected.iter())
                    .all(|(a, b)| format!("{a:?}") == format!("{b:?}"))
        }
        match ty {
            ExternType::Func(func) => same(func.params(), params) && same(func.results(), results),
            _ => false,
        }
    }

    /// ABI doğrulaması: (1) import reddi — deny-by-default, (2) export
    /// sözleşmesi. İkisi de yükleme zamanında, instantiation'dan ÖNCE.
    fn validate_abi(module: &Module, manifest: &PluginManifest) -> Result<(), WasmError> {
        for import in module.imports() {
            let (module_name, item) = (import.module(), import.name());
            let allowed = match (module_name, item) {
                ("hermes:plugin", "log") => true,
                ("hermes:net", "request") => manifest.permissions.network,
                ("hermes:fs", "access") => manifest.permissions.filesystem,
                _ => false,
            };
            if !allowed {
                return Err(WasmError::MissingImport {
                    module: module_name.to_owned(),
                    name: item.to_owned(),
                });
            }
        }

        let mut seen_memory = false;
        let mut seen_alloc = false;
        let mut seen_tools = false;
        let mut seen_call = false;
        for export in module.exports() {
            match export.name() {
                "memory" if matches!(export.ty(), ExternType::Memory(_)) => seen_memory = true,
                "alloc" if func_matches(export.ty(), &[ValType::I32], &[ValType::I32]) => {
                    seen_alloc = true;
                }
                "tools" if func_matches(export.ty(), &[], &[ValType::I64]) => seen_tools = true,
                "call_tool"
                    if func_matches(
                        export.ty(),
                        &[ValType::I32, ValType::I32],
                        &[ValType::I64],
                    ) =>
                {
                    seen_call = true;
                }
                _ => {}
            }
        }
        for (found, name, expected) in [
            (seen_memory, "memory", "lineer bellek export'u"),
            (seen_alloc, "alloc", "[i32]->[i32] fonksiyon"),
            (seen_tools, "tools", "[]->[i64] fonksiyon"),
            (seen_call, "call_tool", "[i32,i32]->[i64] fonksiyon"),
        ] {
            if !found {
                return Err(WasmError::Protocol(format!(
                    "export '{name}' eksik ya da imzası uyumsuz (beklenen: {expected})"
                )));
            }
        }
        Ok(())
    }

    /// Component-model ikili algısı: sürüm alanının 3. baytı katmandır
    /// (core `01 00 00 00`, component `0D 00 01 00`).
    fn looks_like_component(bytes: &[u8]) -> bool {
        bytes.len() >= 8 && bytes[..4] == WASM_MAGIC && bytes[4] == 0x0D && bytes[6] == 0x01
    }

    /// Yaşayan yürütme ortamı: her plugin için İZOLE motor + store
    /// (ADR 0004). `Store` iç mutasyonu çağrı kilidi altında yapılır.
    /// `engine` alanı ticker thread'inin yaşama koşuludur: plugin düştüğünde
    /// son referans ticker'da kalır ve thread bir tik içinde çıkar.
    struct WasmRuntime {
        /// Bilinçli keep-alive: okunmaz; `spawn_epoch_ticker`'ın yaşama
        /// koşulu olan Arc referansıdır (plugin düştüğünde ticker çıkar).
        #[allow(dead_code)]
        engine: Arc<Engine>,
        store: std::sync::Mutex<Store<GuestState>>,
        alloc_fn: wasmtime::TypedFunc<i32, i32>,
        tools_fn: wasmtime::TypedFunc<(), i64>,
        call_fn: wasmtime::TypedFunc<(i32, i32), i64>,
        memory: Memory,
    }

    impl WasmRuntime {
        /// `packed` i64 → (ptr, len); uzunluk 0 protokol ihlalidir.
        fn unpack(packed: i64) -> Result<(usize, usize), WasmError> {
            let bits = u64::from_le_bytes(packed.to_le_bytes());
            let ptr = (bits >> 32) as usize;
            let len = (bits & 0xFFFF_FFFF) as usize;
            if len == 0 {
                return Err(WasmError::Protocol(
                    "misafir boş yanıt döndürdü (uzunluk 0)".to_owned(),
                ));
            }
            Ok((ptr, len))
        }

        /// Misafir fonksiyonunu çağırır; hataları fail-closed türlere
        /// ölçekler.
        fn call_guarded<P, R>(
            &self,
            guard: &mut std::sync::MutexGuard<'_, Store<GuestState>>,
            func: &wasmtime::TypedFunc<P, R>,
            args: P,
        ) -> Result<R, WasmError>
        where
            P: wasmtime::WasmParams,
            R: wasmtime::WasmTy,
        {
            func.call(&mut **guard, args)
                .map_err(|err| classify(&err, guard.data()))
        }
    }

    /// WASM plugin: [`Plugin`] sözleşmesine uyarlayan sarmalayıcı. Native
    /// ve uzak plugin'lerle aynı güvenlik kapısından
    /// ([`crate::plugin::gated_tool_call`]) geçer.
    pub struct WasmPlugin {
        manifest: PluginManifest,
        tools: Vec<hermes_core::ToolSpec>,
        limits: WasmLimits,
        runtime: WasmRuntime,
    }

    impl std::fmt::Debug for WasmPlugin {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("WasmPlugin")
                .field("manifest", &self.manifest)
                .field("tools", &self.tools)
                .field("limits", &self.limits)
                .finish_non_exhaustive()
        }
    }

    impl WasmPlugin {
        /// Yürütme limitleri.
        #[must_use]
        pub const fn limits(&self) -> &WasmLimits {
            &self.limits
        }

        /// `tools()` export'unu çağırıp tool listesini üretir (yükleme
        /// zamanında bir kez; fuel/epoch limitleri silahlıdır).
        fn collect_tools(
            runtime: &WasmRuntime,
            limits: &WasmLimits,
        ) -> Result<Vec<hermes_core::ToolSpec>, PluginError> {
            let mut guard = runtime
                .store
                .lock()
                .map_err(|_| WasmError::Trap("store kilidi zehirlendi".to_owned()))?;
            guard
                .set_fuel(limits.fuel)
                .map_err(|err| WasmError::Protocol(format!("fuel kurulamadı: {err}")))?;
            let packed = runtime.call_guarded(&mut guard, &runtime.tools_fn, ())?;
            let (ptr, len) = WasmRuntime::unpack(packed)?;
            if len > limits.max_result_bytes {
                return Err(WasmError::OutputTooLarge {
                    size: len,
                    cap: limits.max_result_bytes,
                }
                .into());
            }
            let bytes = read_guest(&runtime.memory, &*guard, ptr, len).ok_or_else(|| {
                WasmError::Protocol("tool listesi bellekten okunamadı".to_owned())
            })?;
            let list: Vec<GuestTool> = serde_json::from_slice(&bytes)
                .map_err(|err| WasmError::Protocol(format!("tool listesi JSON'u bozuk: {err}")))?;
            let mut specs = Vec::with_capacity(list.len());
            for tool in list {
                if !crate::manifest::valid_name(&tool.name) {
                    return Err(WasmError::Protocol(format!(
                        "misafir tool adı geçersiz: '{}'",
                        tool.name
                    ))
                    .into());
                }
                if !tool.parameters.is_object() {
                    return Err(WasmError::Protocol(format!(
                        "tool '{}' parametre şeması JSON nesnesi değil",
                        tool.name
                    ))
                    .into());
                }
                specs.push(hermes_core::ToolSpec::new(
                    tool.name,
                    tool.description,
                    tool.parameters,
                ));
            }
            Ok(specs)
        }

        /// Senkron tek çağrı: istek serileştir → misafire yaz → limitleri
        /// yeniden silahla → yürüt → yanıt zarfını çöz.
        fn invoke(
            &self,
            name: &str,
            args: Value,
            ctx: &PluginContext,
        ) -> Result<hermes_core::ToolOutput, PluginError> {
            let limits = self.limits;
            let mut guard = self
                .runtime
                .store
                .lock()
                .map_err(|_| WasmError::Trap("store kilidi zehirlendi".to_owned()))?;

            // 1) Güvenlik bağlamını host import'larına bağla.
            guard.data_mut().call_ctx = Some(ctx.clone());
            guard.data_mut().limiter.hit = false;

            // 2) İsteği serileştir ve misafir belleğine yaz.
            let request = serde_json::to_vec(&json!({ "name": name, "args": args }))
                .map_err(|err| WasmError::Protocol(format!("istek serileştirilemedi: {err}")))?;
            let req_len = i32::try_from(request.len())
                .map_err(|_| WasmError::Protocol("istek 2 GiB'den büyük".to_owned()))?;
            let ptr = self
                .runtime
                .call_guarded(&mut guard, &self.runtime.alloc_fn, req_len)?;
            if ptr < 0 {
                return Err(WasmError::Protocol("misafir alloc reddetti".to_owned()).into());
            }
            self.runtime
                .memory
                .write(&mut *guard, ptr as usize, &request)
                .map_err(|err| WasmError::Protocol(format!("istek yazılamadı: {err}")))?;

            // 3) Limitleri silahlandır (çağrı başına taze).
            guard
                .set_fuel(limits.fuel)
                .map_err(|err| WasmError::Protocol(format!("fuel kurulamadı: {err}")))?;
            guard.set_epoch_deadline(epoch_ticks(limits.timeout));

            // 4-5) Yürüt + yanıtı çöz. Bütçe silahlandığı andan itibaren
            // muhasebe HER çıkış yolunda zorunludur (hata yolu dahil —
            // bkz. `plugin.rs` "Fuel/token muhasebesi" sözleşmesi): gövde
            // ayrı bir adımda koşulur, `Fuel` olayı çıkışta yayımlanır.
            let outcome = self.execute(&mut guard, ptr, req_len, limits);
            let remaining = guard.get_fuel().unwrap_or(0);
            ctx.emit_metric(PluginMetricEvent::Fuel {
                plugin: ctx.plugin_name.clone(),
                tool: name.to_owned(),
                armed: limits.fuel,
                remaining,
            });
            outcome
        }

        /// Silahlanmış bütçeyle yürütme + yanıt çözme (`invoke` adım 4-5;
        /// fuel muhasebesi bu yöntemin DIŞINDA, tüm çıkış yollarını kapsar).
        fn execute(
            &self,
            guard: &mut std::sync::MutexGuard<'_, Store<GuestState>>,
            ptr: i32,
            req_len: i32,
            limits: WasmLimits,
        ) -> Result<hermes_core::ToolOutput, PluginError> {
            let packed = self
                .runtime
                .call_guarded(guard, &self.runtime.call_fn, (ptr, req_len))?;
            if guard.data().limiter.hit {
                return Err(WasmError::MemoryLimit.into());
            }

            // 5) Yanıtı oku ve zarfı çöz.
            let (rptr, rlen) = WasmRuntime::unpack(packed)?;
            if rlen > limits.max_result_bytes {
                return Err(WasmError::OutputTooLarge {
                    size: rlen,
                    cap: limits.max_result_bytes,
                }
                .into());
            }
            let bytes = read_guest(&self.runtime.memory, &**guard, rptr, rlen)
                .ok_or_else(|| WasmError::Protocol("yanıt bellekten okunamadı".to_owned()))?;
            let envelope: GuestEnvelope = serde_json::from_slice(&bytes).map_err(|err| {
                WasmError::Protocol(format!("yanıt zarfı beklenen biçimde değil: {err}"))
            })?;
            if envelope.ok {
                Ok(hermes_core::ToolOutput::ok_json(
                    envelope.value.unwrap_or(Value::Null),
                ))
            } else {
                Ok(hermes_core::ToolOutput::Err(
                    envelope
                        .error
                        .unwrap_or_else(|| "bilinmeyen plugin hatası".to_owned()),
                ))
            }
        }
    }

    #[async_trait::async_trait]
    impl Plugin for WasmPlugin {
        fn manifest(&self) -> &PluginManifest {
            &self.manifest
        }

        fn tools(&self) -> Vec<hermes_core::ToolSpec> {
            self.tools.clone()
        }

        async fn call_tool(
            &self,
            name: &str,
            args: Value,
            ctx: &PluginContext,
        ) -> Result<hermes_core::ToolOutput, PluginError> {
            // Manifest beyanı (kapı dışı doğrudan çağrılara karşı).
            if !self.manifest.enables_tool(name) {
                return Err(PluginError::UnknownTool {
                    name: name.to_owned(),
                });
            }
            // Not: yürütme senkrondur; fuel + epoch sınırları toplam süreyi
            // zaten sınırlar (bkz. modül doc'u "bilinen sınırlar").
            self.invoke(name, args, ctx)
        }
    }

    /// WASM plugin host'u: modül + manifest yükler, izole motor, linker
    /// ve store kurar; [`WasmPlugin`] döner.
    pub struct WasmPluginHost {
        limits: WasmLimits,
        bridge: Arc<dyn HostBridge>,
    }

    impl std::fmt::Debug for WasmPluginHost {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("WasmPluginHost")
                .field("limits", &self.limits)
                .field("bridge", &"<dyn HostBridge>")
                .finish()
        }
    }

    impl Default for WasmPluginHost {
        fn default() -> Self {
            Self::new()
        }
    }

    impl WasmPluginHost {
        /// Varsayılan limitler + deny-all köprü.
        #[must_use]
        pub fn new() -> Self {
            Self {
                limits: WasmLimits::default(),
                bridge: Arc::new(DenyBridge),
            }
        }

        /// Özel limitler (köprü deny-all kalır).
        #[must_use]
        pub fn with_limits(limits: WasmLimits) -> Self {
            Self {
                limits,
                bridge: Arc::new(DenyBridge),
            }
        }

        /// Yetki köprüsünü değiştirir (gömücü kendi transport'unu takar).
        #[must_use]
        pub fn with_bridge(mut self, bridge: Arc<dyn HostBridge>) -> Self {
            self.bridge = bridge;
            self
        }

        /// **Async yetki köprüsü** takar: [`AsyncHostBridge`] port'unu
        /// [`AsyncBridgeHost`] adaptörüyle senkron host import
        /// yüzeyine çevirir (bkz. [`bridge_async`] modül doc'u).
        ///
        /// `call_timeout` host I/O beklemesini sınırlar (deadlock
        /// güvenliği); WASM limitlerinden bağımsızdır. Çalışma koşulu:
        /// çok-iş-parçacıklı tokio runtime; aksi hâlde çağrılar
        /// fail-closed hata zarfıyla reddedilir (panik/kilitlenme yok).
        #[must_use]
        pub fn with_async_bridge(
            bridge: Arc<dyn crate::wasm::AsyncHostBridge>,
            call_timeout: Option<Duration>,
        ) -> Self {
            let adapter = match call_timeout {
                Some(limit) => crate::wasm::AsyncBridgeHost::with_call_timeout(bridge, limit),
                None => crate::wasm::AsyncBridgeHost::new(bridge),
            };
            Self {
                limits: WasmLimits::default(),
                bridge: Arc::new(adapter),
            }
        }

        /// Yapılandırılmış limitler.
        #[must_use]
        pub const fn limits(&self) -> &WasmLimits {
            &self.limits
        }

        /// WASM modülünü yükler: manifest doğrulama → izole Engine/Module
        /// → ABI doğrulama (import reddi + export sözleşmesi) → linker
        /// (izinli host import'ları) → store (fuel/epoch/bellek limanı)
        /// → instantiation → tool listesi.
        ///
        /// # Errors
        /// [`PluginError::Manifest`] (manifest geçersiz) ya da
        /// [`PluginError::Wasm`] — tüm fail-closed yollar ([`WasmError`]).
        pub fn load(
            &self,
            module_bytes: &[u8],
            manifest: &PluginManifest,
        ) -> Result<WasmPlugin, PluginError> {
            manifest.validate()?;

            if looks_like_component(module_bytes) {
                return Err(WasmError::Unsupported(
                    "component-model bileşeni desteklenmiyor; core WASM modülü bekleniyor"
                        .to_owned(),
                )
                .into());
            }
            if self.limits.max_memory_bytes < WASM_PAGE_BYTES {
                return Err(WasmError::Protocol(
                    "bellek limiti en az bir WASM sayfası (64 KiB) olmalı".to_owned(),
                )
                .into());
            }

            // İzole motor: her plugin kendi Engine'ini kurar (ADR 0004).
            let mut config = Config::new();
            config.epoch_interruption(true);
            config.consume_fuel(true);
            let engine = Arc::new(
                Engine::new(&config)
                    .map_err(|err| WasmError::Load(format!("motor kurulamadı: {err}")))?,
            );
            spawn_epoch_ticker(Arc::clone(&engine));
            let module = Module::new(&engine, module_bytes)
                // `{err:#}` anyhow zincirini kök nedene kadar taşır
                // (cranelift teşhisi kaybolmasın).
                .map_err(|err| WasmError::Load(format!("{err:#}")))?;
            validate_abi(&module, manifest)?;

            // Linker: izin eşlemesine göre host import'ları TANIMLANIR.
            // İzin yoksa tanım da yoktur; import beyan eden modül zaten
            // validate_abi'de reddedilmiştir (çift katman).
            let mut linker: Linker<GuestState> = Linker::new(&engine);
            linker
                .func_wrap("hermes:plugin", "log", bridges::guest_log)
                .map_err(|err| {
                    WasmError::Protocol(format!("host import 'log' tanımlanamadı: {err}"))
                })?;
            if manifest.permissions.network {
                linker
                    .func_wrap("hermes:net", "request", bridges::guest_net_request)
                    .map_err(|err| {
                        WasmError::Protocol(format!("host import 'net' tanımlanamadı: {err}"))
                    })?;
            }
            if manifest.permissions.filesystem {
                linker
                    .func_wrap("hermes:fs", "access", bridges::guest_fs_access)
                    .map_err(|err| {
                        WasmError::Protocol(format!("host import 'fs' tanımlanamadı: {err}"))
                    })?;
            }

            let state = GuestState {
                limiter: GuestLimiter {
                    max_bytes: self.limits.max_memory_bytes,
                    hit: false,
                },
                bridge: Arc::clone(&self.bridge),
                plugin_name: manifest.plugin.name.clone(),
                call_ctx: None,
            };
            let mut store: Store<GuestState> = Store::new(&engine, state);
            store.limiter(|state| &mut state.limiter);

            // `(start …)` bölümü de korunsun diye instantiation'dan önce
            // silahlanır.
            store
                .set_fuel(self.limits.fuel)
                .map_err(|err| WasmError::Protocol(format!("fuel kurulamadı: {err}")))?;
            store.set_epoch_deadline(epoch_ticks(self.limits.timeout));

            let instance = linker
                .instantiate(&mut store, &module)
                .map_err(|err| classify(&err, store.data()))?;

            let alloc_fn = instance
                .get_typed_func::<i32, i32>(&mut store, "alloc")
                .map_err(|err| WasmError::Protocol(format!("alloc export'u alınamadı: {err}")))?;
            let tools_fn = instance
                .get_typed_func::<(), i64>(&mut store, "tools")
                .map_err(|err| WasmError::Protocol(format!("tools export'u alınamadı: {err}")))?;
            let call_fn = instance
                .get_typed_func::<(i32, i32), i64>(&mut store, "call_tool")
                .map_err(|err| {
                    WasmError::Protocol(format!("call_tool export'u alınamadı: {err}"))
                })?;
            let memory = instance
                .get_memory(&mut store, "memory")
                .ok_or_else(|| WasmError::Protocol("memory export'u alınamadı".to_owned()))?;

            let runtime = WasmRuntime {
                engine,
                store: std::sync::Mutex::new(store),
                alloc_fn,
                tools_fn,
                call_fn,
                memory,
            };
            let tools = WasmPlugin::collect_tools(&runtime, &self.limits)?;
            Ok(WasmPlugin {
                manifest: manifest.clone(),
                tools,
                limits: self.limits,
                runtime,
            })
        }
    }

    /// Varsayılan yetki köprüsü: her çağrıyı reddeder (fail-closed).
    struct DenyBridge;

    impl HostBridge for DenyBridge {}
}

#[cfg(feature = "wasm")]
mod bridge_async;

#[cfg(feature = "wasm")]
pub use bridge_async::{AsyncBridgeHost, AsyncHostBridge};
#[cfg(feature = "wasm")]
pub use imp::{WasmPlugin, WasmPluginHost};

#[cfg(all(test, feature = "wasm"))]
mod fixtures;

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    /// `wasm` feature KAPALI: mevcut stub davranışı korunmalıdır
    /// (geriye uyumluluk — EKSIKLER.md B maddesi).
    #[cfg(not(feature = "wasm"))]
    mod stub_mode {
        use super::super::WasmPluginHost;
        use crate::plugin_error::PluginError;

        #[test]
        fn wasm_feature_off_reports_unsupported() {
            let err = WasmPluginHost::new().load(&[0, 97, 115, 109]).unwrap_err();
            assert!(matches!(err, PluginError::Unsupported(_)));
            assert!(err.to_string().contains("feature"));
        }

        #[test]
        fn stub_rejects_any_payload_identically() {
            let err = WasmPluginHost::new().load(&[]).unwrap_err();
            assert!(matches!(err, PluginError::Unsupported(_)));
        }
    }

    /// `wasm` feature AÇIK: gerçek host testleri.
    #[cfg(feature = "wasm")]
    mod real_mode {
        use std::sync::Arc;
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::time::Duration;

        use hermes_core::ToolOutput;
        use hermes_security::{
            AuditLog, AutoApprove, EgressDefault, ExecutionPolicy, FsAllowlist, MediumAction,
            NetworkEgress, PolicyEngine, ResourceQuotas,
        };
        use serde_json::{Value, json};

        use super::super::{WASM_PAGE_BYTES, fixtures};
        use crate::manifest::PluginManifest;
        use crate::plugin::{Plugin, PluginContext, PluginMetricEvent, gated_tool_call};
        use crate::plugin_error::PluginError;
        use crate::wasm::{
            FsAccessOp, HostBridge, WasmError, WasmLimits, WasmPlugin, WasmPluginHost,
        };

        /// Köprü çağrılarını kaydeden test taşıyıcısı.
        struct RecordingBridge {
            net_calls: AtomicUsize,
            fs_calls: AtomicUsize,
            last_request: Mutex<Option<Value>>,
            net_result: Value,
        }

        impl RecordingBridge {
            fn new(net_result: Value) -> Self {
                Self {
                    net_calls: AtomicUsize::new(0),
                    fs_calls: AtomicUsize::new(0),
                    last_request: Mutex::new(None),
                    net_result,
                }
            }

            fn net_calls(&self) -> usize {
                self.net_calls.load(Ordering::SeqCst)
            }

            fn fs_calls(&self) -> usize {
                self.fs_calls.load(Ordering::SeqCst)
            }

            fn last_request(&self) -> Option<Value> {
                self.last_request.lock().unwrap().clone()
            }
        }

        impl HostBridge for RecordingBridge {
            fn network_request(&self, request: &Value) -> Result<Value, String> {
                self.net_calls.fetch_add(1, Ordering::SeqCst);
                *self.last_request.lock().unwrap() = Some(request.clone());
                Ok(self.net_result.clone())
            }

            fn fs_access(
                &self,
                op: FsAccessOp,
                path: &str,
                _payload: Option<&Value>,
            ) -> Result<Value, String> {
                self.fs_calls.fetch_add(1, Ordering::SeqCst);
                Ok(json!({"op": format!("{op:?}"), "path": path}))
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

        /// Egress'i açık, fs allowlist'i verilen politika motoru.
        fn engine(fs: &[&str], egress: NetworkEgress) -> PolicyEngine {
            PolicyEngine::new(
                FsAllowlist::from_patterns(fs).unwrap(),
                egress,
                ExecutionPolicy::new().with_medium(MediumAction::Allow),
            )
        }

        fn allow_all() -> NetworkEgress {
            NetworkEgress::new(["*"], [], EgressDefault::Allow)
        }

        fn context(engine: PolicyEngine) -> PluginContext {
            PluginContext::new(
                "wasm-test",
                "agent-1",
                Arc::new(engine),
                Arc::new(ResourceQuotas::default()),
                Arc::new(AutoApprove),
            )
        }

        fn load(module: &[u8], manifest: &PluginManifest) -> WasmPlugin {
            WasmPluginHost::new().load(module, manifest).unwrap()
        }

        fn load_err(module: &[u8], manifest: &PluginManifest) -> PluginError {
            WasmPluginHost::new().load(module, manifest).unwrap_err()
        }

        // ── PLAN §12 compatibility test suite tohumu ────────────────────

        #[tokio::test]
        async fn loads_and_lists_tools() {
            let m = manifest("hello-wasm", &["echo"], false, false);
            let plugin = load(&fixtures::hello(), &m);
            assert_eq!(plugin.tools().len(), 1, "tools: {:?}", plugin.tools());
            assert_eq!(plugin.tools()[0].name, "echo");
            assert_eq!(plugin.manifest().plugin.name, "hello-wasm");
        }

        #[tokio::test]
        async fn call_tool_round_trip_and_fuel_reset() {
            let m = manifest("hello-wasm", &["echo"], false, false);
            let plugin = load(&fixtures::hello(), &m);
            let ctx = context(engine(&[], allow_all()));

            let out = plugin
                .call_tool("echo", json!({"selam": "dunya"}), &ctx)
                .await
                .unwrap();
            match out {
                ToolOutput::Ok(value) => assert_eq!(value, json!("merhaba wasm")),
                other => panic!("Ok bekleniyordu, geldi: {other:?}"),
            }
            // İkinci çağrı: fuel çağrı başına tazelenir.
            let second = plugin.call_tool("echo", json!({}), &ctx).await.unwrap();
            assert!(matches!(second, ToolOutput::Ok(_)), "gelen: {second:?}");
        }

        #[tokio::test]
        async fn undeclared_tool_is_unknown_error() {
            let m = manifest("hello-wasm", &["echo"], false, false);
            let plugin = load(&fixtures::hello(), &m);
            let ctx = context(engine(&[], allow_all()));
            let err = plugin.call_tool("yok", json!({}), &ctx).await.unwrap_err();
            assert!(
                matches!(err, PluginError::UnknownTool { .. }),
                "gelen: {err:?}"
            );
        }

        #[tokio::test]
        async fn wasm_plugin_passes_the_same_security_gate() {
            let m = manifest("hello-wasm", &["echo"], false, false);
            let plugin = load(&fixtures::hello(), &m);
            let ctx = context(engine(&[], allow_all()));

            let out = gated_tool_call(&plugin, &ctx, "echo", json!({"a": 1})).await;
            assert!(
                out.is_success(),
                "kapı izinli akış başarılı olmalı: {out:?}"
            );

            let out = gated_tool_call(&plugin, &ctx, "baska", json!({})).await;
            assert!(matches!(out, ToolOutput::Denied(_)), "gelen: {out:?}");
        }

        // ── Fuel muhasebesi (faz 4 I — PluginMetricEvent sözleşmesi) ─────

        #[tokio::test]
        async fn fuel_metric_is_emitted_after_successful_call() {
            let m = manifest("hello-wasm", &["echo"], false, false);
            let plugin = load(&fixtures::hello(), &m);
            let spy = crate::test_support::MetricsSpy::new();
            let ctx = context(engine(&[], allow_all())).with_metrics(spy.clone());

            let out = plugin
                .call_tool("echo", json!({"selam": "dunya"}), &ctx)
                .await
                .unwrap();
            assert!(out.is_success(), "gelen: {out:?}");

            let events = spy.snapshot();
            match events.as_slice() {
                [
                    PluginMetricEvent::Fuel {
                        plugin,
                        tool,
                        armed,
                        remaining,
                    },
                ] => {
                    assert_eq!(plugin, "wasm-test");
                    assert_eq!(tool, "echo");
                    assert_eq!(*armed, WasmLimits::default().fuel);
                    assert!(
                        *remaining > 0 && *remaining <= *armed,
                        "kalan fuel aralık dışı: {remaining} / {armed}"
                    );
                }
                other => panic!("tek Fuel bekleniyordu, geldi: {other:?}"),
            }
        }

        #[tokio::test]
        async fn fuel_metric_is_emitted_even_on_error_paths() {
            // Fuel tükenmesi: hata yolu dahi Fuel yayımlamalı (kalan = 0).
            let m = manifest("loop-plugin", &["echo"], false, false);
            let limits = WasmLimits {
                fuel: 1_000_000,
                timeout: Duration::from_secs(30),
                ..WasmLimits::default()
            };
            let plugin = WasmPluginHost::with_limits(limits)
                .load(&fixtures::infinite_loop(), &m)
                .unwrap();
            let spy = crate::test_support::MetricsSpy::new();
            let ctx = context(engine(&[], allow_all())).with_metrics(spy.clone());

            let err = plugin.call_tool("echo", json!({}), &ctx).await.unwrap_err();
            assert!(
                matches!(err, PluginError::Wasm(WasmError::FuelExhausted)),
                "gelen: {err:?}"
            );

            let events = spy.snapshot();
            match events.as_slice() {
                [
                    PluginMetricEvent::Fuel {
                        armed,
                        remaining,
                        tool,
                        ..
                    },
                ] => {
                    assert_eq!(*armed, 1_000_000);
                    assert_eq!(*remaining, 0, "tükenen bütçe kalanı 0 olmalı");
                    assert_eq!(tool, "echo");
                }
                other => panic!("tek Fuel bekleniyordu, geldi: {other:?}"),
            }
        }

        #[tokio::test]
        async fn gated_wasm_call_emits_fuel_then_call_in_order() {
            // Uçtan uca sözleşme: Fuel daima Call'dan ÖNCE (bkz. plugin.rs
            // olay sırası sözleşmesi); kapılı native/WASM akış tek kayıt.
            let m = manifest("hello-wasm", &["echo"], false, false);
            let plugin = load(&fixtures::hello(), &m);
            let spy = crate::test_support::MetricsSpy::new();
            let ctx = context(engine(&[], allow_all())).with_metrics(spy.clone());

            let out = gated_tool_call(&plugin, &ctx, "echo", json!({"a": 1})).await;
            assert!(out.is_success(), "gelen: {out:?}");

            let events = spy.snapshot();
            match events.as_slice() {
                [
                    PluginMetricEvent::Fuel { .. },
                    PluginMetricEvent::Call { ok, tool, .. },
                ] => {
                    assert!(ok);
                    assert_eq!(tool, "echo");
                }
                other => panic!("[Fuel, Call] bekleniyordu, geldi: {other:?}"),
            }
        }

        // ── İzin eşlemesi: deny-by-default ──────────────────────────────

        #[test]
        fn unpermitted_network_import_is_rejected_at_load() {
            let m = manifest("net-plugin", &["echo"], false, false);
            let err = load_err(&fixtures::net_bridge(), &m);
            match err {
                PluginError::Wasm(WasmError::MissingImport { module, name }) => {
                    assert_eq!(module, "hermes:net");
                    assert_eq!(name, "request");
                }
                other => panic!("MissingImport bekleniyordu, geldi: {other:?}"),
            }
        }

        #[test]
        fn unknown_namespace_import_is_rejected() {
            let m = manifest("x-plugin", &[], true, true);
            let err = load_err(&fixtures::foreign_import(), &m);
            match err {
                PluginError::Wasm(WasmError::MissingImport { module, name }) => {
                    assert_eq!(module, "evil:sys");
                    assert_eq!(name, "poke");
                }
                other => panic!("MissingImport bekleniyordu, geldi: {other:?}"),
            }
        }

        #[test]
        fn unpermitted_fs_import_is_rejected_at_load() {
            let m = manifest("fs-plugin", &["echo"], false, false);
            let err = load_err(&fixtures::fs_access(), &m);
            match err {
                PluginError::Wasm(WasmError::MissingImport { module, name }) => {
                    assert_eq!(module, "hermes:fs");
                    assert_eq!(name, "access");
                }
                other => panic!("MissingImport bekleniyordu, geldi: {other:?}"),
            }
        }

        #[tokio::test]
        async fn network_permission_with_default_bridge_denies() {
            let m = manifest("net-plugin", &["echo"], true, false);
            // Varsayılan host: DenyBridge — izin olsa bile köprü yok.
            // (Misafir kendi sabit zarfını gönderir; tool argümanı dekoratif.)
            let plugin = load(&fixtures::net_bridge(), &m);
            let ctx = context(engine(&[], allow_all()));
            let out = plugin
                .call_tool("echo", json!({ "url": fixtures::NET_URL }), &ctx)
                .await
                .unwrap();
            match out {
                ToolOutput::Err(reason) => assert!(reason.contains("köprü"), "sebep: {reason}"),
                other => panic!("Err bekleniyordu, geldi: {other:?}"),
            }
        }

        #[tokio::test]
        async fn egress_policy_denies_before_bridge() {
            let m = manifest("net-plugin", &["echo"], true, false);
            let bridge = Arc::new(RecordingBridge::new(json!("kapalı")));
            let plugin = WasmPluginHost::new()
                .with_bridge(Arc::clone(&bridge) as Arc<dyn HostBridge>)
                .load(&fixtures::net_bridge(), &m)
                .unwrap();
            let ctx = context(PolicyEngine::new(
                FsAllowlist::default(),
                // deny-all: HER host (misafirin sabit zarfı dahil) reddedilir.
                NetworkEgress::deny_all(),
                ExecutionPolicy::new().with_medium(MediumAction::Allow),
            ));
            let out = plugin
                .call_tool("echo", json!({ "url": fixtures::NET_URL }), &ctx)
                .await
                .unwrap();
            match out {
                ToolOutput::Err(reason) => {
                    assert!(reason.contains("allowlist"), "sebep: {reason}")
                }
                other => panic!("Err bekleniyordu, geldi: {other:?}"),
            }
            assert_eq!(bridge.net_calls(), 0, "köprüye hiç gidilmemeliydi");
        }

        #[tokio::test]
        async fn allowed_network_request_reaches_bridge() {
            let m = manifest("net-plugin", &["echo"], true, false);
            let bridge = Arc::new(RecordingBridge::new(json!({"durum": "tamam"})));
            let plugin = WasmPluginHost::new()
                .with_bridge(Arc::clone(&bridge) as Arc<dyn HostBridge>)
                .load(&fixtures::net_bridge(), &m)
                .unwrap();
            let ctx = context(engine(&[], allow_all()));
            let out = plugin
                .call_tool("echo", json!({ "url": fixtures::NET_URL }), &ctx)
                .await
                .unwrap();
            match out {
                ToolOutput::Ok(value) => assert_eq!(value, json!({"durum": "tamam"})),
                other => panic!("Ok bekleniyordu, geldi: {other:?}"),
            }
            assert_eq!(bridge.net_calls(), 1);
            let seen = bridge.last_request().expect("köprü isteği görmeliydi");
            assert_eq!(seen["url"], json!(fixtures::NET_URL));
        }

        #[tokio::test]
        async fn fs_allowlist_gates_before_bridge() {
            let m = manifest("fs-plugin", &["echo"], false, true);
            let bridge = Arc::new(RecordingBridge::new(json!("oku")));
            let plugin = WasmPluginHost::new()
                .with_bridge(Arc::clone(&bridge) as Arc<dyn HostBridge>)
                .load(&fixtures::fs_access(), &m)
                .unwrap();

            // Boş allowlist → yol reddedilir, köprüye hiç gidilmez.
            let ctx = context(PolicyEngine::new(
                FsAllowlist::default(),
                NetworkEgress::deny_all(),
                ExecutionPolicy::new().with_medium(MediumAction::Allow),
            ));
            let out = plugin.call_tool("echo", json!({}), &ctx).await.unwrap();
            match out {
                ToolOutput::Err(reason) => {
                    assert!(reason.contains("allowlist"), "sebep: {reason}")
                }
                other => panic!("Err bekleniyordu, geldi: {other:?}"),
            }
            assert_eq!(bridge.fs_calls(), 0);

            // /data/** allowlist → köprü çağrılır.
            let ctx = context(engine(&["/data/**"], NetworkEgress::deny_all()));
            let out = plugin.call_tool("echo", json!({}), &ctx).await.unwrap();
            assert!(out.is_success(), "çıktı: {out:?}");
            assert_eq!(bridge.fs_calls(), 1);
        }

        #[tokio::test]
        async fn capability_attempts_are_audited() {
            let dir = crate::test_support::TempDir::new();
            let audit_path = dir.path().join("audit.jsonl");
            let m = manifest("net-plugin", &["echo"], true, false);
            let bridge = Arc::new(RecordingBridge::new(json!("tamam")));
            let plugin = WasmPluginHost::new()
                .with_bridge(Arc::clone(&bridge) as Arc<dyn HostBridge>)
                .load(&fixtures::net_bridge(), &m)
                .unwrap();
            let ctx =
                context(engine(&[], allow_all())).with_audit(Arc::new(AuditLog::new(&audit_path)));
            let out = plugin
                .call_tool("echo", json!({ "url": fixtures::NET_URL }), &ctx)
                .await
                .unwrap();
            assert!(out.is_success(), "çıktı: {out:?}");
            // Audit yazımı yangın-unut (spawn) tarzıdır; dosyayı sınırli
            // süre "sonunda okur" gibi yoklarız (offline, en çok ~2 sn).
            let mut content = String::new();
            for _ in 0..200 {
                content = std::fs::read_to_string(&audit_path).unwrap_or_default();
                if content.contains("\"action\":\"wasm-test/net.request\"") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(
                content.contains("\"action\":\"wasm-test/net.request\""),
                "audit: {content}"
            );
            assert!(
                content.contains("\"decision\":\"allow\""),
                "audit: {content}"
            );
        }

        // ── Fail-closed limit türleri ───────────────────────────────────

        #[tokio::test]
        async fn fuel_exhaustion_is_a_distinct_error() {
            let m = manifest("loop-plugin", &["echo"], false, false);
            let limits = WasmLimits {
                // Yükteki tools() envanter çağrısı da bu bütçeyi kullanır;
                // 1M hem yükü taşır hem sonsuz döngüde milisaniyeler içinde
                // biter (timeout 30 sn → hata Türü fuel olmak zorunda).
                fuel: 1_000_000,
                timeout: Duration::from_secs(30),
                ..WasmLimits::default()
            };
            let plugin = WasmPluginHost::with_limits(limits)
                .load(&fixtures::infinite_loop(), &m)
                .unwrap();
            let ctx = context(engine(&[], allow_all()));
            let err = plugin.call_tool("echo", json!({}), &ctx).await.unwrap_err();
            assert!(
                matches!(err, PluginError::Wasm(WasmError::FuelExhausted)),
                "gelen: {err:?}"
            );
        }

        #[tokio::test]
        async fn wall_clock_timeout_is_a_distinct_error() {
            let m = manifest("loop-plugin", &["echo"], false, false);
            let limits = WasmLimits {
                fuel: u64::MAX / 2,
                timeout: Duration::from_millis(120),
                ..WasmLimits::default()
            };
            let plugin = WasmPluginHost::with_limits(limits)
                .load(&fixtures::infinite_loop(), &m)
                .unwrap();
            let ctx = context(engine(&[], allow_all()));
            let err = plugin.call_tool("echo", json!({}), &ctx).await.unwrap_err();
            assert!(
                matches!(err, PluginError::Wasm(WasmError::Timeout)),
                "gelen: {err:?}"
            );
        }

        #[tokio::test]
        async fn guest_trap_is_reported_as_trap() {
            let m = manifest("trap-plugin", &["echo"], false, false);
            let plugin = load(&fixtures::trap(), &m);
            let ctx = context(engine(&[], allow_all()));
            let err = plugin.call_tool("echo", json!({}), &ctx).await.unwrap_err();
            match err {
                PluginError::Wasm(WasmError::Trap(message)) => assert!(!message.is_empty()),
                other => panic!("Trap bekleniyordu, geldi: {other:?}"),
            }
        }

        #[tokio::test]
        async fn memory_growth_beyond_limit_fails_closed() {
            let m = manifest("bloat-plugin", &["echo"], false, false);
            let limits = WasmLimits {
                max_memory_bytes: 1024 * 1024,
                ..WasmLimits::default()
            };
            let plugin = WasmPluginHost::with_limits(limits)
                .load(&fixtures::bloat(), &m)
                .unwrap();
            let ctx = context(engine(&[], allow_all()));
            let err = plugin.call_tool("echo", json!({}), &ctx).await.unwrap_err();
            assert!(
                matches!(err, PluginError::Wasm(WasmError::MemoryLimit)),
                "gelen: {err:?}"
            );
        }

        #[tokio::test]
        async fn oversized_initial_memory_is_rejected() {
            let m = manifest("fat-plugin", &["echo"], false, false);
            let limits = WasmLimits {
                max_memory_bytes: 1024 * 1024,
                ..WasmLimits::default()
            };
            let err = WasmPluginHost::with_limits(limits)
                .load(&fixtures::fat_memory(), &m)
                .unwrap_err();
            assert!(
                matches!(err, PluginError::Wasm(WasmError::MemoryLimit)),
                "gelen: {err:?}"
            );
        }

        // ── ABI/desteklenmeyen durum hataları ───────────────────────────

        #[test]
        fn missing_required_export_is_protocol_violation() {
            let m = manifest("bad-plugin", &["echo"], false, false);
            let err = load_err(&fixtures::missing_alloc(), &m);
            match err {
                PluginError::Wasm(WasmError::Protocol(message)) => {
                    assert!(message.contains("alloc"), "mesaj: {message}");
                }
                other => panic!("Protocol bekleniyordu, geldi: {other:?}"),
            }
        }

        #[test]
        fn component_model_binary_is_unsupported() {
            let m = manifest("comp-plugin", &["echo"], false, false);
            let err = load_err(&fixtures::component_preamble(), &m);
            assert!(
                matches!(err, PluginError::Wasm(WasmError::Unsupported(_))),
                "gelen: {err:?}"
            );
        }

        #[test]
        fn host_limits_are_propagated_to_plugin() {
            let limits = WasmLimits {
                // Yükteki tools() envanteri de bu bütçe/sınırı kullanır;
                // max_result_bytes tools JSON'unu (256 B) almazsa load
                // OutputTooLarge ile reddedilir. Değerler eşitlik için
                // birbirinden farklı tutulur.
                fuel: 1_234_567,
                timeout: Duration::from_millis(99),
                max_memory_bytes: WASM_PAGE_BYTES * 2,
                max_result_bytes: 4_096,
            };
            let host = WasmPluginHost::with_limits(limits);
            assert_eq!(host.limits(), &limits);
            let m = manifest("hello-wasm", &["echo"], false, false);
            let plugin = host.load(&fixtures::hello(), &m).unwrap();
            assert_eq!(plugin.limits(), &limits);
        }

        // ── PLAN §12 compat matrisi (faz 4 I — genişletilmiş) ────────────
        //
        // Her hücre AYRI bir testle doğrulanır (fail-closed tür bağımsızlığı
        // matrisin amacıdır). Mevcut testler referans gösterilir.
        //
        // | Matris hücresi                                  | Test | Modül |
        // | ----------------------------------------------- | ---- | ----- |
        // | manifest api_version uyumsuz (>= 2)             | manifest_api_version_mismatch_is_rejected_at_load | burada |
        // | manifest api_version uyumlu minor (1.x)         | manifest_api_version_minor_is_accepted | burada |
        // | izin ihlali: ağ import'u beyansız               | unpermitted_network_import_is_rejected_at_load | yukarıda |
        // | izin ihlali: fs import'u beyansız               | unpermitted_fs_import_is_rejected_at_load | yukarıda |
        // | izin ihlali: bilinmeyen namespace               | unknown_namespace_import_is_rejected | yukarıda |
        // | fuel tükenmesi (çağrı yolu)                     | fuel_exhaustion_is_a_distinct_error | yukarıda |
        // | fuel tükenmesi (yük/tools yolu)                 | fuel_exhausted_during_tools_inventory | burada |
        // | bellek limiti (büyüme, çağrı yolu)              | memory_growth_beyond_limit_fails_closed | yukarıda |
        // | bellek limiti (instantiation yolu)              | oversized_initial_memory_is_rejected | yukarıda |
        // | çıktı boyutu sınırı (çağrı yanıtı beyanı)       | claimed_output_beyond_cap_is_rejected_without_read | burada |
        // | çıktı boyutu sınırı (tools listesi beyanı)      | claimed_tools_list_beyond_cap_is_rejected | burada |
        //
        // Not: gerçek toolchain çıktısı (tests/example-plugin) ayrı bir
        // integration testinde (example_plugin_compat.rs) doğrulanır.
        mod compat_matrix {
            #![allow(clippy::unwrap_used, clippy::expect_used)]

            use super::fixtures;
            use super::{allow_all, context, engine, load, load_err, manifest};
            use crate::manifest::PluginManifest;
            use crate::manifest_error::ManifestError;
            use crate::plugin::Plugin;
            use crate::plugin_error::PluginError;
            use crate::wasm::{WASM_PAGE_BYTES, WasmError, WasmLimits};
            use std::time::Duration;

            #[test]
            fn manifest_api_version_mismatch_is_rejected_at_load() {
                // 1) Manifest ayrıştırma düzeyi: "2" doğrulamayı geçmez,
                //    hatalı manifest host.load'a ulaşamaz.
                let err = PluginManifest::from_toml_str(
                    "[plugin]\nname = \"yeni-surum\"\nversion = \"1.0.0\"\n\
                     api_version = \"2\"\n[tools]\nenabled = [\"echo\"]\n",
                )
                .unwrap_err();
                match err {
                    ManifestError::UnsupportedApiVersion { value, supported } => {
                        assert_eq!(value, "2");
                        assert_eq!(supported, "1");
                    }
                    other => panic!("UnsupportedApiVersion bekleniyordu: {other:?}"),
                }
                // 2) Savunma içi: elle kurulmuş hatalı manifest host.load'da
                //    da reddedilir (yükleme kendi validate()ini koşar).
                let mut bad = PluginManifest::from_toml_str(
                    "[plugin]\nname = \"yeni-surum\"\nversion = \"1.0.0\"\napi_version = \"1\"\n",
                )
                .unwrap();
                bad.plugin.api_version = "2".to_owned();
                let err = load_err(&fixtures::hello(), &bad);
                assert!(
                    matches!(
                        err,
                        PluginError::Manifest(ManifestError::UnsupportedApiVersion { .. })
                    ),
                    "gelen: {err:?}"
                );
            }

            #[test]
            fn manifest_api_version_minor_is_accepted() {
                let m = PluginManifest::from_toml_str(
                    "[plugin]\nname = \"minor-surum\"\nversion = \"1.0.0\"\n\
                     api_version = \"1.9\"\n[tools]\nenabled = [\"echo\"]\n",
                )
                .unwrap();
                let plugin = load(&fixtures::hello(), &m);
                assert_eq!(plugin.tools()[0].name, "echo");
            }

            #[tokio::test]
            async fn fuel_exhausted_during_tools_inventory() {
                let m = manifest("spin-plugin", &["echo"], false, false);
                let limits = WasmLimits {
                    // envanter turu bu bütçede sonsuz döngüde biter.
                    fuel: 1_000_000,
                    timeout: Duration::from_secs(30),
                    max_memory_bytes: WASM_PAGE_BYTES * 4,
                    max_result_bytes: 4_096,
                };
                let err = crate::wasm::WasmPluginHost::with_limits(limits)
                    .load(&fixtures::tools_spin(), &m)
                    .unwrap_err();
                assert!(
                    matches!(err, PluginError::Wasm(WasmError::FuelExhausted)),
                    "yükte fuel hatası bekleniyordu, gelen: {err:?}"
                );
            }

            #[tokio::test]
            async fn claimed_output_beyond_cap_is_rejected_without_read() {
                // Varsayılan 1 MiB yanıt sınırı; misafir 128 MiB beyan eder.
                // Sınır denetimi bellek okumadan ÖNCE olmalıdır (hızlı ret).
                let m = manifest("yalanci-plugin", &["echo"], false, false);
                let plugin = load(&fixtures::huge_tool_output(), &m);
                let started = std::time::Instant::now();
                let err = plugin
                    .call_tool(
                        "echo",
                        serde_json::json!({}),
                        &context(engine(&[], allow_all())),
                    )
                    .await
                    .unwrap_err();
                assert!(
                    started.elapsed() < Duration::from_secs(5),
                    "bellek okuması olmadan hızlı ret beklenirdi"
                );
                match err {
                    PluginError::Wasm(WasmError::OutputTooLarge { size, cap }) => {
                        assert_eq!(size, fixtures::HUGE_CLAIM as usize);
                        assert_eq!(cap, WasmLimits::default().max_result_bytes);
                    }
                    other => panic!("OutputTooLarge bekleniyordu, gelen: {other:?}"),
                }
            }

            #[tokio::test]
            async fn claimed_tools_list_beyond_cap_is_rejected() {
                let m = manifest("yalanci-plugin", &["echo"], false, false);
                let err = load_err(&fixtures::huge_tools_list(), &m);
                match err {
                    PluginError::Wasm(WasmError::OutputTooLarge { size, cap }) => {
                        assert_eq!(size, fixtures::HUGE_CLAIM as usize);
                        assert_eq!(cap, WasmLimits::default().max_result_bytes);
                    }
                    other => panic!("OutputTooLarge bekleniyordu, gelen: {other:?}"),
                }
            }
        }
    }
}
