# 06 — Memory Engine: Hermes'ten daha güçlü bir hafıza

> Phase 0 paralel tasarım sprinti · Ajan #6 · PLAN.md §6 (+ §2, §5, §7, §8, §15, §18)
> Kapsam: yalnızca tasarım — kod implementasyonu yok. Tüm Rust imzaları `hermes-memory`
> crate'ine aittir; async trait'lerde `async_trait` konvansiyonu kullanılır (§18: Tokio).

---

## 1. Amaç ve kapsam (PLAN §6)

Memory Engine, HERMES RUST'ın uzun dönemli bilgi katmanıdır. PLAN §6'nın temel direktifi:
**hafızayı tek bir vector database olarak düşünmemek** — beş katmanlı bir yapı (L1–L5),
hibrit retrieval pipeline'ı ve katmanlar arası politika yönetimi.

Bu dokümanın tasarıma dönüştürdüğü §6 gereksinimleri:

1. **Beş katmanlı hafıza modeli** (L1 Working → L5 Organizational), her katman için
   ayrı storage backend ve TTL/decay politikası.
2. **Teknik yapı tablosu**: SQLite (local-first), PostgreSQL (dağıtık), FTS5, Qdrant,
   Tantivy (opsiyonel), local/remote embedding adapter'ları, graph layer.
3. **Retrieval pipeline**: query understanding → hybrid (keyword + vector + temporal +
   graph) → rerank → relevance filter → context injection.
4. **Ekstralar**: memory decay, duplicate detection, source provenance, kullanıcı
   onaylı memory güncelleme.
5. **En önemli nokta (§6'nın özü)**: *"Agent'ın hatalı bir çıkarımı kalıcı hafızaya
   gerçekmiş gibi yazmasını önle."* Bu dokümanda bunu merkezi bir politika mekanizmasına
   (§9: provenance tier + onay akışı) indirgiyoruz.

Kapsam dışı: skill içerik üretimi (§8 / `hermes-learning`), token bütçesi ayrıştırma
detayları (§7 Context Engine sahipliğinde, biz sadece API veriyoruz), tool schema
topluluğu detayları (§5 Tool Engine).

---

## 2. Mevcut Hermes (Python) hafıza gerçekliği — koddan çıkarılan bulgular

Rust tasarımı, `base-hermes`'in gerçeğinden yola çıkıyor (salt-okunur inceleme,
2026-12-04). Önemli bulgular:

| Alan | Gerçek durum (kod kanıtı) |
| --- | --- |
| **Built-in hafıza = iki sınırlı metin dosyası** | `tools/memory_tool_store.py`: `MEMORY.md` (ajan notları, 2200 char limiti) + `USER.md` (kullanıcı profili, 1375 char limiti), `<HERMES_HOME>/memories/` altında; girişler `\n§\n` delimiter ile ayrılır. Bütçe **char** bazlı, model-bağımsız. |
| **Donmuş snapshot invariant** | Sistem prompt'unuza girer, session başında yüklenir; mid-session yazma diske gider ama **prompt değişmez** (prompt-cache kutsal — `tools/memory_tool.py` docstring). |
| **Tek `memory` tool** | `add / patch / remove` + batch `operations`. `replace` modelden gizlendi; `patch` tek mutasyon. `old_text` eşleşmesi typography-folded toleranslı (`_normalize_for_match`). |
| **Onay kapısı (approval gate)** | `approval/write_approval.py`: yazma `stage_write` ile *pending* store'a gider; kullanıcı `/memory review` veya inline prompt ile onaylar. `_pin_matched_entries`: onay, **incelenen tam entry'ye** bağlanır; içerik aradaki farkla değiştiyse replay REDDER (TOCTOU koruması). |
| **Fail-closed arka plan kuralı** | Gözetimsiz (background review) fork'larda `add` serbest ama `patch`/`remove` **asla** uygulanmaz; staging başarısızsa düz ret (fail-closed). |
| **Enjeksiyon taraması** | Memory sistem prompt'a girdiği için içerik `strict` scope ile injection/exfil pattern taramasından geçer (`_scan_memory_content`) — zehirlenmiş entry oturumlar arası kalıcı olur. |
| **Harici memory provider** | `agent/memory_provider.py` ABC + `agent/memory_manager.py` orkestratörü; `memory.provider` ile TEK harici provider (builtin ile birlikte). Yaşam döngüsü: `initialize → system_prompt_block / prefetch / sync_turn → tool dispatch → shutdown`. |
| **Prefetch deseni** | Recall arka planda çalışır (`queue_prefetch_all` her turn sonrası), `prefetch_all` bir sonraki turn başında cache'den hızlı döner. `is_trivial_prompt` kapısı ("ok", "thanks" vb. için recall atlanır). `RecallStatus` göstergesi (🧠 + sayı). |
| **Stuck-call koruması** | `MemoryManager._StuckCallGate`: asılı provider çağrısı timeout'a girer, tekrarlayan stall'da provider düşürülür — hafıza altyapısı asla turn'ü bloklamaz. |
| **Session recall** | `tools/session_search_tool.py`: SQLite session DB üzerinde FTS5; discovery/scroll/search-in-session/read/browse şekilleri; **LLM çağrısı yok**. Cron kaynakları BM25'te domine ettiği için *demote* edilir (recall-blindness fix #19434); kanban/subagent/tool kaynakları gizli. Mesaj başına sıkı içerik limitleri (74K char kazası #69334 sonrası). |
| **Persistence katmanı** | `persistence/`: backend-nötr Protocol sözleşmeleri — `PersistenceBackend.open(ProfileScope) → store handle`, handle üzerinde 22 isimli repository, **capability deklarasyonu** (`full_text_search`, `remote`, `authority_fences`, … — uygulama backend *adına* değil ilan edilen *yeteneklere* göre dallanır), zengin hata taksonomisi, fence'ler (`AuthorityEpoch`, `SessionRevision`), health probe. |
| **SQLite backend** | `persistence/sqlite/_holder.py`: WAL, tek writer + sınırlı read-only pool, periyodik PASSIVE WAL checkpoint, jittered retry, WAL-generation yakalama. |
| **Profil izolasyonu** | `ProfileScope` (persistence/core/context.py): handle bir profile bağlanır, hiçbir verb scope almaz; `get_hermes_home()` hiçbir zaman `~/.hermes` hardcoded değildir; "profiles are islands" kök ilke. Memory dizini profil-scoped (`get_hermes_home()/memories`). |
| **Kısıtlar / eksikler** | Dilimli yok: anlam çıkarımı (semantic memory) yok, embedding/vektör arama yok, entity graph yok, decay yok, duplicate detection yok (sadece onay akışındaki old_text eşleşmesi), L5 yok. `memory.provider` plugin'i ile dış sistemler (ör. honcho/hindsight) bağlanabilir ama çekirdek bunları bilmez. Cron session'ları `skip_memory=True`. Subagent'lara memory provider verilmeyebilir (`memory_agent_context="subagent"`). |

Bu eksikler §4–§9'da giderilir; kuvvetli yanlar (onay kapısı, fail-closed arka plan
kuralı, frozen snapshot, prefetch deseni, capability tabanlı backend soyutlama,
profil izolasyonu) **desen olarak korunur**.

---

## 3. Crate yapısı: `hermes-memory` ve `hermes-storage` rolleri

