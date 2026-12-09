# 18 — Docker: konteyner imajı ve smoke reçetesi

> **Kapsam:** EKSIKLER-FAZ5 §K (release altyapısı + Docker). Çok-aşamalı imaj
> (`Dockerfile`), bağlam filtresi (`.dockerignore`), compose senaryosu
> (`docker-compose.yml`) ve loopback smoke adımları.
> **Sahip:** Phase 5 K (`phase5/k-release`). Bu doküman Türkçe.

Bu doküman üç konuyu taşır:

1. **İmaj yapısı** — builder → runtime ayrımı ve bilinçli tercihler (glibc,
   bundled SQLite, curl).
2. **Manuel koşum reçetesi** — build, çalıştırma, loopback smoke; gerçek
   `docker build` koşumu operatöre bırakılmıştır (K oturumu yalnız söz dizimi
   doğrulamasını otomatik yaptı ― bkz. §4).
3. **Güvenlik ve sınırlar** — dev modu tuzağı, port eşlemesi, checkpoint
   kalıcılığı.

---

## 1. İmaj yapısı (`Dockerfile`, multi-stage)

```
rust:1-bookworm (builder)          debian:bookworm-slim (runtime)
├─ tüm workspace derlenir          ├─ /usr/local/bin/hermes (yalnız ikili)
│  cargo build --release           ├─ ca-certificates + curl
│  -p hermes-runtime --bin hermes  ├─ hermes.toml.example (/opt/hermes/)
└─ hermes-staged → COPY --from     └─ hermes kullanıcısı (root değil)
```

### 1.1 Bilinçli tercihler ve gerekçeleri

| Tercih | Gerekçe |
| --- | --- |
| Hedef triple **linux-GNU** (musl değil) | PLAN/ekip kararı: glibc + debian ailesi. rusqlite'ın bundled SQLite C derlemesi ve tool zinciri bu yolla sorunsuz; musl statik imaj ayrı bir doğrulama kampanyası ister. |
| `debian:bookworm-slim` runtime | Builder ile aynı Debian sürümü → glibc sürüm uyumu garantili. Slim taban ~75 MB. |
| `ca-certificates` + `curl` kurulur | https upstream TLS kök sertifikaları slim'de YOKTUR; curl hem healthcheck hem konteyner içi tanılama içindir. `sqlite3` bilerek kurulmaz: rusqlite bundled derlenir, çalışma zamanında ek .so beklenmez. |
| root değil, `hermes` kullanıcısı | Konteyner içinde süreç root çalışmaz; yazılabilir tek alan `/workspace` (checkpoint dizini). |
| `ENTRYPOINT [hermes]` + `CMD [serve…]` | `docker run imaj --version`, `… run "görev"`, `… serve` — tek ikili, alt komut doğal. |
| Bind **0.0.0.0:4096** | Konteyner içi `127.0.0.1` dinlemesi port eşlemesinden görünmezdi; dış sınır compose'da `127.0.0.1:4096:4096` ile host loopback'e kısıtlanır. |

### 1.2 Katman önbelleği

Builder aşamasında BuildKit cache mount'ları kullanılır:

```dockerfile
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/workspace/target \
    cargo build --release -p hermes-runtime --bin hermes
```

Manifest'ler (`Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`) önce,
`crates/` sonra kopyalanır: manifest değişmedikçe bağımlılık derlemesi
önbellekten gelir. Bağlam filtresi `.dockerignore` `target/`, `.cargo-home/`,
`.git/` ve doküman/script dizinlerini bağlam dışı bırakır.

## 2. Compose senaryosu (`docker-compose.yml`)

Tek servis `hermes-serve`:

- **checkpoint volume:** adlandırılmış `hermes-checkpoints` → `/workspace/.hermes`
  (kodun varsayılan `checkpoint_dir`'i `.hermes/checkpoints` olup WORKDIR'e
  görelidir). SQLite yolu tercih edilirse `HERMES_DB` env'i geçilir — kodun
  seçim sırası: `HERMES_DB` > config `checkpoint_dir`.
- **config mount:** `./hermes.toml` salt-okunur bağlanır. **Önce kopyalayın:**
  dosya yoksa Docker o isimde *dizin* oluşturur (klasik tuzak) ve mount bozulur.
