## hermes bench raporu

> Ortam: windows / x86_64 · profil: debug · çekirdek: 28 · 2026-12-08T00:19:20Z
> Yöntem: nearest-rank p50/p95/p99; ortalamalar yalnız referans (PLAN §13/§21.5)

| Senaryo | Operasyon | Örnek | p50 | p95 | p99 | Throughput |
| --- | --- | --- | --- | --- | --- | --- |
| tool_dispatch (senaryo 1) | 1 agent, tek tool çağrısı gecikmesi (mock echo, tam executor hattı) | 100 | 0.010 | 0.010 | 0.058 | — |
| queue_tool_calls (senaryo 2) | paylaşımlı tool kuyruğu: paralel agent'lar tek executor hattında | 1000 | 0.018 | 0.029 | 0.083 | 305213 op/s |
| queue_messages (senaryo 5) | küçük JSON mesaj pompası (serde + bounded mpsc, tüketici hattında ayrıştırma) | 10 | 2.711 | 3.876 | 3.876 | 346655 op/s |
| memory_recall (senaryo 8 tohumu) | hibrit retrieval (FTS5 keyword + recency + importance), bellek-içi SQLite | 200 | 1.014 | 2.381 | 3.188 | — |
| dag_orchestration (senaryo 3 tohumu) | TaskDAG kur+dalga+paralel yürütme (100 bağımsız + 10 zincir düğüm, tokio::spawn) | 50 | 0.513 | 0.745 | 0.903 | — |

> Birim: milisaniye/operasyon (dispatch/recall) ya da milisaniye/batch (queue; throughput op/s).
