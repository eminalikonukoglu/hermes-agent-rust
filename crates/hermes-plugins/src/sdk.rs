//! # Plugin SDK — plugin yazarına yüksek-seviyeli yüzey (faz 5 L)
//!
//! Bu modül, WASM plugin yazan geliştiricinin **host içini bilmeden**
//! doğru plugin üretebilmesi için gereken sözleşme yardımcılarını
//! toplar: manifest kurucusu ([`ManifestBuilder`]), Tool ABI v0
//! sabitleri/paketleme yardımcıları ([`abi`]) ve `hermes plugin new`
//! komutunun kullandığı offline dosya şablonları ([`templates`]).
//!
//! Tasarım kararı: SDK **guest (misafir) tarafı sözleşme + dokümantasyon
//! odaklıdır**. Host tarafı ([`crate::wasm`] — wasmtime tabanlı
//! [`crate::wasm::WasmPluginHost`]) Phase 4 I'de teslim edildi; bu modül
//! o host'un dayattığı sözleşmeyi yazarın gözünden tek yerde toplar ve
//! **motor-bağımsızdır**: wasmi/wasmtime ayrımına hiçbir kod bağımlılığı
//! yoktur (yalnızca tel ABI'yi anlatır). Guest kodu `no_std`'de yaşar ve
//! `hermes-plugins`'i BAĞIMLILIK ALMAZ — bu crate host sürecinde
//! derlenir; şablonlar/yardımcılar kopyalanabilir referans
//! gerçekliktir.
//!
//! ## Hızlı yol haritası (yazar perspektifi)
//!
//! 1. `hermes plugin new <ad>` ([`crate::cli`]) ile iskelet üret —
//!    [`templates`] çıktıları: `Cargo.toml`, `hermes-plugin.toml`,
//!    `src/lib.rs` (ABI v0 iskeleti), `build-wasm.ps1`, `README.md`.
//! 2. Manifest'i [`ManifestBuilder`] ile kur/uyumla (şablon dosyasını
//!    elle de düzenleyebilirsin; [`ManifestBuilder::to_toml`] kanonik
//!    biçimi verir).
//! 3. Tool mantığını `call_tool`'da yaz: argümanları **kendin
//!    doğrula**, hata durumunda **hata zarfı** döndür (aşağıda).
//! 4. `wasm32-unknown-unknown` hedefine derle:
//!    `rustup target add wasm32-unknown-unknown` + `cargo build
//!    --release --target wasm32-unknown-unknown` (CI talimatı notu:
//!    bu adım ağ erişimi gerektirebilir; hermes testleri offline kalır).
//! 5. `hermes plugin install <yol>/hermes-plugin.toml` ile kur; yükleme
//!    host'ta ABI doğrulaması (export/import denetimi) yapılır.
//!
//! ## Tool ABI v0 — guest'in uygulaması gereken export'lar
//!
//! (Kaynak sözleşme: [`crate::wasm`] modül doc'u; burada yazar
//! perspektifinden özetlenir.)
//!
//! | Export | İmza | Anlam |
//! | ------ | ---- | ----- |
//! | `memory` | lineer bellek | aktarım alanı (rustc otomatik export eder) |
//! | `alloc(len)` | `[i32]->[i32]` | host→misafir tampon ayırma; sığamazsa `-1` |
//! | `tools()` | `[]->[i64]` | tool listesi JSON'u, `pack(ptr, len)` paketli |
//! | `call_tool(ptr, len)` | `[i32,i32]->[i64]` | tek tool çağrısı; istek host'tan yazılır |
//!
//! - İstek gövdesi: `{"name":"<tool>","args":{…}}` — host `serde_json`
//!   BTreeMap sıralamasıyla yazar (alfabetik: `args` ÜSTTE GELİR), ama
//!   tarama anahtar sırasına BAĞIMLI olmamalıdır (örnek şablonlar
//!   sıra-bağımsız tarar).
//! - Yanıt zarfı PLAN §12 uzak protokolüyle aynıdır:
//!   `{"ok":true,"value":…}` ya da `{"ok":false,"error":"…"}`.
//!   `i64` dönüş `pack(ptr, len)` biçimindedir: `(ptr: u32 << 32) | len: u32`.
//!   `pack(0, 0)` = "yanıt yazılamadı" (host `Protocol` hatası üretir).
//!
//! ## İzin modeli — deny-by-default (ADR 0004 katman 1)
//!
//! Manifest `[permissions]` alanları host'un **import linker** yüzeyini
//! kapı numarası gibi kullanır (bkz. [`crate::wasm`] doc tablosu):
//!
//! | Import (modül, ad) | Şart | Yazar için anlam |
//! | ------------------ | ---- | ---------------- |
//! | `hermes:plugin.log(p, l)` | her zaman bağlı | güvenli kanal: çıktı host'a gider, ambient yetki TAŞIMAZ |
//! | `hermes:net.request(...)` | `permissions.network = true` | izin yoksa modül YÜKLENMEZ (`MissingImport`) |
//! | `hermes:fs.access(...)` | `permissions.filesystem = true` | izin yoksa modül YÜKLENMEZ (`MissingImport`) |
//!
//! Üç katmanlı deny-by-default zinciri (yazarın aklında tutması
//! gerekenler):
//!
//! 1. **Bağlama (link) zamanı:** izin beyan etmediğin import'u beyan
//!    eden modül hiç instantiate edilmez — fail-closed.
//! 2. **Çağrı zamanı politika:** izin beyan etsen bile gömücünün
//!    [`hermes_security::PolicyEngine`] kararı (egress/allowlist) geçerli
//!    tir; `RequireApproval` senkron köprüde REDDedilir.
//! 3. **Köprü ([`crate::wasm::HostBridge`]):** gerçek dünya etkisi
//!    köprüye gider; varsayılan köprü **her şeyi reddeder**. Yani
//!    "manifest izni" tek başına hiçbir dış etkiyi açmaz.
//!
//! Örnekler (`examples/` dizini): `echo` (minimal — import yok),
//! `greeter` (izinli yüzeye giriş — `hermes:plugin.log`), `text-utils`
//! (tam özellik — argüman doğrulama + hata sözleşmesi).
//!
//! ## Fuel/token muhasebesi (yazar perspektifi)
//!
//! - Yakıt mefhumu WASM'e özgüdür: misafir her instruction'da fuel
//!   harcar; bütçe ([`crate::wasm::WasmLimits::fuel`], varsayılan
//!   100M) bitince çağrı `FuelExhausted` ile biter — misafirin
//!   "yarım kalan işi kurtarma" şansı yoktur, o yüzden ağır işleri
//!   tool'lar arasında bölmek yazarın sorumluluğudur.
//! - Yanıt bütçesi ([`crate::wasm::WasmLimits::max_result_bytes`])
//!   aşılırsa `OutputTooLarge` — büyük metinleri parçalara böl.
//! - Muhasebe host tarafında ayrı operasyonel kanaldan yapılır
//!   ([`crate::plugin::PluginMetricEvent::Fuel`]/`Call`; çağrı
//!   sırası: `Fuel` daima `Call`'dan önce, hata yolunda dahi yayımlanır).
//!   Model-görür yanıt gövdesine fuel metadata'sı KONMAZ — zarfı bozma.
//!
//! ## Kurulum akışı (yazar perspektifi)
//!
//! `hermes plugin install <yol>/hermes-plugin.toml` → doğrulama →
//! `<registry>/<ad>.toml` yazımı → taramayla doğrulama
//! ([`crate::registry::Installer`]). Geçersiz manifest **diske
//! yazılmaz**; network/filesystem beyanı operasyonel uyarı üretir
//! (ret değildir). WASM ikilisinin kendisi bu akışla taşınmaz
//! (manifest şemasında artifact alanı yok — Phase 5 kapsamı;
//! ikili dağıtımı gömücünün sorumluluğudur).

