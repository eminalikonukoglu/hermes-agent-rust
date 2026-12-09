# Release CI taslağı (GitHub Actions — entegratör taşır)

> **Kapsam:** EKSIKLER-FAZ5 §K — CI release workflow taslağı: 3 OS matrix,
> Windows'ta MSVC hedefi, release smoke entegrasyonu, artifact yükleme ve
> sürüm politikası kararı notu.
> **Sahip:** Phase 5 K (`phase5/k-release`). Bu dosya TASLAKTIR: `.github/`
> dizinine koymak **entegratörün işidir** (K'nin `.github/` yazma yetkisi
> yoktur). Plan: PLAN §16 "GitHub Actions" listesi.

Önerilen iki workflow:

| Dosya (öneri) | Tetik | İş |
| --- | --- | --- |
| `.github/workflows/ci.yml` | push + PR | `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `cargo audit` |
| `.github/workflows/release.yml` | `v*` tag push | 3 OS release derlemesi + smoke + paket + artifact |

---

## 1. Release matrix (3 OS)

| Runner | Hedef triple | Not |
| --- | --- | --- |
| `ubuntu-latest` | `x86_64-unknown-linux-gnu` | glibc; Dockerfile ile aynı aile |
| `macos-latest` | `aarch64-apple-darwin` | Apple Silicon varsayılan; Intel istenirse ayrı job (`macos-13`, `x86_64-apple-darwin`) |
| `windows-latest` | `x86_64-pc-windows-msvc` | **MSVC notu** ↓ |

### 1.1 MSVC hedefi notu (önemli)

Yerel geliştirme makinesinde MSVC toolchain **yoktur**: geliştirme
Windows-GNU zinciriyledir (`scripts/dev-env.ps1` →
`stable-x86_64-pc-windows-gnu` + portable MinGW; gerekçe: `link.exe`'siz
makineler). CI'da durum terstir:

- `windows-latest` runner'ında MSVC **varsayılan ve derlemesi en hızlı**
  yoldur; `rust-toolchain.toml`'daki `stable` pini MSVC host'a çözülür,
  ekstra `targets:` kurulumu gerekmez.
- Dağıtım ikilisi MSVC ile üretilirse son kullanıcı için Visual C++
  Redistributable gereksinimi doğar; GNU ikilisi bağımsızdır ama
  Defender/SmartScreen alarm olasılığı daha yüksektir. **Öneri: MSVC
  ana dağıtım hedefi, GNU isteğe bağlı ek job** (`matrix.include` ile;
  yerel GNU derlemesinin CI aynası olur).
- Yerel GNU + CI MSVC ayrışması smoke suit'ini etkilemez:
  `crates/hermes-runtime/tests/release_smoke.rs` ikiliyi
  `target/release/hermes.exe` yolundan bağımsız çalıştırır (yol aynıdır;
  `HERMES_RELEASE_BIN` ile override edilebilir).

## 2. Release workflow adımları (job başına)

```yaml
# TASLAK — .github/workflows/release.yml (entegratör yerleştirir)
name: release
on:
  push:
    tags: ["v*"]

