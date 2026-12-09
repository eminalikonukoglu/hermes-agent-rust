# 17 — Plugin SDK (Tool ABI v0, izin modeli, fuel, CLI)

Phase 5-L. Misafir (guest) plugin yazmak ve kurmak için tek referans.
Kaynak gerçekliği:

- `crates/hermes-plugins/src/wasm.rs` — host tarafı: wasmtime, fuel +
  bellek limanları, import tabloları (ABI v0 sözleşmesi).
- `crates/hermes-plugins/src/sdk.rs` — SDK: `abi` sabitleri, tel
  zarf üreticileri, `ManifestBuilder`, `templates` (şablon üreteci).
- `crates/hermes-plugins/src/cli.rs` — `hermes plugin …` lib-tarafı
  dispatch (list/install/info/remove/new).
- `examples/echo`, `examples/greeter`, `examples/text-utils` — üç
  aşamalı öğrenme dizisi (aşağıda).
- İzin modelinin ADR'i: `docs/adr/0004-plugin-isolation-wasm-os-sandbox.md`.

---

## 1. Tool ABI v0 — tel yüzeyi

Misafir, `wasm32-unknown-unknown` hedefinde `cdylib` olarak derlenir.
Export kümesi:

| Export | İmza | Anlam |
| ------ | ---- | ----- |
| `memory` | lineer bellek | host↔misafir aktarım alanı (paylaşılmaz; host `alloc` ile tampon ister) |
| `alloc(len)` | `[i32] → [i32]` | host→misafir tampon ayırma; sığmazsa `-1` |
| `tools()` | `[] → [i64]` | tool listesi JSON'u, `pack(ptr,len)` |
| `call_tool(ptr, len)` | `[i32,i32] → [i64]` | tek tool çağrısı; yanıt zarfı, `pack(ptr,len)` |

Paketleme (`sdk::plugin_abi::pack`/`unpack`): işaretçi üst 32, uzunluk
alt 32 bitte — `(ptr: u32) << 32 \| (len: u32)` → `i64`. wasm32'de
`usize` 32 bittir; kayıp yoktur.

