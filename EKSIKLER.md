# HERMES RUST — Eksikler Panosu (Phase 3 Kampanyası)

> **Tarih:** 2026-12-07 — **DURUM: KAMPANYA TAMAMLANDI (2026-12-08)**
> **Sonuç:** 5/5 iş akışı tamamlandı (A: 11/11, B: 8/8, C: 8/8, D: 8/8, E: 10/10);
> 5 dal main'e merge'li; bölüm testleri yeşil ve main'de doğrulandı.
> **Kaynak:** [PLAN.md](PLAN.md) §15/§22, [ROADMAP.md](ROADMAP.md), README Durum, [BENCHMARKS.md](BENCHMARKS.md) (TBD), kod taraması (stub kalıntıları).
> **Başlangıç durumu:** Phase 2 + ajan turu entegrasyonu main'de; workspace **~1200 test yeşil**. Kalan eksikler 5 iş akışına (A–E) bölündü; her biri paralel worktree/branch'te yürütüldü.

## Kurallar (kampanya konvansiyonu)

- Her agent **yalnız kendi crate'lerine** dokunur; `Cargo.toml` (kök), `Cargo.lock` birleşim kararları entegratörde kalır. Yeni bağımlılıklar **crate-local** `Cargo.toml` pin'ine yazılır.
- `base-hermes/` salt-okunurdur. `PLAN.md`, `ROADMAP.md`, `README.md`, `CHANGELOG.md` agent'lar tarafından düzenlenmez (entegratör günceller). `.github/`'a dokunulmaz.
- Her madde: implementasyon + **offline test** (`cargo test -p <crate>` yeşil) + `cargo clippy -p <crate> --all-targets -- -D warnings` temiz + `cargo fmt -p <crate>` + kendi branch'ine anlamlı commit (`phase3(<harf>): ...`).
- Tasarım kaynakları önce okunur: ilgili `docs/<n>-*.md` + `docs/adr/`. Karar gerektiren noktalar doc'lara dayanır; karar notu commit mesajına yazılır.
- Maddeler sırayla, durup soru sormadan yürütülür; kendi bölümündeki kutucuklar tamamlanınca işaretlenir.
- Benchmark'sız performans iddiası yok (PLAN §21.5); kod içi yorumlar Türkçe, mevcut üslupla.

---

## A — Gateway platform adaptörleri (`phase3/a-gateway`)

**Sahip crate'ler:** `hermes-gateway`

