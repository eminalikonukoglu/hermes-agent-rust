# echo-plugin — Tool ABI v0 örnek plugin (Rust → wasm32)

Bu proje HERMES workspace'inin **dışında** duran bağımsız bir cargo
projesidir (`[workspace]` tablosu boştur) ve plugin yazarının
" sıfır bağımlılıkla Tool ABI v0 uyumlu WASM plugin" hikâyesini
gösterir. Kaynak: `crates/hermes-plugins/src/wasm.rs` modül doc'u.

## Yeniden derleme

```powershell
# Ortam (MSVC link.exe yok — GNU toolchain PATH'ten gelir):
$env:CARGO_HOME = "<repo-kök>\.cargo-home"        # ya da betik kendi bulur
$env:RUSTUP_TOOLCHAIN = "stable-x86_64-pc-windows-gnu"
$env:PATH = "$env:LOCALAPPDATA\hermes-rust-toolchain\mingw64\bin;..."

.\build-wasm.ps1        # rustup target add wasm32-unknown-unknown + build + kopya
```

Betiğin çıktısı: `artifact/echo.wasm` (host uyum testinin yüklediği
ikili). Betik, repo kökünü yukarı doğru arayıp `.cargo-home`'u kendisi
ayarlar; ağ gerektiren tek adım `rustup target add`'dir (araç zinciri
indirmesi serbesttir — hermes testleri offline kalır).

## Karar: `artifact/echo.wasm` commit EDİLİR

Gerekçe: misafir `no_std` + sıfır bağımlılık olduğundan ikili birkaç
KB'de kalır; Phase 4 kuralı ("büyük ikililer commit'e girmez") söz
konusu değildir. Commit edilmesi, host compat testinin
(`tests/example_plugin_compat.rs`) **offline** her ortamda koşmasını
sağlar. Ikili eski/uyumsuzsa test kendi `SKIP` yoluna düşer ve
yeniden derlemeyi isterir; böylece "commit'li ikili eskir" riski de
gözle görülür biçimde ele alınır.

Ikili commit edilmemişse (ör. temiz checkout'ta silinmişse) test,
gerekçeli mesajla nazikçe SKIP eder — hata sayılmaz.

## Testler

- `cargo test` (host target): ABI tarama/zarf işlevlerinin unit
  testleri — örnek plugin'in kendi kalite kapısı.
- `cargo test -p hermes-plugins --features wasm`: gerçek ikilinin
  host'a yüklenip tool çağrısı döngüsünden geçmesi (compat testi).
