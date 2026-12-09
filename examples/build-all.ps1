# examples/ — üç örnek WASM plugin'inin ortak derleme betiği.
#
# Her örneği wasm32-unknown-unknown hedefine derler ve artifact/<ad>.wasm
# olarak kopyalar. Host uyum testleri (tests/examples_compat.rs +
# tests/example_plugin_compat.rs) bu ikilileri yükler; ikili yoksa
# testler gerekçeli SKIP eder (bkz. her örneğin README'si).
#
# Kullanım:  powershell -File examples\build-all.ps1
# Ortam: betik repo kökündeki .cargo-home'u ve GNU toolchain PATH'ini
#        kendisi kurar (MSVC link.exe bu ortamda yoktur). Ağ gerektiren
#        tek adım: rustup target add (araç zinciri indirmesi serbesttir;
#        hermes testleri offline kalır).

# NOT: $ErrorActionPreference="Stop" KULLANILMAZ — PowerShell 5.1'de
# native komut stderr'i (ör. "Blocking waiting for file lock") ErrorRecord
# olur ve script'i hatalı durdurur. Çıkış kapıları yalnız $LASTEXITCODE
# denetimidir (aşağıda her adımda).
$ErrorActionPreference = "Continue"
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

Write-Host "== wasm32 hedefi denetleniyor =="
rustup target add wasm32-unknown-unknown
if ($LASTEXITCODE -ne 0) { throw "rustup target add başarısız (exit $LASTEXITCODE)" }

# (dizin, crate adı, artifact adı) üçlüleri — cdylib çıktısı crate
# adının tire→alt-tire dönüşümüdür.
$targets = @(
    @{ dir = "echo";       crate = "example-echo";       artifact = "echo.wasm" },
    @{ dir = "greeter";    crate = "example-greeter";    artifact = "greeter.wasm" },
    @{ dir = "text-utils"; crate = "example-text-utils"; artifact = "text-utils.wasm" }
)

foreach ($target in $targets) {
    $projectDir = Join-Path $here $target.dir
    Write-Host ("== {0}: derleniyor (release, wasm32-unknown-unknown) ==" -f $target.dir)
    $logDir = "$env:LOCALAPPDATA\Temp\opencode"
    if (-not (Test-Path $logDir)) { $logDir = $env:TEMP }
    $log = Join-Path $logDir ("hermes-ex-build-{0}.log" -f $target.dir)
    Push-Location $projectDir
    try {
        cargo build --release --target wasm32-unknown-unknown *> $log
        if ($LASTEXITCODE -ne 0) {
            Get-Content $log -Tail 40
            throw ("cargo build başarısız: {0} (exit {1})" -f $target.dir, $LASTEXITCODE)
        }
        $src = Join-Path $projectDir ("target\wasm32-unknown-unknown\release\{0}.wasm" -f ($target.crate -replace '-', '_'))
        if (-not (Test-Path $src)) { throw "wasm çıktısı bulunamadı: $src" }

        $dstDir = Join-Path $projectDir "artifact"
        New-Item -ItemType Directory -Force -Path $dstDir | Out-Null
        $dst = Join-Path $dstDir $target.artifact
        Copy-Item $src $dst -Force
        ("OK: {0} ({1} bayt)" -f $dst, (Get-Item $dst).Length)
    } finally {
        Pop-Location
    }
}