- [x] `docs/10-adapters.md` gateway bölümü + mevcut `adapter.rs`/`router.rs`/`delivery.rs` sözleşmelerini oku; boşluk listesi çıkar
- [x] Ortak platform adapter iskeleti: HTTP webhook inbound/outbound, session routing, identity resolution, message normalization (platform → `GatewayMessage`)
- [x] **Telegram** adapter (Bot API; webhook + long-poll; feature `telegram`)
- [x] **Discord** adapter (events/webhook; feature `discord`)
- [x] **Slack** adapter (Events API; feature `slack`)
- [x] **Matrix** adapter (client-server API; feature `matrix`)
- [x] **WhatsApp Cloud API** adapter (feature `whatsapp`)
- [x] Webhook + REST + WebSocket kanalları (core, feature'sız)
- [x] Platform başına rate limit + retry/delivery tracking entegrasyonu (`rate_limit.rs`, `reliable.rs`)
- [x] Her adapter için offline test: fake transport (wiremock/fake WS) + message normalization golden'ları
- [x] SDK yok: platform client'ları `reqwest` + serde ile elle; feature başına crate-local pin

## B — WASM plugin host (`phase3/b-wasm`)

**Sahip crate'ler:** `hermes-plugins`

- [x] `docs/adr/0004-plugin-isolation-wasm-os-sandbox.md` + `wasm.rs` yol haritası yorumlarını oku
- [x] WASM motoru seçimi: `wasmtime` (feature `wasm`, crate-local pin). Windows-GNU'da derlenmiyorsa `wasmi` (yorumlanan, saf Rust) fallback'i — kararı ve gerekçesini `wasm.rs` modül doc'una yaz
- [x] `WasmPluginHost`: yükleme, fuel/instruction limit, zaman aşımı, bellek limiti
- [x] Host fonksiyon seti: tool çağrı sözleşmesi (serialize request/response), manifest `permissions` → host import'ları **deny-by-default** eşlemesi
- [x] Güvenlik: ağ/dosya erişimi varsayılan yok; sadece açık izinli host call'lar; untrusted kod için OS-level izolasyon notu (ADR 0004)
- [x] Örnek WASM plugin test fixture'ı (wat/küçük wasm) + compat testleri (PLAN §12 "compatibility test suite" tohumu)
- [x] Fail-closed: süre/aşım, trap ve desteklenmeyen durumların ayrı hata türleri
- [x] `wasm` feature kapalıyken mevcut stub davranışı korunur (geriye uyumlu test)

## C — Learning loop tamamı + Scheduler cron (`phase3/c-learning-cron`)

**Sahip crate'ler:** `hermes-learning`, `hermes-scheduler`

- [x] `docs/08-skills-learning.md` oku: review fork, curator, rollback bölümleri
- [x] **Review fork:** skill draft için izole review agent sözleşmesi (fork, değerlendirme çıktısı, veto/passes kaydı)
- [x] **Curator:** yinelenen/çakışan skill'leri birleştirme, deprecated işaretleme, sürüm promosyon kuralları (§8 "otomatik değişiklik sınırlı ve denetlenebilir")
- [x] Skill lifecycle yönetimi API'si (onay/promosyon/rollback — gerçek CLI bağlantısı entegratörde; crate içinde trait/builder yeter)
- [x] Rollback/restore tam akış testleri (**fail-closed**: blob eksik → kısmi geri alma yok)
- [x] `hermes-scheduler`: **cron** ifadesi parser + sonraki-çalışma hesabı (standart 5 alan + `@daily`/`@hourly`/`@weekly`)
- [x] Cron job store + tetik → TaskDAG köprüsü; event-driven tetik kayıt API'si (dosya/webhook sinyalleri)
- [x] Saat testleri `hermes-testing::clock` ile deterministik; DST/gece yarısı/29 Şubat kenar durumları

## D — Multi-agent ileri + API/ACP derinleştirme (`phase3/d-multiapi`)

**Sahip crate'ler:** `hermes-multiagent`, `hermes-api`, `hermes-acp`

- [x] `docs/09-multi-agent.md` §8/§11 + `docs/adr/0007` oku
- [x] `ClaimRegistry::renew` + heartbeat watchdog (3 eksik heartbeat ≈ 45 s → lease düşer, node `ready` kuyruğuna döner) testleriyle
- [x] Conflict resolution: aynı dosya/kayda eşzamanlı yazma → **optimistic locking** (PLAN §9 kuralı)
- [x] Per-agent token bütçesi enforcement + concurrency limit + max depth testleri
- [x] `hermes-api`: `/v1/responses` (SSE streaming) endpoint + `tool_choice`/`usage` muhasebesi
- [x] `hermes-api`: API key → scope RBAC modeli (PLAN §14) + key başına rate limit
- [x] `hermes-acp`: `agent.rs`'i gerçek `hermes-agent` loop'una bağlama (session aç → prompt → stream → stop), bridge testleriyle
- [x] OpenAI wire uyumluluk golden testlerini genişlet (hata zarfları, SSE çerçeve biçimi)

## E — Voice backend'leri + İlk benchmark raporu (`phase3/e-bench-voice`)

**Sahip crate'ler:** `hermes-voice`, `hermes-runtime` (bench + CLI), `benches` (crate içi)

- [x] `docs/10-adapters.md` voice bölümünü oku; mevcut `stt.rs`/`tts.rs`/`pipeline.rs` sözleşmelerini incele *(dosyada voice bölümü yoktu; §3 ortak adaptör kalıbı + docs/01 §3.15 sözleşmeleri esas alındı)*
- [x] STT backend trait'i netleştir; **Whisper-uyumlu HTTP backend** (feature `stt-http`, crate-local pin) + mock varsayılan kalır *(http_stt.rs: OpenAI `/v1/audio/transcriptions` multipart; 9 wiremock testi; akış = feed biriktir, finish'te tek POST — Phase 4 SSE hook'u belgeli)*
- [x] TTS: gerçek backend trait'i + PCM/WAV çıktı doğrulama (`wav.rs`); mock default *(http_tts.rs: `/v1/audio/speech` JSON→wav|pcm; validate.rs: validate_frame/validate_wav_bytes/roundtrip + ValidatedTts dekoratörü; 17 test)*
- [x] Streaming pipeline: chunked audio giriş/çıkış, kesinti/iptal davranışı *(pipeline.rs `run_streaming` (Arc<Self>): mpsc giriş, parçalı TTS çıkışı, CancellationToken biased seçim, tüketici erken çıkışı nazik kesinti; 8 akış testi)*
- [x] **Criterion bench'leri** `hermes-runtime/benches/` altında (kök Cargo.toml dokunmadan, crate-local `[dev-dependencies]`): tool dispatch, queue throughput, memory recall, DAG orchestration — PLAN §13 senaryo 1–5 ilk küme *(4 [[bench]] hedefi + src/bench.rs ortak ops; criterion 0.5 dev-dep)*
- [x] Ölçüm protokolü: p50/p95/p99 + çalışma ortamı notu (aynı makine/toolchain); ortalama tek başına yayınlanmaz *(nearest-rank, hermes-observability histogram fasadıyla aynı yöntem; BenchMeta ortam/profil/tarih taşır)*
- [x] `BENCHMARKS.md`'yi gerçek ölçümlerle doldur (TBD'ler kalksın; iddia yok, sayı var) *(§5: gerçek p50/p95/p99 + throughput; ham veri `crates/hermes-runtime/benches/data/phase3-e-bench-report.json`; Python referansı "ölçülmedi")*
- [x] `hermes` CLI: `bench` alt komutu (JSON + markdown rapor üretir) *(--json/--markdown dosya yolları + --brief CI ölçeği; 3 e2e test: tests/cli.rs)*
- [x] PLAN §22 Gün 7 kapanışı: "İlk benchmark raporu" maddesini kapat; "İlk agent task" için kanıt referansı (CLI e2e testi) ekle *(kanıt: `hermes bench` alt komutu + tests/cli.rs e2e koşuları + benches/data/ raporu; PLAN.md güncellemesi entegratöre not — bu iş akışında PLAN.md dokunulamaz)*

---

## Entegrasyon (entegratör yapar) — TAMAMLANDI (2026-12-08)

- Merge sırası: A (`84a9f31`) → B (`a8a41b5`) → C (`0cf6e4c`) → D (`686c1c2`) → E (`da4c5d1`); tamamlanma sırasına göre birleştirildi.
- Bölüm doğrulamaları: main'de learning+scheduler (143), multiagent+api+acp (136), gateway+voice+runtime (gateway 152 doğrulandı, runtime 83, voice 47) yeşil; tam workspace testi entegrasyon kapanışında koşuldu.
- Cargo.lock ana lock'ta birleştirildi (agentlar bilinçli olarak commit'lemedi); crate-local pin'ler korundu.
- Merge sonrası: ROADMAP/PLAN §22/README/CHANGELOG güncellendi; yukarıdaki kutular tek tek doğrulandı.
