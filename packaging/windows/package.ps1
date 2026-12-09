#Requires -Version 5.1
<#
.SYNOPSIS
    HERMES Windows zip paketleyicisi: release ikilisi + örnek config +
    kurulum README'si + SHA-256 checksum'ları + manifest listesi.

.DESCRIPTION
    `cargo build --release` SONRASINDA koşulur (ikiliyi DERLEMEZ; derleme
    zinciri scripts/release.ps1'in işidir — tek sorumluluk ilkesi). Çıktı
    dizini varsayılan `target/dist` altındadır; `target/` zaten .gitignore
   'da olduğu için paket çıktıları repoya sızamaz.

    Üretilen zip yapısı:
      hermes-<sürüm>-<tag>.zip
      ├─ hermes.exe
      ├─ hermes.toml.example
      ├─ INSTALL.txt
      ├─ LICENSE
      ├─ MANIFEST.txt      (dosya listesi: ad;bayt;sha256 + derleme bağlamı)
      └─ SHA256SUMS.txt    (coreutils sha256sum uyumlu `hash  dosya` satırları)

    Zip'in kendi hash'i ayrı bir yan dosyaya yazılır:
      hermes-<sürüm>-<tag>.zip.sha256  (`<hash>  <zip-adı>` tek satır)

    Çıkış kodları: 0 başarılı, 1 önkoşul hatası (ikili/girdi yok), 2 dosya
    erişim/paketleme hatası.

.PARAMETER RepoRoot
    Workspace kökü; varsayılan betiğin iki üst dizini (packaging/windows/ → kök).

.PARAMETER Binary
    Paketlenecek release ikilisi; varsayılan `<RepoRoot>\target\release\hermes.exe`.

.PARAMETER OutDir
    Çıktı dizini; varsayılan `<RepoRoot>\target\dist`.

.PARAMETER Tag
    Zip adındaki platform etiketi; varsayılan `windows-x86_64`. (Yerel derleme
    GNU zinciriyledir; CI'da MSVC ikilisi paketlenirse `-Tag windows-x86_64-msvc`
    geçilebilir — bkz. docs/release-ci-taslak.md.)

.EXAMPLE
    .\package.ps1
    .\package.ps1 -Tag windows-x86_64-msvc -OutDir D:\paketler
#>
[CmdletBinding()]
param(
    [string]$RepoRoot = "",
    [string]$Binary = "",
    [string]$OutDir = "",
    [string]$Tag = "windows-x86_64"
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

function Write-Fail([string]$Message, [int]$Code) {
    # Write-Error yerine Write-Host: çağıran oturum EAP='Stop' ile
    # dot-source ettiğinde Write-Error terminating exception'a dönüşür ve
    # exit kodu yutulur. El ile basıp doğrudan çıkmak öngörülebilir.
    Write-Host "HATA: $Message" -ForegroundColor Red
    exit $Code
}

# --- Yol çözümleme ----------------------------------------------------------
# NOT: varsayılanlar param bildiriminde DEĞİL, burada hesaplanır — PS 5.1'de
# $PSScriptRoot param varsayılan ifadesinde boş gelebiliyor (-File koşumunda
# gerçek koşumda yakalanan hata).
if (-not $RepoRoot) { $RepoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot) }
if (-not $Binary) { $Binary = Join-Path $RepoRoot "target\release\hermes.exe" }
if (-not $OutDir) { $OutDir = Join-Path $RepoRoot "target\dist" }
$CargoToml = Join-Path $RepoRoot "Cargo.toml"
$ConfigExample = Join-Path $RepoRoot "hermes.toml.example"
$InstallReadme = Join-Path $PSScriptRoot "INSTALL.txt"
$License = Join-Path $RepoRoot "LICENSE"

foreach ($required in @(@($Binary, "release ikilisi"), @($CargoToml, "kök Cargo.toml"),
        @($ConfigExample, "hermes.toml.example"), @($InstallReadme, "INSTALL.txt"),
        @($License, "LICENSE"))) {
    if (-not (Test-Path $required[0])) {
        Write-Fail ("önkoşul eksik: {0} ({1}) bulunamadı. `cargo build --release` koşturdunuz mu?" -f $required[1], $required[0]) 1
    }
}

# --- Sürüm: kök Cargo.toml [workspace.package] satırından (cargo çağrısı
# YAPILMAZ — hedef/dotnet kilidi ve log disiplini paketleyiciyi ilgilendirmez).
$version = "0.0.0-unknown"
foreach ($line in Get-Content $CargoToml) {
    if ($line -match '^\s*version\s*=\s*"([^"]+)"\s*$') {
        $version = $Matches[1]
        break
    }
}
if ($version -eq "0.0.0-unknown") {
    Write-Fail "kök Cargo.toml'da [workspace.package] version satırı çözülemedi: $CargoToml" 1
}

# --- Derleme bağlamı: git rev (varsa; işlemsel bilgi, hata değil).
$gitRev = "bilinmiyor"
try {
    $rev = (& git -C $RepoRoot rev-parse --short HEAD 2>$null)
    if ($LASTEXITCODE -eq 0 -and $rev) { $gitRev = $rev.Trim() }
} catch {
    # git yoksa/çalışmazsa manifest "bilinmiyor" taşır.
}

$zipName = "hermes-$version-$Tag.zip"
$stage = Join-Path $OutDir ("stage-" + $PID)

Write-Host "== HERMES Windows paketleme =="
Write-Host " kök        : $RepoRoot"
Write-Host " ikili      : $Binary"
Write-Host " sürüm      : $version"
Write-Host " git        : $gitRev"
Write-Host " stage      : $stage"
Write-Host " zip        : $zipName"

try {
    if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
    New-Item -ItemType Directory -Path $stage -Force | Out-Null
} catch {
    Write-Fail "stage dizini hazırlanamadı ($stage): $($_.Exception.Message)" 2
}

# --- İçerik kopyalama --------------------------------------------------------
$payload = @(
    @{ Source = $Binary; Name = "hermes.exe" },
    @{ Source = $ConfigExample; Name = "hermes.toml.example" },
    @{ Source = $InstallReadme; Name = "INSTALL.txt" },
    @{ Source = $License; Name = "LICENSE" }
)
foreach ($item in $payload) {
    Copy-Item -LiteralPath $item.Source -Destination (Join-Path $stage $item.Name) -Force
}

# --- SHA-256 + manifest ------------------------------------------------------
$entries = @()
foreach ($item in $payload) {
    $path = Join-Path $stage $item.Name
    $hash = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLower()
    $entries += [pscustomobject]@{
        Name   = $item.Name
        Bytes  = (Get-Item -LiteralPath $path).Length
        Sha256 = $hash
    }
}

$stamp = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
$manifestLines = @(
    "HERMES RUST paket manifesti",
    "surum        : $version",
    "platform     : $Tag",
    "uretim (UTC) : $stamp",
    "git rev      : $gitRev",
    "not          : binary release profili; api_key_env ADI alir, degeri almaz",
    "dosyalar (ad;bayt;sha256):"
)
$manifestLines += ($entries | ForEach-Object { "{0};{1};{2}" -f $_.Name, $_.Bytes, $_.Sha256 })
$manifestPath = Join-Path $stage "MANIFEST.txt"
$manifestLines | Set-Content -Path $manifestPath -Encoding UTF8

# sha256sum uyumlu iki boşluklu ayraç (`<hash>  <ad>`); kendi kendini kapsamaz
# (tavuk-yumurta döngüsü), MANIFEST içindeki hash'ler referanstır.
$sumsPath = Join-Path $stage "SHA256SUMS.txt"
($entries | ForEach-Object { "{0}  {1}" -f $_.Sha256, $_.Name }) |
    Set-Content -Path $sumsPath -Encoding UTF8

# --- Zip üretimi -------------------------------------------------------------
$zipPath = Join-Path $OutDir $zipName
try {
    if (Test-Path $zipPath) { Remove-Item $zipPath -Force }
    Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $zipPath -Force
} catch {
    Write-Fail "zip yazılamadı ($zipPath): $($_.Exception.Message)" 2
}

# Zip'in kendi hash'i, zip'in YANINA ayrı bir `<zip-adı>.sha256` dosyası
# olarak yazılır (stage silinir; hash kaybolmasın — imza sonrası
# karşılaştırma için standart yan-dosya kalıbı).
$zipHash = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLower()
$zipHashPath = Join-Path $OutDir "$zipName.sha256"
Set-Content -Path $zipHashPath -Value "$zipHash  $zipName" -Encoding UTF8

# --- Özet tablo --------------------------------------------------------------
$zipSize = (Get-Item -LiteralPath $zipPath).Length
$summary = $entries + [pscustomobject]@{ Name = "$zipName"; Bytes = $zipSize; Sha256 = $zipHash }
$summary | Format-Table Name, Bytes, Sha256 -AutoSize | Out-String | Write-Host
Write-Host "paket hazır: $zipPath"
Write-Host "zip hash yanı: $zipHashPath"
Write-Host "stage temizleniyor..."
Remove-Item $stage -Recurse -Force
exit 0
