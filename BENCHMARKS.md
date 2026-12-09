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
(senaryo 9: browser + terminal) henüz yayınlanmadı. Klasik beşlinin
Python (base-hermes) karşılaştırması §8.1'de yayınlandı; aşağıdaki
kullanıcı-dilli iskelet, orada karşılanmayan metrikler (Idle RAM, cold start,
error rate, 1h stabilite) iki tarafta da ölçülmedikçe boş kalır:

| Metrik | Yön | HERMES RUST | Referans | Fark |
| --- | --- | --- | --- | --- |
| Idle RAM | düşük iyi | ölçülmedi | ölçülmedi | ölçülmedi |
| Tool dispatch (p50) | düşük iyi | §7.1 (0.002 ms) | §8.1 (1.762 ms) | ×979 (RUST avantajlı) |
| Throughput (tasks/sec) | yüksek iyi | §7.1 (~558K/s) | §8.1 (~471/s) | ×1183 (RUST avantajlı) |
| Cold start (ms) | düşük iyi | ölçülmedi | ölçülmedi | ölçülmedi |
| Error rate (%) | düşük iyi | ölçülmedi | ölçülmedi | ölçülmedi |
| 1h stabilite (latency drift) | düşük iyi | ölçülmedi | ölçülmedi | ölçülmedi |

## 6. Optimizasyon sırası (ölçüm sonrası, PLAN §13)

1. Allocation profiling → 2. CPU profiling → 3. Async task scheduling →
4. Connection pooling → 5. Serialization → 6. Database query optimizasyonu →
7. Lock contention → 8. Cache effectiveness → 9. Memory layout →
10. Backpressure ve bounded queues.

## 7. Sonuçlar — v1.0.0 tek-CGU release kümesi (Phase 4 F kümesinin yenilemesi; PLAN §13 senaryo 1–3/5 + 6/7/10)

