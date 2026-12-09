# Quickstart — 5 dakikada ilk agent

> **Hedef:** `hermes` ikilisini kurun, ilk agent turn'ünü **ağ erişimi
> olmadan** koşun, API sunucusunu doğrulayın ve (isterseniz) gerçek bir
> OpenAI-uyumlu uca bağlanın. Komutlar PowerShell (Windows) örneklenir;
> POSIX eşdeğerleri parantez içindedir.
>
> Bu doküman koddaki davranışın birebir tarifidir; alan referansı için
> [configuration.md](configuration.md), döngünün derinlemesine anlatımı için
> [tutorial-agent-loop.md](tutorial-agent-loop.md).

---

## 0. Gereksinimler

- **Rust stable** (proje `rust-toolchain.toml` ile
  `stable-x86_64-pc-windows-gnu` hedefini seçer; GNU zinciri kurulu değilse
  `rustup toolchain install stable-x86_64-pc-windows-gnu`).
- Git. Ağ erişimi yalnız ilk `cargo` indirmesi için gereklidir; agent
  koşuları offline'dır.

## 1. Kurulum (kaynaktan)

```console
git clone https://github.com/eminalikonukoglu/hermes-agent-rust.git
cd hermes-agent-rust
cargo build --release
```

Tek binary üretilir: `target\release\hermes.exe`
(POSIX: `target/release/hermes`). İsterseniz PATH'e ekleyin:

```powershell
$env:PATH = "$PWD\target\release;$env:PATH"
hermes --version
```

> Hazır binary/zip paketleri (`packaging/windows/`) release sürecinin
> parçasıdır; v1.0'a dek kaynak kurulum referans yoldur.

## 2. İlk koşu — config'siz bile çalışır

Config dosyası **zorunlu değildir**: `hermes.toml` bulunamazsa varsayılan
profil devreye girer — offline mock provider. Bu bilinçli bir ilk-açılış
kararıdır: ilk koşunuz ağ erişimi olmadan tam bir agent turn'idir.

```console
hermes run "Bildirimi derle"
```

Gerçek çıktı (mock provider, `max_iterations = 8`):

```text
Hermes çalışıyor (sağlayıcı: mock)
Plan: 1 adım
  1. Bildirimi derle [action]
==> faz: idle -> preparing
==> faz: preparing -> awaiting_model
==> faz: awaiting_model -> finalizing
==> faz: finalizing -> completed
==> turn tamamlandı
Yanıt:
  MOCK: Bildirimi derle
Kullanım: giriş 10 token, çıkış 8 token
```

> Config'siz koşumda yukarıdaki stdout'a ek olarak stderr'a üç satırlık
> ilk-açılış notu basılır (`not: 'hermes.toml' bulunamadı — varsayılan
> (mock/offline) profil kullanılıyor.` + `hermes.toml.example` /
> `docs/quickstart.md` / `hermes doctor` yönlendirmesi); stdout temiz kalır.

Bunun anlamı:

- `Plan: …` — heuristic planner görevi adımlara ayırdı; tek cümlelik görev
  tek adımdır (adım türleri: `action`/`research`/`verification`).
- `==> faz: …` — [`TurnPhase`] state makinesinin gözlemlenen geçişleri
  (event akışı; [tutorial-agent-loop.md](tutorial-agent-loop.md) §2–3).
- `MOCK: …` — mock provider'ın yankı yanıtı; sağlayıcı mock'tur.
- Turn sonunda session snapshot'ı `.hermes/checkpoints/cli-<uuid>.json`
  altına yazılır.

## 3. Tool'ları açın (isteğe bağlı)

Tool'lar varsayılan **kapalıdır**. İlk tool denemesi:

```console
hermes run "workspace dizinine merhaba.txt yaz, içinde 'selam dünya' olsun" --tools filesystem
```

`--tools` (global bayrak) verildiğinde tool motoru zorunlu açılır. Geçerli
setler: `filesystem,terminal,web,code,browser` (ayrıntılar ve risk/onay
politikası: [tutorial-tools.md](tutorial-tools.md)). `--approval deny` ile
tamamen kapalı bir "yeni başlayan" modu da mümkündür:

```console
hermes run "riskli bir şey yapma" --tools filesystem,terminal --approval deny
```

## 4. İlk config dosyası

İki iyi başlangıç yolu var; ikisi de repodaki örneklerle hizalıdır:

**a) Hiçbir şey yazmayın** — varsayılan profil offline mock'tur (yukarıdaki
§2 zaten bunu kullanır).

**b) Kendi `hermes.toml`'unuzu yazın** — minimal, yorumlu örnek:

```toml
# Offline mock: base_url yazmayın; hermes run ağ erişimi olmadan çalışır.
model = "mock"
max_iterations = 8

# Tool'ları (isterseniz) açın:
# tools_enabled = true
# workspace_root = "."
# tools = "filesystem,terminal"

# Checkpoint dizini (varsayılan .hermes/checkpoints):
# checkpoint_dir = ".hermes/checkpoints"
```

Çalıştırma sırasında config belirtmek: `--config yol/hermes.toml` (verilirse
dosya **zorunludur**); aksi hâlde çalışma dizinindeki `hermes.toml`
aranır.

