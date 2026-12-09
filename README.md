# hermes-agent-rust

**A native runtime for autonomous AI agents.** High-performance. Modular.
Extensible. Built in Rust. *(v1.0 — 1673 test / 0 hata; testler offline koşar.)*

> **Ana plan:** [PLAN.md](PLAN.md) — HERMES RUST master planı (vizyon, mimari, yol haritası, benchmark protokolü). Uygulama bu plana göre yürütülür.

## Amaç

- Küçük, hızlı ve bağımsız bir agent çekirdeği (core loop, tool çağrıları, mesaj geçmişi).
- Yan araçlar (sidecar) ile basit, test edilebilir bileşenler.

## Features

Kodda bugün çalışan yetenekler (ölçüm protokolü ve sayılar:
[BENCHMARKS.md](BENCHMARKS.md) §7'de):

- **Kanonik mesaj modeli** — sağlayıcı-bağımsız `Message`/`ContentBlock`/`ToolCall`
  tipleri ve `ModelProvider` + `Tool` temel trait'leri (`crates/hermes-core`).
- **Provider adaptörleri + yönlendirme** — OpenAI-uyumlu, Anthropic, Google ve
  OpenRouter adaptörleri; SSE streaming, fallback zinciri, idempotency dedupe
  (`crates/hermes-provider-*`).
- **Agent loop + multi-agent** — TurnPhase state machine, bütçe ledger'ı,
  checkpoint/restore, iptal semantiği; TaskDAG orkestrasyonu, kira gözcüsü +
  optimistic locking (`crates/hermes-agent`, `hermes-state`, `hermes-scheduler`).
- **Tool altyapısı** — registry, JSON şema doğrulama, risk/onay politikası,
  tamper-evident SHA-256 audit zinciri; dosya sistemi (allowlist), terminal,
  web (deny-by-default), CDP browser, MCP client+server; paylaşımlı yazmalarda
  CAS (`crates/hermes-tools`, `hermes-tool-*`).
- **SQLite kalıcılık + dayanıklılık** — session/turn kayıtları, fault injection +
  crash recovery testleri, 1000-session profili (`crates/hermes-storage`).
- **Learning loop** — outcome değerlendirme, skill taslağı üretimi, review fork +
  curator + lifecycle, onay kapılı registry yazımı ve geri alınabilir yama
  (`crates/hermes-learning`).
- **Gateway + mesaj platformları** — Telegram/Discord (Resume + Ed25519
  Interactions)/Slack/Matrix/WhatsApp/email (SMTP+IMAP) adaptörleri + webhook/
  REST/WS; API server `/v1/responses` + RBAC; ACP; voice STT/TTS
  (`crates/hermes-gateway`, `hermes-api`, `hermes-voice`).
- **WASM plugin sistemi + SDK** — wasmtime host (fuel muhasebesi, izin modeli,
  async köprü), plugin SDK + `hermes plugin` CLI + örnek plugin'ler
  (`crates/hermes-plugins`, [docs/17-plugin-sdk.md](docs/17-plugin-sdk.md)).
- **Gözlemlenebilirlik** — p50/p95/p99 metrikler, JSON snapshot, tracing, OTLP
  taşıyıcılar (feature `otlp`) (`crates/hermes-observability`).
- **CLI UX** — `run`/`serve`/`models`/`bench`/`doctor`/`plugin`; exit kod
  sözleşmesi (0/2/3/4/5), offline ortam tanılama
  ([docs/quickstart.md](docs/quickstart.md)).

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
cargo build --release -p hermes-runtime
```

Beş dakikada ilk agent: **[docs/quickstart.md](docs/quickstart.md)** ·
Docker: [docs/18-docker.md](docs/18-docker.md) ·
Paketleme: `packaging/windows/` + `scripts/release.ps1`.

## Çalıştırma

```bash
cargo run -p hermes-runtime --bin hermes -- run "Merhaba"
cargo run -p hermes-runtime --bin hermes -- serve --bind 127.0.0.1:8080
```

Tam komut referansı ve `hermes.toml` alan tabloları:
[docs/configuration.md](docs/configuration.md). Ortam tanılama: `hermes doctor`.

## Test

```bash
cargo test
```

## Dokümantasyon

- **Başlangıç:** [docs/quickstart.md](docs/quickstart.md) · [docs/tutorial-agent-loop.md](docs/tutorial-agent-loop.md)
- **Yetenekler:** [docs/tutorial-tools.md](docs/tutorial-tools.md) · [docs/tutorial-multiagent.md](docs/tutorial-multiagent.md) · [docs/tutorial-plugins.md](docs/tutorial-plugins.md) · [docs/17-plugin-sdk.md](docs/17-plugin-sdk.md)
- **Yapılandırma:** [docs/configuration.md](docs/configuration.md) · [hermes.toml.example](hermes.toml.example)
- **Sorun giderme:** [docs/troubleshooting.md](docs/troubleshooting.md) · [docs/faq.md](docs/faq.md)
- **Katkı/Güvenlik/Lansman:** [CONTRIBUTING.md](CONTRIBUTING.md) · [SECURITY.md](SECURITY.md) · [RELEASE-NOTES-v1.0.md](RELEASE-NOTES-v1.0.md) · [docs/launch-checklist.md](docs/launch-checklist.md)

## Durum

> Son güncelleme: 2026-12-09 · Detaylı plan: [PLAN.md](PLAN.md) §15 (fazlar) ve §22 (ilk 7 gün)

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
- [x] Phase 5 — v1.0 lansmanı: release altyapısı (`scripts/release.ps1` + `packaging/windows/` + Docker üçlüsü + release smoke suit'i), plugin SDK + `hermes plugin` CLI + 3 örnek plugin (gerçek host'ta doğrulanır), `hermes doctor` + exit kod sözleşmesi + help cilası, quickstart + 4 tutorial + configuration/troubleshooting/FAQ, lansman kiti (RELEASE-NOTES, CONTRIBUTING, SECURITY, community şablonları, launch checklist), nightly bench + release-LTO link kanıtı CI'ları *(5 iş akışlı kampanya, merge'li — `EKSIKLER-FAZ5.md`; workspace 1.0.0, 1673 test)*

## Lisans

MIT
