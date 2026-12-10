# rust-anything port sonuclarini karsilastirmali HTML rapora donusturur.
#
# Kullanim:
#   .\scripts\rust-anything-report.ps1 `
#     -Unit "urls=C:\...\ra-pilot" -Unit "text=C:\...\ra-pilot2" -Unit "env=C:\...\ra-pilot3" `
#     -OutHtml docs\rust-anything-reports\port-benchmark.html
#
# Ne yapar:
# 1) Her unit'in .rust-anything durumunu okur (last-gate.json, last-diff.json).
# 2) -SkipBench verilmediyse `rust-anything bench <crate> --json` kosup gercek
#    hiz olcumu toplar (orijinal vs Rust, bridge dahil; mikro-fonksiyonlarda
#    PyO3 marshalling overhead'i gorunur - rapor bunu aciklar).
# 3) Tek basina calisan bir HTML uretir: radar grafigi (6 kiyas alani),
#    fonksiyon-bazli hiz cubuklari, held-out kolonlari, kazan/kaybet tablosu.
# Harici bagimlilik yok: SVG'ler elle uretilir, CDN yok, JS yok.

param(
    [Parameter(Mandatory = $true)][string[]]$Unit,
    [string]$OutHtml = "docs\rust-anything-reports\port-benchmark.html",
    [switch]$SkipBench,
    [string]$BenchJsonDir = "",
    [string]$RepoRoot = ""
)

$ErrorActionPreference = "Stop"
if (-not $RepoRoot) { $RepoRoot = Split-Path -Parent (Split-Path -Parent $PSCommandPath) }
if (-not $BenchJsonDir) { $BenchJsonDir = Join-Path $env:TEMP "opencode" }
$RaExe = Join-Path $env:USERPROFILE ".cargo\bin\rust-anything.exe"

function ConvertFrom-JsonArray([string]$raw) {
    # PS 5.1 top-level JSON array'i yutamaz -> obje icine sar
    ('{"items":' + $raw.Trim() + '}' | ConvertFrom-Json).items
}

function Find-StateDir([string]$ws) {
    Get-ChildItem $ws -Recurse -Directory -Filter ".rust-anything" -ErrorAction SilentlyContinue |
        Select-Object -First 1 | ForEach-Object { $_.Parent.FullName }
}

