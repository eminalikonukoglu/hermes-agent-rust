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
- **Paralel worktree izolasyonu (isteğe bağlı):** aynı makinede birden çok
  worktree'da derleme çalıştırıyorsanız her worktree'ya ayrı bir
  `CARGO_HOME` verin (`$env:CARGO_HOME = "<worktree>\.cargo-home"`); böylece
  paket kilidi çekişmesi ve hedef dizin çakışmaları yaşanmaz. Tek
  worktree'da çalışıyorsanız gerek yoktur.
- **Uzun koşum çıktısı disiplini:** `cargo build/test/bench` gibi uzun
  komutların çıktısını doğrudan konsol yerine **dosyaya** yazıp sonunu
  okuyun — Windows konsolunda borulu (`| Select-String` gibi) uzun
  koşumlar aracı kapanınca bloke olabiliyor (denenmiş ders). PowerShell
  karşılığı:

  ```powershell
  cargo test --workspace *> test-sonuc.log; "EXIT=$LASTEXITCODE"
  Get-Content test-sonuc.log -Tail 40
  ```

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
- **Paylaşılan kök dosyalar** (kök `Cargo.toml`, `README.md`, `CHANGELOG.md`,
  `PLAN.md`, `ROADMAP.md`, `.github/`, `base-hermes/`) koordinatör/entegratör
  katmanında değişir; iş dalında istek olarak not edilir, doğrudan
  düzenlenmez.
- **Push yasak** (depolara yazma yalnız koordinatörde); yerel commit + rapor yeterlidir.
- **Commit formatı:** `phase<N>(<harf>): <özet>` — harf, o fazın iş akışı
  kimliğidir (ör. Phase 5 için `phase5(o): lansman kiti …`). Gövde Türkçe,
  madde madde değişiklik özeti; PLAN/docs referanslarını belirt.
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
  `cargo fmt --all --check` temiz olmalı. İş dalında yalnız kendi
  crate'leriniz için de koşabilirsiniz: `cargo fmt -p <crate>`.
- **Lint:** `cargo clippy --workspace --all-targets -- -D warnings` temiz
  olmalı; iş dalında hızlı tur için crate kapsamı da geçerlidir:
  `cargo clippy -p <crate> --all-targets -- -D warnings`.
- **Testler:** her crate bağımsız test edilebilir (`cargo test -p <crate>`).
  Deterministik test tercih edilir: saat/dizüstü ortam bağımlılığı yerine
  enjekte edilen girdiler; `Determinizm: aynı girdiden aynı çıktı`.
- **Crate bağımsızlığı:** çekirdek crate'ler provider/browser/veritabanına
  bağımlı olamaz (PLAN §2 "kritik tasarım kararı"); bağımlılık yönü
  [ARCHITECTURE.md](ARCHITECTURE.md) grafiğiyle uyumlu olmalıdır.

## 5. PR / değişiklik akışı ve checklist

Akış (öneri — entegratör onayıyla işletilir):

1. İş dalında çalışın (§2 worktree düzeni); mantıksal gruplar hâlinde
   `phase<N>(<harf>):` commit'leri atın.
2. `git merge main --ff-only` ile main'in son hâlini alın; çatışma varsa
   önce koordinatöre haber verin.
3. Yeşil üçlü: `cargo test --workspace` + `clippy -D warnings` + `fmt
   --check` (`*>` dosya disipliniyle, §1).
4. Koordinatöre kısa rapor: değişen dosyalar, test özeti, kalan riskler.
   Merge sırası bitirme sırasına göre belirlenir; her merge sonrası ilgili
   crate'lerin testleri main'de yeniden doğrulanır.

PR / değişiklik checklist:

- [ ] Worktree'ye başlarken `git merge main --ff-only` yapıldı.
- [ ] Yeni bağımlılıklar crate-local ve gerekçeli; `Cargo.lock` commit edilmedi.
- [ ] `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings`,
      `cargo test --workspace` yeşil.
- [ ] Yeni public API'ler dokümanlı; davranış sözleşmeleri PLAN/docs/ADR ile hizalı.
- [ ] Benchmark sayısı yazılmadı (önce [BENCHMARKS.md](BENCHMARKS.md) protokolü;
      sonuçlar yalnız sürümlenmiş koşum çıktısıyla yayınlanır).
- [ ] Commit mesajı `phase<N>(<harf>): …` formatında.
- [ ] Paylaşılan kök dosyalara dokunulmadıysa not eklendi; dokunulması
      gerekiyorsa koordinatör onayı raporda belirtildi.
