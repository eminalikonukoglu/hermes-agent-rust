# example-greeter — host import yüzeyine giriş (Rust → wasm32)

`echo` minimal örneğinin üzerine **host import yüzeyini** ekler:
`greet` tool'u mesajını `hermes:plugin.log` import'uyla host'a yazar.

## Neden bu import "izin gerektirmez"?

ABI'deki üç host import'unun yetki tablosu
(`crates/hermes-plugins/src/wasm.rs` doc + docs/17):

| Import | Şart | Anlam |
| ------ | ---- | ----- |
| `hermes:plugin.log(p, l)` | her zaman | güvenli kanal: çıktı host'a gider, ambient yetki TAŞIMAZ |
| `hermes:net.request(...)` | `permissions.network = true` | izin yoksa modül YÜKLENMEZ (MissingImport) |
| `hermes:fs.access(...)` | `permissions.filesystem = true` | izin yoksa modül YÜKLENMEZ (MissingImport) |

Greeter'ın manifest'i izin BEYAN ETMEZ (deny-by-default başlangıcı);
log kullanımı bu beyansız meşrudur. Ağ/dosya işleyen gerçek bir
plugin için: beyan (manifest) → politika (gömücü egress/allowlist) →
köprü (HostBridge — varsayılanı her şeyi reddeder) zinciri zorunludur.

Rust tarafında import beyanı:

```rust
#[link(wasm_import_module = "hermes:plugin")]
extern "C" {
    fn log(ptr: i32, len: i32);
}
```

## Derleme

```powershell
powershell -File examples\build-all.ps1     # repo kökünden, tüm örnekler
# ya da yalnız bu örnek:
Set-Location examples\greeter
rustup target add wasm32-unknown-unknown
cargo build --release --target wasm32-unknown-unknown
Copy-Item target\wasm32-unknown-unknown\release\example_greeter.wasm artifact\greeter.wasm
```

## Karar: `artifact/greeter.wasm` commit EDİLİR

`examples/echo` ile aynı gerekçe: küçük ikili; host uyum testinin
(`tests/examples_compat.rs`) offline koşmasını sağlar. İkili
yoksa/eskiyse test gerekçeli SKIP eder.

## Testler

- `cargo test` (host target): tarama/zarf/log kompozisyon unit
  testleri.
- `cargo test -p hermes-plugins --features wasm`: gerçek ikili host'a
  yüklenir; `greet` çağrısı hem başarı hem hata sözleşmesini doğrular
  (bu örnek compat hattının GENİŞLETİLMİŞ hâlidir — import'lu modül
  yüklemesi yeni kapıyı test eder).

## Kurulum

```powershell
hermes plugin install examples\greeter\hermes-plugin.toml
```
