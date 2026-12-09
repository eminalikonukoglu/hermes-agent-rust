# HERMES RUST — Eksikler Panosu (Phase 5 Kampanyası — v1.0 Lansmanı)

> **Tarih:** 2026-12-09
> **Kaynak:** [PLAN.md](PLAN.md) §15 Phase 5 + §16 (repo görünümü), Phase 4 agent'larının entegratör notları, BENCHMARKS.md.
> **Başlangıç:** Phase 4 merge'li (`3dd3e97`, 1586 test / 0 hata); Phase 5 öncesi baz çizgi bu.

## Kurallar (Phase 3+4 dersleriyle kalıcı)

- Her agent **yalnız kendi crate'lerine** dokunur; kök `Cargo.toml`, `base-hermes/`, `.github/`, `PLAN.md`, `ROADMAP.md`, `README.md`, `CHANGELOG.md`, `progress.md`, `hermes.toml` (diğer oturumun canlı config'i) yasak. **Yeni kök dosyaları (ör. `RELEASE-NOTES-v1.0.md`, `CONTRIBUTING.md`) eklemek serbest.**
- **Zorunlu `*>` disiplini:** uzun cargo komutları `cargo ... *> dosya.log; "EXIT=$LASTEXITCODE"` ile DOSYAYA yönlendirilir, sonra `Get-Content -Tail` ile okunur. Pipe'lı (`| Select-String`) uzun komutlar yasak — oturum turu kapandığında okuyucu ölür ve stdout buffer sonsuza dek dolar (Phase 4'ün 3 tam donmasının kök nedeni).
- **Özel CARGO_HOME ZORUNLU** (her shell'de, tüm cargo komutlarından önce):
  ```powershell
  $env:CARGO_HOME = "<worktree>\.cargo-home"
  $env:RUSTUP_TOOLCHAIN = "stable-x86_64-pc-windows-gnu"
  $env:PATH = "$env:LOCALAPPDATA\hermes-rust-toolchain\mingw64\bin;$env:USERPROFILE\.rustup\toolchains\stable-x86_64-pc-windows-gnu\lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained;$env:PATH"
  ```
- **Sabır disiplini:** build/test zincirleme yürütülmez; bir komut çalıştırılır, sonucu en az 15 dk beklenir (foreground). `cargo check` → sonra `cargo test`. Kill/yeniden başlatma yok. Ağır release derlemelerinde başka agentın derleme dalgasına denk getirme.
- Her madde: implementasyon + **offline test** + `cargo clippy -p <crate> --all-targets -- -D warnings` temiz + `cargo fmt -p <crate>` + commit (`phase5(<harf>): ...` Türkçe) + bu dosyada işaretle.
- `Cargo.lock` commit edilmez. Benchmark'sız performans iddiası yok (§21.5); kod yorumları Türkçe.
- Kesişen dosyalar: `crates/hermes-runtime` ikili yüzeyi **N'de** (doctor/version/hata/exit-kod + **L'nin lib yüzeyini bağlayan plugin alt komutu**), `BENCHMARKS.md` **O'da**, `docs/` yeni dosyalar **M'de**, `scripts/` yeni dosyalar **K'da**, `examples/` **L'de**.

---

## K — Release altyapısı + Docker (`phase5/k-release`)

**Sahip:** `scripts/` (yalnız ekleme), `packaging/` (yeni), `Dockerfile`+`.dockerignore`+`docker-compose.yml` (yeni), `crates/hermes-runtime/tests/release_smoke.rs` (yeni test dosyası; runtime KODUNA dokunma)

