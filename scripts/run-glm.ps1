# GLM ("genel") profiliyle hermes'i canlı çalıştırır.
#
# Kullanım:
#   .\scripts\run-glm.ps1 run "README'deki amacı tek cümleyle özetle"
#   .\scripts\run-glm.ps1 models
#
# Ne yapar:
# 1) scripts/dev-env.ps1'i yükler (Windows GNU toolchain ayarı).
# 2) scripts/ivme-token.ps1 ile ivmeX credential store'undan token alır
#    ve HERMES_GLM_API_KEY env'ine koyar (asla dosyaya yazmaz).
# 3) `cargo run -p hermes-runtime --bin hermes -- <argümanlar>` çalıştırır;
#    CWD'de hermes.toml varsa kullanılır (örnek: hermes.toml.example).

$ErrorActionPreference = "Stop"

$scriptRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
$repoRoot = Split-Path -Parent $scriptRoot

. (Join-Path $scriptRoot "dev-env.ps1")

$env:HERMES_GLM_API_KEY = & (Join-Path $scriptRoot "ivme-token.ps1")
if (-not $env:HERMES_GLM_API_KEY) {
    Write-Error "GLM token alınamadı; ivme auth list çıktısını doğrula"
    exit 1
}

Push-Location $repoRoot
try {
    cargo run -p hermes-runtime --bin hermes -- @args
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}
finally {
    Pop-Location
}
