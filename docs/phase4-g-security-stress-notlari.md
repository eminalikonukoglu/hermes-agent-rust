# Phase 4 G — Security audit + fault injection + stress: çalışma notları

**Branch:** `phase4/g-audit-stress` · **Tarih:** 2026-12-08 · **Sahip:** `hermes-security`, `hermes-storage`
**Kaynak satır:** `EKSIKLER-FAZ4.md` §G · **Bu dosya YENİ doc'tur** (mevcut docs/ dosyaları yeniden yazılmadı).

---

## 1. Boşluk listesi (docs okuma sonucu — G'nin ilk maddesi)

Okunan kaynaklar: PLAN §13 (senaryo 4) + §14 (tablo) + §21.5 (benchmark'sız iddia yok),
docs/05 §7.4 + §8.4 + §8.6, docs/06 §8, docs/03 §7.4, ADR-0006, ADR-0007, `deny.toml`.

| PLAN §14 satırı | Phase 3 sonu durumu | Tespit edilen boşluk | G çalışması |
| --- | --- | --- | --- |
| Audit: Immutable audit events | `AuditLog` append-only JSONL; API'de mutasyon yok | Kurcalama **kanıtı** yok: dışarıdan düzenlenen/eklenen/silinen satır tespit edilemiyordu | SHA-256 hash zinciri + `verify_audit_chain` + kurcalama matrisi testleri |
| Secrets | `redact_secrets` scan-tabanlı, builtin kural seti | JSON tırnaklı anahtarlar (`"api_key": "…"`) eşleşmiyordu; gateway/provider token aileleri (GitHub/Slack/Google/Discord webhook) kapsam dışıydı; prefix kuralları büyük/küçük harf duyarsız değildi | Kara-liste corpora + 3 kural düzeltmesi + 9 yeni kalıp |
| Resource: CPU, RAM, token quotas | CPU/çıktı/çağrı kotaları + bellek bütçesi yardımcısı | **Token kotası yoktu** (PLAN'ın üçlüsünün üçüncü ayağı); enforcement testleri yoktu | `max_tokens` + `check_tokens` + turn simülasyonu enforcement testleri |
| Recovery: Crash recovery | WAL + `synchronous=NORMAL` kurulumda; reopen testi vardı | Transaction ortasında abort simülasyonu, integrity_check, checkpoint bütünlüğü testi yoktu | 4 crash-recovery testi (abort semantiği, KV checkpoint, restart, tekrarlı döngü) |
| Persistence: Transactional writes | `append_message` tek transaction | Arıza altında rollback kanıtı yoktu (disk dolu/kilit/trigger-abort) | Fault-injection matrisi (gerçek SQLite üzerinde, sahte store yok) |
| Authentication/Authorization/Execution/Network/Filesystem | allowlist/egress/matris/onay mekanizmalarda mevcut | Ölçek davranışı bilinmiyordu (10K kral altında karar maliyeti) | Policy stress: 10K kural, throughput + bellek sabitliği |
| — (PLAN §13 senaryo 4) | Yük profili yoktu | 1000 session p50/p95/p99 çıktısı yoktu | Profili + sürümlenebilir JSON |

Bilinçli kapsam dışı bırakılanlar (gerekçeleriyle):
* **`args_digest: "sha256:…"` audit alanı** (docs/05 §8.6 şeması): alan seti değişikliği
  `hermes-tools::AuditEvent`'in kendi şemasına dokunur; mevcut `AuditEvent` yapısını
  değiştirmek tüketicileri kıracaktı. Hash zinciri kurcalama kanıtını bugün sağlar;
  zengin olay şeması ayrı PR konusudur.
* **Sağlayıcı düzeyi rate-limit/circuit breaker** (PLAN §14 "Resilience"): provider
  crate'lerinin sahipliğinde; bu workflow storage/security sahnesinde değildir.

---

## 2. Tasarım kararları + gerekçeleri

### 2.1 Audit log immutability — `SealedAuditLog` (hash zinciri)

* **Karar:** append-only davranış testlerinin yanına **tamper-evident** bir katman eklendi:
  her satır `SealedEntry { seq, prev_hash, hash, event }` zarfına sarılır;
  `hash = SHA-256("{seq}\n{prev_hash}\n{event_json}")`. `verify_audit_chain(path)`
  serbest fonksiyonu (a) satır zarfını çözümleyebilme, (b) seq sürekliliği,
  (c) özet yeniden üretimi, (d) prev-zincir bağlantısı değişmezlerini denetler.
* **Fail-closed append:** mevcut dosyadaki zincir bozuksa `SealedAuditLog::append`
  **ret verir**. Gerekçe: kurcalanmış günlüğe sessiz devam etmek kurcalamanın üstünü
  örter; kırmızı alarm, yeşil devamdan değerlidir.
* **Ankraj modeli:** ilk satır ankrajdır (seq=1 ise `prev_hash=genesis` zorunlu;
  seq>1 rotasyon-devam dosyasıdır). **Belgelenmiş sınırlar:** baştan/sondan satır
  kırpma ve tüm-dosya-yeniden-yazma ancak dış ankrajla saptanabilir
  (`ChainReport.last_seq/last_hash` ankraj değeri olarak observability arşivine
  taşınmalıdır). Tek dosyalık hash zincirinin matematiksel sınırıdır; dürüstçe
  raporlanmıştır (test `trailing_truncation_is_documented_limitation`).
* **Rotasyonla ilişki:** rotasyon tek kademeli kalır (`.1` üzerine yazılır); zincir
  dosya-sınırlıdır. Kalıcı arşivleme zaten `hermes-observability`'nin işi (crate doc
  aynı sözü söyler) — çift sorumluluk yaratılmadı.

### 2.2 Secret redaction — kural seti genişlemesi (kara-liste bulguları)

Test yazımı sırasında **gerçekten sızan** üç sınıf bulundu ve kural seti kapatıldı:

1. **JSON tırnaklı anahtarlar**: `"password": "x"` biçiminde anahtar-değer arasında
   tırnak vardı ve ayraç seti tırnağı içermiyordu → tırnak + `/` ayraç olarak eklendi
   (URL tabanlı `webhooks/…` biçimini de kapatır).
2. **Ön ek normalizasyonu**: `with_prefix("AIza", …)` büyük harfle girdiğinde
   `lower` üzerinde `starts_with` asla eşleşmiyordu → `with_prefix` artık ASCII
   küçük harfe normalize eder (düzeltme: `has_word_boundary_before` ile birlikte).
3. **Yeni kalıplar**: `ghp_/gho_/ghs_` (GitHub), `xoxb-/xoxp-/xoxa-/xoxs-` (Slack),
   `AIza` (Google, min 10 devam), `webhook_url` + `webhooks` anahtar kelimeleri
   (Discord/Slack webhook sızıntı sınıfı — kimlik+token bölgesini maskeler).

Bilinçli trade-off'lar:
* **Agresif maskeleme kabul edildi**: serbest metinde `token analizini` gibi ifadeler
  `token [REDACTED]` olur (fail-safe yönü yeğlenir; değer-şekli doğrulaması
  gelecek kalemi). Test ile sabitlenmiştir.
* **Bilinen boşluk**: çok satırlı PEM gövdesi (etiketsiz base64 bloğu) satır-içi
  taramayla yakalanamaz — docs/05 §8.4'ün "executor katmanı ham çıktıyı kırpar"
  disiplinine bırakıldı; test bu sınırı birim düzeyde sabitler.

### 2.3 Resource quotas — token boyutu

* **Karar:** `ResourceQuotas.max_tokens: u64` + `QuotaState.tokens_used` +
  `check_tokens` (kümülatif; **ret birikimi değiştirmez**) + `QuotaKind::Tokens`.
* **Varsayılan 1_000_000 token/turn:** runaway koruması — normal turn'leri rahat
  kaldıran ama kaçak döngüyü sınırlayan üst sınır. Mevcut tüketiciler
  (`hermes-plugins`) `..ResourceQuotas::default()` struct-update sözdizimi
  kullandığından **davranış değişikliği yok** (`check_tokens` bugün hiçbir
  tüketici tarafından çağrılmıyor; PLAN üçlüsünün ilk gerçek tüketicisi
  executor'dur).
* `u64::MAX` talepte saturating aritmetik → panic yok, ret var (test sabitler).

### 2.4 Fault injection — enjeksiyon yöntem seçimi

Sahte (fake) store yerine **gerçek SQLite üzerinde** enjeksiyon yapıldı; gerekçe:
rollback/fail-closed garantileri yalnızca gerçek motorun transaction semantiğiyle
anlamlıdır.

| Arıza sınıfı | Enjeksiyon tekniği | Neden bu teknik |
| --- | --- | --- |
| Transaction ortasında hata | `RAISE(ABORT)` trigger'ı (ikinci bağlantı) | Hatanın tx'in TAM ORTASINDA (INSERT'in kendisinde) üretilmesi; seq/updated_at invariant'larının gerçek SQLite rollback'iyle sınanması |
| Disk dolu | `PRAGMA max_page_count = page_count` + 64 KiB taşma sayfası zorlayan içerik | Gerçek SQLITE_FULL; RAM-disk/admin gerektirmez; toparlanma limiti kaldırılarak kanıtlanır |
| Lock timeout | İkinci bağlantı `BEGIN IMMEDIATE` + `busy_timeout_ms: 200` | "Başka yazıcı" çekişmesinin süreç-içi simülasyonu; ret → kilit bırakma → toparlanma akışı |
| I/O hatası (açılış) | Dosyaya READONLY özniteliği; DB yolu = dizin | Windows'ta SQLite readonly dosyayı readonly bağlantıyla açabildiği için test **iki ret yolunu da** kabul eder: açılış hatası YA DA ilk yazmada SQLITE_READONLY |
| Zehirlenmiş kilit | Kilit altında panikleyen op (crate-internal) | `PoisonedLock` fail-closed sözleşmesinin (error.rs doc) doğrulanması; sonraki her op ret |

### 2.5 Crash recovery — simülasyon sınırı

Simülasyon **süreç-abort semantiğidir**: commit'siz transaction bağlantısı düşürülür,
WAL replay rollback'i yeniden açılışta doğrulanır. Gerçek power-cut (OS/page-cache
kaybı) offline testte üretilemez; buna karşılık dayanıklılık zaten bağlantı
kurulumundaki `WAL + synchronous=NORMAL` kombinasyonunun taahhüdüdür (crate doc).
Test seti: hayalet-satır yokluğu, `integrity_check=ok`, checkpoint değeri duruyor,
seq boşluksuz, index canlı, 5 tur abort döngüsünde idempotent recovery.

---

## 3. Ölçüm sonuçları (sürümlenebilir artefaktlar)

| Koşum | Artefakt | Profil etiketi |
| --- | --- | --- |
| Policy stress (10K kural) | `crates/hermes-security/tests/data/policy-stress-debug.json` | **debug** |
| Senaryo 4 (1000 session) | `crates/hermes-storage/tests/data/scenario4-persistence-debug.json` | **debug** |

Policy stress özeti (debug; gürültülü paylaşımlı makine):
* Mixed throughput **413 karar/sn** (1.800 karar / koşum).
* FS kararı: erken-eşleşme p50 **7 µs**; geç-eşleşme p50 **5.035 µs**; deny-miss
  p50 **5.362 µs** (p99 9.085 µs) — karar yolu O(kural) doğrusal taramadır,
  taban çizgisi tam olarak bunu belgeler.
* Egress: deny-list hit p50 **143 µs**; allow-hit p50 **436 µs**; default-deny
  p50 **3.112 µs** (10K allow taraması).
* Bellek sabitliği: 8 batch × 1.500 karar → private-memory dalgalanması
  **≈96 KiB** (16 MiB iddia sınırının altında; artış yok). Yöntem: sürecin
  Windows `PrivateMemorySize64` dış örneklemesi (workspace `unsafe_code=forbid`
  nedeniyle allocator-sayan yaklaşım kullanılamadı — yaklaşık üst gözlem olarak
  etiketlidir).

Senaryo 4 özeti (debug): create p50 **49 µs** / p99 165 µs; append p50 **86 µs** /
p99 283 µs (4.000 append toplam 1.12 sn); load p50 **43 µs** / p99 102 µs;
`list_sessions` (1.000 kayıt) 1 ms. Koşum testin kendisi ~4 sn — varsayılan
`cargo test` akışında çalışır.

---

## 4. Cargo-deny / bağımlılık etkisi karar notu (entegratör girdisi)

**Bu workflow'un bağımlılık etkisi: SIFIR yeni paket.**

| Madde | Durum |
| --- | --- |
| Yeni crate-local pin | `hermes-security`: `sha2 = "=0.10.9"` (audit zinciri) |
| Zaten grafda mı? | **Evet** — `hermes-context`, `hermes-gateway`, `hermes-skills` zaten `sha2 = "0.10"` pinli; çözümlenen sürüm aynı (0.10.9). Kilit değişmez. |
| Geçişli set | `digest 0.10.7`, `block-buffer 0.10.4`, `crypto-common 0.1.7`, `generic-array 0.14.7`, `typenum 1.20.1`, `cpufeatures 0.2.17`, `cfg-if 1.0.5` — **tümü temel kilitte mevcuttu** (sha2 ailesi zaten derleniyordu). |
| Lisans | sha2 + geçişliler: `MIT OR Apache-2.0` — `deny.toml` `licenses.allow` listesiyle uyumlu (deny girişi gerekmez). |
| Advisory | Bilinen RustSec uyarısı yok (RustCrypto sha2 0.10.x; `ignore` gerekmez). `cargo-deny check` gecesi CI'da doğrulanmalı (bu crate-local doğrulama makinede cargo-deny kurulu olmadan yapıldı). |
| Dev-dep | `hermes-security` dev-dep `tempfile = "3"` — workspace'te zaten var (hermes-storage dev-dep), yeni paket yok. `hermes-core` dev-dep'i workspace path'i (yeni paket yok). |
| Pin disiplini | `=` (kesin) pin seçildi: audit zincirinin özet determinizmi sürüm-reproducible olmalı; komşuların `"0.10"` geniş piniyle aynı 0.10.9'a çözümlenir — çatışma yok. |
| `Cargo.lock` | Commit EDİLMEDİ (kural); entegratör kendi lock'unu birleştirir. |

Entegratör için ikincil not: kilitte `cpufeatures` ikil sürüm (0.2.17 + 0.3.1)
**önceden vardı** (base lock'ta aynı durum); `bans.multiple-versions = "warn"`
seviyesinde kalır, bu workflow'un getirdiği bir değişiklik değildir.

---

## 5. Entegratör uyarıları

1. **Tüketici uyumluluğu doğrulandı:** `cargo check -p hermes-plugins` temiz
   (ResourceQuotas/QuotaState/redact_secrets/AuditEvent tüketicileri).
   `QuotaKind::Tokens` varyantı eklendi — dışarıda `QuotaKind` üzerinde
   exhaustive `match` yoktu (doğrulandı).
2. **AuditEvent artık `Deserialize`** — ek alan yok, türetme genişletmesi;
   serde tabanlı mevcut serileştirme çıktısı değişmedi (alan sırası korunur).
3. **Redaction davranışı sıkılaştı** (daha fazla maskeleme): serbest metinde
   `token/password/…` ardı maskelebilir — kullanıcıya görünen yollarda
   yanlış-maskeleme şikayeti gelirse kural seti `SecretRules::with_keyword`
   ile daraltılabilir (API mevcut).
4. **`SealedAuditLog` yeni tip** — mevcut `AuditLog` davranışı birebir korundu;
   iki tip aynı dosya yolunu paylaşmamalı (karışık format fail-closed ret ile
   reddedilir, testi var).
5. Test sayıları (bu branch sonunda): hermes-security **96 test**
   (68 lib + 10 audit-immutability + 8 blacklist + 6 quota-enforcement +
   2 policy-stress + 2 approval), hermes-storage **19 test**
   (2 conn-unit + 8 sqlite entegrasyon + 4 fault-injection + 4 crash-recovery
   + 1 profil). clippy `-D warnings` ve `cargo fmt` iki crate'te temiz.

## 6. Kalan riskler / öneriler

* Policy karar yolu O(kural) doğrusaldır; 100K+ kural ölçeğine çıkılacaksa
  önek-kovalama/desendeksileme gerekir (ölçüm taban çizgisi hazır).
* Audit zincirinin tam gücü için observability arşivine periyodik ankraj
  (last_seq/last_hash snapshot) işlenmelidir — arayüz hazır, planlama H ile.
* `busy_timeout` testinde 200 ms eşik kullanıldı; ağır I/O yükünde yanlış-pozitif
  riski düşük ama mevcut (SQLite busy davranışı deterministik; gerekirse
  `StorageConfig` ile yükseltilebilir).
* Gerçek power-cut simülasyonu (OS çekirdek çöküşü) donanım/VM düzeyinde ayrı
  çalışmadır; WAL+synchronous dayanıklılık iddiası SQLite dokümantasyonuna ve
  bağlantı kurulumuna dayanır.
