#Requires -Version 5.1
<#
.SYNOPSIS
    HERMES karşılaştırma protokolü (hermes-bench-compare/v1) tablo üreticisi.

.DESCRIPTION
    İki protokol JSON'unu (rust + python tarafı) şema kurallarına göre doğrular
    ve markdown karşılaştırma tablosu üretir. KOŞUM BU BETİĞİN İŞİ DEĞİLDİR:
    - Rust tarafı:  `hermes bench --compare-json <yol>` (veya elle protokol JSON'u)
    - Python tarafı: base-hermes koşumu MANUELDIR; sonuç aynı şemaya dökülür.
    BENCHMARKS.md §1 ilkeleri (aynı makine/model/prompt/şema) operatör sorumluluğundadır.

    Doğrulama kuralları scripts/bench-compare.schema.v1.json ile normatiftir ve
    `hermes bench --compare` (Rust okuyucusu) ile birebir aynıdır:
      1. schema alanı tam olarak "hermes-bench-compare/v1" olmalı.
      2. side alanı "rust" veya "python" olmalı.
      3. Her senaryo id/unit/samples/p50/p95/p99 taşımali; 0 < p50 <= p95 <= p99.
      4. Aynı dosyada tekrarlanan id hatadır.
      5. İki taraf arası aynı id farklı unit ile gelirse hata   (şema tutarlılığı).

    Çıkış kodları: 0 başarı, 1 doğrulama/şema hatası, 2 dosya erişim hatası.

    Sayısal sağlamlık katmanı (şemanın sayısal maddelerinin betik tarafındaki
    karşılığı; Rust okuyucuyla aynı amacı taşır):
      6. machine tablosu yoksa veya machine.os/machine.arch eksikse RED.
      7. samples tamsayı değilse RED; yüzdelikler sonlu (finite) pozitif sayı
         olmalıdır (NaN/Infinity/sıfır/negatif RED).
      8. lower_is_better verilmişse boolean, throughput_ops_per_sec verilmişse
         pozitif sayı olmalıdır (aksi RED — yön/fark kat hesabı bozulmasın).

    Kenar durumları: bir senaryo kimliği yalnız bir tarafta varsa diğer tarafın
    hücreleri 'ölçülmedi' olarak basılır (kısmi karşılaştırma geçerlidir; şema
    ihlali DEĞİLDİR — docs/16 §3.3). İki taraf arasında ortak kimlik hiç yoksa
    tablo yine üretilir ama bir UYARI basılır. -Out için üst dizin yoksa
    yazma denemesi yerine anlaşılır hata verilir (çıkış kodu 2).

.PARAMETER Rust
    Rust tarafı protokol JSON'u (`hermes bench --compare-json` çıktısı).

.PARAMETER Python
    Python (base-hermes) tarafı protokol JSON'u (manuel koşumun dökümü).

.PARAMETER Out
    Tablonun yazılacağı markdown dosyası; verilmezse stdout'a basılır.

.NOTES
    Protokol bağlamı: BENCHMARKS.md §8 (base-hermes karşılaştırma iskeleti ve
    adım listesi) + docs/16 §3 (normatif metrik kimlikleri, Python tarafının
    manuel koşum adımları, yayın disiplini). Şema: scripts/bench-compare.schema.v1.json.

    PS 5.1 uyumu: dosya UTF-8 BOM taşır (BOM'suz UTF-8'i Windows PowerShell 5.1
    ANSI sayar). 5.1'in ConvertFrom-Json'u kesirli JSON sayılarını [decimal]
    döndürür; sayısal denetimler decimal'i kabul eder (Rust okuyucuyla parite).

.EXAMPLE
    .\bench-compare.ps1 -Rust rust-side.json -Python python-side.json -Out compare-table.md

.EXAMPLE
    .\bench-compare.ps1 -Rust rust-side.json -Python python-side.json
    # -Out verilmediği için tablo stdout'a basılır.

.EXAMPLE
    .\bench-compare.ps1 -Rust rust-side.json -Python python-side.json -Out tablo.md
    # Kısmi karşılaştırma: bir kimlik yalnız bir taraftaysa öbür hücreler 'ölçülmedi'.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$Rust,

    [Parameter(Mandatory = $true)]
    [string]$Python,

    [string]$Out
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

function Write-Fail([string]$Message, [int]$Code) {
    # stderr'e tek satır + belgelenen çıkış kodu. Write-Error KULLANILMAZ:
    # $ErrorActionPreference='Stop' altında terminating exception fırlatır ve
    # `exit $Code` hiç işletilmez (çıkış kodu sözleşmesi kırılır).
    [Console]::Error.WriteLine($Message)
    exit $Code
}

function Read-ProtocolFile([string]$Path, [string]$Label) {
    if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
        Write-Fail "$Label dosyası bulunamadı: $Path" 2
    }
    try {
        $raw = Get-Content -LiteralPath $Path -Raw -ErrorAction Stop
        $json = ConvertFrom-Json -InputObject $raw -ErrorAction Stop
    }
    catch {
        Write-Fail "$Label dosyası okunamadı/JSON bozuk ($Path): $($_.Exception.Message)" 2
    }
    return , $json
}

