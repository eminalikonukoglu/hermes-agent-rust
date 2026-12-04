# Güvenlik Politikası

> Bu politika [PLAN.md](PLAN.md) §14 (Security ve reliability: production
> kalitesi) ve §5 (tool execution güvenliği) ile hizalıdır.

## 1. Güvenlik açığı bildirimi

**Güvenlik açıklarını public issue olarak bildirmeyin.**

1. **Kanal:** GitHub üzerinde bu depo için *Security → Advisories →
   "Report a vulnerability"* (private advisory) kullanın; alternatif olarak
   depo sahibine doğrudan erişiminiz varsa gizli iletişim kurun.
2. **Kapsam:** `crates/` altındaki tüm crate'ler, kök manifest'ler, CI
   tanımları ve bu repodaki dokümantasyon.
3. **Kapsam dışı:** `base-hermes/` dizini (referans amaçlı salt-okunur
   dış proje klonu) — ilgili bulgular upstream projesine bildirilmelidir.
4. **Süreler:** 72 saat içinde ilk yanıt; yüksek etki açıklarında 90 gün
   içinde düzeltme/yumuşatma hedeflenir. Sorumlu açıklama (coordinated
   disclosure) esastır: düzeltme yayınlanana kadar ayrıntı gizli tutulur.

## 2. Güvenlik mimarisi — mevcut durum

- **Varsayılan güvenli politika:** agent her tool'u otomatik çalıştıramaz;
  riskli işlemler için onay mekanizması sözleşme düzeyinde tanımlıdır
  (PLAN §14, `hermes-tools` policy engine).
- **Tool hattı:** tool registry + şema doğrulama; policy engine (risk
  sınıfları, izin kapsamları); immutable audit izi (JSONL) ve secret
  redaction (`hermes-tools`, `hermes-provider-compatible`).
- **Filesystem tool:** yol allowlist'i ile sınırlı (`hermes-tool-filesystem`).
- **Terminal tool:** native/docker/ssh backend ayrımı, çıktı limitleri ve
  arka plan iş denetimi (`hermes-tool-terminal`).
- **Skill registry:** HARDLINE manifest doğrulaması (isim kuralı,
  `description` sınırı), byte-stable index, içerik-adresli sürüm deposu ve
  **fail-closed rollback** (`hermes-skills`).
- **Learning loop / onay kapısı:** agent ürettiği skill taslağı varsayılan
  olarak `RequireApproval` politikasında onaysız registry'ye **girmez**
  (`hermes-learning::ApprovalGate`); tüm kararlar denetim izine yazılır
  (`ApprovalEvent`). Bu, PLAN §14 "autonomous execution için varsayılan
  politika güvenli tutulur" maddesinin skill üretimindeki karşılığıdır.
- **Sağlayıcı hattı:** secret redaction'lı wire katmanı ve sıkı SSE
  ayrıştırıcısı (`hermes-provider-compatible`).

## 3. Güvenlik mimarisi — yol haritası (PLAN §14 tablosu)

| Sistem | Hedef faz | Not |
| --- | --- | --- |
| Authentication (API keys, OAuth) | Phase 3–4 | API server + gateway ile |
| Authorization (RBAC, tool scopes) | Phase 3 | policy engine üzerinde |
| Secrets (şifreli credential deposu) | Phase 4 | — |
| Isolation (per-agent sandbox) | Phase 3–4 | WASM + OS düzeyi izolasyon |
| Network (egress restrictions) | Phase 2–3 | `hermes-security` crate'i |
| Filesystem (path allowlists) | ✅ | filesystem tool'da |
| Execution (approval policies) | ✅ (iskelet) | learning onay kapısı + tool policy |
| Audit (immutable audit events) | ✅ (iskelet) | JSONL audit; ledger Phase 3 |
| Recovery (crash recovery) | Phase 3 | SQLite transactional yazımlar |
| Resilience (retry, circuit breaker) | Phase 2–3 | provider router ile |
| Resource (CPU/RAM/token kotaları) | Phase 3 | scheduler bütçe mekanizması |

## 4. Desteklenen sürümler

| Sürüm | Destek |
| --- | --- |
| 0.1.x | güvenlik düzeltmeleri alınır |
| < 0.1.0 | desteklenmez |
