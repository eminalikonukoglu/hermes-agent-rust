## HERMES RUST ↔ base-hermes karşılaştırma tablosu

> Üretim: scripts/bench-compare.ps1 (protokol: hermes-bench-compare/v1) · 2026-12-09T14:31:24Z
> RUST:   windows / x86_64 · profil: release · 2026-12-09T12:46:23Z
> PYTHON: windows / x86_64 · profil: CPython 3.14.6, default · 2026-12-09T14:29:38Z
> Fark katı: latency metriklerinde python_p50/rust_p50, throughput metriklerinde rust/python; >1 = RUST avantajlı.

| Metrik | Birim | Yön | RUST p50 | RUST p95 | PYTHON p50 | PYTHON p95 | Fark katı |
| --- | --- | --- | --- | --- | --- | --- | --- |
| queue_tool_calls | ms/op | ↑ (yüksek iyi) | 0.01 | 0.022 | 20.983 | 23.687 | 1183.057 |
| memory_recall | ms/op | ↓ (düşük iyi) | 0.409 | 0.829 | 0.695 | 1.139 | 1.7 |
| dag_orchestration | ms/cycle | ↓ (düşük iyi) | 0.186 | 0.216 | ölçülmedi | ölçülmedi | ölçülmedi |
| tool_dispatch | ms/op | ↓ (düşük iyi) | 0.002 | 0.002 | 1.762 | 2.639 | 978.944 |
| queue_messages | ms/batch | ↑ (yüksek iyi) | 0.632 | 0.79 | 6.118 | 6.407 | 9.565 |

> Yayın disiplini (BENCHMARKS.md §1): tablodaki her hücre sürümlenmiş protokol JSON'uyla eşleşmelidir; elle yazılan sayı yayınlanmaz.

