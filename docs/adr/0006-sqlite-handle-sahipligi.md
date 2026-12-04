# ADR 0006 — SQLite handle sahipliği: `hermes-state` saf alan, `hermes-storage` fiziksel sürücü (rusqlite + spawn_blocking)

**Durum:** Kabul edildi · **Tarih:** 2026-12-04 · **Kaynak:** docs/03 §13 (soru 9), docs/06 §3, §8.2, ARCHITECTURE.md §9 (açık konu 3), PLAN §18 · **Ajan:** #1 (çapraz sözleşme)

## Bağlam

PLAN §2 workspace'inde hem `hermes-state` hem `hermes-storage` crate'i var; docs/03 açık soru 9 soruyu açık bırakmıştı: **"SQLite handle'ı kim açar?"** İki uç tasarı mümkündü: (a) `hermes-state` kendi bağlantısını açıp domain + sürücüyü tek crate'te birleştirmek, (b) alan ve sürücü katmanlarını ayırmak. docs/06 §3 zaten memory tarafında hexagonal şablonu çizmişti (port `hermes-memory`'de, fiziksel backend `hermes-storage`'ta). ARCHITECTURE.md §9 ise sürücü seçimini (`rusqlite` senkron + `spawn_blocking` vs `sqlx` async) `hermes-storage` tasarım sahibinin kararına bırakmıştı. base-hermes kalıtımı belirleyicidir (`persistence/sqlite/_holder.py`): **WAL, tek yazıcı + sınırlı read-only havuz, periyodik PASSIVE checkpoint, jittered retry** — yani yazma yolu zaten tek noktaya sıkıştırılmış bir süreç-içi kaynaktır; async bağlantı havuzu dağıtmak bu invariant'ı karmaşıklaştırır.

## Karar

**Sahiplik ikiye ayrılır; sürücü `rusqlite` (bundled) + `tokio::task::spawn_blocking`'dir.**

1. **`hermes-state` = saf alan katmanı.** `SessionSnapshot`, `TurnRecord`, `TurnBoundary`, durable turn lease *mantığı*, persist-before-execute sözleşmesi burada yaşar. `hermes-state` **hiçbir SQLite tipini import etmez**; kalıcılığı `hermes-core`'daki saklama portları (trait) üzerinden yapar (ARCHITECTURE.md §3.1 L1 kuralı). SQLite'sız test edilebilirlik (PLAN §2 kritik karar) bu suretle mümkündür: testler RAM store impl'i kullanır.
2. **`hermes-storage` = fiziksel SQLite sahibi.** Bağlantı ömrü, dosya yolu, PRAGMA kurulumu (`journal_mode=WAL`, `synchronous`, `busy_timeout`, `foreign_keys`), migration runner (numaralı `.sql` + checksum, fail-closed — docs/06 §8.2 kalıtımı), tek-yazıcı disiplin ve read-only havuz tamamen bu crate'tedir. Port'ları *implement eder*, alan tiplerini tanımlamaz.
3. **Handle topolojisi — tek yazıcı + okuma havuzu (base-hermes `_holder.py` parity):**
   - **Tek `Writer`:** tek `rusqlite::Connection`, `tokio::sync::Mutex` ile korunur; her işlem `spawn_blocking` üzerinde koşar. Yazma yarışı/serialize beklemesi süreç-içi tek noktada çözülür; SQLite kilit deadlock'ı tasarım gereği oluşamaz.
   - **`ReaderPool` (sınırlı, `mode=ro` bağlantılar):** WAL okuma paralelliği buradan gelir; okuma yolunda yazıcıyı bloklamaz.
   - **WAL bakımı tek yerde:** periyodik PASSIVE checkpoint + WAL-generation yakalama `hermes-storage`'ın kendi görevidir; üst katmanlar bunu bilmez.
4. **Sürücü kararı — `rusqlite` (bundled), `sqlx` SQLite dalı için reddedildi.** Gerekçeler:
   - *Tek-yazıcı modeliyle uyum:* `sqlx`'in temel değer önerisi async bağlantı havuzudur; havuzlu dağıtık yazıcı, tek-yazıcı invariant'ının çözdüğü yarışları yeniden açar. Bizim modelde "havuz" yalnız okuma tarafıdır ve read-only bağlantılar `rusqlite` ile de açılır.
   - *Blokaj sorunu zaten çözümlü:* ADR 0002/PLAN §7.2 kuralı ("async bağlamda bloklayan çağrı yok; zorunlu senkron iş `spawn_blocking`'e") senkron sürücüyü yasaklamaz, *sarmalar*. SQLite işlemleri kısa ömürlüdür (ms düzeyi); blocking havuz çağrısı maliyeti önemsizdir.
   - *Compile-time sorgu denetimi (sqlx makroları) sınırlı değer:* migration-runner + numaralı `.sql` şemasında sorgular zaten sürüm dosyalarında yaşar; makro doğrulaması bu akışa ek güvenlik katkısı yapmaz.
   - *Bağımlılık saflığı:* `hermes-core`'a sıfır DB bağımlılığı kuralı korunur; `rusqlite` bundled derleme (libsqlite3-sys) yalnız `hermes-storage`'ta yaşar.
5. **PostgreSQL ayrı daldır:** dağıtım gerektiğinde `sqlx` yalnız `pg` feature'ı altında, `hermes-storage` içindeki Postgres backend'i için gelir (docs/06 §8.1 ile uyumlu). SQLite sürücü kararı bu seçimi etkilemez; iki backend aynı `hermes-core` portlarını uygular.
6. **Çoklu DB dosyası:** agent/session transcript'i, memory katmanları ve diğer mağazalar ayrı dosyalarda olabilir; her dosya kendi `Writer`'ını alır (kural dosya başına tekrarlanır, global tek nokta şartı dosya kapsamındadır).

## Sonuçlar

- **Pozitif:** `hermes-state` tamamen sürücü-agnostiktir; domain mantığı (lease, snapshot, boundary) saf test edilir, `hermes-testing` RAM store'u yeter.
- **Pozitif:** Tek yazıcı, "aynı satıra yarışan iki yazma" sınıfı hatayı süreç içinde imkânsızlaştırır; WAL + RO havuzu okuma gecikmesini yazmadan izole eder (docs/06 §8.2 "sıfır-downtime okuma" kalıtımı).
- **Pozitif:** Migration'lar tek kapıdan (`hermes-storage::migrate`), checksum fail-closed;Phase 1'in `phase1/16-storage-sqlite` dalı doğrudan bu kararı uygular.
- **Negatif:** `spawn_blocking` her yazma/okuma için bir havuz görevi açar; yüksek hacimde batch/buffering gerekebilir (Phase 4 profiling kalemi; PLAN §13 Storage latency metriği).
- **Negatif:** `rusqlite` API'si senkrondur; async ergonomi ince bir `hermes-storage` facade'i ödemek zorundadır — bu facade crate dışına sızamaz.
- **Açık:** Read-only havuz boyutu ve checkpoint periyodu varsayılanları benchmark ile kalibre edilir; PG'ye gerçek dağıtım talebi gelirse tek-yazıcı modelinin Postgres karşılığı (advisory lock / tek yazar işçi) ayrı ADR'de tanımlanır.