- [x] Docs okuma: mevcut CLI yüzeyi (`bin/hermes.rs` komutları), PLAN §16 repo görünümü; boşluk listesi
- [x] **Release smoke suit'i**: `cargo build --release` sonrası `hermes --version`, `run` (mock provider), `serve` (loopback başlat-durdur), `models`, `bench --brief` — e2e offline testler (`tests/release_smoke.rs`, release ikilisini çağırır; debug CI'da atlanabilir feature/binary-yok-skip deseni) — **5/5 test gerçek release ikilisinde yeşil (4.96 sn; `meta.profile=="release"` iddiası dahil); ikili yoksa SKIP + `HERMES_RELEASE_BIN` override**
- [x] **`Dockerfile`** — multi-stage (rust builder → debian-slim runtime; glibc notu: hedef triple linux-musl yerine gnu + debian); `.dockerignore` (target/, .cargo-home/, .git/); `docker-compose.yml` (serve + checkpoint volume + config mount) — **`docker build --check` "no warnings" + `docker compose config` exit 0 (daemon'lı makinede otomatik doğrulandı); gerçek image build docs/18-docker.md §3'te manuel reçete**
- [x] Docker build/smoke reçetesi doc'u (`docs/18-docker.md` — build, çalıştırma, loopback smoke adımları; gerçek build koşumu manuel olabilir ama Dockerfile söz dizimi doğrulanmalı)
- [x] **`packaging/windows/`**: zip paketleme betiği (release ikilisi + `hermes.toml.example` + kısa kurulum README) + SHA-256 checksum üretimi + manifest listing — **gerçek ikiliyle koşuldu: `hermes-0.1.0-windows-x86_64.zip` (6.2 MB) + zip başına `.sha256` yan dosya; PS 5.1 `$PSScriptRoot`-param-varsayılan tuzağı giderildi**
- [x] **`scripts/release.ps1`**: uçtan uca boru hattı (clean → build --release → test → package → checksum → özet tablo; her adım `*>` log disiplinli, adım hatasında dur) — **gerçek koşumda doğrulandı (precheck/build/smoke/package/özet; `-SkipClean -SkipTest` ile; EAP-Stop stderr patolojisi + PS 5.1 dizi-splat tuzağı koşumda yakalanıp giderildi; tam clean→test koşumu entegrasyonda önerilir)**
- [x] **CI release workflow taslağı** (`docs/release-ci-taslak.md`): 3 OS matrix + MSVC hedefi notu (yerelde MSVC yok — CI'da derlenir) + artifact yükleme; `.github/` değişikliği entegratörde
- [x] Sürüm politikası kararı notu: workspace `0.1.0` → `1.0.0` geçişi önerisi + semver sözleşmesi (entegratör uygular) — **docs/release-ci-taslak.md §3**

## L — Plugin SDK + örnekler (`phase5/l-sdk-examples`)

**Sahip:** `crates/hermes-plugins` (`sdk.rs` + lib yüzeyi), `examples/` (yeni), `docs/17-plugin-sdk.md` (yeni)

- [x] `docs/adr/0004` + I'nin Phase 4 notlarını oku (Installer, fuel kanalı, ABI v0); SDK tasarımı bunların üstüne kurulur
- [x] **`hermes-plugins::sdk` modülü**: plugin yazarına yüksek-seviye yüzey — manifest yardımcıları (builder), ABI v0 export şablonu (`tools()/call_tool()`), izin modeli rehberi, `deny-by-default` örnekleri; wasmi/wasmtime'dan bağımsız (yalnız sözleşme + doc; guest tarafı)
- [x] **`hermes-plugins::cli` modülü**: `list/install/info/remove/new` komutlarının **lib-tarafı dispatch'i** (N bunları `bin/hermes.rs`'e bağlayacak — sen argüman ayrıştırma + Installer çağrıları + çıktı biçimleme lib'de)
- [x] **Template üreteci**: `new` komutu için isim/izin/ABI iskeleti üretimi (offline dosya şablonları; `.wasm` derlemesi yapmaz, talimatı yazar)
- [x] **`examples/` dizini**: 3 örnek plugin — `echo` (minimal), `greeter` (izinli: log), `text-utils` (tam özellik: argüman doğrulama + hata sözleşmesi); her biri kendi `Cargo.toml` + boş `[workspace]`; ortak `examples/build-all.ps1`
- [x] Compat hattını genişlet: examples/'taki en az bir plugin `--features wasm` testinde gerçek host'a yüklenip tool çağrısıyla doğrulanır (I'nin artifact deseni; skip-if-yok korunur)
- [x] **`docs/17-plugin-sdk.md`**: ABI v0 walkthrough (hello-plugin'dan tam plugin'a), izin modeli, fuel/token muhasebesi, kurulum akışı, hata türleri
- [x] `wasm32-unknown-unknown` toolchain doğrulama + doc (`rustup target add` adımları; CI talimatı notu)

## M — Tutorial + kullanıcı belgeleri (`phase5/m-docs`)

**Sahip:** `docs/` (yalnız YENİ dosyalar; mevcut doc'lara dokunma)

- [x] Docs taraması: mevcut 01-18 doc'ları + README §16 hedef görünümü; tutorial'ların gerçeğe (API adları, komut çıktıları) dayanması için kod taraması
- [x] **`docs/quickstart.md`**: 5 dakikada ilk agent — kurulum (binary/kaynak), ilk `hermes.toml.example` satırları, `run`, `serve`, doğrulama
- [x] **`docs/tutorial-agent-loop.md`**: turn döngüsü, bütçe, checkpoint/restore, iptal (Phase 4 senaryo 10 verileriyle destekle)
- [x] **`docs/tutorial-tools.md`**: tool kaydı + policy/audit + paylaşımlı yazma CAS'i (J'nin `SharedWriteGate` sözleşmesi örneğiyle)
- [x] **`docs/tutorial-plugins.md`**: L'nin SDK'sına walkthrough (L bitmeden iskelet yaz; API adları son kontrolde hizala)
- [x] **`docs/tutorial-multiagent.md`**: TaskDAG orkestrasyonu, kira gözcüsü, optimistic locking (Phase 3/4 API'leriyle çalışan örnek akış)
- [x] **`docs/configuration.md`**: tam `hermes.toml` referansı (her alan + env karşılığı + varsayılan; `api_key_env` ADİ-alır-değeri-değil sözleşmesi vurgusu; kaynak: runtime config struct'ları)
- [x] **`docs/troubleshooting.md`** + **`docs/faq.md`**: yaygın hatalar (GNU toolchain, port çakışması, offline mock modu, checkpoint kilitlenmesi), SSS
- [x] Tutorial'ların tutarlılık denetimi: komut/çıktı örnekleri gerçek `hermes --help` çıktısıyla hizalanır (N'nin help cilasıyla koordinasyon notu) — *M notu: quickstart/agent-loop çıktıları `hermes.exe --help` + config'siz `run` + `serve` smoke koşumuyla (2026-12-09, worktree debug build) doğrulandı; `doctor` ve `plugin` alt komutları bugün `unrecognized subcommand` — N/L wiring'iyle "planlanan komut" notları finalde teyit edilir*

## N — Public beta kalite kapısı (CLI UX) (`phase5/n-beta-quality`) — **TAMAM**

**Sahip:** `crates/hermes-runtime` (bin/hermes.rs + CLI modülleri + yeni testler; bench alanına dokunma)

- [x] Mevcut CLI yüzey taraması: tüm alt komutlar, hata yolları, exit kodları envanteri (CLI lib'e taşındı: `hermes_runtime::cli`; bin ince shim)
- [x] **`hermes doctor`**: ortam tanılama — config dosyası bulunurluğu + şema kontrolü, model/base_url ayarlı mı, `api_key_env` adlı env tanımlı mı (değer ASLA basılmaz), checkpoint dizini yazılabilir mi, toolchain/OS bilgisi; **OFFLINE** (ağ erişimi yok); insaflu "tamam/uyarı/hata" raporu; exit kodu en kötü kaleme göre (env enjeksiyonuyla deterministik snapshot testli: `tests/doctor.rs`)
- [x] **`--version` zenginleştirme**: crate sürümü + profil (debug/release) + opsiyonel build tarihi/commit (build-time env `HERMES_BUILD_COMMIT`/`HERMES_BUILD_DATE`; yoksa atlanır — derlemeyi kırmaz; `option_env!`, build.rs yok)
- [x] **Hata mesajları cilası**: kullanıcı-dostu ipuçları — config yoksa quickstart'a yönlendirme, provider env eksikse env ADINI söyleme, port çakışmasında `--bind` önerisi; mevcut hata türlerini sarmalayan tek `friendly_error` katmanı (`cli::errors::friendly_report`)
- [x] **Exit kod sözleşmesi**: 0 başarı / 2 kullanım / 3 config / 4 provider / 5 iç hata — doc (`cli::errors` modül doc'u + kök `--help` kapanış bloğu) + her kod için test; eski genel hata kodu 1 sözleşmeyle değiştirildi (`tests/cli.rs` hizalandı)
- [x] **Plugin alt komutlarının bağlanması**: `hermes plugin list|install|info|remove|new` — L'nin `hermes-plugins::cli` dispatch'i `bin/hermes.rs`'e bağlandı (tek çağrı noktası `cli::cmd_plugin`; clap trailing_var_arg aktarımı; `HERMES_PLUGIN_DIR` varsayılan dizin çözümlemesi; L'nin exit kod sözleşmesi 2/5 doğrudan geçerli). **Not:** `plugin-cli` feature'ı faz 5(l) merge'ine kadar KAPALI — feature'sız derlemede yalın stub döner, derleme kırılmaz; entegratör L merge'inde `default = ["plugin-cli"]` yapar (feature-açık koşum 12 testle yerelde doğrulandı)
- [x] Help cilası: tüm alt komutlarda tutarlı `--help` metinleri (kök help'e exit kod tablosu; run/serve/models/bench/doctor/plugin'e `Örnekler:` blokları; her komut help'i testli)
- [x] İlk-açılış deneyimi: config bulunamadığında dostça yönlendirme mesajı (`FIRST_RUN_HINT`, stderr'a — stdout temiz kalır) + `doctor` önerisi; offline testler (doctor çıktı snapshot'ları, exit kodları, error sarmalayıcı) + clippy + fmt

**Test envanteri:** `tests/cli_ux.rs` (19) + `tests/doctor.rs` (10) + `tests/plugin_cli.rs` (12, feature-gated) + `tests/cli.rs` (16, mevcut — exit-2 hizalı); crate toplam 1586+ tabanına ~57 yeni UX testi.

## O — Lansman kiti + benchmark final (`phase5/o-launch-kit`)

**Sahip:** `BENCHMARKS.md`, `RELEASE-NOTES-v1.0.md` (yeni), `CONTRIBUTING.md` (yeni), `SECURITY.md` (yeni), `hermes.toml.example` (yeni kök dosya; diğer oturumun `hermes.toml`'undan bağımsız), `docs/community/` (yeni), `scripts/bench-compare.ps1` cilası (K'ye dokunmadan)

- [x] **BENCHMARKS.md final bakışı**: §7 tablolarının bütünlüğü (debug/release etiketleri, makine bağlamı), **"bilinen sınırlar"** bölümü (I/O etkisi, checkpoint p95/p99, tek-CGU LTO yenilemesi entegratör penceresinde), base-hermes karşılaştırma bölümü iskeleti (protokol adımları; sayılar manuel koşumla gelir)
- [x] `scripts/bench-compare.ps1` cilası: tablo üretiminin kenar durumları (eksik taraf, boş sütun) + kullanım doc'u
- [x] **`RELEASE-NOTES-v1.0.md`**: fazların özeti (0→4), öne çıkan özellikler (kullanıcı diliyle), bilinen sınırlar, yükseltme notları (0.1.0 → 1.0.0)
- [x] **`CONTRIBUTING.md`**: geliştirme ortamı kurulumu (`scripts/dev-env.ps1`, GNU toolchain), test/clippy/fmt kuralları, commit formatı (`phase<N>(<harf>):`), PR akışı önerisi
- [x] **`SECURITY.md`**: sorumlu ifşa (kontakt + SLA beklentisi), desteklenen sürümler, güvenlik modeli özeti (deny-by-default, allowlist'ler, audit zinciri — Phase 4 G teslimlerine referans)
- [x] **`hermes.toml.example`**: tam yorumlu örnek konfigürasyon (mock provider varsayılan; OpenAI-uyumlu uca geçiş satırları yorumlu; `api_key_env` ADİ-alır sözleşmesi; kendi bağımsız örneğin — başka dosyadan kopya değil)
- [x] **`docs/community/`**: issue template önerileri (bug/feature/security-report) + PR şablonu taslağı (integratör `.github/`'e taşır)
- [x] **Launch checklist** (`docs/launch-checklist.md`): v1.0 öncesi manuel adımlar (tag, binary yükleme, Docker Hub, duyuru metni taslağı)
- [x] Hepsinin tutarlılık denetimi: RELEASE-NOTES ↔ README Durum ↔ BENCHMARKS sayıları çelişmez (README/CHANGELOG entegratörde güncellenir)

---

## Entegrasyon (entegratör yapar) — **KAPANDI (2026-12-09)**

- [x] Merge sırası: bitirme sırasına göre — **M `13946e8` → O `5742a07` → K `8ce1ef8` → L `2ad47f3` → N `3245d9c`** (5 merge, çakışmasız; sahiplik diff denetimi temiz: kimsenin yasak dosyasına dokunuşu yok).
- [x] `plugin-cli` feature'ı varsayılana alındı (`crates/hermes-runtime/Cargo.toml` `default = ["plugin-cli"]`; N'nin wiring'i L'nin gerçek `hermes-plugins::cli` dispatch'iyle aktif).
- [x] Tam workspace test: **1673 / 0 hata** (baz 1586 + Phase 5'in ~87 testi); clippy `--workspace --all-targets -D warnings` temiz; `cargo fmt --all --check` temiz.
- [x] Feature spot-check'leri: `hermes-plugins --features wasm` **112**, `hermes-observability --features otlp` **46**, `hermes-gateway --features email` **190** — hepsi yeşil.
- [x] Topluluk şablonları `.github/ISSUE_TEMPLATE/{bug_report,feature_request}.md` + `.github/PULL_REQUEST_TEMPLATE.md`'e taşındı (git mv; security-report şablonu bilinçli olarak docs/community'de kaldı — private advisory).
- [x] `.github/workflows/release.yml` yerleştirildi (K'nin taslağı + manuel kuru-koşum tetikleyicisi); nightly bench + 3-OS release-LTO wasm link kanıtı workflow'ları önceden ekliydi (`a4bd6d2`).
- [x] Sürüm kararı: workspace **`0.1.0` → `1.0.0`** (tek-nokta lockstep; `Cargo.lock` `cargo update --workspace` ile senkron — bağımlılık sürümü değişikliği yok, yalnız üye sürümleri + `hermes-plugins` bağımlılık satırı).
- [x] PLAN §15 / ROADMAP faz tablosu + kilometre taşları / README (Features gerçek kapsam + doc index + Durum) / CHANGELOG `[1.0.0] - 2026-12-09` güncellemeleri.
- [x] Geri kalan entegratör işleri (bilinçli erteleme, ayrı pencere): tek-CGU release §7 etiket yenilemesi, `benchmarks/` veri taşıma, base-hermes (Python) manuel karşılaştırma koşumu (§8 protokolü hazır), M'nin quickstart/troubleshooting çıktı alıntılarının N sonrası CLI davranışıyla tek-commit hizalaması.

- Zamanlama notu: N ile L'nin plugin CLI koordinasyonu — L lib'i önce/paralel bitirir, N wiring'i hizalar; çakışma yalnız `bin/hermes.rs`'in tek çağrı noktasında. *(Sonuç: N'nin feature-kapısı deseni sorunsuz işledi; hizalama gerekmedi.)*