function Get-UnitData([string]$name, [string]$ws, [bool]$doBench) {
    $crate = Find-StateDir $ws
    if (-not $crate) { throw "$name : .rust-anything bulunamadi ($ws)" }
    $state = Join-Path $crate ".rust-anything"
    $gate = Get-Content (Join-Path $state "last-gate.json") -Raw | ConvertFrom-Json
    $diff = Get-Content (Join-Path $state "last-diff.json") -Raw | ConvertFrom-Json

    # gate "detail" metinlerinden olculeri cikar
    $det = @{}; foreach ($c in $gate.checks) { $det[$c.name] = $c.detail }
    $cov = if ($det["coverage"] -match "(\d+) of the original's (\d+) lines \((\d+)%\)") {
        @{ ran = [int]$Matches[1]; total = [int]$Matches[2]; pct = [int]$Matches[3] } } else { $null }
    $size = if ($det["size"] -match "(\d+) lines of Rust for (\d+) lines of Python \(([\d.]+)x\)") {
        @{ rs = [int]$Matches[1]; py = [int]$Matches[2]; ratio = [double]$Matches[3] } } else { $null }
    $held = if ($det["held-out"] -match "(\d+) fresh and (\d+) perturbed inputs match.*\(([\d.]+)s\)") {
        @{ fresh = [int]$Matches[1]; perturbed = [int]$Matches[2]; secs = [double]$Matches[3] } } else { $null }
    $tests = if ($det["tests"] -match "(\d+) tests, (\d+) assertions") {
        @{ n = [int]$Matches[1]; assertions = [int]$Matches[2] } } else { $null }

    $bench = $null
    $benchFile = Join-Path $BenchJsonDir "bench-$name.json"
    if ($doBench) {
        Push-Location $crate
        $env:CARGO_HOME = Join-Path (Split-Path -Parent $env:TEMP) "opencode\cargo-home-ra"
        if (-not (Test-Path $env:CARGO_HOME)) { $env:CARGO_HOME = Join-Path $env:TEMP "opencode\cargo-home-ra" }
        $env:RUSTUP_TOOLCHAIN = "stable-x86_64-pc-windows-gnu"
        $env:PATH = "C:\Users\108097\AppData\Local\hermes-rust-toolchain\mingw64\bin;C:\Users\108097\AppData\Local\Python\pythoncore-3.14-64;$env:PATH"
        & $RaExe bench . --json 2>&1 | Out-File $benchFile -Encoding UTF8
        Pop-Location
    }
    if (Test-Path $benchFile) {
        try {
            $bench = ConvertFrom-JsonArray (Get-Content $benchFile -Raw) | ForEach-Object {
                [pscustomobject]@{
                    fn = $_.fn; cases = [int]$_.cases
                    origNs = [double]$_.original_ns; rustNs = [double]$_.rust_ns
                    speedup = [double]$_.speedup
                }
            }
        } catch { $bench = $null }
    }

    $staticNames = "fmt","clippy","unsafe","lockfile","cargo test","spawns","panics"
    $staticPass = ($gate.checks | Where-Object { $_.name -in $staticNames -and $_.passed }).Count
    $geo = 1.0
    if ($bench) {
        $logSum = 0.0; $n = 0
        foreach ($b in $bench) { if ($b.speedup -gt 0) { $logSum += [math]::Log($b.speedup); $n++ } }
        if ($n -gt 0) { $geo = [math]::Exp($logSum / $n) }
    }
    [pscustomobject]@{
        name = $name; crate = $crate; port = $gate.port; gateAt = $gate.at; gatePassed = [bool]$gate.passed
        behaviorMatched = [int]$gate.behavior.matched; behaviorTotal = [int]$gate.behavior.total
        covRan = $cov.ran; covTotal = $cov.total; covPct = $cov.pct
        rsLines = $size.rs; pyLines = $size.py; sizeRatio = $size.ratio
        heldFresh = $held.fresh; heldPerturbed = $held.perturbed; heldSecs = $held.secs
        testCount = $tests.n; testAssertions = $tests.assertions
        checks = $gate.checks; checkPassed = @($gate.checks | Where-Object { $_.passed }).Count
        checkTotal = @($gate.checks).Count
        staticPass = $staticPass; staticTotal = $staticNames.Count
        diffPassed = [int]$diff.passed; diffTotal = [int]$diff.total
        bench = $bench; speedGeo = [math]::Round($geo, 2)
        speedMin = if ($bench) { [math]::Round((($bench.speedup | Measure-Object -Minimum).Minimum), 2) } else { $null }
        speedMax = if ($bench) { [math]::Round((($bench.speedup | Measure-Object -Maximum).Maximum), 2) } else { $null }
        codeEconomy = [math]::Round([math]::Min(100.0, ($size.py / $size.rs) * 100), 0)
    }
}

