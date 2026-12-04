# hermes-agent-rust

Rust ile yazılan bir agent projesi. (Başlangıç iskeleti — geliştirme sürüyor.)

> **Ana plan:** [PLAN.md](PLAN.md) — HERMES RUST master planı (vizyon, mimari, yol haritası, benchmark protokolü). Uygulama bu plana göre yürütülür.

## Amaç

- Küçük, hızlı ve bağımsız bir agent çekirdeği (core loop, tool çağrıları, mesaj geçmişi).
- Yan araçlar (sidecar) ile basit, test edilebilir bileşenler.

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

> Son güncelleme: 2026-12-04 · Detaylı plan: [PLAN.md](PLAN.md) §15 (fazlar) ve §22 (ilk 7 gün)

- [x] Phase 0 — Teknik tasarım: 11/11 doküman merge'li (envanter, mimari, 10 modül tasarımı, ADR 0001–0007)
- [x] Phase 1 — `hermes-core` ortak tip/trait sözleşmeleri (merge'li)
- [x] CI — GitHub Actions: fmt/clippy/test, 3 OS
- [x] Phase 1 — Agent iskeleti, filesystem tools, context, skills, scheduler, native terminal *(merge'li)*
- [x] Phase 1 — Provider-compatible adapter ve SQLite storage *(merge'li — workspace entegrasyonu tamam: **336 test yeşil**, check/clippy/fmt temiz)*
- [ ] Phase 1 — CLI + ilk agent demo'su + ilk benchmark raporu *(başlanmadı — sıradaki hedef)*
- [ ] Phase 2+ — Memory engine, gateway, plugin ekosistemi, v1.0 lansmanı

## Lisans

MIT
