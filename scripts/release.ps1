#Requires -Version 5.1
<#
.SYNOPSIS
    HERMES uçtan uca release boru hattı: clean → build --release → test →
    smoke → package → özet tablo.

.DESCRIPTION
    Yayın öncesi tek komutluk doğrulama hattı (EKSIKLER-FAZ5 §K). Her adım
    kendi log dosyasına yazılır (release-pipeline-logs/<adım>.log — repo
    kökünde, `*.log` zaten .gitignore'da) ve bir adım başarısız olursa boru
    hattı o anda durur, hatanın son 30 satırı ekrana basılır.

    *> LOG DİSİPLİNİ: betik, TÜM uzun cargo komutlarını `*> dosya` ile
    DOSYAYA yönlendirir; pipe'a (| Select-String vb.) BAĞLAMAZ. Oturum turu
    kapandığında pipe okuyucusu ölür ve stdout buffer dolup komut sonsuza dek
    bloke olur (Phase 4'ün üç donmasının kök nedeni).

    Araç zinciri: scripts/dev-env.ps1 dot-source edilir (GNU toolchain +
    MinGW PATH). CARGO_HOME çağıranın ortamından miras kalır; betik dokunmaz.

    Adımlar:
      1. precheck  — cargo/toolchain envanteri (hızlı, koşumsuz)
      2. clean     — cargo clean                (-SkipClean ile atlanır)
      3. build     — cargo build --release
      4. test      — cargo test --workspace     (-SkipTest ile atlanır;
                     debug profilde 34 crate'in tam test seti koşar;
                     release_smoke testleri release ikilisi VARSA koşar,
                     yoksa kendi SKIP satırını basar)
      5. smoke     — cargo test -p hermes-runtime --test release_smoke
                                                (-SkipSmoke ile atlanır)
      6. package   — packaging/windows/package.ps1 (-SkipPackage ile atlanır)
      7. summary   — adım süre tablosu (log dosyası YAZMAZ; ekrana basar)

    Çıkış kodları: 0 başarılı, 1 başarısız adım (hangi adım + log yolu
    raporlanır), 2 önkoşul hatası.

.PARAMETER SkipClean
    `cargo clean` adımını atla (artımlı derlemeyle hızlı deneme için).

.PARAMETER SkipTest
    Tam workspace test adımını atla (yalnız build+smoke+package).

.PARAMETER SkipSmoke
    Release smoke suit adımını atla.

.PARAMETER SkipPackage
    Zip paketleme adımını atla.

.PARAMETER OutDir
    package adımına geçilecek çıktı dizini; boşsa betik varsayılanı kullanılır
    (<repo>\target\dist).

.PARAMETER Tag
    package adımına geçilecek platform etiketi; varsayılan windows-x86_64
    (yerel GNU zinciri; CI'da MSVC ikilisi için windows-x86_64-msvc).

.EXAMPLE
    .\scripts\release.ps1
    .\scripts\release.ps1 -SkipClean -SkipTest    # hızlı yeniden paketleme
#>
[CmdletBinding()]
param(
    [switch]$SkipClean,
    [switch]$SkipTest,
    [switch]$SkipSmoke,
    [switch]$SkipPackage,
    [string]$OutDir = "",
    [string]$Tag = "windows-x86_64"
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$RepoRoot = Split-Path -Parent $PSScriptRoot
# Log dizini target/ DIŞINDA olmalı: clean adımı `cargo clean` tüm target/
# sildiğinde, o adımın kendi `*>` yönlendirmesiyle AÇIK tuttuğu log dosyasını
# da silmeye çalışır → Windows os error 32 (dosya başka işlem tarafından
# kullanılıyor) ve boru hattı clean'de ölür. Repo kökündeki ayrı dizin
# (`*.log` .gitignore'da) hem temizlikten muaf hem sürüm kontrolü dışıdır.
$LogDir = Join-Path $RepoRoot "release-pipeline-logs"

function Write-Fail([string]$Message, [int]$Code) {
    # Bilinçli tercih: Write-Error KULLANILMAZ — betik $ErrorActionPreference
    # 'Stop' ile koşar ve Write-Error o modda terminating exception'a dönüşüp
    # exit kodunu yutar (çıta hatası "exit 2" yerine yığın iziyle biter).
    # Ekrana el ile basıp doğrudan süreç çıkışına geçeriz.
    Write-Host "HATA: $Message" -ForegroundColor Red
    exit $Code
}

# Araç zinciri: GNU + MinGW PATH (dot-source idempotent; uyarıları akar).
. (Join-Path $PSScriptRoot "dev-env.ps1")

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-Fail "cargo PATH'te yok; dev-env.ps1 çıktısını kontrol edin." 2
}

New-Item -ItemType Directory -Path $LogDir -Force | Out-Null

# Adım yürütücüsü: scriptblock'un TÜM akışlarını log'a yönlendirir (*>
# disiplini), başarısızlıkta log kuyruğunu basar ve boru hattını durdurur.
$rows = @()

function Invoke-Step([string]$Name, [scriptblock]$Action) {
    $log = Join-Path $LogDir "$Name.log"
    Write-Host "== adım: $Name =="
    Write-Host "   log: $log"
    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    try {
        # PS 5.1 patolojisi: $ErrorActionPreference='Stop' iken native
        # stderr satırları (*> yönlendirmesinde bile) ErrorRecord'a dönüşür
        # ve İLK satırda terminating exception yaratır ("Compiling ..." =
        # adım ölümü). Yerel EAP düşürülür; başarı kararı YALNIZ
        # $LASTEXITCODE'dan verilir (*> log disiplini korunur).
        $prevEap = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        & $Action *> $log
        $ErrorActionPreference = $prevEap
    } catch {
        # Scriptblock içinden yükselen terminating istisna (ör. çağrılan
        # betiğin kendi Write-Error'ı) da adım başarısızlığı sayılır.
        $watch.Stop()
        ("İSTİSNA: {0}" -f $_.Exception.Message) | Add-Content -Path $log
        Write-Host "   HATA: adım '$Name' istisna ile kesildi; logun son 30 satırı:"
        Get-Content $log -Tail 30
        Write-Host "--"
        Write-Fail "boru hattı '$Name' adımında durdu (tam log: $log)" 1
    }
    $code = $LASTEXITCODE
    $watch.Stop()
    if ($code -ne 0) {
        Write-Host "   HATA: adım '$Name' exit=$code; logun son 30 satırı:"
        Get-Content $log -Tail 30
        Write-Host "--"
        Write-Fail "boru hattı '$Name' adımında durdu (tam log: $log)" 1
    }
    Write-Host ("   tamam ({0:N0} sn)" -f $watch.Elapsed.TotalSeconds)
    return [pscustomobject]@{
        Adim   = $Name
        SureSn = [int][math]::Round($watch.Elapsed.TotalSeconds)
        Sonuc  = "ok"
        Log    = $log
    }
}

# --- 1) precheck: ortam envanteri (koşumsuz; log hızlı dolar) ---------------
$rows += Invoke-Step "precheck" {
    cargo --version
    rustc --version
    rustup show active-toolchain
    cargo -vV
    Write-Host "RUSTUP_TOOLCHAIN=$env:RUSTUP_TOOLCHAIN"
    Write-Host "CARGO_HOME=$env:CARGO_HOME"
}

# --- 2) clean ----------------------------------------------------------------
if (-not $SkipClean) {
    $rows += Invoke-Step "clean" { cargo clean }
} else {
    Write-Host "== adım: clean (atlandı) =="
    $rows += [pscustomobject]@{ Adim = "clean"; SureSn = 0; Sonuc = "atlandı"; Log = "-" }
}

# --- 3) build --release --------------------------------------------------------
# NOT: workspace geneli; ikili target/release/hermes.exe'e düşer. thin-LTO +
# codegen-units=1 nedeniyle soğuk derleme uzundur — sabır: betik foreground
# koşar, kill ETMEYİN (Phase 4 dersi).
$rows += Invoke-Step "build" { cargo build --release }

# --- 4) tam workspace test (debug profili) -----------------------------------
if (-not $SkipTest) {
    $rows += Invoke-Step "test" { cargo test --workspace }
} else {
    Write-Host "== adım: test (atlandı) =="
    $rows += [pscustomobject]@{ Adim = "test"; SureSn = 0; Sonuc = "atlandı"; Log = "-" }
}

# --- 5) release smoke suit ----------------------------------------------------
# Release ikilisi bu adımda kesin var (adım 3). -SkipClean artımlı koşumda
# ikili yoksa suit kendi SKIP satırlarıyla yeşil çıkar (CI/debug davranışı).
if (-not $SkipSmoke) {
    $rows += Invoke-Step "smoke" {
        cargo test -p hermes-runtime --test release_smoke
    }
} else {
    Write-Host "== adım: smoke (atlandı) =="
    $rows += [pscustomobject]@{ Adim = "smoke"; SureSn = 0; Sonuc = "atlandı"; Log = "-" }
}

# --- 6) paketleme ---------------------------------------------------------------
if (-not $SkipPackage) {
    # Hashtable splat ZORUNLU: PS 5.1'de dizi-splat'taki "-Param" dizeleri
    # param adı SAYILMAZ, pozisyonel bağlanır (gerçek koşumda yakalandı:
    # package.ps1 "-RepoRoot" değerini yol sandı).
    $packageArgs = @{ RepoRoot = $RepoRoot; Tag = $Tag }
    if ($OutDir) { $packageArgs.OutDir = $OutDir }
    $rows += Invoke-Step "package" {
        & (Join-Path $RepoRoot "packaging\windows\package.ps1") @packageArgs
    }
    # Invoke-Step içindeki son native komut package.ps1 DEĞİLDİR (PS betiği):
    # $LASTEXITCODE eski kalabilir — bu yüzden betik çıkışı doğrudan burada
    # doğrulanır (zip var mı?).
    $expectedZip = Join-Path (Join-Path $RepoRoot "target\dist") "*hermes-*$Tag.zip"
    if (-not (Get-Item $expectedZip -ErrorAction SilentlyContinue)) {
        Write-Fail "paketleme adımı zip üretmedi: $expectedZip" 1
    }
} else {
    Write-Host "== adım: package (atlandı) =="
    $rows += [pscustomobject]@{ Adim = "package"; SureSn = 0; Sonuc = "atlandı"; Log = "-" }
}

# --- 7) özet tablo -----------------------------------------------------------
Write-Host ""
Write-Host "=== RELEASE BORU HATTI ÖZETİ ==="
$rows | Format-Table Adim, SureSn, Sonuc, Log -AutoSize | Out-String | Write-Host
$distDir = if ($OutDir) { $OutDir } else { Join-Path $RepoRoot "target\dist" }
if (-not $SkipPackage) {
    Write-Host "çıkış paketi: $distDir"
}
Write-Host "boru hattı tamam."
exit 0
