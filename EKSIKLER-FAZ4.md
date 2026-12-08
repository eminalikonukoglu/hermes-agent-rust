# HERMES RUST — Eksikler Panosu (Phase 4 Kampanyası)

> **Tarih:** 2026-12-08
> **Kaynak:** [PLAN.md](PLAN.md) §15 Phase 4 + §13 (benchmark laboratuvarı) + §14 (production kalitesi), Phase 3 agent'larının entegratör notları, [BENCHMARKS.md](BENCHMARKS.md) debug-profil notu.
> **Başlangıç:** Phase 3 merge'li (`8c13ae3`, 1430 test / 0 hata); Phase 4 öncesi baz çizgi bu.

## Kurallar (Phase 3 dersleriyle sertleştirilmiş)

- Her agent **yalnız kendi crate'lerine** dokunur; kök `Cargo.toml`, `base-hermes/`, `.github/`, `PLAN.md`, `ROADMAP.md`, `README.md`, `CHANGELOG.md` yasak. Yeni bağımlılık = crate-local pin.
- **Özel CARGO_HOME ZORUNLU** (kilit açlığı dersi) — her shell'de, TÜM cargo komutlarından önce:
  ```powershell
  $env:CARGO_HOME = "<worktree>\.cargo-home"
  $env:RUSTUP_TOOLCHAIN = "stable-x86_64-pc-windows-gnu"
  $env:PATH = "$env:LOCALAPPDATA\hermes-rust-toolchain\mingw64\bin;$env:USERPROFILE\.rustup\toolchains\stable-x86_64-pc-windows-gnu\lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained;$env:PATH"
  ```
