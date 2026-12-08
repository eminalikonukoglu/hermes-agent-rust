# HERMES RUST — Benchmark Protokolü

> **Kaynak:** [PLAN.md](PLAN.md) §13 (performans optimizasyon laboratuvarı).
> **İlke:** "Python'dan X kat hızlı" tarzı benchmark'sız iddia **yoktur**.
> Yalnızca bu protokolle üretilmiş, tekrar üretilebilir sonuçlar yayınlanır
> (PLAN §21.5). İlk ölçüm kümesi Phase 3 "E" iş akışında üretildi (§5); ham
> veri `crates/hermes-runtime/benches/data/` altında sürümlenir (repo kökü
> `benchmarks/` dizini Phase 4'te açılacaktır; veri o zaman taşınır).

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
 minimumda; Phase 4 release koşusu ile yenilenecek) · koşu zamanı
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

**Kapsam notu:** Senaryo 4 (1.000 session persistence) ve 6–10 (long-running,
fallback, karma yük, cancellation) Phase 4'te `benchmarks/` diziniyle gelir.
Karşılaştırma tablosu (HERMES RUST ↔ Python Hermes) Python tarafı ölçümü
gelene kadar **doldurulmaz** — aşağıdaki iskelet bilinçli olarak boştur:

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

> **Durum: TASLAK** — tablo hücreleri yalnızca sürümlenmiş koşum çıktısıyla
> doldurulur (§1 madde 6 tablo disiplini; uydurma sayı yayınlanmaz). Bu
> bölümün koşumları Phase 4 "F" iş akışının kapanış penceresinde yapılır.

**Koşu ortamı:** Windows / x86_64 · 28 mantıksal çekirdek · Rust 1.100.1
(`stable-x86_64-pc-windows-gnu`) · **profil: release** (opt-level 3,
`lto="thin"`; koşum binary'si `codegen-units=16` env override ile
derlenir — yürütme duvarı notu aşağıda) · tek makine, offline (mock
provider/tool, bellek-içi SQLite, gerçek ağ yok).

**Yürütme duvarı notu (dürüstlük):** Bu makinede uzun derlemeler ~60 dakika
civarında ortam düzeyinde kesilmektedir (pipe-blokaj + oturum turu kapanması;
Volsnap gölge kopya olayları eşlik etti). `[profile.release]
codegen-units=1` ayarıyla final LTO bağlantısı bu duvarı aştığından koşum
binary'si `CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16` env override ile
derlenir; optimizasyon düzeyi (opt-level 3) ve `lto="thin"` korunur. Fark,
entegratör `[profile.profiling]` önerisiyle birlikte docs/16 §6'ya not
edilmiştir; tek-CGU release yenilemesi entegratör penceresine bırakılır.

**Yük dürüstlük notu:** Dağıtık üretimde diğer agent'lar aynı makinede
derleme çalıştırabilmektedir. Her koşumun başında `cargo,rustc` süreç sayısı
gözlemlenir ve koşum notuna yazılır; yoğun pencerede koşan ölçümler
"yük: yüksek" etiketi taşır. Longrun (senaryo 6) mümkün olan en sessiz
pencerede koşulur.

**Komutlar (koşum sırası):**

1. Klasik beşli: `hermes bench --json … --markdown … --compare-json …`
2. Senaryo 7: `hermes bench --fault --json … --markdown … --compare-json …`
3. Senaryo 10: `hermes bench --cancel --json … --markdown … --compare-json …`
4. Criterion: `cargo bench -p hermes-runtime` (bench profili, opt-level 3)
5. Senaryo 6 (EN SON): `hermes bench --longrun --seconds 3600 --interval-ms
   500 …` — önce 300–600 sn'lik pilot; tam koşum makinenin sessiz
   penceresinde.

Ham çıktılar `crates/hermes-runtime/benches/data/phase4-f-*.json/.md`
altında sürümlenir; her JSON `meta` bloğu taşır (`generated_at_utc`, `os`,
`arch`, `profile`, `parallelism`, `protocol` — bkz. docs/16 §6).

### 7.1 Klasik beşli (CLI, release)

| Senaryo | Operasyon | Örnek | p50 | p95 | p99 |
| --- | --- | --- | --- | --- | --- |
| tool_dispatch (§13-1) | tek tool çağrısı, tam executor hattı (ms/op) | ölçülmedi | ölçülmedi | ölçülmedi | ölçülmedi |
| queue_tool_calls (§13-2) | paylaşımlı tool kuyruğu, 10 paralel agent (ms/op) | ölçülmedi | ölçülmedi | ölçülmedi | ölçülmedi |
| queue_messages (§13-5) | 1.000 küçük JSON mesaj pompası (ms/batch) | ölçülmedi | ölçülmedi | ölçülmedi | ölçülmedi |
| memory_recall (§13-8 tohumu) | hibrit retrieval, bellek-içi SQLite (ms/op) | ölçülmedi | ölçülmedi | ölçülmedi | ölçülmedi |
| dag_orchestration (§13-3 tohumu) | 110 düğümlük DAG döngüsü (ms/cycle) | ölçülmedi | ölçülmedi | ölçülmedi | ölçülmedi |

### 7.2 Criterion mikro-bench (bench profili, opt-level 3)

| Bench | time (medyan) |
| --- | --- |
| tool_dispatch/echo_call | ölçülmedi |
| queue_tool_calls/agent_batch_100 | ölçülmedi |
| queue_messages/pump_1000 | ölçülmedi |
| memory_recall/hybrid_retrieve | ölçülmedi |
| dag_orchestration/wave_cycle_100_plus_chain_10 | ölçülmedi |

### 7.3 Senaryo 7 — provider timeout + fallback zinciri (release CLI)

| Arıza | Tespit p50 (ms) | Failover p50 (ms) | Deneme (p50) | Kurtaran koşum |
| --- | --- | --- | --- | --- |
| timeout | ölçülmedi | ölçülmedi | ölçülmedi | ölçülmedi |
| server_5xx | ölçülmedi | ölçülmedi | ölçülmedi | ölçülmedi |
| network_refused | ölçülmedi | ölçülmedi | ölçülmedi | ölçülmedi |
| half_stream (tespit) | ölçülmedi | ölçülmedi | ölçülmedi | ölçülmedi (failover yok) |

### 7.4 Senaryo 10 — iptal + kurtarma (release CLI)

| Metrik | Değer |
| --- | --- |
| İptal gecikmesi p50/p95/p99 (ms) | ölçülmedi |
| Checkpoint yeniden yükleme (ms) | ölçülmedi |
| Restart tamamlanma (ms) | ölçülmedi |

### 7.5 Senaryo 6 — 1 saat uzun koşu (release CLI)

| Metrik | Değer |
| --- | --- |
| Turn gecikmesi p50/p95/p99 (ms) | ölçülmedi |
| Latency drift (iki-yarı p50, %) | ölçülmedi |
| Working set ilk/son/max (MB) | ölçülmedi |
| Working set büyüme (MB/saat) | ölçülmedi |
| Turn tamamlandı/hata · checkpoint hatası | ölçülmedi |

### 7.6 Karşılaştırma protokolü (`hermes-bench-compare/v1`)

Rust tarafı protokol JSON'ları her koşumla üretilir (`--compare-json`);
`hermes bench --compare RUST.json PYTHON.json` tablo üretir. Python
(base-hermes) tarafı ölçümü gelene kadar karşılaştırma tablosu
**doldurulmaz** — §5'teki iskelet disiplini aynen geçerlidir.
