# §10 — Browser, Terminal ve Sandbox Adapter'ları: Teknik Tasarım

> **Ajan #10 · Phase 0 paralel tasarım sprinti · 2026-12-04**
> PLAN.md §10 ("Browser, terminal ve sandbox adapter'ları"), §14 (security gereksinimleri),
> §5 (sandbox maddeleri) ve §18 (Plugin isolation: WASM + OS sandbox) madde madde işlenir.
> Referans kod tabanı: `base-hermes/` (Python; `terminal_backends/`, `browser/`, `tools/browser_*`,
> `tools/process_registry*`, `approval/`). Bu belge **tasarım** belgesidir; kod içermez, imzalar
> kod blokları içinde verilir.

---

## 1. Amaç ve kapsam (§10)

PLAN.md §10 üç backend ailesini tek modül ailesi olarak tanımlar ve iki zorunluluk koyar:

1. **"Her backend aynı ortak interface'i uygular; kullanıcı konfigürasyondan backend
   değiştirebilir."** — üç aile için de tek bir desen uygulanır (Bölüm 3).
2. Her aile, kalan alternatifleri etkilemeden değiştirilebilir; çekirdek (`hermes-core`,
   tool crate'leri) hiçbir somut backend'e bağımlı olamaz (§21.3 "bağımlılık saflığı").

Kapsamdaki özellik listeleri (§10'dan birebir):

**Browser:** Chrome DevTools Protocol · Local Chromium · Remote browser · Browserbase benzeri
cloud backend'ler · Playwright uyumluluğu için entegrasyon · Persistent browser profiles ·
Screenshot ve DOM extraction · Download/upload yönetimi.

**Terminal:** Native process backend · Docker · SSH · Remote sandbox · Background processes ·
Process supervision · Output streaming · Working directory isolation.

**Sandbox:** WASM · Container · Remote execution · CPU/RAM/time quotas · Network policy ·
Filesystem mounts.

Bu belgenin işlemediği bitişik konular: approval/permission motorunun kendisi (Agent #*, security
bölümü), tool katmanının şemaları (§5 Tool Engine, Agent #4/#5), plugin host wire protokolü
(§12). Bu belge yalnızca **adapter'ların trait sözleşmelerini, backend listelerini, yaşam döngüsü
ve güvenlik mekaniklerini** sabitler.

---

## 2. base-hermes bulguları (koddan çıkarılan gerçeklik)

### 2.1 Terminal backend'leri — `terminal_backends/`

| Bulgu | Kaynak | Rust tasarımına etki |
| --- | --- | --- |
| Backend listesi **`local` (varsayılan), `docker`, `modal` (direct/managed), `daytona`, `vercel_sandbox`, `ssh`** + plugin kayıtlı backend'ler (ör. `singularity` katalog plugin'i) | `terminal_backends/backends.py::_ENV_BUILDERS`, `tools/terminal_tool.py` docstring | Variant enum'u 6 yerleşik + uzantı noktası içerecek (Bölüm 4.2) |
| Seçim **config-driven**: `TERMINAL_ENV` env anahtarı, scope-aware okuma (`_tenv`) — gateway multiplexing'de profiller arası sızmayı önler | `terminal_backends/config.py` | Serde tagged enum + profil-bazlı config çözümü (Bölüm 3.3) |
| Tablo-driven dispatch: `_ENV_BUILDERS` (builder), `_BACKEND_SPECS` (requirement checker: `pre`/`binary`+`version` probe/`module`/`post`), `_CONTAINER_BACKENDS` classification | `backends.py` | Factory registry + `check_requirements` sözleşmesi (Bölüm 3.5) |
| Ortak ABC `BaseEnvironment`: `execute()` (request/response), `get_temp_dir()`, `fetch_file()`, `fetch_realpath()`, `init_session()`, `cleanup()`, cwd marker'ları, shell state zinciri (contextvars), `EnvironmentConnectionError` (infra-hatası sınıflandırması + `retry_hint`) | `terminal_backends/environment.py` | `TerminalBackend` trait + hata taksonomisi (Bölüm 4.2, 3.4) |
| Kaynak kotaları ortak tablo: `container_cpu` (1), `container_memory` (5120 MB), `container_disk` (51200 MB), `container_persistent` | `backends.py::_RESOURCE_KEYS` | `ResourceLimits` (Bölüm 6.3) |
| Docker özgü: volume/mount/`docker_run_as_host_user`/`docker_network`/`shm_size`/`snap_compat`/`image_pinned`/`shared_container_key`/`persist_across_processes`/**orphan reaper** (etiketli konteynerleri atexit-öncesi ölen süreçlerden geri toplama) | `backends.py::_DOCKER_KWARGS`, `docker.py` | `DockerConfig` (Bölüm 4.2); orphan avcılığı (Bölüm 7) |
| **Egress proxy (iron-proxy)**: CA sertifikası mount, proxy env override koruması (`HTTPS_PROXY`, `SSL_CERT_FILE`, `NODE_EXTRA_CA_CERTS`... yasaklı liste), `enforce_on_docker` default true, yarım-konfig durumunda sandbox **başlatmayı reddeder** | `terminal_backends/docker_egress.py` | §14 egress eşlemesi (Bölüm 9) |
| CWD sanitizasyonu: host yolları (`/Users/`, `/home/`, Windows sürücü harfleri) konteyner cwd'si olamaz; `translate_mounted_host_path` host↔konteyner yol eşleme; `/workspace` mount varsayımı | `config.py::_is_unusable_container_cwd`, `translate_mounted_host_path` | Working directory isolation (Bölüm 5.4) |
| Uzak backend'ler için **file sync**: mtime+size takibi, silme algılama, transactional sync (SSH/Modal/Daytona); Docker bind mount kullandığı için senkron gerektirmez | `file_sync.py` | `FileSync` bileşeni (Bölüm 5.5) |
| Background process registry: `proc_<hex>` oturum kimlikleri, watch pattern, heartbeat, completion queue, ownership handoff (child→parent), **parent-first termination** (önce parent SIGTERM → kendi çocuklarını reap etmesine bekleme → snapshot survivor'lara SIGTERM → SIGKILL; systemd cgroup kill en son), checkpoint recovery, WSL | `process_registry*.py`, `process_registry_termination.py` | Process supervision (Bölüm 5.2) |
| **PTY background session** (`terminal(background=true, pty=true)`): PTY sorgu cevaplayıcı (ESC[5n/6n/18t/DEC mod sorguları) yalnızca POSIX'te; **Windows'ta ConPTY gerçek console host olduğundan gerekmez** | `pty_query_responder.py` | Platform farkları (Bölüm 10) |
| Uzun ömürlü process stream'leri (`exec_prefix`): `docker exec -i` / `ssh` argv öneki; SDK backend'lerinde (modal/daytona/vercel) prefix yok → Desktop/Xvnc/cua-MCP öncelikli hedefte kalır veya reddeder | `streams.py` | `exec_prefix` sözleşmesi (Bölüm 5.3) |
| Hosted scope conformance seti: sandbox kimliği başına izolasyon testleri (Bölüm 12'ye taşındı) | `conformance.py` | Test stratejisinin omurgası |
| Idle reaper: boşta sandbox **suspend** (`stop_idle`), yok edilmez; çalışan background process'i olan sandbox reap edilmez; kapanışta `settle_env_processes` | `lifecycle.py` | `Lifecycle::suspend` + reaper (Bölüm 7) |

### 2.2 Browser — `browser/` + `tools/browser_*`

| Bulgu | Kaynak | Etki |
| --- | --- | --- |
| **Tek çekirdek browser tool'u `browser_exec`** — browser-harness (browser-use CLI) üzerinden CDP konuşur; eski `browser_*` araçları kaldırılmış (`browser_tool.py` donmuş uyumluluk stub'u); yanında `browser_cdp`, `browser_dialog`, `browser_vault` (hepsi CDP) | `tools/AGENTS.md § Browser runtime`, `browser_tool.py` | Rust tarafında birden çok tool tek `BrowserBackend` üstüne biner (Bölüm 4.1) |
| **Session çözünürlük önceliği:** operator `BU_CDP_*` env → CDP override (canlı `/browser connect` > `BROWSER_CDP_URL` > `browser.cdp_url`) → hybrid `::local` sidecar → cloud provider (başarısızsa `fallback_from_cloud` işaretli LOCAL session) → local | `browser/session.py` docstring | `SessionResolver` öncelik zinciri (Bölüm 4.4) |
| Local dalı fallback zinciri değildir: `browser.use_real_profile` açıksa **rıza ile** gerçek profil; değilse paketlenmiş Chromium (varsayılan) veya `browser.engine: lightpanda` (asla otomatik denenmez); persistent profil `browser.user_data_dir` | `browser/session.py` | Profil yönetimi (Bölüm 4.5) |
| **Cloud provider ABC** `BrowserProvider`: `is_available` (ucuz, network çağrısı YOK), `create_session`/`close_session`/`emergency_cleanup`; session metadata `{session_name, bb_session_id, cdp_url, expires_at, features, external_call_id}`; sağlayıcılar plugin (`plugins/browser/browserbase|browser_use|firecrawl`); Browserbase'de 402'de keepAlive→proxies düşürme fallback'i | `agent/browser_provider.py`, `plugins/browser/*` | `browser-cloud` adapter sözleşmesi (Bölüm 4.6) |
| Launcher: launch/track/stop; her Chromium `--remote-debugging-port=0` + `DevToolsActivePort` ile tek cache-key'e; **0700 kayıt dizinleri** (throwaway profil: `<HERMES_HOME>/cache/browser/chromium-records`; persistent profil: OS-user başına host lock dizini); **çökmiş sahibin tarayıcısını sonraki süreç reap eder** (pid + start time + `--user-data-dir` argv token doğrulaması) | `browser/launcher.py`, `launcher_holders.py`, `tools/AGENTS.md` | Orphan avcılığı ortak deseni (Bölüm 7) |
| **CDP supervisor**: kalıcı bağlantı; dialog policy + frame yönetimi; `supervisor_capture` güvenilir in-process plugin'lere yakalanan CDP handle'ı | `browser/supervisor*.py` | CDP bağlantı katmanı (Bölüm 4.3) |
| URL politikası: **private IP/SSRF guard** (`url_is_private`), secret-URL taraması, literal hedef analizi, hybrid local yönlendirme | `tools/browser_url_policy.py` | §14 egress eşlemesi (Bölüm 9) |
| Sandbox içinde Chromium: terminal backend'inin sandbox'ında (ssh/docker üzerinden `DevToolsActivePort` okuma), oturum canlılığı doğrulama, sahipli durdurma | `browser/session_sandbox.py` | Browser×Terminal kesişimi (Bölüm 4.7) |
| Oturum janitor'ı: inactivity timeout (default 120s, taban 30s), orphan reap 300s, teardown başarısızlık sayacı (3'te bırak), exit sweep | `browser/session.py`, `session_lifecycle.py` | Yaşam döngüsü (Bölüm 7) |
| Bot Desktop fence: insan lease tutarken eylem VE okuma reddedilir (`human_has_control`); epoch kontrolü ile ortadaki takeover sonucu geçersiz kılar | `browser/session.py::run_fenced` | Güvenlik (Bölüm 9) |
| Loopback NO_PROXY enjeksiyonu: sistem proxy'sinin yerel CDP bağlantısını yakalamasını engeller (#110565); TMPDIR kısaltma (SingletonSocket AF_UNIX taşması) | `browser/session.py::build_browser_env` | Platform farkları (Bölüm 10) |

### 2.3 Sandbox / izolasyon — `hosted_scope.py`, `conformance.py`, `approval/`

| Bulgu | Kaynak | Etki |
| --- | --- | --- |
| `SandboxIdentity(tenant, agent)` — hosted agent başına sandbox kimliği; yabancı handle erişimi **backend görmeden** reddedilir (`CrossAgentHandleRefused`); `ProcessStream` boruları `raw/buffer/fileno/detach/peek/seek` maruz bırakmaz | `terminal_backends/hosted_scope.py` | Kimlik + guard deseni (Bölüm 3.6, 9) |
| Deny-by-default hosted tool politikası (`HOSTED_TOOL_ALLOWLIST` dışındaki her tool hosted scope'ta handler'a ulaşmadan reddedilir); host backend'li hosted scope **fail-closed** | `conformance.py::check_host_tools_refused`, `check_host_backend_refused` | Sandbox politika modeli (Bölüm 6.4) |
| Oversized sonuçlar sandbox'a yazılır (host spillover'a asla); medya sandbox içinde okunur | `conformance.py` | Filesystem mounts ilkesi (Bölüm 6.2) |
| Approval: session-key bazlı gate, denial breaker, gateway approval kartları, `yolo` modu — plugin/eşik kararları burada, adapter'lar onay token'ını taşır | `approval/gate.py` | `OpCtx` sözleşmesi (Bölüm 3.6) |
| Plugin isolation bugün `in_process`/`host` (ayrı süreç, framed JSON); **WASM yok** — PLAN §18'in "WASM + OS sandbox" hedefi sıfırdan tasarlanacak | `plugins/AGENTS.md` | WASM sandbox (Bölüm 6) |

---

## 3. Ortak tasarım deseni — TÜM backend aileleri için tek desen

Üç aile (browser, terminal, sandbox) **aynı beş öğeli deseni** paylaşır:

```text
family trait (async, Send+Sync)  +  variant enum'ları (SomutBackend'ler)
        +  BackendConfig (serde, config-driven seçim)
        +  Factory + Registry (yerleşikler + dinamik kayıt)
        +  Lifecycle + RequirementSpec (çalışabilirlik denetimi)
```

### 3.1 Crate organizasyonu

PLAN §2'deki workspace'te `adapters/` ayrı bir kök dizindir; her aile "core" (trait+tip) crate'i
ve alt klasör düzeni şöyledir. Hepsi aynı Cargo workspace'in üyesidir (`crates/*` ile yan yana);
`hermes-tool-terminal` ve `hermes-tool-browser` yalnızca **core** crate'lerine bağlanır:

```text
adapters/
├── browser/
│   ├── hermes-browser-api/        # BrowserBackend trait + tipler + SessionResolver (tokio, cdp tipleri)
│   ├── browser-cdp-local/         # Chromium launcher + kayıt dizinleri + yerel CDP istemcisi
│   ├── browser-cdp-remote/        # uzak CDP (ws://wss://) + CDP supervisor
│   ├── browser-cloud/             # Browserbase / BrowserUse / Firecrawl sürücüleri
│   └── browser-playwright-compat/ # Playwright uyumluluk katmanı (opsiyonel feature)
├── terminal/
│   ├── hermes-terminal-api/       # TerminalBackend trait + OutputBuffer + ProcessRegistry
│   ├── terminal-native/           # spawn-per-call + PTY (ConPTY/ptyprocess)
│   ├── terminal-docker/           # Docker Engine API istemcisi + egress proxy + orphan reaper
│   ├── terminal-ssh/              # SSH exec (russh) + file sync
│   └── terminal-remote-sandbox/   # modal / daytona / vercel REST sürücüleri
└── sandbox/
    ├── hermes-sandbox-api/        # SandboxBackend trait + ResourceLimits + MountSpec + NetworkPolicy
    ├── sandbox-wasm/              # wasmtime component-model runtime
    ├── sandbox-container/         # konteyner tabanlı kod çalıştırma (terminal-docker'ı sarar)
    └── sandbox-remote/            # uzak kod yürütme servisi sürücüleri
```

Paylaşılan altyapı `crates/hermes-testing/` (conformance kit, Bölüm 12) ve
`crates/hermes-security/` (path/URL politikaları, `OpCtx`, audit) içindedir. **Kural:** core
crate'ler `tracing`, `serde`, `tokio`, `thiserror` dışında ağır bağımlılık içermez; somut
sürücü bağımlılıkları (wasmtime, russh, chromiumoxide…) yalnızca adapter crate'lerinde.

### 3.2 Ortak Lifecycle trait

Her aile trait'i `Lifecycle`'ı süpertrait olarak gerektirir. `stop_idle` (base-hermes'in
"suspend, yok etme" semantiği) ve health buna taşınır:

```rust
/// Tüm backend ailelerinin paylaştığı yaşam döngüsü sözleşmesi.
///
/// `start` idempotenttir; ikinci çağrı mevcut durumu doğrular, yeni kaynak açmaz.
/// `shutdown` karşıt durumdur: süreci/oturumu kapatır ve idempotent olmak ZORUNDADIR
/// (çift çağrı hata döndürmez). `suspend`, base-hermes'in `stop_idle` portudur:
/// sandbox durdurulur ama çalışma alanı korunur; sonraki çağrıda şeffaf devam edilir.
#[async_trait::async_trait]
pub trait Lifecycle: Send + Sync {
    async fn start(&self) -> Result<(), AdapterError>;
    async fn health(&self) -> Health;
    /// Boşta polisi: kaynakları bırak, durumu koru.
    async fn suspend(&self) -> Result<(), AdapterError>;
    /// `immediate` ise beklemeksizin zorla sonlandır (SIGKILL / rm -f eşdeğeri).
    async fn shutdown(&self, mode: ShutdownMode) -> Result<(), AdapterError>;
    /// İnsan-okur "neden kullanılamıyor" metni; `health() != Healthy` iken dolu.
    fn unavailable_reason(&self) -> Option<String> { None }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownMode { Graceful, Immediate }

#[derive(Debug, Clone)]
pub enum Health {
    Healthy,
    /// Çalışıyor ama sınırlı (ör. "Docker daemon yavaş yanıt veriyor").
    Degraded { reason: String },
    Down,
}
```

### 3.3 BackendConfig — config-driven seçim

Seçim PLAN §18'deki "Configuration: TOML + environment" kararına uygun olarak Serde ile
**internally tagged enum** üzerinden yapılır; TOML/YAML doğrudan bu enum'a deserialize olur.
(base-hermes'teki `TERMINAL_ENV=docker` + `docker_*` anahtarlarının karşılığı.)

```rust
/// Terminal backend seçimi. `terminal.backend = "docker"` + `terminal.docker.*` TOML bölümü
/// bunun karşılığıdır. Yeni backend = yeni variant + factory kaydı; `match` merkezi yoktur.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(tag = "backend", rename_all = "snake_case")]
pub enum TerminalBackendConfig {
    Local(terminal_native::LocalConfig),
    Docker(terminal_docker::DockerConfig),
    Ssh(terminal_ssh::SshConfig),
    RemoteSandbox(terminal_remote_sandbox::RemoteSandboxConfig),
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct terminal_docker::DockerConfig {
    pub image: Option<String>,
    /// CPU çekirdeği (float); base-hermes `container_cpu` (varsayılan 1).
    pub cpus: f32,
    /// MB; `container_memory` (varsayılan 5120).
    pub memory_mb: u32,
    /// MB; `container_disk` (varsayılan 51200).
    pub disk_mb: u32,
    /// Sandbox'lar arasında yaşamayan filesystem; `container_persistent`.
    pub persistent: bool,
    pub volumes: Vec<VolumeMount>,
    pub network: NetworkPolicy,
    /// Hangi env anahtarları çocuğa geçer; `docker_forward_env` portu.
    pub forward_env: Vec<String>,
    pub env: std::collections::BTreeMap<String, String>,
    pub run_as_host_user: bool,
    pub shm_size: String,
    /// Session-key'li konteyner; oturum kapanınca kaldırılır (`_session_scoped` portu).
    pub session_scoped: bool,
    /// Atexit-öncesi ölen süreçlerin etiketli konteynerlerini tarama; `docker_orphan_reaper`.
    pub orphan_reaper: bool,
    pub extra_args: Vec<String>,
    /// Snap kurulumlarında /var/snap yeniden yazımı; `docker_snap_compat`.
    pub snap_compat: bool,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkPolicy {
    /// Varsayılan köprü ağı — yalnızca güvenilir workspace'lerde.
    Open,
    /// Dışarı tamamen kapalı (`--network none`).
    Denied,
    /// Zorunlu egress proxy'si (iron-proxy portu): tüm TLS bu CA'ya pinlenir.
    EgressProxy { proxy_url: String, ca_bundle: std::path::PathBuf },
}
```

Browser ve sandbox aileleri de aynı kalıbı izler (`BrowserBackendConfig`, `SandboxBackendConfig`;
Bölüm 4.2 ve 6.1). **Config-driven seçimin sınanabilir kuralı:** her variant'ın config yapısı
`Deserialize + Validate` uygular; doğrulama hatası kullanıcıya "hangi anahtar yanlış" diye söyler
(base'in `ValueError` mesajları gibi: "SSH environment requires ssh_host and ssh_user").

### 3.4 Hata taksonomisi

base-hermes'in `EnvironmentConnectionError` (+`retry_hint`) ayrımı Rust tarafında genelleştirilir;
retry/policy/supportsız karışmaz:

```rust
#[derive(Debug, thiserror::Error)]
pub enum AdapterError {
    /// Altyapı sınıfı: SSH host kapalı, Docker daemon ölü, cloud 5xx. Politika retry eder.
    #[error("infrastructure failure: {reason}")]
    Infra { reason: String, retry_hint: String },
    /// Politika reddi: URL politikası, path allowlist, approval, yabancı handle.
    /// Retry ASLA edilmez; kullanıcıya kural adı gösterilir.
    #[error("policy refusal [{rule}]: {detail}")]
    Policy { rule: &'static str, detail: String },
    #[error("backend does not support {feature}")]
    Unsupported { feature: &'static str },
    #[error("operation {op} timed out after {secs}s")]
    Timeout { op: &'static str, secs: u64 },
    #[error("cancelled")]
    Cancelled,
}
```

### 3.5 Factory + Registry + RequirementSpec

base-hermes'in `_ENV_BUILDERS` + `_BACKEND_SPECS` (requirement checker) ikilisi tek registry'de
birleşir; plugin backend'leri `register` ile eklenir (`unknown backend` hata mesajı kurulum
ipucuyla döner — base'in `terminal_backend_install_hint` davranışı korunur):

```rust
/// Bir backend'in bu host'ta çalışabilirliğini denetler. Ucuz ve network'süz olabilir;
/// ağ gerektiren doğrulama `Lifecycle::health`'a bırakılır.
/// base-hermes port notu: `_BACKEND_SPECS`'in pre/binary/module/post dört kolonu
/// Rust'ta iki forma iner: statik doğrulama (config.Validate) ve çalışabilirlik
/// denetimi (bu trait). Binary probe (ör. `docker version`) burada yapılır.
pub trait RequirementCheck {
    fn check_requirements(&self) -> Result<(), UnavailableReason>;
}

/// `UnavailableReason` hem CLI başlangıç duyurusunda hem `hermes doctor` eşdeğerinde
/// gösterilir (base'in `_last_unavailable_reason` kalıcılığının karşılığı: registry,
/// son başarısız reason'ı saklar).
pub struct UnavailableReason(pub String);

pub struct BackendRegistry<C, B> {
    factories: tokio::sync::RwLock<std::collections::BTreeMap<String, BackendFactory<C, B>>>,
}
pub type BackendFactory<C, B> =
    std::sync::Arc<dyn Fn(C) -> Result<std::sync::Arc<B>, AdapterError> + Send + Sync>;

impl<C, B> BackendRegistry<C, B> {
    pub fn register(&self, name: &str, factory: BackendFactory<C, B>) -> Result<(), AdapterError>;
    pub fn build(&self, name: &str, config: C) -> Result<std::sync::Arc<B>, AdapterError>;
    /// Bilinen isimler (yerleşik + plugin) — hata mesajları ve `doctor` çıktısı için.
    pub fn known_names(&self) -> Vec<String>;
}
```

### 3.6 OpCtx — kimlik, onay, audit

Her backend operasyonu tek bir bağlam objesi alır; politika motoru (§5 Tool Engine) ve §14 audit
buradan beslenir. base-hermes'in `SandboxIdentity`/`Scope` ayrımı korunur:

```rust
/// Bir backend çağrısının tamamı için bağlam. Politika motoru bunu üretir; backend
/// politikayı YENİDEN değerlendirmez ama taşıması ZORUNLUDUR (audit + scope kontrolü).
#[derive(Clone)]
pub struct OpCtx {
    /// Tenant/agent kimliği; hosted scope'ta `SandboxIdentity` üretir (conformance'a temel).
    pub identity: SandboxIdentity,
    pub task_id: String,
    /// Approval motorunun verdiği token; riskli op'lara imzalı, tek kullanımlık.
    pub approval: Option<ApprovalToken>,
    /// İptal: her await noktası bunu dinler (§3 Agent Engine cancellation).
    pub cancel: tokio_util::sync::CancellationToken,
    /// Audit zinciri için korelasyon id (trace_id).
    pub trace_id: uuid::Uuid,
}
```

---

## 4. Browser backend'leri

### 4.1 Mimari katmanlar

base-hermes'te tarayıcı üç katmana ayrılır: **launcher** (süreç yönetimi) → **session**
(CDP endpoint çözünürlüğü) → **harness/tool** (`browser_exec`). Rust tarafında aynı katmanlar
korunur; CDP istemcisi adapter'ların ortak alt katmanıdır:

```text
hermes-tool-browser (browser_exec, browser_cdp, browser_dialog, browser_vault tool'ları)
        │
hermes-browser-api (BrowserBackend trait + SessionResolver + URL politikası)
        │
browser-cdp-local ── browser-cdp-remote ── browser-cloud ── browser-playwright-compat
        │                    │                   │
   (Chromium launcher)  (CDP over WS)     (REST + connectUrl)
```

### 4.2 Trait sözleşmesi

```rust
/// Tüm browser backend'lerinin ortak sözleşmesi. Metotlar sayfa/oturum içeriklidir;
/// backend kendi içinde CDP target yönetimi yapar. `capabilities()` Yetenek
/// eksikleri `Unsupported` hatasıyla — sessiz düşüşle — bildirilir.
#[async_trait::async_trait]
pub trait BrowserBackend: Lifecycle {
    fn capabilities(&self) -> BrowserCapabilities;

    async fn navigate(&self, ctx: &OpCtx, url: &str) -> Result<NavResult, AdapterError>;
    async fn eval_js(&self, ctx: &OpCtx, script: &str) -> Result<serde_json::Value, AdapterError>;
    async fn act(&self, ctx: &OpCtx, action: BrowserAction) -> Result<ActResult, AdapterError>;
    async fn screenshot(&self, ctx: &OpCtx, opts: ScreenshotOpts) -> Result<Screenshot, AdapterError>;
    async fn extract_dom(&self, ctx: &OpCtx, spec: DomSpec) -> Result<DomExtract, AdapterError>;
    /// Download'ları backend'in indirme dizinine akıtır; `fetch_file` ile geri alınır.
    async fn download(&self, ctx: &OpCtx, req: DownloadRequest) -> Result<DownloadedFile, AdapterError>;
    async fn upload(&self, ctx: &OpCtx, selector: &str, file: std::path::PathBuf) -> Result<(), AdapterError>;
    /// Dialog'lara programatik yanıt (browser_dialog tool'unun çekirdeği).
    async fn handle_dialog(&self, ctx: &OpCtx, policy: DialogPolicy) -> Result<(), AdapterError>;
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct BrowserCapabilities {
    pub screenshots: bool,
    pub dom_extraction: bool,
    pub downloads: bool,
    pub uploads: bool,
    pub dialog_control: bool,
    pub multiple_tabs: bool,
    pub pdf_print: bool,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(tag = "backend", rename_all = "snake_case")]
pub enum BrowserBackendConfig {
    /// Paketlenmiş Chromium; Lightpanda `engine` ile seçilebilir.
    Local(browser_cdp_local::LocalBrowserConfig),
    /// Operator-teslim CDP endpoint'i (`/browser connect` karşılığı).
    RemoteCdp(browser_cdp_remote::RemoteCdpConfig),
    /// Cloud tarayıcı (Browserbase, BrowserUse, Firecrawl...).
    Cloud(browser_cloud::CloudBrowserConfig),
}

/// Backend variant enum'u — factory ve tip güvenli eşleme için.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BrowserVariant { LocalChromium, Lightpanda, RemoteCdp, Cloud(CloudKind), PlaywrightCompat }
```

### 4.3 CDP karar noktası (açık soru)

CDP istemcisi için iki aday: **chromiumoxide** (olgun, tokio-uyumlu, ama bakım ritmi orta) veya
**ham CDP** (`tungstenite` + el yazımı `Target`/`Runtime`/`Page` domain mesajları). Ham CDP
yaklaşımı base-hermes'in supervisor'una (dialog+frame) daha yakın ve bağımlılık yüzeyini
küçültür; chromiumoxide ise launch/ws multiplexing'i bedava verir. **Karar Phase 2 başında
 Spike sonucu verilecek** (Bölüm 14 Q1). Ara karar: `hermes-browser-api` CDP mesaj tiplerini
kendi içinde tanımlar (serde), böylece istemci değişimi core'u etkilemez. Supervisor
(dialog policy, frame takibi, event pump) `browser-cdp-remote` içinde ortak bileşendir;
`supervisor_capture` karşılığı güvenilir plugin'lere sınırlı `CapturedCdp` tipiyle verilir.

### 4.4 Session çözünürlüğü (base portunu birebir koruyan öncelik zinciri)

```rust
/// browser.session.py önceliğinin portu. Zincirde HANGİ adımın döndüğünü Audit loglar;
/// cloud→local fallback (`fallback_from_cloud`) her zaman kullanıcıya görünür.
pub struct SessionResolver { /* config + registry */ }
impl SessionResolver {
    pub async fn resolve(&self, cache_key: &SessionKey) -> Result<ResolvedSession, AdapterError>;
    // Öncelik: operator BU_CDP_* → canlı /browser connect → BROWSER_CDP_URL →
    // browser.cdp_url → hybrid ::local sidecar → cloud (create_session) → local.
    // Local dal: rızalı gerçek profil (use_real_profile) | paketlenmiş Chromium |
    // Lightpanda (yalnızca açık istekle) + persistent profil (user_data_dir).
}
pub struct ResolvedSession { pub cdp_url: String, pub features: SessionFeatures, pub provenance: Provenance }
```

### 4.5 Persistent profiles, launcher, download/upload

- **Profil yönetimi:** `user_data_dir` konfigü with `~` genişletme ve HERMES-home anchoring
  (base'in davranışı); rıza gerektiren gerçek-profil modunda snapshot yaklaşımı
  (`session_real_profile` + `real_profile_logins`) Phase 3'e ertelenir, default KAPALI.
- **Launcher kayıt/reap:** her lansman 0700 kayıt dizinine yazılır (pid, start time,
  `--user-data-dir` argv token); sonraki süreçler çöküp geride kalan Chromium'ları doğrulayarak
  reap eder (Bölüm 7 ile ortak mekanik). `launcher_holders` (paylaşılan profilin çapraz-süreç
  kilidi) dosya-kilit tabanlı `ProfileHolder` ile taşınır.
- **Download/upload:** CDP `Browser.setDownloadBehavior` + download dizini backend
  oturumuna özel; `fetch_file` karşılığı ile modele/araç katmanına döndürülür. Upload `DOM.setFileInputFiles`.
- **Screenshot/DOM:** `Page.captureScreenshot` (viewport/full-page/element seçenekleri),
  DOM extraction `Runtime.evaluate` + (varsa) `DOMSnapshot.captureSnapshot` — büyük çıktılar
  Context Engine'in "özetle, kaynağa referans bırak" ilkesine (PLAN §7) uygun olarak
  limite tabidir.

### 4.6 Cloud backend sözleşmesi

`BrowserProvider` ABC'nin karşılığı — plugin API'si yerine trait + registry; metadata alan adları
korunur (`bb_session_id` adı legacy ama kablolu):

```rust
#[async_trait::async_trait]
pub trait CloudBrowserProvider: Send + Sync {
    fn id(&self) -> &'static str;                     // "browserbase", "browser-use", ...
    /// UCUZ kontrol: env/credential okuma, dep import; network çağrısı YASAK.
    fn is_available(&self) -> bool;
    async fn create_session(&self, task_id: &str) -> Result<CloudSessionMeta, AdapterError>;
    /// Hata atmaz; false döner ki cleanup döngüsü devam etsin.
    async fn close_session(&self, session_id: &str) -> bool;
    /// atexit/sinyal anı için best-effort; asla panic etmez.
    async fn emergency_cleanup(&self, session_id: &str);
}
pub struct CloudSessionMeta { pub session_id: String, pub cdp_url: String,
    pub expires_at: Option<String>, pub features: serde_json::Value }
```

### 4.7 Browser × sandbox kesişimi

`session_sandbox` karşılığı: sandbox (docker/ssh) içindeki Chromium'a erişim, backend'in
`exec`/`stream` imkânıyla `DevToolsActivePort` okunarak kurulur; `TerminalBackend::exec_prefix`
ile süreç sandbox'ta kalır, CDP portu host'a taşınır (port forward; `tests/terminal_backends/
test_sandbox_port_forward.py` davranışı korunur). Bu, §14 "browser sandbox'ı host'tan bağımsız"
ilkesini taşır.

---

## 5. Terminal backend'leri

### 5.1 Model: spawn-per-call + oturum durumu

base-hermes'in yerel backend'i "spawn-per-call + session snapshot" modelidir: her komut yeni
süreçte çalışır, cwd/env durumu marker'larla taşınır. Bu model Rust'ta korunur (docker/ssh'da
görünen "kalıcı oturum" aslında kalıcı kabuk değil, backend durumudur). Native backend'de
**interaktif PTY** ek bir moddur (background pty), varsayılan yol değildir.

### 5.2 Trait sözleşmesi

```rust
/// Terminal backend'lerinin ortak sözleşmesi. `execute` request/response'dur (base
/// semantiği); uzun ömürlü işler `spawn` üzerinden yürür.
#[async_trait::async_trait]
pub trait TerminalBackend: Lifecycle {
    fn capabilities(&self) -> TerminalCapabilities;

    /// Ön planda komut çalıştır; birleşik stdout/stderr + exit code döndür.
    async fn execute(&self, ctx: &OpCtx, cmd: ExecCommand) -> Result<ExecResult, AdapterError>;

    /// Arkaplanda başlat; kayıtlı stream'li handle döndür (process registry'ye kaydedilir).
    async fn spawn(&self, ctx: &OpCtx, req: SpawnRequest) -> Result<ProcessHandle, AdapterError>;
    /// Başkasının (veya eskisinin) kaydına bağlan; yoksa None. Yabancı handle → Policy hatası.
    async fn attach(&self, ctx: &OpCtx, handle: &ProcessRef) -> Result<Option<ProcessStream>, AdapterError>;
    async fn stop_process(&self, ctx: &OpCtx, handle: &ProcessRef, mode: StopMode) -> Result<bool, AdapterError>;

    /// Uzak backend'de dosya indir (max_bytes zorunlu — sonuç patlamasına karşı).
    async fn fetch_file(&self, ctx: &OpCtx, remote: &str, dest: &std::path::Path, max_bytes: u64)
        -> Result<(), AdapterError>;
    async fn realpath(&self, ctx: &OpCtx, remote: &str) -> Result<Option<String>, AdapterError>;
    /// Backend'in geçici dizini (terminal temp cache kökü).
    async fn temp_dir(&self) -> Result<String, AdapterError>;

    /// `streams.py` portu: "argv'yi bu sandbox içinde uzun ömürlü çalıştıracak önek"
    /// (docker: `docker exec -i`, ssh: hiçbir şey); SDK backend'lerde None.
    fn exec_prefix(&self) -> Option<Vec<String>>;
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct TerminalCapabilities {
    pub background: bool,
    pub pty: bool,
    pub long_lived_streams: bool,   // exec_prefix != None
    pub file_fetch: bool,
    pub fs_shared_with_host: bool,  // local ve bind-mount docker'da true
    pub env_persistence: bool,
}

pub struct ExecCommand {
    pub command: String,
    pub cwd: Option<String>,
    pub timeout: std::time::Duration,
    pub stdin: Option<String>,
    pub env: std::collections::BTreeMap<String, String>,
}
pub struct ExecResult { pub output: String, pub exit_code: i32, pub cwd: String, pub duration: std::time::Duration }
```

### 5.3 Native process backend (Phase 1)

- **Süreç modeli:** `tokio::process::Command` + POSIX'te `setsid`/process group (base'in
  `own_process_groups` portu), Windows'ta **Job Object** (ağaç kill garantisi) — base'in
  parent-first termination sırası korunur: parent'a TERM → grace süresi (kendisi child'larını
  reap etsin) → snapshot survivor'lara TERM → KILL. systemd cgroup kill Linux'ta en son.
- **PTY:** Phase 1'de `portable-pty` değerlendirilir; Windows'ta ConPTY. **Açık karar** (Bölüm 14
  Q2): `portable-pty` (wezterm ekosistemi) bağımlılığı mı, yoksa platform-özel minimal pty modülü
  mü. PTY sorgu cevaplayıcı (ESC[5n/6n/18t/DEC) yalnızca POSIX path'inde port edilir; ConPTY
  gerçek console host olduğundan sorguları kendisi yanıtlar.
- **Env politikası:** base'in `local_env_policy` katmanı (launch profili sızıntısını engelleyen
  strip listesi, provider secret blocklist) `hermes-security`'ye taşınır; native backend config
  aldığı env'i politika sonrası uygular.
- **CWD isolation:** workspace dışı cwd reddi path allowlist motoruyla (Bölüm 9) yapılır;
  `/workspace` mount eşleme sözlüğü docker adapter'dadır.

### 5.4 Docker backend (Phase 2)

- **İstemci:** Docker Engine API'ye Rust crates (ör. `bollard`) ile; CLI sarmalama (base'in
  `find_docker` + `docker exec` yaklaşımı) yedek mod. Karar noktası Bölüm 14 Q4.
- **Egress (iron-proxy port):** `NetworkPolicy::EgressProxy` seçiliyken CA mount + proxy env
  override'ları ZORUNLU korunur; proxy env'in güvensiz geçiş denemesi (forward_env'de
  `HTTPS_PROXY` vb.) konfigürasyon yükleme anında reddedilir; `enforce` modunda yarım
  konfigürasyon sandbox'ı başlatmaz (fail-closed, base semantiği).
- **Orphan reaper:** etiket bazlı konteyner taraması, süreç başlangıcında tek seferlik + opsiyonel
  periyodik (base: `_maybe_reap_docker_orphans`, atexit-öncesi ölen süreçler).
- **CWD:** Windows sürücü yolları/`/Users/...` host cwd'leri konteyner cwd'sine çevrilmez;
  `translate_mounted_host_path` portu yol eşler; mount edilmemişse `cd` fallback.

### 5.5 SSH backend (Phase 2)

`russh` ile; komut başına channel, kalıcı kontrol master yok (Phase 2'de yok; gerekirse ControlMaster
modeli Phase 3). `file_sync` (mtime+size, silme algılama, transactional tar sync) `terminal-ssh`
içinde ortak modül olarak yaşar; remote-sandbox sürücüleri de kullanır. `coerce_ssh_remote_cwd`
davranışı (container launch dir'lerin `~`'ye çevrilmesi) port edilir.

### 5.6 Remote sandbox sürücüleri (Phase 2–3)

Modal (direct + managed gateway), Daytona, Vercel Sandbox — her biri REST/SDK karşılığıyla
`RemoteSandboxDriver` trait'ini uygular. `vercel_runtime` kısıtları (node24/node22/python3.13,
disk yalnız 51200) ve 402-benzeri özellik düşürme fallback'leri base'de olduğu gibi sürücü
özel kalır. Önemli fark: SDK backend'lerde `exec_prefix` yoktur → Desktop/browser-in-sandbox
özellikleri bu backend'lerde çalışmaz (base'in açık design gerçeği, dokümante edilir).

### 5.7 Background processes + supervision + output streaming

base-hermes `process_registry`'nin karşılığı `hermes-terminal-api` içinde çekirdek bileşendir:

```rust
/// Bounded output arabelleği: bellek patlamasına karşı sabit üst sınır + son N byte'ın
/// kuyruğu + canlı abonelik. `heartbeat` ve `watch_pattern` olayları registri'den çıkar.
pub struct OutputStream {
    /// Sabit üst sınır (ör. 512 KiB); taşınca BAŞTAN düşürülür, tail korunur.
    buffer: tokio::sync::Mutex<RingBuf>,
    subscribers: tokio::sync::broadcast::Sender<OutputChunk>,
    total_bytes: std::sync::atomic::AtomicU64,
}
impl OutputStream {
    pub async fn snapshot_tail(&self, limit: usize) -> bytes::Bytes;
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<OutputChunk>;
}

/// Süreç kaydı: sahiplik (owner task/session), çıkış bildirimi, watch eşleşmeleri,
/// handoff (child→parent). Registry oturum kapanışında "settle" eder (base semantiği).
pub struct ProcessRegistry { /* sessions: DashMap<SessionId, ProcessSession> */ }
```

Supervision kuralları (base'den korunur):
- Background process'i olan sandbox idle reaper tarafından **asla** suspend edilmez
  (`check_idle_sandbox_kept_while_working`).
- Kapanan env'in process'leri "settled" (kayıp) işaretlenir; poller sonsuz dönmez.
- Completion/watch/heartbeat olayları üreticinin `SandboxIdentity`'sini taşır; başka ajanın
  drain'i hiçbir şekilde onları tüketemez (private notification).
- Ownership handoff: `delegate_task` child'ının süreçleri parent'a devredilebilir.

### 5.8 Working directory isolation

Her backend çalışma dizinini kendi izolasyon kurallarıyla sınırlar: native → host path
allowlist (Bölüm 9); docker → mount sözleşmesi + `/workspace` sabiti; ssh → remote `~`
genişletme + container-launch-dir eşleme; hosted scope'ta → tüm yol işlemleri sandbox'a
gider, host'a `stat` bile yapılmaz (conformance `file_tools_never_touch_host`).

---

## 6. Sandbox backend'leri

### 6.1 Sınıflandırma ve trait

Sandbox ailesi, terminal/browser ailelerinden farklı bir soruya cevap verir: **"güvensiz kod,
nerede ve hangi politika altında çalışır?"** Terminal backend'leri (docker/modal/daytona/vercel)
aynı zamanda container sandbox'tır; `sandbox-container` bu backend'leri politika zarfıyla sarmalar.
`sandbox-wasm` ve `sandbox-remote` ise terminal backend'i olmayan, yalnızca kod çalıştıran
izolasyon ortamlarıdır (PLAN §18 plugin izolasyonunun çekirdeği).

```rust
#[async_trait::async_trait]
pub trait SandboxBackend: Lifecycle {
    /// Tek seferlik kod çalıştırma; girdi/çıktı akışı terminal `ExecResult` ile aynıdır
    /// (tool engine tek normalize katmanı görür).
    async fn exec(&self, ctx: &OpCtx, req: SandboxExec) -> Result<ExecResult, AdapterError>;
    /// Filesystem görünümünü bağla (Bölüm 6.2); yalnızca start'tan önce/izole dir'lerde geçerli.
    async fn prepare(&self, mounts: Vec<MountSpec>) -> Result<(), AdapterError>;
    fn limits(&self) -> ResourceLimits;
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(tag = "backend", rename_all = "snake_case")]
pub enum SandboxBackendConfig {
    Wasm(sandbox_wasm::WasmConfig),
    Container(terminal_docker::DockerConfig),   // politika zarfı terminal-docker'ı kullanır
    Remote(sandbox_remote::RemoteExecConfig),
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct ResourceLimits {
    pub cpus: f32,             // cgroup --cpus / wasmtime epoch-budget karşılığı
    pub memory_mb: u32,
    pub disk_mb: u32,
    pub wall_time: std::time::Duration,
    pub max_output_bytes: u64,
    pub network: NetworkPolicy,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct MountSpec {
    /// Sandbox içi görünüm; her zaman absolute.
    pub target: String,
    #[serde(flatten)]
    pub source: MountSource,   // Host(PathBuf) | SandboxPath(String) | Tmpfs { size_mb }
    pub read_only: bool,
}
```

### 6.2 Filesystem mounts ilkesi

Conformance setinden gelen ilke sabitlenir: **hosted/untrusted çalışmada host dosya sistemi hiçbir
metotla (stat dahil) dokunulmaz**; oversized tool sonuçları sandbox'a yazılır; medya sandbox'ta
okunur. `MountSpec::Host` yalnızca güvenilir workspace senaryosunda ve `hermes-security`
path-allowlist onayıyla verilir.

### 6.3 Quota uygulaması

| Aile/Backend | CPU | RAM | Disk | Time | Network |
| --- | --- | --- | --- | --- | --- |
| Docker | `--cpus` | `--memory` | `--storage-opt`/volume kota | per-exec timeout + sandbox lifetime | NetworkPolicy (none/proxy) |
| WASM (wasmtime) | epoch interruption + fuel | `Config::memory_limit` + pool allocator | preopened dir kapasite denetimi (host fs) | epoch deadline | WASI soketleri default YOK |
| Remote exec | sağlayıcı kotası | sağlayıcı kotası | sağlayıcı kotası | istek başına deadline | sağlayıcı politikası + egress proxy |

### 6.4 WASM backend (wasmtime, component model) — Phase 3

- **Component model (WASI Preview 2):** plugin'ler WIT arayüzleriyle derlenir; host-side
  `wasmtime::component::Linker` sadece beyaz listelenmiş arayüzleri bağlar (`hermes-plugin-api`
  WIT paketi). Yeni izin = yeni WIT fonksiyonu + manifest'te açık talep; default reddet.
- **wasmtime ayarları:** `Config::epoch_interruption(true)` + async epoch yield (zaman kotası),
  `memory_limit`, `Config::consume_fuel` (opsiyonel deterministik kota), pooling allocator
  (yüksek eşzamanlılık — §13 benchmark'ları için).
- **OS sandbox zorunluluğu:** WASM **tek başına güvenlik sınırı değildir** (PLAN §5'in açık
  uyarısı). WASM plugin'i çalıştıran host süreç, plugin'in kendisiyle eşit izolatede DEĞİLDİR:
  - Linux: ayrı süreç + cgroup v2 + seccomp profil (allowlist syscall), user namespace;
  - macOS: ayrı süreç + App Sandbox/Seatbelt profili;
  - Windows: ayrı süreç + Job Object + restricted token;
  - Varsayılan model: "wasmtime'ı sandbox'lanmış helper sürecin içinde çalıştır" (iki katman).
  Bu bileşen `hermes-security` ile ortak (Agent #*: OS sandbox yardımcıları) tasarlanır.
- **Network policy:** WASIPreview2'de `wasi:sockets` yalnızca manifest izniyle; egress gerektiren
  plugin'ler host-side proxy fonksiyonuna (NetworkPolicy denetimli) yönlendirilir.

### 6.5 Container ve Remote backend

Container: `sandbox-container` = `terminal-docker` üstünde politika zarfı (mount beyaz listesi,
NetworkPolicy zorlaması, lifetime yönetimi) — ikinci bir Docker istemcisi YAZILMAZ.
Remote: plan dışı bir sağlayıcı belirtilinceye kadar soyut kalır; `RemoteExecDriver` trait'i
S3-benzeri artifact + gRPC/HTTP exec şeması ima eder, Phase 3'te netleşir.

---

## 7. İşlem yaşam döngüsü ve cleanup

base-hermes'te üç ayrı mekanik vardı (terminal lifecycle, browser janitor, launcher reaper).
Rust'ta bunlar **tek OrphanSupervisor + aileye özel teardown** olarak birleştirilir:

```rust
/// Tüm ailelerde ortak: kimlikli lansman kaydı + çapraz-süreç reaping.
/// Kayıt: 0700 dizin, {kind, pid, start_time, argv-token, owner-home}.
/// Reap koşulu: pid canlı && start_time eşleşiyor && argv-token eşleşiyor
/// (PID recycling'e karşı base'in üçlü doğrulaması korunur).
pub struct ProcessRecord { pub kind: RecordKind, pub pid: u32, pub started_at: std::time::SystemTime,
    pub argv_token: String, pub owner_home: std::path::PathBuf }
pub struct OrphanSupervisor { records_dir: std::path::PathBuf }
impl OrphanSupervisor {
    pub fn record(&self, rec: ProcessRecord) -> std::io::Result<()>;
    pub fn clear(&self, rec: &ProcessRecord);
    /// Süreç başında bir kez: önceki çökmüş sahiplerin kayıtlarını doğrula ve reap et.
    pub async fn reap_stale(&self) -> Vec<ReapedProcess>;
}
```

Kurallar:

1. **Sahiplik:** her spawn/kaynak sahibi `OpCtx.identity` + task/oturum anahtarıyla kayda geçer;
   child'ın işleri teardown'da parent'a devredilmedikçe (handoff) child ile ölür.
2. **Oturum kapanışı:** terminal env'ler `shutdown(Graceful)` → settle (background süreçler
   "kayıp" işaretlenir) → browser oturumları `close_session`/Chromium stop; sıralı, idempotent,
   her adım hataya toleranslı (cleanup döngüsü başarısızlık sayacı 3'e kadar devam eder — base).
3. **Idle yönetimi:** sandbox suspend (`Lifecycle::suspend`) edilir, yok edilmez; suspansiyon
   owner scope'unda gerçekleştirilir.
4. **Atexit karşılığı:** `tokio::runtime::Runtime` shutdown hook + ayrıca OS sinyal handler'ları
   (SIGTERM/SIGINT/Ctrl+Close) → `shutdown_all(Immediate)`. Sürecin SIGKILL'le ölümü reaper'a
   kalır: sonraki başlangıçta `reap_stale()` (konteyner etiketleri + launcher kayıtları).
5. **Zombie önleme:** tüm child süreçler `tokio::process::Child` aracılığıyla izlenir;
   `kill_on_drop(false)` default — drop eden task `wait()` çağırmakla yükümlü; registry,
   watcher task'larını `CancellationToken`'la kapatır ve `wait`'i sonlandırır. Unix'te init'e
   kalan ve ilk `wait` yapmadan bırakılan süreç olmaması için registry, exit-wait'i garanti eden
   tek yerdir.
6. **Parent-first termination:** terminal-docker/native/ssh hepsi `stop_process(Graceful)`
   sırasını paylaşır (Bölüm 5.3); "çocukları önce öldür" asla yapılmaz (base'de SIGTRAP core
   dump lesson'ı).

---

## 8. Platform matrisi (Windows/macOS/Linux)

| Özellik | Windows | macOS | Linux |
| --- | --- | --- | --- |
| terminal-native foreground | ✅ (hide flags, suruçu yolları) | ✅ (TCC-protected cwd fallback) | ✅ |
| terminal-native PTY/background | ConPTY (sorgular console host'tan) | ptyprocess + query responder | ptyprocess + query responder |
| Process-group / tree kill | Job Object | setsid + TERM/KILL | setsid (+ systemd cgroup opsiyonel) |
| terminal-docker | Docker Desktop; bind-mount yolları çevrilir; snap N/A | ✅ | ✅ (snap_compat, rootless not) |
| terminal-ssh | ✅ (key managment OpenSSH uyumlu) | ✅ | ✅ |
| CDP local launcher | ✅ (loopback NO_PROXY zorunlu) | ✅ (sistem proxy bypass + SingletonSocket TMPDIR) | ✅ |
| browser-in-sandbox | Docker Desktop port forwarding ile sınırlı | ✅ | ✅ |
| WASM sandbox helper süreci | Job Object + restricted token | Seatbelt/App Sandbox | cgroup v2 + seccomp + userns |
| Egress proxy | ✅ | ✅ | ✅ |
| Lightpanda | Deneysel | ✅ | ✅ |

---

## 9. Güvenlik (§14 eşlemesi)

PLAN §14 tablosunun adapter katmanındaki karşılıkları:

| §14 Gereksinim | Browser'da | Terminal'de | Sandbox'ta |
| --- | --- | --- | --- |
| Egress restrictions | URL politikası: private-IP/SSRF guard, secret-URL taraması, domain allowlist; cloud oturumlarında sağlayıcı-level policy | `NetworkPolicy` (none/EgressProxy); iron-proxy portu: CA pinning + proxy-env override yasak listesi; forward_env beyaz listesi | WASM: sockets default kapalı; container: NetworkPolicy; remote: sağlayıcı + proxy |
| Filesystem path allowlists | Profil dir'leri backend kontrolünde; download hedefi allowlist | native: her execute öncesi cwd/pipe hedefi allowlist; docker: mount beyaz listesi; hosted scope: host'a sıfır erişim | MountSpec beyaz listesi; preopened dir'ler read-only default |
| Isolation (per-agent sandbox) | oturum başına browser; paylaşılan profilde insan-lease fence | `SandboxIdentity(tenant, agent)` + yabancı handle reddi | hosted scope deny-by-default tool politikası |
| Execution approval policies | riskli navigasyon/indirme `OpCtx.approval` ister | riskli komutlar approval gate üzerinden (§5 Tool Engine) | plugin manifest izinleri + onay |
| Resource limits | oturum inactivity timeout, sekme/oturum üst sınırı | `ResourceLimits` (container tablo) | Bölüm 6.3 tablosu |
| Secret redaction | URL/girdi taraması (secret-URL), çıktı redaksiyonu tool katmanında | env strip listesi, secret handoff protokolü (base portu) | WASM'a secret geçirme YASAK (yalnızca host-side çağrılar) |
| Process cleanup | launcher kayıt + reap, janitor | Bölüm 7 | sandbox lifetime + orphan reaper |
| Audit logs | her op `OpCtx.trace_id` ile audit event | aynı | aynı |
| Tenant isolation | cloud oturumları tenant başına | `SandboxIdentity` tenant alanı | scope tabanlı |

**OS-level isolation notu (§18):** WASM (wasmtime) bellek güvenliği sağlar ama host süreç
sınırı değildir; konfidentiality hedefi olan her untrusted iş için OS katmanı (job object /
cgroup+seccomp / seatbelt) **ayrıca** zorunludur. "WASM + OS sandbox" ifadesindeki `+` operasyonel
bir gerekliliktir, opsiyon değil.

---

## 10. base-hermes parity haritası

### 10.1 Terminal backend tablosu (backends.py → bizde)

| base-hermes backend | Bizdeki karşılık | Faz | Not |
| --- | --- | --- | --- |
| `local` (LocalEnvironment, varsayılan) | `terminal-native` | **Phase 1** | spawn-per-call + session snapshot + env politikası |
| `docker` (DockerEnvironment) | `terminal-docker` | Phase 2 | bollard/Engine API; egress proxy; orphan reaper; session-scoped |
| `ssh` (SSHEnvironment) | `terminal-ssh` | Phase 2 | russh + file_sync portu |
| `modal` (direct + managed gateway) | `terminal-remote-sandbox::modal` | Phase 3 | direct: MODAL_TOKEN; managed: gateway sürücüsü |
| `daytona` (DaytonaEnvironment) | `terminal-remote-sandbox::daytona` | Phase 3 | DAYTONA_API_KEY |
| `vercel_sandbox` | `terminal-remote-sandbox::vercel` | Phase 3 | runtime/image kısıtları korunur |
| plugin backend'leri (`agent.terminal_env_registry`) | `BackendRegistry::register` | Phase 2+ | hosted-scope conformance zorunlu (base'deki gibi) |
| managed_modal | `terminal-remote-sandbox::modal` managed mod | Phase 3 | gateway hazır değilse yönlendirme mesajı korunur |

### 10.2 Browser yetenek paritesi

| base-hermes | Bizde | Faz |
| --- | --- | --- |
| `browser_exec` (browser-harness CDP) | `hermes-tool-browser` + `BrowserBackend::eval_js`/`act` | Phase 2 |
| `browser_cdp` (`/browser connect`, dialog, vault CDP) | `browser-cdp-remote` + `handle_dialog` | Phase 2 (connect), Phase 3 (vault) |
| `browser.launcher` + kayıt/reap | `browser-cdp-local` + `OrphanSupervisor` | Phase 2 |
| Cloud provider'lar (Browserbase/BrowserUse/Firecrawl plugin) | `browser-cloud` sürücüleri | Phase 3 |
| Gerçek profil (rızalı) + login vault | `browser-cdp-local` real-profile modu | Phase 3 (default kapalı) |
| Lightpanda engine | `BrowserVariant::Lightpanda` | Phase 3 |
| Bot Desktop fence | gateway/desktop entegrasyonu ayrı tasarım | dış kapsam |
| Playwright uyumluluk katmanı | `browser-playwright-compat` | Phase 3 (açık soru Q3) |

---

## 11. Test stratejisi

### 11.1 Backend contract test suite

base-hermes'in `conformance.py`'ı doğrudan şablon alınır: **her backend aynı test setini geçer.**
`hermes-testing` crate'inde aile başına conformance suite'i vardır ve her adapter crate kendi
backend'ini suite'e parametreyle verir:

```rust
/// hermes-testing::terminal_conformance — TÜM TerminalBackend implementasyonları
/// bu seti geçmek zorundadır. Suite, factory'den TAZE backend örneği ister.
pub struct TerminalConformance { factory: BackendFactory<TerminalBackendConfig, dyn TerminalBackend> }
impl TerminalConformance {
    pub async fn test_execute_echo_and_exit_code(&mut self);
    pub async fn test_cwd_tracking(&mut self);                 // cd sonrası cwd marker
    pub async fn test_timeout_kills_tree(&mut self);           // parent-first termination
    pub async fn test_background_stream_tail_bounded(&mut self); // OutputStream üst sınır
    pub async fn test_foreign_handle_refused(&mut self);       // CrossAgentHandleRefused portu
    pub async fn test_background_invisible_cross_agent(&mut self);
    pub async fn test_idle_suspend_not_destroy(&mut self);
    pub async fn test_fetch_file_caps_bytes(&mut self);
    pub async fn test_shutdown_idempotent(&mut self);
}
// browser_conformance: navigate/eval/screenshot/extract/download/dialog_capabilities.
// sandbox_conformance: mount izolasyonu (host'a stat bile yok), quota enforcement,
//                      network-policy enforcement, oversized-result-to-sandbox.
```

### 11.2 Opt-in / ağır backend testleri

- **Docker testleri** `#[cfg_attr(not(feature = "docker-tests"), ignore)]` + CI'da ayrı job
  (Windows/macOS CI'da Docker Desktop olmadığından Linux runner'da çalışır).
- **SSH testleri** localhost sshd gerektirir; ayrı marker.
- **Cloud testleri** credential varlığını `check_requirements` ile sınar; sır yoksa **skip**
  (fail değil) — base'in fail-soft geleneği.
- **Chromium testleri** paketlenmiş Chromium fixture'ı (ilk testte indirilir, cache'lenir).

### 11.3 Kabul kriterleri

1. Her yerleşik backend, kendi ailesinin conformance setini %100 geçirir (opt-in olanlar hariç,
   onlar işaretli ve CI'da ayrı çalışır).
2. `hermes-core` ve tool crate'leri somut adapter'a derleme bağımlılığı içermez (boundary lint).
3. Config-driven seçim: config.yaml'dan backend değiştirmek kod değişikliği gerektirmez.
4. Orphan senaryosu testi: süreci SIGKILL'le öldür → yeni süreç `reap_stale()` ile kaynağı toplar
   (konteyner, Chromium, bg process triplet).
5. Hosted-scope izolasyon testleri (Bölüm 2.3 listedeki 10 kontrol) sandbox-container ve
   sandbox-wasm üzerinde geçirilir.
6. PTY sorgu cevaplayıcı sadece POSIX CI'da test edilir; Windows CI ConPTY üstünden smoke test.

---

## 12. Phase haritası

| Faz | Kapsam |
| --- | --- |
| **Phase 1** | `hermes-terminal-api` (trait, OutputBuffer, ProcessRegistry, OrphanSupervisor iskeleti), `terminal-native` (foreground + background + env politikası), filesystem tool'larının native backend'e bağlanması, conformance kit iskeleti |
| **Phase 2** | `browser-cdp-local` + `hermes-browser-api` + `browser_exec` tool'u, URL politikası; `terminal-docker` (egress proxy dahil), `terminal-ssh` (+file_sync); `BackendRegistry` dinamik kayıt; docker testleri CI job'ı |
| **Phase 2–3** | `browser-cdp-remote` (/browser connect), cloud oturum çözünürlük zinciri tamamlanması; `sandbox-container` (hosted scope + conformance tümü) |
| **Phase 3** | Cloud browser sürücüleri (Browserbase/BrowserUse/Firecrawl), remote sandbox sürücüleri (modal/daytona/vercel), gerçek-profil modu, Lightpanda, **`sandbox-wasm` (wasmtime + component model + OS helper süreci)**, `browser-playwright-compat` spike'ı |
| **Phase 4** | Benchmark entegrasyonu (browser+terminal karma yük — PLAN §13 senaryo 9), fault injection, security audit |

---

## 13. Windows/macOS/Linux uçlarında bilinen nüanslar (özet)

- **Windows:** sürücü harfli host yolları konteyner cwd'si olamaz; ConPTY gerçek console host
  (PTY sorgu cevaplayıcı devre dışı); Job Object ile süreç ağacı kill; Docker bind-mount yolları
  (`C:\...` → `/host_mnt/c` benzeri çeviri sürücü özel); CDP her zaman localhost TCP (named pipe
  değil) — loopback proxy bypass zorunlu.
- **macOS:** sistem proxy'si yerel CDP dial'ını yakalayabilir → NO_PROXY loopback enjeksiyonu;
  TMPDIR kısaltma (AF_UNIX path sınırı — Chrome SingletonSocket); TCC korumalı cwd fallback'ı;
  Seatbelt profilleri WASM helper süreci için.
- **Linux:** cgroup v2 + seccomp (WASM helper ve docker zaten izole); systemd-run scope teardown;
  rootless docker kullanıcı eşleme farkları (`docker_run_as_host_user` portu).

---

## 14. Açık sorular / riskler

| # | Soru / risk | Etki | Önerilen yol |
| --- | --- | --- | --- |
| Q1 | **CDP istemcisi: chromiumoxide mi ham CDP mi?** chromiumoxide bakım ritmi orta; ham CDP supervisor kontrolü verir ama iş artar | browser-api katmanının kalıcı şekli | Phase 2 spike: ham CDP PoC (Target/Runtime/Page + supervisor) 1 hafta; başarısızsa chromiumoxide. core'a CDP tip kopyası yazıldığından geçiş maliyeti düşük |
| Q2 | **PTY crate: portable-pty mi platform-özel modül mü?** portable-pty wezterm ekosistemi; Windows ConPTY desteği iyi ama sürüm ritmi risk | terminal-native Phase 1 | portable-pty başlangıç; ConPTY doğrudan API'ye geçiş kapısı açık tutulur |
| Q3 | **Playwright uyumluluk katmanının kapsamı:** Playwright kendi protokolünü CDP üstüne koyar; tam protokol shim'i büyük iş | browser-playwright-compat Phase 3 | Önce "Playwright benzeri typed op API" (bizim trait) hedefle; gerçek protokol uyumu yalnızca topluluk talebi kanıtlanırsa |
| Q4 | **Docker istemcisi: bollard mu CLI sarma mı?** API istemcisi hızlı/yaşam döngüsü kontrollü; CLI base'in kanıtlanmış yolu | terminal-docker Phase 2 | bollard primary, CLI fallback modu (find_docker portu) |
| Q5 | **Cloud sandbox SDK'larının Rust karşılığı yok** (modal/daytona/vercel) — REST API yüzeyini kendimiz takip ederiz | remote-sandbox sürücüleri Phase 3 | İnce REST istemcileri + sürüm pinleri; API sapmalarında sürücü-bazlı feature-flag |
| Q6 | **WASI sockets/component model olgunluğu**: sandbox-wasm network policy'si WIT arayüz mevcudiyetine bağlı | Phase 3 plugin izolasyonu | egress'i host-side proxy fonksiyonu üzerinden ver; doğrudan WASI socket grant etme |
| Q7 | **Windows orphan doğrulaması**: pid+start_time+argv-token üçlüsü için süreç introspeksiyonu (NtQueryInformationProcess karşılığı) | OrphanSupervisor doğruluğu | `windows` crate; test:ProcessExplorer eşdeğeri senaryo |
| Q8 | **ConPTY çıktı parçalama/VT farkları**: terminal testleri platformda farklı davranabilir | conformance testleri | platform marker'lı testler (base geleneği: host-specific davranış host'ta test) |
| Q9 | **Real-profile browser riski**: cookie/oturum çalma yüzeyi | Phase 3 modu | default kapalı + açık rıza + snapshot modu (base'deki gibi) |
| Q10 | **Zombie senkronizasyonu**: tokio `Child::wait` disiplinini lint/CI ile zorlamak | cleanup doğruluğu | registry dışında `tokio::process::Command::spawn` kullanımını yasaklayan custom clippy lint |
| Q11 | **Profil çapraz-süreç kilidi** (launcher_holders karşılığı): dosya kilidi Windows/Linux semantiği farkları | paylaşılan persistent profil | `fs2`/`fd-lock`; kilit sahipsiz kalma senaryosu conformance'a eklenir |
| Q12 | **managed modal/gateway sorumluluk ayrımı**: managed mod gateway servisine ait; adapter yalnızca sürücü | Phase 3 | gateway crate sahiplenir; sürücü only |

---

## 15. Karar özeti (bu belgenin sabitlediği 10 madde)

1. Üç aile tek desen: family trait + variant enum + serde-tagged config + registry factory.
2. `Lifecycle` (start/health/suspend/shutdown) ortak; suspend ≠ destroy semantiği base'den korunur.
3. Hata taksonomisi üçlü ayrım: Infra (retry'li) / Policy (retry'siz) / Unsupported.
4. CDP istemci kararı açık soru (Q1); core CDP tipleri bağımsız tanımlanır.
5. Terminal modeli spawn-per-call + session snapshot; PTY yalnız background modu.
6. Output streaming: bounded ring + tail + broadcast abonelik; registry olayları sahiplik taşır.
7. Sandbox ailesi = politika zarfı: container backend terminal-docker'ı yeniden kullanır,
   WASM (wasmtime + component model) OS helper süreci ile birlikte zorunlu katman.
8. OrphanSupervisor tek mekanik: kimlikli kayıt (0700) + pid/start/argv üçlü doğrulama + reap.
9. Conformance suite'i her backend için tek geçiş kapısı; docker/ssh/cloud opt-in marker'lı.
10. Parite: base'in 6 terminal backend'i ve browser oturum çözünürlük önceliği birebir korunur;
    WASM sandbox ve Playwright uyumluluk katmanı yeni yetenek olarak Phase 3'te eklenir.
