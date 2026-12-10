# Configuration — `hermes.toml` referansı

> **Amaç:** `hermes` ikilisinin okuduğu yapılandırmanın **tam referansı**: her
> alanın anlamı, tipi, varsayılanı ve gerektiğinde env karşılığı. Kaynak:
> `crates/hermes-runtime/src/config.rs` (`RuntimeConfig`) ve
> `crates/hermes-runtime/src/bin/hermes.rs` — bu doküman, koddaki sözleşmenin
> yanındır; çelişki durumunda kod tek gerçektir.
>
> İlgili dokümanlar: [quickstart.md](quickstart.md) (ilk kurulum),
> [tutorial-tools.md](tutorial-tools.md) (tool setleri), [faq.md](faq.md).

---

## 1. Config dosyası nerede aranır?

`hermes` ikilisi config'i şu sırayla bulur ([`load_config`], `bin/hermes.rs`):

1. `--config <yol>` (kısa `-c`) verilmişse **o dosya zorunludur** — bulunamazsa
   hata ile çıkar.
2. Verilmemişse çalışma dizinindeki `hermes.toml` denenir.
3. Dosya yoksa **sessizce varsayılan profil** kullanılır (ilk-açılış deneyimi:
   config olmadan da `hermes run "görev"` çalışır — offline mock).

Ayrıştırma kuralları ([`RuntimeConfig::load`]):