- **Sabır disiplini:** build/test komutları zincirlenmez; bir komut çalıştırılır ve sonucu **en az 15 dk** beklenir (ön planda). "Takılı" görünen build fingerprint taraması olabilir; erken kesme/kill yok. `cargo check` → sonra `cargo test` sırası.
- Her madde: implementasyon + **offline test** + `cargo clippy -p <crate> --all-targets -- -D warnings` temiz + `cargo fmt -p <crate>` + kendi branch'ine commit (`phase4(<harf>): ...`) + bu dosyada işaretle.
- `Cargo.lock` commit edilmez (entegratör ana lock'ta birleştirir). Benchmark koşum sonuçları hariç üretilen büyük ikililer commit'e girmez.
- Benchmark'sız performans iddiası yok (PLAN §21.5); kod yorumları Türkçe.

---

## F — Profil + release benchmark + karşılaştırma hattı (`phase4/f-profile`)

**Sahip:** `hermes-runtime` (benches/CLI), `BENCHMARKS.md`, `scripts/`

- [x] **Release profil benchmark yenilemesi** — BENCHMARKS.md'deki debug-profil notunu kapat: `cargo bench` (bench profili, opt-level 3) ile 4 criterion bench + CLI protokolü sessiz makinede (diğer agentların derlemesi azalırken) yeniden koş; ölçüm tarih/profil etiketiyle BENCHMARKS.md'ye işle
- [x] **Senaryo 6 — 1 saat kesintisiz çalışma**: mock provider ile uzun koşu; RAM (working set) ve latency stabilitesi örneklemesi; rapor çıktısı (sürümlenebilir JSON)
- [x] **Senaryo 7 — Provider timeout + fallback**: wiremock ile kesinti senaryoları (timeout, 5xx, yarı-yanıt); fallback zinciri davranış ölçümü
- [x] **Senaryo 10 — Cancellation ve recovery**: iptal + recovery yolunun gecikme profili
- [x] **Karşılaştırma protokolü**: base-hermes (Python) ile karşılaştırma hattı — aynı makine/model/prompt/veri şeması; koşum betiği (`scripts/bench-compare.ps1`), şema doğrulaması ve sonuç tablosu üreticisi (koşumun kendisi manuel; hattı hazır teslim et)
- [x] `hermes bench --compare` sözleşmesi (protokol çıktısını okuyup tablo üretir)
- [x] Profiling altyapısı: `--profile profiling` (debuginfo + opt) custom profili + flamegraph uyumlu örnekleme notu (Windows alternatifleri dahil, doc)
- [x] BENCHMARKS.md'yi yeni koşularla güncelle (yöntem, tarih, profil, makine etiketleri tam)

## G — Security audit + fault injection + stress (`phase4/g-audit-stress`)

**Sahip:** `hermes-security`, `hermes-storage`

- [x] `docs/` kaynaklarını oku (PLAN §14 tablosu + ilgili ADR); boşluk listesi çıkar
- [x] **Audit log immutability**: audit olaylarına sonradan yazma/düzenleme girişimlerinin reddedildiği testler (append-only doğrulama)
- [x] **Secret redaction taraması**: audit/log çıktılarında token/anahtar sızıntısı yakalayan kara-liste testleri (tool args, provider hata gövdeleri, gateway mesajları örnekleri)
- [x] **Resource quotas**: CPU/RAM/token kotası enforcement testleri (PLAN §14 "Resource" satırı) — güvenlik crate'i politika düzeyinde
- [x] **Policy engine stress**: büyük politika seti (10K kural) altında karar throughput + bellek sabitliği
- [x] **Fault injection — storage**: hata enjekte eden test store (disk dolu, I/O hatası, lock timeout) → transaction rollback garantileri, fail-closed davranış
- [x] **Crash recovery**: yarım-yazma/power-cut simülasyonu (transaction ortasında abort) → checkpoint/session recovery bütünlüğü
- [x] **Senaryo 4 — 1000 session persistence** (PLAN §13): toplu kayıt/okuma yük profili, p50/p95/p99
- [x] Cargo-deny/denetim notu: yeni bağımlılıkların lisans/advisory etkisi (docs'ta karar notu; CI işi entegratörde)

## H — OTLP + telemetri taşıyıcıları (`phase4/h-otlp`)

**Sahip:** `hermes-observability`

- [x] `docs/` + mevcut `otlp.rs` stub sözleşmesini oku; export yüzeyini tasarla
- [x] `opentelemetry-proto` + `prost` + `reqwest` crate-local pin (`opentelemetry-otlp` çekildi: SpanExporter kodgen'i derleyicide tekrarlanabilir ölümler yaptı — her iki sinyal de doğrudan protobuf'a geçildi) (feature `otlp`, default kapalı — ağır bağımlılık); sürüm uyumu karar notu
- [x] **Exporter trait** arkasında OTLP gerçeklemesi + offline **mock exporter** testleri (gerçek ağ yok)
- [x] **Metric export**: p50/p95/p99 histogram snapshot'larının OTLP metric'lerine çevrimi
- [x] **Trace export**: tracing span'larının OTLP span'a dönüşümü (tool dispatch/agent loop örnekleri)
- [x] Resource/service-name env yapılandırması + **sampling oranı**
- [x] Batch exporter: flush/shutdown garantileri, kuyruk taşması davranışı (drop vs block kararı + test)
- [x] Feature kapalıyken stub davranışı korunur (geriye uyumlu test); feature açıkken derleme doğrulaması (`cargo check -p hermes-observability --features otlp`)

## I — WASM derinleştirme + plugin ekosistemi (`phase4/i-wasm-plus`)

**Sahip:** `hermes-plugins`

- [x] `wasm.rs` "bilinen sınırlar" bölümünü oku; async köprü planını tasarla *(plan `wasm/bridge_async.rs` modül doc'unda: problem → tasarım → deadlock analizi → iptal güvenliği → sözleşme notları)*
- [x] **Async host köprüsü**: senkron invoke içinde host I/O'su → `tokio::task::block_in_place` + oneshot tabanlı köprü; deadlock güvenliği testleri *(7 test: multi-thread round-trip, hata zarfı, current-thread fail-closed, runtime-yok fail-closed, köprü zaman aşımı, çağıran-abort sağkalımı, eşzamanlı çağrı izolasyonu; `WasmPluginHost::with_async_bridge`)*
- [x] **Gerçek Rust→wasm32 örnek plugin hattı**: workspace DIŞI örnek plugin projesi (`crates/hermes-plugins/tests/example-plugin/`, kendi `Cargo.toml` + `[workspace]` boş tablo) + derleme betiği (`wasm32-unknown-unknown` hedef); ABI v0 uyumlu çıktı üretir *(no_std + sıfır bağımlılık; artifact 7.8 KB → `artifact/echo.wasm` commit edildi, gerekçe `example-plugin/README.md`; 7 native unit test)*
- [x] Compat testi: gerçek derlenmiş plugin'i host'a yükle + tool çağrısı döngüsü (fixture'ların yerini gerçek modül alabilmeli) *(tests/example_plugin_compat.rs: yükleme + tools() + kayıpsız yankı + misafir hata zarfı; ikili yoksa gerekçeli SKIP — bu test `WasmLimits::default`'ın sayfa/mib birim yanlışını da yakaladı: 16 sayfa ≠ 16 MiB)*
- [x] **Compat suite genişletme** (PLAN §12): manifest sürüm uyumu, izin ihlali (beyan edilmemiş import), fuel tükenmesi, bellek limiti, çıktı boyutu sınırı — matris testi *(11 hücrelik tablo wasm.rs testlerinde `compat_matrix`; yeni: api_version uyumsuz/uyumlu-minor, yük-yolu fuel, beyan-uzunluğu yalanı çağrı+tools listesi; mevcut hücreler referansla eşlendi)*
- [x] **Release/LTO link doğrulaması**: `cargo check --release --features wasm` (+ LTO notu; link başarısızsa karar doc'una işlenir) *(check iki kez YEŞİL — 5m53s ve 30.4s önbellekli; tam LTO link (`cargo test --release --no-run`) 3 denemede de derleyici hatası OLMADAN harici süreç kesintisiyle yarıda kaldı → karar + CI talimatı `wasm.rs` doc'undaki "Faz 4 kararı: release/LTO link doğrulaması" bölümünde)*
- [x] `hermes plugin install` sözleşmesi: registry'den manifest doğrulama + kurulum akışının crate-side API'si (gerçek CLI entegratörde) *(registry.rs: `InstallSource::{Toml,Remote}` + jenerik `Installer<T: RemoteTransport>` — 6 adımlı akış modül doc'unda ad-adım doğrulama listesiyle; `InstallOutcome{manifest,manifest_path,warnings}`; yüksek yetki beyanı uyarıdır ret DEĞİL (çalışma-zamanı kapıları geçerli kalır); geçersiz manifest yazma ÖNCESİ ret (fail-closed, dizin bile oluşmaz); `RegistryError::{AlreadyInstalled,Verification,Remote}` yeni varyantlar; uzak JSON → kanonik TOML; 5 offline test sahte transport ile)*
- [x] Plugin çağrılarının **fuel/token muhasebesi** tool budget'ına bağlanması (PLAN §12 "fuel/token accounting") *(PayloadDecision plugin.rs doc'unda gerekçeli: yanıt gövdesine metadata REDDEDİLDİ (zarf sözleşmesi + model görünürlüğü bozulur), ayrı operasyonel kanal SEÇİLDİ — `PluginMetricEvent::{Fuel,Call}` + `PluginMetricsSink` + `PluginContext::with_metrics/emit_metric`; WASM invoke sonunda — hata yolunda dahi — Fuel yayımlar (armed/remaining, wasmtime instruction birimi; token çevrimi gömücüye bırakılır); kapı retlerinde olay YOK (audit yazar); olay sırası sözleşmesi Fuel → Call; testler: native tek-Call, ret-sessizliği, hata ok=false, wasm Fuel başarı+fuel-tükenme(kalan 0), gated [Fuel,Call] sırası)*

## J — Çapraz entegrasyon: tools CAS + gateway derinleştirme (`phase4/j-crosscut`)

**Sahip:** `hermes-tools`, `hermes-gateway`

- [x] `docs/adr/0007` + D'nin entegratör notlarını oku (EKSIKLER.md Phase 3 bölümü altındaki notlar)
- [x] **hermes-tools ↔ VersionLedger CAS**: paylaşılan dosya yazmalarında `hermes-multiagent::conflict::VersionLedger` kullanımı; **claim alımı `hermes-scheduler::ClaimRegistry`'den** + dispatch sırasında kira otomatik yenileme (deadline'a göre — ADR 0007 sözleşmesi); conflict'te `ConflictDetected` → tool hataya dönüştürülür *(cas.rs: SharedWriteGate/SharedLease + LeaseKeeper (ADR 0007 TTL formülü) + execute_call_claimed (kira → CAS ön-denetim → dispatch → commit → release); ConflictDetected model-dostu Err gövdesi; 12 test)*
- [x] **Gateway Discord — Resume/oturum yenileme**: op7 Reconnect/Resume akışı (A'nın bilinçli boşluğu), sequencenin tutulması, oturum düşerse backoff'lu yeniden bağlanma *(discord.rs: GatewaySessionState + SessionExit/SessionOutcome + WsConnector trait + ReconnectPolicy (deterministik `taban·2^(n-1)`, jitter yok) + op6 Resume {token, session_id, seq} + op9 d=false → taze Identify + Heartbeat ACK gözcüsü (2×interval sessizlik → Dropped); mevcut run_session sözleşmesi korundu; MockConnector ile uçtan uca testler)*
- [x] **Gateway Discord — Interactions doğrulama**: Ed25519 imza doğrulama (HTTP interactions endpoint sözleşmesi; `ed25519-dalek` crate-local pin, offline test) *(interactions.rs: X-Signature-Ed25519/Timestamp doğrulaması (imza = timestamp‖body), RFC 8032 §7.1 golden vektörler, ±5 dk simetrik tazelik penceresi, sınırlı interaction-id dedupe (tekrar ACK'lenir ama yeniden yayınlanmaz), PING→{"type":1}, APPLICATION_COMMAND→normalize+{"type":5}; doğrulama hatası→401; `discord` feature'ına bağlı)*
- [x] **Email adapter** (PLAN §11 "sonraki aşama" listesi): SMTP giden + IMAP poll giden-gelen iskeleti; fake SMTP sunucu ile offline test; feature `email` *(platform/email.rs: SmtpSender (EHLO/MAIL/RCPT/DATA/QUIT, dot-stuffing, Subject ilk satırdan + enjeksiyon temizliği, '@' client-side doğrulaması) + ImapPoller (UID SEARCH UNSEEN → UID FETCH literal → UID STORE \Seen döngüsü) + EmailAdapter (ReliableOutboundSender sarmalı + default_bucket "email" kovası); payload/email.rs MIME-lite parser (katlanmış başlık, From adres indirme); feature `email` default sette DEĞİL; loopback sahte SMTP/IMAP testleri; TLS/STARTTLS sonraki kampanya notu)*
- [x] REST gideni `ReliableOutboundSender` sarma kararını gözden geçir (A'nın kutu-notu; gerekçeyle uygula veya doc'la) *(karar: DOC-ONLY, sarım uygulanmadı — rest.rs modül-doc 4 gerekçeye genişletildi: gönderim bellek-içi kutu yazmasıdır (retry'ın çözduğu arıza sınıfı yok), hız sınırı poll-tüketicisini açlıktan öldürür (kutu zaten MAX_REPLIES_PER_CHAT ile bounded), DeliveryTracker semantiği kısa-ömürlü HTTP isteğiyle uyuşmaz ("ya şu an ya hiç"), J6 idempotency birleşimi gereksiz; push-to-callback eklenirse yeniden değerlendirme kapısı açık)*
- [x] Platform başına **ileti tekrar-koruma** (idempotency): aynı mesajın çift tesliminde dedupe anahtarı *(dedupe.rs: inbound_key sözleşmesi — platform id varsa `{channel}:{chat_id}:{id}`, yoksa FNV-1a 64 içerik parmak izi; MessageDeduper sınırlı ledger (kapasite+TTL, split-borrow güvenli); ChannelHub::with_dedupe opt-in builder — kontrol ERİŞİM POLİTİKASINDAN SONRA (yetkisiz trafiğin ledger eviction-DoS'u engellendi — taslak "politikadan önce"nin gerekçeli düzeltmesi); sessiz Ok(None); giden OutgoingMessage.idempotency_key + ReliableOutboundSender makbuz önbelleği (FIFO cap 4096): send_inner ön kapısı + flush_due retry'ı önbellekten kapama; 11 yeni test)*
- [x] Tüm yeni davranışlar için offline testler + golden'lar *(fiilen tamamlandı: J 249 test — RFC 8032 §7.1 golden'ları, loopback sahte SMTP/IMAP sunucuları, dedupe/CAS matrisleri; entegratör işaretledi)*

---

## Entegrasyon (entegratör yapar) — TAMAMLANDI (2026-12-08)

- Merge sırası: **G** (`e1289ed`) → **H** (`103b8dc`) → **I** (`577f87b`) → **J** (`8bd1b50`) → **F** (`3d74dae`) — bitirme sırasına göre.
- Bölüm doğrulamaları (main'de): hermes-security+storage ✔ 116 · hermes-observability ✔ 38 (default) · hermes-plugins ✔ 48 (default) · hermes-gateway+tools ✔ 249 · hermes-runtime ✔ 102.
- Kapanışta: tam workspace test + clippy -D warnings + fmt + feature spot-check'leri (otlp/wasm/email) + Cargo.lock birleştirme + PLAN/ROADMAP/README/CHANGELOG güncellemesi + push.
- Kampanya dersi (kalıcı kurallara eklendi): (1) uzun cargo komutları `*> dosya.log; $LASTEXITCODE` ile DOSYAYA yönlendirilir — interaktif pipe'lı komut, oturum turu kapandığında okuyucu ölür ve stdout buffer'ı sonsuza dek dolar (3 tam donmanın kök nedeni); (2) ağır derlemelerde tek-derleyici penceresi; (3) özel CARGO_HOME + sabır disiplini (15 dk bekleme, kill yok) aynen geçerli.
- CI önerileri (agentlardan): nightly bench (policy-stress + scenario-4 profilleri), release-LTO wasm link kanıtı 3 ortamda, `CARGO_INCREMENTAL=0` feature'lı derlemelerde.
