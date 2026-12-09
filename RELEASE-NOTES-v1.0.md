# HERMES RUST — Sürüm Notları v1.0

> **Hedef sürüm:** 1.0.0 · **Tarih:** lansman günü doldurulur (şablon:
> 2026-12-XX) · **Kaynak:** [CHANGELOG.md](CHANGELOG.md) (teknik kayıt),
> [BENCHMARKS.md](BENCHMARKS.md) (ölçüm protokolü), faz panoları
> (EKSIKLER*.md), PLAN §15.
>
> Bu belge **kullanıcı diliyle** lansman özetidir; teknik satır-maddeler
> CHANGELOG'da, ölçüm protokolü BENCHMARKS'ta kalır. Bu belgedeki her sayı
> BENCHMARKS.md'deki sürümlenmiş koşum çıktısıyla birebir aynıdır; burada
> yeni sayı üretilmez. (README ve CHANGELOG'un lansman tazelemesi
> entegratördedir — bkz. `docs/launch-checklist.md`.)

## 1. Bir cümlelik özet

Hermes RUST, tek bir `hermes` ikilisinde çalışan, offline/mock modda
kutudan çıktığı gibi koşan, OpenAI-uyumlu uçlara bağlanabilen, tool'ları
politika+denetim altında çalıştıran ve birden çok sohbet platformuna
köprü kurabilen modüler bir agent çalışma ortamıdır.

## 2. Fazların özeti (kullanıcı diliyle)

### Phase 0 — Temel çizim (tasarım)

Proje; 34 crate'lik bir workspace planı, feature envanteri, modül tasarım
dokümanları ve mimari karar kayıtları (ADR 0001–0007) ile başladı. Kritik
tasarım kararı bugün de geçerli: çekirdek crate'ler hiçbir provider,
tarayıcı veya veritabanına bağlı olamaz.

### Phase 1 — Çekirdek motor

- Sağlayıcı-bağımsız mesaj modeli (`Message`/`ContentBlock`/`ToolCall`) ve
  temel trait'ler.
- OpenAI-uyumlu genel endpoint adaptörü: elle çözülen SSE ayrıştırıcı,
  akış normalizasyonu, gizli-değer maskeleme.
- Agent döngüsü (turn aşamaları, bütçe sayaçları, iptal portları).
- Tool motoru: kayıt + JSON şema doğrulama + politika motoru + denetim izi;
  yol allowlist'li dosya sistemi tool'ları; native/docker/ssh terminal
  backend'leri.
- SQLite kalıcılık, bağlam bütçesi, skills kayıt deposu (HARDLINE manifest
  doğrulama + içerik-adresli sürüm deposu), TaskDAG zamanlayıcı.
- `hermes` CLI: `run` / `serve` / `models` / `bench`.

### Phase 2 — Öğrenme ve gözlemlenebilirlik

- Learning loop iskeleti: sonuç değerlendirme → skill taslağı → dry-run
  doğrulama → **onay kapısı** (taslak onaysız depoya girmez) → geri
  alınabilir yama.
- Gözlemlenebilirlik: isimli sayaçlar, ring-buffer latency histogramları
  (p50/p95/p99), JSON snapshot, tracing kurulumu.
- Memory engine, CDP browser köprüsü, MCP client+server, provider
  routing/fallback zinciri.

### Phase 3 — Platformlar ve çoklu-agent

- Sohbet platformu adaptörleri: Telegram, Discord, Slack, Matrix, WhatsApp
  Cloud API + webhook/REST/WS kanalları; güvenilir giden mesaj hattı.
- WASM plugin host (wasmtime, `wasm` feature): yakıt + zaman aşımı + bellek
  limanı, Tool ABI v0, **deny-by-default** izin eşlemesi.
- Learning loop tamamı (küratör eşikleri, fail-closed rollback), cron
  zamanlayıcı (vixie-cron ayrıştırıcı), çoklu-agent kira gözcüsü +
  optimistic locking.
- `/v1/responses` (SSE), API anahtarı + RBAC + hız limiti; ACP iptal;
  ses backend'leri (Whisper-uyumlu STT / HTTP TTS).
- Benchmark hattı: `hermes bench` CLI + protokol; ilk ölçüm kümesi.

### Phase 4 — Üretim sağlamlaştırma

- Release-profil benchmark yenilemesi + **1 saat kesintisiz koşum**
  (aşağıda §4), provider arıza/fallback ve iptal+kurtarma profilleri,
  Python referansıyla karşılaştırma protokolü.