- TOML söz dizimi; yorum satırları (`#`) serbesttir.
- **Verilmeyen alanlar varsayılanla dolar** (`#[serde(default)]`).
- **Bilinmeyen alanlar yoksayılır** — ileriye dönük uyumluluk (yeni bir alan
  eklenince eski config'ler kırılmaz).
- Ayrıştırma hatası yol bilgisiyle raporlanır:
  `config ayrıştırılamadı (<yol>): …`.

## 2. `RuntimeConfig` alanları (tam tablo)

| Alan | Tip | Varsayılan | Anlam |
| --- | --- | --- | --- |
| `model` | `String` | `"mock"` | Hedef model kimliği (upstream'deki kayıtlı ad). `mock` + `base_url` yok ⇒ offline mock provider. |
| `base_url` | `String?` | yok | OpenAI-uyumlu API kökü (örn. `http://localhost:11434/v1`). **Yoksa offline mock.** Transport bunun sonuna `/chat/completions` ekler. |
| `api_key_env` | `String?` | yok | API anahtarının okunacağı **env değişkeninin ADI** (bkz. §4). Boş/yoksa `Authorization` başlığı hiç yazılmaz. |
| `max_iterations` | `u32` | `8` | Tek turn'de en fazla model çağrısı sayısı (bütçe defteri; [tutorial-agent-loop.md](tutorial-agent-loop.md) §3). |
| `tools_enabled` | `bool` | `false` | Tool motorunu açar. **Varsayılan kapalıdır** — güvenlik disiplini (PLAN §14). |
| `workspace_root` | `yol` | `"."` | Tool'ların çalıştığı **izin kökü** (`tools_enabled = true` iken). Dizin yoksa runtime kurulumda oluşturmaya çalışır; olmazsa hata. |
| `checkpoint_dir` | `yol?` | `".hermes/checkpoints"` | Turn sonrası session snapshot'larının yazılacağı dizin (`<çalışma dizinine göre>`). |
| `system_prompt` | `String?` | yok | Sabit system prompt override'ı. Yoksa Hermes'in sabit Türkçe prefix'i kullanılır (bkz. §6). |
| `tools` | `String?` | yok | Virgülle ayrık tool set listesi (bkz. §5). Yoksa `tools_enabled = true` iken **yalnız `filesystem`**. |
| `approval_mode` | `"auto"` \| `"deny"` | `"auto"` | Onay sink seçimi (bkz. §7). |
| `[provider] kind` | tablo | yok | Profil tabanlı provider seçimi (bkz. §3). Yoksa/bilinmiyorsa generic yola düşülür. |

### 2.1 Checkpoint kapatma

`checkpoint_dir` alanı `Option<PathBuf>` olduğundan ve TOML'da **varsayılanla
dolduğundan**, tek alanla "checkpoint'i kapat" diye bir config değer yoktur:

- `HERMES_DB` env'i doluysa checkpoint **SQLite**'a yazılır (`checkpoint_dir`
  yok sayılır).
- `HERMES_DB` yoksa ve `checkpoint_dir` yazılmamışsa varsayılan
  `.hermes/checkpoints` kullanılır (dosya store).
- Store **kurulamazsa** checkpoint sessiz kapatılmaz da pasifleşmez: uyarı
  loglanır, turn sonuçları etkilenmez ve `TurnReport.checkpoint_error` alanı
  tek seferlik yazım hatalarını taşır (`uyarı: checkpoint yazılamadı: …`).

Not: kaynak tarafındaki `from_parts`/senaryo kompozisyonlarında checkpoint'i
açıkça `None` vermek mümkündür; config dosyası yüzeyinde bugün yazılabilir bir
"kapat" anahtarı yoktur (gelecek alana ayrılmış, bilinmeyen alanlar
yoksayıldığından bugün yazmak güvenli değildir — yazmayın).

## 3. `[provider] kind` — profil tabanlı provider seçimi

```toml
[provider]
kind = "openai"
```

Bilinen `kind` değerleri ilgili provider crate'inin gerçek transport'unu
kurar (profilin **kendi** `base_url` + env adı geçerli olur; config'teki
`base_url`/`api_key_env` bu yolda yok sayılır):

| `kind` | Transport | `base_url` | API anahtar env'i | Profilin varsayılan modeli |
| --- | --- | --- | --- | --- |
| `openai` | `hermes-provider-openai` | `https://api.openai.com/v1` | `OPENAI_API_KEY` | `gpt-4o-mini` |
| `anthropic` | `hermes-provider-anthropic` | `https://api.anthropic.com` | `ANTHROPIC_API_KEY` | `claude-sonnet-4-6` |
| `google` | `hermes-provider-google` (Gemini) | `https://generativelanguage.googleapis.com/v1beta` | `GEMINI_API_KEY` | `gemini-3.8-flash` |
| `ollama` | `hermes-provider-ollama` | `http://localhost:11434/v1` | — (kimlik doğrulama yok) | `qwen3.8:27b` |
| `openrouter` | `hermes-provider-openrouter` | `https://openrouter.ai/api/v1` | `OPENROUTER_API_KEY` | `anthropic/claude-sonnet-4.6` |

- **Bilinmeyen `kind`** hata DEĞİLDİR: uyarı loglanır ve generic OpenAI-uyumlu
  yola düşülür (`base_url` doluysa compatible transport, boşsa mock).
- **Model seçimi — tüm yollarda `model` açıkça yazılır:** config `model`
  alanı istekte boş kalan alana damgalanır ([`StampingGateway`]); `"mock"`
  ve boş değer damgalanmaz. Profil sabitlerindeki `default_model` (tablodaki
  son sütun) **isteklere otomatik uygulanmaz** — o alan profilin
  kimlik/yetenek yüzeyidir ve sağlayıcı crate'lerinin testlerinde
  referansdır. Dolayısıyla:
  - profil kullanıyorsanız **`model = "…"` satırını mutlaka yazın**
    (ör. `model = "gpt-4o-mini"`); yazmazsanız istek **boş model adı**
    taşır ve uç 400 döndürebilir;
  - `"mock"` (ya da boş) yalnız offline mock yolunda anlamlıdır —
    `base_url` yokken `hermes run` ağa hiç çıkmaz;
  - generic yolda `base_url` dolu + `model` yazılmamış kombinasyonu aynı
    boş-model tuzağıdır.

## 4. `api_key_env` — AD alır, DEĞER almaz

Bu sözleşme kasıtlıdır ve lansman boyunca sabittir:

```toml
# DOĞRU — env değişkeninin adı yazılır
api_key_env = "MY_PROVIDER_KEY"
```

```console
# anahtar sadece env'te yaşar; repoya/config'e girmez
export MY_PROVIDER_KEY="sk-..."        # POSIX
$env:MY_PROVIDER_KEY = "sk-..."        # PowerShell
```

```toml
# YANLIŞ — gizli değerin kendisi asla yazılmaz
api_key = "sk-..."                     # böyle bir alan tanımlı değildir
api_key_env = "sk-..."                 # değeri ad olarak yazmak boşa env aramasıdır
```

Davranış: `api_key_env` adlı env **bulunamazsa veya boşsa** `Authorization`
başlığı hiç yazılmaz (yerel uçlar — Ollama/LM Studio — için doğru davranış);
uzak uçta bu 401/403 olarak görünür. Hata mesajlarında env'in **adı** verilir,
değeri hiçbir yerde yansıtılmaz (secret redaction disiplini).

## 5. Tool setleri (`tools`)

`tools_enabled = true` iken `tools` alanı hangi setlerin kaydedileceğini seçer
([`parse_tool_sets`]):

```toml
tools_enabled = true
workspace_root = "./workspace"      # tool'ların izin kökü
tools = "filesystem,terminal"       # virgülle ayrık; boşluk toleranslı
```

| Set adı | Kaydolan tool'lar | Not |
| --- | --- | --- |
| `filesystem` | `edit_file`, `list_dir`, `read_file`, `search`, `write_file` | Varsayılan set (verilmemişse yalnız bu). |
| `terminal` | `shell` | `NativeBackend`; `code` setiyle backend + izin kökü paylaşır. |
| `web` | `web_fetch`, `web_search`, `web_crawl` | Egress **varsayılan kapalıdır**; `HERMES_WEB_DOMAINS` ile alan adı izin kümesi açılır. |
| `code` | `execute_code` | Dil şablonları `builtin_languages`; `terminal` ile aynı backend. |
| `browser` | `browser_navigate`, `browser_evaluate`, `browser_extract_text`, `browser_screenshot`, `browser_close` | CDP keşif portu; başlatma ayrıdır (bkz. §8). |

Kurallar:

- Geçerli adlar: `filesystem,terminal,web,code,browser` (`TOOL_SET_NAMES`).
- Tekrarlar giderilir (ilk geçiş sırası korunur).
- **Bilinmeyen ad fail-closed hatadır:**
  `bilinmeyen tool seti '<ad>'; geçerli adlar: …` — runtime kurulmaz.
- `tools` yazılmamışsa ⇒ `["filesystem"]` (mevcut davranış korunur).
- Boş belirtim (`tools = ""`) da yine `["filesystem"]` döner.

## 6. `system_prompt` ve varsayılan prefix

`system_prompt` yazılmazsa sabit Hermes prefix'i kullanılır
([`DEFAULT_SYSTEM_PROMPT`]):

> "Sen HERMES RUST agent'sın. Görevleri kısa, adım adım ve net yanıtlarla
> tamamla; emin olmadığında varsayım yapma, soru sor."

Bu metin prompt-cache için **bayt-stabil** prefix'tir; sürümü
(`stable_prefix_version`) yalnız kasıtlı, sanctionlı değişiklikte yükseltilir.
Kendi prompt'unuzu yazarsanız cache invariant'ını siz devralırsınız: prefix'i
sık değiştirmek prompt-cache isabetini düşürür.

## 7. `approval_mode` ve çözümleme önceliği

Onay modu üç kaynaktan gelir; öncelik sırası:

1. **CLI bayrağı** `--approval auto|deny` (tüm alt komutlarda global),
2. **env** `HERMES_APPROVAL_MODE` (`auto`/`deny`; geçersiz değer sessizce
   yutulmaz — açık hata),
3. **config** `approval_mode`,
4. varsayılan `auto`.

Davranış ([`tool_runtime.rs`]):

- `auto` ([`ConsoleAutoApprove`]): her onay isteği onaylanır; **High/Critical**
  risk sınıflı çağrılarda stderr'a uyarı basılır:
  `uyarı: '<tool>' tool'u '<risk>' risk sınıfında; onay otomatik veriliyor (--approval auto)`.
- `deny` ([`hermes_tools::DenyAll`]): tüm onay istekleri reddedilir. Ret, turn'i
  öldürmez: model `is_error` tool-result alır ve yola devam edebilir.

Risk sınıfları ve politika detayları: [tutorial-tools.md](tutorial-tools.md).

## 8. Env değişkenleri kataloğu (yalnız config dosyasında olmayanlar)

| Env | Okuyan | Anlam / varsayılan |
| --- | --- | --- |
| `HERMES_API_TOKEN` | `hermes serve` (`hermes-api`) | Set ise istemciler Bearer zorunlu; **set değilse dev modu — auth YOK**. Değer loglanmaz. |
| `HERMES_PROVIDER_BASE_URL` | `hermes serve` | Upstream OpenAI-uyumlu API kökü; varsayılan `https://api.openai.com/v1`. Serve backend seçimi: bu / `HERMES_PROVIDER_API_KEY` / `OPENAI_API_KEY`'den en az biri doluysa gerçek upstream, hiçbiri dolu değilse **offline mock** (`hermes-mock` kataloğu). |
| `HERMES_PROVIDER_API_KEY` | `hermes serve` | Upstream anahtarı (yoksa `OPENAI_API_KEY` denenir). |
| `HERMES_PROVIDER_MODELS` | `hermes serve` | `GET /v1/models` kataloğu, virgülle ayrık; boşsa katalog yok, model adı pas geçilir. |
| `HERMES_APPROVAL_MODE` | CLI | Onay modu env katmanı (`auto`/`deny`; bkz. §7). |
| `HERMES_DB` | runtime | Set ise checkpoint'ler bu SQLite dosyasına yazılır (`checkpoint:<session_id>` anahtarları). |
| `HERMES_WEB_DOMAINS` | runtime | Virgülle ayrık izinli alan adları; doluysa `DomainGate`, boşsa egress tamamen kapalı (`DenyAllGate`). |
| `HERMES_CDP_PORT` | runtime | Browser CDP keşif portu; varsayılan `9222`. Geçersiz değer açık hatadır. |
| `HERMES_BROWSER_CMD` | runtime | CDP uyumlu tarayıcı başlatma komutu; set değilse tool'lar kayıtlıdır ama süreç başlatılmaz, çağrılar keşif anında kibarca hata verir. |
| `HERMES_PLUGIN_DIR` | runtime (`hermes plugin …`) | Plugin registry dizini; boşsa `<çalışma dizini>/.hermes/plugins` kullanılır. Çok-kullanıcılı/taşınabilir kurulumlarda açıkça ayarlayın (`hermes doctor` da bu çözümlemeyi raporlar). |

Env tablosunun `serve` tarafındaki tam davranış sözleşmesi
`crates/hermes-runtime/src/serve.rs` modül dokümanındadır.

## 9. Tam örnek (yorumlu)

Aşağıdaki örnek **bu dokümana özeldir**; kök dizindeki `hermes.toml.example`
başka bir hedefi (GLM/"genel" uç) örnekler. İkisinden de kopyalayabilirsiniz,
ama ikisinin aynı dosyada birleştirilmemesine dikkat edin — TOML'da bir alan
iki kez yazılırsa son değer kazanır.

```toml
# --- model & provider ---------------------------------------------------------
# Generic OpenAI-uyumlu yol: base_url dolu + kind yok.
model = "llama3.2"                       # generic yolda model AÇIKÇA yazılır (§3)
base_url = "http://localhost:11434/v1"   # ör. yerel Ollama
api_key_env = "MY_PROVIDER_KEY"          # AD alır; değer env'te (§4)

# Profil yolu tercih ederseniz generic üçlüyü yorumda bırakın:
# [provider]
# kind = "openai"        # openai | anthropic | google | ollama | openrouter

# --- turn bütçesi -------------------------------------------------------------
max_iterations = 8                       # tek turn'de en fazla model çağrısı

# --- system prompt ------------------------------------------------------------
# system_prompt = "Projemizin test kurallarına uy."   # yoksa sabit Hermes prefix

# --- kalıcılık ---------------------------------------------------------------
# HERMES_DB set ise bu alan yok sayılır (SQLite'a yazılır).
checkpoint_dir = ".hermes/checkpoints"

# --- tools -------------------------------------------------------------------
tools_enabled = false                    # güvenlik: varsayılan kapalı
workspace_root = "."                     # tools_enabled=true iken izin kökü
# tools = "filesystem,terminal"          # geçerli adlar: filesystem,terminal,web,code,browser

# --- onay ---------------------------------------------------------------------
approval_mode = "auto"                   # auto | deny (öncelik: CLI > env > config)
```

## 10. Sık yapılan hatalar

- `api_key_env` yerine anahtarın **değerini** yazmak (§4) — gizli sızıntı
  riski + boş env araması.
- Profil (`kind`) kullanırken `base_url` yazmaya çalışmak — profil yolu
  config `base_url`'ini yok sayar; özel uca gitmek için profilsiz generic yolu
  kullanın.
- **`model` satırını hiç yazmamak** (§3) — profil/generic farkı gözetmeksizin
  istek boş model adı taşır; yalnız `base_url`'siz mock yolunda zararsızdır.
- `tools_enabled = true` yazıp `tools`'ı boş bırakmak okunabilir; ama beklenen
  setin kaybolması çoğu zaman `workspace_root`'un yanlış olmasıdır — tool'lar
  **izin kökü altında** çalışır (`..` ve kök dışı yollar reddedilir).
- `HERMES_API_TOKEN`'ı unset bırakıp serve'i ağa açmak — dev modu açık erişim
  demektir; prodüksiyonda token zorunludur ([troubleshooting.md](troubleshooting.md)).

[`load_config`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-runtime/src/bin/hermes.rs
[`RuntimeConfig::load`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-runtime/src/config.rs
[`parse_tool_sets`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-runtime/src/config.rs
[`DEFAULT_SYSTEM_PROMPT`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-runtime/src/context.rs
[`StampingGateway`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-runtime/src/gateway.rs
[`tool_runtime.rs`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-runtime/src/tool_runtime.rs
[`ConsoleAutoApprove`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-runtime/src/tool_runtime.rs
[`hermes_tools::DenyAll`]: https://github.com/eminalikonukoglu/hermes-agent-rust/blob/main/crates/hermes-tools/src/executor.rs
