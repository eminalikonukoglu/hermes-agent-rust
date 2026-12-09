# example-echo — Tool ABI v0 minimal örnek plugin (Rust → wasm32)

`examples` ailesinin "hello world"ü: **hiçbir host import'u beyan
etmeyen**, tek `echo` tool'u olan WASM plugin'i. Aile diğer üyeleri:

- `examples/greeter` — host import yüzeyine giriş (`hermes:plugin.log`).
- `examples/text-utils` — tam özellik: argüman doğrulama + hata sözleşmesi.

Tam walkthrough: `docs/17-plugin-sdk.md`; ABI sözleşmesi:
`crates/hermes-plugins/src/wasm.rs` modül doc'u.

## Derleme

```powershell
# Repo kökünden:
powershell -File examples\build-all.ps1
# ya da yalnız bu örnek:
Set-Location examples\echo
rustup target add wasm32-unknown-unknown     # ağ erişimi gerekebilir
cargo build --release --target wasm32-unknown-unknown
Copy-Item target\wasm32-unknown-unknown\release\example_echo.wasm artifact\echo.wasm
```

## Karar: `artifact/echo.wasm` commit EDİLİR

Misafir `no_std` + sıfır bağımlılık olduğundan ikili birkaç KB'de
kalır (Phase 4 "büyük ikililer commit'e girmez" kuralı söz konusu
değildir). Commit edilmesi, host uyum testinin
(`tests/examples_compat.rs`) **offline** her ortamda koşmasını sağlar.
İkili eski/uyumsuzsa test gerekçeli SKIP eder (hata sayılmaz) ve
yeniden derlemeyi ister.

## Testler

- `cargo test` (host target): ABI tarama/zarf işlevlerinin unit
  testleri — örnek plugin'in kendi kalite kapısı.
- `cargo test -p hermes-plugins --features wasm`: gerçek ikilinin
  host'a yüklenip tool çağrısı döngüsünden geçmesi (compat testi;
  bu örnek için WAT/iç fixture testiyle aynı davranışı doğrular).

## Kurulum

```powershell
hermes plugin install examples\echo\hermes-plugin.toml
```

Manifest: `hermes-plugin.toml` — izin BEYAN ETMEZ (deny-by-default
başlangıç noktası); `tools.enabled = ["echo"]`.