PLAN §2 workspace'indeki ilgili crate'ler ve bağımlılık yönü (hexagonal/ports-and-adapters:

```text
                    ┌────────────────────┐
                    │    hermes-core     │  ID tipleri, ProfileScope, hata ilkelari, saat
                    └─────────▲──────────┘
                              │
      tanımlar (ports)        │            implementasyonlar (adapters)
┌─────────────────────────────┴──────────────────────────────────────────┐
│                       hermes-memory                                    │
│  domain tipleri (MemoryRecord, Entity, Relation, EmbeddingRef)         │
│  port trait'leri (MemoryStore, VectorIndex, FullTextIndex, ...)        │
│  RetrievalEngine pipeline orkestrasyonu + MemoryPolicy motoru          │
│  L1 in-RAM store (session-scoped, kutudan çıkar)                       │
└───▲───────────────▲──────────────────────▲────────────────────────────┘
    │               │                      │
hermes-storage   adapters/memory      hermes-agent / hermes-context
(SQLite/PG/       (harici provider      (kullanıcı: loop tool'ları,
 Qdrant/           adapter'ları)         ContextBuilder retrieval API)
 Tantivy)
```

| Crate | Rol | Bağımlılıklar (izinli) |
| --- | --- | --- |
| `hermes-memory` | Domain modeli, tüm port trait'leri, pipeline orkestrasyonu, policy motoru, L1 RAM store. **Hiçbir veritabanı crate'ine bağımlı DEĞİL** (PLAN §2 kuralının memory karşılığı). | `hermes-core`, `tokio`, `async-trait`, `serde`, `uuid`, `chrono`, `thiserror`, `tracing` |
| `hermes-storage` | Fiziksel backend'ler: SQLite (rusqlite, WAL), PostgreSQL (sqlx), Qdrant client, Tantivy. Port'ları *implement eder*. Migration runner da burada. | `hermes-memory` (port tanımları), `rusqlite`, `sqlx` (opt-in feature), `tantivy` (opt-in), `qdrant-client` tarzı HTTP client (opt-in), `tokio` |
| `adapters/memory/` | Üçüncü taraf/uzak hafıza servisleri için adapter'lar (eski `memory.provider` plugin'lerinin karşılığı) — `EmbeddingProvider` / `RetrievalEngine` portlarına uyan sağlayıcılar. | `hermes-memory` |
| `hermes-testing` | Backend contract test paketi (§12): herhangi bir `MemoryStore`/`VectorIndex` implementasyonunu aynı senaryolardan geçiren jenerik test süiti. | `hermes-memory`, `hermes-storage` (dev-dependency) |

Bağımlılık yönü bilinçli: **infrastruktur domain'e bağımlı olur** (adapter'lar portları
implement etmek için `hermes-memory`'i görür); domain, altyapıyı asla görmez. Böylece
Qdrant'ın "pluggable" olması (§18) bir feature flag meselesidir, mimari mesele değil.

Ortak dil: `async_trait` (dyn-compatible async portlar), tüm API'ler `&self` + iç
senkronizasyon (memory engine paylaşımlı servistir; agent loop, tool executor ve
context builder aynı örneğe erişir).

---

## 4. Beş katmanlı modelin Rust tiplemesi

Katman, bir enum'dur ve her katmanın *saklama, indeksleme ve yaşam süresi* politikası
statik bir tablodan okunur — `if layer == ...` merdiveni yasaktır (base-hermes
"dispatch by table" kuralının Rust karşılığı).

```rust
/// Hafıza katmanı. PLAN §6 tablosunun doğrudan tiplemesi.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MemoryLayer {
    /// L1 — Working: aktif konuşma, geçici durum, mevcut task. Session-scoped.
    Working,
    /// L2 — Episodic: geçmiş konuşmalar, olaylar, session history.
    Episodic,
    /// L3 — Semantic: kişiler, bilgiler, ilişkiler, kavramlar (entity graph).
    Semantic,
    /// L4 — Procedural: skills, workflow'lar, öğrenilmiş prosedürler (§8 ile bağ).
    Procedural,
    /// L5 — Organizational: projeler, ekip bilgisi, paylaşılan bilgi (multi-tenant).
    Organizational,
}

/// Bir katmanın fiziksel ve politik profili. Kaynağı tek: `LayerSpec::table()`.
#[derive(Debug, Clone)]
pub struct LayerSpec {
    pub layer: MemoryLayer,
    /// Kalıcı depolama seçimi; L1 için `None` (RAM'de yaşar, diske asla gitmez).
    pub persistent_backend: BackendKind,
    /// Zorunlu indeksler (retrieval kanalları bu tablodan türetilir).
    pub indexes: IndexSet,
    /// Decay yarı ömrü; `None` = decay yok (L3/L5'te yazılım politikası değil
    /// erişim sıklığı belirler, otomatik silme asla yapılmaz).
    pub decay_half_life: Option<Duration>,
    /// Kayıt zorunluluk seviyesi (§9 policy motorunun girdisi).
    pub write_gate: WriteGate,
}

/// Katman × backend × index tablosu — tek gerçek kaynak.
impl LayerSpec {
    pub fn table() -> [LayerSpec; 5] { /* L1..L5 sabitleri, bkz. aşağıdaki tablo */ }
}
```

### 4.1 Katman profilleri (tasarım tablosu)

| Katman | Storage backend | İndeksler | TTL / Decay | Not |
| --- | --- | --- | --- | --- |
| **L1 Working** | Yok — RAM (`DashMap`/`tokio::sync::RwLock` ile in-process store) | Sadece sıralı erişim (ekleme sırası + son erişim) | TTL = session yaşamı; session sonunda flush L2'ye **aday** olarak gider | Prompt-cache dostu: L1 içeriği tool-result/user mesajı yoluyla taşınır, sistem prompt'a yazılmaz (base-hermes dersini genelleştiriyoruz) |
| **L2 Episodic** | SQLite (WAL); dağıtımda PostgreSQL | FTS5 (keyword) + vector + zaman indeksi (`created_at`) | Decay: retrieval'da recency ağırlığı (yarı ömür ~90 gün); **silme yok, arşivleme var** (60 gün sonra `Archived`) | base-hermes session store + session_search_tool'ın birleşik hali; cron kaynakları demote edilir (kalıtım) |
| **L3 Semantic** | SQLite (local) veya PostgreSQL (paylaşımlı) tabloları `entities`, `relations` + vector index | vector + FTS + graph traversal | Otomatik silme YOK; çakışma çözümü versiyonlama + confidence; erişim artışı confidence'ı kademeli güçlendirir | En hassas katman: yazma neredeyse daima onay kapısından geçer (§9) |
| **L4 Procedural** | İçerik `hermes-skills` (§8) dosya sistemi store'unda; memory engine **referans + metrik** tutar (kullanım sayısı, başarı oranı, son çağrı) | FTS (skill metadata) | Decay yok; kullanılmayan skill "pasif" işaretlenir, §8 learning loop karar verir | Tek doğruluk kaynağı skill dosyasıdır; memory L4 sadece index'tir — kopya içerik yasak |
| **L5 Organizational** | PostgreSQL (zorunlu — paylaşımlı doğası) | FTS + vector + tenant-scoped graph | Policy'ye bağlı (tenant yöneticisi tanımlar); varsayılan: yıllık gözden geçirme işareti | Tenant kolonu zorunlu; local profile asla otomatik L5 yazamaz (opt-in sync) |

L1'in "session-scoped, RAM" olmasının bir sonucu: L1 record'ları `MemoryId` taşır ama
kalıcı ID garanti etmez; L1→L2 flush aynı ID'yi korumaya çalışır, çakışırsa yeni ID +
`lineage` bağlantısı (§5).

