# HERMES RUST — Yol Haritası

> **Kaynak:** [PLAN.md](PLAN.md) §15 faz tablosundan türetilmiştir; işaretler
> koddan doğrulanan güncel durumu yansıtır. Planın tamamı değişmez kaynak;
> bu dosya yalnız görünümüdür.
> **Son güncelleme:** 2026-12-08 — Phase 3 tamamlandı; 5 iş akışlı kampanya merge'li (`EKSIKLER.md` panosu).

## Durum işaretleri

- ✅ tamamlandı (merge'li)
- 🔶 kısmen tamamlandı / devam ediyor
- ⬜ başlanmadı

## Faz tablosu

| Faz | Kapsam | Durum | Not |
| --- | --- | --- | --- |
| **Phase 0** — Architecture & Research | Feature envanteri (`docs/01`), crate mimarisi (`ARCHITECTURE.md` + 34 crate iskeleti), core trait sözleşmeleri (`hermes-core`), ADR 0001–0007 (`docs/adr/`), CI (fmt/clippy/test, 3 OS), rustfmt/rust-toolchain | ✅ | 11/11 tasarım dokümanı merge'li |
| **Phase 1** — Native Core (ilk çalışabilir sürüm) | Agent loop (`hermes-agent`: TurnPhase state machine, budget, iptal/interrupt), session modeli (`hermes-state`), provider abstraction + OpenAI-uyumlu adapter + SSE streaming (`hermes-provider-compatible`, `hermes-provider-openai`), tool registry + policy/audit (`hermes-tools`), filesystem tool (allowlist), native terminal tool, SQLite persistence (`hermes-storage`), context engine (`hermes-context`), skills registry (`hermes-skills`: manifest/registry/sürüm deposu), scheduler (`hermes-scheduler`: TaskDAG, bounded queue) | ✅ | CLI + ilk agent demo'su + ilk benchmark raporu tamamlandı (2026-12-08; `hermes bench`, BENCHMARKS.md) |
| **Phase 2** — Full Agent Runtime | Learning loop iskeleti + outcome evaluator + onay kapılı skill üretimi (`hermes-learning`), observability (metrik p50/p95/p99, tracing, snapshot) (`hermes-observability`) | ✅ | `phase2/*` kampanyasının 10 dalı merge'li (2026-12-05): memory engine ✅, browser (CDP) ✅, MCP ✅, provider routing/fallback ✅; tam workspace 1202 test |
| **Phase 3** — Advanced Agent Ecosystem | Multi-agent, scheduler ileri işler, learning loop tamamı (review fork, curator, CLI), WASM plugins, gateway + messaging adapter'ları, API server, ACP, voice | ✅ | 5 iş akışlı kampanya merge'li (2026-12-08): gateway platform adaptörleri (Telegram/Discord/Slack/Matrix/WhatsApp + webhook/REST/WS) ✅, learning loop tamamı (review fork + curator + lifecycle) ✅, cron + at-most-once job store ✅, kira gözcüsü + optimistic locking ✅, `/v1/responses` + RBAC ✅, ACP session/cancel ✅, gerçek WASM host (wasmtime 51) ✅, voice STT/TTS HTTP backend'leri ✅, ilk benchmark raporu ✅ (`EKSIKLER.md` panosu; 5 dal, ~25 commit, ~11 bin satır) |
| **Phase 4** — Production Optimization | Profiling, performance optimizasyonu, security audit, stress/fault injection, benchmark karşılaştırma, OTLP/telemetri taşıyıcıları, documentation | ⬜ | `hermes-observability::otlp` stub sözleşmesi bu faza ait |
| **Phase 5** — Public Launch | Public beta, release binaries, Docker, plugin SDK, tutorials, benchmark raporu, community | ⬜ | v1.0 hedefi |

## Kilometre taşları (PLAN §22 ile hizalı)

- [x] Phase 0 tamam — envanter + mimari + ADR + workspace + CI
- [x] Phase 1 çekirdek hattı — core/agent/provider/tools/storage/context/skills/scheduler/terminal
- [x] Workspace entegrasyonu — 336 test yeşil (dal öncesi; `phase2/31` ile 34 test daha eklendi)
- [x] Phase 1 kapanışı — CLI (`run`/`serve`/`models`) + ilk agent demo'su *(ilk benchmark raporu Phase 3 başlangıcıyla tamamlandı)*
- [x] Phase 2 kapanışı — memory engine, browser, MCP, provider routing/fallback
- [x] Phase 3 — multi-agent + tam learning loop + gateway/API/plugin ekosistemi *(2026-12-08: 5 iş akışı merge'li; gerçek WASM host, cron, platform adaptörleri, `/v1/responses`, ilk benchmark raporu)*
- [ ] Phase 4 — ölçülebilir optimizasyon + benchmark karşılaştırması
- [ ] Phase 5 — v1.0 lansmanı

## Kural hatırlatmaları

- Benchmark'sız performans iddiası yok ([PLAN.md](PLAN.md) §13, §21.5) — Phase 4'e kadar hiçbir sayı pazarlanmaz.
- `base-hermes/` referans klonu salt-okunurdur; asla değiştirilmez.
- Öncelik sırası için [PLAN.md](PLAN.md) §20; ilk 7 gün planı ve güncel işaretler için §22.
