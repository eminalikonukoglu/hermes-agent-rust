# 16 — Profiling altyapısı ve Python karşılaştırma hattı

> **Kapsam:** PLAN §13 (performans laboratuvarı) + §15 Phase 4 "F" iş akışı.
> **Sahip:** Phase 4 F (`phase4/f-profile`). Kod yorumları ve bu doküman Türkçe.
> İlgili protokol dosyaları: [`scripts/bench-compare.schema.v1.json`](../scripts/bench-compare.schema.v1.json),
> [`scripts/bench-compare.ps1`](../scripts/bench-compare.ps1), [`BENCHMARKS.md`](../BENCHMARKS.md).

Bu doküman iki komşu konuyu taşır:

1. **Profiling profili** — opt-level 3 + debuginfo derleyip flamegraph uyumlu
   örnekleme yapan akış (Windows alternatifleri dâhil).
2. **Karşılaştırma protokolü** — base-hermes (Python) ile aynı makine/model/
   prompt/şema kuralı altında ölçüm değişimi ve tablo üretimi.

---

## 1. Profiling profili (`--profile profiling` eşdeğeri)

### 1.1 Durum: kök `Cargo.toml` entegratördedir

Workspace disiplini gereği kök `Cargo.toml`'a `[profile.*]` tablosu eklemek
yalnızca entegratörün hakkıdır. Bu yüzden F iş akışı profiling profillerini
**ortam değişkeni override'ı** ile üretir; kök dosya değişmez.

**Entegratör notu (öneri):** profiling profili kalıcı hâle getirilecekse kök
`Cargo.toml`'a şunlar eklenmelidir (bu dosyada DEĞİL, merge'de):

```toml
# PLAN §13: profil + flamegraph işi için opt seviyesini koruyup simge bilgisini
# tutan özel profil. "release"i miras alır; lto açılır, debuginfo tam kalır.
[profile.profiling]
inherits = "release"
debug = true
strip = "none"
lto = "thin"
```

Merge sonrası komutlar `cargo build --profile profiling -p hermes-runtime`
biçimini alır (§1.2'deki env trio'ya gerek kalmaz).

### 1.2 Env-override reçetesi (bugünkü yol)

