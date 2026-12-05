# CHANGELOG

Format: [Keep a Changelog](https://keepachangelog.com/tr/1.1.0/) temelli;
projede SemVer kullanılır. Tüm kayıtlar PLAN.md fazlarına referanslıdır.

## [Unreleased]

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