---

## 5. Çekirdek veri modelleri

Tüm katmanlar tek bir `MemoryRecord` omurgası paylaşır; provenance alanları **zorunludur**
(non-opt) — §9 politika motoru bunların varlığıyla derleme zamanında güvenli hale gelir.

```rust
/// Kalıcı hafıza kaydı omurgası. Beş katmanın hepsi bu tipi kullanır;
/// katmana özgü içerik `content` altında taşınır.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryRecord {
    pub id: MemoryId,
    pub layer: MemoryLayer,
    /// Kiracı kimliği: local modda profile'ın türevi, L5'te organizasyon kiracısı.
    pub tenant: TenantId,
    /// Profil kapsamı (base-hermes ProfileScope karşılığı). L5'te `Some` paylaşımlı profil.
    pub profile: Option<ProfileId>,
    /// Üretildiği session (L1/L2 için dolu; L3/L5'te olabilir).
    pub session: Option<SessionId>,
    // ---- PROVENANCE (zorunlu dörtlü: source, confidence, timestamp, tenant) ----
    /// Bu bilgiyi ortaya çıkaran mekanizma (§9 tier sınıflandırması bunu okur).
    pub source: MemorySource,
    /// Güven seviyesi: tier + skor. Tier'ı düşük olan kayıt kalıcı katmana asla
    /// doğrudan yazılamaz (§9).
    pub confidence: Confidence,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Son retrieval erişimi — decay ve güçlendirme (reinforcement) için.
    pub last_accessed_at: DateTime<Utc>,
    /// Politik süre sonu (LayerSpec.decay ile birleşir); None = zamanla dolmaz.
    pub expires_at: Option<DateTime<Utc>>,
    // ---- İÇERİK ----
    pub content: MemoryContent,
    /// Varsa embedding referansı (vec yükü index'te, kayıtta pointer).
    pub embedding: Option<EmbeddingRef>,
    // ---- YAŞAM DÖNGÜSÜ ----
    pub status: MemoryStatus,
    /// Bu kaydın geçtiği/süperse ettiği diğer kayıtlar (dedup ve audit izi).
    pub lineage: Vec<LineageLink>,
    /// Retrieval sırasında serbest filtre etiketleri (tenant-policy doğrulamalı).
    pub tags: BTreeMap<String, String>,
}

/// Yazının nereden geldiği. Politika motoru (§9) tier'ı buradan sınıflandırır.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum MemorySource {
    /// Kullanıcı doğrudan söyledi/confirm etti. En yüksek güven.
    UserStated { author: AuthorId },
    /// Tool çıktısından doğrudan gözlem (dosya içeriği, komut sonucu).
    /// İddia değil, ölçüm: yüksek güven, artifact bağlanır.
    ToolObservation { tool: String, artifact: Option<ArtifactRef> },
    /// Model çıkarımı. **Kalıcı katmana aday** yazılır, onaysız asla terfi etmez.
    AgentInference { model: String, session: SessionId },
    /// Sistem süreci türetmesi (compression summary, end-of-session extraction).
    SystemDerived { process: SystemProcess },
    /// Dışarıdan import (migration, harici provider sync).
    Imported { origin: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ConfidenceTier {
    /// Doğrulanmış: kullanıcı onayladı veya tool kanıtladı.
    Verified = 3,
    /// Gözlenmiş: birincil veriden okundu.
    Observed = 2,
    /// Çıkarım: model yorumu. Kalıcı yazmaya uygun değil (§9).
    Inferred = 1,
    /// Hipotez: model şüpheli tahmini. Sadece L1'de yaşar, diske asla gitmez.
    Hypothetical = 0,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Confidence {
    pub tier: ConfidenceTier,
    /// 0.0–1.0; politika eşikleri bunu okur.
    pub score: f32,
}

/// Kaydın yaşam durumu. Terfi akışı §9'daki onay kapısını izler.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MemoryStatus {
    /// Aday: yazıldı ama kalıcı terfi bekliyor (onay ya da doğrulama).
    Candidate,
    /// Onaylandı/doğrulandı — retrieval'a tam katılır.
    Active,
    /// Decay/arkşiv: retrieval'da düşük ağırlık, silinmedi.
    Archived,
    /// Kullanıcı veya policy tarafından geri çekildi.
    Retired,
}

/// Katmana göre içerik zarfı. Serbest `String` alanı bilinçli daraltıldı.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MemoryContent {
    /// L1: anlık durum/task/etkileşim kırpığı.
    Working { text: String, refs: Vec<SessionId> },
    /// L2: bir turn/olayın sıkıştırılmamış özeti + orijinal konum.
    Episode { summary: String, locator: SessionLocator },
    /// L3: varlık/olgular/kavramlar.
    Semantic { subject: EntityId, predicate: String, object: EntityOrValue },
    /// L4: skill referansı (içerik hermes-skills'te).
    Procedural { skill_ref: SkillRef, metrics: ProceduralMetrics },
    /// L5: proje/ekip bilgisi.
    Organizational { project: ProjectId, text: String, stewards: Vec<AuthorId> },
}

/// Entity — L3 graph düğümü.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entity {
    pub id: EntityId,
    pub tenant: TenantId,
    /// `person`, `project`, `tool`, `concept`, `repo`, ... — açık uçlu ama
    /// schema'da enum önerisi + doğrulama.
    pub kind: String,
    pub name: String,
    /// Aynı tenant+kind+name normalize eşleşmelerinin birleşim izi.
    pub aliases: Vec<String>,
    pub created_at: DateTime<Utc>,
    pub retired_at: Option<DateTime<Utc>>,
    /// Entity'in arka plandaki MemoryRecord'a (oluşum hikâyesi için).
    pub provenance_record: MemoryId,
}

/// Relation — L3 graph kenarı. Yönlü, zamanlı, güveni scorable.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Relation {
    pub id: RelationId,
    pub from: EntityId,
    pub to: EntityId,
    /// `works_on`, `prefers`, `depends_on`, `reports_to`, ... (predicate kütüphanesi).
    pub predicate: String,
    pub confidence: Confidence,
    pub source: MemorySource,
    pub valid_from: DateTime<Utc>,
    /// None = hâlâ geçerli; doluysa geçmiş bilgi saklanır, retrieval'a düşük ağırlıkla girer.
    pub valid_until: Option<DateTime<Utc>>,
}

/// Embedding pointer: vektör yükü index backend'inde, kayıtta sadece kimlik.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmbeddingRef {
    pub index_id: IndexDocId,
    /// Hangi model/boyut ile üretildi (re-embed planlaması için — §8 migration).
    pub model_id: String,
    pub dimensions: u32,
    pub created_at: DateTime<Utc>,
}
```

---

## 6. Trait sözleşmeleri

Portlar `hermes-memory`'de tanımlanır. Hepsi `Send + Sync` (paylaşımlı servis) ve
`async_trait`. Hata tipi ortak: `MemoryError` (`thiserror`), backend'ler alt tip
bilgisini `error_kind()` ile taşır (base-hermes hata taksonomisi dersleri:
`TransientStoreError` vs `PermanentStoreError` ayrımı korunsun).

