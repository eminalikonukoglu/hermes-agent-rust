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

- [x] Repo kuruldu, proje iskeleti oluşturuluyor
- [ ] Çekirdek agent döngüsü
- [ ] Tool çağrıları / JSONL protokolü
- [ ] Testler ve CI

## Lisans

MIT
