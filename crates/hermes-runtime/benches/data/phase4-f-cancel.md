## Senaryo 10 — cancellation ve recovery

> Ortam: windows / x86_64 · profil: release · çekirdek: 28 · 2026-12-08T13:07:35Z
> Probe: 5 · asılı: 5000 ms · iptal anı: 100 ms · kurtarma: checkpoint açık

| Metrik | Değer |
| --- | --- |
| İptal gecikmesi p50/p95/p99 (ms) | 0.085 / 0.243 / 0.243 |
| Probe 1 — TurnCancelled event | true |
| Probe 2 — TurnCancelled event | true |
| Probe 3 — TurnCancelled event | true |
| Probe 4 — TurnCancelled event | true |
| Probe 5 — TurnCancelled event | true |
| Checkpoint yeniden yükleme (ms) | 7.267 (başarılı) |
| Restart tamamlanma (ms) | 6.194 (tamamlandı) |