```rust
pub type MemResult<T> = Result<T, MemoryError>;

/// Kalıcı hafıza yazma/okuma/güncelleme/unutma port'u.
/// İmplementasyonlar: hermes-storage (SQLite/Postgres), hermes-memory (L1 RAM),
/// adapters/memory (harici sağlayıcılar).
#[async_trait]
pub trait MemoryStore: Send + Sync {
    /// Bu store hangi katmana hizmet ediyor (bir store bir katmana bağlanır —
    /// base-hermes'in "handle tek profile bağlı" ilkesinin katman karşılığı).
    fn layer(&self) -> MemoryLayer;

    /// Yeni kayıt yazar. Politika motoru (§9) bu çağrının ARDINDAN değil,
    /// ARKASINDA çalışır: `ctx` içindeki verdict, `Candidate` vs `Active`
    /// durumunu belirler. Store, `Active` yazmayı verdict'siz REDDEDER.
    async fn write(&self, record: NewMemoryRecord, ctx: &WriteContext<'_>)
        -> MemResult<MemoryRecord>;

    /// Sorgulama: katman-scoped filtre + sayfalama. Skorlama burada yapılmaz
    /// (retrieval engine'in işi) — bu düz veri erişimidir.
    async fn query(&self, query: &MemoryQuery) -> MemResult<Page<MemoryRecord>>;

    /// Kayıt güncelleme. Patch sadece izinli alanları değiştirir (id, tenant,
    /// created_at, source immutable'dır). Güncelleme yeni `lineage` girdisi üretir.
    async fn update(&self, id: MemoryId, patch: RecordPatch, ctx: &WriteContext<'_>)
        -> MemResult<MemoryRecord>;

    /// Unutma. `Hard` yalnızca KVKK/user-right senaryolarında ve audit kaydı
    /// bırakarak çalışır; normal akış `Retire` (geri çekme, veri durur).
    async fn forget(&self, id: MemoryId, mode: ForgetMode, ctx: &WriteContext<'_>)
        -> MemResult<ForgetOutcome>;
}

/// Retrieval pipeline orkestratörü. Aşamalar (§7) buraya takılır;
/// varsayılan dizilim: understanding → hybrid → rerank → filter → inject.
#[async_trait]
pub trait RetrievalEngine: Send + Sync {
    /// Tam pipeline çalıştırır. `RetrievalRequest` token bütçesi ve session
    /// bağlamını taşır; çıktı ContextBuilder'ın (§7) doğrudan tükettiği zarftır.
    async fn retrieve(&self, req: RetrievalRequest) -> MemResult<InjectedContext>;

    /// Sadece pipeline'ın ilk dört aşaması (injection hariç) — agent loop'un
    /// `memory_recall` tool'u bunu kullanır, kendisi enjekte eder.
    async fn retrieve_visible(&self, req: RetrievalRequest) -> MemResult<Vec<SelectedMemory>>;

    /// Aşama değiştirme/ekleme (plugin yüzeyi). Pipeline sırası yönetici
    /// onayına tabidir; `understanding` ve `inject` değiştirilemez.
    fn set_stage(&mut self, position: StagePosition, stage: Arc<dyn RetrievalStage>) -> MemResult<()>;
}

/// Pluggable vector index — Qdrant bugün, yenisi yarın (§18: "Vector database: Pluggable").
#[async_trait]
pub trait VectorIndex: Send + Sync {
    /// İsim uzayı = tenant + layer + embedding model. Çapraz isim uzayı sorgu YASAK.
    async fn upsert(&self, ns: &Namespace, docs: Vec<EmbeddedChunk>) -> MemResult<()>;
    async fn search(&self, ns: &Namespace, query: &QueryVector, k: usize,
                    filter: &MetadataFilter) -> MemResult<Vec<VectorHit>>;
    async fn delete(&self, ns: &Namespace, ids: &[IndexDocId]) -> MemResult<usize>;
    /// index'in boyutlandırıldığı boyut — model uyuşmazlığı burada yakalanır.
    fn dimensions(&self) -> u32;
    /// Backend gerçekten sağlıyor mu (Qdrant feature'ı kapalıysa None döner).
    fn kind(&self) -> BackendKind;
}

/// Full-text index. Birincil: FTS5 (SQLite içi, atomik transaction avantajı);
/// opsiyonel: Tantivy (cargo feature, büyük corpus'ta BM25 kalitesi).
#[async_trait]
pub trait FullTextIndex: Send + Sync {
    async fn index(&self, docs: Vec<FtsDoc>) -> MemResult<()>;
    async fn search(&self, query: &FtsQuery) -> MemResult<Vec<FtsHit>>;
    async fn delete(&self, ids: &[IndexDocId]) -> MemResult<usize>;
    /// `true` ise index, store ile aynı transaction'ın içinde atomik güncellenebilir
    /// (FTS5 böyle; Tantivy=false → eventual consistency, capability ile ilan edilir).
    fn transactional(&self) -> bool;
}

/// Embedding üretici — local (fastembed/ort, Ollama) veya remote (OpenAI/Google).
#[async_trait]
pub trait EmbeddingProvider: Send + Sync {
    fn model_id(&self) -> &str;
    fn dimensions(&self) -> u32;
    /// Batch embed; sıra korunur. Boş batch → boş çıktı (network'e çıkmaz).
    async fn embed(&self, texts: Vec<String>) -> Result<Vec<Embedding>, EmbedError>;
    /// Maliyet ipucu: local → maliyet sıfır + latency profili; remote → token ücreti.
    /// Pipeline, bütçe kararlarını buradan okur (§14 açık sorusu).
    fn cost_profile(&self) -> CostProfile;
    /// Deterministik testler için; remote provider'lar gerçek değer döner.
    fn locality(&self) -> Locality; // Local | Remote
}

/// Entity/relation graph katmanı (L3'ün fiziksel karşılığı; Postgres'te recursive CTE,
/// SQLite'ta sınırlı depth + uygulama katmanı traversal).
#[async_trait]
pub trait GraphLayer: Send + Sync {
    async fn upsert_entity(&self, entity: NewEntity) -> MemResult<Entity>;
    async fn get_entity(&self, id: EntityId) -> MemResult<Option<Entity>>;
    /// Varlık bulma/oluşturma — dedup motoruyla el sıkışır (normalize isim + alias).
    async fn resolve_entity(&self, tenant: TenantId, kind: &str, name: &str)
        -> MemResult<Entity>;
    async fn upsert_relation(&self, relation: NewRelation) -> MemResult<Relation>;
    /// Komşuluk sorgusu: `depth` sınırı (default 2, max 4 — patlama koruması).
    async fn neighbors(&self, id: EntityId, depth: u8, filter: &RelationFilter)
        -> MemResult<Subgraph>;
    /// Çelişkili bilgi geldiğinde eski kenarı emekliye ayırır (valid_until = now),
    /// veriyi silmez — geçmiş sorgulanabilir kalır.
    async fn retire_relation(&self, id: RelationId, reason: RetireReason) -> MemResult<()>;
}

/// Politika motoru — §9'un programlanabilir yüzeyi. Saf fonksiyonlar;
/// I/O YASAK (test edilebilirlik + determinizm).
pub trait MemoryPolicy: Send + Sync {
    /// Yazma sınıflandırması: tier/eşik/kural değerlendirmesi.
    /// Karar tipleri: `PromoteDirect` (aktif yaz), `StageForApproval`,
    /// `Reject(reason)`, `DemoteToLayer(L1)`.
    fn classify_write(&self, draft: &NewMemoryRecord, ctx: &WriteContext<'_>) -> WriteVerdict;

    /// Decay skoru: 0..1. `now` parametreli — deterministik test.
    fn decay_score(&self, record: &MemoryRecord, now: DateTime<Utc>) -> f32;

    /// Duplike tespiti: aday × mevcut kümesi. Karar: `KeepExisting`,
    /// `Supersede(old, new)`, `Merge(old, new)` (§9.3).
    fn duplicates(&self, candidate: &MemoryRecord, existing: &[MemoryRecord])
        -> Option<DuplicateDecision>;

    /// Onay zorunluluğu: içerik + tier + hedef katman → onay şeması.
    fn requires_approval(&self, draft: &NewMemoryRecord) -> ApprovalRequirement;

    /// Injection adayı içeriğin güvenlik taraması kararı
    /// (base-hermes `_scan_memory_content` strict scope kalıtımı).
    fn scan_content(&self, content: &str) -> ContentVerdict; // Clean | Sanitize(String) | Reject
}
```