use crate::manifest::PluginManifest;
use crate::manifest_error::ManifestError;

// ─────────────────────────────────────────────────────────────────────────────
// Tool ABI v0 sabitleri ve paketleme yardımcıları
// ─────────────────────────────────────────────────────────────────────────────

/// Tool ABI v0 sabitleri, `pack`/`unpack` paketleme ve tel zarf
/// yardımcıları.
///
/// Bu modül **host tarafında** çalışan kanonik referanstır: guest
/// şablonları ([`crate::sdk::templates`]) ve örnek plugin'ler aynı
/// biçimi el yazımıyla üretir (guest `no_std`'dir, serde yoktur).
/// Sabitler wasmi/wasmtime bağımsızdır — tel ABI'yı tarif eder.
pub mod abi {
    use serde::{Deserialize, Serialize};

    /// Misafirin uygulaması gereken export: host→misafir tampon ayırma.
    pub const EXPORT_ALLOC: &str = "alloc";
    /// Misafirin uygulaması gereken export: tool listesi JSON'u.
    pub const EXPORT_TOOLS: &str = "tools";
    /// Misafirin uygulaması gereken export: tek tool çağrısı.
    pub const EXPORT_CALL_TOOL: &str = "call_tool";

    /// Güvenli log import'unun modül adı (her zaman bağlı — yetki gerekmez).
    pub const IMPORT_MODULE_LOG: &str = "hermes:plugin";
    /// Güvenli log import'unun işlev adı.
    pub const IMPORT_FUNC_LOG: &str = "log";
    /// Ağ import'unun modül adı (`permissions.network` şartı).
    pub const IMPORT_MODULE_NET: &str = "hermes:net";
    /// Ağ import'unun işlev adı.
    pub const IMPORT_FUNC_REQUEST: &str = "request";
    /// Dosya sistemi import'unun modül adı (`permissions.filesystem` şartı).
    pub const IMPORT_MODULE_FS: &str = "hermes:fs";
    /// Dosya sistemi import'unun işlev adı.
    pub const IMPORT_FUNC_ACCESS: &str = "access";

    /// ABI paketleme: `(ptr: u32 << 32) | len: u32` → `i64`.
    ///
    /// Guest'in `tools()`/`call_tool()` export'ları tek `i64` döner;
    /// işaretçi üst 32, uzunluk alt 32 bitte taşınır (wasm32'de `usize`
    /// 32 bittir — kayıp yoktur).
    #[must_use]
    pub fn pack(ptr: u32, len: u32) -> i64 {
        (((u64::from(ptr)) << 32) | u64::from(len)) as i64
    }

    /// [`pack`]ın tersi: `(ptr, len)` yarımlarını açar.
    #[must_use]
    pub fn unpack(packed: i64) -> (u32, u32) {
        let bits = packed as u64; // u64-reinterpret: negatif i64 üretilemez
        ((bits >> 32) as u32, bits as u32)
    }

    /// Guest'in `tools()` JSON girdisinin host-tarafı biçimi
    /// ([`crate::wasm`] `GuestTool` ile aynı alanlar: `name` zorunlu,
    /// `description`/`parameters` varsayılanlı).
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct ToolEntry {
        /// Tool adı (`[A-Za-z0-9_-]{1,64}` — host [`crate::manifest::valid_name`] ile reddeder).
        pub name: String,
        /// Model/insan-okur açıklama (boş olabilir).
        #[serde(default)]
        pub description: String,
        /// JSON Schema (2020-12) parametre nesnesi (`{}` = parametresiz).
        #[serde(default = "empty_parameters")]
        pub parameters: serde_json::Value,
    }

    fn empty_parameters() -> serde_json::Value {
        serde_json::json!({})
    }

    impl ToolEntry {
        /// Parametresiz tool girdisi (parameters = `{}`).
        #[must_use]
        pub fn without_params(name: impl Into<String>, description: impl Into<String>) -> Self {
            Self {
                name: name.into(),
                description: description.into(),
                parameters: serde_json::json!({}),
            }
        }
    }

    /// `tools()` export'unun döndürmesi beklenen JSON'u (host-tarafı
    /// kanonik üretim; guest şablonları aynı biçimi el yazımıyla verir).
    ///
    /// # Errors
    /// Serileştirme arızaları (bu şema için pratikte oluşmaz).
    pub fn tools_json(entries: &[ToolEntry]) -> Result<String, serde_json::Error> {
        serde_json::to_string(entries)
    }

    /// Host'un `call_tool` isteği için ürettiği kanonik zarf
    /// (`{"args":…,"name":"…"}` — serde_json BTreeMap sıralaması;
    /// guest taraması anahtar sırasına BAĞIMLI OLMAMALIDIR).
    ///
    /// # Errors
    /// Serileştirme arızaları.
    pub fn request_envelope(
        name: &str,
        args: &serde_json::Value,
    ) -> Result<String, serde_json::Error> {
        serde_json::to_string(&serde_json::json!({ "name": name, "args": args }))
    }

    /// Başarı zarfı (PLAN §12 uzak protokolü): `{"ok":true,"value":…}`.
    ///
    /// Anahtar sırası **belirleyicidir**: misafir şablonları
    /// ([`crate::sdk::templates`]) ve örnek plugin'ler `ok`'u ÖNCE yazar;
    /// host aynı sırayı sabitler. (serde_json `Map` anahtarları alfabetik
    /// sıraladığından `json!` KULLANILMAZ — `{"error":…,"ok":…}` üretirdi.)
    /// `value` serde_json ile serileştirilir (kaçışlar güvenli).
    ///
    /// # Errors
    /// Serileştirme arızaları.
    pub fn ok_envelope(value: &serde_json::Value) -> Result<String, serde_json::Error> {
        Ok(format!(
            "{{\"ok\":true,\"value\":{}}}",
            serde_json::to_string(value)?
        ))
    }

