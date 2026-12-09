# CHANGELOG

Format: [Keep a Changelog](https://keepachangelog.com/tr/1.1.0/) temelli;
projede SemVer kullanılır. Tüm kayıtlar PLAN.md fazlarına referanslıdır.

## [1.0.0] - 2026-12-09

### Added — Phase 5 kampanyası (2026-12-09, 5 paralel iş akışı)

- **Release altyapısı + Docker** (`scripts/`, `packaging/`, kök): uçtan uca
  `release.ps1` boru hattı (clean → build → test → smoke → package → checksum →
  özet; her adım dosya-loglu, hatada dur), `packaging/windows/package.ps1`
  (zip + `.sha256` yan dosya), multi-stage `Dockerfile` (rust:1-bookworm
  builder → debian-slim runtime) + `.dockerignore` + `docker-compose.yml`
  (gerçek daemon ile `docker build --check` + `compose config` doğrulandı),
  **release smoke suit'i** (5 e2e offline test; release ikilisi
  `--version`/`run`(mock)/`models`/`bench --brief`/`serve` loopback; ikili
  yoksa SKIP deseni) (`crates/hermes-runtime/tests/release_smoke.rs`),
  Docker reçetesi (`docs/18-docker.md`), 3-OS release CI taslağı
  (`docs/release-ci-taslak.md`; `.github/workflows/release.yml` olarak
  yerleştirildi).
- **Plugin SDK + örnekler** (`hermes-plugins`, `examples/`): `hermes-plugins::sdk`
  (ABI v0 tel zarf üreticileri, `ManifestBuilder`, şablon üreteci) +
  `hermes-plugins::cli` lib-tarafı dispatch (`list/install/info/remove/new`;
  `new` offline template üreteci), **3 örnek plugin** — `echo` (minimal),
  `greeter` (ambient-yetkisiz log kanalı), `text-utils` (argüman doğrulama +
  hata sözleşmesi; artifact'ler ≤14 KiB commitli), compat testleri örnek
  ikililerini gerçek host'ta tool çağrısıyla doğrular,
  SDK walkthrough (`docs/17-plugin-sdk.md`).
- **Public beta CLI kalitesi** (`hermes-runtime`): CLI lib'e taşındı
  (`hermes_runtime::cli`; bin ince shim), **`hermes doctor`** (tamamen offline
  ortam tanılama: config şeması, `api_key_env` ADLı env denetimi — değer
  asla basılmaz, checkpoint dizini yazılabilirlik probu; raporun en kötü
  kalemine göre exit), `--version` zenginleştirme (profil + opsiyonel build
  bilgisi), **exit kod sözleşmesi 0/2/3/4/5** (sınıflandırıcı +
  `friendly_report` + her kod için test), ilk-açılış yönlendirme, `hermes
  plugin …` alt komutları `hermes-plugins::cli`'ye bağlı (feature
  `plugin-cli`, varsayılan açık), tutarlı help cilası.