Tamamlayıcı destek tipleri (kısa):

```rust
/// Yazma bağlamı — politika motorunun tüm girdileri.
pub struct WriteContext<'a> {
    pub tenant: TenantId,
    pub profile: Option<ProfileId>,
    pub session: Option<SessionId>,
    pub actor: Actor,                  // User | Agent{model} | System{process} | Tool{name}
    pub approval: Option<ApprovalRef>, // onaylı replay yazmalarında dolu
}

/// Sorgu zarfı — tüm retrieval kanallarının ortak girdisi.
pub struct MemoryQuery {
    pub tenant: TenantId,
    pub layers: SmallVec<[MemoryLayer; 5]>,
    pub status_filter: SmallVec<[MemoryStatus; 2]>, // default: [Active, Archived]
    pub time_range: Option<(DateTime<Utc>, DateTime<Utc>)>,
    pub tags: BTreeMap<String, String>,
    pub paging: PageRequest,
}
```

---

## 7. Retrieval pipeline

PLAN §6 grafiğinin tam tiplemesi. Her aşamanın girdi/çıktı tipi explicit'tir;
aşamalar `RetrievalStage` trait'i ile birbirine bağlanır (değiştirilebilirlik),
ancak **varsayılan zincir** sabittir ve değiştirilmesi audit log'a düşer.

```rust
/// Aşama generic sözleşmesi. Pipeline: Vec<Stage> üzerinde sıralı çağrı.
#[async_trait]
pub trait RetrievalStage: Send + Sync {
    fn name(&self) -> &'static str;
    async fn run(&self, ctx: &RetrievalCtx, input: StageIo) -> MemResult<StageIo>;
}
```

### 7.1 Aşama sözleşmeleri (girdi → çıktı)

| # | Aşama | Girdi | Çıktı | Davranış |
| --- | --- | --- | --- | --- |
| 1 | **QueryUnderstanding** | `RawQuery { text, session_ctx, budget }` | `QueryPlan` | Basit yol: keyword genişletme + zaman ifadesi çıkarımı ("geçen hafta", "önceki sprint") + entity adayları (graph'tan alias eşleşmesi) + layer tahmini. **LLM opsiyonel**: `auxiliary` model varsa intent sınıflandırması; yoksa kural tabanlı (base-hermes `is_trivial_prompt` kapısı burada da çalışır — trivial sorgu pipeline'ın geri kalanını atlar). |
| 2 | **HybridRetrieval** | `QueryPlan` | `Vec<RetrievalCandidate>` | Dört kanal **paralel** (tokio join): keyword (FTS5/Tantivy), vector (VectorIndex), temporal (zaman penceresi + recency), graph (entity komşuluğu). Füzyon: **RRF (reciprocal rank fusion)** — skor dağılımları kanallar arasında kıyaslanamaz, rütbe birleştirilir (base-hermes cron-demote dersi kanal filtresi olarak korunur). |
| 3 | **Rerank** | `Vec<RetrievalCandidate>` | `Vec<ScoredCandidate>` | Model tabanlı reranker opsiyonel (remote, maliyetli); varsayılan: **heuristik rerank** — layer önceliği (L1 > L3 fact > L2 > L4 ref), confidence ağırlığı, decay skoru, tenant uyumu. LLM reranker yalnızca kullanıcı açtığında ve `cost_profile` bütçeye uyuyorsa devreye girer. |
| 4 | **RelevanceFilter** | `Vec<ScoredCandidate>` | `Vec<SelectedMemory>` | Eşik + çeşitlilik: mutlak skor eşiği, MMR ile çeşitlendirme (aynı episode'un 5 varyantı gelmesin), dedup (aynı `lineage` kökünden tek seçim), güvenilirlik filtresi (`Confidence::Inferred && !approved` retrieval'da görünür ama "unverified" etiketi taşır). |
| 5 | **ContextInjection** | `Vec<SelectedMemory>` + `TokenBudget` | `InjectedContext` | Render edilen blok(lar): katman başlıkları, provenance satırı ("kaynak: kullanıcı, 2026-11-30"), bütçe kırpma (önce en düşük skorlu). Sistem prompt'a ASLA yazılmaz: injection hedefi user/tool mesajı (§2'deki frozen-snapshot dersi genellenir). |

### 7.2 Pipeline tipleri

```rust
pub struct RawQuery { pub text: String, pub session_ctx: SessionCtx, pub budget: TokenBudget }

#[derive(Debug, Clone)]
pub struct QueryPlan {
    pub intent: QueryIntent,             // Recall | FactCheck | Browse | Continue | Trivial
    pub keywords: Vec<String>,           // genişletilmiş terimler
    pub vectors: Vec<QueryVector>,       // 0..n (embedding sağlayıcıya göre)
    pub time_hint: Option<TimeRange>,
    pub entity_hints: Vec<EntityId>,
    pub layers: LayerPreference,         // hangi katmanlar öncelikli
}

#[derive(Debug, Clone)]
pub struct RetrievalCandidate {
    pub record: MemoryRecord,
    pub channel_scores: ChannelScores,   // fts: Option<f32>, vector: ..., temporal: ..., graph: ...
    pub fused: f32,                      // RRF skoru
}

#[derive(Debug, Clone)]
pub struct SelectedMemory {
    pub record: MemoryRecord,
    pub final_score: f32,
    pub rationale: Explain,              // neden seçildi — debug/eval yüzeyi
}

pub struct InjectedContext {
    pub blocks: Vec<MemoryBlock>,        // render-ready, katman gruplu
    pub tokens_used: usize,
    pub recall: RecallStatus,            // base-hermes RecallStatus kalıtımı (gösterge)
}
```

### 7.3 Turn-bağlantılı akış (base-hermes deseninin genellenmesi)

1. Turn sonunda agent loop, `RetrievalEngine::prime(query_of_next_turn_probable)`
   yerine base-hermes'teki gibi **queue** deseni kullanır: kullanıcının son mesajı
   bir sonraki turn'ün olası sorgusudur → `queue_prefetch(query)`.
2. Arka plan görevi (tokio task, `spawn` edilmiş, panic-yalıtılmış) pipeline'ı
   çalıştırır, sonucu cache'ler. Bir sonraki turn başında `retrieve` cache'e düşer
   (<5ms hedef), **prompt-cache invariant korunur** (base-hermes `MemoryManager`
   deseni).
3. Trivial prompt saptanırsa queue'daki sonuç atılır, recall yapılmaz (tur maliyeti 0).

---

## 8. Storage backend'leri ve migration stratejisi

### 8.1 Backend haritası

