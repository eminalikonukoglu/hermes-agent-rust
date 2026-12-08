# Örnek plugin'i wasm32-unknown-unknown hedefine derler ve artifact/echo.wasm
# olarak kopyalar. Host compat testi (tests/example_plugin_compat.rs) bu
# ikiliyi yükler; ikili yoksa test gerekçeli SKIP eder (bkz. README.md).
#
# Kullanım:  powershell -File build-wasm.ps1
# Ortam: betik repo kökündeki .cargo-home'u ve GNU toolchain PATH'ini
#        kendisi kurar (MSVC link.exe bu ortamda yoktur).

$ErrorActionPreference = "Stop"
$here = Split-Path -Parent $MyInvocation.MyCommand.Path

# Repo kökünü yukarı doğru ara (.cargo-home taşıyıcısı).
$root = $here
while ($root -and -not (Test-Path (Join-Path $root ".cargo-home"))) {
    $parent = Split-Path -Parent $root
    if ($parent -eq $root) { $root = $null; break }
    $root = $parent
}
if ($root) {
    $env:CARGO_HOME = Join-Path $root ".cargo-home"
} else {
    Write-Warning "Repo kökündeki .cargo-home bulunamadı; mevcut CARGO_HOME kullanılacak."
}
$env:RUSTUP_TOOLCHAIN = "stable-x86_64-pc-windows-gnu"
$env:PATH = "$env:LOCALAPPDATA\hermes-rust-toolchain\mingw64\bin;$env:USERPROFILE\.rustup\toolchains\stable-x86_64-pc-windows-gnu\lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained;$env:PATH"

Set-Location $here
Write-Host "== wasm32 hedefi denetleniyor =="
rustup target add wasm32-unknown-unknown
if ($LASTEXITCODE -ne 0) { throw "rustup target add başarısız (exit $LASTEXITCODE)" }

Write-Host "== örnek plugin derleniyor (release, wasm32-unknown-unknown) =="
cargo build --release --target wasm32-unknown-unknown
if ($LASTEXITCODE -ne 0) { throw "cargo build başarısız (exit $LASTEXITCODE)" }

$src = Join-Path $here "target\wasm32-unknown-unknown\release\echo_plugin.wasm"
if (-not (Test-Path $src)) { throw "wasm çıktısı bulunamadı: $src" }

$dstDir = Join-Path $here "artifact"
New-Item -ItemType Directory -Force -Path $dstDir | Out-Null
$dst = Join-Path $dstDir "echo.wasm"
Copy-Item $src $dst -Force

# Boyut raporu: artifact commit kararının (küçük ikili) göstergesi.
"OK: {0} ({1} bayt)" -f $dst, (Get-Item $dst).Length
