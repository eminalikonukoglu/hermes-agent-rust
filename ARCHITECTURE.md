# HERMES RUST — Mimari Dokümanı

> **Durum:** Phase 0 — Ajan #2 çıktısı (PLAN §2 "Hedef mimari: Tek binary, modüler runtime" + §18 teknik kararların ADR'leri).
> **Tarih:** 2026-12-04
> **Kaynak plan:** [`PLAN.md`](./PLAN.md) §2, §3–§10, §18
> **Referans kod tabanı:** `base-hermes/` (orijinal Hermes Python; salt-okunur referans — özellikle kök `AGENTS.md`'in iki değişmezi: *per-conversation prompt caching is sacred* ve *the core is a narrow waist*).
> **İlişkili dokümanlar:** `docs/adr/0001–0004`, modül detay tasarımları `docs/NN-*.md` (diğer ajanlar).

Bu doküman bağlayıcı **katman sözleşmesidir**: hangi crate kime bağımlı olabilir, yeni bir yetenek nereye eklenir, genel kod konvansiyonları nelerdir. Modül içi detay tasarım (trait imzaları, veri modelleri) ilgili ajanların kendi `docs/NN-*.md` dokümanlarına aittir; bu doküman onların uyması gereken çerçeveyi çizer.

---

## 1. Tasarım hedefleri ve kısıtlar

PLAN'ın üç prensibi mimariye şu şekilde yansır:

| Prensip | Mimari karşılığı |
| --- | --- |
| **Feature parity** | Her bir base-hermes yeteneği (§1 tablosu) crate hiyerarşisinde bir yuva bulur; hiçbir yetenek "core'a gömülerek" kolaylaştırılmaz — edge'lerde (adapter/tool/skill/plugin) yaşar. |
| **Performance first** | Tek process, zero-copy eğilimli veri yolları (`Arc`/`Bytes`), async-first Tokio, ölçülebilir her katman (`benchmarks/`). |
| **Open ecosystem** | Tüm uzatma noktaları trait tabanlıdır (`hermes-core` sözleşmeleri); provider/tool/plugin eklemek çekirdeğe dokunmayı gerektirmez. |

Kritik kısıt (PLAN §2): **`hermes-core` hiçbir provider, browser backend veya veritabanına bağımlı OLAMAZ.** Core yalnızca sözleşme (tip + trait) tanımlar; somut uygulamalar altındaki/yanındaki adapter crate'lerinde yaşar ve `hermes-runtime` içinde kompozisyonda birleştirilir.

---

## 2. Katman diyagramı

Ok yönü **hizmet akışıdır**: alt katman, üstündeki katmanı besler. Bağımlılık yönü bunun tam tersidir — üst katman, alt katmana bağımlıdır (hiçbir katman yukarıya bakmaz).

```mermaid
flowchart BT
    subgraph INFRA["4 · Altyapı (Infrastructure)"]
        direction TB
        TOK["Tokio async runtime"]
        DB["SQLite (local-first) · PostgreSQL (merkezi)"]
        VEC["Qdrant — pluggable vector DB"]
        HTTP["HTTP istemci/sunucu"]
        FSY["Dosya sistemi"]
    end

    subgraph BASE["3 · Temel hizmet crate'leri"]
        direction TB
        STO["hermes-storage — SQLite/PG/FTS5 adaptörleri"]
        SEC["hermes-security — politika · onay · sırlar · audit"]
        OBS["hermes-observability — tracing · metrik · OTel"]
    end

    subgraph WAIST["2b · Dar bel (narrow waist) — sözleşme katmanı"]
        HC["hermes-core — alan tipleri + temel trait'ler<br/>(ModelProvider · Tool · MemoryStore · hata · id)"]
    end

    subgraph ENG["2a · Çekirdek motorlar (Core Engines)"]
        direction TB
        AGENT["hermes-agent — loop · session · streaming"]
        PLA["hermes-planner"]
        STA["hermes-state"]
        PRV["hermes-providers — routing · fallback"]
        TLS["hermes-tools — registry · dispatch"]
        MEM["hermes-memory — L1..L5"]
        CTX["hermes-context — compress · budget"]
        SK["hermes-skills"]
        LR["hermes-learning"]
        MC["hermes-mcp"]
        MA["hermes-multiagent"]
        SCH["hermes-scheduler"]
        PLG["hermes-plugins"]
        VOI["hermes-voice"]
    end

    subgraph COMP["1 · Kompozisyon (runtime)"]
        RT["hermes-runtime — tek 'hermes' binary'si<br/>feature flag'ler · wiring · main()"]
    end

    subgraph IFACE["0 · Arayüzler (Interfaces)"]
        direction TB
        CLIB["hermes CLI (runtime binary içinden)"]
        APIC["hermes-api — OpenAI-uyumlu HTTP"]
        GWC["hermes-gateway — 25+ messaging platformu"]
        ACPC["hermes-acp — IDE entegrasyonu"]
        DESK["Desktop / TUI / Dashboard (gateway+api üzerinden)"]
    end

    INFRA --> BASE
    INFRA -.doğrudan erişim.-> ENG
    WAIST --> BASE
    WAIST --> ENG
    BASE --> ENG
    ENG --> COMP
    COMP --> IFACE
```

Okuma notları:

- **`hermes-core` grafiğin en derindeki hermes crate'idir:** kimseye bağımlı değildir, herkes ona bağımlıdır. "Dar bel" budur — bütün veri ve çağrılar bu ince sözleşme katmanından geçer.
- **Altyapı** (Tokio, SQLite, PostgreSQL, Qdrant, HTTP, fs) harici teknolojidir; crate'ler ona yalnızca `hermes-storage`, `hermes-observability` ve ilgili adapter crate'leri üzerinden dokunur. Motorlar doğrudan sürücü çağırmaz (kesikli ok yalnız istisnai, gerekçeli doğrudan erişim içindir; varsayılan kapalıdır).
- **Arayüzler** (CLI/API/Gateway/ACP/Desktop) tek `hermes` binary'sinin farklı giriş kapılarıdır; hepsi aynı `hermes-agent` çekirdeğine bağlanır — platform başına ayrı agent mantığı YOKTUR (PLAN §11).

---

## 3. Crate bağımlılık grafiği

PLAN §2 ağacındaki **34 crate'in tamamı** aşağıdadır. Ok `A --> B` = "A, B'ye bağımlıdır". `hermes-runtime` kenarları kesiklidir: kompozisyon köküdür ve provider/tool bağımlılıkları feature flag'lere bağlıdır. `hermes-testing` normal bağımlılık değil, her crate'in **dev-dependency**'sidir (grafte yalnız `hermes-core`'a bağımlı olarak gösterilmiştir).

```mermaid
graph TD
    subgraph G1["Kompozisyon"]
        RT["hermes-runtime"]
    end

    subgraph G2["Arayüzler"]
        GW["hermes-gateway"]
        API["hermes-api"]
        ACP["hermes-acp"]
    end

    subgraph G3["Yetenek motorları"]
        AG["hermes-agent"]
        SK["hermes-skills"]
        LR["hermes-learning"]
        MCP["hermes-mcp"]
        MA["hermes-multiagent"]
        SCH["hermes-scheduler"]
        PLG["hermes-plugins"]
        VOI["hermes-voice"]
    end

    subgraph G4["Çekirdek motorlar"]
        STA["hermes-state"]
        PLA["hermes-planner"]
        PRV["hermes-providers"]
        TLS["hermes-tools"]
        MEM["hermes-memory"]
        CTX["hermes-context"]
    end

    subgraph G5["Provider adaptörleri"]
        PO["hermes-provider-openai"]
        PA["hermes-provider-anthropic"]
        PG["hermes-provider-google"]
        POR["hermes-provider-openrouter"]
        POL["hermes-provider-ollama"]
        PC["hermes-provider-compatible"]
    end

    subgraph G6["Tool adaptörleri"]
        TT["hermes-tool-terminal"]
        TF["hermes-tool-filesystem"]
        TB["hermes-tool-browser"]
        TW["hermes-tool-web"]
        TC["hermes-tool-code"]
    end

    subgraph G7["Temel katman"]
        SEC["hermes-security"]
        OBS["hermes-observability"]
        STO["hermes-storage"]
        TST["hermes-testing (dev-dep)"]
        HC["hermes-core"]
    end

    %% Temel katman
    SEC --> HC
    OBS --> HC
    STO --> HC
    TST --> HC

    %% Çekirdek motorlar
    STA --> HC
    STA --> STO
    PLA --> HC
    PRV --> HC
    TLS --> HC
    MEM --> HC
    MEM --> STO
    CTX --> HC

    %% Provider adaptörleri
    PO --> PRV
    PO --> HC
    PA --> PRV
    PA --> HC
    PG --> PRV
    PG --> HC
    POR --> PRV
    POR --> HC
    POL --> PRV
    POL --> HC
    PC --> PRV
    PC --> HC

    %% Tool adaptörleri
    TT --> TLS
    TT --> HC
    TT --> SEC
    TF --> TLS
    TF --> HC
    TF --> SEC
    TB --> TLS
    TB --> HC
    TB --> SEC
    TW --> TLS
    TW --> HC
    TW --> SEC
    TC --> TLS
    TC --> HC
    TC --> SEC

    %% Yetenek motorları
    AG --> HC
    AG --> STA
    AG --> PLA
    AG --> PRV
    AG --> TLS
    AG --> CTX
    AG --> SEC
    SK --> HC
    SK --> TLS
    LR --> HC
    LR --> SK
    LR --> MEM
    MCP --> HC
    MCP --> TLS
    MA --> HC
    MA --> AG
    SCH --> HC
    SCH --> AG
    SCH --> STA
    PLG --> HC
    PLG --> TLS
    PLG --> SEC
    VOI --> HC

    %% Arayüzler
    GW --> HC
    GW --> AG
    API --> HC
    API --> AG
    ACP --> HC
    ACP --> AG

    %% Kompozisyon (feature flag'e bağlı kenarlar kesikli)
    RT --> HC
    RT --> SEC
    RT --> OBS
    RT --> STO
    RT --> STA
    RT --> PLA
    RT --> PRV
    RT --> TLS
    RT --> MEM
    RT --> CTX
    RT --> AG
    RT --> SK
    RT -.-> LR
    RT -.-> MCP
    RT -.-> MA
    RT -.-> SCH
    RT -.-> PLG
    RT -.-> VOI
    RT -.-> GW
    RT -.-> API
    RT -.-> ACP
    RT -.-> PO
    RT -.-> PA
    RT -.-> PG
    RT -.-> POR
    RT -.-> POL
    RT -.-> PC
    RT -.-> TT
    RT -.-> TF
    RT -.-> TB
    RT -.-> TW
    RT -.-> TC
```

### 3.1 Katman kuralları

| Katman | Crate'ler | Bağlı olabilir | Kesinlikle bağlı olamaz |
| --- | --- | --- | --- |
| **L0 — Temel** | `hermes-core` | Yalnız harici temel kütüphaneler (serde, tokio-util, tracing…) | Herhangi bir `hermes-*` crate'i; **somut** provider/browser/DB sürücüsü |
| **L0 — Temel hizmet** | `hermes-security`, `hermes-observability`, `hermes-storage`, `hermes-testing` | `hermes-core` | Motorlar (L1+), arayüzler, kompozisyon |
| **L1 — Çekirdek motorlar** | `hermes-state`, `hermes-planner`, `hermes-providers`, `hermes-tools`, `hermes-memory`, `hermes-context` | L0 | L2+, birbirleri (motor-motor çapraz bağımlılık yasak; ihtiyaç duyulan sözleşme `hermes-core`'da yaşar) |
| **L2 — Adaptörler (edge)** | `hermes-provider-*` (6), `hermes-tool-*` (5) | İlgili motor crate'i + `hermes-core`; exec-yetenekli tool'lar + `hermes-security` | Birbirleri, `hermes-agent`, arayüzler |
| **L3 — Yetenek motorları** | `hermes-agent`, `hermes-skills`, `hermes-learning`, `hermes-mcp`, `hermes-multiagent`, `hermes-scheduler`, `hermes-plugins`, `hermes-voice` | L0–L2 (iç sıra: `agent` → `multiagent`/`scheduler`; `skills` → `learning`) | Arayüzler (L4), kompozisyon (L5) |
| **L4 — Arayüzler** | `hermes-gateway`, `hermes-api`, `hermes-acp` | `hermes-agent` + `hermes-core` | Birbirleri, L2 somut adapter crate'leri |
| **L5 — Kompozisyon** | `hermes-runtime` | Herkes (feature flag'ler üzerinden) | — (somut tiplerin birleştirildiği TEK yer) |

İhlal önleme:

1. **Derleyici zaten döngüyü engeller** — Cargo crate döngüsünü derleme hatası yapar.
2. Katman ihlalleri (örn. bir L1 motorunun L3 crate'e bağımlılığı) derleyicinin yakalamadığı bir hatadır; Phase 1'de `cargo metadata` tabanlı küçük bir **boundary check** script'i CI'a eklenmelidir (base-hermes'in `boundary_lint.py` karşılığı).
3. Crate'ler yalnızca hedef crate'in **public API'sine** bağımlı olur; iç modül yolları API değildir (base-hermes kuralı: re-export şimi yok).

### 3.2 Katman-1'de (L1 motorlar) kim var ve neden

- **`hermes-state`** — session/mesaj durum modeli; kalıcılığı `hermes-core`'daki saklama trait'leri + `hermes-storage` üzerinden yapar (SQLite'sız test edilebilir).
- **`hermes-planner`** — görev ayrıştırma ve plan temsili; agent loop'a saf girdi üretir.
- **`hermes-providers`** — provider kayıt defteri, router, fallback zinciri, sağlık skoru (PLAN §4). Trait'in kendisi core'dadır; burada *seçim politikası* yaşar.
- **`hermes-tools`** — registry/scheduler/executor (PLAN §5). Tool trait'i core'dadır; burada *yürütme politikası* (paralellik, bağımlılık grafiği, timeout, onay callback'i) yaşar.
- **`hermes-memory`** — L1–L5 katmanlı hafıza + hibrit retrieval (PLAN §6); `hermes-storage` üzerinden kalıcı katmanlara yazar.
- **`hermes-context`** — dinamik derleme, sıkıştırma, token bütçesi (PLAN §7); `hermes-memory` ile trait üzerinden konuşur (doğrudan bağımlılık yok).

---

## 4. Modular monolith: tek binary, feature flag'li runtime

**Karar (PLAN §18):** Önce modular monolith. İlk günden mikroservis kurulmaz. (ADR `0001-modular-monolith.md`)

- Kullanıcı tek bir `hermes` binary'si indirir; tüm alt sistemler aynı process'te, aynı Tokio runtime'ında çalışır.
- Modül sınırı = crate sınırı. Monolith *olsa da* crate'ler arası bağ yalnızca trait'ler + kompozisyondur; bu, "dağıtık execution ihtiyacı kanıtlandığında" bir crate'in ayrı servis olarak çıkarılmasını maliyetli kılmaz.
- Binary hedefi `hermes-runtime` içindedir (`src/main.rs` — Phase 1, Gün 7 "CLI çalıştır" adımında eklenir). Kompozisyon sırası: config yükle → observability kur → storage/security bağla → provider'ları kaydet → tool'ları kaydet → agent'ı inşa et → seçilen arayüzü (CLI/api/gateway/acp) başlat.

### 4.1 Feature flag haritası (`hermes-runtime`)

| Feature grubu | Flag'ler | Crate'ler | Varsayılan |
| --- | --- | --- | --- |
| Provider adaptörleri | `provider-openai`, `provider-anthropic`, `provider-google`, `provider-openrouter`, `provider-ollama`, `provider-compatible` | `hermes-provider-*` | ✅ (P0) |
| Tool adaptörleri | `tool-terminal`, `tool-filesystem`, `tool-browser`, `tool-web`, `tool-code` | `hermes-tool-*` | ✅ (P0) |
| Yüksek seviye alt sistemler | `learning`, `multiagent`, `scheduler`, `plugins`, `voice`, `gateway`, `api`, `acp` | ilgili crate | ❌ (opt-in; P2'ler) |
| Tam kurulum | `full` | yukarıdakilerin tamamı | — |

Sabit (flag'siz) çekirdek: `hermes-core`, `hermes-security`, `hermes-observability`, `hermes-storage`, `hermes-state`, `hermes-planner`, `hermes-providers`, `hermes-tools`, `hermes-memory`, `hermes-context`, `hermes-agent`, `hermes-skills`, `hermes-mcp` — PLAN §20'deki P0+P1 yürütme hattı.

Bu model üç derleme profili verir: **slim** (yalnız core+state, gömülü kullanım), **default** (P0 agent + P0 provider/tool seti), **full** (tüm ekosistem). Benchmark'lar üç profil için ayrı raporlanır.

### 4.2 Neden mikroservis değil

- Tek kişilik geliştirme ölçeği (PLAN §15): operasyonel yük minimum kalmalı.
- Agent runtime'ı stateful'dur (session, memory, prompt cache); servis sınırı çıkarmak cache yerleşimini bozar (base-hermes dersini bkz. §6).
- Dağıtık ihtiyaç kanıtlanırsa çıkarma sırası: `hermes-gateway` (I/O-yoğun, stateless'a en yakın) → `hermes-scheduler` → multi-agent worker havuzu. Hepsi zaten `hermes-agent` + core sözleşmeleriyle konuştuğu için protocol (RPC) yalnız kompozisyon katmanına eklenir.

---

## 5. Veri akışı: kullanıcı girdisinin agent loop'tan geçişi

PLAN §3 diyagramının crate eşlemesi:

```mermaid
flowchart TD
    U["KULLANICI GİRDİSİ<br/>CLI · hermes-api · hermes-gateway · hermes-acp"] --> SM["SESSION MANAGER<br/>hermes-agent · hermes-state (→ hermes-storage)"]
    SM --> CB["CONTEXT BUILDER<br/>hermes-context (+ hermes-memory retrieval hattı)"]
    CB --> MR["MODEL ROUTER<br/>hermes-providers (latency · maliyet · yetenek · sağlık)"]
    MR --> REQ["LLM REQUEST<br/>hermes-core::ModelProvider → hermes-provider-*"]
    REQ --> RP["RESPONSE PARSER<br/>hermes-agent (streaming tool-call ayrıştırma, id/korelasyon)"]
    RP -->|normal yanıt| FIN["FINAL RESPONSE → giriş kapısı crate'i"]
    RP -->|tool çağrısı| PE["POLICY ENGINE<br/>hermes-security + hermes-tools onay callback'i"]
    PE --> TS["TOOL SCHEDULER<br/>hermes-tools (bağımlılık grafiği · rate limit)"]
    TS --> EXE["PARALLEL EXECUTION<br/>hermes-tool-* · hermes-plugins (WASM) · hermes-mcp"]
    EXE --> RN["RESULT NORMALIZER<br/>hermes-tools (+ redaction: hermes-security)"]
    RN --> CU["CONTEXT UPDATE<br/>hermes-context + hermes-state (transcript kalıcılığı)"]
    CU -->|yeni tur| REQ
```

Adım–crate eşleme tablosu:

| §3 adımı | Sorumlu crate · modül | Not |
| --- | --- | --- |
| Kullanıcı girdisi | `hermes-api` / `hermes-gateway` / `hermes-acp` / CLI (`hermes-runtime`) | Mesaj normalizasyonu, kimlik çözümleme (gateway'de), oturum yönlendirme |
| Session Manager | `hermes-agent` (session manager) + `hermes-state` | Session yükleme/kurtarma; kalıcılık `hermes-storage` |
| Context Builder | `hermes-context` (+ `hermes-memory`) | Token bütçesi, cache-stable sistem promptu, tool sonuç sıkıştırma |
| Model Router | `hermes-providers` | Strateji: latency/maliyet/kalite/yetenek; fallback zinciri; health score |
| LLM Request | `hermes-core::ModelProvider` sözleşmesi; çağıran `hermes-provider-*` | Streaming; timeout/retry `hermes-providers`'ta |
| Response Parser | `hermes-agent` | Streaming tool-call ayrıştırma, tool-call ID/korelasyon, structured output |
| Policy Engine | `hermes-security` (+ `hermes-tools` onay callback'i) | İzin kapsamları, approval, audit olayı |
| Tool Scheduler | `hermes-tools` | Bağımlılık-grafikli sıralama, bağımsız çağrıları paralelleştirme |
| Parallel Execution | `hermes-tools` executor → `hermes-tool-*`, `hermes-plugins` (WASM/native/HTTP), `hermes-mcp` | Hepsi aynı `Tool` sözleşmesini uygular |
| Result Normalizer | `hermes-tools` (+ redaction `hermes-security`) | Boyut limitleri, çıktı normalizasyonu |
| Context Update | `hermes-context` + `hermes-state` | Sıkıştırma; transcript/event kalıcılığı |
| Final Response | Giriş kapısı crate'i | Streaming çıkış |

Yan kanallar (aynı veri yolu üzerinde):

- **Learning loop (PLAN §8):** görev tamamlandıktan sonra `hermes-learning` sonucu değerlendirir → desen tespiti → onay → `hermes-skills` kayıt defterine versiyonlanmış skill.
- **Delegasyon (PLAN §9):** `hermes-multiagent` alt görevleri ayrı `hermes-agent` çalıştırmaları olarak açar (izole context, bütçe/izin sınırları), sonuçları agregasyonla birleştirir; `hermes-scheduler` cron/event tetikleyicilerinden `hermes-agent`'ı besler.
- **Plugin hook'ları (PLAN §12):** `hermes-plugins`, lifecycle olaylarını dinler; tool katkısı yine `hermes-tools` registry'sine kaydedilir.

---

## 6. Dar bel: core-as-narrow-waist

base-hermes `AGENTS.md`'in iki değişmezi bu projede de bağlayıcıdır:

> **"The core is a narrow waist; capability lives at the edges."** — Her model tool her API çağrısında gönderilir; yeni bir *core* tool ekleme barı çok yüksektir. Yeni yetenek CLI komutu + skill, service-gated tool veya plugin olarak gelir — core yüzeyine değil.

> **"Per-conversation prompt caching is sacred."** — Geçmiş context'in mutate edilmesi, toolset değişimi veya sistem promptunun yeniden kurulması önbellek kırar. Tek istisna context sıkıştırmasıdır.

Rust tarafına çevrilmiş kurallar:

1. **Footprint ladder** (en üstteki çözen basamak seçilir): mevcut kodu genişlet → CLI komutu + skill (`hermes-skills`) → service-gated tool (`hermes-tools`, `check`-tarzı erişilebilirlik) → plugin (`hermes-plugins`: native/WASM/HTTP) → MCP sunucusu (`hermes-mcp`) → **yeni core tool/trait** (temel, geniş kapsamlı, başka türlü ulaşılamaz — ayrıca ADR gerekçesi ister).
2. **`hermes-core`'a ekleme barı:** core'a giren her tip/trait; (a) en az iki bağımsız tüketicisi olacak, (b) provider/browser/DB özgü detay içermeyecek, (c) arayüzü stabil olacak. Aksi hâlde ilgili edge crate'ine.
3. **Core–plugin geçişi yasak:** core hiçbir somut plugin/tool/provider tipini import etmez; plugin'ler yalnız yayınlanmış sözleşmeleri (`hermes-core` trait'leri + manifest/izin modeli) kullanır.
4. **Prompt-cache kutsallığı bağlayıcı tasarım kısıtıdır:** `hermes-context` sistem promptunu ve toolset listesini tur ortasında değiştirmez; slash-komutu tarzı durum değişiklikleri yeni session'a ertelenir; sıkıştırma tek istisnadır.
5. **Kayıt defteri tek kaynak:** base-hermes'teki `ProviderProfile` dersi — her provider/tool/skill bir kez deklare edilir, diğer katmanlar kayıt defterinden okur; paralel kopya veri tutulmaz.
6. **Makine gerçekleri tek kapıdan:** host/OS/executable tespiti yalnız platform katmanından (`hermes-security`/`hermes-storage` kompozisyon yardımcıları; base-hermes `hermes_platform` karşılığı ortak util olarak core'da durabilir — env-var okumayan, cache'lenen fact fonksiyonları).

---

## 7. Workspace genel konvansiyonları

Workspace kökü: `Cargo.toml` (`resolver = "2"`, üye listesi = PLAN §2'nin 34 crate'i), `rust-toolchain.toml` (stable). Sürümler **yalnızca workspace düzeyinde** sabitlenir; crate'ler `foo = { workspace = true }` yazar.

### 7.1 Hata modeli

- Kütüphane crate'leri **`thiserror`** ile kendi `Error` enum'unu tanımlar; alt crate hataları `#[source]`/`#[from]` ile sarılır (hata zinciri korunur).
- `hermes-core` ortak hata kategorilerini tanımlar (config, provider, tool, storage, policy, `Cancelled`, `Timeout`, budget aşımı) — API/CLI sınırında kategori→HTTP/exit-code eşlemesi tek yerden yapılır.
- **İptal bir hata değil, bir sonuçtur:** `Cancelled` ayrı kategori; `tokio_util::sync::CancellationToken` uzun süren her operasyona geçer.
- `anyhow` yalnız **binary** (`hermes-runtime`), örnekler ve testlerde; kütüphane public API'lerinde somut hata tipi zorunludur.
- `unwrap`/`expect` veri yolunda yasak (workspace lint'i `warn`; CI'da `-D warnings` hedefi).

### 7.2 Trait & async

- Genel sözleşme trait'leri `#[async_trait::async_trait]` + `Send + Sync`; kullanım `Arc<dyn Trait>` ile enjeksiyon.
- Stream dönen imzalar dyn-uyumlu kutulanır: `Pin<Box<dyn Stream<Item = T> + Send>>`.
- Async bağlamda **bloklayan çağrı yok**; zorunlu senkron iş (sync SQLite sürücüsü, ağır fs işlemi) `tokio::task::spawn_blocking`'e.
- Backpressure: sınırlı (`bounded`) mpsc kanalları; `tokio::select!` ile timeout/iptal birleşimi.
- Tüm I/O `tokio::time::timeout` sarmalına girer; retry/backoff politikası sahibi katmanda (`hermes-providers`, `hermes-tools`).
- Trait'e yeni metot eklemek dar beli kalınlaştırır: önce extensions/config yolu düşünülür (bkz. §6.2).

### 7.3 Veri, konfig, gözlemlenebilirlik, güvenlik

- **Serde her yerde:** alan tipleri typed struct; `serde_json::Value` yalnız kenarlarda (tool argüman şemaları, JSON API).
- **Kimlikler:** UUIDv7 (zaman sıralı, indeks dostu); tool-call korelasyon ID'leri span'e bağlanır.
- **Konfig:** TOML dosyası + ortam değişkeni override (PLAN §18). Davranış config'de, **sırlar ayrı kaynakta** (base-hermes kuralı: `.env` yalnız sır).
- **Observability:** `tracing` span'leri motor sınırlarında (tur başlangıcı, provider çağrısı, tool dispatch); OpenTelemetry export opsiyonel feature; metrik adları `benchmarks/` senaryolarıyla hizalı.
- **Güvenlik varsayılanı:** izinler deny-by-default; riskli tool'lar onay akışından geçer; audit olayları immutabledir; çıktı yolunda secret redaction. WASM sandbox'ı tek başına güven sınırı değildir (PLAN §5; ADR `0004`).
- **Prompt cache:** sistem promptu/araç seti stabil prefix'dir (bkz. §6.4); `hermes-context` bunu tip düzeyinde zorunlu kılar.

### 7.4 Kalite donanımı

- `rust-toolchain.toml`: `stable` + `rustfmt` + `clippy`.
- Workspace lint'leri: `unsafe_code = "forbid"`, `missing_docs = "warn"`, clippy `unwrap_used`/`expect_used`/`todo` = `warn` (her crate `[lints] workspace = true` ile opt-in).
- Test katmanları: crate-içi unit (`#[cfg(test)]`), crate-arası entegrasyon (`tests/`), `hermes-testing` sahteleri (fake provider/tool/memory), `benchmarks/` altında Criterion (PLAN §13: p50/p95/p99 zorunlu).
- Hedef: **her crate bağımsız test edilebilir** — bu PLAN §2'nin kritik kararının derleme düzeyindeki garantisi, bağımlılık kuralları §3.1'de zaten bunu dayatır.

---

## 8. ADR dizini

| ADR | Karar | Dosya |
| --- | --- | --- |
| 0001 | Modular monolith önce, mikroservis sonradan (§18) | [`docs/adr/0001-modular-monolith.md`](./docs/adr/0001-modular-monolith.md) |
| 0002 | Tokio, async-first çalışma zamanı (§18) | [`docs/adr/0002-tokio-async-first.md`](./docs/adr/0002-tokio-async-first.md) |
| 0003 | Trait tabanlı provider arayüzü (§18; PLAN §4) | [`docs/adr/0003-trait-based-provider-interface.md`](./docs/adr/0003-trait-based-provider-interface.md) |
| 0004 | Plugin izolasyonu: WASM + OS sandbox (§18; PLAN §5, §12) | [`docs/adr/0004-plugin-isolation-wasm-os-sandbox.md`](./docs/adr/0004-plugin-isolation-wasm-os-sandbox.md) |

---

## 9. Açık konular

1. **`ModelProvider` trait'inin yeri** — bu doküman core'u varsayar (dar bel). Provider tasarım dokümanı sahibiyle doğrulanmalı; eğer `hermes-providers`'a alınırsa §3.1'deki L1 kuralına uygun biçimde yalnız trait taşınır, motor mantığı kalır.
2. **`resolver = "2"` vs Edition 2024'ün varsayılan resolver'ı** — PLAN gereği 2 sabitlendi; resolver 3'e (MSRV-aware) yükseltme ayrı ADR konusu.
3. **SQLite sürücüsü** — `rusqlite` (senkron + `spawn_blocking`) vs `sqlx` (async). `hermes-storage` tasarım sahibinin kararı; §7.2 kısıtları her iki yolu da destekler.
4. **WASM çalışma zamanı ve ABI** — `wasmtime` vs `wasmi`, WIT/component-model sürümü: `hermes-plugins` tasarım dokümanı.
5. **Voice trait yüzeyi** — STT/TTS'in `ModelProvider`'a mı, ayrı bir `VoiceProvider` sözleşmesine mi bağlanacağı.
6. **Desktop/TUI yerleşimi** — PLAN §2'de ayrı crate yok; `hermes-gateway`/`hermes-api` üzerinden mi bağlanacak, `apps/` veya `sdk/` altında mı yaşamalı (base-hermes'te TUI ayrı process'tir).
7. **`hermes-testing` fake API şekli** — sahte provider/tool'ların imzaları, gerçek trait tasarımı netleşince sabitlenir.
8. **Feature flag matrisinin CI testi** — üç profilin (slim/default/full) derleme+test kombinasyonu (örn. `cargo hack --each-feature` seçici kullanım).
