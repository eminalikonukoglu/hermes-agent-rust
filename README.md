# hermes-agent-rust

Rust ile yazılan bir agent projesi. (Başlangıç iskeleti — geliştirme sürüyor.)

> **Ana plan:** [PLAN.md](PLAN.md) — HERMES RUST master planı (vizyon, mimari, yol haritası, benchmark protokolü). Uygulama bu plana göre yürütülür.

## Amaç

- Küçük, hızlı ve bağımsız bir agent çekirdeği (core loop, tool çağrıları, mesaj geçmişi).
- Yan araçlar (sidecar) ile basit, test edilebilir bileşenler.

## Features

Kodda bugün çalışan yetenekler (benchmark iddiası yok — ölçüm protokolü
[BENCHMARKS.md](BENCHMARKS.md)'de, sonuçlar henüz TBD):

- **Kanonik mesaj modeli** — sağlayıcı-bağımsız `Message`/`ContentBlock`/`ToolCall`
  tipleri ve `ModelProvider` + `Tool` temel trait'leri (`crates/hermes-core`).
- **OpenAI-uyumlu provider adaptörü** — genel endpoint adapter'ı: wire katmanı,
  elle çözülen SSE ayrıştırıcı, streaming normalize (chunk-boundary, keepalive),
  secret redaction (`crates/hermes-provider-compatible`,
  `crates/hermes-provider-openai`).
- **Agent loop iskeleti** — TurnPhase state machine, bütçe sayaçları,
  iptal/interrupt portları (`crates/hermes-agent`, `crates/hermes-state`).
- **Tool altyapısı** — registry, JSON şema doğrulama, policy engine, audit
  (`crates/hermes-tools`); dosya sistemi tool'ları (allowlist'li,
  `crates/hermes-tool-filesystem`) ve çoklu-backend terminal
  (`crates/hermes-tool-terminal`).
- **SQLite kalıcılık** — session/turn kayıtları (`crates/hermes-storage`).
- **Context engine** — bağlam bütçesi ve sıkıştırma iskeleti (`crates/hermes-context`).
- **Skills registry** — agentskills.io uyumlu SKILL.md ayrıştırma, HARDLINE
  manifest doğrulama, byte-stable index, içerik-adresli sürüm deposu ve
  fail-closed rollback (`crates/hermes-skills`).
- **Learning loop iskeleti** — outcome değerlendirme (kural tabanlı tekrar
  sinyalleri), skill taslağı üretimi, dry-run doğrulama, **onay kapılı**
  registry yazımı ve geri alınabilir yama (`crates/hermes-learning`).
- **Scheduler** — TaskDAG, admission control, bounded queue, cancel scope
  (`crates/hermes-scheduler`).
- **Gözlemlenebilirlik** — isimli sayaçlar, ring-buffer latency histogramları
  (p50/p95/p99), JSON snapshot ve tracing kurulumu (`crates/hermes-observability`).

## Architecture

Tek binary hedefli **modüler monolith**: her sistem ayrı crate, her crate
bağımsız test edilebilir; çekirdek hiçbir provider/browser/veritabanına
bağlı değildir (PLAN §2). Ayrıntılı tasarım: [ARCHITECTURE.md](ARCHITECTURE.md).

```text
hermes-core (kanonik tipler + temel trait'ler)
   ├── hermes-agent        (agent loop)          ├── hermes-state   (session modeli)
   ├── hermes-context      (bağlam bütçesi)      ├── hermes-storage (SQLite kalıcılık)
   ├── hermes-skills       (skill formatı + registry + sürüm deposu)
   │      └── hermes-learning (outcome → taslak → doğrulama → onay kapısı → yama)
   ├── hermes-tools        (registry/policy/audit)
   │      ├── hermes-tool-filesystem (allowlist)  └── hermes-tool-terminal (native/docker/ssh)
   └── hermes-provider-compatible → hermes-provider-openai
hermes-scheduler (TaskDAG, bounded queue)   hermes-observability (metrik/tracing/snapshot)
```

Bağımlılık yönü yukarıdan aşağıya okunur: `hermes-core` taban,
`hermes-learning` yalnız `hermes-skills`/`hermes-core` üzerinden konuşur,
`hermes-observability` bağımsızdır. Kısa yol haritası:
[ROADMAP.md](ROADMAP.md) · katkı akışı: [CONTRIBUTING.md](CONTRIBUTING.md) ·
güvenlik: [SECURITY.md](SECURITY.md) · sürüm notları: [CHANGELOG.md](CHANGELOG.md).

## Kurulum

```bash
git clone https://github.com/eminalikonukoglu/hermes-agent-rust.git
cd hermes-agent-rust
cargo build
```

## Çalıştırma

```bash
cargo run
```

## Test

```bash
cargo test
```

## Durum

> Son güncelleme: 2026-12-08 · Detaylı plan: [PLAN.md](PLAN.md) §15 (fazlar) ve §22 (ilk 7 gün)

- [x] Phase 0 — Teknik tasarım: 11/11 doküman merge'li (envanter, mimari, 10 modül tasarımı, ADR 0001–0007)
- [x] Phase 1 — `hermes-core` ortak tip/trait sözleşmeleri (merge'li)
- [x] CI — GitHub Actions: fmt/clippy/test, 3 OS
- [x] Phase 1 — Agent iskeleti, filesystem tools, context, skills, scheduler, native terminal *(merge'li)*
- [x] Phase 1 — Provider-compatible adapter ve SQLite storage *(merge'li — workspace entegrasyonu tamam, check/clippy/fmt temiz)*
- [x] Phase 2 — Learning loop iskeleti + observability metrik/tracing *(merge'li)*
- [x] Phase 1 — CLI (`run`/`serve`/`models`/`bench`) + ilk agent demo'su *(merge'li — CLI kancaları gerçek agent loop'a bağlı)*
- [x] İlk benchmark raporu *(BENCHMARKS.md gerçek ölçümlerle dolduruldu — `hermes bench`, 2026-12-08)*
- [x] Phase 2 — Memory engine, browser CDP, MCP client+server, provider routing/fallback *(merge'li)*
- [x] Phase 3 — Gateway platform adaptörleri (Telegram/Discord/Slack/Matrix/WhatsApp + webhook/REST/WS), WASM host (wasmtime), learning loop tamamı, cron scheduler, multi-agent kira gözcüsü + optimistic locking, `/v1/responses` + RBAC, ACP cancel, voice STT/TTS *(5 iş akışlı kampanya, merge'li)*
- [x] Phase 4 — Production optimizasyonu: release benchmark yenilemesi (1 saat longrun 6700 turn/0 hata, sızıntı yok), senaryo 6/7/10, base-hermes karşılaştırma protokolü, security audit (audit hash zinciri + secret redaction + kotalar), 10K kural stresi, storage fault injection + crash recovery, OTLP taşıyıcıları (protobuf pivotu), WASM async köprü + gerçek wasm32 plugin hattı, tools CAS + Discord Resume/Interactions + email adapter + idempotency *(5 iş akışlı kampanya, merge'li — `EKSIKLER-FAZ4.md`)*

## Lisans

MIT