jobs:
  build:
    strategy:
      fail-fast: false
      matrix:
        include:
          - { os: ubuntu-latest, target: x86_64-unknown-linux-gnu,  pkg: tar }
          - { os: macos-latest,  target: aarch64-apple-darwin,      pkg: tar }
          - { os: windows-latest, target: x86_64-pc-windows-msvc,   pkg: zip }
    runs-on: ${{ matrix.os }}
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable        # rust-toolchain.toml piniyla uyumlu
      - uses: Swatinem/rust-cache@v2
      - name: fmt + clippy (yalnız Linux'ta tek kez)
        if: matrix.os == 'ubuntu-latest'
        run: |
          cargo fmt --check
          cargo clippy --workspace --all-targets -- -D warnings
      - name: build (release)
        run: cargo build --release -p hermes-runtime --bin hermes
      - name: release smoke suit
        run: cargo test -p hermes-runtime --test release_smoke
      - name: paket (Windows)
        if: matrix.pkg == 'zip'
        shell: pwsh
        run: packaging/windows/package.ps1 -Tag windows-x86_64-msvc
      - name: paket (Linux/macOS — ikili + checksum)
        if: matrix.pkg == 'tar'
        run: |
          mkdir -p dist && cp target/release/hermes dist/
          cp hermes.toml.example LICENSE dist/
          (cd dist && shasum -a 256 hermes hermes.toml.example LICENSE > SHA256SUMS.txt)
      - uses: actions/upload-artifact@v4
        with:
          name: hermes-${{ matrix.target }}
          path: |
            target/dist/*
            dist/*
          retention-days: 14
```

### 2.1 Smoke suitinin CI davranışı

- `release.yml`'da `cargo build --release` smoke'tan ÖNCE koştuğu için
  `tests/release_smoke.rs` gerçek release ikilisini dener (5 vaka:
  `--version`, `run` (mock), `models`, `bench --brief`, `serve` loopback).
- `ci.yml`'da (yalnız debug test) release ikilisi üretilmez → suit her vakada
  `SKIP [test_adı]: release ikilisi yok …` satırı basıp YEŞİL geçer. Bu
  bilinçli tasarımdır: suit yalnız release koşumlarında devreye girer.
- Windows runner'da serve smoke'u loopback port açar (GitHub hosted runner'da
  serbesttir); firewall istisnası gerekmez.

### 2.2 PLAN §16 hizası

PLAN §16'daki Actions listesi bu taslakla şöyle karşılanır: fmt/clippy/test
(ci.yml), release builds (release.yml), dependency audit (`cargo-audit`
action'ı, ci.yml'e ayri satır — adodb/cargo-audit-action önerilir), license
checks (`cargo deny check` — kökteki `deny.toml` hazır), automated
benchmarks (release.yml'e AYRI, manuel tetiklenen `workflow_dispatch` job;
sayısal gürültü yüzünden tag işinin bloklamaması için).

## 3. Sürüm politikası kararı notu (entegratör uygular)

**Karar önerisi:** workspace `0.1.0` → **`1.0.0`**, v1.0 tag'iyle lansman.

- **Tek sürüm noktası:** kök `Cargo.toml` `[workspace.package] version`.
  34 crate `version.workspace = true` ile miras alır → sürüm artışı tek
  commit'te (lockstep). Path-bağımlı iç crate'ler sürüm uyumsuzluğu üretemez.
- **Semver sözleşmesi (1.0 sonrası):** MAJOR = kırıcı değişiklik; MINOR =
  geriye uyumlu özellik; PATCH = düzeltme.
- **1.0 öncesi (0.x, lansman gecikirse):** Rust ekosistemi konvansiyonu —
  kırıcı değişiklik MINOR artışı (0.2.0), düzeltme PATCH. Release notes'ta
  açıkça belirtilir.
- **Kullanıcı-yüzeyi sözleşmeler ayrı sürümlenir:** plugin ABI v0, OpenAI-
  uyumlu API yüzeyi, CLI exit kod sözleşmesi (0/2/3/4/5) — bunların
  değişimi `CHANGELOG.md`'de ayrı başlıkta duyurulur; CHANGELOG formatı
  Keep a Changelog önerisi (güncelleme entegratörde).
- **Etiket ve paket adı:** `v1.0.0` tag → zip/tar adı `hermes-1.0.0-<platform>`
  (package.ps1 sürümü kök `Cargo.toml`'dan okur; iki kaynak tek noktada
  buluşur).

## 4. Entegratör kontrol listesi

1. Bu dosyadaki YAML'ı `.github/workflows/release.yml` (+ `ci.yml`) olarak
   yerleştir; secrets (`CARGO_REGISTRY_TOKEN` yalnız crates.io publish
   adımı eklenirse) tanımla.
2. İlk tag'i paket çıkışını **elle** doğruladıktan sonra aç (önce `tag`'i
   branch'e push edip `workflow_dispatch` ile kuru koşum önerilir).
3. Sürüm artışını (`0.1.0` → `1.0.0`) tek commit'te kök `Cargo.toml`'a uygula;
   Cargo.lock'u yerelde yenileyip commit ETME (repo kuralı: Cargo.lock
   commit edilmez).
4. Artifact adlandırmasını README "Installation" bölümüyle hizala (M/N
   akışlarıyla koordinasyon).