    /// Hata zarfı: `{"ok":false,"error":"…"}`. Host bunu
    /// [`hermes_core::ToolOutput::Err`] gövdesine çevirir - yani hata
    /// metni modele GİDER; model-dostu, eyleme dönük mesajlar yazın.
    ///
    /// Anahtar sırası [`ok_envelope`] ile aynı gerekçeyle sabittir;
    /// `reason` serde_json string kaçışıyla gömülür (tırnak/ters-bölü
    /// güvenli — zarf bozulamaz).
    ///
    /// # Errors
    /// Serileştirme arızaları.
    pub fn error_envelope(reason: &str) -> Result<String, serde_json::Error> {
        let escaped = serde_json::to_string(reason)?;
        Ok(format!("{{\"ok\":false,\"error\":{escaped}}}"))
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// ManifestBuilder — manifest yardımcısı
// ─────────────────────────────────────────────────────────────────────────────

/// [`PluginManifest`] kurucusu: doğrulama erken ve adım adım yapılır.
///
/// # Örnek
///
/// ```
/// use hermes_plugins::sdk::ManifestBuilder;
///
/// let manifest = ManifestBuilder::new("github-tools", "1.0.0")
///     .unwrap()
///     .description("GitHub integration")
///     .network(true)
///     .tool("search_repositories")
///     .unwrap()
///     .tool("read_issue")
///     .unwrap()
///     .build()
///     .unwrap();
/// assert_eq!(manifest.plugin.name, "github-tools");
/// assert!(manifest.permissions.network);
/// assert!(manifest.enables_tool("read_issue"));
/// ```
///
/// Aynı ada ikinci `tool()` çağrısı [`ManifestError::DuplicateTool`]
/// üretmez — adım `Err` döner (erkel ret); `build()` son bir
/// [`PluginManifest::validate`] turu da yapar (savunma içi).
#[derive(Debug, Clone)]
pub struct ManifestBuilder {
    name: String,
    version: String,
    description: String,
    network: bool,
    filesystem: bool,
    tools: Vec<String>,
}

impl ManifestBuilder {
    /// Ad + sürüm doğrulamasıyla kurar.
    ///
    /// # Errors
    /// [`ManifestError::InvalidName`] / [`ManifestError::InvalidVersion`].
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Result<Self, ManifestError> {
        let name = name.into();
        let version = version.into();
        let probe = PluginManifest {
            plugin: crate::manifest::PluginMeta {
                name: name.clone(),
                version: version.clone(),
                api_version: crate::manifest::SUPPORTED_API_MAJOR.to_owned(),
                description: String::new(),
            },
            permissions: crate::manifest::PluginPermissions::default(),
            tools: crate::manifest::PluginTools::default(),
        };
        // Ad + sürüm doğrulaması: api_version sabit "1" olduğundan yalnız
        // bu iki alan denetlenir (probe.validate tam tur yapar).
        probe.validate()?;
        Ok(Self {
            name,
            version,
            description: String::new(),
            network: false,
            filesystem: false,
            tools: Vec::new(),
        })
    }

    /// İnsan-okur açıklama (liste/info çıktısında görünür).
    #[must_use]
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    /// Ağ izni beyanı (`[permissions].network`). Varsayılan: `false`
    /// (deny-by-default).
    #[must_use]
    pub const fn network(mut self, network: bool) -> Self {
        self.network = network;
        self
    }

    /// Dosya sistemi izni beyanı (`[permissions].filesystem`).
    /// Varsayılan: `false`.
    #[must_use]
    pub const fn filesystem(mut self, filesystem: bool) -> Self {
        self.filesystem = filesystem;
        self
    }

    /// Tool bildirir (`[tools].enabled`).
    ///
    /// # Errors
    /// [`ManifestError::InvalidToolName`] (biçim dışı ad) veya
    /// [`ManifestError::DuplicateTool`] (aynı ad ikinci kez).
    pub fn tool(mut self, name: impl Into<String>) -> Result<Self, ManifestError> {
        let name = name.into();
        if !crate::manifest::valid_name(&name) {
            return Err(ManifestError::InvalidToolName { name });
        }
        if self.tools.iter().any(|existing| existing == &name) {
            return Err(ManifestError::DuplicateTool { name });
        }
        self.tools.push(name);
        Ok(self)
    }

    /// Şu ana kadarki seçimlerden manifest kurar ve tam doğrular.
    ///
    /// # Errors
    /// Son doğrulama turunun herhangi bir [`ManifestError`] varyantı.
    pub fn build(&self) -> Result<PluginManifest, ManifestError> {
        let manifest = PluginManifest {
            plugin: crate::manifest::PluginMeta {
                name: self.name.clone(),
                version: self.version.clone(),
                api_version: crate::manifest::SUPPORTED_API_MAJOR.to_owned(),
                description: self.description.clone(),
            },
            permissions: crate::manifest::PluginPermissions {
                network: self.network,
                filesystem: self.filesystem,
            },
            tools: crate::manifest::PluginTools {
                enabled: self.tools.clone(),
            },
        };
        manifest.validate()?;
        Ok(manifest)
    }

    /// Kurulan manifesti kanonik TOML metnine çevirir (`install`
    /// akışının yazdığı biçim; doğrulama önce yapılır).
    ///
    /// # Errors
    /// [`build`](Self::build) hataları + serileştirme arızası.
    pub fn to_toml(&self) -> Result<String, ManifestError> {
        self.build()?.to_toml_string()
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Şablonlar — `hermes plugin new` dosya üretimi (offline; .wasm DERLEMEZ)
// ─────────────────────────────────────────────────────────────────────────────

/// `hermes plugin new` komutunun ürettiği dosya şablonları.
///
/// Tek kaynak: [`PluginTemplate`] alanlarını dosya metinlerine çevirir
/// (`Cargo.toml`, `hermes-plugin.toml`, `src/lib.rs` ABI v0 iskeleti,
/// `build-wasm.ps1`, `README.md`). Şablon üretimi **offline**dır: ağ
/// erişimi yoktur ve `.wasm` derlemesi yapmaz — derleme talimatını
/// yazar. Üretilen `src/lib.rs`, `examples/echo` ile aynı sınanmış
/// tarama/zarf çekirdeğini taşır (tek tool; yazar işleme noktasını
/// düzenler).
///
/// Yer tutucu disiplini: şablonlar `@@TOKEN@@` taşır; üretimden sonra
/// kalan hiçbir `@@` token'ı kalmamalıdır (test edillidir).
pub mod templates {
    /// Üretilecek plugin projesinin tanımı.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct PluginTemplate {
        /// Plugin/crate adı (`[A-Za-z0-9_-]{1,64}` — arayan doğrulur).
        pub name: String,
        /// Sürüm (semver; varsayılan `0.1.0`).
        pub version: String,
        /// İnsan-okur açıklama (manifest + README'ye gömülür).
        pub description: String,
        /// `[permissions].network` beyanı.
        pub network: bool,
        /// `[permissions].filesystem` beyanı.
        pub filesystem: bool,
        /// İskeletin uyguladığı tek tool'un adı (varsayılan: plugin adı).
        pub tool: String,
    }

    impl PluginTemplate {
        /// Varsayılan alanlarla kurar (tool adı = plugin adı).
        #[must_use]
        pub fn new(name: impl Into<String>) -> Self {
            let name = name.into();
            Self {
                tool: name.clone(),
                name,
                version: "0.1.0".to_owned(),
                description: String::new(),
                network: false,
                filesystem: false,
            }
        }

        /// Cargo crate adı: rakamla başlayan plugin adları cargo'nun
        /// "paket adı rakamla başlamaz" kuralına takılır; ön ek konur.
        #[must_use]
        pub fn crate_name(&self) -> String {
            if self
                .name
                .as_bytes()
                .first()
                .is_some_and(|b| b.is_ascii_digit())
            {
                format!("plugin-{}", self.name)
            } else {
                self.name.clone()
            }
        }

        /// `Cargo.toml` metni (bağımsız proje: boş `[workspace]`).
        #[must_use]
        pub fn cargo_toml(&self) -> String {
            let crate_name = self.crate_name();
            let description = escape_toml_basic(&self.description);
            format!(
                "[package]\n\
                 name = \"{crate_name}\"\n\
                 version = \"{}\"\n\
                 edition = \"2021\"\n\
                 license = \"MIT OR Apache-2.0\"\n\
                 description = \"{description}\"\n\
                 publish = false\n\
                 \n\
                 # Bağımsızlık: bu proje HERHANGİ bir üst workspace'in DIŞINDA\n\
                 # derlenir (boş [workspace] tablosu üst workspace'lere\n\
                 # bağlanmayı engeller). `hermes plugin new` ile üretildi.\n\
                 [workspace]\n\
                 \n\
                 [lib]\n\
                 # cdylib: wasm32 hedefinde {crate_name}.wasm üretir;\n\
                 # rlib: aynı kaynak native hedefte unit test edilebilir.\n\
                 crate-type = [\"cdylib\", \"rlib\"]\n\
                 \n\
                 # Küçük ikili hedefi: artifact commit'i mümkün kalsın.\n\
                 # no_std misafirin #[panic_handler]'ı trap üretir (host'ta\n\
                 # WasmError::Trap); ek profil stratejisi gerekmez.\n\
                 [profile.release]\n\
                 opt-level = \"s\"\n\
                 lto = true\n\
                 codegen-units = 1\n\
                 strip = true\n",
                self.version
            )
        }

        /// `hermes-plugin.toml` metni (manifest; [`crate::manifest`] şeması).
        #[must_use]
        pub fn manifest_toml(&self) -> String {
            format!(
                "[plugin]\n\
                 name = \"{}\"\n\
                 version = \"{}\"\n\
                 api_version = \"1\"\n\
                 description = \"{}\"\n\
                 \n\
                 # İzinler deny-by-default'tur: beyan edilmeyen yetkinin\n\
                 # host import'u BAĞLANMAZ (modül yüklenmez).\n\
                 [permissions]\n\
                 network = {}\n\
                 filesystem = {}\n\
                 \n\
                 [tools]\n\
                 enabled = [\"{}\"]\n",
                self.name,
                self.version,
                escape_toml_basic(&self.description),
                self.network,
                self.filesystem,
                self.tool
            )
        }

        /// `src/lib.rs` metni — Tool ABI v0 tek-tool iskeleti
        /// (`echo` örnek kalıbıyla aynı sınanmış çekirdek).
        #[must_use]
        pub fn guest_lib_rs(&self) -> String {
            GUEST_LIB_RS_TEMPLATE
                .replace("@@TOOL_NAME@@", &self.tool)
                .replace("@@CRATE_NAME@@", &self.crate_name())
        }

        /// `build-wasm.ps1` metni — wasm32 derleme + artifact kopya betiği.
        #[must_use]
        pub fn build_wasm_ps1(&self) -> String {
            let artifact = self.crate_name().replace('-', "_");
            let name = &self.name;
            format!(
                "# {name} plugin'ini wasm32-unknown-unknown hedefine derler ve\n\
                 # artifact/{name}.wasm olarak kopyalar (host uyum testinin\n\
                 # yüklediği ikili). Ağ gerektiren tek adım: rustup target add.\n\
                 #\n\
                 # Kullanım:  powershell -File build-wasm.ps1\n\
                 # Ortam: betik, bulduğu repo kökündeki .cargo-home'u (yoksa\n\
                 #        mevcut CARGO_HOME'u) kullanır; GNU toolchain PATH'i\n\
                 #        HERMES ortam değişkenleriyle kurulur.\n\
                 \n\
                 $ErrorActionPreference = \"Stop\"\n\
                 $here = Split-Path -Parent $MyInvocation.MyCommand.Path\n\
                 \n\
                 # .cargo-home taşıyıcısını yukarı doğru ara (HERMES repo kökü).\n\
                 $root = $here\n\
                 while ($root -and -not (Test-Path (Join-Path $root \".cargo-home\"))) {{\n\
                     $parent = Split-Path -Parent $root\n\
                     if ($parent -eq $root) {{ $root = $null; break }}\n\
                     $root = $parent\n\
                 }}\n\
                 if ($root) {{\n\
                     $env:CARGO_HOME = Join-Path $root \".cargo-home\"\n\
                 }} else {{\n\
                     Write-Warning \"Repo kökündeki .cargo-home bulunamadı; mevcut CARGO_HOME kullanılacak.\"\n\
                 }}\n\
                 $env:RUSTUP_TOOLCHAIN = \"stable-x86_64-pc-windows-gnu\"\n\
                 $env:PATH = \"$env:LOCALAPPDATA\\hermes-rust-toolchain\\mingw64\\bin;$env:USERPROFILE\\.rustup\\toolchains\\stable-x86_64-pc-windows-gnu\\lib\\rustlib\\x86_64-pc-windows-gnu\\bin\\self-contained;$env:PATH\"\n\
                 \n\
                 Set-Location $here\n\
                 Write-Host \"== wasm32 hedefi denetleniyor ==\"\n\
                 rustup target add wasm32-unknown-unknown\n\
                 if ($LASTEXITCODE -ne 0) {{ throw \"rustup target add başarısız (exit $LASTEXITCODE)\" }}\n\
                 \n\
                 Write-Host \"== plugin derleniyor (release, wasm32-unknown-unknown) ==\"\n\
                 cargo build --release --target wasm32-unknown-unknown\n\
                 if ($LASTEXITCODE -ne 0) {{ throw \"cargo build başarısız (exit $LASTEXITCODE)\" }}\n\
                 \n\
                 $src = Join-Path $here \"target\\wasm32-unknown-unknown\\release\\{artifact}.wasm\"\n\
                 if (-not (Test-Path $src)) {{ throw \"wasm çıktısı bulunamadı: $src\" }}\n\
                 \n\
                 $dstDir = Join-Path $here \"artifact\"\n\
                 New-Item -ItemType Directory -Force -Path $dstDir | Out-Null\n\
                 $dst = Join-Path $dstDir \"{name}.wasm\"\n\
                 Copy-Item $src $dst -Force\n\
                 \n\
                 \"OK: {{0}} ({{1}} bayt)\" -f $dst, (Get-Item $dst).Length\n"
            )
        }

        /// `README.md` metni — kurulum/derleme/dağıtım talimatı.
        #[must_use]
        pub fn readme(&self) -> String {
            let crate_name = self.crate_name();
            let name = &self.name;
            let description = if self.description.is_empty() {
                format!("{} — HERMES Tool ABI v0 plugin iskeleti", self.name)
            } else {
                self.description.clone()
            };
            let permissions_note = if self.network || self.filesystem {
                "Bu şablon **yetki beyan ediyor** (yukarıdaki `[permissions]`):\n\
                 beyan, yüklemenin uyarı üretmesine yetER AMA çalışma zamanında\n\
                 tek başına hiçbir dış etkiyi AÇMAZ — gömücünün politika motoru\n\
                 (egress/allowlist) ve HostBridge'i karar verir (deny-by-default).\n"
            } else {
                "Bu şablon yetki BEYAN ETMİYOR (`[permissions]` tümü `false`).\n\
                 `hermes:plugin.log` import'u yetki gerektirmez (ambient yetki\n\
                 taşımaz); ağ/dosya import'ları için beyan + politika gerekir\n\
                 (bkz. docs/17-plugin-sdk.md).\n"
            };
            format!(
                "# {name} — HERMES WASM plugin projesi\n\
                 \n\
                 {description}\n\
                 \n\
                 `hermes plugin new` ile üretildi. Tool ABI v0 sözleşmesi:\n\
                 `alloc`/`tools`/`call_tool` export'ları, `{{\"name\":…,\"args\":…}}`\n\
                 istek zarfı, `{{\"ok\":…,\"value\":…}}`/`{{\"ok\":false,\"error\":…}}` yanıt\n\
                 zarfı. Tam walkthrough: docs/17-plugin-sdk.md.\n\
                 \n\
                 ## Tool mantığını nereye yazacaksın?\n\
                 \n\
                 `src/lib.rs` içindeki `call_tool` — `args` işleme noktası\n\
                 (TOOL işaretiyle bul). Argümanları KENDİN doğrula; hata\n\
                 durumunda hata zarfı (`{{\"ok\":false,\"error\":\"…\"}}`) döndür.\n\
                 \n\
                 ## Derleme\n\
                 \n\
                 ```powershell\n\
                 powershell -File build-wasm.ps1\n\
                 # ya da elle:\n\
                 rustup target add wasm32-unknown-unknown\n\
                 cargo build --release --target wasm32-unknown-unknown\n\
                 # çıktı: target/wasm32-unknown-unknown/release/{crate_name}.wasm\n\
                 ```\n\
                 \n\
                 Not: `.wasm` bu şablonla ÜRETİLMEZ — `new` komutu yalnız\n\
                 dosya iskeleti yazar ve bu talimatı bırakır.\n\
                 \n\
                 ## Kurulum\n\
                 \n\
                 ```powershell\n\
                 hermes plugin install .\\hermes-plugin.toml\n\
                 hermes plugin list\n\
                 ```\n\
                 \n\
                 {permissions_note}\n\
                 ## Testler\n\
                 \n\
                 ```powershell\n\
                 cargo test   # native: tarama/zarf unit testleri\n\
                 ```\n"
            )
        }
    }

    /// TOML basic string kaçışı: `\` ve `"` öncele; C0 kontrol
    /// karakterleri TOML kaçış dizilerine çevrilir (ham satır sonu/SPACE
    /// dışı kontrol basic string'de yasaktır).
    fn escape_toml_basic(text: &str) -> String {
        let mut out = String::with_capacity(text.len() + 8);
        for ch in text.chars() {
            match ch {
                '\\' => out.push_str("\\\\"),
                '"' => out.push_str("\\\""),
                '\u{8}' => out.push_str("\\b"),
                '\t' => out.push_str("\\t"),
                '\n' => out.push_str("\\n"),
                '\u{C}' => out.push_str("\\f"),
                '\r' => out.push_str("\\r"),
                c if (c as u32) < 0x20 => {
                    out.push_str(&format!("\\u{:04X}", c as u32));
                }
                c => out.push(c),
            }
        }
        out
    }

    /// Üretilen `src/lib.rs` şablonu. Yer tutucular: `@@TOOL_NAME@@`,
    /// `@@CRATE_NAME@@` (ikisi de doğrulanmış `[A-Za-z0-9_-]` adları —
    /// kod güvenli gömme şartını sağlar).
    const GUEST_LIB_RS_TEMPLATE: &str = r##"//! # @@TOOL_NAME@@ — HERMES Tool ABI v0 plugin iskeleti
//! (`hermes plugin new` ile üretildi; crate: @@CRATE_NAME@@)
//!
//! Tool mantığını `call_tool` içindeki `TOOL işleme noktası`nda düzenle.
//! ABI v0 sözleşmesi: export'lar `alloc`/`tools`/`call_tool`; istek
//! `{"name":…,"args":…}` (anahtar sırası BAĞIMSIZ taranır), yanıt
//! `{"ok":true,"value":…}` / `{"ok":false,"error":"…"}`.
//! Tam walkthrough: docs/17-plugin-sdk.md.

#![cfg_attr(all(target_arch = "wasm32", not(test)), no_std)]

/// Tek tool'un adı (manifest `tools.enabled` girdisiyle aynı olmalı).
const TOOL: &[u8] = b"@@TOOL_NAME@@";

/// Tool listesi JSON'u (`tools()` export'unun gövdesi).
static TOOLS_JSON: &[u8] = br#"[{"name":"@@TOOL_NAME@@","description":"Echoes args back through the {tool,args} envelope (starter skeleton)","parameters":{"type":"object"}}]"#;

/// Yanıt tamponu kapasitesi (bayt). Sığmazsa hata zarfı üretilir.
const RESPONSE_CAP: usize = 2048;

/// Bayt dizisi yazıcı: sığmayan yazıda `None` (sessiz kırpma yok).
struct Writer<'a> {
    out: &'a mut [u8],
    pos: usize,
}

impl<'a> Writer<'a> {
    fn new(out: &'a mut [u8]) -> Self {
        Self { out, pos: 0 }
    }

    fn push(&mut self, bytes: &[u8]) -> Option<()> {
        let end = self.pos.checked_add(bytes.len())?;
        if end > self.out.len() {
            return None;
        }
        self.out[self.pos..end].copy_from_slice(bytes);
        self.pos = end;
        Some(())
    }
}

/// `start`'taki JSON string'inin kapanış tırnağından SONRAKİ dizin.
fn string_end(buf: &[u8], start: usize) -> Option<usize> {
    if buf.get(start) != Some(&b'"') {
        return None;
    }
    let mut i = start + 1;
    while i < buf.len() {
        match buf[i] {
            b'\\' => i += 2, // kaçış: sonraki bayt da tüketilir
            b'"' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

/// `start`'ta başlayan JSON değerinin SONRAKİ dizini (değer dahil).
fn value_end(buf: &[u8], start: usize) -> Option<usize> {
    match *buf.get(start)? {
        b'"' => string_end(buf, start),
        b'{' | b'[' => {
            let mut depth = 0usize;
            let mut i = start;
            while i < buf.len() {
                match buf[i] {
                    b'"' => {
                        i = string_end(buf, i)?;
                        continue;
                    }
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(i + 1);
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            None
        }
        _ => {
            let mut i = start;
            while i < buf.len() && buf[i] != b',' && buf[i] != b'}' {
                i += 1;
            }
            while i > start && matches!(buf[i - 1], b' ' | b'\t' | b'\n' | b'\r') {
                i -= 1;
            }
            Some(i)
        }
    }
}

/// Üst düzey nesnede `key` üyesinin değer aralığı (sıra-bağımsız tarama;
/// iç içe değerlerin İÇİNDEKI aynı adlı üyeleri üye sanmaz).
fn find_raw_value(buf: &[u8], key: &str) -> Option<core::ops::Range<usize>> {
    let mut i = skip_ws(buf, 0);
    if buf.get(i) != Some(&b'{') {
        return None;
    }
    i += 1;
    let mut found: Option<core::ops::Range<usize>> = None;
    loop {
        i = skip_ws(buf, i);
        match buf.get(i) {
            Some(b'}') => return found,
            Some(b'"') => {}
            _ => return None,
        }
        let key_end = string_end(buf, i)?;
        let key_span = i + 1..key_end - 1;
        i = skip_ws(buf, key_end);
        if buf.get(i) != Some(&b':') {
            return None;
        }
        i = skip_ws(buf, i + 1);
        let vstart = i;
        let vend = value_end(buf, vstart)?;
        if found.is_none() && buf[key_span] == *key.as_bytes() {
            found = Some(vstart..vend);
        }
        i = skip_ws(buf, vend);
        match buf.get(i) {
            Some(b',') => i += 1,
            Some(b'}') => return found,
            _ => return None,
        }
    }
}

/// `key` üyesinin string İÇERİĞİ (tırnaklar hariç; basit ASCII şartı —
/// kaçış/tırnak taşımaz, ad zarfa ham gömülebilir).
fn find_plain_string_value(buf: &[u8], key: &str) -> Option<core::ops::Range<usize>> {
    let span = find_raw_value(buf, key)?;
    if span.end - span.start < 2 {
        return None;
    }
    if buf.get(span.start) != Some(&b'"') || buf.get(span.end - 1) != Some(&b'"') {
        return None;
    }
    let inner = span.start + 1..span.end - 1;
    let content = &buf[inner.clone()];
    if content
        .iter()
        .all(|&b| (0x20..=0x7E).contains(&b) && b != b'"' && b != b'\\')
    {
        Some(inner)
    } else {
        None
    }
}

/// `[i..)` aralığındaki boşlukları atlar.
fn skip_ws(buf: &[u8], mut i: usize) -> usize {
    while i < buf.len() && matches!(buf[i], b' ' | b'\t' | b'\n' | b'\r') {
        i += 1;
    }
    i
}

/// Başarı zarfı: `{"ok":true,"value":{"tool":"<tool>","args":<ham>}}`.
fn compose_ok_response(out: &mut [u8], tool: &[u8], args_raw: &[u8]) -> Option<usize> {
    let mut w = Writer::new(out);
    w.push(b"{\"ok\":true,\"value\":{\"tool\":\"")?;
    w.push(tool)?;
    w.push(b"\",\"args\":")?;
    w.push(args_raw)?;
    w.push(b"}}")?;
    Some(w.pos)
}

/// Hata zarfı: `{"ok":false,"error":"<reason>"}`. `reason` basit ASCII
/// olmalıdır (gömme güvenliği — çağıran doğrular).
fn compose_error_response(out: &mut [u8], reason: &[u8]) -> Option<usize> {
    let mut w = Writer::new(out);
    w.push(b"{\"ok\":false,\"error\":\"")?;
    w.push(reason)?;
    w.push(b"\"}")?;
    Some(w.pos)
}

#[cfg(all(target_arch = "wasm32", not(test)))]
mod guest {
    use core::arch::wasm32;
    use core::sync::atomic::{AtomicUsize, Ordering};

    use super::{compose_error_response, compose_ok_response, find_plain_string_value, find_raw_value, RESPONSE_CAP, TOOLS_JSON, TOOL};

    /// Panik = trap: host `WasmError::Trap` üretir (fail-closed).
    #[panic_handler]
    fn panic(_info: &core::panic::PanicInfo) -> ! {
        wasm32::unreachable()
    }

    extern "C" {
        /// rustc/lld'nin ürettiği yığın başlangıcı (statik verinin sonu).
        static __heap_base: u8;
    }

    /// Yığın imleci (0 = henüz başlatılmadı → `__heap_base`).
    static HEAP: AtomicUsize = AtomicUsize::new(0);

    /// `__heap_base` globalinin adres değeri.
    fn heap_base() -> usize {
        // SAFETY: lld tarafından tanımlanan immutable global; adresi yığın
        // başlangıcıdır. Tek kanallı wasm'de değişmez.
        unsafe { &__heap_base as *const u8 as usize }
    }

    /// Host→misafir tampon ayırma (ABI). Sığmazsa/büyüme reddedilirse
    /// `-1` (host `Protocol` hatası üretir).
    #[no_mangle]
    pub extern "C" fn alloc(len: i32) -> i32 {
        if len <= 0 {
            return -1;
        }
        let len = len as usize;
        loop {
            let cur = HEAP.load(Ordering::Relaxed);
            let base = if cur == 0 { heap_base() } else { cur };
            let aligned = (base + 3) & !3;
            let Some(next) = aligned.checked_add(len) else {
                return -1;
            };
            let size_bytes = wasm32::memory_size(0) * 65_536;
            if next <= size_bytes {
                if HEAP
                    .compare_exchange(cur, next, Ordering::Relaxed, Ordering::Relaxed)
                    .is_ok()
                {
                    return aligned as i32;
                }
                continue; // CAS yarışını yeniden dene (pratikte tek kanal)
            }
            // Sayfa büyütme: host limanı reddederse -1.
            let deficit = next - size_bytes;
            let pages = deficit.div_ceil(65_536);
            let prev = wasm32::memory_grow(0, pages);
            if prev == usize::MAX {
                return -1;
            }
        }
    }

    /// Tool listesi (ABI): sabit JSON, `(ptr<<32)|len` paketli.
    #[no_mangle]
    pub extern "C" fn tools() -> i64 {
        pack(TOOLS_JSON.as_ptr() as usize, TOOLS_JSON.len())
    }

    /// Tek tool çağrısı (ABI): isteği tara, zarf üret, paketle.
    ///
    /// ═ TOOL İŞLEME NOKTASI ══════════════════════════════════════════
    /// Aşağıda `args` ham JSON aralığı hazır (`req[args]`); iş mantığını
    /// burada uygula. Hata durumunda `error_reply("...")` döndür; yanıt
    /// metnini üretirken dize kaçırmayı unutma (ör. metin echo'luyorsan
    /// `"`/`\`/kontrol karakterlerini kaçır — bkz. examples/text-utils).
    /// ═════════════════════════════════════════════════════════════════
    #[no_mangle]
    pub extern "C" fn call_tool(ptr: i32, len: i32) -> i64 {
        let Some(req) = guest_slice(ptr, len) else {
            return error_reply("istek tamponu okunamadi");
        };
        if req.first() != Some(&b'{') {
            return error_reply("istek ust duzey JSON nesnesi degil");
        }
        let Some(name) = find_plain_string_value(req, "name") else {
            return error_reply("istek cozumlenemedi ('name' uyesi yok)");
        };
        if req[name.clone()] != *TOOL {
            return error_reply("bilinmeyen tool");
        }
        let Some(args) = find_raw_value(req, "args") else {
            return error_reply("istek cozumlenemedi ('args' uyesi yok)");
        };

        // Yanıt tamponu yığından ayrılır (büyüme host limanına tabi).
        let Some(resp) = response_slice() else {
            return pack(0, 0);
        };
        match compose_ok_response(resp, TOOL, &req[args]) {
            Some(n) => pack(resp.as_ptr() as usize, n),
            None => error_reply("yanit tamponu asildi (iskelet 2 KiB siniri)"),
        }
    }

    /// Hata zarfı yolu: tampon ayır, hata zarfı yaz, paketle.
    fn error_reply(reason: &str) -> i64 {
        let Some(resp) = response_slice() else {
            return pack(0, 0);
        };
        match compose_error_response(resp, reason.as_bytes()) {
            Some(n) => pack(resp.as_ptr() as usize, n),
            None => pack(0, 0),
        }
    }

    /// Yanıt tamponu: yığından `RESPONSE_CAP` bayt.
    fn response_slice() -> Option<&'static mut [u8]> {
        let ptr = alloc(RESPONSE_CAP as i32);
        if ptr < 0 {
            return None;
        }
        // SAFETY: `alloc` dönen adres en az RESPONSE_CAP bayt kullanılabilir
        // alan gösterir (yığın sözleşmesi; büyüme yukarıda garanti edildi).
        Some(unsafe { core::slice::from_raw_parts_mut(ptr as usize as *mut u8, RESPONSE_CAP) })
    }

    /// Misafir belleğinden `[ptr, ptr+len)` dilimi (sınır denetimli).
    fn guest_slice(ptr: i32, len: i32) -> Option<&'static [u8]> {
        if ptr < 0 || len <= 0 {
            return None;
        }
        let (ptr, len) = (ptr as usize, len as usize);
        let size_bytes = wasm32::memory_size(0) * 65_536;
        if ptr.checked_add(len)? > size_bytes {
            return None;
        }
        // SAFETY: yukarıdaki sınır denetimi geçerli aralığı garanti eder.
        Some(unsafe { core::slice::from_raw_parts(ptr as *const u8, len) })
    }

    /// ABI paketleme: `(ptr: u32 << 32) | len: u32`.
    fn pack(ptr: usize, len: usize) -> i64 {
        let bits = ((ptr as u64) << 32) | (len as u64 & 0xFFFF_FFFF);
        bits as i64
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Native unit testler (host target — `cargo test`)
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn finds_name_and_args_in_any_order() {
        let req = br#"{"args":{"selam":"dunya"},"name":"@@TOOL_NAME@@"}"#;
        let name = find_plain_string_value(req, "name").unwrap();
        assert_eq!(&req[name], b"@@TOOL_NAME@@");
        let args = find_raw_value(req, "args").unwrap();
        assert_eq!(&req[args], br#"{"selam":"dunya"}"#);
    }

    #[test]
    fn key_inside_nested_value_is_not_matched() {
        let req = br#"{"args":{"name":"sahte"},"name":"@@TOOL_NAME@@"}"#;
        let name = find_plain_string_value(req, "name").unwrap();
        assert_eq!(&req[name], b"@@TOOL_NAME@@");
    }

    #[test]
    fn ok_response_composes_exactly() {
        let mut buf = [0u8; RESPONSE_CAP];
        let n = compose_ok_response(&mut buf, TOOL, br#"{"a":1}"#).unwrap();
        assert_eq!(
            core::str::from_utf8(&buf[..n]).unwrap(),
            r#"{"ok":true,"value":{"tool":"@@TOOL_NAME@@","args":{"a":1}}}"#
        );
    }

    #[test]
    fn oversized_response_returns_none() {
        let mut small = [0u8; 32];
        assert!(compose_ok_response(&mut small, TOOL, &[b'a'; 64]).is_none());
    }
}
"##;
}

// ─────────────────────────────────────────────────────────────────────────────
// Testler
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use serde_json::json;

    // ── abi ─────────────────────────────────────────────────────────────

    #[test]
    fn pack_unpack_round_trip() {
        for (ptr, len) in [
            (0u32, 0u32),
            (1, 1),
            (0x1234_5678, 0xABCD_EF01),
            (u32::MAX, u32::MAX),
        ] {
            let packed = abi::pack(ptr, len);
            assert_eq!(abi::unpack(packed), (ptr, len), "ptr={ptr}, len={len}");
        }
        // Negatif i64 alanı host zarfı olarak oluşamaz; yine de halves
        // tanımlıdır (u64-reinterpret).
        assert_eq!(abi::unpack(-1), (u32::MAX, u32::MAX));
    }

    #[test]
    fn tools_json_shape_matches_host_expectation() {
        let json = abi::tools_json(&[
            abi::ToolEntry::without_params("echo", "İsteği yankılar"),
            abi::ToolEntry {
                name: "word-count".to_owned(),
                description: "Kelime sayımı".to_owned(),
                parameters: json!({"type": "object"}),
            },
        ])
        .unwrap();
        // Host tarafı ayrıştırıcısıyla aynı şema okur.
        let parsed: Vec<abi::ToolEntry> = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].name, "echo");
        assert_eq!(parsed[0].parameters, json!({}));
        assert_eq!(parsed[1].parameters, json!({"type": "object"}));
    }

    #[test]
    fn envelopes_match_plan_12_remote_protocol() {
        assert_eq!(
            abi::ok_envelope(&json!({"a": 1})).unwrap(),
            r#"{"ok":true,"value":{"a":1}}"#
        );
        assert_eq!(
            abi::error_envelope("bilinmeyen tool: ghost").unwrap(),
            r#"{"ok":false,"error":"bilinmeyen tool: ghost"}"#
        );
    }

    #[test]
    fn request_envelope_is_key_sorted_and_order_agnostic_note() {
        let request = abi::request_envelope("echo", &json!({"selam": "dunya"})).unwrap();
        // serde_json BTreeMap sıralaması: "args" < "name".
        assert_eq!(request, r#"{"args":{"selam":"dunya"},"name":"echo"}"#);
    }

    #[test]
    fn abi_constants_match_wasm_host_tables() {
        // crate::wasm linker tablosundaki (mod, ad) çiftleriyle birebir.
        assert_eq!(abi::IMPORT_MODULE_LOG, "hermes:plugin");
        assert_eq!(abi::IMPORT_FUNC_LOG, "log");
        assert_eq!(abi::IMPORT_MODULE_NET, "hermes:net");
        assert_eq!(abi::IMPORT_FUNC_REQUEST, "request");
        assert_eq!(abi::IMPORT_MODULE_FS, "hermes:fs");
        assert_eq!(abi::IMPORT_FUNC_ACCESS, "access");
        assert_eq!(abi::EXPORT_ALLOC, "alloc");
        assert_eq!(abi::EXPORT_TOOLS, "tools");
        assert_eq!(abi::EXPORT_CALL_TOOL, "call_tool");
    }

    // ── ManifestBuilder ─────────────────────────────────────────────────

    #[test]
    fn builder_builds_valid_manifest_and_toml_round_trips() {
        let toml = ManifestBuilder::new("kit", "0.1.0")
            .unwrap()
            .description("kitaplık tool'ları")
            .filesystem(true)
            .tool("open_shelf")
            .unwrap()
            .tool("read_page")
            .unwrap()
            .to_toml()
            .unwrap();
        let manifest = PluginManifest::from_toml_str(&toml).unwrap();
        assert_eq!(manifest.plugin.name, "kit");
        assert_eq!(manifest.plugin.api_version, "1");
        assert_eq!(manifest.plugin.description, "kitaplık tool'ları");
        assert!(manifest.permissions.filesystem);
        assert!(!manifest.permissions.network);
        assert_eq!(manifest.tools.enabled, ["open_shelf", "read_page"]);
    }

    #[test]
    fn builder_rejects_invalid_name_and_version_early() {
        let err = ManifestBuilder::new("kötü ad", "1.0.0").unwrap_err();
        assert!(matches!(err, ManifestError::InvalidName(_)));
        let err = ManifestBuilder::new("iyi-ad", "sürüm-yok").unwrap_err();
        assert!(matches!(err, ManifestError::InvalidVersion { .. }));
    }

    #[test]
    fn builder_rejects_bad_and_duplicate_tools_at_call_site() {
        let builder = ManifestBuilder::new("kit", "1.0.0").unwrap();
        let err = builder.clone().tool("boşluklu tool").unwrap_err();
        assert!(matches!(err, ManifestError::InvalidToolName { .. }));
        let err = builder.clone().tool("ok").unwrap().tool("ok").unwrap_err();
        assert!(matches!(err, ManifestError::DuplicateTool { .. }));
    }

    #[test]
    fn builder_defaults_are_deny_by_default() {
        let manifest = ManifestBuilder::new("minimal", "0.1.0")
            .unwrap()
            .build()
            .unwrap();
        assert!(!manifest.permissions.network);
        assert!(!manifest.permissions.filesystem);
        assert!(manifest.tools.enabled.is_empty());
    }

    // ── templates ───────────────────────────────────────────────────────

    use crate::sdk::templates::PluginTemplate;

    #[test]
    fn template_manifest_toml_parses_and_carries_fields() {
        let template = PluginTemplate {
            description: "ali'nin \"v2\" tool seti".to_owned(),
            ..PluginTemplate::new("ali-tools")
        };
        let text = template.manifest_toml();
        let manifest = PluginManifest::from_toml_str(&text).unwrap();
        assert_eq!(manifest.plugin.name, "ali-tools");
        assert_eq!(manifest.plugin.version, "0.1.0");
        // Kaçışlı tırnaklar kayıpsız gelir.
        assert_eq!(manifest.plugin.description, "ali'nin \"v2\" tool seti");
        assert!(!manifest.permissions.network);
        assert_eq!(manifest.tools.enabled, ["ali-tools"]);
    }

    #[test]
    fn template_manifest_escapes_newlines_and_flags() {
        let template = PluginTemplate {
            description: "satır\nsonlu\tmetin".to_owned(),
            network: true,
            ..PluginTemplate::new("flagged")
        };
        let text = template.manifest_toml();
        let manifest = PluginManifest::from_toml_str(&text).unwrap();
        assert_eq!(manifest.plugin.description, "satır\nsonlu\tmetin");
        assert!(manifest.permissions.network);
        assert!(!manifest.permissions.filesystem);
    }

    #[test]
    fn crate_name_prefixes_digit_leading_plugin_names() {
        assert_eq!(PluginTemplate::new("my-tools").crate_name(), "my-tools");
        assert_eq!(
            PluginTemplate::new("2024-tools").crate_name(),
            "plugin-2024-tools"
        );
    }

    #[test]
    fn all_template_outputs_have_no_leftover_tokens() {
        let template = PluginTemplate {
            description: "test".to_owned(),
            ..PluginTemplate::new("tok-free")
        };
        for (name, text) in [
            ("cargo.toml", template.cargo_toml()),
            ("manifest", template.manifest_toml()),
            ("lib.rs", template.guest_lib_rs()),
            ("build.ps1", template.build_wasm_ps1()),
            ("readme", template.readme()),
        ] {
            assert!(!text.contains("@@"), "{name} şablonunda yer tutucu kaldı");
            assert!(!text.trim().is_empty(), "{name} boş");
        }
    }

    #[test]
    fn guest_template_embeds_tool_and_crate_names_safely() {
        // Not: SDK şablonu doğrulanmış `[A-Za-z0-9_-]` adı bekler (arayan
        // doğrulur; CLI `valid_name` ile ret eder). ASCII-güvenli gömme
        // şartı byte-string literal'lerinin dil kuralıdır.
        let template = PluginTemplate::new("nokta-araclari");
        let text = template.guest_lib_rs();
        assert!(text.contains("b\"nokta-araclari\""), "tool const yok");
        // Türkçe olmayan ASCII ad TOOLS_JSON'a da gömülür.
        assert!(text.contains(r#""name":"nokta-araclari""#));
    }
}
