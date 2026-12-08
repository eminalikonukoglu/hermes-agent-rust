## hermes bench raporu

> Ortam: windows / x86_64 · profil: release · çekirdek: 28 · 2026-12-08T13:06:51Z
> Yöntem: nearest-rank p50/p95/p99; ortalamalar yalnız referans (PLAN §13/§21.5)

| Senaryo | Operasyon | Örnek | p50 | p95 | p99 | Throughput |
| --- | --- | --- | --- | --- | --- | --- |
| tool_dispatch (senaryo 1) | 1 agent, tek tool çağrısı gecikmesi (mock echo, tam executor hattı) | 100 | 0.005 | 0.005 | 0.019 | — |
| queue_tool_calls (senaryo 2) | paylaşımlı tool kuyruğu: paralel agent'lar tek executor hattında | 1000 | 0.014 | 0.027 | 0.085 | 438039 op/s |
| queue_messages (senaryo 5) | küçük JSON mesaj pompası (serde + bounded mpsc, tüketici hattında ayrıştırma) | 10 | 0.661 | 0.716 | 0.716 | 1496939 op/s |
| memory_recall (senaryo 8 tohumu) | hibrit retrieval (FTS5 keyword + recency + importance), bellek-içi SQLite | 200 | 0.379 | 0.767 | 0.847 | — |
| dag_orchestration (senaryo 3 tohumu) | TaskDAG kur+dalga+paralel yürütme (100 bağımsız + 10 zincir düğüm, tokio::spawn) | 50 | 0.180 | 0.189 | 0.291 | — |

> Birim: milisaniye/operasyon (dispatch/recall) ya da milisaniye/batch (queue; throughput op/s).
