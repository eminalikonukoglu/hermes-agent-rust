# FAQ — Sık sorulan sorular

> Terimler Türkçe konuşma dilinde karşılığıyla geçer; ayrıntılar ilgili
> dokümanlarda. Plan/vizyon: [PLAN.md](../PLAN.md) · mimari:
> [ARCHITECTURE.md](../ARCHITECTURE.md) · yol haritası: [ROADMAP.md](../ROADMAP.md).

**Neden Rust? Python Hermes zaten var.**
Hermes'in davranış sözleşmesi (`base-hermes/` referans kod tabanı) korunarak
native Rust'ta yeniden yazılıyor: tek binary, modüler monolith — her sistem
ayrı crate, her crate bağımsız test edilebilir; çekirdek hiçbir provider/
browser/veritabanına bağlı değildir. Amaç performans ve dağıtım sadeliğidir;
"X kat hızlı" iddiası yalnız ölçülüp BENCHMARKS.md protokolüyle yayınlanır
(ölçüsüz iddia yasağı).

**Offline (ağsız) çalışabilir mi?**
Evet — bilinçli tasarım kararı. Config'te `base_url` yoksa offline mock
provider devrededir: `hermes run` ağ erişimi olmadan tam turn koşar
(`MOCK: …` yanıtları). `hermes serve` de upstream env'leri set değilse
mock backend ile açılır. Benchmark ve test altyapısının tamamı offline'dır.

**Hangi modeller/sağlayıcılar destekleniyor?**
OpenAI-uyumlu her uç generic yoldan çalışır (`base_url` + `model` +
`api_key_env`). Bilinen profiller: `openai`, `anthropic`, `google` (Gemini),
`ollama`, `openrouter` — tablo ve env adları:
[configuration.md](configuration.md) §3. Provider hata taksonomisi
(Network/Server/Timeout/…) ve fallback zinciri provider engine'de uygulanır
(senaryo 7 ölçümleri BENCHMARKS.md §7.3'te).

**Tool'lar neden varsayılan kapalı?**
Güvenlik disiplini (PLAN §14): tool motoru `tools_enabled = true` (ya da
`--tools …` bayrağı) ile açılır; tool'lar `workspace_root` izin kökü
altında çalışır. Web egress'i deny-by-default'tur, onay politikası
risk-sınıfı tablolu ve audit katmanı ham girdiyi asla yazmaz. Ayrıntılar:
[tutorial-tools.md](tutorial-tools.md).

**Onay (approval) akışı nasıl çalışır?**
Üç karar: `Allow` / `RequireApproval` / `Deny`. Onay gereken çağrılar sink'e
gider; CLI iki yerleşik sink sunar: `--approval auto` (her istek onaylanır,
High/Critical'da uyarı basılır) ve `--approval deny` (her istek reddedilir).
Öncelik: CLI > `HERMES_APPROVAL_MODE` env > config > `auto`.

**Agent'lar birbirinin üstüne yazarsa?**
İki katman: kaynak başına **exclusive kira** (ClaimRegistry) + **optimistic
locking** (sürüm CAS'ı). Çakışma model-dostu hata mesajıyla döner
("yeniden okuyup tekrarlayın"); hiçbir yazım sessiz ezmez. Orkestratörde
kira gözcüsü 3 eksik heartbeat (~45 s) sonunda kirayı geri kazanır.
[tutorial-multiagent.md](tutorial-multiagent.md) §4–5.

**Checkpoint'ler nereye yazılır? Nasıl geri yüklenir?**
Varsayılan `.hermes/checkpoints/<session>.json`; `HERMES_DB` set edilirse
SQLite'a (`checkpoint:<session_id>` anahtarı). Yazım turn sonunda
best-effort'tur — hatası turn'i bozmaz. Geri yükleme kütüphane yüzeyinden
(`CheckpointStore::load`); CLI'da otomatik resume yoktur.
[tutorial-agent-loop.md](tutorial-agent-loop.md) §7.

**Plugin'ler nasıl izole edilir?**
Üç katman: manifest beyanı (`[permissions] network/filesystem`), WASM
sandbox'ı (fuel/epoch/bellek limitleri; izinsiz import yükleme anında
reddedilir), ve politika motoru + onay kapıları. `HostBridge` varsayılanı
her şeyi reddeder — manifest izni tek başına dış etki açmaz.
[tutorial-plugins.md](tutorial-plugins.md); ADR 0004.

**Ölçümleri nasıl tekrar üretirim?**
`hermes bench` (klasik beş senaryo), `--brief` (CI ölçeği), `--longrun`
(senaryo 6), `--fault` (senaryo 7), `--cancel` (senaryo 10), `--compare
RUST.json PYTHON.json` (karşılaştırma protokolü okuyucusu). Protokol
koşulları, yüzdelik yöntemi ve ham veri disiplini: BENCHMARKS.md §1–4;
küratörlü raporlar docs/16'da.

**Eşzamanlılık limiti nedir?**
Orkestrasyon politikasında `max_concurrency` (varsayılan 4, adım başına
`Semaphore`) + runtime-genel `global_gate` kapısı; v0'da delegation
derinliği 1'dir (subagent-in-subagent yasak). Senaryo 2/3 ölçekleri
(10 paralel agent) release koşusunda ~438K tool call/s toplu akış
gösterir (BENCHMARKS.md §7.1).

**Katkıda bulunmak istiyorum.**
[CONTRIBUTING.md](../CONTRIBUTING.md) — geliştirme ortamı (`scripts/dev-env.ps1`,
GNU toolchain), test/clippy/fmt kuralları, commit formatı
(`phase<N>(<harf>):`). Güvenlik açıkları için: [SECURITY.md](../SECURITY.md)
(yapılmadıysa sorumlu ifşa süreci repo kökündedir).

**Lisans?**
MIT — [LICENSE](../LICENSE).
