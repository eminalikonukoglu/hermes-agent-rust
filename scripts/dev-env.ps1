# HERMES RUST — yerel geliştirme ortamı (Windows, MSVC link.exe'siz makineler)
#
# Kullanım (PowerShell):
#   . .\scripts\dev-env.ps1
#   cargo test --workspace
#
# Ne yapar:
# - rust-toolchain.toml "stable" (MSVC) pinini bu oturum için override eder ve
#   GNU toolchain'e geçer (link.exe'siz makinelerde tek çalışan zincir).
# - GNU zincirinin self-contained dizinini PATH'e koyar; makinede portable
#   MinGW (as.exe'li) varsa onu öne alır — dlltool raw-dylib import'ları için
#   as.exe GEREKLİDİR (bkz. crates/hermes-skills/Cargo.toml pini notları).

$env:RUSTUP_TOOLCHAIN = "stable-x86_64-pc-windows-gnu"

$gnuSelfContained = "$env:USERPROFILE\.rustup\toolchains\stable-x86_64-pc-windows-gnu\lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained"

# Portable MinGW konumları (sırayla denenir); as.exe bulunduran ilk dizin öne alınır.
$candidates = @(
    "$env:LOCALAPPDATA\hermes-rust-toolchain\mingw64\bin",
    "$env:LOCALAPPDATA\Temp\opencode\mingw\mingw64\bin"
)

$mingwBin = $candidates | Where-Object { Test-Path (Join-Path $_ "as.exe") } | Select-Object -First 1

if ($mingwBin) {
    $env:PATH = "$mingwBin;$gnuSelfContained;$env:PATH"
    Write-Host "dev-env: MinGW bulundu -> $mingwBin"
} else {
    $env:PATH = "$gnuSelfContained;$env:PATH"
    Write-Warning "dev-env: portable MinGW (as.exe) bulunamadi; raw-dylib import'lu crate'ler (getrandom>=0.4, windows-sys>=0.61) link EDILEMEZ. cargo check calisir, cargo test LINK HATASI verir."
}

Write-Host "dev-env: RUSTUP_TOOLCHAIN=$env:RUSTUP_TOOLCHAIN"
