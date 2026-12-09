# HERMES RUST — Benchmark Protokolü

> **Kaynak:** [PLAN.md](PLAN.md) §13 (performans optimizasyon laboratuvarı).
> **İlke:** "Python'dan X kat hızlı" tarzı benchmark'sız iddia **yoktur**.
> Yalnızca bu protokolle üretilmiş, tekrar üretilebilir sonuçlar yayınlanır
> (PLAN §21.5). İlk ölçüm kümesi Phase 3 "E" iş akışında üretildi (§5),
> release kümesi Phase 4 "F" ile (§7); ham veri
> `crates/hermes-runtime/benches/data/` altında sürümlenir (kök `benchmarks/`
> dizini açılmadı; sürümleme crate altında kaldı — Phase 4 kararı).

## 1. Ölçüm ilkeleri

1. **Eşit koşullar:** karşılaştırmalar her zaman aynı makine, aynı model,
   aynı prompt, aynı veri seti ve eşit concurrency ile yapılır (PLAN §13).
2. **Yüzdelikler zorunlu:** her latency metni p50/p95/p99 raporlar; yalnız
   ortalama yayınlanmaz. Referans yöntem: nearest-rank sıralama.
3. **Ham veri repo'da:** koşu parametreleri (donanım, sürüm, tarih, seed) ve
   ham ölçüm dosyaları sürümlenir. Phase 3'te konum:
   `crates/hermes-runtime/benches/data/` (`phase3-e-bench-report.json` — ham
   örnekler dâhil — ve `phase3-e-bench-report.md`).
4. **Tekrar üretilebilirlik:** bir senaryo, rastgelelik serbest bırakılmadıkça
   aynı ortamda aynı dağılımı üretmelidir; rastgelelik varsa seed kaydedilir.
   Phase 3 senaryoları deterministiktir (rastgelelik yok, seed gerekmez).
5. **Soğuma/karınca yumurtası kuralları:** her koşu öncesi sabit warm-up,
   koşular arasında sabit dinlenme; sürecin kendi telemetrisi
   (`hermes-observability`) süreci en az aykırı değer etkileyecek biçimde
   hafif tutulur.
6. **Tablo disiplini:** tablodaki hiçbir hücre, sürümlenmiş koşu çıktısıyla
   eşleşmeden yayınlanmaz; raporu üreten kod
   (`hermes_runtime::bench::BenchReport`) tabloyu ham örneklerden üretir
   (elle yazılan sayı yayınlanmaz).

## 2. Ölçülecek metrikler (PLAN §13 tablosunun birebir karşılığı)

| Alan | Metrik | Yön |
| --- | --- | --- |
| Startup | Cold start süresi | düşük iyi |
| Idle | RAM tüketimi | düşük iyi |
| Runtime | CPU kullanımı | düşük iyi |
| Tool Engine | Dispatch latency | düşük iyi |
| Scheduler | Task throughput | yüksek iyi |
| HTTP | Requests/sec | yüksek iyi |
| Memory | Recall latency | düşük iyi |
| Storage | Read/write latency | düşük iyi |
| Multi-agent | Eşzamanlı task sayısı | yüksek iyi |
| Gateway | Message throughput | yüksek iyi |
| Reliability | Error rate | düşük iyi |
| Long-running | RAM ve latency stabilitesi (1 saat) | düşük sapmalı iyi |

## 3. Senaryolar (PLAN §13 senaryo listesi)

1. 1 agent, 100 tool call.
2. 10 agent, 1.000 tool call.
3. 100 agent, paralel task.
4. 1.000 session, persistence testi.
5. 10.000 küçük JSON mesajı.
6. 1 saat kesintisiz çalışma (long-running stabilite).
7. Provider timeout ve fallback.
8. Memory retrieval yük testi.
9. Browser ve terminal karma yük testi.
10. Cancellation ve recovery testi.

## 4. Araç seti

