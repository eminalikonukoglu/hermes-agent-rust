# HERMES RUST — Eksikler Panosu (Phase 3 Kampanyası)

> **Tarih:** 2026-12-07
> **Kaynak:** [PLAN.md](PLAN.md) §15/§22, [ROADMAP.md](ROADMAP.md), README Durum, [BENCHMARKS.md](BENCHMARKS.md) (TBD), kod taraması (stub kalıntıları).
> **Durum:** Phase 2 + ajan turu entegrasyonu main'de; workspace **~1200 test yeşil**. Kalan eksikler aşağıda 5 iş akışına (A–E) bölündü; her biri paralel worktree/branch'te yürütülür.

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

- [ ] `docs/10-adapters.md` gateway bölümü + mevcut `adapter.rs`/`router.rs`/`delivery.rs` sözleşmelerini oku; boşluk listesi çıkar
- [ ] Ortak platform adapter iskeleti: HTTP webhook inbound/outbound, session routing, identity resolution, message normalization (platform → `GatewayMessage`)
- [ ] **Telegram** adapter (Bot API; webhook + long-poll; feature `telegram`)
- [ ] **Discord** adapter (events/webhook; feature `discord`)
- [ ] **Slack** adapter (Events API; feature `slack`)
- [ ] **Matrix** adapter (client-server API; feature `matrix`)
- [ ] **WhatsApp Cloud API** adapter (feature `whatsapp`)
- [ ] Webhook + REST + WebSocket kanalları (core, feature'sız)
- [ ] Platform başına rate limit + retry/delivery tracking entegrasyonu (`rate_limit.rs`, `reliable.rs`)
- [ ] Her adapter için offline test: fake transport (wiremock/fake WS) + message normalization golden'ları
- [ ] SDK yok: platform client'ları `reqwest` + serde ile elle; feature başına crate-local pin

## B — WASM plugin host (`phase3/b-wasm`)

**Sahip crate'ler:** `hermes-plugins`

- [ ] `docs/adr/0004-plugin-isolation-wasm-os-sandbox.md` + `wasm.rs` yol haritası yorumlarını oku
- [ ] WASM motoru seçimi: `wasmtime` (feature `wasm`, crate-local pin). Windows-GNU'da derlenmiyorsa `wasmi` (yorumlanan, saf Rust) fallback'i — kararı ve gerekçesini `wasm.rs` modül doc'una yaz
- [ ] `WasmPluginHost`: yükleme, fuel/instruction limit, zaman aşımı, bellek limiti
- [ ] Host fonksiyon seti: tool çağrı sözleşmesi (serialize request/response), manifest `permissions` → host import'ları **deny-by-default** eşlemesi
- [ ] Güvenlik: ağ/dosya erişimi varsayılan yok; sadece açık izinli host call'lar; untrusted kod için OS-level izolasyon notu (ADR 0004)
- [ ] Örnek WASM plugin test fixture'ı (wat/küçük wasm) + compat testleri (PLAN §12 "compatibility test suite" tohumu)
- [ ] Fail-closed: süre/aşım, trap ve desteklenmeyen durumların ayrı hata türleri
- [ ] `wasm` feature kapalıyken mevcut stub davranışı korunur (geriye uyumlu test)

## C — Learning loop tamamı + Scheduler cron (`phase3/c-learning-cron`)

**Sahip crate'ler:** `hermes-learning`, `hermes-scheduler`

- [ ] `docs/08-skills-learning.md` oku: review fork, curator, rollback bölümleri
- [ ] **Review fork:** skill draft için izole review agent sözleşmesi (fork, değerlendirme çıktısı, veto/passes kaydı)
- [ ] **Curator:** yinelenen/çakışan skill'leri birleştirme, deprecated işaretleme, sürüm promosyon kuralları (§8 "otomatik değişiklik sınırlı ve denetlenebilir")
- [ ] Skill lifecycle yönetimi API'si (onay/promosyon/rollback — gerçek CLI bağlantısı entegratörde; crate içinde trait/builder yeter)
- [ ] Rollback/restore tam akış testleri (**fail-closed**: blob eksik → kısmi geri alma yok)
- [ ] `hermes-scheduler`: **cron** ifadesi parser + sonraki-çalışma hesabı (standart 5 alan + `@daily`/`@hourly`/`@weekly`)
- [ ] Cron job store + tetik → TaskDAG köprüsü; event-driven tetik kayıt API'si (dosya/webhook sinyalleri)
- [ ] Saat testleri `hermes-testing::clock` ile deterministik; DST/gece yarısı/29 Şubat kenar durumları

## D — Multi-agent ileri + API/ACP derinleştirme (`phase3/d-multiapi`)

**Sahip crate'ler:** `hermes-multiagent`, `hermes-api`, `hermes-acp`

- [ ] `docs/09-multi-agent.md` §8/§11 + `docs/adr/0007` oku
- [ ] `ClaimRegistry::renew` + heartbeat watchdog (3 eksik heartbeat ≈ 45 s → lease düşer, node `ready` kuyruğuna döner) testleriyle
- [ ] Conflict resolution: aynı dosya/kayda eşzamanlı yazma → **optimistic locking** (PLAN §9 kuralı)
- [ ] Per-agent token bütçesi enforcement + concurrency limit + max depth testleri
- [ ] `hermes-api`: `/v1/responses` (SSE streaming) endpoint + `tool_choice`/`usage` muhasebesi
- [ ] `hermes-api`: API key → scope RBAC modeli (PLAN §14) + key başına rate limit
- [ ] `hermes-acp`: `agent.rs`'i gerçek `hermes-agent` loop'una bağlama (session aç → prompt → stream → stop), bridge testleriyle
- [ ] OpenAI wire uyumluluk golden testlerini genişlet (hata zarfları, SSE çerçeve biçimi)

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

## Entegrasyon (entegratör yapar)

- Merge sırası: A → B → C → D → E; her merge sonrası tam workspace `cargo test` + `clippy -D warnings` + `fmt --check`.
- Cargo.lock ana lock'tan tutulur; çakışan crate-local pin'ler entegratörde uzlaştırılır.
- Merge bitince: ROADMAP/PLAN/README/CHANGELOG durumu güncellenir, bu dosyadaki kutular tek tek doğrulanır.
