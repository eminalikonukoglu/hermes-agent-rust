# Troubleshooting — yaygın sorunlar ve çözümleri

> **Biçim:** belirti → neden → çözüm. Tamamlayıcılar:
> [configuration.md](configuration.md) (alan/env referansı), [faq.md](faq.md).
> Komutlar PowerShell (Windows) örneklenir; POSIX eşdeğerleri parantez içinde.

---

## 1. Derleme / toolchain sorunları

### `link.exe bulunamadı` / linker hataları (GNU toolchain)

Bu proje Windows'ta **`stable-x86_64-pc-windows-gnu`** hedefiyle geliştirilir
(`rust-toolchain.toml`); MSVC linker'ı gerektirmez. GNU zinciri kurulu
değilse:

```console
rustup target add x86_64-pc-windows-gnu
rustup toolchain install stable-x86_64-pc-windows-gnu
```

Rustup self-contained linker bağlayamıyorsa MinGW `bin` dizinini PATH'in
başına koyun (depodaki geliştirme ortamı bu düzeni kullanır):

```powershell
$env:RUSTUP_TOOLCHAIN = "stable-x86_64-pc-windows-gnu"
$env:PATH = "<mingw64\bin>;<rustup>\toolchains\stable-x86_64-pc-windows-gnu\lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained;$env:PATH"
```

Geliştirme ortamı betiği: `scripts/dev-env.ps1` (ayrıntılar
[CONTRIBUTING.md](../CONTRIBUTING.md)).

### `cargo build` beklenmedik kadar uzun sürüyor

Release profili `lto = "thin"` + düşük `codegen-units` kullanır; tam release
link'i tek makinede dakikalar sürebilir ve LTO job'ı dış müdahaleye
(uzun süren tek rustc sürecinin sonlandırılması) karşı kırılgandır. İlk
denemede `cargo build` (debug) kullanın; benchmark/doğrulama için release
koşusunu kesintiye uğratmayın, oturum turu kapandığında uzun komutların
çıktısını pipe yerine **dosyaya** yönlendirin:

```powershell
cargo build --release *> build.log; "EXIT=$LASTEXITCODE"
Get-Content build.log -Tail 40
```

### Toolchain uyumsuzluğu: `rust-toolchain.toml` göz ardı edildi

Depo kökünde çalıştığınızdan emin olun (`rust-toolchain.toml` directory-tree
seviyesinde etkilidir). `rustup show` aktif toolchain'i yazdırır;
`stable-x86_64-pc-windows-gnu` görmelisiniz.

## 2. Çalıştırma sorunları

### `hermes run` çıktısı hep `MOCK: …` ile başlıyor

Neden: config'te `base_url` yok (ya da `hermes.toml` hiç yok) — offline mock
provider devrededir. Bu **bilinçli** davranıştır: ilk-açılış deneyimi ağ
erişimi olmadan çalışır.

Çözüm: gerçek uca geçiş — ya generic yol:

```toml
model = "llama3.2"
base_url = "http://localhost:11434/v1"
api_key_env = "MY_PROVIDER_KEY"
```

ya profil yolu (`[provider] kind = "openai"` vb. — tablo:
[configuration.md](configuration.md) §3). Mock'lu çıktı şu biçimdedir ve
turn'in sağlıklı kapandığını gösterir:

```text
Hermes çalışıyor (sağlayıcı: mock)
…
Kullanım: giriş 10 token, çıkış 8 token
```

### Upstream 401/403 dönüyor

`api_key_env` **ad** alır, değer almaz (sözleşme). En sık hatalar:

- env değişkeni hiç set edilmemiş ya da ad yazım hatalı — env'in adını
  değil değerini config'e yazmak da aynı sonucu verir.
- env değeri boş/boşluk — boş env, "Authorization yazma" davranışına düşer
  (yerel uçlar için doğrudur; uzak uçta 401 olur).

Doğrulama:

```powershell
$env:MY_PROVIDER_KEY = "sk-..."   # anahtar yalnız env'te
hermes models                     # aktif yüzeyi raporlar
```