- **Criterion** — mikro benchmark (dispatch/parse/marshalling).
- **iai-callgrind** — instruction-level deterministik karşılaştırma.
- **flamegraph / heaptrack** — CPU ve bellek profili.
- **tokio-console** — async görev gözetimi (backpressure, blocking).
- **OpenTelemetry / OTLP** — dağıtık iz sürme (`hermes-observability` Phase 4 stub: `otlp`).
- **In-process metrikler:** `hermes-observability::metrics` — isimli sayaçlar ve
  ring-buffer histogram fasadı; `snapshot()` JSON çıktısı dashboard kaynakları
  ve senaryo betikleri için p50/p95/p99 üretir.
- **`hermes bench` CLI** — Phase 3'te eklendi: protokolü (ham örnek toplama →
  nearest-rank yüzdelikler → JSON + markdown rapor) tek komutta çalıştırır
  (`--json <yol>`, `--markdown <yol>`, `--brief` CI ölçeği).

## 5. Sonuçlar — Phase 3 "E" ilk küme (PLAN §13 senaryo 1–5)

**Koşu ortamı:** Windows / x86_64 · 28 mantıksal çekirdek · Rust 1.100.1
(`stable-x86_64-pc-windows-gnu`) · **profil: debug** (ölçüm masrafı
minimumda; Phase 4 "F" release koşusuyla §7'de yenilendi) · koşu zamanı
2026-12-08T00:19:20Z · tek makine, offline (mock provider/tool, bellek-içi
SQLite, gerçek ağ yok).

**Komut:** `hermes bench` (`cargo run -p hermes-runtime --bin hermes -- bench`)
— standard parametreler: 100 tool call, 10 agent × 100 çağrı, 10 × 1.000
mesaj, 200 recall sorgusu (200 tohum), 50 DAG döngüsü (110 düğüm/döngü).

| Senaryo | Operasyon | Örnek | p50 | p95 | p99 |
| --- | --- | --- | --- | --- | --- |
| tool_dispatch (§13-1) | tek tool çağrısı, tam executor hattı (ms/op) | 100 | 0.010 | 0.010 | 0.058 |
| queue_tool_calls (§13-2) | paylaşımlı tool kuyruğu, 10 paralel agent (ms/op) | 1000 | 0.018 | 0.029 | 0.083 |
| queue_messages (§13-5) | 1.000 küçük JSON mesaj pompası (ms/batch) | 10 | 2.711 | 3.876 | 3.876 |
| memory_recall (§13-8 tohumu) | hibrit retrieval, bellek-içi SQLite (ms/op) | 200 | 1.014 | 2.381 | 3.188 |
| dag_orchestration (§13-3 tohumu) | 110 düğümlük DAG döngüsü (ms/cycle) | 50 | 0.513 | 0.745 | 0.903 |

**Toplu akış throughput'u (aynı koşudan):**

| Senaryo | Throughput |
| --- | --- |
| queue_tool_calls | ~305.000 tool call/s |
| queue_messages | ~347.000 mesaj/s |

**Criterion mikro-bench (aynı makine/oturum; sample_size 10, warm-up 300 ms,
measurement 1 s; median değerler):**

| Bench | time (medyan) |
| --- | --- |
| tool_dispatch/echo_call | 11.85 µs/call |
| queue_tool_calls/agent_batch_100 | 1.002 ms/100 çağrı |
| queue_messages/pump_1000 | 3.466 ms/1000 mesaj |
| memory_recall/hybrid_retrieve | 1.802 ms/query |
| dag_orchestration/wave_cycle_100_plus_chain_10 | 661.6 µs/cycle |

Criterion, CLI protokolünden bağımsız bir dağılım örnekleme yapar; iki tablo
aynı operasyonları ölçtüğü için aynı mertebeyi gösterir (fark: örnekleme
penceresi ve tekilleştirme). Yayın protokolü CLI tablosudur; criterion
regresyon takibi içindir.

**Kapsam notu:** Senaryo 6/7/10 Phase 4 "F" iş akışıyla §7'de yayınlandı
(release profili). Senaryo 4 (1.000 session persistence) profili Phase 4 "G"
iş akışında üretildi (debug etiketli; sürümlenebilir artefakt:
`crates/hermes-storage/tests/data/scenario4-persistence-debug.json`). Senaryo
8'in tohumu (hibrit retrieval) klasik beşlide ölçülür; tam karma-yük profili
(senaryo 9: browser + terminal) henüz yayınlanmadı. Karşılaştırma tablosu
(HERMES RUST ↔ Python Hermes) Python tarafı ölçümü gelene kadar
**doldurulmaz** — aşağıdaki iskelet bilinçli olarak boştur; protokol adımları
§8'dedir:

| Metrik | Yön | HERMES RUST | Referans | Fark |
| --- | --- | --- | --- | --- |
| Idle RAM | düşük iyi | ölçülmedi | ölçülmedi | ölçülmedi |
| Tool dispatch (p50) | düşük iyi | §5 tablosu | ölçülmedi | ölçülmedi |
| Throughput (tasks/sec) | yüksek iyi | §5 tablosu | ölçülmedi | ölçülmedi |
| Cold start (ms) | düşük iyi | ölçülmedi | ölçülmedi | ölçülmedi |
| Error rate (%) | düşük iyi | ölçülmedi | ölçülmedi | ölçülmedi |
| 1h stabilite (latency drift) | düşük iyi | ölçülmedi | ölçülmedi | ölçülmedi |

## 6. Optimizasyon sırası (ölçüm sonrası, PLAN §13)

1. Allocation profiling → 2. CPU profiling → 3. Async task scheduling →
4. Connection pooling → 5. Serialization → 6. Database query optimizasyonu →
7. Lock contention → 8. Cache effectiveness → 9. Memory layout →
10. Backpressure ve bounded queues.

## 7. Sonuçlar — Phase 4 "F" release kümesi (PLAN §13 senaryo 1–3/5 + 6/7/10)

**Koşu ortamı:** Windows / x86_64 · 28 mantıksal çekirdek · Rust 1.100.1
(`stable-x86_64-pc-windows-gnu`) · **profil: release** (opt-level 3,
`lto="thin"`; koşum binary'si `codegen-units=16` env override ile derlendi —
yürütme duvarı notu BENCHMARKS §7 başına ve docs/16 §5'e taşınır) · koşum
zamanı 2026-12-08T13:06–13:32Z · tek makine, offline (mock provider/tool,
bellek-içi SQLite, gerçek ağ yok).

**Yük dürüstlük notu:** her koşumun başında gözlenen `cargo,rustc` süreç
sayısı 3–4 idi ve bunlar düşük CPU'lu (atil/bekleyen) süreçlerdi — ölçüm
pencerelerinde fiilî derleme yükü yoktu. Criterion koşumunda tek seferlik
transient arıza (1. deneme 1,1 dk'da sessiz ölüm) sonrası 2. deneme
tamamlandı; derleme artımlıdır, ölçüme karışmaz.

**Komutlar:** `hermes bench [--fault|--cancel|--longrun] --json/--markdown/
--compare-json` (release binary, `target\release\hermes.exe`) +
`cargo bench -p hermes-runtime`. Ham çıktılar
`crates/hermes-runtime/benches/data/phase4-f-*.json/.md` (+ `.compare.json`
protokol tarafı, `hermes-bench-compare/v1`) altında sürümlenir.

### 7.1 Klasik beşli (CLI, release; koşum 2026-12-08T13:06:51Z)

| Senaryo | Operasyon | Örnek | p50 | p95 | p99 |
| --- | --- | --- | --- | --- | --- |
| tool_dispatch (§13-1) | tek tool çağrısı, tam executor hattı (ms/op) | 100 | 0.005 | 0.005 | 0.019 |
| queue_tool_calls (§13-2) | paylaşımlı tool kuyruğu, 10 paralel agent (ms/op) | 1000 | 0.014 | 0.027 | 0.085 |
| queue_messages (§13-5) | 1.000 küçük JSON mesaj pompası (ms/batch) | 10 | 0.661 | 0.716 | 0.716 |
| memory_recall (§13-8 tohumu) | hibrit retrieval, bellek-içi SQLite (ms/op) | 200 | 0.379 | 0.767 | 0.847 |
| dag_orchestration (§13-3 tohumu) | 110 düğümlük DAG döngüsü (ms/cycle) | 50 | 0.180 | 0.189 | 0.291 |

**Toplu akış throughput'u (aynı koşudan):** queue_tool_calls ~438.000
tool call/s (§5 debug koşusu ~305.000 → ×1,44); queue_messages ~1.497.000
mesaj/s (§5 ~347.000 → ×4,31). Debug→release oranları yönelticidir; profiller
farklı derleme seçenekleri taşır.

### 7.2 Criterion mikro-bench (bench profili, opt-level 3; medyan değerler)

| Bench | time (medyan) | §5 debug medyanı | Oran |
| --- | --- | --- | --- |
| tool_dispatch/echo_call | 1.980 µs/call | 11.85 µs | ×6,0 |
| queue_tool_calls/agent_batch_100 | 185.6 µs/100 çağrı | 1.002 ms | ×5,4 |
| queue_messages/pump_1000 | 639.0 µs/1000 mesaj | 3.466 ms | ×5,4 |
| memory_recall/hybrid_retrieve | 737.2 µs/query | 1.802 ms | ×2,4 |
| dag_orchestration/wave_cycle_100_plus_chain_10 | 207.6 µs/cycle | 661.6 µs | ×3,2 |

Örneklem: sample_size 10, warm-up 300 ms, measurement 1 s. Outlier
istatistikleri: her bench'te ≤2/10 mild; tek "high severe" outlier istatistiğidir,
regresyon değildir (baseline karşılaştırması profiller arası olduğundan
yöneltici okunur — criterion summary
`benches/data/phase4-f-criterion-summary.txt`).

### 7.3 Senaryo 7 — provider timeout + fallback zinciri (koşum 13:07:08Z; 10 koşum/durum)

| Durum | Tespit p50 (ms) | Failover p50 (ms) | Deneme (p50) | Kurtaran koşum |
| --- | --- | --- | --- | --- |
| timeout (asılı birincil hedef; istemci bütçesi 250 ms → `Timeout` sınıfı) | 259.532 | 253.194 | 2.0 | 10/10 |
| server_5xx (anlık 5xx → `Server` sınıfı; bir sonraki hedefe geçiş) | 0.000 | 0.001 | 2.0 | 10/10 |
| network_refused (bağlantı reddi → `Network` sınıfı) | 0.000 | 0.001 | 2.0 | 10/10 |
| half_stream (akış açıldı, olaylar aktı, bağlantı koptu) | 0.001 | 0.001 | 1.0 | 0/10 (failover yok sözleşmesi) |

> Sağlıklı temel p50: 0,000 ms (mock echo). `half_stream`'de orta-akış
> failover P0'da yapılmaz (docs/04 §4.3); hata akış öğesi olarak yüzeye
> akar — zincir denemesi 1 kalır. Sözleşme, gerçek `CompatibleTransport`
> üzerinde `tests/provider_faults_wiremock.rs` ile ayrıca doğrulanır
> (5xx→Server, bağlantı reddi→Network, asılı istek→istemci bütçesi,
> yarı-yanıt→hata öğesi).

### 7.4 Senaryo 10 — iptal + kurtarma (koşum 13:07:35Z; 5 probe, asılı 5 sn, iptal anı 100 ms)

| Metrik | Değer |
| --- | --- |
| İptal gecikmesi p50/p95/p99 (ms) | 0.085 / 0.243 / 0.243 |
| TurnCancelled event (5/5 probe) | true ×5 |
| Checkpoint yeniden yükleme (ms) | 7.267 (başarılı) |
| Restart tamamlanma (ms) | 6.194 (tamamlandı) |

### 7.5 Senaryo 6 — uzun koşu stabilitesi

**Tam koşum (1 saat, 3600 sn / 500 ms tick; koşum başlangıcı
2026-12-08T14:35:31Z; ~60,1 dk; koşum öncesi 5 `cargo,rustc` süreci —
tümü CPU≈0 atil, fiilî derleme yükü YOK: sessiz pencere):**

| Metrik | Değer (1 saat) | Pilot (300 sn) |
| --- | --- | --- |
| Örnek / turn tamamlandı/hata | 6700 · 6700/0 | 447 · 447/0 |
| Turn gecikmesi p50 (ms) | 2.983 | 164.119 |
| Turn gecikmesi p95 (ms) | 299.381 | 1.289.922 |
| Turn gecikmesi p99 (ms) | 707.217 | 1.995.863 |
| İlk yarı p50 → ikinci yarı p50 (ms) | 3.350 → 2.997 | 237.183 → 86.262 |
| Latency drift (iki-yarı p50, %) | −10.531 | −63.631 |
| Working set ilk/son/max (MB) | 6.9 / 7.4 / 7.4 | 6.9 / 6.9 / 6.9 |
| Working set büyüme (MB/saat) | +0.543 | +0.468 |
| Checkpoint yazım hatası | 0 | 0 |

> **Okuma:** steady-state turn p50 ~3 ms (pilotun 164 ms'lik p50'si ilk
> turların ısınma etkisiydi; 1 saatlik pencerede ısınma örnekler içinde
> erir). Kuyruk (p95 ~0,3 sn, p99 ~0,7 sn) checkpoint dosya yazımlarının
> dosya-sistemi/AV etkileşimini taşır; turn başına yeni checkpoint dosyası
> yazılır (`longrun-N` oturumları) — kalıcılık bütünlüğü için kasıtlıdır.
> **Bellek: working set 6,9 → 7,4 MB (+0,543 MB/saat; 6.700 turda
> plato) — sızıntı sinyali YOK.** Drift −%10,5: ikinci yarı p50 birinci
> yarıdan hafif düşük (ısınma sonrası oturma); regressif büyüme sinyali YOK.
> Hiçbir tur hata ile kapanmadı ve checkpoint hatası üretmedi — 1 saat
> kesintisiz çalışma sözleşmesi sağlanır.

### 7.6 Karşılaştırma protokolü (`hermes-bench-compare/v1`)

Rust tarafı protokol JSON'ları her koşumla üretildi (`--compare-json`):
`phase4-f-classic.compare.json`, `phase4-f-fallback.compare.json`,
`phase4-f-cancel.compare.json` (+ longrun pilot/tam koşum). `profile:
"release"` etiketli; `notes` alanı boşken şemaya göre atlanır
(`skip_serializing_if`). Python (base-hermes) tarafı ölçümü gelene kadar
karşılaştırma tablosu **doldurulmaz** — §5'teki iskelet disiplini aynen
geçerlidir; `hermes bench --compare RUST.json PYTHON.json` hattı hazırdır
(docs/16 §3).

### 7.7 Bilinen sınırlar (okuma rehberi)

Bu bölüm, §5/§7 sayılarının **dürüst yorum sınırlarını** sabitler; hiçbir
tablodaki hücre bu sınırlar okunmadan tek başına alıntılanmaz (§1.6):

1. **Mock provider ölçümüdür:** tüm koşumlar offline mock provider/tool ile
   yapıldı; ölçülen büyüklük **motor masrafıdır** (dispatch, kuyruk, bağlam,
   checkpoint), gerçek model/HTTP gecikmesi değildir. Gerçek uçların
   latency'si bu tablolarla iddia edilemez.
2. **I/O etkisi kuyrukta:** turn başına checkpoint dosyası yazılır; p95/p99
   kuyruğunun önemli bölümü dosya-sistemi/AV etkileşimini taşır (§7.5).
   Depolama ortamı (SSD/dizüstü/AV ürünü) değiştiğinde kuyruk sayıları kayar.
3. **Paylaşımlı makine, yöneltilmiş oranlar:** koşum ortamı 28 mantıksal
   çekirdekli paylaşımlı bir Windows makinesidir; mutlak sayılar koşudan
   koşua oynar. Bu yüzden §5 (debug) ↔ §7 (release) karşılaştırmaları **oran
   olarak yönelticidir**; profiller farklı derleme seçenekleri taşır (§7.1).
4. **Ölçüm binary'si tek-CGU notu:** §7 koşumları `codegen-units=16` env
   override ile derlenen binary ile yapıldı; `lto="thin"` + varsayılan CGU
   sayısıyla yenileme entegratör release penceresine kalmıştır (docs/16 §5
   duvar notu). Binary üretim seçimi ile çalışma zamanı davranışı arasındaki
   yön **ölçülmeden söylenmez**; yenileme koşusu geldiğinde §7 başlığı
   güncellenir.
5. **Criterion örneklemesi küçük:** `sample_size 10` — criterion tablosu
   regresyon takibi içindir; yayın protokolü CLI tablosudur (§4).
6. **Policy karar yolu O(kural):** G'nin 10K-kural stresi doğrusal taramanın
   taban çizgisini sabitledi (docs/phase4-g notları); 100K+ kural ölçeğine
   çıkılacaksa yeniden ölçüm zorunludur.
7. **Bellek gözlemi yaklaşık üst sınır:** working-set ölçümleri süreç dışı
   örneklemedir (`PrivateMemorySize64`; workspace `unsafe_code=forbid`
   nedeniyle allocator-sayan yöntem kullanılamaz) — mutlak değer değil,
   **büyüme eğrisi** okunur (§7.5: 6.700 turda plato).
8. **Senaryo 4 profili debug etiketli:** G teslimi p50/p95/p99 debug
   profilinde üretildi; release yenilemesi ayrı koşum penceresi işidir.
9. **1 saatlik pencere:** longrun iddiası 1 saatlik gözlemle sınırlıdır;
   günler-ölçekli koşularda RAM/drift davranışı dışbükey değildir.

---

## 8. base-hermes karşılaştırma — protokol iskeleti (sayılar manuel koşumla gelir)

Bu bölüm **bilinçli olarak sayısızdır**: Python (base-hermes) tarafı ölçümü
manuel koşumla üretilir ve gelene kadar hiçbir karşılaştırma hücresi
doldurulmaz (§1.6 tablo disiplini; uydurma sayı YOK). Normatif metrik
kimlikleri, şema ve Python tarafı adımları docs/16 §3'tedir; buradaki iskelet
operatöre **sırayı** sabitler:

1. **Adil koşum önşartı (§1.1):** aynı makine, aynı güç planı, benzer arka
   plan yükü; her iki taraf için koşum öncesi yük dürüstlük notu toplanır
   (§7 başındaki `cargo,rustc` süreç sayımı kalıbı aynen uygulanır).
2. **Rust tarafı (otomatik):**
   `hermes bench --compare-json <yol>` — klasik beşli, `--longrun`,
   `--fault`, `--cancel` modlarının her biri protokol JSON'u üretir
   (docs/16 §3.4; gerçekleme `bench/compare.rs`).
3. **Python tarafı (MANUEL):** base-hermes'in kendi ölçüm düzeniyle aynı
   senaryolar koşulur; ham örneklerden nearest-rank p50/p95/p99 hesaplanır ve
   `hermes-bench-compare/v1` şemasına (`side: "python"`, `machine`,
   `profile: "CPython <sürüm>, default"`, `notes`) dökülür (docs/16 §3.5).
   Çıktı `crates/hermes-runtime/benches/data/` altına sürümlenir.
4. **Tablo üretimi (iki bağımsız gerçekleme, çapraz kontrol):**
   `scripts/bench-compare.ps1 -Rust <rust>.json -Python <python>.json -Out <tablo>.md`
   veya `hermes bench --compare <rust>.json <python>.json` (docs/16 §3.6).
   Bir kimlik yalnız bir tarafta varsa satır `ölçülmedi` hücreleriyle basılır
   — kısmi karşılaştırma geçerlidir, şema ihlali değildir.
5. **Yayın:** tablo, iki tarafın sürümlenmiş protokol JSON'u ile **birlikte**
   BENCHMARKS.md'ye girer; tablodaki her hücre sürümlenmiş çıktıyla
   eşleşir. Fark katı tek yön raporlar: latency'de `python_p50/rust_p50`,
   throughput'ta `rust/python`; `>1` = RUST avantajlı.

Karşılaştırma tablosunun yer tutucusu §5 sonundadır (iskelet; `ölçülmedi`
hücreleri). İlk Python koşumu geldiğinde tablo §8.1 olarak buraya, protokol
JSON'ları `benches/data/`'ya eklenir ve bu bölüm "yayınlandı" durumuna alınır.