function Get-Field([object]$Object, [string]$Name) {
    $property = $Object.PSObject.Properties[$Name]
    if ($null -eq $property) { return $null }
    return $property.Value
}

function Test-SchemaFields([object]$Side, [string]$Label) {
    $schema = Get-Field $Side 'schema'
    if ($schema -cne 'hermes-bench-compare/v1') {
        Write-Fail "${Label}: schema alanı 'hermes-bench-compare/v1' olmalı (gelen: '$schema')" 1
    }

    $sideTag = Get-Field $Side 'side'
    if ($sideTag -ne 'rust' -and $sideTag -ne 'python') {
        Write-Fail "${Label}: side alanı 'rust' veya 'python' olmalı (gelen: '$sideTag')" 1
    }

    $stamp = Get-Field $Side 'generated_at_utc'
    if ($null -eq $stamp -or $stamp -notmatch '^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}Z$') {
        Write-Fail "${Label}: generated_at_utc ISO-8601 UTC olmalı (gelen: '$stamp')" 1
    }

    $machine = Get-Field $Side 'machine'
    if ($null -eq $machine) {
        Write-Fail "${Label}: machine tablosu zorunludur (machine.os/machine.arch)" 1
    }
    if ($null -eq (Get-Field $machine 'os') -or $null -eq (Get-Field $machine 'arch')) {
        Write-Fail "${Label}: machine.os ve machine.arch zorunludur" 1
    }

    $scenarios = Get-Field $Side 'scenarios'
    if ($null -eq $scenarios -or @($scenarios).Count -lt 1) {
        Write-Fail "${Label}: scenarios en az bir kayıt taşımalı" 1
    }

    $seenIds = @{}
    foreach ($scenario in @($scenarios)) {
        $id = Get-Field $scenario 'id'
        $unit = Get-Field $scenario 'unit'
        $samples = Get-Field $scenario 'samples'
        $p50 = Get-Field $scenario 'p50'
        $p95 = Get-Field $scenario 'p95'
        $p99 = Get-Field $scenario 'p99'

        if ([string]::IsNullOrWhiteSpace([string]$id) -or [string]::IsNullOrWhiteSpace([string]$unit)) {
            Write-Fail "${Label}: senaryo id/unit boş olamaz" 1
        }
        if ($null -eq $samples) {
            Write-Fail "${Label}: '$id' samples zorunludur" 1
        }
        # PS 5.1'in ConvertFrom-Json'u tam sayıları [int]/[long], kesirli
        # sayıları [decimal] gerçekler; şema integer'ı kesirli/yazı kabul etmez.
        if (-not ($samples -is [int] -or $samples -is [long])) {
            Write-Fail "${Label}: '$id' samples tamsayı olmalı (gelen tür: $($samples.GetType().Name))" 1
        }
        if ($samples -lt 1) {
            Write-Fail "${Label}: '$id' samples >= 1 olmalı" 1
        }
        # decimal kabulü: PS 5.1'in kesirli JSON sayı gerçeklemesi (yukarıdaki not);
        # Rust okuyucusundaki "number" karşılığıdır.
        foreach ($pair in @(@('p50', $p50), @('p95', $p95), @('p99', $p99))) {
            if ($null -eq $pair[1] -or -not ($pair[1] -is [double] -or $pair[1] -is [int] -or $pair[1] -is [long] -or $pair[1] -is [single] -or $pair[1] -is [decimal])) {
                Write-Fail "${Label}: '$id' $($pair[0]) sayısal olmalı" 1
            }
            $value = [double]$pair[1]
            if ([double]::IsNaN($value) -or [double]::IsInfinity($value)) {
                Write-Fail "${Label}: '$id' $($pair[0]) sonlu (finite) bir sayı olmalı" 1
            }
            if ($value -le 0.0) {
                Write-Fail "${Label}: '$id' $($pair[0]) pozitif olmalı (gelen: $($pair[1]))" 1
            }
        }
        if ([double]$p50 -gt [double]$p95 -or [double]$p95 -gt [double]$p99) {
            Write-Fail "${Label}: '$id' yüzdelik sırası bozuk (p50 <= p95 <= p99 beklenir)" 1
        }
        if ($seenIds.ContainsKey([string]$id)) {
            Write-Fail "${Label}: senaryo id tekrarı: '$id'" 1
        }

        # Yön bayrağı: verildiyse gerçek boolean olmalı ("false" yazısı [bool]
        # dönüşümünde $true olur → yön sessizce ters döner; bu yüzden fail-closed).
        $direction = Get-Field $scenario 'lower_is_better'
        if ($null -ne $direction -and $direction -isnot [bool]) {
            Write-Fail "${Label}: '$id' lower_is_better boolean olmalı (gelen tür: $($direction.GetType().Name))" 1
        }
        # Toplu akış hızı: verildiyse pozitif sayı olmalı (negatif/sıfır, fark
        # kat sütununu anlamsızlaştırır).
        $throughput = Get-Field $scenario 'throughput_ops_per_sec'
        if ($null -ne $throughput) {
            if (-not ($throughput -is [double] -or $throughput -is [int] -or $throughput -is [long] -or $throughput -is [single] -or $throughput -is [decimal])) {
                Write-Fail "${Label}: '$id' throughput_ops_per_sec sayısal olmalı" 1
            }
            if ([double]$throughput -le 0.0) {
                Write-Fail "${Label}: '$id' throughput_ops_per_sec pozitif olmalı (gelen: $($throughput))" 1
            }
        }
        $seenIds[[string]$id] = $unit
    }
    return $seenIds
}

