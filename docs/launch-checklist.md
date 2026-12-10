# v1.0 Lansman Kontrol Listesi (manuel adımlar)

> **Sahip:** entegratör/koordinatör · **Kaynak:** PLAN §15 Phase 5 + faz
> panoları. Bu listedeki adımlar otomatikleştirilmemiş, insan-onaylı
> adımlardır; otomatik parçalar `scripts/release.ps1` (K) ve CI workflow
> taslağındadır (docs/release-ci-taslak.md). Her adımın sonunda ✷ işaretli
> üretimler lansman arşivine (release notes + checksums + digest) eklenir.

## v1.0.0 koşum kaydı (2026-12-10)

- CI: run #45 (`48482494747`) ve #46 (`48484535663`) **completed
  successfully** — fmt/clippy/MSRV/test matrisi (ubuntu+macos+windows) yeşil.
- Release: run #3 (`48482561677`) **completed successfully** — ubuntu/macos/
  windows matrix build+smoke+paket+artifact ✷. Bu run'dan önce CI #44 ve
  release #1-2; Linux clippy `trim_split_whitespace` ve platform-borcu
  testler yüzünden kırmızıydı (fix `47fe4ab`, `a62b836`).
- Tag `v1.0.0` → `a62b836`. Not: etiket, **herhangi bir artifact/GitHub
  Release yayımlanmadan önce** iki kez (3. ve 4. koşumlar arasında) yeni
  HEAD'e taşındı; "tag açıldıktan sonra commit değişmez" ilkesi yayımlanan
  etiket için geçerlidir ve ihlal edilmedi.
- `scripts/release.ps1` tam temiz koşumu ✷ (lokal Windows-GNU): clean 1s →
  build 222s → test 1465s (**1673/0**) → smoke 173s (release ikilisiyle
  5/5, SKIP yok) → package 3s → `target\dist\hermes-1.0.0-windows-x86_64.zip`
  (6,1 MB) + `.sha256`. Adım logları `release-pipeline-logs\` altında
  (target/ dışına taşındı: cargo clean açık log'u silme çarpışması —
  `f9dad74`).
- Docker (K'nin "gerçek build koşulmadı" kalem kapandı): `docker build -t
  hermes-agent:local .` ✷ (156 MB, linux-gnu release) + §3 smoke beş adımı
  ✷: `--version` → `hermes 1.0.0 (profil=release)`, `run "duman gorevi"`
  → MOCK/turn tamamlandı (config'siz mock profil), `models` → mock/offline,
  `serve` + `curl http://127.0.0.1:4097/healthz` → `{"ok":true}`,
  `bench --brief` → gerçek release sayıları. Loglar `docker-smoke-*.log`.
