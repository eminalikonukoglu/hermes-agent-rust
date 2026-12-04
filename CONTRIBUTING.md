# Katkı Rehberi — HERMES RUST

> Plan: [PLAN.md](PLAN.md) · Mimari: [ARCHITECTURE.md](ARCHITECTURE.md) ·
> Yol haritası: [ROADMAP.md](ROADMAP.md) · Güvenlik: [SECURITY.md](SECURITY.md)

Teşekkürler! Bu rehber, projenin çalışma biçimini üç başlıkta sabitler:
geliştirme ortamı, worktree workflow'u ve kod/bağımlılık kuralları.

## 1. Geliştirme ortamı

- **Rust:** `rust-toolchain.toml` sabit stable kanalını kullanır.
- **Windows (MSVC link.exe'siz makineler):** her yeni kabuk oturumunda
  önce GNU toolchain'e geçin:

  ```powershell
  . .\scripts\dev-env.ps1
  cargo test --workspace
  ```

  Betik; `RUSTUP_TOOLCHAIN=stable-x86_64-pc-windows-gnu` ayarlar ve
  self-contained MinGW/linker zincirini PATH'e koyar. Portable MinGW
  (`%LOCALAPPDATA%\hermes-rust-toolchain\mingw64\bin`) varsa öne alınır —
  `as.exe`, raw-dylib import'lar için gereklidir; yoksa `cargo check`
  çalışır, `cargo test` link hatası verir.
- **Linux/macOS:** betik gerekmez; standart `cargo` akışı yeterlidir.

## 2. Worktree workflow'u

Paralel işler `git worktree` + faz-önekli dallarla yürütülür:

```bash
# 1) Ana dalı güncelle
git fetch origin
git switch main && git pull --ff-only

# 2) İş için ayrı worktree + dal aç
git worktree add .worktrees/<issue>-<kisa-ad> -b phase<N>/<issue>-<kisa-ad>
cd .worktrees/<issue>-<kisa-ad>

# 3) Worktree'yi main'in en son haline güncelle (ilk adım olarak)
git merge main --ff-only

# 4) Ortamı kur, çalış, commit at (bkz. §3, §4)
. ../../scripts/dev-env.ps1
```

Kurallar:

- **Yalnız kendi worktree'ünde çalış.** `main`'e ve diğer worktree'lere
  doğrudan dokunma; merge, plan sahibinin koordinasyonunda yapılır.
- **Push yasak** (depolara yazma yalnız koordinatörde); yerel commit + rapor yeterlidir.
- **Commit formatı:** `phase<N>(<issue>): <özet>` — gövde Türkçe, madde
  madde değişiklik özeti; PLAN/docs referanslarını belirt.
- **`base-hermes/` referans klonu salt-okunurdur** — feature inventory ve
  davranış paritesi için kaynak; asla değiştirilmez, asla derlenmez.
- Biten iş: test + clippy + fmt temiz, sonra koordinatöre rapor (değişen
  dosyalar, test çıktısı, kalanlar).

## 3. Bağımlılık kuralı: crate-local

- **Ortak temel bağımlılıklar** (serde, tokio, tracing, thiserror…) sürümleriyle
  **yalnızca workspace kökü** `Cargo.toml`'da sabitlenir; crate'ler
  `foo = { workspace = true }` ile referans verir. Kök dosyada sürüm
  değişikliği plan koordinasyonuyla yapılır.
- **Alan-özgü bağımlılıklar** (ör. `reqwest`, `sqlx`, `wasmtime`,
  `tracing-subscriber`) ilgili crate'in **kendi `Cargo.toml`'una**
  crate-local yazılır; yanına kısa gerekçe yorumu konur. Workspace kökü
  bir feature dalında değiştirilmez.
- **Dev bağımlılıkları** da crate-local'dir; Windows/GNU linker zincirine
  duyarlı sürümler pin'lenir (bkz. `tempfile = "=3.13.0"` pinleri ve
  gerekçeleri: `crates/hermes-skills/Cargo.toml`).
- Kural özeti: *sürümler tek yerde, kullanım en yakın crate'te.*

## 4. Kod kuralları

- **`unsafe` yasaktır** (workspace lints: `unsafe_code = "forbid"`).
- **Public API dokümantasyonu zorunlu** (`missing_docs = "warn"`; CI
  `-D warnings` ile hata sayar).
- **`unwrap`/`expect` yalnız test modüllerinde** (test modülü başına
  `#![allow(clippy::unwrap_used, clippy::expect_used)]`); production
  kodunda hata tipleri (`thiserror`) ve açık kök nedenler kullanılır.
- **Yorum/doc dili Türkçe**, teknik terimler İngilizce kalabilir; docstring'ler
  sözleşmeyi (PLAN/docs § numarası) referans gösterebilir.
- **Biçim:** `cargo fmt` (`max_width = 100`); göndermeden önce
  `cargo fmt --all --check` temiz olmalı.
- **Lint:** `cargo clippy --workspace --all-targets -- -D warnings` temiz olmalı.
- **Testler:** her crate bağımsız test edilebilir (`cargo test -p <crate>`).
  Deterministik test tercih edilir: saat/dizüstü ortam bağımlılığı yerine
  enjekte edilen girdiler; `Determinizm: aynı girdiden aynı çıktı`.
- **Crate bağımsızlığı:** çekirdek crate'ler provider/browser/veritabanına
  bağımlı olamaz (PLAN §2 "kritik tasarım kararı"); bağımlılık yönü
  [ARCHITECTURE.md](ARCHITECTURE.md) grafiğiyle uyumlu olmalıdır.

## 5. PR / değişiklik checklist

- [ ] Worktree'ye başlarken `git merge main --ff-only` yapıldı.
- [ ] Yeni bağımlılıklar crate-local ve gerekçeli.
- [ ] `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings`,
      `cargo test --workspace` yeşil.
- [ ] Yeni public API'ler dokümanlı; davranış sözleşmeleri PLAN/docs/ADR ile hizalı.
- [ ] Benchmark sayısı yazılmadı (önce [BENCHMARKS.md](BENCHMARKS.md) protokolü).
- [ ] Commit mesajı `phase<N>(<issue>): …` formatında.