**c) OpenAI-uyumlu gerçek uca geçiş** — depo kökündeki `hermes.toml.example`
**mock varsayılanlı** bağımsız bir örnektir: aktif profil offline mock'tur,
gerçek modele geçiş satırları yorumda bekler. Kopyalayıp geçiş bloklarından
birini açın (yerel Ollama için `api_key_env` satırını tamamen silin;
anahtarlı uzak uçta env adını yazın):

```toml
model = "gpt-4o-mini"
base_url = "https://api.openai.com/v1"
api_key_env = "OPENAI_API_KEY"   # ANAHTARIN DEĞİL, ENV ADININ yazıldığı yer
```

```powershell
$env:OPENAI_API_KEY = "sk-..."       # anahtar yalnız env'te yaşar; repoya girmez
hermes run "İlk gerçek turn"
```

`api_key_env` **ad alır, değer almaz** — gizli değerler asla config'e/repoya
girmez (sözleşmenin tam metni: [configuration.md](configuration.md) §4).

`hermes models` aktif yüzeyi doğrular:

```text
Model:          gpt-4o-mini
Sağlayıcı:      openai
Uç nokta:       https://api.openai.com/v1
Maks. iterasyon: 8
Onay modu:      Auto
Tool'lar:       kapalı (hermes.toml: tools_enabled = true)
Yetenekler:     tool_calling=true, streaming_tool_calls=true, …
```

(config mock + tool kapalıyken `Sağlayıcı: mock` ve `Uç nokta: (mock —
offline)` görürsünüz.)

## 5. `serve`: OpenAI-uyumlu API'yi açın

```console
hermes serve
```

```text
Hermes API hazır: http://127.0.0.1:4096
  Backend: Mock
  Auth:    dev modu — auth YOK (güvenli mod için HERMES_API_TOKEN set edin)
  Uçlar:   POST /v1/chat/completions · GET /v1/models · GET /healthz
```

Doğrulama (ayrı bir terminalde):

```powershell
Invoke-RestMethod http://127.0.0.1:4096/healthz          # @{ ok = True }

Invoke-RestMethod http://127.0.0.1:4096/v1/models        # katalog: hermes-mock

$body = @{
  model    = "hermes-mock"
  messages = @(@{ role = "user"; content = "selam" })
} | ConvertTo-Json -Depth 5
Invoke-RestMethod -Uri "http://127.0.0.1:4096/v1/chat/completions" `
  -Method Post -ContentType "application/json" -Body $body
# OpenAI-uyumlu chat.completion gövdesi; mock backend "MOCK: selam" yanıtlar
```

(POSIX eşdeğeri: `curl http://127.0.0.1:4096/healthz` ve
`curl -d '{"model":"hermes-mock","messages":[{"role":"user","content":"selam"}]}' http://127.0.0.1:4096/v1/chat/completions`.)

Notlar:

- Port çakışırsa `--bind 127.0.0.1:4097` ile değiştirin.
- Serve backend seçimi **env tabanlıdır** (config dosyasını okumaz):
  `HERMES_PROVIDER_BASE_URL` / `HERMES_PROVIDER_API_KEY` / `OPENAI_API_KEY`
  set ise gerçek upstream, değilse mock. Üretimde `HERMES_API_TOKEN` set
  edin — aksi hâlde sunucu auth'suz dev modunda açılır.
- Ayrıca `/v1/responses` (Responses API, RBAC anahtar modu ile) mevcuttur;
  router tablosu `crates/hermes-api/src/server.rs` dokümanındadır.

## 6. Doğrulama listesi

| Kontrol | Beklenen |
| --- | --- |
| `hermes --version` | `hermes 1.0.0 (profil=release)`; `HERMES_BUILD_COMMIT`/`HERMES_BUILD_DATE` set ise commit/tarih eklenir |
| `hermes run "…" (config yok)` | `sağlayıcı: mock`, turn tamamlanır, `.hermes/checkpoints/` oluşur |
| `hermes run "…" --tools filesystem` | `ToolCallStarted/Finished` event satırları; dosya `workspace_root` altında |
| `hermes models` | Model/Sağlayıcı/Uç nokta/Yetenekler raporu |
| `hermes doctor` (config'siz) | her kalem `[OK]/[UYARI]`; `hermes.toml bulunamadı` uyarısı, exit kodu 0 |
| `hermes serve` + `GET /healthz` | `{"ok": true}` |
| `hermes bench --brief` | Klasik beş senaryonun kısa profili (JSON/markdown çıktı seçenekli) |

## 7. Sonraki adımlar

- Turn döngüsü, bütçe ve iptal: [tutorial-agent-loop.md](tutorial-agent-loop.md)
- Tool politikası/audit/paylaşımlı yazma: [tutorial-tools.md](tutorial-tools.md)
- Çoklu agent orkestrasyonu: [tutorial-multiagent.md](tutorial-multiagent.md)
- Plugin geliştirme: [tutorial-plugins.md](tutorial-plugins.md)
- Tam config referansı: [configuration.md](configuration.md)
- Sorun giderme: [troubleshooting.md](troubleshooting.md) · SSS:
  [faq.md](faq.md)
