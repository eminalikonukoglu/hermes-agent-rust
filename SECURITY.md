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

## 2. Güvenlik modeli — mevcut durum (v1.0)

**Modelin özeti: deny-by-default.** Agent hiçbir tool'u, ağı veya dosya
yolunu varsayılan olarak kullanamaz; her yetenek ya açıkça izinli listeye
girer ya da onay kapısına düşer. Redaksiyon ve denetim izi bu kararların
yanına kanıt bırakır.

- **Tool hattı:** tool registry + şema doğrulama; policy engine (risk
  sınıfları, izin kapsamları, onay modları: `auto`/`deny`); immutable
  audit izi (JSONL) ve secret redaction (`hermes-tools`,
  `hermes-provider-compatible`).
- **Audit hash zinciri (Phase 4 G):** her denetim satırı
  `SealedAuditLog` zarfıyla sarılır (`seq, prev_hash, hash` — SHA-256);
  `verify_audit_chain` seq sürekliliği + özet yeniden üretimi + zincir
  bağını denetler. Zincir bozuksa **yeni yazım ret edilir** (fail-closed).
  Belgelenmiş sınır: baştan/sondan kırpma ile tüm-dosya yeniden yazım ancak
  dış ankrajla (periyodik `last_seq/last_hash` arşivi) saptanabilir —
  docs/phase4-g notları §2.1.
- **Secret redaction (Phase 4 G):** kara-liste kural seti; JSON tırnaklı
  anahtarlar, büyük/küçük harf duyarsız ön ekler, GitHub/Slack/Google token
  aileleri ve webhook sızıntı sınıfı kapatıldı; agresif maskeleme bilinçli
  trade-off'tur (fail-safe yönü).
- **Kaynak kotaları (Phase 4 G):** `ResourceQuotas` — CPU, çağrı, çıktı,
  **token** kotaları; ret birikimi değiştirmez, `u64::MAX` talebi saturating
  aritmetikle ret verir (panic yok).
- **Filesystem tool:** yol allowlist'i ile sınırlı (`hermes-tool-filesystem`).
- **Terminal tool:** native/docker/ssh backend ayrımı, çıktı limitleri,
  arka plan iş denetimi (`hermes-tool-terminal`).
- **Web tool:** egress varsayılan **kapalı**; açılırsa deny/allow listeleri
  policy engine üzerinden geçer (`hermes-tool-web`, `hermes-security`).
- **WASM plugin izolasyonu:** Tool ABI v0, deny-by-default izin eşlemesi
  (`hermes:net`/`hermes:fs` ↔ manifest), yakıt (fuel) + duvar-saat zaman
  aşımı + bellek limanı (`hermes-plugins`, `wasm` feature).
- **Skill registry:** HARDLINE manifest doğrulaması, byte-stable index,
  içerik-adresli sürüm deposu ve **fail-closed rollback** (`hermes-skills`).
- **Learning loop / onay kapısı:** agent ürettiği skill taslağı varsayılan
  olarak `RequireApproval` politikasında onaysız registry'ye **girmez**
  (`hermes-learning::ApprovalGate`); tüm kararlar denetim izine yazılır
  (`ApprovalEvent`).
- **Paylaşılan yazmalar (Phase 4 J):** CAS — `ClaimRegistry` kirası +
  `VersionLedger`; çakışma model-dostu `ConflictDetected` hatasıyla reddedilir.
- **API/gateway:** API anahtarı constant-time eşleşme + anahtar başına hız
  limiti (401→403→429), RBAC scope modeli; platform adaptörlerinde imza
  doğrulama (Slack HMAC + replay penceresi, WhatsApp X-Hub-Signature-256,
  Discord Ed25519 Interactions) ve gelen idempotency dedupe.
- **Sağlayıcı hattı:** secret redaction'lı wire katmanı, sıkı SSE
  ayrıştırıcısı, provider fallback zinciri (yarım-akışta failover
  **yapılmaz** — hata yüzeye akar).
- **Depolama dayanıklılığı (Phase 4 G):** WAL + `synchronous=NORMAL`;
  hata enjeksiyonu (disk dolu, zehirlenmiş kilit, trigger-abort) ve
  crash-recovery testleri gerçek SQLite üzerinde kanıtlanır.

## 3. Güvenlik mimarisi — durum tablosu (PLAN §14 tablosunun v1.0 karşılığı)

| Sistem | Durum | Not |
| --- | --- | --- |
| Authentication (API keys) | ✅ | API anahtarı constant-time eşleşme; `HERMES_API_TOKEN` Bearer zorunlu mod |
| Authorization (RBAC, tool scopes) | ✅ (çekirdek) | scope modeli + policy engine; fine-grained RBAC ileri iş |
| Secrets | 🟡 | redaction + env-adı sözleşmesi (`api_key_env`); şifreli credential deposu ileri iş |
| Isolation (sandbox) | 🟡 | WASM yakıt/zaman-aşımı/bellek limanı + izin eşlemesi; OS düzeyi sandbox ileri iş |
| Network (egress restrictions) | ✅ (default-deny) | egress varsayılan kapalı; deny/allow listeleri policy engine'de |
| Filesystem (path allowlists) | ✅ | filesystem tool'da |
| Execution (approval policies) | ✅ | learning onay kapısı + tool policy (`auto`/`deny`) |
| Audit (immutable, tamper-evident) | ✅ | `SealedAuditLog` SHA-256 zinciri + fail-closed append (dış ankraj önerilir) |
| Recovery (crash recovery) | ✅ (testli) | WAL + fault-injection + crash-recovery matrisi (Phase 4 G) |
| Resilience (retry, fallback) | 🟡 | provider fallback zinciri; rate-limit/circuit breaker provider tarafında ileri iş |
| Resource (CPU/RAM/token kotaları) | ✅ | `ResourceQuotas` üçlüsü + `QuotaKind::Tokens` (Phase 4 G) |

🟡 = kısmi teslim; kalan kapsam ilgili satır notundadır.

## 4. Desteklenen sürümler

| Sürüm | Destek |
| --- | --- |
| 1.0.x | güvenlik düzeltmeleri alınır (lansmandan itibaren) |
| 0.1.x | güvenlik düzeltmeleri alınır (v1.0'a kadar) |
| < 0.1.0 | desteklenmez |

Kullanıcılar her zaman son küçük sürümün (latest patch) son yamasını
kullanmalıdır; güvenlik düzeltmeleri SemVer gereği yalnız en son
minor sürüm hattına yayınlanır.

## 5. Güvenlik odaklı yapılandırma önerileri

- Tool'ları yalnız gerektiği kadar açın: `tools_enabled` varsayılan
  **kapalıdır**; `tools = "filesystem"` gibi dar set seçin.
- Yüksek riskli ortamlarda `approval_mode = "deny"` güvenli modu kullanın
  (`HERMES_APPROVAL_MODE` env'i ile de geçersiz kılınabilir).
- `api_key_env`'e anahtarın **adını** yazın (örn. `OPENAI_API_KEY`);
  değeri asla config dosyasına koymayın.
- `checkpoint_dir` ve `workspace_root`'u izin kökünüzle sınırlı tutun;
  denetim izini (`SealedAuditLog`) düzenli olarak arşivleyin ve
  `last_seq/last_hash` ankrajını dışarıda saklayın.
