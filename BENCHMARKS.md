# HERMES RUST — Benchmark Protokolü

> **Kaynak:** [PLAN.md](PLAN.md) §13 (performans optimizasyon laboratuvarı).
> **İlke:** "Python'dan X kat hızlı" tarzı benchmark'sız iddia **yoktur**.
> Yalnızca bu protokolle üretilmiş, tekrar üretilebilir sonuçlar yayınlanır
> (PLAN §21.5). Bu dosya sonuç **taşımaz**; sonuçlar Phase 4'te ölçülüp
> aşağıdaki TBD tablolarına doldurulur.

## 1. Ölçüm ilkeleri

1. **Eşit koşullar:** karşılaştırmalar her zaman aynı makine, aynı model,
   aynı prompt, aynı veri seti ve eşit concurrency ile yapılır (PLAN §13).
2. **Yüzdelikler zorunlu:** her latency metni p50/p95/p99 raporlar; yalnız
   ortalama yayınlanmaz. Referans yöntem: nearest-rank sıralama.
3. **Ham veri repo'da:** koşu parametreleri (donanım, sürüm, tarih, seed) ve
   ham ölçüm dosyaları `benchmarks/` altında sürümlenir (dizin Phase 4'te
   açılacaktır).
4. **Tekrar üretilebilirlik:** bir senaryo, rastgelelik serbest bırakılmadıkça
   aynı ortamda aynı dağılımı üretmelidir; rastgelelik varsa seed kaydedilir.
5. **Soğuma/karınca yumurtası kuralları:** her koşu öncesi sabit warm-up,
   koşular arasında sabit dinlenme; sürecin kendi telemetrisi
   (`hermes-observability`) süreci en az aykırı değer etkileyecek biçimde
   hafif tutulur.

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

Her senaryo için tanım dosyası (girdi kümesi, koşu komutu, ölçüm penceresi,
çıkış şeması) Phase 4'te `benchmarks/` dizinine yazılır ve CI'dan koşulabilir
olur; otomasyon hedefi PLAN §16'daki "Automated benchmarks" GitHub Actions
maddesidir.

## 4. Araç seti

- **Criterion** — mikro benchmark (dispatch/parse/marshalling).
- **iai-callgrind** — instruction-level deterministik karşılaştırma.
- **flamegraph / heaptrack** — CPU ve bellek profili.
- **tokio-console** — async görev gözetimi (backpressure, blocking).
- **OpenTelemetry / OTLP** — dağıtık iz sürme (`hermes-observability` Phase 4 stub: `otlp`).
- **In-process metrikler:** `hermes-observability::metrics` — isimli sayaçlar ve
  ring-buffer histogram fasadı; `snapshot()` JSON çıktısı dashboard kaynakları
  ve senaryo betikleri için p50/p95/p99 üretir.

## 5. Sonuç tablosu iskeleti (TBD)

Karşılaştırmalar HERMES RUST ↔ referans Hermes Python kurulumu arasında,
§1 koşulları altında yapılır. Değerler ölçülmeden **doldurulmaz**:

| Metrik | Yön | HERMES RUST | Referans | Fark |
| --- | --- | --- | --- | --- |
| Idle RAM | düşük iyi | TBD | TBD | TBD |
| Tool dispatch (p50) | düşük iyi | TBD | TBD | TBD |
| Tool dispatch (p95) | düşük iyi | TBD | TBD | TBD |
| Tool dispatch (p99) | düşük iyi | TBD | TBD | TBD |
| Throughput (tasks/sec) | yüksek iyi | TBD | TBD | TBD |
| Cold start (ms) | düşük iyi | TBD | TBD | TBD |
| Error rate (%) | düşük iyi | TBD | TBD | TBD |
| 1h stabilite (latency drift) | düşük iyi | TBD | TBD | TBD |

Kural: tablodaki hiçbir hücre, `benchmarks/` altındaki koşu çıktısıyla
eşleşmeden yayınlanmaz; rapor üreten betik, tabloyu ham veriden üretmek
zorundadır (elle yazılan sayı yayınlanmaz).

## 6. Optimizasyon sırası (ölçüm sonrası, PLAN §13)

1. Allocation profiling → 2. CPU profiling → 3. Async task scheduling →
4. Connection pooling → 5. Serialization → 6. Database query optimizasyonu →
7. Lock contention → 8. Cache effectiveness → 9. Memory layout →
10. Backpressure ve bounded queues.