**Koşu ortamı:** Windows / x86_64 · 28 mantıksal çekirdek · Rust 1.100.1
(`stable-x86_64-pc-windows-gnu`) · **profil: release** (opt-level 3,
`lto="thin"`, `codegen-units=1` — kök profilinin kendisi; **env override
YOK**: bu küme lansman binary'sinin gerçek derleme seçenekleriyle ölçüldü) ·
koşum zamanı 2026-12-09T12:46–13:57Z · tek makine, offline (mock provider/tool,
bellek-içi SQLite, gerçek ağ yok).

**Yük dürüstlük notu:** pencerede tek koşum yürütüldü; klasik beşli başında
`cargo,rustc` süreç sayısı **0** örneklendi (fiilî derleme yükü yok).
Criterion ve longrun başında ayrı süreç örneği alınmadı; longrun arka plan
kabuğunda yalnızken diğer kabuklarda yalnız hafif dosya okuma yapıldı.

**Komutlar:** `hermes bench [--fault|--cancel|--longrun] --json/--markdown/
--compare-json` (release binary, `target\release\hermes.exe`, v1.0.0) +
`cargo bench -p hermes-runtime`. Ham çıktılar
`crates/hermes-runtime/benches/data/phase5-v1-tekcgu-*.json/.md`
(+ `.compare.json` protokol tarafı, `hermes-bench-compare/v1`) altında
sürümlenir. Önceki küme (Phase 4 F; `codegen-units=16` env override'lı):
`phase4-f-*` dosyaları kanıt olarak korunur; aşağıdaki tablolar yenilenen
kümenin sayılarını taşır.

### 7.1 Klasik beşli (CLI, release; koşum 2026-12-09T12:46:23Z)

| Senaryo | Operasyon | Örnek | p50 | p95 | p99 |
| --- | --- | --- | --- | --- | --- |
| tool_dispatch (§13-1) | tek tool çağrısı, tam executor hattı (ms/op) | 100 | 0.002 | 0.002 | 0.006 |
| queue_tool_calls (§13-2) | paylaşımlı tool kuyruğu, 10 paralel agent (ms/op) | 1000 | 0.010 | 0.022 | 0.077 |
| queue_messages (§13-5) | 1.000 küçük JSON mesaj pompası (ms/batch) | 10 | 0.632 | 0.790 | 0.790 |
| memory_recall (§13-8 tohumu) | hibrit retrieval, bellek-içi SQLite (ms/op) | 200 | 0.409 | 0.829 | 1.021 |
| dag_orchestration (§13-3 tohumu) | 110 düğümlük DAG döngüsü (ms/cycle) | 50 | 0.186 | 0.215 | 0.345 |

**Toplu akış throughput'u (aynı koşudan):** queue_tool_calls ~558.000
tool call/s (CGU16 kümesi ~438.000 → ×1,27); queue_messages ~1.554.000
mesaj/s (CGU16 ~1.497.000 → ×1,04).

### 7.2 Criterion mikro-bench (bench profili, opt-level 3; medyan değerler)

| Bench | time (medyan) | CGU16 kümesi (Phase 4) | Değişim |
| --- | --- | --- | --- |
| tool_dispatch/echo_call | 3.903 µs/call | 1.980 µs | ×1,97 yavaş |
| queue_tool_calls/agent_batch_100 | 350.3 µs/100 çağrı | 185.6 µs | ×1,89 yavaş |
| queue_messages/pump_1000 | 957.4 µs/1000 mesaj | 639.0 µs | ×1,50 yavaş |
| memory_recall/hybrid_retrieve | 1.3132 ms/query | 737.2 µs | ×1,78 yavaş |
| dag_orchestration/wave_cycle_100_plus_chain_10 | 299.8 µs/cycle | 207.6 µs | ×1,44 yavaş |

Örneklem: sample_size 10, warm-up 300 ms, measurement 1 s (ham tam log:
`benches/data/phase5-v1-tekcgu-criterion-full.log.txt`). **Dürüst yön notu:**
tek-CGU, CLI release binary'sini hızlandırırken (§7.1) criterion *bench
profili* medyanlarını CGU16 kümesine göre tekdüze yavaşlattı (×1,4–2,0).
Bu ölçülen bir yön değişimidir: "tek-CGU her yerde hızlı" iddiası
YOKTUR. İki profil farklı derleme seçenekleri taşır; kullanıcı-dilli
tablolar CLI ölçümüdür (§7.1), criterion tablosu regresyon takibidir
(§7.7-4/5).

### 7.3 Senaryo 7 — provider timeout + fallback zinciri (koşum 2026-12-09T12:46:43Z; 10 koşum/durum)

| Durum | Tespit p50 (ms) | Failover p50 (ms) | Deneme (p50) | Kurtaran koşum |
| --- | --- | --- | --- | --- |
| timeout (asılı birincil hedef; istemci bütçesi 250 ms → `Timeout` sınıfı) | 253.435 | 253.768 | 2.0 | 10/10 |
| server_5xx (anlık 5xx → `Server` sınıfı; bir sonraki hedefe geçiş) | 0.001 | 0.001 | 2.0 | 10/10 |
| network_refused (bağlantı reddi → `Network` sınıfı) | 0.000 | 0.001 | 2.0 | 10/10 |
| half_stream (akış açıldı, olaylar aktı, bağlantı koptu) | 0.001 | 0.001 | 1.0 | 0/10 (failover yok sözleşmesi) |

> Sağlıklı temel p50: 0,000 ms (mock echo). `half_stream`'de orta-akış
> failover P0'da yapılmaz (docs/04 §4.3); hata akış öğesi olarak yüzeye
> akar — zincir denemesi 1 kalır. Sözleşme, gerçek `CompatibleTransport`
> üzerinde `tests/provider_faults_wiremock.rs` ile ayrıca doğrulanır
> (5xx→Server, bağlantı reddi→Network, asılı istek→istemci bütçesi,
> yarı-yanıt→hata öğesi).

### 7.4 Senaryo 10 — iptal + kurtarma (koşum 2026-12-09T12:46:48Z; 5 probe, asılı 5 sn, iptal anı 100 ms)

| Metrik | Değer |
| --- | --- |
| İptal gecikmesi p50/p95/p99 (ms) | 0.056 / 0.124 / 0.124 |
| TurnCancelled event (5/5 probe) | true ×5 |
| Checkpoint yeniden yükleme (ms) | 7.143 (başarılı) |
| Restart tamamlanma (ms) | 7.971 (tamamlandı) |

### 7.5 Senaryo 6 — uzun koşu stabilitesi

**Tam koşum (1 saat, 3600 sn / 500 ms tick; 2026-12-09 ~12:58–13:57Z;
longrun tek arka plan kabuğunda yalnız yürütüldü — sessiz pencere):**

| Metrik | Değer (1 saat) | Pilot (300 sn) |
| --- | --- | --- |
| Örnek / turn tamamlandı/hata | 7012 · 7012/0 | 584 · 584/0 |
| Turn gecikmesi p50 (ms) | 2.258 | 2.592 |
| Turn gecikmesi p95 (ms) | 398.529 | 533.070 |
| Turn gecikmesi p99 (ms) | 631.607 | 666.599 |
| İlk yarı p50 → ikinci yarı p50 (ms) | 2.283 → 2.260 | 2.630 → 2.572 |
| Latency drift (iki-yarı p50, %) | −0.981 | −2.209 |
| Working set ilk/son/max (MB) | 7.4 / 7.9 / 8.0 | 7.5 / 7.5 / 7.5 |
| Working set büyüme (MB/saat) | +0.543 | +0.609 |
| Checkpoint yazım hatası | 0 | 0 |

> **Okuma:** steady-state turn p50 ~2,3 ms — CGU16 kümesindeki ~3,0 ms'den
> düşük; pilotun ısınma p50'si bu kümede görünmüyor (pilot 2,6 ms ile
> başladı, tam koşum 2,3 ms'ye oturdu). Kuyruk (p95 ~0,4 sn, p99 ~0,6 sn)
> checkpoint dosya yazımlarının dosya-sistemi/AV etkileşimini taşır; turn
> başına yeni checkpoint dosyası yazılır (`longrun-N` oturumları) —
> kalıcılık bütünlüğü için kasıtlıdır. **Bellek: working set 7,4 → 7,9 MB
> (+0,543 MB/saat; plato) — sızıntı sinyali YOK.** Drift **−%0,98**
> (CGU16 kümesinde −%10,5 idi; bu kümede ilk/ikinci yarı p50 neredeyse
> özdeş — daha sıkı stabilite). 7012 turun tamamı hatasız kapandı ve
> checkpoint hatası üretmedi — 1 saat kesintisiz çalışma sözleşmesi
> v1.0.0 binary'siyle de sağlanır.

### 7.6 Karşılaştırma protokolü (`hermes-bench-compare/v1`)

Rust tarafı protokol JSON'ları her koşumla üretildi (`--compare-json`):
v1.0.0 kümesinde `phase5-v1-tekcgu-classic.compare.json` (+ fault/cancel/
longrun koşumlarının JSON/MD çıktıları); Phase 4 kümesinde
`phase4-f-classic/fallback/cancel.compare.json`. `profile: "release"`
etiketli; `notes` alanı boşken şemaya göre atlanır
(`skip_serializing_if`). Python (base-hermes) tarafı ölçümü §8.1'de
yayınlandı (klasik beşli karşılıkları; `phase5-v1-tekcgu-python-classic
.compare.json`); `hermes bench --compare RUST.json PYTHON.json` hattı bu
koşumla uçtan uca doğrulandı (docs/16 §3).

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
4. **Ölçüm binary'si tek-CGU yenilemesi yapıldı (2026-12-09):** §7 tabloları
   artık lansman profilinin gerçek derleme seçenekleriyle (override'sız,
   `codegen-units=1`) ölçüldü. Sonuç profille ayrışır: CLI release binary'si
   hızlandı (§7.1), criterion bench profili CGU16 kümesine göre tekdüze
   yavaşladı (§7.2 — dürüst yön notu orada). "Tek-CGU her yerde hızlı"
   iddiası YOKTUR; tabloların taşıdığı etiket bu kümenin kendisidir.
   Phase 4'ün CGU16 kümesi `phase4-f-*` dosyalarında karşılaştırma bazlarıyla
   korunur.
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

## 8. base-hermes karşılaştırma — protokol (adım listesi + yayınlanan ilk küme)

Bu bölüm karşılaştırma protokolünün **operatör sırasını** sabitler ve
§8.1'de ilk yayınlanan Python koşumunu taşır. Normatif metrik kimlikleri,
şema ve Python tarafı adımları docs/16 §3'tedir.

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
   Çıktı `crates/hermes-runtime/benches/data/` altına sürümlenir. Koşum
   betiği: `scripts/py/bench_python_side.py` (base-hermes'i salt-okunur
   import eder; offline disiplin + Rust↔Python eşleme tablosu betik
   docstring'indedir).
4. **Tablo üretimi (iki bağımsız gerçekleme, çapraz kontrol):**
   `scripts/bench-compare.ps1 -Rust <rust>.json -Python <python>.json -Out <tablo>.md`
   veya `hermes bench --compare <rust>.json <python>.json` (docs/16 §3.6).
   Bir kimlik yalnız bir tarafta varsa satır `ölçülmedi` hücreleriyle basılır
   — kısmi karşılaştırma geçerlidir, şema ihlali değildir.
5. **Yayın:** tablo, iki tarafın sürümlenmiş protokol JSON'u ile **birlikte**
   BENCHMARKS.md'ye girer; tablodaki her hücre sürümlenmiş çıktıyla
   eşleşir. Fark katı tek yön raporlar: latency'de `python_p50/rust_p50`,
   throughput'ta `rust/python`; `>1` = RUST avantajlı.

### 8.1 Yayınlanan ilk karşılaştırma — klasik beşli karşılıkları (2026-12-09 koşumu)

**Koşum ortamı:** Rust ve Python aynı makinede (Windows / x86_64 · 28
mantıksal çekirdek · paylaşımlı masaüstü) ayrı pencerelerde ölçüldü. Rust
tarafı §7'nin v1.0.0 tek-CGU release kümesidir (2026-12-09T12:46:23Z).
Python tarafı: **CPython 3.14.6, default** (GIL açık) · koşum zamanı
2026-12-09T14:29:38Z · offline (bench/echo aracı, yerel SQLite, gerçek ağ
yok; ölçülen hiçbir senaryo hattı ağ erişimi yapmaz).

**Yük dürüstlük notu:** Python koşumu başında süreç örneği: toplam 439
süreç, 5 python süreci (koşum süreci dâhil) — paylaşımlı masaüstünün sıradan
arka plan yükü (tarayıcı/IDE/AV); derleme yükü yok. §7.7-3'ün "paylaşımlı
makine, yöneltilmiş oranlar" uyarısı bu tablo için aynen geçerlidir: oranlar
yönlendiricidir, mutlak sayılar makineden makineye oynar.

**Python tarafı ölçüm noktaları (karşılık eşlemesi):** `tool_dispatch` =
`tools.calls.handle_function_call` tam hattı (arg coercion → alias → Tool
Search bridge → middleware → guard → registry dispatch; mock echo'nun
karşılığı olarak registry'e kayıtlı `bench_echo` aracı); `queue_tool_calls` =
aynı hatta 10 worker-thread üzerinden paylaşılan 1.000 çağrı
(base-hermes'in kendi eşzamanlı tool executor'u da thread havuzuyla koşar);
`queue_messages` = json.dumps/loads + `asyncio.Queue(64)` pompası (Rust
tarafının serde_json + bounded mpsc(64) pump'ının yığın-ilkel karşılığı;
gateway platform pompası ağ bağlantısı ister → kullanılmadı);
`memory_recall` = `persistence/sqlite` FTS5 `search_messages` (200 tohum
mesaj + 200 sorgu; Rust'ın bellek-içi SQLite FTS5 retrieval'ının
karşılığı). Eşleme tablosu ve offline disiplin
`scripts/py/bench_python_side.py` docstring'indedir.

**Ortam dürüstlük notu:** base-hermes bu makinede PM ortamıyla kurulmamıştı;
betik yalnız ölçülenecek modüllerin import zincirini kapatan **minimal pip
seti** kullandı (`scripts/py/requirements-pybench.txt`; sürümler base-hermes
`uv.lock` pinlerinden). Kurulum, ölçümün değil inşanın parçasıdır (Rust
tarafında cargo'nun crates.io erişimiyle aynı statüde); ölçülen hiçbir yol
ağa çıkmaz. Tam PM ortamıyla yeniden ölçüm yapılırsa etiket
`CPython 3.14.6, PM venv` olarak yenilenir.

**Protokol artefaktları (sürümlü):**
`crates/hermes-runtime/benches/data/phase5-v1-tekcgu-classic.compare.json`
(rust) + `phase5-v1-tekcgu-python-classic.compare.json` (python; ham
örnekler `phase5-v1-tekcgu-python-classic.raw.json`) + tablo
`phase5-v1-tekcgu-compare-table.md` (`scripts/bench-compare.ps1` çıktısı).
Çapraz kontrol: `hermes bench --compare` (Rust okuyucusu) Python
dosyasını aynı doğrulama kurallarıyla kabul etti ve özdeş sayıları
üretti (docs/16 §3.6 iki-gerçekleme kuralı).

| Metrik | Birim | Yön | RUST p50 | RUST p95 | PYTHON p50 | PYTHON p95 | Fark katı |
| --- | --- | --- | --- | --- | --- | --- | --- |
| tool_dispatch | ms/op | ↓ (düşük iyi) | 0.002 | 0.002 | 1.762 | 2.639 | 978.944 |
| queue_tool_calls | ms/op | ↑ (yüksek iyi) | 0.010 | 0.022 | 20.983 | 23.687 | 1183.057 |
| queue_messages | ms/batch | ↑ (yüksek iyi) | 0.632 | 0.790 | 6.118 | 6.407 | 9.565 |
| memory_recall | ms/op | ↓ (düşük iyi) | 0.409 | 0.829 | 0.695 | 1.139 | 1.700 |
| dag_orchestration | ms/cycle | ↓ (düşük iyi) | 0.186 | 0.215 | ölçülmedi | ölçülmedi | ölçülmedi |

> **dag_orchestration (Python) ölçülmedi:** base-hermes'te DAG/dalga
> zamanlayıcı bileşeni yoktur; mevcut orkestrasyon gerçeklemesi
> (`delegate_task` alt ajan sürüsü) her düğümü tam model çağrısına açar ve
> birim olarak karşılaştırılamaz (ms/cycle ≠ dakika/batch). Kendi
> yazdığımız bir dalga koşucusunu ölçmek base-hermes'i değil betiği ölçer
> diye tercih edilmedi; kısmi karşılaştırma docs/16 §3.3 gereği geçerlidir.

> **queue_tool_calls GIL notu:** Python tarafında 10 worker-thread
> çekişmesi per-call p50'yi tekil dispatch'in ~12 katına çıkarır
> (1.76 → 20.98 ms) ve toplam throughput'u tek-iplik sıralı koşumun bile
> altına indirir (~471 op/s). Bu, ölçülen gerçek davranıştır:
> base-hermes'in eşzamanlı tool yürütmesi de GIL altındaki thread
> havuzudur. "10 paralel agent" senaryosunun Python karşılığı ölçeklenmez —
> tabloyu okurken bu yön unutulmamalıdır.

> **memory_recall kapsam notu:** iki taraf aynı SQLite FTS5 ailesini
> kullanır ama hedef veri farklıdır (Rust: memory episode motoru; Python:
> oturum mesaj arama). ×1,7 kat, "farklı motorların FTS5 retrieval
> maliyeti" olarak okunmalıdır; birebir aynı veri modelinin kıyası
> DEĞİLDİR.

> **queue_messages kapsam notu:** ölçülen birim yığın ilkelidir
> (serileştir + bounded kanal + ayrıştır); üstüne platform/gateway
> protokolü binmez. ×9,6 kat motor-ilişkisiz yığın farkıdır.