- **Tutorial + kullanıcı belgeleri** (`docs/`): `quickstart.md` (gerçek CLI
  çıktısıyla doğrulanmış), `tutorial-agent-loop.md` (faz makinesi, bütçe
  ledger'ı, steer, iptal semantiği + senaryo 10 ölçüleri), `tutorial-tools.md`
  (executor hattı, risk/onay politikası, audit, CAS örnek akışı),
  `tutorial-multiagent.md` (TaskDAG, kira gözcüsü, optimistic locking),
  `tutorial-plugins.md` (SDK walkthrough), `configuration.md` (tam
  `hermes.toml` referansı; `api_key_env` ADİ-alır sözleşmesi),
  `troubleshooting.md` + `faq.md`.
- **Lansman kiti** (kök + `docs/community/`): `RELEASE-NOTES-v1.0.md`
  (faz özetleri kullanıcı diliyle; sayılar yalnız BENCHMARKS'ten),
  `CONTRIBUTING.md` (dev-env kurulumu, `*>` dosya-log disiplini, commit
  formatı), `SECURITY.md` (sorumlu ifşa + güvenlik modeli: deny-by-default,
  allowlist'ler, SHA-256 audit zinciri), bağımsız `hermes.toml.example`
  (alanlar `RuntimeConfig` ile doğrulandı), community şablonları
  (`.github/ISSUE_TEMPLATE/` + `.github/PULL_REQUEST_TEMPLATE.md`'e
  yerleştirildi; güvenlik bildirimi bilinçli olarak private advisory),
  launch checklist (`docs/launch-checklist.md`).
- **Benchmark karşılaştırma hattı cilası** (`scripts/bench-compare.ps1`):
  üç latent hata onarıldı (UTF-8 BOM → PS 5.1 ANSI sayıp Türkçe dizgelerde
  çöküyordu; tek-tırnak kaçışı parse hatasıydı; `Write-Error` EAP-Stop
  altında belgelenen çıkış kodlarını engelliyordu) + PS 5.1 `[decimal]`
  JSON parite paritesi + 10/10 kenar durum testi; `BENCHMARKS.md` final bakışı
  (§7.7 bilinen sınırlar + §8 base-hermes protokol iskeleti).
- **Sürüm:** workspace `0.1.0` → **`1.0.0`** (tek-nokta lockstep; semver
  sözleşmesi `docs/release-ci-taslak.md` §3'te).
- **CI:** nightly benchmark workflow'u (`bench-nightly.yml`; criterion
  artifact'li), 3-OS release-LTO wasm link kanıtı (`release-link-proof.yml`),
  release workflow'u (`release.yml`; v* tag + manuel kuru koşum).

### Notlar

- Bu sürümün baz çizgisi Phase 4 birleşimidir (1586 test); Phase 5 ile
  workspace **1673 test / 0 hata**; clippy `-D warnings` + fmt temiz;
  `wasm`/`otlp`/`email`/`plugin-cli` feature spot-check'leri yeşil.
- Benchmark sayıları yerel Windows-GNU koşumlarındandır (makine bağlamı
  BENCHMARKS.md §7'de); base-hermes (Python) karşılaştırma koşumu manuel
  protokol adımlarıyla yapılacaktır (§8 iskeleti hazır).

## [Unreleased]

### Added — Phase 4 kampanyası (2026-12-08, 5 paralel iş akışı)

- **Benchmark yenilemesi + karşılaştırma hattı** (`hermes-runtime`): release-profil
  koşumları (klasik beşli + criterion; `queue_messages` ~1.5M mesaj/sn,
  `echo_call` 1.98 µs), **senaryo 6** — 1 saat kesintisiz longrun (6700 turn /
  0 hata / sızıntı sinyali yok), **senaryo 7** — provider timeout + fallback
  zinciri (10/10 kurtarma; half-stream sözleşmesi), **senaryo 10** — iptal +
  recovery profili (iptal p50 0.085 ms); `hermes-bench-compare/v1` JSON
  protokolü + `hermes bench --compare` + `scripts/bench-compare.ps1`;
  profiling reçetesi (`docs/16`). `BENCHMARKS.md` release verileriyle doldu.
- **Security audit + stress** (`hermes-security`, `hermes-storage`): tamper-
  evident **SHA-256 audit hash zinciri** (`SealedAuditLog`, fail-closed append),
  **secret redaction** kara-listesi (3 sızıntı boşluğu kapatıldı), resource
  kotaları (`QuotaKind::Tokens`), **10K kural policy stresi** (RSS stabil),
  storage **fault injection** (disk-dolu, zehirlenmiş kilit, trigger-abort) +
  **crash recovery** (abort semantiği, integrity_check) + 1000-session p50/p95/p99
  profili (116 test).
- **OTLP telemetri** (`hermes-observability`, feature `otlp`): iz + metrik
  taşıyıcıları **doğrudan protobuf** pivotu (`opentelemetry-proto` + prost +
  tek HTTP POST — `SpanExporter` codegen-ölümü aşildi), metric → Sum/Summary
  (p50/p95/p99), FNV-1a head-sampling, batch exporter (DropNew/Block, flush/
  shutdown), OTel-parite env sözleşmesi (84 test).
- **WASM derinleştirme** (`hermes-plugins`): **async host köprüsü**
  (`block_in_place` + oneshot, deadlock-güvenli), gerçek **Rust→wasm32 örnek
  plugin hattı** (no_std, 7.8 KB artifact + build betiği), 11 hücreli compat
  matrisi, `WasmLimits` birim yanlışı düzeltmesi, `Installer` kurulum
  sözleşmesi, **fuel muhasebe kanalı** (`PluginMetricEvent` Fuel/Call) (138 test).
- **Çapraz entegrasyon** (`hermes-tools`, `hermes-gateway`): paylaşılan dosya
  yazmalarında **CAS** (`ClaimRegistry` kirası + `VersionLedger` + deadline'lı
  otomatik yenileme, `ConflictDetected` → model-dostu hata), Discord **Resume**
  (enjekte-edilebilir `WsConnector`, saturating backoff, ACK gözcüsü) +
  **Interactions Ed25519** doğrulama (RFC 8032 golden'ları), **email adapter**
  (SMTP giden + IMAP poll, `email` feature, loopback sahte sunucular),
  **idempotency** (gelen dedupe ledger + giden makbuz önbelleği), REST reliable
  kararı doc-only gerekçesi (249 test).

### Added — Phase 3 kampanyası (2026-12-07/08, 5 paralel iş akışı)

- **Gateway platform adaptörleri** (`hermes-gateway`): `PlatformAdapter` trait +
  `ChannelHub` (identity→policy→router), **Telegram** (webhook + long-poll),
  **Discord** (Gateway WS: Hello→Identify→heartbeat→MESSAGE_CREATE),
  **Slack** (`v0:{ts}:{body}` HMAC + replay penceresi), **Matrix** (`/sync`
  long-poll + echo filtresi), **WhatsApp Cloud API** (fail-closed doğrulama,
  X-Hub-Signature-256), webhook/REST/WS kanalları; tüm göndericiler
  `ReliableOutboundSender` + platform bucket'ları; 7 normalizasyon golden'ı
  (152 test).
- **Learning loop tamamı** (`hermes-learning`): review fork sözleşmesi +
  deterministik `HeuristicReviewer`, curator (geçiş matrisi, dry-run,
  30g/90g eşikleri), skill lifecycle (**fail-closed rollback** + JSONL
  denetim izi, ApprovalMode default Queue) (62 test).
- **Scheduler cron** (`hermes-scheduler`): vixie-cron parser (5 alan,
  `@daily/@hourly/@weekly`, dom/dow OR, DST paritesi), at-most-once iş
  deposu + tetik→TaskDAG köprüsü, `TriggerRegistry` (81 test).
- **Multi-agent ileri** (`hermes-multiagent`): `LeaseGuardian` heartbeat
  gözcüsü (3 eksik ≈45 sn), optimistic locking (`VersionLedger` CAS +
  `ConflictDetected`), global kapı + per-agent bütçe izolasyonu (56 test).
- **API derinleştirme** (`hermes-api`): `/v1/responses` (SSE,
  `sequence_number`, `[DONE]` yok), `tool_choice` + `usage` muhasebesi,
  RBAC scope modeli (`ApiKey` constant-time eşleşme) + key başına rate
  limit (401→403→429 + `Retry-After`) (80 test).
- **ACP** (`hermes-acp`): `session/cancel` bildirimi + aktif turn iptal
  token'ı (39 test).
- **WASM plugin host** (`hermes-plugins`, `wasm` feature): gerçek
  **wasmtime 51** motoru (Windows-GNU'da ampirik derlendi), fuel +
  duvar-saat zaman aşımı + bellek limanı, **Tool ABI v0**, deny-by-default
  izin eşlemesi (`hermes:net`/`hermes:fs` ↔ manifest), 10 WAT fixture +
  20 gerçek-host compat testi; feature kapalıyken stub davranışı korunur
  (58+40 test).
- **Voice backend'leri** (`hermes-voice`): Whisper-uyumlu HTTP STT
  (`/v1/audio/transcriptions`), HTTP TTS (`/v1/audio/speech` → wav/pcm),
  çıktı doğrulama (fail-closed) + chunked streaming pipeline
  (`CancellationToken` her bekleme noktasında) (47 test).
- **Benchmark hattı** (`hermes-runtime`): `bench.rs` senaryo operasyonları
  tek kaynak + 4 criterion bench + `hermes bench` CLI (`--json/--markdown/
  --brief`); nearest-rank p50/p95/p99. `BENCHMARKS.md` gerçek ölçümlerle
  dolduruldu (PLAN §13 senaryo 1–5 ilk küme; debug profili, Phase 4'te
  release yenilemesi planlı).

### Fixed

- `hermes serve` stub'ı gerçek API sunucusuna bağlandı: `hermes-api` Axum
  router'ı artık `hermes` ikilisinden çalışır (varsayılan `127.0.0.1:4096`,
  `--bind` ile değiştirilir). Upstream env'leri yoksa offline mock backend
  (`hermes-mock` kataloğu) kullanılır; `HERMES_PROVIDER_BASE_URL` /
  `HERMES_PROVIDER_API_KEY` / `OPENAI_API_KEY` set ise OpenAI-uyumlu
  upstream'e proxy yapılır. Auth `HERMES_API_TOKEN` ile Bearer zorunlu moda
  geçer (PLAN §2 "API Server" tamamlanması).

## [0.1.0] - 2026-12-04

İlk sürüm işaretlemesi: Phase 0–2 iskeletlerinin birleşik durumu
(workspace, 34 crate; ayrıntı [ROADMAP.md](ROADMAP.md) ve [PLAN.md](PLAN.md) §15).

### Added

- **Phase 0 — mimari ve tasarım:**
  - 34 crate'lik Cargo workspace iskeleti (PLAN §2 ağacı birebir) ve
    `rust-toolchain.toml` + `rustfmt.toml` (ADR-0002).
  - Feature envanteri: `docs/01-feature-parity.md` (koddan doğrulanmış sayımlar).
  - Modül tasarım dokümanları: `docs/03`–`docs/10` (agent, provider, tool,
    memory, context, skills+learning, multi-agent, adapters).
  - Mimari karar kayıtları: `docs/adr/0001`–`0007`.
  - CI: fmt/clippy/test üç işletim sisteminde (GitHub Actions).
- **Phase 1 — native core:**
  - `hermes-core`: sağlayıcı-bağımsız kanonik tipler (`Message`,
    `ContentBlock`, `ToolCall`, `Usage`) ve temel trait'ler (`ModelProvider`,
    `Tool`); `unsafe` yasak, `missing_docs` zorlu.
  - `hermes-agent`: agent loop iskeleti — TurnPhase state machine, bütçe
    sayaçları, iptal/interrupt portları.
  - `hermes-provider-compatible`: OpenAI-uyumlu genel endpoint adaptörü —
    wire katmanı, elle çözülen SSE parser (`StreamNormalizer`, chunk-boundary,
    keepalive, degraded-gateway tespiti), secret redaction, wiremock
    entegrasyon testleri; `hermes-provider-openai` ince sarmalayıcı.
  - `hermes-tools`: tool registry + şema doğrulama + policy engine +
    audit (JSONL, redaction).
  - `hermes-tool-filesystem`: read/write/edit/list/search + path allowlist
    + e2e test.
  - `hermes-tool-terminal`: native/docker/ssh process backend'leri, arka plan
    işler, çıktı akışı.
  - `hermes-storage`: SQLite kalıcılık (session snapshot / turn kayıtları).
  - `hermes-context`: bağlam bütçesi ve sıkıştırma iskeleti.
  - `hermes-skills`: agentskills.io uyumlu SKILL.md parse (Extended +
    base-hermes normalizasyonu), HARDLINE manifest doğrulama (isim kuralı,
    description ≤ 60), byte-stable registry index, içerik-adresli sürüm
    deposu (blob + sürüm kayıtları + fail-closed rollback).
  - `hermes-scheduler`: TaskDAG, admission control, bounded queue, claim
    registry, cancel scope.
- **Phase 2 — runtime genişlemesi (bu dal):**
  - `hermes-learning`: learning loop iskeleti — `OutcomeRecord` +
    kural tabanlı `OutcomeEvaluator` (aynı görev tipi ≥2 başarı tekrar
    sinyali; başarısızlık/düzeltme engelleri), `SkillDraftGenerator`
    (hermes-skills manifest şemasıyla birebir frontmatter, SKILL.md
    round-trip), `ValidationStage` dry-run (Pass/Fail), `ApprovalGate`
    (varsayılan `RequireApproval`: onaysız taslak registry'ye girmez;
    onay → sürüm deposu yazımı), `ImprovementLoop` (patch önerisi +
    registry versiyonlaması üzerinden geri alınabilir yama).
  - `hermes-observability`: dep'siz isimli metrikler — `Counter`
    (`AtomicU64`), ring-buffer `Histogram` (nearest-rank p50/p95/p99),
    `OnceLock` global `Registry`, `serde_json` `snapshot()`,
    `tracing-subscriber` kurulumu (fmt + env-filter, crate-local),
    OTLP Phase 4 stub (feature tanımı yok).
  - Repo dokümantasyonu: `ROADMAP.md`, `BENCHMARKS.md`, `CHANGELOG.md`,
    `CONTRIBUTING.md`, `SECURITY.md`; README'ye Features/Architecture bölümleri.

### Notlar

- Performans iddiası bu sürümde yoktur; ölçüm protokolü için
  [BENCHMARKS.md](BENCHMARKS.md)'e bakın (sonuçlar TBD).
- `base-hermes/` dizini salt-okunur referans klonudur ve sürüme dahil edilmez.