| Backend | Teknoloji | Serving | Seam (port) | Feature flag |
| --- | --- | --- | --- | --- |
| **SQLite** | `rusqlite` (bundled, WAL) | L2, L3, L4 index (local-first varsayılan) | `MemoryStore` + `FullTextIndex`(FTS5) + `GraphLayer`(tablo-tabanlı) | her zaman |
| **PostgreSQL** | `sqlx` | L2/L3/L4 paylaşımlı, **L5 zorunlu** | `MemoryStore` + `FullTextIndex`(tsvector/`pg_trgm`) + `GraphLayer`(recursive CTE) | `pg` (opt-in) |
| **Qdrant** | HTTP client (`reqwest`) | Vector kanalı (L2–L5) | `VectorIndex` | `qdrant` (opt-in) |
| **Yerleşik vektör** | sqlite-vec / hafif HNSW (RAM) | Qdrant yokken düşürülmüş vector kanalı | `VectorIndex` | her zaman (fallback) |
| **Tantivy** | `tantivy` | Keyword kanalının native alternatifi (büyük corpus) | `FullTextIndex` | `tantivy` (opt-in, SQLite ile birlikte **çalışmaz** — capability `transactional=false` uyarısıyla tek seçilir) |
| **RAM** | `DashMap` | L1 (tamamı) + testler için in-memory L2/L3 | `MemoryStore` | her zaman |

Yönetim kuralı: uygulama kodu backend **adına** bakmaz; `LayerSpec` + backend
`capabilities`'e bakar (base-hermes `PersistenceCapabilities` ilkesinin devamları:
örn. `FullTextIndex::transactional() == false` ise store yazma ile index yazma
arasında `outbox` tablosu kullanılır).

### 8.2 Migration stratejisi

1. **Şema sürümleme**: her backend store'unda `memory_schema_migrations(id, version, applied_at, checksum)`.
   Migration'lar `hermes-storage::migrate` modülünde numaralı `.sql` dosyaları; checksum uyuşmazlığı
   → `MigrationConflict` hatası (fail-closed, sessiz düzeltme yok).