### `hermes serve` portu çakışıyor (`Address already in use`)

Varsayılan adres `127.0.0.1:4096`'dır; bu portu başka bir sürek
(kullanıyorsanız yerel araçlarınız) tutuyorsa farklı bir bind verin:

```console
hermes serve --bind 127.0.0.1:4097
```

Serve'i ağa açacaksanız `HERMES_API_TOKEN` set edin — set edilmediğinde
sunucu **dev modu (auth YOK)** ile çalışır ve bunu başlangıç raporunda
yazar.

### `config okunamadı (<yol>): …` / `config ayrıştırılamadı (<yol>): …`

`--config` (veya `-c`) **verildiyse dosya zorunludur** — bulunamazsa yukarıdaki
biçimde hata verir. `--config` verilmediğinde çalışma dizinindeki
`hermes.toml` denenir; **yoksa hata değil**, varsayılan profil (offline mock)
kullanılır. Ayrıştırma hatasında (`config ayrıştırılamadı …`) TOML söz
dizimini kontrol edin; bilinmeyen alanlar hata değildir (yoksayılır).

### `hermes serve` mock modunda kalıyor

Serve backend seçimi **yalnız env'e** bakar (config dosyasını okumaz):
`HERMES_PROVIDER_BASE_URL` / `HERMES_PROVIDER_API_KEY` / `OPENAI_API_KEY`
üçünden en az biri doluysa gerçek upstream, hiçbiri dolu değilse offline
mock (`hermes-mock` kataloğu). Başlangıç raporu `Backend:` satırıyla seçimi
yazar.

### Tool seti hatası: `bilinmeyen tool seti '…'`

Geçerli adlar: `filesystem,terminal,web,code,browser`. Config'deki `tools`
değeri ve `--tools` bayrağı virgülle ayrık bu adları bekler; bilinmeyen ad
fail-closed hatadır (runtime kurulmaz).

### `CDP tarayıcısı başlatılamadı (HERMES_BROWSER_CMD)`

`browser` seti seçiliyse `hermes run` başlangıcında CDP uyumlu tarayıcıyı
hazırlar. Çözümler: `HERMES_BROWSER_CMD`'yi (Chrome/Chromium yolunu) doğru
verin; `HERMES_CDP_PORT`'un (varsayılan 9222) gerçekten açık olduğundan emin
olun; tarayıcı istemiyorsanız `browser` setini listeden çıkarın.

### Web tool'ları hep reddediyor

Web egress **deny-by-default**'tır: `HERMES_WEB_DOMAINS` boşsa tüm ağ
çıkışı kapalıdır. İzin kümesi operatör yapılandırmasıyla açılır
(virgülle ayrık alan adları):

```powershell
$env:HERMES_WEB_DOMAINS = "docs.rust-lang.org,crates.io"
```

## 3. Kalıcılık sorunları

### `uyarı: checkpoint yazılamadı: …`

Turn sonucunu bozmaz (`TurnReport.checkpoint_error`), ama kayıt
düşüyordur. Sık nedenler:

- `checkpoint_dir` (varsayılan `.hermes/checkpoints`) **yazılabilir değil**
  (okunur kaynak ağacı, salt-okunur volume) → config'te yazılabilir bir
  dizine alın.
- `HERMES_DB` set ama SQLite dosyası açılamıyor (yol/dizin hakkı).

Store kurulamadığında checkpoint **kapatılır ve uyarı loglanır**; turn'ler
aksamadan devam eder.

### Checkpoint dosyaları kilitleniyor / `denied`

Windows'ta aynı dizini başka bir hermes süreci/AV tarayıcı tutuyor olabilir.
Checkpoints dizinini AV dışlama listenize ekleyin; iki süreci aynı session
id ile koşturmayın (upsert davranışı aynı anahtara yazar; son yazan kalır).

## 4. Multi-agent / plugin sorunları

### `plan geçersiz: …` (OrchestratorError::InvalidPlan)