- Kalan manuel (kimlik/onay gerektirir): GitHub Release oluşturma
  (artifact'ler release run sayfasından indirilir), Docker Hub push +
  digest kaydı.

## 0. Ön şartlar (hepsi yeşil olmadan başlamaz)

- [ ] Phase 5 iş akışlarının tamamı main'e merge'li (K release/Docker,
      L SDK/examples, M tutorial'lar, N beta-kalite, O lansman kiti).
- [ ] Tam workspace doğrulaması: `cargo test --workspace` + `cargo clippy
      --workspace --all-targets -- -D warnings` + `cargo fmt --all --check`
      (uzun koşumlarda `*> log` disiplini) — koşum çıktısı arşive ✷.
- [ ] Feature spot-check'leri: `otlp`, `wasm`, `email` derleme + test.
- [ ] `Cargo.lock` kararlı; workspace sürüm kararı uygulandı:
      kök `Cargo.toml` `version = "0.1.0"` → **"1.0.0"** (entegratör;
      RELEASE-NOTES §6 ile uyumlu).
- [ ] `hermes doctor` (N) çıktısı temiz — ortam tanılama raporu arşive ✷.

## 1. Belge tazelemesi (sayı tutarlılığı)

- [ ] `README.md` Durum bölümü: Phase 5 kutuları kapanır; **"sonuçlar
      TBD" satırı kaldırılır** (BENCHMARKS §5/§7 gerçek sonuçlarla dolu).
- [ ] `README.md` Features: Phase 3–5 yetenekleri eklenir; sayı yoksa
      sayı yazılmaz (protokol sayıları yalnız BENCHMARKS'tan bağlanır).
- [ ] `CHANGELOG.md`: [Unreleased] → `## [1.0.0] - <lansman tarihi>`
      başlığına dönüştürülür; O'nun `RELEASE-NOTES-v1.0.md`'iyle çelişki
      taraması yapılır.
- [ ] `BENCHMARKS.md`: son koşum penceresinde yenilenen sayılar (varsa)
      bağlanır; §8 karşılaştırma tablosu hâlâ Python tarafı yoksa boş
      kalır (uydurma sayı YOK).
- [x] Test sayısı: RELEASE-NOTES/README'de sayı kullanılacaksa güncel
      workspace koşumundan alınır (v1.0.0 entegrasyonu: **1.673** — Phase 4
      birleşimi 1.586 baz + Phase 5'in ~87 testi; README/RELEASE-NOTES
      güncellendi).

## 2. Etiketleme (tag)

- [ ] `git tag -a v1.0.0 -m "HERMES RUST v1.0.0"` — annotated tag; mesaj
      gövdesine RELEASE-NOTES §1 özeti + checksum tablosu yer tutucusu ✷.
- [ ] Tag yalnız main'de, merge'lerden ve sürüm kararı uygulandıktan
      sonra açılır; tag açıldıktan sonra commit değişmez (forward-fix
      ilkesi: hata varsa v1.0.1, tag silme yok).
- [ ] `git show v1.0.0` ile imzalı içerik doğrulanır.

## 3. Binary paketleme ve doğrulama

- [ ] `scripts/release.ps1` (K) uçtan uca koşar: clean → build --release →
      test → package → checksum → özet tablo; her adımın `*>` logu arşive ✷.
- [ ] Windows zip paketi (`packaging/windows/`): release ikilisi +
      `hermes.toml.example` + kısa kurulum README + **SHA-256 checksum** +
      manifest listing.
- [ ] Checksum bağımsız doğrulama: ayrı bir kabuktan `Get-FileHash` ile
      üretilen manifest karşılaştırılır ✷.
- [ ] Linux/macOS ikilileri CI release matrix'ten (MSVC + linux glibc
      hedefleri — yerelde MSVC yok, docs/release-ci-taslak.md'deki akış)
      indirilir; her artifact için checksum ✷.
- [ ] Paketten çıkan binary için hızlı duman: `hermes --version`,
      `hermes run` (mock), `hermes models`, `hermes serve --bind
      127.0.0.1:<serbest-port>` başlat-durdur, `hermes bench --brief` ✷.

## 4. Docker yayını (K birleştiyse)

- [ ] `docker build -t hermes-agent:1.0.0 .` (multi-stage; docs/18-docker.md
      reçetesi) — build logu ✷.
- [ ] Loopback smoke: compose/serve senaryosu başlat-durdur + mock run
      (docs/18 adımları) ✷.
- [ ] Docker Hub'a push: `hermes-agent:1.0.0` + `hermes-agent:latest`;
      image **digest** kaydedilir ✷.
- [ ] Image içi not: config mount + checkpoint volume önerisi (compose
      dosyasıyla uyumlu).

## 5. GitHub Release

- [ ] Release sayfası `v1.0.0` tag'ine bağlanır.
- [ ] Gövde: `RELEASE-NOTES-v1.0.md` §1–§6 (performans tablosu BENCHMARKS
      bağlantılı; sınırlar bölümü aynen taşınır — kırpma yapılmaz).
- [ ] Artifact'lar: Windows zip + checksum manifest + (varsa) Linux/macOS
      paketleri; Docker digest tek satırlık not.
- [ ] crates.io yayını: **bu lansmanda yapılmaz** (ileri iş); karar
      ROADMAP'e not edilir.

## 6. Duyuru metni taslağı

> **HERMES RUST v1.0.0** — tek ikililik, offline başlayan agent çalışma
> ortamı. Mock provider'la kutudan çıktığı gibi koşar; OpenAI-uyumlu bir
> uca `hermes.toml` ile bağlanır (anahtar adı verilir, değer verillmez).
> Tool'lar deny-by-default politika + hash-zincirli denetim iziyle çalışır;
> SQLite kalıcılık, checkpoint/restart, çoklu-agent orkestrasyonu,
> Telegram/Discord/Slack/Matrix/WhatsApp köprüleri ve WASM plugin host'u
> içerir. Performans iddialarımız benchmark'sız yoktur: release-profil
> protokol koşumlarımız (1 saat kesintisiz 6.700 turn / 0 hata, ~438K tool
> çağrısı/sn motor hattı) [BENCHMARKS.md]'de protokol ve sınırlarıyla
> yayımlıdır. İndirme + hızlı başlangıç: README; sorunlar: CONTRIBUTING +
> SECURITY.

- [ ] Duyuru kanalları seçilir (repo Discussions / sosyal / e-posta);
      metin yukarıdaki iskeletten uyarlanır, sayı değiştirilmeden.- [ ] Duyuru ile README/BENCHMARKS çelişki taraması (sayılar birebir
      aynı kaynaklardan).

## 7. Lansman sonrası (ilk hafta)

- [ ] Topluluk şablonları çalışıyor mu: ilk bug/feature issue'ları
      şablonla açılabiliyor (`.github/ISSUE_TEMPLATE` aktif).
- [ ] İlk hata sinyalinde triyaj: bug şablonundaki ortam bilgisi yeterli mi;
      değilse şablon güncellenir (küçük PR).
- [ ] BENCHMARKS §8 Python tarafı koşumu planlanır (manuel protokol
      adımları hazır); ilk tablo geldiğinde §8 "yayınlandı" durumuna alınır.
- [ ] v1.0.1 beklenen yamalar için SECURITY.md destek tablosu izlenir.

## 8. Geri alma planı

- Tag silinmez; kritik hata durumunda v1.0.1 forward-fix yayınlanır.
- Docker `latest` etiketi yalnız doğrulanmış sürüme işaret eder; sorun
  durumunda `latest` önceki sağlam sürüme yeniden işaretlenir (digest
  kaydı lansman arşivindedir).
- GitHub Release'de hatalı artifact: release düzenlenerek artifact
  değiştirilir + checksum manifest yeniden üretilir; duyuru metni
  düzeltilmeden yeni duyuru yapılmaz.
