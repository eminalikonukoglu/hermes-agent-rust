# Tutorial — Plugin'ler: manifest, kurulum ve WASM ABI v0

> **Durum notu:** Bu doküman `phase5/m-docs` iskeletidir; API adları mevcut
> `hermes-plugins` kodundan gelir. §5'teki `hermes plugin …` alt komutları
> v1.0.0 ikilisinde **gerçek ve teyitlidir** (`plugin-cli` feature'ı
> varsayılan açıktır; argümanlar birebir `hermes-plugins::cli::dispatch`'e
> iletilir — tek çağrı noktası). WASM SDK walkthrough ve örnek projeler için:
> [17-plugin-sdk.md](17-plugin-sdk.md).

> **Amaç:** Hermes'e plugin yazmak/kurmak için gereken sözleşmeleri tek
> yerde görmek: manifest şeması, üç plugin tipi, kurulum akışı, WASM tool
> ABI v0, izin modeli ve fuel/token muhasebesi.
>
> Ön koşul: [quickstart.md](quickstart.md). Tasarım dayanağı: PLAN §12 +
> [docs/adr/0004-plugin-isolation-wasm-os-sandbox.md](adr/0004-plugin-isolation-wasm-os-sandbox.md).

---

## 1. Üç plugin tipi (PLAN §12)

| Tip | Nerede yaşar | Izolasyon |
| --- | --- | --- |
| **Native** | Süreç içi (`dyn Plugin` trait nesnesi) | Host süreç güvenliği; kapılar politika katmanında |
| **WASM** | `wasmtime` sandbox'ı (`feature = "wasm"`) | fuel + epoch kesintisi + bellek limanı; import yüzeyi izinle şekillenir |
| **HTTP/uzak** | Ayrı süreç/makine (`RemotePluginClient`) | Ağ sınırı; manifest URL → JSON tool çağrıları |

Tipler aynı manifest sözleşmesini paylaşır; güvenlik kapıları (`gated_tool_call`)
üçü için ortaktır (§4).

## 2. Manifest şeması

Plugin manifest'i TOML (veya uzak kaynaktan JSON) olarak tanımlanır; şema
PLAN §12 ile birebirdir ve **bilinmeyen alanlar reddedilir**
(`deny_unknown_fields`):

```toml
[plugin]
name = "github-tools"        # 1-64 karakter [A-Za-z0-9_-]
version = "1.0.0"            # semver X.Y.Z (opsiyonel -ön-sürüm/+yapı)
api_version = "1"            # desteklenen ana sürüm: yalnız "1"
description = "GitHub entegrasyonu"

[permissions]
network = true               # plugin ağ çıkışı gerektiriyor mu?
filesystem = false           # plugin dosya sistemi erişimi gerektiriyor mu?

[tools]
enabled = ["search_repositories", "read_issue"]  # bildirilen tool adları
```

Doğrulama kuralları ([`PluginManifest::validate`]):

- `name` ve tool adları: 1-64 karakter, `[A-Za-z0-9_-]` — bu kısıt yol
  geçişini (traversal) imkânsız kılar.
- `version`: semver (önde anlamsız sıfır yok).
- `api_version`: yalnız ana sürüm `"1"` (`"1"`, `"1.9"` kabul; `"2"` ret).
- `tools.enabled`: geçerli adlar + tekil (yinelenen ret).
- `permissions`: yalnız `network`/`filesystem`, bool; başka alan ret.
- Hata türleri [`ManifestError`] tipindedir (`InvalidName`, `InvalidVersion`,
  `UnsupportedApiVersion`, `DuplicateTool`, `Parse`, …).

## 3. Kurulum akışı (`Installer`)

`hermes plugin install <kaynak>` komutunun veri akışı crate'te
[`Installer::install`] olarak tanımlıdır; CLI ince kabuktur. Kaynak iki türlü
([`InstallSource`]):

- `Toml` — ham manifest metni (dosya/stdin),
- `Remote` — registry URL; manifest JSON [`RemoteTransport`] üzerinden çekilir
  (üretimde [`ReqwestTransport`]; offline testlerde sahte transport).

Akış adımları (hepsi fail-closed):