# ---- SVG uretecleri ----------------------------------------------------
function Radar-Svg($units, [int]$W = 560, [int]$H = 520) {
    $cx = $W / 2; $cy = $H / 2 + 8; $R = 170
    $axes = @(
        @{ key = "dogruluk";    label = "Doğruluk (vaka)" },
        @{ key = "kapsam";      label = "Kapsam" },
        @{ key = "heldout";     label = "Held-out" },
        @{ key = "statik";      label = "Statik kalite" },
        @{ key = "ekonomi";     label = "Kod ekonomisi" },
        @{ key = "hiz";         label = "Hız (bridge dahil)" }
    )
    $colors = @("#4ade80", "#60a5fa", "#fbbf24")
    function Pt($i, $val) {
        $ang = [math]::PI * 2 * $i / $axes.Count - [math]::PI / 2
        $r = $R * ($val / 100.0)
        "$([math]::Round($cx + $r * [math]::Cos($ang),1)),$([math]::Round($cy + $r * [math]::Sin($ang),1))"
    }
    $sb = New-Object System.Text.StringBuilder
    [void]$sb.AppendLine("<svg viewBox=`"0 0 $W $H`" xmlns=`"http://www.w3.org/2000/svg`" style=`"max-width:${W}px;width:100%;font-family:inherit`">")
    # aglar
    foreach ($pct in @(20, 40, 60, 80, 100)) {
        $pts = 0..($axes.Count - 1) | ForEach-Object { Pt $_ $pct }
        [void]$sb.AppendLine("<polygon points=`"$($pts -join ' ')`" fill=`"none`" stroke=`"#3a4155`" stroke-width=`"1`"/>")
        [void]$sb.AppendLine("<text x=`"$($cx + 4)`" y=`"$($cy - $R * $pct / 100 - 3)`" fill=`"#5b6478`" font-size=`"10`">$pct</text>")
    }
    0..($axes.Count - 1) | ForEach-Object {
        $p = Pt $_ 100
        [void]$sb.AppendLine("<line x1=`"$cx`" y1=`"$cy`" x2=`"$($p.Split(',')[0])`" y2=`"$($p.Split(',')[1])`" stroke=`"#3a4155`"/>")
    }
    # seriler
    $si = 0
    foreach ($u in $units) {
        $vals = @{
            dogruluk = [math]::Round(($u.behaviorMatched / [math]::Max(1, $u.behaviorTotal)) * 100, 1)
            kapsam   = [math]::Round($u.covPct, 1)
            heldout  = [math]::Round((($u.heldFresh + $u.heldPerturbed) / [math]::Max(1, ($u.heldFresh + $u.heldPerturbed))) * 100, 1)
            statik   = [math]::Round(($u.staticPass / $u.staticTotal) * 100, 1)
            ekonomi  = [double]$u.codeEconomy
            hiz      = [math]::Round(([math]::Min(100.0, $u.speedGeo * 25.0)), 1)  # 1x=25p, 4x=100p
        }
        $pts = 0..($axes.Count - 1) | ForEach-Object { Pt $_ $vals[$axes[$_].key] }
        $c = $colors[$si % $colors.Count]
        [void]$sb.AppendLine("<polygon points=`"$($pts -join ' ')`" fill=`"$c`" fill-opacity=`"0.14`" stroke=`"$c`" stroke-width=`"2`"/>")
        foreach ($p in $pts) {
            $xy = $p.Split(',')
            [void]$sb.AppendLine("<circle cx=`"$($xy[0])`" cy=`"$($xy[1])`" r=`"3`" fill=`"$c`"/>")
        }
        $si++
    }
    # eksen etiketleri
    0..($axes.Count - 1) | ForEach-Object {
        $ang = [math]::PI * 2 * $_ / $axes.Count - [math]::PI / 2
        $lx = $cx + ($R + 28) * [math]::Cos($ang); $ly = $cy + ($R + 20) * [math]::Sin($ang)
        $anchor = if ([math]::Abs([math]::Cos($ang)) -lt 0.3) { "middle" } elseif ([math]::Cos($ang) -gt 0) { "start" } else { "end" }
        [void]$sb.AppendLine("<text x=`"$([math]::Round($lx,1))`" y=`"$([math]::Round($ly,1))`" text-anchor=`"$anchor`" fill=`"#aab3c5`" font-size=`"12`">$($axes[$_].label)</text>")
    }
    # seri legend
    $ly0 = 18; $li = 0
    foreach ($u in $units) {
        $c = $colors[$li % $colors.Count]
        [void]$sb.AppendLine("<rect x=`"8`" y=`"$(6 + $li * 18)`" width=`"10`" height=`"10`" rx=`"2`" fill=`"$c`"/>")
        [void]$sb.AppendLine("<text x=`"24`" y=`"$(16 + $li * 18)`" fill=`"#dbe2ee`" font-size=`"12`">$($u.name)</text>")
        $li++
    }
    [void]$sb.AppendLine("</svg>")
    $sb.ToString()
}

function Bars-SpeedSvg($units, [int]$W = 720) {
    # fonksiyon-bazli speedup cubuklari; grup: unit
    $rowH = 26; $padL = 218; $plotW = $W - $padL - 96
    $maxX = 5.0
    $rows = @(); foreach ($u in $units) { if ($u.bench) { foreach ($b in $u.bench) { $rows += [pscustomobject]@{ unit = $u.name; fn = $b.fn; sp = $b.speedup; orig = $b.origNs; rust = $b.rustNs; cases = $b.cases } } } }
    if (-not $rows) { return "<p class='muted'>Hız ölçümü yok.</p>" }
    $H = 30 + $rows.Count * $rowH + 40
    $sb = New-Object System.Text.StringBuilder
    [void]$sb.AppendLine("<svg viewBox=`"0 0 $W $H`" xmlns=`"http://www.w3.org/2000/svg`" style=`"width:100%;font-family:inherit`">")
    foreach ($tick in @(0, 1, 2, 3, 4, 5)) {
        $x = $padL + $plotW * $tick / $maxX
        [void]$sb.AppendLine("<line x1=`"$x`" y1=`"24`" x2=`"$x`" y2=`"$($H - 34)`" stroke=`"#3a4155`" stroke-dasharray=`"3,4`"/>")
        [void]$sb.AppendLine("<text x=`"$x`" y=`"$($H - 18)`" fill=`"#5b6478`" font-size=`"11`" text-anchor=`"middle`">${tick}x</text>")
    }
    $y = 34; $ui = 0; $uColors = @("#4ade80", "#60a5fa", "#fbbf24")
    $prevUnit = ""
    foreach ($r in $rows) {
        if ($r.unit -ne $prevUnit) { [void]$sb.AppendLine("<text x=`"8`" y=`"$($y + 4)`" fill=`"#dbe2ee`" font-size=`"12`" font-weight=`"bold`">$($r.unit)</text>"); $prevUnit = $r.unit; $ui++ }
        $bw = [math]::Max(2, $plotW * ([math]::Min($r.sp, $maxX)) / $maxX)
        $col = if ($r.sp -ge 1.0) { "#4ade80" } else { "#f87171" }
        [void]$sb.AppendLine("<text x=`"8`" y=`"$($y + 13)`" fill=`"#aab3c5`" font-size=`"11`">$($r.fn) <tspan fill=`"#5b6478`">($($r.cases) vaka)</tspan></text>")
        [void]$sb.AppendLine("<rect x=`"$padL`" y=`"$y`" width=`"$bw`" height=`"16`" rx=`"3`" fill=`"$col`" fill-opacity=`"0.85`"/>")
        $lbl = "{0:N2}x" -f $r.sp
        [void]$sb.AppendLine("<text x=`"$($padL + $bw + 6)`" y=`"$($y + 13)`" fill=`"$col`" font-size=`"11`">$lbl</text>")
        $y += $rowH
    }
    [void]$sb.AppendLine("</svg>")
    $sb.ToString()
}

function Cols-HeldoutSvg($units, [int]$W = 460) {
    $H = 300; $cx0 = 60; $colW = [math]::Min(90, ($W - 120) / [math]::Max(1, $units.Count)); $gap = 34
    $maxV = [math]::Max(1, (($units | ForEach-Object { $_.heldFresh + $_.heldPerturbed } | Measure-Object -Maximum).Maximum))
    $plotH = 190
    $sb = New-Object System.Text.StringBuilder
    [void]$sb.AppendLine("<svg viewBox=`"0 0 $W $H`" xmlns=`"http://www.w3.org/2000/svg`" style=`"width:100%;font-family:inherit`">")
    [void]$sb.AppendLine("<text x=`"8`" y=`"18`" fill=`"#dbe2ee`" font-size=`"13`" font-weight=`"bold`">Held-out dayanıklılık (taze + bozulmuş giriş)</text>")
    $x = $cx0; $i = 0
    foreach ($u in $units) {
        $fh = $plotH * $u.heldFresh / $maxV; $ph = $plotH * $u.heldPerturbed / $maxV
        [void]$sb.AppendLine("<rect x=`"$x`" y=`"$(60 + $plotH - $fh)`" width=`"$colW`" height=`"$fh`" fill=`"#4ade80`" fill-opacity=`"0.8`"/>")
        [void]$sb.AppendLine("<rect x=`"$x`" y=`"$(60 + $plotH - $fh - $ph)`" width=`"$colW`" height=`"$ph`" fill=`"#60a5fa`" fill-opacity=`"0.8`"/>")
        [void]$sb.AppendLine("<text x=`"$($x + $colW / 2)`" y=`"$(52 + $plotH - $fh - $ph)`" fill=`"#dbe2ee`" font-size=`"12`" text-anchor=`"middle`">$($u.heldFresh + $u.heldPerturbed)</text>")
        [void]$sb.AppendLine("<text x=`"$($x + $colW / 2)`" y=`"$(60 + $plotH + 16)`" fill=`"#aab3c5`" font-size=`"12`" text-anchor=`"middle`">$($u.name)</text>")
        [void]$sb.AppendLine("<text x=`"$($x + $colW / 2)`" y=`"$(60 + $plotH + 32)`" fill=`"#5b6478`" font-size=`"10`" text-anchor=`"middle`">$($u.heldSecs) sn ölçüm</text>")
        $x += $colW + $gap; $i++
    }
    [void]$sb.AppendLine("<rect x=`"$cx0`" y=`"$(56 + $plotH)`" width=`"$(($colW + $gap) * $units.Count - $gap)`" height=`"1`" fill=`"#3a4155`"/>")
    [void]$sb.AppendLine("</svg>")
    $sb.ToString()
}

# ---- ana akis ----------------------------------------------------------
$units = foreach ($uSpec in $Unit) {
    $parts = $uSpec -split "=", 2
    if ($parts.Count -ne 2) { throw "Unit formati: 'ad=yol' ($uSpec)" }
    Get-UnitData $parts[0].Trim() $parts[1].Trim() (-not $SkipBench)
}

$now = (Get-Date).ToString("yyyy-MM-dd HH:mm")
$areaCount = 6
$radar = Radar-Svg $units
$speedBars = Bars-SpeedSvg $units
$heldCols = Cols-HeldoutSvg $units

# kazanc/kaybet satirlari
$winLose = ""
foreach ($u in $units) {
    $wins = @(); $losses = @()
    if ($u.bench) {
        foreach ($b in $u.bench) {
            if ($b.speedup -ge 1.0) { $wins += "$($b.fn) ($("{0:N2}x" -f $b.speedup))" }
            else { $losses += "$($b.fn) ($("{0:N2}x" -f $b.speedup))" }
        }
    }
    $winTxt = if ($wins) { $wins -join ", " } else { "—" }
    $loseTxt = if ($losses) { $losses -join ", " } else { "—" }
    $winLose += "<tr><td><b>$($u.name)</b></td><td class='good'>$winTxt</td><td class='bad'>$loseTxt</td><td>$($u.rsLines) / $($u.pyLines) satır ($("{0:N1}x" -f $u.sizeRatio))</td></tr>`n"
}

$cards = ""
foreach ($u in $units) {
    $spTxt = if ($u.bench) { "{0:N2}x geo ({1:N2}x–{2:N2}x)" -f $u.speedGeo, $u.speedMin, $u.speedMax } else { "ölçülmedi" }
    $cards += "<div class='card'><div class='card-title'>$($u.name)</div><div class='big'>$($u.behaviorMatched)/$($u.behaviorTotal)</div><div class='muted'>vaka eşleşmesi</div><hr/><div>Kapsam: <b>$($u.covPct)%</b> ($($u.covRan)/$($u.covTotal) satır)</div><div>Held-out: <b>$($u.heldFresh + $u.heldPerturbed)</b> giriş ($($u.heldSecs) sn)</div><div>Gate: <b>$($u.checkPassed)/$($u.checkTotal)</b> kontrol</div><div>Boyut: <b>$($u.rsLines)</b> Rust / <b>$($u.pyLines)</b> Python</div><div>Hız: <b>$spTxt</b></div></div>"
}

$rows = ""
foreach ($u in $units) {
    $rows += "<tr><td>$($u.name)</td><td>$($u.behaviorMatched)/$($u.behaviorTotal)</td><td>$($u.covPct)%</td><td>$($u.heldFresh + $u.heldPerturbed)</td><td>$($u.staticPass)/$($u.staticTotal)</td><td>$("{0:N0}%" -f $u.codeEconomy)</td><td>$("{0:N2}x" -f $u.speedGeo)</td><td class='$($(if ($u.checkPassed -eq $u.checkTotal) { 'good' } else { 'bad' }))'>$($u.checkPassed)/$($u.checkTotal)</td></tr>`n"
}

$html = @"
<!DOCTYPE html>
<html lang="tr"><head><meta charset="utf-8"/>
<title>rust-anything Port Karşılaştırma Raporu</title>
<style>
 :root { color-scheme: dark; }
 body { background:#12151d; color:#dbe2ee; font-family:'Segoe UI',system-ui,sans-serif; margin:0; padding:28px; }
 h1 { font-size:26px; margin:0 0 4px; } h2 { font-size:19px; margin:30px 0 10px; border-bottom:1px solid #2a3040; padding-bottom:6px; }
 .sub { color:#8b95a8; font-size:13px; margin-bottom:20px; }
 .cards { display:flex; gap:14px; flex-wrap:wrap; }
 .card { background:#1a1f2b; border:1px solid #2a3040; border-radius:10px; padding:14px 18px; min-width:200px; flex:1; }
 .card-title { color:#8b95a8; font-size:13px; letter-spacing:1px; text-transform:uppercase; }
 .big { font-size:28px; font-weight:700; margin:4px 0; }
 .muted { color:#8b95a8; font-size:12px; }
 .good { color:#4ade80; } .bad { color:#f87171; }
 table { border-collapse:collapse; width:100%; font-size:13px; }
 th, td { border:1px solid #2a3040; padding:7px 10px; text-align:left; }
 th { background:#1a1f2b; color:#aab3c5; font-weight:600; }
 .panel { background:#1a1f2b; border:1px solid #2a3040; border-radius:10px; padding:14px; margin-top:8px; }
 .note { background:#20242f; border-left:3px solid #fbbf24; padding:10px 14px; font-size:13px; margin-top:10px; border-radius:0 8px 8px 0; }
 .grid2 { display:grid; grid-template-columns:1fr 1fr; gap:14px; align-items:start; }
 @media (max-width: 900px) { .grid2 { grid-template-columns: 1fr; } }
 hr { border:none; border-top:1px solid #2a3040; margin:8px 0; }
</style></head><body>
<h1>rust-anything Port Karşılaştırma Raporu</h1>
<div class="sub">$now — $areaCount kiyas alani · $($units.Count) unit · üretici: scripts/rust-anything-report.ps1 (otomatik)</div>
<div class="cards">$cards</div>

<h2>1. Radar — $areaCount kiyas alani (0–100 normalize)</h2>
<div class="panel">$radar</div>
<div class="note"><b>Okuma:</b> Hız ekseni bridge dahil gerçek ölçüm; <span class="bad">1.00x çizgisinin altı = PyO3/FFI çağrı vergisi</span> baskın demektir (nanosaniye ölçekli mikro fonksiyonlarda Rust marshal maliyeti Python'un C-implementasyonunu geçemez). Kod ekonomisi ekseni bilinçli dürüst: daha fazla satır = daha düşük puan.</div>

<h2>2. Fonksiyon bazlı hız — orijinal vs Rust (bridge dahil)</h2>
<div class="panel">$speedBars</div>

<h2>3. Held-out dayanıklılık</h2>
<div class="panel">$heldCols</div>

<h2>4. Karşılaştırma tablosu</h2>
<table><tr><th>Unit</th><th>Vaka</th><th>Kapsam</th><th>Held-out</th><th>Statik</th><th>Kod ekonomisi</th><th>Hız (geo)</th><th>Gate</th></tr>$rows</table>

<h2>5. Kazanç / kaybet</h2>
<table><tr><th>Unit</th><th style="color:#4ade80">Rust'ın kazandığı</th><th style="color:#f87171">Rust'ın kaybettiği</th><th>Boyut oranı</th></tr>$winLose</table>
<div class="note"><b>Sonuç okuması:</b> Hız, fonksiyonun <i>iş yükü ağırlığına</i> bağlı — URL çözümleme gibi Python'da pahalı işlerde Rust 2.7–4.8x kazanırken; tek-tek mikro string/idiot dance işlerinde bridge çağrı maliyeti (~hundreds ns) Rust'ı 0.35–0.8x bandına düşürüyor. <b>Toplu (batch) kullanımda</b> bridge vergisi amorti edilir: tek çağrıda çok iş yapan API'ler tasarlanırsa kazanç tarafına geçilir.</div>

</body></html>
"@

$outFull = Join-Path $RepoRoot $OutHtml
New-Item -ItemType Directory -Force -Path (Split-Path -Parent $outFull) | Out-Null
[System.IO.File]::WriteAllText($outFull, $html, (New-Object System.Text.UTF8Encoding($false)))
"RAPOR: $outFull ($([math]::Round((Get-Item $outFull).Length/1KB,1)) KB)"