2. **Embedding model sürümü**: `EmbeddingRef.model_id` kayıt başına saklanır. Model değişince
   arka plan **re-embed görevi** değişen modelin kayıtlarını yeniden üretir; bitmeden eski
   vektörler sorgulanmaya devam eder (dual-read: eski model NS'yi de sorgu, skorla birleştir).
   Eş zamanlı iki model aynanda yaşayabilir (namespace izolasyonu bunu mümkün kılar).
3. **SQLite → PostgreSQL geçişi**: local-first'ten dağıtıma geçiş tek yönlü export/import'dur
   (`memory export --tenant X --format parquet` benzeri CLI; record'lar kendini tanımlayan
   provenance ile taşınır). Geri dönüş desteklenmez; L5'e geçen kayıt local'e asla geri inmez
   (Bölüm §10 politikası).
4. **Sıfır-downtime okuma**: WAL modundaki SQLite'a karşı okumalar read-pool'dan
   (base-hermes `_holder.py` kalıtımı: tek writer, sınırlı `mode=ro` havuzu, periyodik
   PASSIVE checkpoint).

---

## 9. Güvenlik ve doğruluk: onaylı yazma, çıkarım policy'si, dedup, provenance

> PLAN §6'nın "en önemli noktası": **Agent'ın hatalı bir çıkarımı kalıcı hafızaya
> gerçekmiş gibi yazmasını önle.** Bu bölümün tamamı o cümlenin tasarımıdır.

### 9.1 Provenance tier + terfi (promotion) kuralı

Temel değişmez (**invariant M-1**): `Confidence::Inferred` veya `Hypothetical` tier'lı
bir kayıt `Active` statüsüne **asla** otomatik gelemez. Yazıldığında `Candidate` olur;
terfi yalnızca üç kapıdan geçer:

```text
AgentInference (Candidate)
    │
    ├─ (a) Kullanıcı onayı  → Approved → Active          [onay kapısı, §9.2]
    ├─ (b) Tool doğrulaması → ToolObservation kaydı çapraz referansla bağlanır
    │        (özel durum: iki bağımsız kaynak aynı iddiayı destekler →
    │         policy `auto_promote_confirmed_pairs = true` ise terfi)  [default KAPALI]
    └─ (c) 7 gün onaysız → Archived (retrieval'da görünmez, veri durur)
```

- `UserStated` → doğrudan `Active` (kullanıcı zaten söyledi).
- `ToolObservation` → `Active` ama artifact referansı zorunlu; artifact yoksa
  `Candidate`'a düşer (doğrulanamayan gözlem).
- `SystemDerived` (compression özetleri vb.) → `Active`, ama `source.process` izi
  zorunlu — yani "bu bilgi aslında bir önceki model cümlesinden türetildi" ayırt edilebilir.
- **Silme asla sessiz değildir**: `forget(Hard)` audit kaydı + `lineage` girdisi üretir.

### 9.2 Kullanıcı onaylı güncelleme akışı (base-hermes write_approval kalıtımı)

```text
1. memory tool çağrısı (remember/update)  →  MemoryPolicy::classify_write
2. Verdict = StageForApproval ise:
     - _pin eşdeğeri: onay istenen değişiklik, İNCELEME ANINDAKİ mevcut kayıt
       kimliğiyle (MemoryId + updated_at) sabitlenir. Onay sırasında kayıt
       değiştiyse replay REDDER ("stale approval") — base-hermes
       `_pin_matched_entries` TOCTOU korumasının karşılığı.
     - PendingApproval kaydı store'a yazılır (id, payload, summary, origin, ts).
     - Tool sonucu: {"staged": true, "pending_id": ...} — model yazmanın
       gerçekleştiğini SANMASIN diye sonuç metni açıkça "staged" der.
3. Onay yüzeyleri: `hermes memory review` CLI, API endpoint (§11), gateway mesajı.
4. Onaylanınca: payload'ın AYNISI store'a yazılır (replay), lineage pin'e bağlanır.
5. Gözetimsiz ortam (cron, background subagent): destructive op (update/forget)
   ASLA uygulanmaz — yalnızca stage edilir (base-hermes fail-closed kuralının
   aynısı). `add` da Candidate olarak yazılır; terfi yine kullanıcıya kalır.
```

Onay kuyruğunun taşınması: `PendingApprovals` repository (PersistenceBackend'e yeni
bir port olarak eklenir — 22 repository modeline uygun).

### 9.3 Duplicate detection

İki evreli, hem yazma hem retrieval sırasında çalışır:

1. **Aday üretimi**: aynı tenant+layer içinde normalize edilmiş metin (whitespace/
   typography-fold — base-hermes `_MATCH_FOLD` taşıması) ve embedding benzerliği
   (cosine ≥ 0.93) ile aday çiftler.
2. **Karar** (`MemoryPolicy::duplicates`):
   - Aynı tier → **keep-newer**, eski kayıt `lineage` ile yeniye bağlanır.
   - Farklı tier → **higher-tier kazanır** (kullanıcı söylediği, modelin sonraki
     parafrazını ezer — bu kritik yön: dedup asla kullanıcıyı model lehine ezemez).
   - Çelişki (aynı subject-predicate, zıt object) → eski relation `retire_relation`,
     yenisi candidate (L3'te çelişki sessizce üzerine yazılmaz — geçmiş korunur).

### 9.4 Source provenance disiplini

- Her kayıtta `MemorySource` zorunlu; retrieval çıktısında her blok provenance
  satırıyla render edilir (model, bilgiyi "nasıl bildiğini" görebilir ve yanlış
  kaynağı sorgulayabilir).
- `InjectedContext.blocks[i]` içinde `provenance: MemorySource` alanı model
  görünürlüğünde; **validasyon**: context builder (§7) provenance'sız blok render
  etmeyi derleme hatası yapar (tip düzeyinde garanti).
- Injection scan: `MemoryPolicy::scan_content` strict tarama — memory, prompt
  yüzeyine yakın olduğundan **persist before scan** yasaktır: scan Reject → yazma
  hiç oluşmaz (base-hermes "poisoned entry persists" sınıfı).

### 9.5 Agent davranışsal kuralı (§5 tool şemasına yazılacak)

`memory_remember` tool'un şema açıklaması, base-hermes disiplinini taşır:
*kağıt üstünde doğrulanamayan çıkarımları `kind: "candidate"` ile yaz; kesin
kullanıcı bilgilerini `kind: "fact"` ile yaz; "gerçekmiş gibi" yazım tool
şemasında enum ile engellenir.* Yanlış kullanım audit'te izlenebilir.

---

## 10. Profile/tenant izolasyonu — "profiles are islands"

base-hermes'in en sert derslerinin birebir taşınması:

1. **`ProfileScope` port'u** `hermes-core`'a taşınır (aynı semantik: çözümlenmiş
   `profile_dir` + `home_key` normcase eşitliği; handle scope'a bağlı, verb scope almaz).
   Her `MemoryStore` instance'ı **tek** ProfileScope'a bağlanır; ikinci profile'ın
   datasına bu handle'dan erişmek tip düzeyinde mümkün değildir.
2. **Tenant = profilin üstü**: local modda `TenantId` profile'dan türetilir
   (tek-tenant); L5 sync açıkken bir organizasyon `TenantId`'si atanır ve L5 kayıtları
   tenant kolonuyla PG'de yaşar. Local profile ↔ org tenant arasında **varsayılan duvar**:
   L5'e yazma ancak açık opt-in (`memory.org.sync = true`) ve approved kayıtlarla olur.
3. **Zamansal hop izolasyonu**: base-hermes'in `spawn_context_thread` dersi — Rust
   tarafında karşılığı, tokio görevlerinin scope dışına taşınan `TenantId`'yi
   **task-local** (`tokio::task_local!`) taşıması ve scope'suz göreve düşen her
   `MemoryStore` çağrısının `MemoryError::UnscopedTenant` ile fail-closed olması.
   (Kod `os.environ` benzeri global'den kiracı tahmin EDEMEZ.)
4. **Multiplex tekniği**: bir runtime süreci birden fazla profile'a hizmet edebilir
   (gateway); o zaman her profile için ayrı `MemoryEngine` örneği kurulur — instance
   paylaşımı yasak (base-hermes MemoryManager "refuses an instance another profile's
   manager already bound" sözleşmesi).
5. **Subagent izolasyonu**: delegation çocukları (§9 PLAN) memory'ye **yalnızca-oku**
   erişir ve `remember` tool'u şemalarından düşer (base-hermes `leaf` rolü aynı kuralı
   uygular); çocuk yazması parent'ın tenant'ına asla sızamaz.

---

## 11. Diğer engine'lerle entegrasyon

### 11.1 Context Builder (PLAN §7)

`hermes-context`'un `ContextBuilder`'ı, context'i kurarken memory engine'i
**tüketicisi** olarak görür:

```rust
/// hermes-context tarafından çağrılan retrieval API'si (memory engine tarafı).
impl MemoryEngine {
    /// ContextBuilder'ın memory slot'u için tek giriş noktası.
    /// Bütçe kararı context engine'e ait; memory engine sadece ona uyar
    /// ve kullandığı token'ı raporlar (bölüşüm politikası §7'nin işi).
    pub async fn retrieve_for_context(&self, req: RetrievalRequest)
        -> MemResult<InjectedContext>;
    /// Sıradaki turn için önden ısıtma (§7.3 akışı).
    pub fn prime_prefetch(&self, query: String) -> PrefetchTicket;
}
```

Kural: memory engine token sayma/bölme politikasını İCRA ETMEZ, uyar. `InjectedContext`
zaten `tokens_used` rapor eder; ContextBuilder uymazsa `budget`'ı düşürüp yeniden
istenir (en fazla 1 retry — sonsuz döngü koruması).

### 11.2 Agent loop tool'ları (PLAN §5 "Memory: Remember, recall, update")

Tool Engine registry'sine üç tool (`memory` toolset'i):

| Tool | İş | Notlar |
| --- | --- | --- |
| `memory_remember` | Yazma (Candidate/Active; §9 akışı) | JSON çıktı; `staged: true` durumunda model açıkça bilgilendirilir. Approval callback §5'in mevcut onay altyapısını kullanır. |
| `memory_recall` | `retrieve_visible` (injection'sız 4 aşama) | Skorlu, provenance'lı liste; token'da kırpılır (base-hermes `_READ_MAX_CONTENT` dersi: satır/kayıt başına zorunlu üst sınır). |
| `memory_forget` | `forget(Retire)` | `Hard` silme tool'da YOK (yalnızca CLI/API). |

Agent loop'a ek **implicit** entegrasyon: turn sonlarında `prime_prefetch`, turn
başında cache'ten injection (§7.3). Bu, tool çağrısından bağımsızdır — model
istediğinde de, istemediğinde de (arşiv bilgi) doğru bağlam hazır olur.

### 11.3 Skills & Learning (§8)

L4 kayıtları `SkillRef` ile skill store'una işaret eder. Learning loop, skill
başarı/başarısızlık metriklerini L4 `ProceduralMetrics`'e yazar (onaylı yazma
burada geçerlidir: metrik güncellemesi `SystemDerived` tier'ındadır, içerik
değişikliği değildir).

### 11.4 Multi-Agent (§9) ve Gateway (§11)

- Delegation: çocuğun `RetrievalEngine` görünümü parent tenant'ına kilitli, read-only.
- Gateway: her platform adapter'ı kendi profile scope'unu taşır; memory injection
  gateway üzerinden gelen mesajlarda da user-message yoluyla yapılır.

---

## 12. Test stratejisi ve kabul kriterleri

### 12.1 Test katmanları

1. **Backend contract testleri** (`hermes-testing::memory_contracts`): jenerik test
   süiti; her implementasyon (SQLite, Postgres, RAM, Qdrant) aynı senaryoları koşar:
   - write→query→update→forget döngüsü, sayfalama, tenant izolasyonu (cross-tenant
     query sıfır sonuç), status geçişleri, lineage bütünlüğü.
   - Hata sınıfları: transient vs permanent ayrımı, fence/kilit yarışı (paralel
     yazıcı testi).
   - Vektör sözleşme testleri: upsert→search→delete determinizmi, boyut uyuşmazlığı
     reddi, namespace kaçış testi (başka tenant NS'sine sorgu = boş + uyarı log).
2. **Politika ünite testleri** (saf fonksiyonlar): tier matrisi (her `MemorySource`
   × hedef katman → beklenen verdict), decay fonksiyonu monotonluk + belirli
   tarihler, dedup kararları (eşit tier, çelişki, alias eşleşmesi), injection scan
   corpus'u (bilinen payload'lar → Reject).
3. **Onay akışı E2E** (gerçek import, temp home — base-hermes rubriği): stage → pin →
   değişen kayıt → stale approval reddi → onaylı replay → audit izi.
4. **Retrieval kalitesi mini-eval**: `benchmarks/memory-eval/` altında golden set:
   ~50 sorgu × beklenen kayıt kimlikleri (recall@5, MRR), her PR'da karşılaştırılabilir
   skor raporu (Criterion ile latency p50/p99 yanında). Hedef taban çizgisi: ilk
   sürümde recall@5 ≥ 0.8 golden set üzerinde; regresyon −0.05'i aşarsa CI uyarır.
5. **Yük/yorgunluk testi**: 100K L2 kayıt üzerinde discovery sorgusu p95 < 50ms
   (SQLite, FTS5); re-embed arka plan görevi sırasında okuma gecikmesi bozulmaz.

### 12.2 Kabul kriterleri (Phase 2 çıkışı)

- [ ] Beş katmanın üçü (L1/L2/L3) contract testleriyle yeşil; L1 diske asla yazmaz (test ile kanıt).
- [ ] `AgentInference` kaydı, onaysız `Active` olamaz — invariant M-1'in ünite+E2E kanıtı.
- [ ] Onay akışı: stale-onay reddi dahil E2E senaryosu geçer.
- [ ] Golden-set mini-eval CI'da çalışır ve raporlanır.
- [ ] Tenant izolasyonu: çapraz-tenant sorgu/çapraz-NS vektör sorgusu testte sıfır sonuç + fail-closed.
- [ ] Qdrant ve Tantivy feature kapalıyken binary derlenir ve fallback kanallarıyla mini-eval skoru
      raporlanır (degraded ama işlevsel).

---

## 13. Phase haritası (PLAN §15 hizalı)

| Phase | Memory işi | Detay |
| --- | --- | --- |
| **Phase 1** | Altyapı tohumu | `MemoryRecord`/ID tipleri `hermes-core`'a; SQLite persistence (agent session) memory'nin L2 ham maddesini hazırlar. Memory engine kodu YAZILMAZ (§15: Phase 1 = core). |
| **Phase 2** | **L1 + L2 canlı** | `hermes-memory` portları + L1 RAM store + L2 SQLite (FTS5) + `MemoryStore`/`FullTextIndex` impl'leri; pipeline'ın keyword+temporal kanalları; `memory_*` tool'ları; onay akışı (pending store); decay v1 (recency ağırlık); contract testler + mini-eval v1. |
| **Phase 2→3** | **L3 canlı** | Entity/Relation tabloları + `GraphLayer` (SQLite), vector kanal (yerleşik vektör + opsiyonel Qdrant), dedup v2 (embedding tabanlı), graph kanalı pipeline'da. |
| **Phase 3** | **L4 + L5** | L4 skill index/metric'leri (§8 learning loop ile aynı sürümde); L5 PostgreSQL + org tenant yönetimi + opt-in sync; Tantivy opsiyonu; re-embed arka plan görevi; multi-node PG deployment. |
| **Phase 4** | Tuning | Reranker modelleri, eval genişletme (200+ golden sorgu), performans lab (§13) ölçümleri. |

---

## 14. Açık sorular ve riskler

| # | Konu | Soru/risk | Önerilen yaklaşım |
| --- | --- | --- | --- |
| 1 | **Embedding maliyeti** | Remote embedding (OpenAI vb.) L2 her turn yazılırsa maliyet ve gecikme büyür; local model (384-dim) kalitesi macOS/Windows RAM maliyeti | Varsayılan **local** (`fastembed`-tipi ONNX, ~90MB); remote opt-in + `cost_profile` bütçe kapısı; embedding'i turn başına değil "flush/anlamlı olay" tetiklemeli yapmak. Phase 2'de ölçülür. |
| 2 | **Local vs remote reranker** | Cross-encoder rerank kaliteyi artırır ama her recall'a LLM çağrısı koyar | Varsayılan kapalı; açılış anahtarı eval skoruna bağlanır (mini-eval'da +X kalite kanıtlanmadan açılmaz). |
| 3 | **sqlite-vec olgunluğu** | Yerleşik vektör fallback'inin 100K+ vektörde hızı | Qdrant'ı "distributed" geçişte zorunlu kılmak; fallback sadece ≤~50K vektör hedefiyle. Benchmark Phase 2 sonu. |
| 4 | **Onay yorgunluğu** | Her çıkarım onaya düşerse kullanıcı boğulur | Onay yalnız L3 (fact/relation) terfileri + destructive op'lar için; L1/L2 akışı onaysız (ama candidate/immutable lineage korumalı). Toplu onay yüzeyi (`hermes memory review` diff listesi). |
| 5 | **Çoklu embedding model birlikte yaşıyor** | Dual-read karmaşası ve index boyutu | Model sürümü NS'te; eski model 30 gün sonra arşiv. Sadece tek "primary" model aktif retrieve'e katılır. |
| 6 | **L5 tenant modeli** | Organizasyonlar arası paylaşım kuralları (kim hangi projeyi görür) | Phase 3'te ayrı ADR; bu doküman sadece kolon-düzeyi tenant zorunluluğunu sabitler. |
| 7 | **Graph ölçeği** | Derin traversal patlaması (SQLite'ta recursive CTE yok) | depth ≤ 4 sınırı + önceden hesaplanmış komşuluk önbelleği gerekirse Phase 4. |
| 8 | ** Yasal "unutma" (Hard forget)** | Vektör index'te silme gecikmesi → "silindi ama aramada çıktı" riski | `forget(Hard)` önce vektör NS silmesi, sonra satır silmesi (iki fazlı); contract testinde silme-sonrası-arama boşluğu senaryosu. |

---

## 15. Ana tasarım kararları (özet)

1. **Ports-and-adapters**: domain + portlar `hermes-memory`'de, fiziksel backend'ler
   `hermes-storage`'da; infrastruktur domain'e bağımlı, tersi asla.
2. **Tek `MemoryRecord` omurgası**, zorunlu provenance dörtlüsü (source, confidence,
   timestamp, tenant); katman farkı `MemoryContent` enum + `LayerSpec` tablosunda.
3. **L1 = RAM, disk yok, TTL = session**; L1→L2 flush candidate olarak; prompt-cache
   invariant'ı injection her zaman user/tool mesajı yoluyla korunarak genellenir.
4. **Invariant M-1**: `Inferred`/`Hypothetical` kayıt onay/doğrulama olmadan kalıcı
   katmanda `Active` olamaz — §6'nın "en önemli noktası"nın tip + politika düzeyi
   çözümü.
5. **Onay kapısı base-hermes'ten kelimesi kelimesine taşınır**: stage → pin → review →
   replay; stale-onay reddi; gözetimsiz ortamda destructive op fail-closed.
6. **RRF tabanlı hibrit retrieval**, dört paralel kanal; LLM rerank opt-in (maliyet
   kapısı `cost_profile`); recall cache'li arka plan prefetch (base-hermes MemoryManager
   deseni) ve trivial-prompt kısa devresi.
7. **Dedup tier-duyarlı**: higher-tier her zaman kazanır; kullanıcı bilgisi model
   parafrazıyla asla ezilmez; L3 çelişki versiyonlanır (retire, silme yok).
8. **Backend pluggability capability-deklarasyonu ile** (base-hermes
   `PersistenceCapabilities` ilkesi): uygulama backend adına değil ilan edilen
   yeteneklere göre davranır; Qdrant/Tantivy/PG feature-flag.
9. **Profil izolasyonu yapısal**: `ProfileScope`-bağlı handle'lar, task-local tenant,
   scope'suz erişim fail-closed; subagent read-only + remember'sız.
10. **Kalite ölçümü ilk günden**: golden-set mini-eval (recall@5, MRR) CI'da;
    backend-neötr contract test süiti `hermes-testing`'te.