function Format-Number([double]$Value) {
    # Marka bağımsız markdown çıktısı: her zaman nokta ondalık ayracı.
    [System.Convert]::ToString([math]::Round($Value, 3), [System.Globalization.CultureInfo]::InvariantCulture)
}

function Get-MetricRow([object]$Scenario) {
    $direction = Get-Field $Scenario 'lower_is_better'
    if ($null -eq $direction) { $direction = $true }
    $throughput = Get-Field $Scenario 'throughput_ops_per_sec'
    return @{
        Id          = [string](Get-Field $Scenario 'id')
        Unit        = [string](Get-Field $Scenario 'unit')
        Samples     = [int](Get-Field $Scenario 'samples')
        P50         = [double](Get-Field $Scenario 'p50')
        P95         = [double](Get-Field $Scenario 'p95')
        P99         = [double](Get-Field $Scenario 'p99')
        Throughput  = $throughput
        LowerBetter = [bool]$direction
    }
}

# ---------------------------------------------------------------------------
# 0) Çıktı hedefi kontrolü (yazma hatasını erken ve anlaşılır raporla)
# ---------------------------------------------------------------------------
if (-not [string]::IsNullOrWhiteSpace($Out)) {
    $outDir = Split-Path -Parent $Out
    if (-not [string]::IsNullOrWhiteSpace($outDir) -and -not (Test-Path -LiteralPath $outDir -PathType Container)) {
        Write-Fail "Çıktı dizini bulunamadı: $outDir (-Out yazmadan önce dizini oluşturun)" 2
    }
}

# ---------------------------------------------------------------------------
# 1) Oku + doğrula
# ---------------------------------------------------------------------------
$rustSide = Read-ProtocolFile $Rust 'Rust'
$pythonSide = Read-ProtocolFile $Python 'Python'

$rustUnits = Test-SchemaFields $rustSide 'Rust tarafı'
$pythonUnits = Test-SchemaFields $pythonSide 'Python tarafı'

if ((Get-Field $rustSide 'side') -ne 'rust') {
    Write-Fail "Rust dosyasının side alanı 'rust' olmalı (gelen: '$(Get-Field $rustSide 'side')')" 1
}
if ((Get-Field $pythonSide 'side') -ne 'python') {
    Write-Fail "Python dosyasının side alanı 'python' olmalı (gelen: '$(Get-Field $pythonSide 'side')')" 1
}

# Unit tutarlılığı: aynı id iki tarafta farklı birim bildirirse şema bozuktur.
foreach ($id in $rustUnits.Keys) {
    if ($pythonUnits.ContainsKey($id) -and $pythonUnits[$id] -cne $rustUnits[$id]) {
        Write-Fail "'$id' iki tarafta farklı birim bildiriyor (rust: $($rustUnits[$id]), python: $($pythonUnits[$id]))" 1
    }
}

# Ortak kimlik uyarısı: kesişim boşsa tablo "iki ayrı sayfalık liste" olur;
# üretim yine geçerli ama operatöre fark katının tamamen 'ölçülmedi' olacağı söylenir.
$commonIds = @($rustUnits.Keys | Where-Object { $pythonUnits.ContainsKey($_) })
if ($commonIds.Count -eq 0) {
    Write-Warning 'İki taraf arasında ortak senaryo kimliği yok; tablo üretilir ama Fark katı sütunu tamamen "ölçülmedi" olur (docs/16 §3.3 normatif kimlik listesine bakın).'
}

