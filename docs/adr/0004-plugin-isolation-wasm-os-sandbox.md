# ADR 0004 — Plugin izolasyonu: WASM + OS sandbox (çift katman)

**Durum:** Kabul edildi · **Tarih:** 2026-12-04 · **Kaynak:** PLAN §18 ("Plugin isolation: WASM + OS sandbox"), §5, §12, §14 · **Ajan:** #2 (mimari)

## Bağlam

Ekosistem büyümesi plugin geliştiricisinin Rust bilmesini zorunlu kılmamalı (PLAN §12): native Rust, WASM ve remote HTTP/MCP plugin tipleri aynı runtime'da yaşamalı. Aynı zamanda PLAN §5 açıkça uyarır: **"WASM plugin sandbox'ı tek başına tam güven sınırı kabul edilmez"** — terminal/browser gibi tool'lar gerçek dünyada etkili işler yapar. base-hermes'in katalog politikası da (insan-onaylı girişler, kesin SHA pinleri, self-updater yasağı) dağıtım güveninin *süreç* meselesi olduğunu gösterir.

## Karar

**İzolasyon iki katmandır ve ikisi de varsayılan açık:**

1. **Yetki modeli (deny-by-default):** Plugin manifest'i izinleri deklare eder (`network`, `filesystem`, tool etkin listesi); `hermes-security` manifest'i politika motoruna çevirir, onay callback'leri riskli eylemleri kapılar, audit olayları imzalanır.
2. **Yürütme izolasyonu:**
   - **WASM plugin'ler** WASM çalışma zamanında (host fonksiyonları üzerinden yetkili API yüzeyiyle) koşar; bellek/CPU/time kotaları manifest'ten alınır.
   - **Exec-yetenekli işler** (terminal/code tool'ları, native plugin subprocess'ları) **OS seviyesinde** izole edilir: konteyner/backend seçimi (`native`/`docker`/`ssh`/remote sandbox — PLAN §10), filesystem allowlist, network egress politikası, süreç temizliği ve kaynak limitleri.
   - **Remote HTTP/MCP plugin'ler** ağ sınırında değerlendirilir: egress policy + kimlik doğrulama + çıkış redaksiyonu.

Native Rust plugin'leri güvenilir kod sayılır (derleme zamanında, gözden geçirilmiş ağaçta); base-hermes kuralı korunur: core hiçbir somut plugin'i import etmez, plugin'ler yalnız yayınlanmış sözleşmeyi kullanır.

## Sonuçlar

- **Pozitif:** Çok dilli plugin ekosistemi (Rust gereksinimi yok); tek kötü plugin'in patlama yarıçapı sınırlı; "WASM yeterli" yanılgısı baştan elenir; OS katmanı terminal/browser tool'larını da korur.
- **Pozitif:** İzin modeli tek yerde (`hermes-security`); tool/agent/plugin hepsi aynı politika motorunu kullanır — PLAN §14'ün "ilk günden" şartı.
- **Negatif:** WASM↔host geçiş maliyeti ve ABI (WIT/component model) sürüm yönetimi yükü; WASM çalışma zamanı seçimi (wasmtime vs wasmi) ayrı teknik çalışmadır (`hermes-plugins` tasarım dokümanı).
- **Negatif:** OS sandbox platformlar arası farklıdır (Linux container/namespace, macOS sandbox-exec, Windows job object) — ortak interface + platform gerçekleri tek kapıdan (base-hermes `hermes_platform` dersi) yönetilir; zayıf platformda yetki katmanı (1) tek savunma kalmaz, bu durumda dağıtım için konteyner zorunlu tutulur.
- **Açık:** Plugin SDK surface'i (manifest şeması, host fonksiyon listesi) `hermes-plugins` tasarım dokümanının işidir.