- Güvenlik sağlamlaştırma: **SHA-256 audit hash zinciri** (kurcalama kanıtı,
  fail-closed yazım), genişletilmiş gizli-değer maskeleme, token kotaları,
  10K-kural politika stresi, SQLite hata enjeksiyonu + crash-recovery
  testleri, 1.000-session gecikme profili.
- OTLP telemetri (protobuf pivotu, batch exporter), WASM async host köprüsü
  + gerçek wasm32 örnek plugin hattı.
- Çapraz entegrasyon: paylaşılan dosya yazmalarında CAS (kira + sürüm
  defteri), Discord Resume + Ed25519 doğrulama, e-posta adaptörü
  (SMTP/IMAP, `email` feature), idempotency.

### Phase 5 — v1.0 lansman hazırlığı (bu kampanya)

Release altyapısı (smoke suit'i, Docker paketi, imzalı paketleme betiği),
plugin SDK + çalışır örnekler, kullanıcı tutorial'ları ve config referansı,
CLI kalite kapısı (`hermes doctor`, çıkış kodu sözleşmesi, dostça hata
mesajları) ve bu lansman kiti (sürüm notları, katkı/güvenlik politikaları,
topluluk şablonları, lansman kontrol listesi).

## 3. Öne çıkan özellikler ("ne yapabilirim?")

- **Offline başla:** config dosyası olmadan `hermes run "görev"` mock
  provider'la çalışır; ağ yoktur, kurulum gerektirmez.
- **Gerçek modele geç:** `hermes.toml`'a OpenAI-uyumlu bir `base_url` yaz
  (Ollama/vLLM/OpenRouter/…); anahtarın **değerini değil adını** ver
  (`api_key_env`) — gizli değerler dosyaya/repoya girmez.
- **API sunucusu:** `hermes serve` OpenAI-uyumlu bir HTTP/SSE yüzeyi açar;
  `HERMES_API_TOKEN` set ise Bearer zorunlu moda geçer.
- **Tool'lar politika altında:** filesystem/terminal/web/code/browser
  setleri; deny-by-default politika motoru, allowlist'ler, JSONL denetim
  izi (hash zincirli zarf).
- **Kalıcılık ve kurtarma:** SQLite session/turn kayıtları, checkpoint
  yazımı ve yeniden yükleme; iptal + restart senaryoları ölçülmüştür.
- **Çoklu-agent:** TaskDAG orkestrasyonu, kira gözcüsü, optimistic locking,
  paylaşılan yazmalarda CAS.
- **Platform köprüleri:** Telegram/Discord/Slack/Matrix/WhatsApp +
  webhook/REST/WS; gelen mesajlarda idempotency.
- **Skill'ler ve öğrenme:** agentskills.io uyumlu manifest'ler, onay
  kapılı skill üretimi, geri alınabilir yamalar.
- **Plugin'ler (WASM):** Tool ABI v0, yakıt/zaman-aşımı/bellek limanları,
  deny-by-default izinler; SDK + örnek plugin'ler (Phase 5).
- **Gözlemlenebilirlik:** metrikler + p50/p95/p99 histogramlar + JSON
  snapshot; `otlp` feature ile OTel uçlarına iz/metrik taşıma.

## 4. Performans: ölçülmüş olan (yalnız protokol sayıları)

Kaynak: [BENCHMARKS.md](BENCHMARKS.md) §7 (release profili, tek makine,
offline; **v1.0.0 tek-CGU yenileme kümesi**, koşum 2026-12-09; protokol
ayrıntıları ve **bilinen sınırlar** için o belgeye bakın — özellikle §7.7):

| Ölçüm | Değer |
| --- | --- |
| Tek tool çağrısı (tam executor hattı, p50) | 0.002 ms/op |
| Toplu tool akışı | ~558.000 tool call/s |
| Toplu mesaj akışı (1.000 küçük JSON) | ~1.554.000 mesaj/s |
| Hibrit memory recall (p50) | 0.409 ms/op |
| 110 düğümlük DAG döngüsü (p50) | 0.186 ms/cycle |
| Criterion: echo tool çağrısı (medyan, bench profili) | 3.903 µs/call *(CGU16 kümesine göre yavaş — bkz. BENCHMARKS §7.2 dürüst yön notu)* |
| 1 saat kesintisiz koşum | 7.012 turn / **0 hata**; turn p50 ~2,3 ms |
| Bellek (1 saat) | working set 7,4 → 7,9 MB (+0,543 MB/saat; plato) |
| İptal gecikmesi (p50) | 0.056 ms |
| Provider timeout/fallback kurtarma | 10/10 koşum |

Yorum disiplini: sayılar mock provider/tool ile **motor masrafını** ölçer;
gerçek model gecikmesi değildir. Debug→release oranları yönelticidir;
mutlak değerler tek makineye aittir.

## 5. Bilinen sınırlar (dürüstlük listesi)

- **Python referans karşılaştırması henüz yok:** base-hermes tarafı ölçümü
  manuel koşumla gelecek; gelene kadar karşılaştırma tablosu bilinçli
  olarak boştur (BENCHMARKS §8).
- **Senaryo 9 (browser+terminal karma yük) yayımlanmadı;** senaryo 8 yalnız
  tohum ölçeğinde (hibrit retrieval) ölçülüdür; senaryo 4 profili debug
  etiketlidir.
- **Checkpoint I/O kuyruğu:** turn başına checkpoint yazımı p95/p99'un bir
  bölümünü dosya sistemi/AV etkileşimi taşır (ölçüm ortamına duyarlı).
- **Policy karar yolu O(kural)** doğrusal taramadır; çok büyük kural
  setlerinde (100K+) yeniden ölçüm gerekir.
- **Sağlayıcı düzeyi rate-limit/circuit breaker** provider crate'lerinde
  ileri iş; router fallback bugün çalışır, devre kesici yoktur.
- **Yarım-akış (half-stream) failover yapılmaz:** bağlantı ortasında kopma
  hata öğesi olarak yüzeye akar (bilinçli P0 sözleşmesi).
- **Audit zincirinin tam gücü dış ankrajla gelir:** periyodik
  `last_seq/last_hash` snapshot'ı observability arşivine alınmalıdır
  (arayüz hazır).
- **Bellek ölçümü yaklaşık üst gözedir** (süreç dışı working-set
  örnekleme; allocator-sayan yöntem kullanılmaz).
- **Geliştirme zinciri notu:** Windows'ta MSVC link.exe'siz makineler GNU
  toolchain ile çalışır (`scripts/dev-env.ps1`); CI üç işletim sistemini
  MSVC/stable ile derler.

## 6. 0.1.0 → 1.0.0 yükseltme notları

- **Config uyumluluğu:** `hermes.toml` şeması geriye dönük uyumludur —
  eksik alanlar güvenli varsayılanlara düşer, **bilinmeyen alanlar
  yoksayılır** (ileriye dönük uyumluluk). 0.1.0 config'iniz olduğu gibi
  çalışır.
- **Varsayılanlar değişmedi:** `model = "mock"` + `base_url` yoksa offline
  mock; `tools_enabled` varsayılan **kapalı**; `approval_mode` varsayılan
  `auto` (yüksek riskli çağrılarda uyarı) — güvenli mod için `deny`.
- **Davranış farkı:** 0.1.0'da yer tutucu olan `hermes serve` artık gerçek
  API sunucusudur (Axum router, `127.0.0.1:4096`, `--bind` ile
  değiştirilir). Bearer zorunluluğu için `HERMES_API_TOKEN` set edin.
- **Audit günlüğü formatı:** düz JSONL satırların yanına hash-zincirli
  zarf (`SealedAuditLog`) eklendi; iki format aynı dosyada karıştırılamaz
  (fail-closed). Mevcut düz JSONL okuma davranışı korunur.
- **Sürüm semantiği:** tüm crate'ler workspace sürümünü taşır
  (`version.workspace = true`); 1.0.0, workspace genelinde eşzamanlı
  etiketlenen ortak sürümdür. Bu noktadan sonra kamu API
  değişiklikleri SemVer'le belgelenir (0.x dönemindeki serbestilik
  sona erer).
- **Öneri:** yükseltme öncesi `cargo test --workspace` yeşil koşumu +
  checkpoint dosyalarınızın yedeği; sorunsuz geçişin doğrulandığı senaryo
  bkz. BENCHMARKS §7.4 (yeniden yükleme ölçümü).

## 7. Doküman haritası (hangi belge neyi taşır)

| Belge | Sorumluluk |
| --- | --- |
| `RELEASE-NOTES-v1.0.md` (bu belge) | kullanıcı dilli lansman özeti |
| `CHANGELOG.md` | teknik satır kaydı (faz bazlı) |
| `BENCHMARKS.md` | ölçüm protokolü + sürümlenmiş sonuçlar |
| `README.md` | lansmanda tazelenir (Durum + Features) — entegratör |
| `SECURITY.md` | ifşa süreci + güvenlik modeli |
| `CONTRIBUTING.md` | katkı akışı + geliştirme ortamı |
| `docs/launch-checklist.md` | lansman günü manuel adımları |
