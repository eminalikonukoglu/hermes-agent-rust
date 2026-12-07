# ivmeX credential store → HERMES_GLM_API_KEY köprüsü.
#
# ivmeX (`ivme`) uygulaması "genel" sağlayıcısının OAuth kimliğini kendi
# credential store'unda tutar ve gerektiğinde yeniler. Bu betik aktif
# "genel" credential'ının erişim token'ını okur ve stdout'a YAZAR.
# Token değerini dosyaya yazma, log'a basma; yalnız env'e aktar.
#
# Kullanım:
#   $env:HERMES_GLM_API_KEY = .\scripts\ivme-token.ps1
#
# # Hata durumunda $null döner ve stderr'e neden yazar.

$ErrorActionPreference = "Stop"

$ivmeCmd = Get-Command ivme -ErrorAction SilentlyContinue
if (-not $ivmeCmd) {
    $localIvme = Join-Path $env:LOCALAPPDATA "ivmeX\cli\ivme.exe"
    if (Test-Path $localIvme) { $ivmeCmd = $localIvme }
}
if (-not $ivmeCmd) {
    Write-Error "ivme CLI bulunamadı (PATH veya %LOCALAPPDATA%\ivmeX\cli)"
    exit 1
}

$raw = & $ivmeCmd auth export 2>$null
if (-not $raw) {
    Write-Error "ivme auth export boş döndü"
    exit 1
}

$creds = $raw | ConvertFrom-Json
$cred = $creds | Where-Object { $_.integrationID -eq "genel" -and $_.active } | Select-Object -First 1
if (-not $cred) {
    Write-Error "aktif 'genel' credential bulunamadı (ivme auth list ile doğrula)"
    exit 1
}

$value = $cred.value.access
if (-not $value) {
    Write-Error "credential'da access token alanı boş"
    exit 1
}

return $value
