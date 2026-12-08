## Senaryo 7 — provider timeout + fallback zinciri

> Ortam: windows / x86_64 · profil: release · çekirdek: 28 · 2026-12-08T13:07:08Z
> Temel (sağlıklı tek hedef) p50: 0.000 ms · koşum/durum: 10 · bütçe (timeout): 250 ms

| Durum | Tespit p50 (ms) | Failover p50 (ms) | Deneme p50 | Kurtarma |
| --- | --- | --- | --- | --- |
| timeout (asılı birincil hedef; istemci bütçesi aşımı → Timeout sınıfı) | 259.532 | 253.194 | 2.0 | 10/10 |
| server_5xx (anlık 5xx yanıtı → Server sınıfı; bir sonraki hedefe geçiş) | 0.000 | 0.001 | 2.0 | 10/10 |
| network_refused (bağlantı reddi → Network sınıfı; bir sonraki hedefe geçiş) | 0.000 | 0.001 | 2.0 | 10/10 |
| half_stream (akış açıldı, olaylar aktı, bağlantı koptu (orta-akış failover yok)) | 0.001 | 0.001 | 1.0 | 0/10 |

> Not: `half_stream`'de orta-akış failover P0'da yapılmaz (docs/04 §4.3); hata akış öğesi olarak yüzeye akar — zincir denemesi 1 kalır.