Duplicate adım id, bilinmeyen `depends_on` girdisi veya döngü — geçersiz
plan **hiç yarı yolda bırakılmaz**, tüm plan reddedilir. DAG'i düzeltin;
`SubagentSpec::id` değerlerinin benzersiz olduğunu ve her bağımlılığın planda
tanımlı olduğunu kontrol edin.

### `kira kaybedildi: <anahtar>` (SharedWriteError::LeaseLost)

Kira TTL'i doldu ve anahtar başkasına geçti ya da bırakıldı. Çözüm akışı:
kaynağı yeniden okuyun, yeniden kira alın (`SharedWriteGate::acquire`),
yazmayı tekrarlayın. Uzun çağrılarda `LeaseKeeper` otomatik yenileme yapar;
TTL'i iş yükünüze göre ayarlayın (varsayılan 30 s, heartbeat 15 s).

### `çakışma: … (beklenen sürüm X, gerçek Y)` (ConflictDetected)

Optimistic locking beklendiği gibi çalıştı: yazım anında kaynak başkası
tarafından değişmiş. Defter değişmedi (hiçbir şey yazılmadı sayılır);
kaynağı yeniden okuyup yazmayı tekrarlayın.

### `plugin bulunamadı: '…'` / `plugin zaten kurulu: '…'`

Registry dizini (`<ad>.toml` dosyaları) ve adlar: kurulum `Installer`
akışıyla doğrulanır (bkz. [tutorial-plugins.md](tutorial-plugins.md) §3).
Aynı ad ikinci kez kurulacaksa önce `remove` ya da `overwrite=true`.

### `WasmError::MissingImport` / `FuelExhausted` / `MemoryLimit` / `Timeout`

- `MissingImport`: misafir, manifest'inizde izin verilmeyen bir import
  beyan ediyor (`hermes:net.request` ↔ `network`, `hermes:fs.access` ↔
  `filesystem`). Ya izni manifest'e ekleyin ya import'u kaldırın — izinsiz
  modül yükleme anında reddedilir (fail-closed).
- `FuelExhausted`/`Timeout`/`MemoryLimit`: plugin gerçek limitine çarptı
  (varsayılanlar: 100M instruction, 5 sn, 16 MiB). Misafiri hafifletin ya
  da `WasmLimits` ile sınırı artırın — aşım asla sessiz kırpılmaz.

---

Hâlâ takıldıysanız: `hermes doctor` ortamı **çevrimdışı** tanılar (ağ
erişimi YAPMAZ): sürüm/OS, config bulunurluğu+şeması, model/base_url,
`api_key_env`'in adlı env'i tanımlı mı (değer ASLA basılmaz), checkpoint
dizini yazılabilirliği, `HERMES_APPROVAL_MODE` / `HERMES_CDP_PORT`
geçerliliği. Her kalem `[OK]/[UYARI]/[HATA]` imiyle basılır ve doctor'ın
exit kodu en kötü HATA kalemidir. Config'siz koşum (boş dizinde gerçek
çıktı; sürüm satırı release derlemeden, debug derlemede `profil=debug`
yazar):

```text
hermes doctor — çevrimdışı ortam tanılama
[OK]    surum: hermes 1.0.0 (profil=release) — os=windows arch=x86_64 family=windows
[UYARI] config: hermes.toml bulunamadı — varsayılan (mock/offline) profil; örnek: hermes.toml.example, rehber: docs/quickstart.md
[OK]    model: model=mock
[OK]    base_url: yok — offline mock provider
[OK]    api_key_env: yok (kimlik doğrulamasız/mock uç)
[OK]    checkpoint: dizin yazılabilir: .hermes/checkpoints
[OK]    onay-modu: HERMES_APPROVAL_MODE tanımlı değil (auto)
[OK]    cdp-port: HERMES_CDP_PORT tanımlı değil
Özet: 7 tamam, 1 uyarı, 0 hata → exit kodu 0
```

Sorununuzu raporlarken `hermes doctor` çıktısını ekleyin; gerektiğinde
`hermes models` ve `hermes --help` çıktıları da yardımcı olur.
