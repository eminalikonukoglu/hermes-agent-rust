## Senaryo 10 — cancellation ve recovery

> Ortam: windows / x86_64 · profil: release · çekirdek: 28 · 2026-12-09T12:46:48Z
> Probe: 5 · asılı: 5000 ms · iptal anı: 100 ms · kurtarma: checkpoint açık

| Metrik | Değer |
| --- | --- |
| İptal gecikmesi p50/p95/p99 (ms) | 0.056 / 0.124 / 0.124 |
| Probe 1 — TurnCancelled event | true |
| Probe 2 — TurnCancelled event | true |
| Probe 3 — TurnCancelled event | true |
| Probe 4 — TurnCancelled event | true |
| Probe 5 — TurnCancelled event | true |
| Checkpoint yeniden yükleme (ms) | 7.143 (başarılı) |
| Restart tamamlanma (ms) | 7.971 (tamamlandı) |