Import kümesi (host bağlar; izin tablosu §3'te):

| Import | İmza | Şart |
| ------ | ---- | ---- |
| `hermes:plugin.log(p, l)` | `[i32,i32]` | **her zaman bağlı** — ambient yetki taşımaz; çıktı host'a gider (`tracing::debug!(target: "hermes::plugin::wasm")`) |
| `hermes:net.request(env_json_ptr, env_json_len)` | `[i32,i32] → [i32]` | `permissions.network = true`; izin yoksa modül **yüklenmez** |
| `hermes:fs.access(spec_json_ptr, spec_json_len)` | `[i32,i32] → [i32]` | `permissions.filesystem = true`; izin yoksa modül **yüklenmez** |

Sabitler `hermes_plugins::plugin_abi` üzerinden de re-export'tur
(`EXPORT_ALLOC`, `EXPORT_TOOLS`, `EXPORT_CALL_TOOL`,
`IMPORT_MODULE_LOG`, …). Host ve misafir aynı sabitleri paylaşır.

## 2. Tel zarfları (JSON sözleşmesi)

**İstek** (host → misafir `call_tool`):

```json
{"args":{…},"name":"echo"}
```

Anahtar sırası alfabetiktir (host `BTreeMap` sıralaması; `args` < `name`).
**Misafir taraması sıra-bağımsız olmalıdır** — örneklerdeki el yapımı
JSON gezgini bu yüzden üye adına göre arar. `args` herhangi bir JSON
değeri olabilir; tool kendi şemasını misafirde uygular.

**Başarı yanıtları** (misafir → host):

```json
{"ok":true,"value":{…}}
```

**Hata zarfı** — akış düşmez, sessiz varsayılan yoktur:

```json
{"ok":false,"error":"<tool>: <neden>"}
```

Anahtar sırası `ok`-öncedir ve **belirleyicidir**: host tarafı
(`sdk::abi::ok_envelope`/`error_envelope`) bu sırayı sabitler (serde_json
`Map` alfabetik sıraladığından `json!` KULLANILMAZ), örnekler/şablonlar
aynı sırayı el yazımıyla üretir. Hata metni kuralları:

1. `<tool>: <neden>` ile başlar — birden çok plugin'in tool'ları aynı
   arama alanında yaşayabileceği için hangi plugin'in ret ettiği bellidir.
2. Hangi üyenin/lan tipin hatalı olduğunu + düzeltme örneğini söyler
   (model-dostu, eyleme dönük).
3. Tırnak (`"`) ve ters-bölü (`\`) TAŞIMAZ — zarf gömme güvenliği;
   misafirde bunları içeren metinler zarfı bozar.
4. Sınırlar belgelenir (örn. text-utils: 4 KiB metin, 64 B slug).

Host hata zarfını `ToolOutput::Err(gövde)`'e çevirir; `protocol`
ihlallerini (eksik export, bozuk zarf) `PluginError`/`WasmError::Protocol`
olarak raporlar. Misafir `trap` (örn. `#[panic_handler]` →
`wasm32::unreachable()`) **fail-closed**'dur: `WasmError::Trap`.

## 3. İzin modeli — üç katmanlı deny-by-default zinciri

Manifest'te beyan **yetki vermez**; yalnız niyet bildirir. Zincir:

1. **Bağlama (link) zamanı:** izin beyan edilmemiş import'u beyan eden
   modül hiç instantiate edilmez — fail-closed (`WasmError::MissingImport`).
2. **Çağrı zamanı politika:** izin beyan etsen bile gömücünün
   `hermes_security::PolicyEngine` kararı (egress/allowlist) geçerlidir;
   `RequireApproval` senkron köprüde reddedilir.
3. **Köprü (`wasm::HostBridge`):** gerçek dünya etkisi köprüye gider;
   varsayılan köprü **her şeyi reddeder**. "Manifest izni" tek başına
   hiçbir dış etkiyi açmaz.

Tek istisna `hermes:plugin.log`'tur: çıktı host'a gider, ambient yetki
taşımadığı için her zaman bağlıdır ve izin gerektirmez.

## 4. Fuel / limitler / muhasebe (wasmtime)

Misafir başına limanlar (`wasm::WasmLimits`, varsayılanlar):

| Liman | Varsayılan | İhlal → |
| ----- | ---------- | ------- |
| `fuel` | 100_000_000 instruction/çağrı | `WasmError::FuelExhausted` |
| `max_memory_bytes` | 16 MiB (65536 B/sayfa) | `WasmError::MemoryLimit` (büyüme reddi) |
| `max_result_bytes` | 1 MiB | `WasmError::OutputTooLarge` |

Kesinti hattı: bellek ihbarı → epoch kesintisi (duvar-saat,
`Timeout`; denetim adımı 50 ms) → fuel → trap (öncelik sırası
`wasm.rs` doc'unda sabitlenmiştir). Muhasebe: çağrı sonunda kalan fuel
okunur ve `PluginMetricEvent::Fuel` olayı yayımlanır — token bütçesine
izlenebilirlik sağlar. Tüm ihlaller fail-closed'dur; sessiz kırpma yoktur.

## 5. Misafir minimumu (no_std şablonu)

`templates`'ın ürettiği (ve üç örneğin kullandığı) çekirdek:

- `#![cfg_attr(all(target_arch = "wasm32", not(test)), no_std)]` —
  host hedefinde aynı kaynak unit test edilir (rlib), wasm'da `no_std`.
- `#[panic_handler]` → `wasm32::unreachable()` (trap = fail-closed).
- Yığıt (bump) allocator: `__heap_base` globalinden `AtomicUsize`
  imleç; 4 bayt hizalı büyüme; yetersizse `memory_grow`, olmazsa `-1`.
- `alloc`/`tools`/`call_tool` export'ları + `pack` yardımcısı.
- Yanıt/mesaj tamponları sabit kapasitelidir; aşım hata zarfıyla
  bildirilir (asla sessiz kırpma yok).

Bağımlılık **yoktur**: JSON tarama/kodlama el yapımıdır ve bilinçli
sınırlarla belgelenir (ör. text-utils basit kaçışları çözer,
`\uXXXX`'i net bir hata ile REDDeder — honest sınırlılık).

## 6. Manifest ve SDK API

Manifest (`hermes-plugin.toml`) ayrıştırıcısı Phase 5-G'den gelir
(`manifest.rs`):

```toml
[plugin]
name = "greeter"
version = "0.1.0"
api_version = "1"
description = "…"

[permissions]
network = false
filesystem = false

[tools]
enabled = ["greet"]
```

SDK yüzeyi:

- `ManifestBuilder` — adım adım doğrulayan kurucu: `new(name, version)`
  adı/version'u ERKEN doğrular; `.description/.network(true)/.filesystem/.tool`
  setter'ları; `.build()` → `PluginManifest`; `.to_toml()` → manifest metni.
- `hermes_plugins::plugin_abi` — §1'deki tel sabitleri +
  `request_envelope/ok_envelope/error_envelope` (host testlerinde ve
  ileriki köprü araçlarında yeniden kullanılır).
- `hermes_plugins::sdk::templates::PluginTemplate` — `new` komutunun
  motoru: `crate_name()` (rakamla başlayan ada `plugin-` ön eki),
  `cargo_toml()/manifest_toml()/guest_lib_rs()/build_wasm_ps1()/readme()`
  renderer'ları. Not: build-wasm şablonu artifact adı için
  `crate_name.replace('-', "_")` kullanır (cdylib çıktısı alt çizgilidir).

## 7. CLI — `hermes plugin …`

Lib-tarafı dispatch: `crates/hermes-plugins/src/cli.rs`. Komutlar:

```text
hermes plugin list                        # kurulu pluginler (--registry <dizin>)
hermes plugin install <kaynak> [--force]  # manifest kurar: dosya yolu ya da http(s) URL
hermes plugin info <ad>                   # kurulu plugin ayrıntıları
hermes plugin remove <ad>                 # kaldırır
hermes plugin new <ad> [--dir <dizin>] [--description <metin>] [--network] [--filesystem]
```

- `--registry <dizin>` her komutta `CliEnv` varsayılanını geçersiz kılar.
- `install` kaynağı `InstallSource::{Toml, Remote}`'a çözümlenir; uzak
  kaynak JSON manifest'i `RemoteTransport` (varsayılan `reqwest`) ile
  çeker; yüksek yetki beyanı operasyonel **UYARI** üretir (ret değil).
- `--force` üzerine yazmayı açar; aksi hâlde mevcut kurulum ret edilir.
- `info/remove/new` `valid_name` ile traversal koruması uygular
  (`../`, mutlak yol, boş ad → kullanım hatası).
- `list` eksik registry dizinini boş liste sayar (ilk koşu dostu).

**Exit kod sözleşmesi (N wiring'i için):**

| Kod | Anlam | Kaynak |
| --- | ----- | ------ |
| 0 | başarılı | `dispatch → Ok(())` |
| 2 | kullanım hatası (bilinmeyen komut/bayrak, eksik/geçersiz ad) | `CliError::Usage` |
| 5 | operasyonel hata (registry/I/O/manifest/HTTP) | `CliError::Operation(RegistryError)` / `Manifest` / `Io` / `Failed` |

Wiring (N maddesi uygular):

```rust
use std::io::Write;
let env = hermes_plugins::CliEnv::new(registry_dir); // varsayılan: config'ten
match hermes_plugins::dispatch(&args, &env, &mut std::io::stdout()).await {
    Ok(()) => std::process::exit(0),
    Err(err) => {
        eprintln!("{err}");
        std::process::exit(err.exit_code());
    }
}
```

`new` çıktısı (5 dosya: `Cargo.toml`, `hermes-plugin.toml`,
`src/lib.rs`, `build-wasm.ps1`, `README.md`) — kanıtlandı: üretilen
proje wasm32 release'de ~5 sn'de derlenir, native testleri (4 test)
yeşildir.

## 8. Registry akışı

- `Installer::install(source)` → manifest doğrulama →
  `<registry>/<ad>.toml` yazımı → `InstallOutcome { manifest,
  manifest_path, warnings }`.
- `scan_registry_dir(dir)` → `ScanResult { discovered, errors }` —
  bozuk dosyalar hata listesinde taşınır (tüm dizin düşmez).
- `NativePluginRegistry` çalışma zamanı kaydı: `register/get/list/
  unregister/count/manifest_of`.

## 9. Örnekler — öğrenme dizisi

| Örnek | Öğreten | Artifact |
| ----- | ------- | -------- |
| `examples/echo` | minimal: import yok, tek tool, kayıpsız `args` yankısı, 2 KiB yanıt kotası | `artifact/echo.wasm` (7.8 KiB) |
| `examples/greeter` | import yüzeyi: `hermes:plugin.log` (yetki gerektirmez), fire-and-forget log, hata zarfı | `artifact/greeter.wasm` (7.1 KiB) |
| `examples/text-utils` | tam özellik: üç tool, argüman doğrulama + tool-önekli hata sözleşmesi, JSON string çözümleme/kodlama, UTF-8 skaler-farkında `reverse` | `artifact/text-utils.wasm` (13.4 KiB) |

Her örnek bağımsız cargo projesidir (boş `[workspace]`; sıfır bağımlılık)
ve `artifact/<ad>.wasm` **commit edilir** (karar: ikililer küçük ve
offline host uyum testi değerli — `examples/*/README.md`).

Ortak derleme: `powershell -File examples\build-all.ps1` (repo kökünden;
CARGO_HOME walk-up + GNU ortamı + `rustup target add` + üç derleme +
artifact kopyası).

Host uyum testi: `crates/hermes-plugins/tests/examples_compat.rs`
(`--features wasm`): üç ikiliyi gerçek hosta yükler, **gerçek manifest
dosyalarını** ayrıştırır, import'lu modül yüklemesini (greeter) ve hata
zarfı sözleşmesini (text-utils) doğrular — 3 test. İkili yoksa
gerekçeli SKIP (CI dostu).

## 10. CI / çevre notları

- `rustup target add wasm32-unknown-unknown` gereklidir (CI'da bir kez);
  hermes testleri **offline** kalmalıdır — örnek ikilileri commitli
  olduğu için test derlemesi ağ istemez.
- Örnekler workspace DIŞINDADIR: kök `cargo test` onları derlemez;
  derleme yalnız `build-all.ps1` ya da örnek dizinindeki cargo ile.
- Native unit testler (`cargo test` örnek dizininde) host hedefte
  koşar: echo 6, greeter 6, text-utils 12 test.

## 11. Bilinen sınırlar (v0, bilinçli)

- Misafir JSON çözümleyicileri tam Unicode değildir: `\uXXXX` reddedilir
  (net hata); istekler pratikte ASCII-uyumlu taşır.
- `tools()` şemaları JSON Schema (2020-12) `type`/`required`/`properties`
  taşır; host doğrulama yapmaz — sözleşme misafirdedir (model görebilir).
- `new` şablonu tek tool'luk iskelet üretir; çok tool için `templates`
  renderer'ları elle genişletilir.