# ---------------------------------------------------------------------------
# 2) Tablo üretimi (id birleşimi; eksik metrik 'ölçülmedi' satırı)
# ---------------------------------------------------------------------------
$rustIndex = @{}
foreach ($scenario in @((Get-Field $rustSide 'scenarios'))) {
    $row = Get-MetricRow $scenario
    $rustIndex[$row.Id] = $row
}
$pythonIndex = @{}
foreach ($scenario in @((Get-Field $pythonSide 'scenarios'))) {
    $row = Get-MetricRow $scenario
    $pythonIndex[$row.Id] = $row
}

$orderedIds = @()
foreach ($id in $rustIndex.Keys) { $orderedIds += $id }
foreach ($id in $pythonIndex.Keys) { if (-not $rustIndex.ContainsKey($id)) { $orderedIds += $id } }

$lines = New-Object System.Collections.Generic.List[string]
$lines.Add('## HERMES RUST ↔ base-hermes karşılaştırma tablosu')
$lines.Add('')
$lines.Add('> Üretim: scripts/bench-compare.ps1 (protokol: hermes-bench-compare/v1) · ' + (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ'))
$lines.Add('> RUST:   ' + (Get-Field $rustSide 'machine').os + ' / ' + (Get-Field $rustSide 'machine').arch +
    ' · profil: ' + ($(if ($null -ne (Get-Field $rustSide 'profile')) { Get-Field $rustSide 'profile' } else { 'belirtilmedi' })) +
    ' · ' + (Get-Field $rustSide 'generated_at_utc'))
$lines.Add('> PYTHON: ' + (Get-Field $pythonSide 'machine').os + ' / ' + (Get-Field $pythonSide 'machine').arch +
    ' · profil: ' + ($(if ($null -ne (Get-Field $pythonSide 'profile')) { Get-Field $pythonSide 'profile' } else { 'belirtilmedi' })) +
    ' · ' + (Get-Field $pythonSide 'generated_at_utc'))
$lines.Add('> Fark katı: latency metriklerinde python_p50/rust_p50, throughput metriklerinde rust/python; >1 = RUST avantajlı.')
$lines.Add('')
$lines.Add('| Metrik | Birim | Yön | RUST p50 | RUST p95 | PYTHON p50 | PYTHON p95 | Fark katı |')
$lines.Add('| --- | --- | --- | --- | --- | --- | --- | --- |')

foreach ($id in $orderedIds) {
    $r = $rustIndex[$id]
    $p = $pythonIndex[$id]
    $unit = $(if ($null -ne $r) { $r.Unit } else { $p.Unit })
    $direction = $(if (($null -ne $r -and -not $r.LowerBetter) -or ($null -ne $p -and -not $p.LowerBetter)) { '↑ (yüksek iyi)' } else { '↓ (düşük iyi)' })

    $rP50 = $(if ($null -ne $r) { Format-Number $r.P50 } else { 'ölçülmedi' })
    $rP95 = $(if ($null -ne $r) { Format-Number $r.P95 } else { 'ölçülmedi' })
    $pP50 = $(if ($null -ne $p) { Format-Number $p.P50 } else { 'ölçülmedi' })
    $pP95 = $(if ($null -ne $p) { Format-Number $p.P95 } else { 'ölçülmedi' })

    $ratio = 'ölçülmedi'
    if ($null -ne $r -and $null -ne $p) {
        if (($null -ne $r -and $r.LowerBetter)) {
            # Latency: python_p50 / rust_p50 (>1 => Rust daha hızlı)
            $ratio = Format-Number ($p.P50 / $r.P50)
        }
        else {
            # Throughput: rust / python (>1 => Rust daha yüksek akış)
            $rustT = $r.Throughput
            $pythonT = $p.Throughput
            if ($null -ne $rustT -and $null -ne $pythonT -and [double]$pythonT -gt 0.0) {
                $ratio = Format-Number ([double]$rustT / [double]$pythonT)
            }
        }
    }

    $lines.Add(('| {0} | {1} | {2} | {3} | {4} | {5} | {6} | {7} |' -f $id, $unit, $direction, $rP50, $rP95, $pP50, $pP95, $ratio))
}

$lines.Add('')
$lines.Add('> Yayın disiplini (BENCHMARKS.md §1): tablodaki her hücre sürümlenmiş protokol JSON''uyla eşleşmelidir; elle yazılan sayı yayınlanmaz.')

$table = ($lines -join [Environment]::NewLine) + [Environment]::NewLine

if ([string]::IsNullOrWhiteSpace($Out)) {
    Write-Output $table
}
else {
    Set-Content -LiteralPath $Out -Value $table -Encoding UTF8
    Write-Output "Tablo yazıldı: $Out"
}

exit 0