- **env geçişi:** `HERMES_API_TOKEN` (auth), `HERMES_PROVIDER_*` (upstream),
  `HERMES_GLM_API_KEY` (`hermes.toml.example`'daki `api_key_env` adı). Boş
  değerler "set değil" sayılır (trim+empty filtresi), yani boş `.env` ile
  mock/çevrimdışı davranış korunur.
- **healthcheck:** `curl -fsS http://127.0.0.1:4096/healthz` (30 sn aralık,
  10 sn start_period).

```bash
cp hermes.toml.example hermes.toml   # mount tuzakını önler
docker compose up -d hermes-serve
curl http://127.0.0.1:4096/healthz   # {"ok":true} beklenir
docker compose down                  # volume korunur; silmek için down -v
```

## 3. Smoke reçetesi (loopback; harici ağ YOK)

İmaj kurulduktan sonra sırayla:

```bash
docker build -t hermes-agent:local .

# 1) Sürüm çıktısı
docker run --rm hermes-agent:local --version          # hermes 1.0.0 (profil=release) …

# 2) Offline mock turn (config'siz → mock provider)
docker run --rm hermes-agent:local run "duman görevi"  # MOCK: … + turn tamamlandı

# 3) models yüzeyi
docker run --rm hermes-agent:local models              # Sağlayıcı: mock

# 4) serve başlat-durdur (loopback smoke)
docker run --rm -d --name hermes-smoke -p 127.0.0.1:4097:4096 \
  hermes-agent:local serve --bind 0.0.0.0:4096
curl -fsS http://127.0.0.1:4097/healthz                # {"ok":true}
docker rm -f hermes-smoke

# 5) bench kısa profil (release profili raporu "release" der)
docker run --rm hermes-agent:local bench --brief
```

Aynı doğrulamaların **yerel ikili** karşılığı otomatiktir:
`crates/hermes-runtime/tests/release_smoke.rs` (§4'teki build sonrası
`cargo test -p hermes-runtime --test release_smoke`). Konteyner smoke'u
operatör tarafından yukarıdaki adımlarla koşulur; K oturumu bunu CI'a değil,
manuel reçeteye bırakmayı bilinçli seçti (daemon'u olmayan katkıcı için de
çalışabilir suit gereğiydi).

## 4. Doğrulama durumu (K oturumunda yapılanlar)

- `docker build --check .` (BuildKit söz dizimi denetimi) ve
  `docker compose config` bu oturumda **koşuldu**; çıktı temiz.
  (Docker Desktop daemon'u bu makinede çalışır durumdaydı; CLI'siz makinelerde
  aynı doğrulama elle yapılır: FROM/RUN/COPY sırası, JSON-form ENTRYPOINT/CMD,
  compose YAML girintisi.)
- **Gerçek image build koşulmadı** (bilinçli kapsam kararı): rust:1 tabanının
  indirilmesi + workspace'in konteyner içinde tam derlemesi ayrı, uzun bir
  adımdır ve K'nin offline test disiplinine (ağ erişimi gerektiren koşum)
  girmez. Yukarıdaki §3 reçetesi ilk gerçek build'i adım adım taşır.
- Windows-GNU yerel ikili konteynerle İLGİSİZDİR: imaj kendi içinde
  linux-GNU derler; yerel release smoke suit'i yalnız yerel ikiliyi dener.

## 5. Bilinen sınırlar

- `expose edilen port host loopback'ine bağlıdır` (`127.0.0.1:4096:4096`):
  LAN'dan servis etmek isteyen operator eşlemeyi bilinçli değiştirmeli ve
  `HERMES_API_TOKEN` **mutlaka** set etmelidir (dev modu auth'suzdur).
- İmaj içinde `hermes.toml.example` GLM canlı ucunu işaret eder; env'siz
  çalıştırmada `serve` mock'a düşer (config'i serve okumaz — env tabanlıdır),
  fakat `run` + config kombinasyonu canlı uca gider: anahtar env'i olmadan
  transport hatası beklenir.
- `--mount=type=cache` BuildKit ister (`DOCKER_BUILDKIT=1` eski sürümlerde);
  Docker 23+ varsayılan.
