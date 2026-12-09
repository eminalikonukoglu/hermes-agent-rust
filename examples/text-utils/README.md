# example-text-utils — tam özellikli örnek plugin (Rust → wasm32)

Üç tool ile **argüman doğrulama + hata sözleşmesi** örneği. Aile:
`echo` (minimal) → `greeter` (import yüzeyi) → `text-utils` (bu).

## Tool sözleşmeleri

| Tool | Girdi | Çıktı zarfı |
| ---- | ----- | ----------- |
| `word-count` | `text` string (zorunlu; boş olabilir) | `{"chars":N,"lines":N,"words":N}` |
| `slugify` | `text` + `separator` opsiyonel (1-4 basit ASCII; varsayılan `-`) | `{"slug":"…"}` |
| `reverse` | `text` string | `{"reversed":"…"}` (UTF-8 skaler-farkında) |

## Hata sözleşmesi (ana ders)

Her doğrulama hatası model-görür hata zarfıyla döner — akış düşmez,
sessiz varsayılan yoktur:

```json
{"ok":false,"error":"word-count: 'text' üyesi (string) zorunlu; örnek: {'text':'merhaba'}"}
```

Kurallar (yeni plugin yazarken de uyulur):

1. Hata metni `<tool>: <neden>` ile başlar (hangi tool'un ret ettiği
   belli olur; birden çok plugin'in tool'ları aynı arama alanında
   yaşayabilir).
2. Hangi üyenin/lan tipin hatalı olduğu söylenir + düzeltme örneği.
3. Hata metni tırnak (`"`) ve ters-bölü (`\`) TAŞIMAZ — yanıt zarfına
   ham gömülür; bu karakterler zarfı bozar.
4. Sınırlar belgelenir: çözülen metin 4 KiB; slug 64 bayt;
   `\uXXXX` çözümlenmez (net ret, sessiz bozulma yok).

## Derleme

```powershell
powershell -File examples\build-all.ps1     # repo kökünden, tüm örnekler
# ya da yalnız bu örnek:
Set-Location examples\text-utils
rustup target add wasm32-unknown-unknown
cargo build --release --target wasm32-unknown-unknown
Copy-Item target\wasm32-unknown-unknown\release\example_text_utils.wasm artifact\text-utils.wasm
```

## Karar: `artifact/text-utils.wasm` commit EDİLİR

`examples/echo` ile aynı gerekçe (küçük ikili; offline compat testi).

## Testler

- `cargo test` (host target): kaçış çözümleme/kodlama, UTF-8 skaler
  sayımı/ters çevirme, slug kuralları, zarf biçimleri.
- `cargo test -p hermes-plugins --features wasm`: gerçek ikili host'a
  yüklenir; `word-count` çağrısı başarı + hata sözleşmesini doğrular
  (skip-if-artifact-yok korunur).

## Kurulum

```powershell
hermes plugin install examples\text-utils\hermes-plugin.toml
```