1. **Kaynak çözümleme** (`InstallSource`),
2. **Doğrulama** (§2'deki tüm kurallar) — geçersiz manifest **diske
   yazılmaz**,
3. **Yer tutma denetimi** — `<registry>/<ad>.toml` mevcutsa ve
   `overwrite=false` ise `RegistryError::AlreadyInstalled`,
4. **Yazım** — kaynak TOML birebir; uzak JSON kanonik TOML'a çevrilir
   ([`PluginManifest::to_toml_string`]),
5. **Doğrulama taraması** — yazım sonrası [`scan_registry_dir`]; dosya
   taramada görünmüyorsa `RegistryError::Verification`,
6. **Uyarılar** — `network`/`filesystem` beyanı [`InstallOutcome::warnings`]'a
   **operasyonel** not olarak düşer: kurulum zamanı politika kararı değildir;
   çalışma-zamanı kapıları (manifest beyanı + `gated_tool_call`) yine geçerlidir.

Registry dizini `<ad>.toml` dosyalarından oluşur;
[`scan_registry_dir`] bu dizinden [`DiscoveredPlugin`] listesi üretir
(`hermes plugin list` verisi). Şema bugün artifact (`.wasm` dosyası)
referansı taşımaz — wasm/http artifact indirme bilinçli kapsam dışıdır ve
şemaya eklendiğinde `Installer`'a `artifact_fetch` adımı gelecektir.

## 4. Çağrı kapıları: `Plugin` trait + `gated_tool_call`

Her plugin tool çağrısı üç kapıdan geçer (PLAN §5/§14 disiplini):

1. **Manifest beyanı** — tool, manifest `[tools].enabled` içinde mi?
2. **Kota** — çağrı hızı ve çıktı bütçesi ([`hermes_security::ResourceQuotas`];
   `PluginContext::admit_call` + `admit_output`).
3. **Politika + onay** — [`hermes_security::PolicyEngine`] kararı;
   `RequireApproval` ise [`ApprovalHandler`] (WASM senkron köprüsünde onay
   akışı desteklenmez → `RequireApproval` da REDDdir).

Sonuç daima [`ToolOutput`] döner: politik ret `ToolOutput::Denied`, kota/
altyapı arızası `ToolOutput::Err` — model sonuç gövdesine gider, akış düşmez.
İpucu bağlamı [`SecurityHints`] (fs yolu / ağ host'u) politika motorunun
ilgili boyutunu değerlendirmesini sağlar.

### Fuel/token muhasebesi (PayloadDecision)

Plugin çağrı maliyeti **yanıt gövdesine gömülmez** (model-görür veri
sözleşmesini kirletmez); ayrı operasyonel kanal taşır:

- [`PluginMetricsSink`] portu `PluginContext::with_metrics` ile takılır.
- [`gated_tool_call`] her kapılı çağrı için `PluginMetricEvent::Call`
  (süre/çıktı/sonuç) yayımlar.
- WASM katmanı invoke sonunda — **hata yolunda dahi** —
  `PluginMetricEvent::Fuel` (armed/remaining) yayımlar.
- **Olay sırası sözleşmesi:** aynı çağrıda `Fuel` daima `Call`'dan ÖNCE gelir;
  kapının çağrıyı yürütmeden reddettiği durumlarda (manifest/kota/politika)
  NE Fuel NE Call yayımlanır (audit zaten kaydeder).
- Birim: `Fuel` alanları wasmtime **instruction** sayısıdır; token'a çevrim
  gömücü politikasıdır — crate tarafında ölçüsüz çarpım sabiti yazılmaz
  (benchmark'sız iddia yasağı, PLAN §21.5).

## 5. CLI alt komutları

> Bu komutlar v1.0.0 ikilisinde **gerçektir**: `hermes plugin <argümanlar>`
> argümanlarını birebir `hermes-plugins::cli::dispatch`'e iletir (L
> sözleşmesi; tek çağrı noktası). Alt komutun kendi exit sözleşmesi vardır:
> 0 başarı · 2 kullanım hatası · 5 operasyonel hata. Kullanım özeti
> (`hermes plugin` argümansız çağrıldığında stderr'a düşer):

```text
kullanım: hermes plugin <komut> [argümanlar]

komutlar:
  list                      kurulu pluginleri listeler (--registry <dizin>)
  install <kaynak>          manifest kurar: dosya yolu ya da http(s) URL (--force, --registry <dizin>)
  info <ad>                 kurulu plugin ayrıntılarını gösterir (--registry <dizin>)
  remove <ad>               kurulu plugini kaldırır (--registry <dizin>)
  new <ad>                  plugin proje iskeleti üretir (--dir <dizin>, --description <metin>, --network, --filesystem)
```

Registry dizini `HERMES_PLUGIN_DIR` env'inden ya da çalışma dizini altındaki
`.hermes/plugins`'tan çözülür; komut başına `--registry <dizin>` ile
geçersiz kılınır. Boş registry'de `list` hata değil, bilgi basar:

```text
registry: <registry-dizini>
kurulu plugin yok (dizin: <registry-dizini>)
```

| Komut | Lib yüzeyi | Davranış |
| --- | --- | --- |
| `hermes plugin list` | registry taraması | Kurulu plugin'ler (ad sıralı, deterministik) |
| `hermes plugin install <kaynak>` | [`Installer::install`] | §3 akışı + uyarılar |
| `hermes plugin info <ad>` | manifest + kayıt bilgisi | Tek plugin'in ayrıntısı |
| `hermes plugin remove <ad>` | registry kayıt düşme | `<ad>.toml` kaldırılır |
| `hermes plugin new <ad>` | template üreteci | İsim/izin/ABI iskeleti üretir; `.wasm` derlemez, talimatı yazar |

## 6. WASM plugin yazmak (ABI v0)

> Ayrıntılı walkthrough — hello-plugin'dan tam plugin'a, örnek projeler ve
> derleme komutları — L'nin **`docs/17-plugin-sdk.md`**'inde olacak; bu
> bölüm burada yalnız sözleşmeyi sabitler.

Host ile misafir arasında tek veri tipi JSON'dur; aktarım misafirin dışa
açılmış lineer belleği üzerinden yapılır. Zorunlu export'lar:

| Export | İmza | Anlam |
| --- | --- | --- |
| `memory` | lineer bellek | aktarım alanı |
| `alloc(len) -> ptr` | `[i32]->[i32]` | host→misafir tampon ayırma |
| `tools() -> packed` | `[]->[i64]` | tool listesi JSON'u (ptr, uzunluk) |
| `call_tool(ptr, len) -> packed` | `[i32,i32]->[i64]` | tek tool çağrısı |

- `packed = (ptr: u32 << 32) | len: u32` — tek `i64` hem işaretçiyi hem
  uzunluğu taşır.
- İstek gövdesi `{"name": "<tool>", "args": {...}}` (host serileştirir,
  `alloc` ile ayrılan adrese yazar).
- Yanıt zarfı PLAN §12 uzak plugin protokolüyle aynıdır: `{"ok": true,
  "value": …}` ya da `{"ok": false, "error": "…"}`.
- Component-model (WIT) ikilisi v0'da desteklenmez → [`WasmError::Unsupported`].

### İzin eşlemesi (deny-by-default)

Manifest `[permissions]` alanları host import yüzeyini kapı numarası gibi
kullanır: **izin yoksa import linker'a hiç tanımlanmaz** ve izinsiz import
beyan eden modül [`WasmError::MissingImport`] ile yüklenmez (instantiation
öncesi, fail-closed):

| Import | Şart | Davranış |
| --- | --- | --- |
| `hermes:plugin.log(p, l)` | her zaman | güvenli: yalnız `tracing` |
| `hermes:net.request(...)` | `permissions.network = true` | politika + köprü |
| `hermes:fs.access(...)` | `permissions.filesystem = true` | politika + köprü |

Tanımsız/mizaçlı her import reddedilir. Yetki katmanları: (1) link zamanı
manifest şartı, (2) çağrı zamanı politika motoru kapısı, (3) [`HostBridge`] —
gerçek dünya taşıyıcısı, **varsayılan uygulama her şeyi reddeder**. Manifest
izni tek başına hiçbir dış etkiyi açmaz; gömücü açıkça köprü takmak zorundadır
(üretimde egress/fs allowlist zaten politika motorunda tanımlıyken gerçek
transport'u takmak gömücünün sorumluluğudur).

### Kaynak limitleri ([`WasmLimits`])

Muhafazakâr varsayılanlar: **fuel 100M instruction**, **timeout 5 s** (epoch
kesintisi), **bellek 16 MiB**, **yanıt 1 MiB**. Her sınır ayrı hata türüne
ölçeklenir (hiçbiri sessiz kırpılmaz): `FuelExhausted`, `Timeout`,
`MemoryLimit`; ABI ihlalleri `Protocol`, trap'ler `Trap`. WASM sandbox'ı tek
başına tam güven sınırı değildir — untrusted dağıtımda OS seviyesi izolasyon
(konteyner/job object, PLAN §10) ayrıca zorunludur.

### Motor kararı

`wasmtime` seçildi (crate-yerel pin, `feature = "wasm"`): fuel + epoch
kesintisi + `ResourceLimiter` bellek limanı yerleşik; her plugin izole
`Engine` + `Module` ile yüklenir. Async host köprüsü ([`AsyncHostBridge`])
mevcuttur ([`WasmPluginHost::with_async_bridge`]); köprü çok-iş-parçacıklı
runtime gerektirir, aksi hâlde fail-closed. `feature = "wasm"` kapalıyken
her yükleme `WasmError::Unsupported` ile reddedilir (modül her zaman derlenir).

---

[`PluginManifest::validate`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-plugins/src/manifest.rs
[`PluginManifest::to_toml_string`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-plugins/src/manifest.rs
[`ManifestError`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-plugins/src/manifest_error.rs
[`Installer::install`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-plugins/src/registry.rs
[`InstallSource`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-plugins/src/registry.rs
[`InstallOutcome::warnings`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-plugins/src/registry.rs
[`scan_registry_dir`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-plugins/src/registry.rs
[`DiscoveredPlugin`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-plugins/src/registry.rs
[`RemoteTransport`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-plugins/src/remote.rs
[`ReqwestTransport`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-plugins/src/remote.rs
[`gated_tool_call`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-plugins/src/plugin.rs
[`PluginMetricsSink`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-plugins/src/plugin.rs
[`SecurityHints`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-plugins/src/plugin.rs
[`ToolOutput`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-core/src
[`hermes_security::ResourceQuotas`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-security/src
[`hermes_security::PolicyEngine`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-security/src
[`ApprovalHandler`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-security/src
[`WasmError::Unsupported`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-plugins/src/wasm.rs
[`WasmError::MissingImport`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-plugins/src/wasm.rs
[`HostBridge`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-plugins/src/wasm.rs
[`WasmLimits`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-plugins/src/wasm.rs
[`AsyncHostBridge`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-plugins/src/wasm.rs
[`WasmPluginHost::with_async_bridge`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-plugins/src/wasm.rs