`[profile.release]` zaten `strip = "debuginfo"` der; profiling için debuginfo
GERİ açılıp strip KAPANMALIDIR. Reçete (PowerShell, her yeni shell'de):

```powershell
# Zorunlu ortam (MSVC link.exe yok; GNU zinciri PATH'ten gelir):
$env:CARGO_HOME = "<worktree>\.cargo-home"
$env:RUSTUP_TOOLCHAIN = "stable-x86_64-pc-windows-gnu"
$env:PATH = "$env:LOCALAPPDATA\hermes-rust-toolchain\mingw64\bin;$env:USERPROFILE\.rustup\toolchains\stable-x86_64-pc-windows-gnu\lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained;$env:PATH"

# Profiling trio: opt-level 3'te kal (release değeri), sembolleri üret ve stripleme.
$env:CARGO_PROFILE_RELEASE_DEBUG = "true"
$env:CARGO_PROFILE_RELEASE_STRIP  = "none"
# İsteğe bağlı: profilde link hızlansın (ölçüm LTO'lu koddan yapılacaksa atla):
$env:CARGO_PROFILE_RELEASE_LTO    = "false"

cargo build --release -p hermes-runtime --bin hermes
# Sembollü ikili: target\release\hermes.exe (PDB yerine DWARF: GNU zinciri
# DWARF üretir; WinDbg/VS yerine DWARF-okuyan araçlar kullanılır — bkz. §2).
```

`cargo bench` için bench profili (`bench` → `release` mirası) zaten opt-level 3
koşar; debuginfo istenirse `CARGO_PROFILE_BENCH_DEBUG=true` eklenir
(`strip` bench profilinde `release`'ten devralınır → `=none` ile birlikte):

```powershell
$env:CARGO_PROFILE_BENCH_DEBUG = "true"
$env:CARGO_PROFILE_BENCH_STRIP  = "none"
cargo bench -p hermes-runtime
```

> **Neden custom profile değil de env?** Kök `Cargo.toml` yasak sahamız dışı;
> env override'ları profili bozmadan geçici üretim yapar. `[profile.profiling]`
> girişi entegratör notu olarak §1.1'de hazır bekler.

### 1.3 Ölçüm disiplini (BENCHMARKS.md §1'den)

- Profiling koşuları ölçüm DEĞİLDİR: sembol üretimi ve profiler overhead'i
  latency dağılımını değiştirir. Yayınlanacak sayılar yalnızca **profil
  etiketli** (`release`, env-trio'suz) koşulardan gelir.
- Criterion bench'leri (`benches/*.rs`) `cargo bench` ile bench profilinde
  koşar; CLI protokolü (`hermes bench`) release ikilisiyle koşar. İki tablo
  ayrı raporlanır (BENCHMARKS.md §5 düzeni korunur).

---

## 2. Flamegraph uyumlu örnekleme — Windows alternatifleri

`cargo-flamegraph`/`inferno` hattı Linux'ta `perf`'e, macOS'ta `dtrace`'e
oturur; **Windows'ta doğrudan çalışmaz**. Windows'ta flamegraph verisi üretmenin
dört yolu vardır (öncelik sırasıyla):

### 2.1 `samply` (önerilen ilk yol)

Mozilla'nın `samply` aracı Windows'ta ETW örnekleme yapar ve çıktıyı doğrudan
Firefox Profiler'a (flamegraph görünümü) aktarır.

```powershell
cargo install samply          # bir kez
$samply = "$env:USERPROFILE\.cargo\bin\samply.exe"
& $samply record -- Save-Commands   # örn: target\release\hermes.exe bench --json out.json
# Koşum bitince tarayıcıda flamegraph açılır; "Save profile" ile .json arşivi
# benches/data/ altına sürümlenebilir.
```

- DWARF sembolleri GNU zinciriyle okunur (`--preset` gerekmez).
- Yükleme maliyeti düşük; CI dışı manuel kullanım için ideal.

### 2.2 Windows Performance Recorder (ETW) + WPA

Sistemde zaten bulunan resmî yol; sembol çözümleme (symsrv) WPA'da yapılır:

```powershell
wpr -start CPU -start GeneralProfile -filemode
target\release\hermes.exe bench --json out.json    # ölçüm koşumu
wpr -stop benches\data\hermes-bench.etl
wpa benches\data\hermes-bench.etl                   # Flame graph görünümü (WPA ≥ 10.0.17)
```

- `-filemode` kaydı koşum penceresiyle sınırlar (kayma olmaz).
- CPU grafiğinde "Flame graph" şablonu doğrudan flamegraph çizer.
- Envantersız makinede `wpr -profiles` ile mevcut profiller listelenir.

### 2.3 `pprof` crate'i (süreç-içi örnekleme; kütüphane kullanımı)

Ayrı bir süreç/araç olmadan, ölçülecek süreç içinde örnekleyici koşmak için:

```toml
# (yalnız profil amaçlı geçici ek; ana hatlara BAĞLANMAZ)
pprof = { version = "0.14", features = ["flamegraph"] }
```

```rust
// örn. bir bench ikilisinin main'inde:
let guard = pprof::ProfilerGuardBuilder::default().frequency(1000).build().unwrap();
/* ölçülen iş */
if let Ok(report) = guard.report().build() {
    std::fs::write("hermes-profile.svg", report.flamegraph().unwrap()).ok();
}
```

- Sürekli araç gerektirmez; ama ölçülen sürecin kendisini enstrümante ettiği
  için BENCHMARKS.md §5 tablolarına GİRMEZ (ayrı "profiling" etiketi taşır).
- `hermes-runtime`'a kalıcı bağımlılık YAPILMADI; gerekirse geçici branch'te
  denenir (bağımlılık disiplini: kök tablo + crate-local pin kuralları).

### 2.4 Visual Studio Profiler (GUI)

VS yüklüyse: Debug → Performance Profiler → CPU Usage → hedef `hermes.exe`.
DWARF yerine PDB ister; GNU zinciri PDB ÜRETMEZ — bu yol MSVC geçişinde veya
`llvm-pdbutil` benzeri dönüşümlerde kalır. Kısa vadede §2.1/§2.2 tercih edilir.

### 2.5 Async taraf: `tokio-console`

`tokio-console` tokio görev gözetimi için BENCHMARKS.md §4'te listelenmiştir:

```powershell
$env:TOKIO_CONSOLE = "1"   # tokio-console ayarlı derleme gerekir (RUSTFLAGS)
cargo install tokio-console
tokio-console               # dinlerken: hermes bench (console kabuleden derleme)
```

Not: `tokio-console` uyumluluğu `console`/`tracing` sürüm eşleşmesi ister;
repo H iş akışının OTLP hattıyla koordineli düşünülmeli (task izleri
zaten tracing span'larıyla taşınıyor).

---

## 3. Karşılaştırma protokolü (`hermes-bench-compare/v1`)

### 3.1 Amaç ve adil koşum kuralı

BENCHMARKS.md §1.1: karşılaştırma yalnızca **aynı makine, aynı model, aynı
prompt, aynı veri şeması, eşit concurrency** ile anlam taşır. Protokol bu
kurulu veri düzeyinde zorlar: iki taraf da aynı metrik kimliklerini, aynı
birimleri ve tam örnek sayılarını bildirir; tablo üreticisi uyuşmazlığı hata
olarak keser (fail-closed).

### 3.2 Protokol şeması

`scripts/bench-compare.schema.v1.json` normatif şemadır (JSON Schema
draft-07). Özet alanlar:

| Alan | Zorunlu | Anlam |
| --- | --- | --- |
| `schema` | evet | sabit `"hermes-bench-compare/v1"` |
| `side` | evet | `"rust"` veya `"python"` |
| `generated_at_utc` | evet | ISO-8601 UTC koşum zamanı |
| `machine` | evet | `os`, `arch`, (`cores` opsiyonel) |
| `profile` | hayır | `"release"`/`"debug"` (yayında istenir) |
| `notes` | hayır | makine yükü/istisna notu (dürüstlük kuralı) |
| `scenarios[]` | evet | `id`, `unit`, `samples`, `p50`, `p95`, `p99` (+`mean`, `throughput_ops_per_sec`, `lower_is_better`) |

Doğrulama kuralları (hem PS1 hem Rust okuyucu birebir uygular):

1. `schema` sabiti eşleşmezse RED.
2. `side` dışı değer RED.
3. Senaryo: `0 < p50 ≤ p95 ≤ p99`, `samples ≥ 1`, `id`/`unit` boş değil.
4. Aynı dosyada tekrar `id` RED.
5. İki tarafta aynı `id` farklı `unit` ile RED.

### 3.3 Normatif metrik kimlikleri (iki taraf için ortak dil)

| id | PLAN §13 senaryosu | unit | yön |
| --- | --- | --- | --- |
| `tool_dispatch` | 1 | ms/op | ↓ |
| `queue_tool_calls` | 2 | ms/op (+ op/s) | ↓ |
| `queue_messages` | 5 | ms/batch (+ op/s) | ↓ |
| `memory_recall` | 8 tohumu | ms/op | ↓ |
| `dag_orchestration` | 3 tohumu | ms/cycle | ↓ |
| `longrun_turn` | 6 | ms/op | ↓ |
| `fallback_timeout_failover` | 7 | ms/op | ↓ |
| `fallback_server_5xx_failover` | 7 | ms/op | ↓ |
| `fallback_network_failover` | 7 | ms/op | ↓ |
| `fallback_half_stream_detect` | 7 | ms/op | ↓ |
| `cancel_latency` | 10 | ms/op | ↓ |
| `cancel_recovery` | 10 | ms/op | ↓ |

Rust üreticisi bu eşlemeyi uygular: klasik koşum `tool_dispatch`…dag_orchestration
beşlisini, `--longrun` `longrun_turn`, `--fault` fallback ailesini, `--cancel`
`cancel_latency` (iptal sinyali → turn dönüşü) ve `cancel_recovery`
(iptal sonrası sağlıklı turun tamamlanma gecikmesi) satırlarını üretir.

Python tarafı bir kimliği ölçemiyorsa satır "ölçülmedi" olarak basılır
(tablo üretimi kısmi karşılaştırmayı destekler; şema ihlali DEĞİLDİR).

### 3.4 Rust tarafı üretimi

```powershell
cargo run --release -p hermes-runtime --bin hermes -- bench --compare-json benches\data\phase4-f-compare-rust.json
# (isteğe bağlı: --json/--markdown da yazılabilir; aynı koşumdan iki format.)
```

`hermes bench` çıktısındaki her senaryo, protokol senaryosuna birebir
eşlenir (`BenchReport::to_compare_json` — kod: `crates/hermes-runtime/src/bench/compare.rs`).

### 3.5 Python (base-hermes) tarafı — MANUEL

Python tarafı koşumu bu repodaki otomasyona bağlı DEĞİLDİR (bilinçli karar:
base-hermes ölçüm betikleri kendi repo düzenini taşır). Adımlar:

1. Aynı makinede (aynı güç planı, benzer arka plan yükü), aynı model uç
   noktası/prompt setiyle base-hermes ölçüm betiğini koş.
2. Ham örnekleri topla; nearest-rank p50/p95/p99 hesapla (referans: §3.3
   yöntem notu).
3. Yukarıdaki şemaya dök: `side: "python"`, `machine`, `profile`
   (Python için örn. `CPython 3.12, default`), `notes` (interpreter sürümü,
   sanal env, yük notu).
4. `python-side.json` olarak kaydet; `scripts/` altına KONMAZ (koşum
   çıktıları `crates/hermes-runtime/benches/data/` ile birlikte sürümlenir).

### 3.6 Tablo üretimi (iki bağımsız gerçekleme)

```powershell
# (a) PowerShell hattı:
.\scripts\bench-compare.ps1 -Rust benches\data\phase4-f-compare-rust.json `
                            -Python benches\data\phase4-f-compare-python.json `
                            -Out benches\data\phase4-f-compare-table.md

# (b) CLI sözleşmesi (protokol okuyucusu; koşum YAPMAZ):
hermes bench --compare benches\data\phase4-f-compare-rust.json benches\data\phase4-f-compare-python.json
```

İki gerçekleme aynı doğrulama kurallarını uygular ve aynı tablo biçimini
üretir (çapraz kontrol: bir tarafın çıktısı diğerinin girdisiyle yeniden
üretilip diff'lenebilir).

### 3.7 Yayın disiplini

- Tablo, **iki tarafın da sürümlenmiş protokol JSON'u** olmadan
  BENCHMARKS.md'ye girmez (§1.6 tablo disiplini).
- Karşılaştırma kat sayısı tek yön raporlar: latency'de `python_p50/rust_p50`,
  throughput'ta `rust/python`; `>1` her zaman "RUST avantajlı" demektir.
- Python tarafı ölçümü gelmeden tablo bilinçli olarak doldurulmaz
  (BENCHMARKS.md §5 iskeleti bu yüzden boştur).

---

## 4. Senaryo koşum reçeteleri (senaryo 6/7/10)

Senaryo gerçeklemeleri `crates/hermes-runtime/src/bench/` altındadır
(`stability.rs`, `fallback.rs`, `cancellation.rs`) ve `hermes bench`
alt komutlarıyla koşulur. Hepsinin offline test karşılığı vardır; gerçek
ölçüm koşuları release ikilisiyle yapılır.

```powershell
# Senaryo 6 — 1 saat kesintisiz (varsayılan: 3600 sn, 500 ms tick):
hermes bench --longrun --seconds 3600 --interval-ms 500 `
             --json benches\data\phase4-f-longrun-report.json `
             --markdown benches\data\phase4-f-longrun-report.md

# Senaryo 7 — fallback zinciri arıza ölçümü:
hermes bench --fault --json benches\data\phase4-f-fallback-report.json

# Senaryo 10 — iptal + kurtarma:
hermes bench --cancel --json benches\data\phase4-f-cancel-report.json
```

Kısa (CI/brief) ölçekleri aynı bayraklarla `--brief` ile alınır; test
kıyaslaması için `hermes bench --longrun --seconds 2 --interval-ms 100 --brief`
biçiminde kullanılır.

> **Ağ kullanımı yok:** senaryo 7'nin gerçek HTTP transport arıza eşlemesi
> `crates/hermes-runtime/tests/provider_faults_wiremock.rs` sözleşme
> testlerinde doğrulanır (wiremock dev-bağımlılık; gerçek ağ YOK). Ölçüm
> senaryosu arızaları süreç-içi deterministik enjeksiyonla üretir (zaman
> hassasiyeti + tekrar üretilebilirlik).

## 5. Release koşum penceresi protokolü (koşum sırası + yük/meta disiplini)

Dağıtık üretimde aynı makinede birden çok agent derleme çalıştırabilmektedir;
ölçüm güvenilirliği için koşumlar pencere disiplinine tabidir.

**Koşum sırası (Phase 4 "F" kapanış penceresi):**

1. Klasik beşli (CLI, release binary; `--compare-json` ile protokol tarafı),
2. Senaryo 7 (`--fault`),
3. Senaryo 10 (`--cancel`),
4. Criterion dörtlüsü (`cargo bench -p hermes-runtime`; bench profili
   opt-level 3),
5. Senaryo 6 pilotu (`--longrun --seconds 300..600`) → tam koşum
   (`--seconds 3600 --interval-ms 500`) **EN SON**, makinenin en sessiz
   penceresinde (longrun, ölçüm penceresinin en uzun ve en kirli koşumudur;
   oturum kapanması riskine karşı artifact yazımı dışındaki tüm işler
   biterken yapılır).

**Komut disiplini (kök neden: pipe blokajı):** uzun cargo komutları
asla `2>&1 | Select-String/Out-String` boru hattına bağlanmaz — oturum turu
kapanınca okuyucu ölür, buffer dolar, cargo sonsuza dek bloke olur (Phase 4
boyunca gözlenen "~60 dk'da -1" deseninin kök nedeni). Zorunlu biçim:

```powershell
cargo build --release -p hermes-runtime --bin hermes *> rel-build.log
$LASTEXITCODE   # sonra log dosyasından okunur
```

**Yük gözlemi:** her koşumun başında (ve longrun sırasında sığlarda)
`Get-Process cargo,rustc` süreç sayısı örneklenir; koşum notuna
"yük: N süreç" olarak yazılır. N > 0 ise koşum "yük: yüksek" etiketi taşır
ve BENCHMARKS.md tablosunun yanında dürüstçe belirtilir.

**Koşum binary'si profili:** `[profile.release]` şeması
(`opt-level=3`, `lto="thin"`, `strip="debuginfo"`) korunur; yalnız
`codegen-units=1 → 16` env override (`CARGO_PROFILE_RELEASE_CODEGEN_UNITS`)
makine düzeyi yürütme duvarı (~60 dk) nedeniyle uygulanır. Criterion
koşularında aynı gerekçeyle `CARGO_PROFILE_BENCH_CODEGEN_UNITS=16`
kullanılır. Tek-CGU release yenilemesi + `[profile.profiling]` özel profili
entegratör kararına not edilmiştir (§1.1).

**Meta alanları (sürümlenebilir JSON):** her koşum çıktısı `meta` bloğu
taşır: `generated_at_epoch_ms`, `generated_at_utc` (ISO-8601 UTC),
`os`, `arch`, `profile` (`debug_assertions`'dan — release ikilide `release`),
`parallelism` (mantıksal çekirdek), `protocol` (ölçüm yöntemi etiketi).
Süreç sayısı şemaya eklenMEZ (şema sürümünü kilitlemez); BENCHMARKS.md
koşum notlarında düz metin olarak taşınır.

**Çıktı konvansiyonu:** `crates/hermes-runtime/benches/data/phase4-f-*.json`
(+ `.md` özetleri; klasik beşli/fault/cancel/longrun için ayrıca
`*.compare.json` protokol tarafı). Criterion özetleri koşum stdout'undan
okunup BENCHMARKS.md'e medyan değerleriyle işlenir.
