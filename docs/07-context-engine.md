# 07 — Context Engine: Token Verimliliği (Teknik Tasarım)

- **Phase 0 / Ajan #7** — PLAN.md §7 ("Context Engine: Token verimliliği") + §18 teknik kararları.
- **Referans (salt-okunur):** `base-hermes/agent/AGENTS.md`, `base-hermes/agent/context_engine.py`,
  `base-hermes/agent/context_compressor.py`, `base-hermes/agent/prompt_caching.py`,
  `base-hermes/agent/prompt_builder.py`, `base-hermes/agent/model_metadata.py`,
  `base-hermes/website/docs/developer-guide/context-compression-and-caching.md`,
  `base-hermes/website/docs/developer-guide/micro-compaction.md`.
- **MERCİ KURAL:** base-hermes kök `AGENTS.md` invariant'ı — *"Per-conversation prompt caching is sacred"* —
  bu motorun bir numaralı tasarım kısıtıdır. Aşağıdaki her karar bu invariant'a tabidir.

---

## 1. Amaç ve kapsam (PLAN §7)

Context Engine, agent'ın modele gönderdiği her isteğin içeriğini **bütçe dahilinde, cache dostu ve
mümkün olan en yüksek bilgi yoğunluğuyla** üreten ve uzun oturumlarda pencereyi **ölçülebilir maliyetle**
yöneten modüldür. Sorumlulukları (PLAN §7 listesinin birebir karşılığı):

| PLAN §7 kalemi | Bu tasarımda |
| --- | --- |
| Dynamic context assembly | §3 — 5 bölge, `ContextAssembler` orchestration |
| Context prioritization | §3.3 — budama önceliği ve taşma politikası |
| Token budget allocation | §3.2 — `TokenBudget` / `BudgetAllocation` |
| Prompt caching | §4 — kutsal kural, stabil prefix mimarisi |
| Provider-specific cache handling | §4.3 — `PromptCacheStrategy` (provider crate'lerinde uygulanır) |
| Conversation summarization | §5.2 Faz 3 — yapılandırılmış özet, `SummaryModel` |
| Sliding window | §5.3 — head/tail koruması + orta bölge özeti (naif pencere DEĞİL) |
| Tool result compression | §5.4 — prune → stub → arşiv → geri erişim API'si |
| Semantic compression | §5.5 — Phase 3 araştırma alanı |
| Progressive skill disclosure | §6 — §8 Skills ile sözleşme |

**Kapsam DIŞI:** retrieval kalitesi (§6 Memory), skill yazarımı (§8), provider HTTP katmanı (§4 Provider),
tool güvenlik politikaları (§5 Tool Engine). Context Engine bu sistemlerden yalnızca veri alır; hiçbirine
yazma hakkı yoktur (§11).

---

## 2. Crate yapısı: `hermes-context`

`hermes-context` (PLAN §Workspace: `crates/hermes-context/`) **dar bir, IO'suz çekirdek**tir.

```text
hermes-context/
├── src/
│   ├── lib.rs               # facade: public tipler + __all benzeri re-export (sadece sözleşme yüzeyi)
│   ├── region.rs            # ContextRegion, RegionContent, bölge kuralları
│   ├── budget.rs            # TokenBudget, BudgetAllocation, OverflowAction, allocator
│   ├── estimate.rs          # TokenEstimator, RoughTokenEstimator, (feature) PreciseTokenEstimator
│   ├── assemble.rs          # ContextAssembler (varsayılan DefaultAssembler), FrozenPrefix
│   ├── compress/
│   │   ├── mod.rs           # ContextCompressor trait + varsayılan SummaryCompressor
│   │   ├── prune.rs         # Faz 1: deterministik tool-result budama (LLM'siz)
│   │   ├── boundary.rs      # Faz 2: sınır seçimi + tool-grup hizalama
│   │   ├── summary.rs       # Faz 3: SummaryModel trait + yapılandırılmış özet şablonu
│   │   ├── assemble.rs      # Faz 4: head + summary + tail, tool-pair sanitizasyonu
│   │   └── cooldown.rs      # hata cooldown merdiveni state machine
│   ├── cache.rs             # PromptCacheKey, PromptCacheStrategy, CacheMarkerPlan, StabilityGuard
│   ├── archive.rs           # ToolArchiveStore trait + geri erişim API'si (context_fetch)
│   └── event.rs             # CompressionEvent, UsageAnchor, telemetri
└── Cargo.toml
```

**Bağımlılık kuralları (PLAN §18 "modular monolith" + her crate bağımsız test edilebilir ilkesi):**

```toml
[dependencies]
hermes-core = { path = "../hermes-core" }   # ChatMessage, SessionId, hata tipleri, trait'ler
serde = { workspace = true }
sha2 = "0.10"                               # PromptCacheKey fingerprint

[features]
precise-tokens = ["dep:tiktoken-rs"]        # opsiyonel; varsayılan KAPALI (bkz. §7.2)
```

- `hermes-context` **bağımlı DEĞİLDİR:** `hermes-providers`, `hermes-memory`, `hermes-skills`,
  `hermes-tools`, tokio runtime makroları dışında hiçbir engine crate'ine. Tersten: `hermes-agent`
  (loop) ve provider crate'leri `hermes-context`'e bağımlıdır.
- LLM'e giden her şey (`SummaryModel`, `EmbeddingModel`) **trait ile ters çevrilmiştir**; compressor
  somut provider görmez. Böylece compressor testleri mock `SummaryModel` ile deterministiktir.
- Native async (tokio) PLAN §18 kararına uygundur; trait metotları `async_trait` kullanır.

---

## 3. Context assembly: 5 bölge

### 3.1 Bölge tanımları ve wire karşılıkları

PLAN §7'deki 5 bölge **bütçe ve öncelik birimleridir**; hepsi wire'da bitişik bloklar değildir. Her
bölge, OpenAI-format mesaj listesinin (Hermes parity: `system|user|assistant|tool`) belli satırlarına
eşlenir:

| Bölge | İçerik | Wire karşılığı | Donma durumu |
| --- | --- | --- | --- |
| `SYSTEM` | Kimlik + talimatlar + runtime env hints + platform hints + skills **manifest index'i** + proje context dosyaları (AGENTS.md/HERMES.md/…) + tool **şemaları** | `system` mesajı + `tools[]` | **DONMUŞ** (oturum başında kurulur) |
| `USER` | Kullanıcının kendi satırları | `user`/`assistant` sıralı satırlar | **APPEND-ONLY** (asla yeniden yazılmaz) |
| `MEMORY` | (a) Oturum başı provider context'i, (b) oturum içi retrieval sonuçları | (a) `system` mesajı içine gömülü, (b) `tool` satırları (memory aracı) | (a) DONMUŞ, (b) append-only |
| `TASK` | Görev yönergesi: goal, kısıtlar, plan başlıkları, bütçe/iterasyon durumu | Görev başlangıcındaki `user` satırının yapısıyla inject edilen blok | Yeni task = yeni satır; eski task blokları append-only tarih |
| `TOOL RESULTS` | Tool çıktı satırları (+ subdirectory hint ekleri) | `tool` satırları, `assistant(tool_calls)` gruplarıyla atomik | Compression'ın tek yazma yetkisi var (§5) |

Hermes parity notları:

- Context dosyaları **yalnız oturum başında** CWD'den yüklenir; cap: 20K karakter (dinamik tavan:
  pencerenin %6'sı, mutlak 500K tavan), kesme biçimi head %70 + tail %20, kesme uyarıları kuyruktan
  drenlenir (`prompt_builder.py` davranışı birebir).
- Provider memory context'i: `MEMORY_CONTEXT_MAX_CHARS = 6_000` (head 4.000 + tail 1.500
  elide-middle), egress sınırında secret redaction (`sanitize_memory_context` birebir).
- Mid-conversation injection **yalnızca iki kanaldan** geçebilir: bir `user` satırı ya da bir `tool`
  sonucuna ek. Sistem prompt'una mid-session dokunmak derleyici/test seviyesinde yasaktır (§4.1).
- Strict rol alternasyonu: art arda iki aynı rol yok; sentetik `user` satırı tool sonucundan sonra
  bağımsız satır olarak (Hermes `/steer` kuralı) — bu birleşim (`assistant(tool_calls) → tool → user`)
  tüm providerlarda yasaldır. Cron/gateway teslimleri kendi oturumlarında açılır.

### 3.2 Token bütçesi: `TokenBudget` ve `BudgetAllocation`

Bütçe, pencereye göre **deterministik** hesaplanır (aynı `(window, config)` → aynı tahsis; property
test gereği, §12). Referans tablo 200K pencere içindir ve oranlar pencereyle ölçeklenir:

| Bölge | Varsayılan tahsis (200K) | Formül / clamp | Taşma birincil aksiyonu |
| --- | --- | --- | --- |
| `SYSTEM` | sabit içerik; tavan 32K | tool şemaları + prompt gerçek boyutu; tavana sığmazsa **hata** (session başında fail-fast) | — (budanamaz) |
| `USER` | bütçesiz-benekli: gerçek boy | dev yapıştırma (> ~4K token) → alıntı + referansa dönüştür | alıntı+referans (satır asla silinmez) |
| `MEMORY` | 1.5K token | Hermes 6.000 char cap'inin token karşılığı | elide-middle + yeniden-retrieval imkânı |
| `TASK` | 4K token | aktif task bloğu; eski task blokları tarih bölgesine düşer | eski plan maddelerini özet satırına indir |
| `TOOL RESULTS` | **kalan bütçenin tamamı** | `W − R − SYSTEM − USER − MEMORY − TASK` | Faz 1 prune → stub → arşiv (§5.4) |

burada `W` = model penceresi, `R` = çıktı rezervi (model metadata; varsayılan 8K). Kalan bütçenin
büyük çoğunluğunun `TOOL RESULTS`'a kalması bilinçlidir: Hermes verilerinde uzun oturumlarda token
arzının baskın bileşeni tool çıktılarıdır (dosya içeriği, terminal, browser).

```rust
/// Pencere temelli, deterministik bölge bütçesi.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TokenBudget {
    pub context_window: u32,
    pub output_reserve: u32,
    pub regions: RegionBudgets,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ContextRegion { System, User, Memory, Task, ToolResults }

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RegionBudgets {
    pub system: u32,
    pub user: u32,        // u32::MAX => "gerçek boy" (bütçesiz-benekli)
    pub memory: u32,
    pub task: u32,
    pub tool_results: u32,
}

/// Allocator'ın bölge başına ürettiği karar; assembly raporunda satır satır görünür.
#[derive(Debug, Clone)]
pub struct BudgetAllocation {
    pub region: ContextRegion,
    pub allocated_tokens: u32,
    pub estimated_tokens: u32,
    pub overflow_action: OverflowAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverflowAction {
    /// Bölge tavana sığıyor; dokunulmaz.
    Keep,
    /// Kuyruk-benekli kırpma (head+tail korunur, orta elide) — context dosyası kesme biçimiyle aynı.
    ElideMiddle { head_chars: u32, tail_chars: u32 },
    /// Satır yerine tek satırlık stub + arşiv referansı (tool sonuçları).
    ArchiveAndStub { max_inline_tokens: u32 },
    /// Satır tamamen stub'a döner (arşiv yoksa).
    Stub,
}
```

Allocator kural seti:

1. `SYSTEM` öncelikle **yerleştirilir**, bütçelenmez; tavan aşılırsa assembly `ContextError::SystemOverBudget`
   ile başarısız olur (sessiz budama yasak — system prompt sessizce değiştirilemez).
2. `USER` ve `MEMORY`'nin oturum-baı kısımları frozen prefix'in parçasıdır; allocator bunları
   **raporlar ama yeniden yazmaz**.
3. Taşma yalnız dinamik bölgelerde (TASK tarih bölümü, TOOL RESULTS) tahsisle giderilir.
4. Tahsis sırası (hangi bölge önce küçülür): `TOOL RESULTS (eski) → TOOL RESULTS (orta) → TASK (eski)
   → MEMORY (re-retrievable)`; `SYSTEM` ve `USER` hiyerarşide **asla** budanmaz.

### 3.3 Öncelik sırası (budama hiyerarşisi)

Bir taşmada (compaction planı dahil) kuruma sırası — Hermes 4 fazlı algoritmasının genellemesi:

```text
1. Yanıtlanmamış son tool turu               → DOKUNULMAZ (model onu istedi, cevap bekliyor)
2. Sistem + ilk 3 mesaj (protect_first_n=3)  → DOKUNULMAZ
3. Son gerçek kullanıcı satırları            → DOKUNULMAZ (min_tail_user_messages; kaynak-of-truth)
4. Eski tool sonuçları (>200 char, kuyruk dışı) → Faz 1 prune (LLM'siz, arşivli)
5. Orta bölge turn'leri                      → Faz 2-3 özet (boundary hizalı)
6. Tail                                      → lean clamp koruması (§5.3)
```

### 3.4 Wire-order sözleşmesi

Assembly çıktısı her zaman şu düzenle doğrulanır (invaryant test, §12): `system` en başta;
`tools[]` isteğin yanında; bundan sonra satırlar strict alternasyonla; `tool` satırları daima
kendi `assistant(tool_calls)` anneleriyle komşu ve grup olarak atomik; özet satırı rolü, alternasyonu
bozmayacak şekilde seçilir (Hermes Faz 4 kuralı birebir).

---

## 4. KUTSAL KURAL: Per-conversation prompt caching

### 4.1 Değişmezler (base-hermes'ten birebir, ihlal = CI hatası)

1. **Geçmiş bağlam mutasyonu YASAK** — compression dışında hiçbir kod önceden gönderilmiş satırı
   değiştiremez, silemez veya araya satır sokamaz.
2. **System prompt oturum boyunca byte-stabil** — yeniden kurulum yalnızca compression'da (ve orada
   da tek seferlik compaction notu ekiyle) olur (Hermes: "built once, rebuilt on compression").
3. **Toolset swap YASAK** — `enabled/disabled_toolsets` oturum başında donar; `tools[]` her istekte
   birebir aynı gönderilir (her model tool'u her çağrıda gider — "narrow waist" ilkesinin sonucu).
4. **Memory reload YASAK** — provider memory context'i oturum başında bir kez frozen prefix'e girer;
   oturum içi tazeleme yalnızca memory **tool sonuçları** üzerinden.
5. **Slash/komut kaynaklı system-prompt durumu** (skill kurulumu, mod değişikliği) **sonraki oturuma
   ertelenir**; `--now` muadili `apply_at: session_boundary` opt-in'iyle oturum sınırında uygulanır
   (Hermes `/skills install --now` kuralı).
6. **Model/kimlik değişimi = cache kırılması** — cache sağlayıcı tarafında model+hesap kapsamlıdır;
   oturum ortası `/model`, fallback veya credential rotasyonu cache'i soğutur. Bu bir tabiiyet
   olarak belgelenir ve **sessiz model/credential swap'i yapan özellik eklenmez** (Hermes doküman
   uyarısı birebir).
7. **Compression, kutsal istisnadır** — tek onaylı cache kırıcıdır (Hermes: "Compression is the
   sanctioned cache break — keep it the only one").

Bu değişmezlerin muhafızı §7.5'teki `StabilityGuard`'tır: her bağlam mutasyonu bu guard'dan geçer;
reddedilen mutasyon `MutationDenied` ile patlar ve `CompressionEvent` dışında hiçbir mutasyon
geçmişi üretemez.

### 4.2 Stabil prefix mimarisi

Assembly iki katmana ayrılır:

```text
┌────────────────────────────────────────────┐
│ FROZEN PREFIX (versiyonlu, hash'li)        │  system mesajı + tools[] + ilk 3 satır
│  - system_prompt (byte-stabil)             │  + provider memory context + ilk user satırı
│  - toolset fingerprint                     │
│  - prefix_version (yalnız compression artırır)
├────────────────────────────────────────────┤
│ DYNAMIC SUFFIX (append-only)               │  kalan user/assistant/tool satırları
└────────────────────────────────────────────┘
```

- `PromptCacheKey = (provider, model, credential_scope, system_sha256, toolset_sha256, prefix_version)`
  — aynı key'e sahip ardışık istekler, suffix ne kadar büyürse büyüsün, prefix'i pahalı input
  fiyatından cache-read olarak geçer.
- Kesme noktası yerleşimi (Anthropic-dünya): **system_and_3** — bp1: system(+tools), bp2-4: sondan
  3 sistem-dışı satır (yuvarlanan pencere). Hermes'te 4 marker limiti vardır; suffix büyüdükçe
  marker'lar kayar ve eski suffix cache-read'e dönüşür.
- Compression sonrası: kırılan bölge suffix'tir; **system prompt cache'i (bp1) hayatta kalır**,
  yuvarlanan 3'lü pencere 1-2 turn'de cache'i yeniden kurar (Hermes davranışı birebir). İlk
  compression'daki tek seferlik compaction notu bp1'i bir kez kırar; sonraki compression'lar notu
  tekrar eklemez.

### 4.3 Provider-specific cache handling soyutlaması

`hermes-context` provider bilmez; **işaretleme stratejisi provider crate'lerinde** (`hermes-provider-*`)
implemente edilir ve context motoru yalnızca **marker planı** üretir:

| Sağlayıcı ailesi | Mekanizma | Strateji davranışı |
| --- | --- | --- |
| Anthropic (native / OpenRouter) | `cache_control: {type: ephemeral, ttl}` — 4 breakpoint | `system_and_3`; string içerik → `[{"type":"text","cache_control":...}]` dönüşümü; `tool` satırlarına msg-level marker (sadece native); TTL katmanı: `5m | 1h` |
| OpenAI (Chat Completions / Responses) | otomatik cache (marker yok) | `CacheMarkerPlan::empty()`; istek yine de stabil prefix'ten yararlanır; pencere saati `openai_spec`: 30m, her okuma `max(mevcut, okuma+30m)` tazeler |
| OpenAI Responses `prompt_cache_retention` | istek alanı | strateji `retention: Some("24h")` bildirir; garanti penceresi 30m kalır, tahmini pencere uzar (Hermes clock semantiği) |
| Gemini / DeepSeek / diğer | implicit prefix cache | `CacheMarkerPlan::empty()`; stale-prefilter yok — istikrar zaten mimaride |

TTL politikası (Hermes `auto` birebir): insan-hızlı kaynaklar (cli, tui, messaging) → `1h`;
makine-hızlı kaynaklar (subagent, cron, oneshot, webhook, kanban, api, tool, batch) → `5m`;
yan-agent fork'ları → `5m`. Auxiliary çağrılarında `auto` → `5m`. Saat, agent başına tek
`PromptCacheClock`'ta tutulur; her yanıt saate işlenir; compaction "cache-edge" adımı, önbellek
dolmadan önce oturumu hafifleten ikinci savunma hattıdır (§5.6).

```rust
/// Provider-bağımsız marker planı; hermes-context üretir, provider crate uygular.
#[derive(Debug, Clone)]
pub struct CacheMarkerPlan {
    pub breakpoints: Vec<Breakpoint>,   // Anthropic: ≤4; diğerleri: boş
    pub ttl_tier: MarkerTtl,            // Auto | FiveMinutes | OneHour
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Breakpoint {
    pub message_index: usize,
    pub part_index: Option<usize>,      // çok-parçalı içerikte son parça
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkerTtl { Auto, FiveMinutes, OneHour }
```

---

## 5. Compression

### 5.1 Tetikleme: çift katman + kullanım çapası

Hermes'in **çift kompresyon sistemi** birebir taşınır:

| Katman | Eşik | Görev |
| --- | --- | --- |
| Gateway session hygiene | %85 (sabit) | Turnlar arasında şişen oturumlar için emniyet ağı (uzun gece birikimi); `history ≥ 4` koşulu |
| Agent compressor (in-loop) | %50 varsayılan | Birincil yönetim; API-raporlu gerçek token'larla |

- **Kullanım çapası (UsageAnchor)** birincil sayaktır: sağlayıcının son `prompt/completion` sayacı +
  o yanıttan beri eklenen mesajların kaba tahmini; içerik parmak iziyle eşleşir ve oturum satırına
  yazılır (restart'ta geri yüklenir). Compaction, session reset ve native compaction çapası temizler.
- Çapa yokken (ilk istek, rewind) eşik üstü **kaba tahmin bir istek bekler**
  (`should_defer_preflight_to_real_usage` parity) — tahmin büyüklüğü taşma kanıtı değildir; sağlayıcı
  kanıtlı taşma (context-length hatası) ise cooldown'u görmezden gelen tek sınırlı kurtarma denemesidir.
- Model özel eşikleri: `model_thresholds` substring eşleme (en uzun anahtar kazanır;
  `"<provider>:<alt>"` provider-kapsamlı anahtar); 512K altı pencerelerde **0.75 taban** (sadece
  yukarı çekilir); provider-cap profilleri (Hermes Codex 272K autoraise → %85) `ProviderCapProfile`
  olarak genellenir.
- Ara "basınç uyarısı" yoktur: aradaki uyarılar modelleri erken "pes etmeye" ittiği için kaldırılmıştır
  (Hermes kararı, parity).

### 5.2 Dört fazlı algoritma (birebir parity)

**Faz 1 — Eski tool sonuçlarını budama (LLM'siz).** Kuyruk dışındaki >200 char tool sonuçları tek
satırlık stub'a iner; orijinal içerik **byte-birebir arşive** yazılır ve stub dosyaya imza atar
(Hermes `cache/pruned/` + `_archive_stub_path`). Henüz yanıtlanmamış tool turu korunur; tek başına
girdi bütçesinin %20'sini aşan tur özetlenebilir ama görüntüleri emekli edilir. Bu faz her zaman
koşar (düşük eşikli, maliyet-odaklı `prune_tool_results_only`) — büyük-pencere modellerde tam
compaction'dan bağımsız geri kazanım sağlar; `cold_cache=true`'da (cache zaten doldu) yeniden yazım
ekstra cache kırma bedeli ödemez.

**Faz 2 — Sınırlar.** Baş: `protect_first_n = 3` (sistem + ilk değişim; sabit). Kuyruk:
**token-bütçeli geri yürüyüş** — sondan başlayarak token toplanır; bütçe = lean clamp (§5.3), satır
taşmaları 1.5× yumuşak tavana kadar mümkün; bütçe, her modelde pencerenin %20'siyle kaplanır ve
`protect_last_n` (vars. 20) yalnız küçük bir satır tabanına kadar (8 satır) minimumdur; zorunlu
son-kullanıcı / son-asistan çapaları ve atomik tool grupları tavanı aşabilir. Sınır
`_align_boundary_backward` parity: tool grubunu bölmemek için ebeveyn `assistant` satırına geri
yürünür. `min_tail_user_messages` garantisi (vars. 1 gerçek kullanıcı satırı) token bütçesini
yenebilir — çapa kesimi geriye çeker.

**Faz 3 — Yapılandırılmış özet.** Orta bölge, auxiliary `SummaryModel`'e **tek istekte** gönderilir
(aynı istek, lean modun tüm çıktısını üretir). Şablon (birebir):

```text
## Goal | ## Constraints & Preferences | ## Progress (Done/In Progress/Blocked)
## Key Decisions | ## Relevant Files | ## Next Steps | ## Critical Context
```

- Özet bütçesi: `content_tokens × 0.20`, min 2K, max `min(pencere × 0.05, 12K)`.
- **Lean tail:** kuyruk `2.5% × pencere` (10K taban, 25K tavan; asla ana pencerenin %20'sini ve
  2K üstü tetiğin yarısını aşamaz — auxiliary pencere kısıtı tetik düşürürse bütçe ana pencereye
  göre kalır). Süreklilik kuyrukta değil özette taşınır: kimlik-koruyucu detaylı oturum günlüğü,
  regex'le çıkarılan **çapa indeksi** (PR no, SHA, dosya yolu, hata dizileri — asla paraphrase edilmez),
  gerçek kullanıcı satırlarının yeniden-eskiye bütçeyle birebir alıntısı ve `session_search` benzeri
  **kurtarma işaretçisi**. Lean kuyruktaki eski tool sonuçları kurtarma işaretçili tek satırlık
  stub'lara düşürülür. Ölçülmüş etki: 500K token gerçek oturumda ~162K yerine ~49K tutum.
- **İteratif yeniden özetleme:** sonraki compaction'larda önceki özet baştan özetlenmez, "update"
  talimatıyla güncellenir (`_previous_summary` parity; deterministik fallback özet de burada yaşar).
- **Skill koruması:** özetlenen/stublanan her `skill_view` sonucu `[SKILL_PRUNED: … reload with
  skill_view(name='…')]` işareti taşır ve özet `## Pruned Skills` listesiyle biter; işaret varsa
  özete `## Skill Safety Rule` eklenir. System prompt'ta preload edilmiş skill'ler asla compact'lanmaz.
- **Feasibility kısıtı:** özet model penceresi ana modelden küçükse tetik, pencereye göre kalıcı
  olarak aşağı çakılır (Hermes auxiliary feasibility parity); runtime/model değişiminde yeniden
  ölçülür.

**Faz 4 — Birleştirme.** `head + summary + tail`; özet satırının rolü alternasyonu koruyacak seçilir;
`_sanitize_tool_pairs` parity: yetim tool sonuçları silinir, sonucu kaybolan tool çağrısına stub
sonuç enjekte edilir. **In-place compaction (varsayılan):** aynı session id üzerinde canlı mesaj
listesi yeniden yazılır, eski fiziksel transcript aynı id altında soft-arşivlenir (`active=0,
compacted=1`, aranabilir ve kurtarılabilir, asla silinmez); `parent_session_id` zinciri yoktur
(Hermes'in session-rotation hata kümesini bitiren karar).

### 5.3 Sliding window semantiği

Naif "son N mesaj" penceresi **kullanılmaz**. Sliding window burada iki anlamda somutlaşır:

1. **Cache marker penceresi (§4.2):** sondan 3 marker, suffix uzadıkça kayar — eski suffix cache-read
   olur; pencere "kayarken" maliyet düşük kalır.
2. **Tail penceresi (compaction):** her compaction'da kuyruk token-bütçesiyle yeniden seçilir; orta
   bölge tek özete katlanır. Sonuç testere dişi değil (threshold'a tırmanıp sıfırlanan), lean-clamp
   ile sıkıştırılmış bir kuyruk profilidir.

Kural seti: pencere sınırları **satır atomikliğine** saygı duyar (tool grubu ikiye bölünmez);
kullanıcı satırları pencerenin dışına atılmaz (özetlenebilirler ama lean özette birebir alıntıyla
yaşarlar — §5.2); compaction sonrası transcript `system → (head) → summary → tail` düzeninde
sanitizasyonla doğrulanır.

### 5.4 Tool result compression ve geri erişim API'si

PLAN §7'nin browser örneğinin genel hali:

```text
uzun çıktı (browser sayfası, dosya, test çıktısı)
        │  giriş anında: eğer > tool_output_inline_cap (vars. ~2K token)
        ▼
[inline: başlık + boyut + hedefli alıntı/head-tail] + [artifact_ref]
        │  compaction fazında: >200 char ve kuyruk dışıysa
        ▼
[tek satırlık stub + archive_ref]  — orijinal byte-birebir ToolArchiveStore'da
        │  model geri erişmek isterse
        ▼
context_fetch(ref_id, mode=excerpt|range|full) tool'u → arşivden okur, sonucu YENİ tool satırı olarak ekler
```

- **`ToolArchiveStore`** (trait, §7.4): SQLite (PLAN §18 local storage) + dosya arka uçları; arşiv
  kaydı `ref_id`, `session_id`, `turn_no`, `tool_name`, `mime`, `bytes`, `sha256` taşır; retention
  sweep, canlı transcript/özette referans edilmeyen kayıtları yaşa göre indirir (Hermes
  `referenced_archive_refs` mantığı).
- **`context_fetch` geri erişim aracı** core tool olarak eklenir (dar bel ekleme eşiğini geçer:
  her istekte gitmesi gereken, tüm surface'lerde ortak ihtiyaç — Hermes'teki `session_search`
  + arşiv referansı birleşiminin birinci sınıf hali). Sonuçlar **yeni satır** olarak eklenir;
  geçmiş asla yeniden yazılmaz (kutsal kural korunur).
- Tool çıktısına **hint ekleme** (subdirectory AGENTS.md parity): tool sonucuna append, head+tail
  kesme 32.000 char tavan, kesme loglanır ama chat-status uyarısı üretmez.

### 5.5 Semantic compression (Phase 3 araştırma)

Lean özet + çapa indeksi + arşiv/recovery, "semantic compression"ın sağlam ve ölçülebilir çekirdeğidir.
Phase 3'te değerlendirilecek eklentiler:

1. **Embedding-tabanlı alakalı-turn seçimi:** orta bölgede özetlenecek turn kümesini, aktif task'a
   kosinüs benzerliğiyle seç (plan: baseline lean'e karşı recall/cost A/B; kazanım kanıtsız gemmeyecek).
2. **Yapılandırılmış fact store:** özetteki `## Relevant Files` / `## Key Decisions` maddelerini
   ayrıca `CompressionEvent.facts[]` olarak çıkarıp MEMORY L3'e teklif etmek (kullanıcı onaylı yazım —
   §6 kuralı).
3. **Hedefli erişilebilir stub:** stub'lara embedding araması ekle, `context_fetch(query)` semantik
   dönüşle açsın.

Karar kuralı: her yaklaşım, §13 ölçüm planındaki recall-proxy ve maliyet metrikleriyle lean baseline'a
karşı ölçülür; regresyon yoksa kabul.

### 5.6 Hata toleransı ve cooldown merdiveni (birebir parity)

- Genel cooldown: 60s → 300s → 900s (asla `context_timeout_seconds` altına inmez), `state.db`'de
  kalıcı; JSON-decode/kopan akış/boş içerik: düz 30s.
- `finish_reason=length` ile biten özet kendi merdivenindedir (aynı capped request her 30 sn'de
  yeniden tetiklenemez).
- Manuel `/compress` cooldown temizler; aynı-turn `fallback_chain` retry cooldown'u bypass eder;
  ikinci stall → **deterministic fallback summary** aynı lease/fence/su-bitimi hattından taahhüt
  edilir (prune asla lease dışında commit edilmez).
- Provider-overload: abort + transcript korunur; 3 ardışık overload sonrası deterministik fallback
  (degrade) — oturum `compression_exhausted`'a sürüklenip gateway auto-reset'inin tüm oturumu
  atmasına engel olunur. `abort_on_summary_failure: true` yine de sert-durdurur.
- Overload için tek seferlik ana-model retry; özet model pencere yetersizliği (context-length hatası)
  uyarı + `None` özet → orta bölge özetsiz düşer (bilinen en kötü durum; feasibility clamp riski
  azaltır, §14).
- Prepared compaction (opt-in): tetiğin %12 altındayken arka planda özet hazırla; splice koşulu:
  aynı oturum + değişmemiş head sınırı + `message_uid` yapısı eşleşmesi; kritere uymayan hazır özet
  atılır. Phase 3'te port edilir (öncelik düşük; §13).

---

## 6. Progressive skill disclosure (PLAN §8 ile sözleşme)

İki katmanlı gösterim, cache invariant'ıyla doğrudan uyumlu:

1. **Manifest önce (SYSTEM bölgesinde, frozen):** her skill için yalnız `name + description`
   (Hermes `_render_skills_index` parity; manifest snapshot cache'i ile oturum başında bir kez
   kurulur). Manifest, oturum boyunca **değişmez** — skill kur/güncelle istekleri sonraki oturuma
   ertelenir (§4.1 madde 5).
2. **Detay ihtiyaç halinde:** model `skill_view(name)` tool'unu çağırır; gövde **tool sonucu** olarak
   döner (system prompt'a asla). Açık/yüklenen skill gövdesi, kendisi compaction'a tabi olurken
   `[SKILL_PRUNED]` işaretiyle kaybolması bildirilir ve `skill_view` ile yeniden yüklenebilir (§5.2).
3. **Sözleşme (§8 Skills engine):** `SkillManifest { name, description, version, permissions,
   input_schema, output_schema, dependencies, provenance, test_cases, instructions_ref }` içinde
   `instructions` yerine `instructions_ref` gelir — gövde disclosure anında disk/registry'den okunur,
   böylece manifest küçük kalır ve SYSTEM bölgesi şişmez. Skill slash-komutları (`/skill-name …`)
   **user satırı olarak** inject edilir (system prompt'a değil — Hermes parity); auto-load bundle'lar
   oturum-başı SYSTEM'e girer ve "asla compact'lanmaz" sınıfındadır.
4. Bütçe kuralı: manifest satırı skill başına ≤ ~40 token; skills sayısı büyürse manifest
   kategori-başlıklı sıkıştırılmış dizin olur; tam liste ≥ bir eşiği aşarsa `skill_search(query)`
   disclosure'a geçer (açık soru §14.7).

---

## 7. Trait sözleşmeleri

Tipler §8'de tanımlıdır; imzalar `hermes-context`'in public yüzeyidir ve bu haliyle derlenebilir.
Tüm trait nesneleri `Send + Sync`'tir (PLAN §18, tokio + çoklu surface).

### 7.1 `ContextBuilder` ve `ContextAssembler`

```rust
/// Tek bir `ContextRegion`'ın içeriğini üretir.
///
/// Saf kurucu: ağ/IO yok, oturum içi yan etkisi yok, aynı girdi -> aynı çıktı.
/// `SYSTEM` ve oturum-baı `MEMORY` builder'larının çıktısı FrozenPrefix'e gider;
/// dokunulmazlıkları `StabilityGuard` eşleşmesinden değil, çağrı kontratından gelir:
/// bu builder'lar yalnız `on_session_start` ve `on_compress` (versiyon artışı) sırasında çağrılabilir.
pub trait ContextBuilder: Send + Sync {
    /// Ürettiği bölge.
    fn region(&self) -> ContextRegion;

    /// Bölge içeriğini kurar. Taşan kısımlar `OverflowAction` ile budanır; `SYSTEM` taşarsa
    /// `ContextError::SystemOverBudget` döner (sessiz budama yok).
    fn build(&self, input: &RegionInput<'_>) -> Result<RegionContent, ContextError>;
}

/// Bütün isteği üretir: bölgeleri builder'lardan toplar, bütçeyi uygular, frozen prefix'i
/// yeniden kullanır (hash eşleşirse kopya/derleme yok) ve `AssembledContext` döndürür.
///
/// Agent loop §3 sözleşmesi: HER LLM isteği öncesi bir kez çağrılır (retry dahil);
/// `prefix_stable=true` iken frozen prefix byte-birebir yeniden kullanılır.
#[async_trait::async_trait]
pub trait ContextAssembler: Send + Sync {
    async fn assemble(
        &self,
        session: &SessionView,
        turn: &TurnInput,
    ) -> Result<AssembledContext, ContextError>;

    /// Compaction taahhüdünden sonra çağrılır: prefix_version'ı artırır, compaction notunu
    /// (yalnız ilk kez) system mesaja ekler ve yeni FrozenPrefix'i döndürür.
    async fn freeze_after_compression(
        &self,
        session: &SessionView,
        outcome: &CompressionOutcome,
    ) -> Result<FrozenPrefix, ContextError>;
}
```

### 7.2 `TokenEstimator` — KARAR: "rough-first, precise opt-in"

**Karar:** varsayılan sayaç, Hermes'in kalibre edilmiş kaba tahminiyle **semantik-özdeş** olur
(CJK-yoğun kod noktası ≈ 1 token; kalan `ceil(utf8_bytes / 4)`; ASCII hız yolu); `tiktoken-rs`
arkasına **feature-gated** (`precise-tokens`) ikinci implementasyon olarak eklenir ve varsayılan
DEĞİLDİR. Gerekçeler:

1. Hermes'in bütçe/clamp sabitleri (0.20 özet oranı, lean 10K–25K, %20 tavan) kaba tahminin
   toleransına göre kalibre edilmiştir; hassas BPE bunları değiştirmez, sadece yavaşlatır.
2. Kaba tahmin her preflight yürüyüşünde O(bayt)'tır; BPE dev tool çıktılarında ölçülebilir CPU'dur.
3. Doğruluk boşluğu `UsageAnchor`'la kapanır: bir yanıt geldiğinde **gerçek sağlayıcı sayacı**
   birincildir; kaba tahmin yalnız çapa yokken ve ek-delta'da kullanılır.
4. tiktoken BPE tabloları model ailesiyle eşleşmek zorunda; çoklu-provider evrende bakım yükü ve
   yanlış-model-sözlüğü hatası gerçek risktir. `PreciseTokenEstimator` yine de sınır kararlarında
   (tail walk) deneysel karşılaştırma için sunulur (§12 kalibrasyon testi, ±%15 bant).

```rust
/// Token sayacı. Uygulamalar saf ve ThreadSafe'tir; sonuçlar tahmindir (hata fırlatmaz).
pub trait TokenEstimator: Send + Sync {
    /// Tek metin için tahmin. RoughTokenEstimator: CJK-dense 1 token/karakter,
    /// kalan ceil(utf8_bytes/4); boş metin 0; tek başına surrogat hataya yol açmaz.
    fn estimate_text(&self, text: &str) -> u64;

    /// Bir wire mesajının tahmini: metin + JSON iskelet yükü + opaque blob kuralı +
    /// öğrenci görsel maliyeti (UsageAnchor'dan öğrenilen image_token_cost; ilk vizyon
    /// turn'üne kadar düz 1.500) + reasoning, sağlayıcının raporladığı reasoning token
    /// sayısıyla (satır üstü metadata) — opaque blob asla baytıyla fiyatlanmaz (Hermes parity).
    fn estimate_message(&self, message: &ChatMessage) -> u64;

    /// Liste tahmini; varsayılan uygulama: messages.iter().map(estimate_message).sum().
    /// `charge_stale_thinking=false` kuyruk bütçe yürüyüşü içindir (parity).
    fn estimate_messages(&self, messages: &[ChatMessage], charge_stale_thinking: bool) -> u64 {
        let _ = charge_stale_thinking;
        messages.iter().map(|m| self.estimate_message(m)).sum()
    }
}
```

### 7.3 `ContextCompressor`

```rust
/// Compaction motoru. Hermes `ContextEngine` ABC'sinin Rust karşılığı; davranış §5'te
/// sabitlenmiştir. Tek yazma yetkisi compression'a aittir; her taahhüt CompressionEvent üretir.
#[async_trait::async_trait]
pub trait ContextCompressor: Send + Sync {
    /// Bu turn'de compaction ateşlenmeli mi? (eşikler §5.1; blok sebebi cooldown'dan gelir.)
    async fn should_compress(&self, gate: &CompressionGate<'_>) -> CompressionDecision;

    /// Planlanan compaction'ı yürütür (4 faz). Lease/fence çağıranın sorumluluğundadır;
    /// bu metot transkripti YAZMAZ — `CompressionOutcome` döner, uygulama guard'lı taahhüt eder.
    async fn compress(&self, request: CompressionRequest) -> Result<CompressionOutcome, CompressionError>;

    /// LLM'siz Faz 1: eski tool sonuçlarını budar. Düşük eşikli bağımsız tetik; `cold_cache`
    /// cache'in zaten dolduğunu, `turn_start` ise devam eden turn'in kullanıcı satır indeksini bildirir.
    fn prune_tool_results_only(&self, transcript: &Transcript, options: PruneOptions) -> PruneOutcome;

    /// İstek-başı SEÇİM (Hermes `select_context` parity): retrieval/routing için bu isteğin
    /// bağlamını değiştirir. Kalıcı transcript'e YAZMAZ; cache açısından kırıcıdır — dönen
    /// `prefix_break: true` bilgisine guard + telemetri eklenir; varsayılan None (dokunma).
    fn select_context(&self, request: &AssembledContext) -> Option<Vec<ChatMessage>> { None }

    /// Oturum yaşam döngüsü (Hermes parity: yalnız GERÇEK oturum sınırlarında, turn başına değil).
    fn on_session_start(&self, session_id: &str) -> Result<(), ContextError> { Ok(()) }
    fn on_session_end(&self, session_id: &str, transcript: &Transcript) -> Result<(), ContextError> { Ok(()) }
}
```

```rust
/// Özet üreten LLM tarafı; hermes-context bunu TANIMLAR, provider/agent tarafı uygular.
#[async_trait::async_trait]
pub trait SummaryModel: Send + Sync {
    /// Lean modun tam çıktısını (özet + çapa indeksi + kullanıcı alıntıları + kurtarma
    /// işaretçisi) TEK istekte üretir; `previous` verilirse güncelleme modu (iteratif yeniden özetleme).
    async fn summarize(&self, request: SummaryRequest) -> Result<Summary, SummaryError>;
}
```

### 7.4 `ToolArchiveStore` — geri erişim API'si

```rust
/// Tool çıktı arşivi (§5.4). Kayıtlar byte-birebirdir; stub'lar ref_id taşır.
#[async_trait::async_trait]
pub trait ToolArchiveStore: Send + Sync {
    async fn put(&self, record: ArchivedToolResult) -> Result<ArchiveRef, ContextError>;
    async fn get(&self, reference: &ArchiveRef) -> Result<Option<ArchivedToolResult>, ContextError>;
    /// `mode`: Excerpt(karakter penceresi) | Range(satır aralığı) | Full.
    async fn fetch(&self, reference: &ArchiveRef, mode: FetchMode) -> Result<FetchedContent, ContextError>;
    /// Retention: canlı transcript/özet tarafından referans verilmeyenlerin yaşa göre düşürülmesi.
    async fn sweep_unreferenced(&self, session_ids: &[String], older_than: std::time::Duration) -> Result<u64, ContextError>;
}
```

### 7.5 `PromptCacheKey` / `StabilityGuard`

```rust
/// Cache anahtarı: sağlayıcı cache'i (model + hesap) + bizim frozen prefix kimliğimiz.
/// İki ardışık istek aynı key'e sahipse prefix'in byte-birebir aynı olduğu varsayılabilir
/// (prefix stability testi bu varsayımı kanıtlar, §12).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PromptCacheKey {
    pub provider_id: String,
    pub model_id: String,
    /// credential pool rotasyonu anahtarı bozar (bilinçli); hesap/kimlik kapsamı burada görünür.
    pub credential_scope: String,
    pub system_sha256: [u8; 32],
    pub toolset_sha256: [u8; 32],
    /// YALNIZ compression artırır. Diğer hiçbir kod bu alanı yazamaz (visibility module-private).
    pub frozen_prefix_version: u32,
}

impl PromptCacheKey {
    /// Saat/telemetri için özet parmak izi.
    pub fn fingerprint(&self) -> [u8; 32] { sha2::Sha256::digest(serde_json::to_vec(self).expect("serializable")).into() }
}

/// Bağlam mutasyonlarının tek kapısı. Agent loop ve surface komutları doğrudan transcript
/// değiştirMEZ; mutasyon niyetini buraya sunar. Compression dışı her mutasyon reddedilir.
pub trait StabilityGuard: Send + Sync {
    fn approve(&self, mutation: &ContextMutation, key: &PromptCacheKey) -> Result<(), MutationDenied>;
}

#[derive(Debug, Clone)]
pub enum ContextMutation {
    /// Turn ilerledikçe suffix'e satır ekleme — serbest (append-only).
    AppendRows { rows: Vec<ChatMessage> },
    /// Kutsal istisna: compaction taahhüdü. Yalnız `CompressionOutcome` taşıyabilir.
    CommitCompression { outcome: CompressionOutcome, new_prefix_version: u32 },
    /// Oturum sınırında system-prompt durumu uygulama (slash `--now` karşılığı).
    ApplyAtSessionBoundary { session_id: String, patch: SystemPromptPatch },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MutationDenied {
    /// Geçmiş satırın yeniden yazımı/silinmesi (compression dışı).
    #[error("past-row rewrite without compression is forbidden")]
    PastRowRewrite,
    /// Oturum ortasında system prompt'u yeniden kurma/düzenleme.
    #[error("system prompt is byte-stable for the life of the session")]
    SystemPromptMutation,
    /// Oturum ortasında toolset değişimi (tools[] her istekte aynıdır).
    #[error("toolset swap breaks the cached prefix")]
    ToolsetSwap,
    /// Oturum ortasında provider memory context'inin yeniden yüklenmesi.
    #[error("memory reload is forbidden mid-session; use memory tool results")]
    MemoryReload,
    /// prefix_version compression dışı bir yoldan değişmeye çalıştı.
    #[error("frozen prefix version may only advance via CommitCompression")]
    PrefixVersionBump,
}
```

Not: `PromptCacheStrategy` (§4.3) provider crate'lerindeki implementasyonun uyguladığı trait'tir;
`hermes-context` yalnız `CacheMarkerPlan`'ı üretir ve `hermes-provider-anthropic` /
`hermes-provider-openai` / `hermes-provider-compatible` bunu kendi wire formatına basar.

---

## 8. Veri modelleri

```rust
/// Wire mesajı (hermes-core'da yaşar; burada sözleşme amaçlı minimal şekil).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ChatMessage {
    pub role: Role,                    // System | User | Assistant | Tool
    pub content: MessageContent,       // Text(String) | Parts(Vec<Part>) | ToolCalls { .. }
    pub tool_call_id: Option<String>,
    /// Durable kimlik: prepared-compaction splice eşleşmesi ve arşiv referansı için (Hermes message_uid).
    pub message_uid: Option<String>,
    pub metadata: MessageMeta,         // reasoning_tokens, image_count, opaqueness bayrakları...
}

/// Bölge kuruculara giren dilim.
pub struct RegionInput<'a> {
    pub session: &'a SessionView,
    pub turn: &'a TurnInput,
    pub budget: &'a TokenBudget,
}

/// Bir bölgenin kurucudan çıkan içeriği.
#[derive(Debug, Clone)]
pub struct RegionContent {
    pub messages: Vec<ChatMessage>,
    pub estimated_tokens: u64,
    /// FrozenPrefix'e mi düşer? (System ve oturum-baı Memory/User/Task = true)
    pub frozen: bool,
}

/// Compaction sonrası yeniden donan prefix.
#[derive(Debug, Clone)]
pub struct FrozenPrefix {
    pub version: u32,
    pub system_message: ChatMessage,
    pub head_rows: Vec<ChatMessage>,   // protect_first_n dahil
    pub toolset_fingerprint: [u8; 32],
    pub sha256: [u8; 32],
}

/// Assembly çıktısı: agent loop'un provider'a göndereceği her şey.
#[derive(Debug, Clone)]
pub struct AssembledContext {
    pub session_id: String,
    pub frozen: FrozenPrefix,
    pub suffix: Vec<ChatMessage>,
    /// Tam wire listesi (frozen.body ⊕ suffix) — provider adapter bunu serializes.
    pub messages: Vec<ChatMessage>,
    pub key: PromptCacheKey,
    pub estimate: TokenEstimate,
    pub allocations: Vec<BudgetAllocation>,
    /// Bu istekte frozen prefix byte-birebir yeniden kullanıldı mı? (telemetri + test kancası)
    pub prefix_stable: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TokenEstimate {
    pub total: u64,
    pub frozen: u64,
    pub suffix: u64,
}

/// Sağlayıcı gerçek sayacı + ek-delta tahmini; oturum satırına yazılır, parmak iziyle eşleşir.
#[derive(Debug, Clone)]
pub struct UsageAnchor {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    /// fiyatlanan transcript'in içerik parmak izi (gateway DB yeniden okumasına dayanıklı)
    pub transcript_fingerprint: [u8; 32],
    pub appended_estimate: u64,
    pub learned_image_token_cost: Option<u64>,
}

/// Compaction telemetrisi — Hermes `context compression attempt telemetry` satırının typed hali.
/// İçerik YASAK: metin/özet/odak/hata iletisi taşımaz (parity: content-free INFO).
#[derive(Debug, Clone, serde::Serialize)]
pub struct CompressionEvent {
    pub attempt_id: String,
    pub session_id: String,
    pub trigger: CompressionTrigger,   // Manual | Idle | TurnStartThreshold | EnginePreflight | PreApi | PostTool | GatewayHygiene | CacheExpiry | Overflow | Unknown
    pub commit_status: CommitStatus,   // Committed | Aborted | Failed | Skipped | Blocked
    pub failure_class: Option<String>, // Blocked:Cooldown | Blocked:Ineffective | SummaryOverloadFailure | ...
    pub method: SummaryMethod,         // LlmSummary | AuxFallbackMain | DeterministicFallback | Provider | None
    pub messages_before: u32,
    pub messages_after: Option<u32>,
    pub tokens_before: Option<u64>,
    pub tokens_after: Option<u64>,
    pub tokens_reclaimed: Option<i64>,
    pub tool_results_pruned: u32,
    pub prefix_version_before: u32,
    pub prefix_version_after: Option<u32>,
    pub prepared_summary: bool,
    pub duration_ms: u64,
}
```

---

## 9. base-hermes parity haritası

### 9.1 Birebir taşınan davranışlar

| # | Davranış (base-hermes) | Rust tarafı |
| --- | --- | --- |
| P1 | Çift kompresyon: hygiene %85 + compressor %50 | §5.1 tablo; iki bağımsız tetik, aynı `ContextCompressor` üzerinde |
| P2 | 4 fazlı algoritma (prune → boundary → summary → assemble) | §5.2 Faz 1–4 |
| P3 | Yapılandırılmış özet şablonu (Goal/…/Critical Context) + bütçe formülü (0.20, min 2K, max min(5%, 12K)) | §5.2 Faz 3 |
| P4 | Lean tail: 2.5% clamp 10K–25K, çapa indeksi, birebir kullanıcı alıntıları, recovery işaretçisi, eski tool sonuçlarının stub'lanması | §5.2 Faz 3 |
| P5 | protect_first_n=3, token-bütçeli tail walk, 1.5× yumuşak tavan, %20 pencere tavanı, protect_last_n satır tabanı, min_tail_user_messages | §5.2 Faz 2, §3.2 |
| P6 | Tool-grup boundary hizalama (`_align_boundary_backward`) + `_sanitize_tool_pairs` | §5.2 Faz 2/4, §3.4 |
| P7 | İteratif yeniden özetleme (update modu) | §5.2 Faz 3 |
| P8 | Cooldown merdiveni 60/300/900 (+30s düz sınıf), uzunluk-sınıfı ayrı merdiven, overflow bypass, overload→abort→3'te degrade, deterministic fallback | §5.6 |
| P9 | In-place compaction, tek stabil session id, soft arşiv | §5.2 Faz 4 |
| P10 | "Compression is the sanctioned cache break — keep it the only one" | §4.1 madde 7, `StabilityGuard` |
| P11 | system_and_3 marker stratejisi, marker içerik dönüşümleri, TTL auto (1h insan / 5m makine) | §4.2–4.3 |
| P12 | UsageAnchor birincilliği, bir-istek-bekle preflight kuralı, sağlayıcı-kanıtlı taşma kurtarması | §5.1 |
| P13 | Kaba tahmin semantiği (CJK-dense, bayt/4), opaquelar baytıyla fiyatlanmaz, reasoning raporlu sayıyla, görsel maliyeti sağlayıcıdan öğrenilir | §7.2 |
| P14 | Attempt telemetry alanları (content-free) | §8 `CompressionEvent` |
| P15 | SKILL_PRUNED işaretleri + Skill Safety Rule + preload skill'lerin muafiyeti | §5.2, §6 |
| P16 | Arşiv + stub (`cache/pruned`) + retention sweep | §5.4, §7.4 |
| P17 | Context dosyaları oturum başı, cap'li, head/tail kesme; memory context 6.000 char elide; hint'ler tool sonucuna, 32K tavan | §3.1 |
| P18 | Prepared compaction splice koşulları (uid yapı eşleşmesi) | §5.6 |
| P19 | Alternasyon ve sentetik-user kuralları (/steer modeli) | §3.1, §3.4 |
| P20 | Mid-session model/credential swap = cache soğuma uyarısı; sessiz swap yok | §4.1 madde 6 |

### 9.2 Bilinçli farklar (iyileştirmeler)

| # | Fark | Gerekçe |
| --- | --- | --- |
| F1 | **`TokenBudget`/`BudgetAllocation`: bölge bazlı, belirgin bütçe tablosu** — Hermes'te char-cap'ler modül sabitlerine dağınıktı | Ölçülebilirlik ve property-test edilebilirlik; PLAN §7 "her parçanın ayrı token bütçesi"nin doğrudan karşılığı |
| F2 | **`PromptCacheKey` birinci sınıf + `frozen_prefix_version`** — Hermes'te cache durumu lifecycle/clock/compressor'a yayılıydı | Tek doğruluk noktası; §12'deki hash tabanlı stability testini mümkün kılar |
| F3 | **`StabilityGuard`: mutasyon kapısı trait olarak** — Hermes'te invariant'lar review/CI disipliniyle korunuyordu | Rust'ta ihlal derleme/çalışma zamanı hatası olur; "narrow waist" ilkesi kod seviyesine iner |
| F4 | **`ContextEvent`/typed telemetri + `prefix_stable` bayrağı** | §13 maliyet panosuna doğrudan girdi |
| F5 | **`context_fetch` core tool + `ToolArchiveStore` trait** — Hermes'te recovery `session_search` + dosya yolu stub'larıyla dolaylıydı | Geri erişim birinci sınıf ve provider-bağımsız; PLAN §7'nin browser örneğinin taahhüdü |
| F6 | **`ProviderCapProfile` genelleme** — Hermes Codex'e özel autoraise mantığını model-metadata'da taşıyordu | Eşik politikası tek yerde; yeni provider cap'leri veri olur |
| F7 | **Async + lease → tokio mutex/fence** — Hermes senkron loop + turn lease | §18 Tokio kararı; fence/lease semantiği aynı kalır (prune asla lease dışı commit edilmez) |
| F8 | **Static typing: ABC yerine trait + `Result`** — Hermes signature sniffing ile eski engine'leri koruyordu | Rust'ta arayüz kırılması derleme hatasıdır; uyumluluk hack'leri gerekmez |
| F9 | **Micro-compaction varsayılan KAPALI ve Phase 3** — Hermes'te de opt-in ve cache kırıcı olduğu belgeli | Aynı tutum; ek olarak port kararı §13 ölçümüne bağlanır |
| F10 | **Native provider compaction (Responses `context_management`, Codex app-server)** — Phase 2/3, `PromptCacheStrategy` ve provider capability bayrakları altında | Lokal compressor her zaman yedek sahip (Hermes parity), ama gate dar ve provider-bağımsız soyutlanır |
| F11 | **Yapılandırılmış fact teklifleri** (`CompressionEvent.facts[]` → MEMORY L3, onaylı) | §6 Memory engine ile kasıtlı sinerji; Hermes'te yok |

---

## 10. Maliyet etkisi: tahmin yöntemi ve ölçüm planı (§13'e bağlantı)

### 10.1 Tasarruf tahmin yöntemi

Her optimizasyonun birim etkisi ayrı modellenir, bileşke etki çarpımsal değil **toplayıcı token
bütçesi** üzerinden raporlanır:

```text
cost(request) = uncached_input_price × prompt_tokens
              + cache_write_premium × cache_write_tokens
              + cache_read_price   × cache_read_tokens
              + output_price       × completion_tokens
```

- **Cache kazancı:** `cache_hit_ratio = cache_read_tokens / prompt_tokens`. Hedef: 5+ turn sonrası
  >%70; sistemin iddiası Anthropic dokümanına dayalı ~%75 input indirimidir (Hermes README iddiası).
- **Compaction kazancı:** `tokens_reclaimed` (telemetri) ve compaction sonrası p95 prompt boyutu;
  lean tail hedefi: 500K-token oturumda ~%70 tutum (Hermes ölçümü referans noktası).
- **Prune kazancı:** `prune_tool_results_only` başına reclaimed; LLM'siz olduğu için maliyeti 0.
- **Aşım maliyetleri:** cache_write premium'u, özet çağrılarının kendisi (aux maliyeti, `aux_task`
  etiketiyle ayrı sayılır — Hermes parity: ana loop pre/post_api_request olayları aux çağrıları için
  ATEŞLENMEZ), prepared-compaction bekleme süreleri.
- **Karar fonksiyonu:** bir optimizasyon, `(kazanç − aşım) > 0` ekonomik testinden geçmeden açık
  gelmez (Hermes `evaluate_economics` parity: okuma, önlediği yeniden yazımdan pahalıysa keep-alive
  atılır).

### 10.2 Ölçüm planı — PLAN §13 senaryolarına bağlama

| Metrik | Tanım | Kaynak | Senaryo |
| --- | --- | --- | --- |
| `cache_hit_ratio` | p50/p95 (turn bazında) | provider usage + `PromptCacheClock` | §13 Sen. 1 (100 tool call), Sen. 6 (1 saat) |
| `cost_per_100_turns` | toplam $ (aynı model/istek seti) | usage aggregasyonu | Sen. 1, 2, 6 — baseline: engine kapalı koşu |
| `tokens_reclaimed_total` | compaction + prune toplamı | `CompressionEvent` | Sen. 6 + uzun-oturum sentetik seti |
| `compactions_per_100_turns` | tetik dağılımı ile | `CompressionEvent.trigger` | Sen. 1, 6 |
| `compression_latency` | p50/p95/p99 (ölçüm raporu ortalama yayınlamaz — §13 kuralı) | `CompressionEvent.duration_ms` | Sen. 1, 6 |
| `recall_proxy` | özet sonrası görev-iacinde kritik bilgi erişimi (altın soru seti) | eval script | lean vs legacy vs semantic A/B |
| `prefix_stability_violations` | replay'de beklenmedik hash değişimi = 0 | §12 testi | CI sürekli |

Sentetik uzun-oturum seti: 3 profil (chat-ağırlıklı, tool-ağırlıklı, browser-ağırlıklı) × 3 pencere
(128K / 200K / 1M) × 2 hız (insan/makine) — Hermes A/B ritüeliyle aynı: **aynı makine, aynı model,
aynı prompt, aynı veri, eşit concurrency**.

---

## 11. Diğer engine'lerle entegrasyon

### 11.1 Agent loop (§3) — turn başına çağrı sözleşmesi

```text
her turn'de sıra (agent crate'inin çağrı dizisi):
1. assembler.assemble(session, turn)            → AssembledContext (prefix_stable beklenir)
2. compressor.prune_tool_results_only(...)      → düşük-eşikli Faz 1 (turn_start index'i ile)
3. (opsiyonel) compressor.select_context(...)   → istek-bazlı değişim; prefix_break telemetri
4. provider.complete(...)                        → yanıt
5. usage_anchor.update(response.usage)          → çapa güncelle (content fingerprint ile)
6. turn sonu: compressor.should_compress(gate)   → gerekiyorsa lease ALTINDA compress + commit
7. CompressionEvent emit + assembler.freeze_after_compression
```

Sözleşme maddeleri: (a) assembly her istekte; (b) compaction taahhüdü session lease/fence altında;
(c) interrupt/iptal assembly'yi bozmaz — suffix append-only olduğu için iptal edilebilir istek prefix'i
bozmaz; (d) retry aynı `AssembledContext`'i yeniden kullanabilir (idempotent); (e) aux (özet) çağrıları
ana loop'un pre/post_api_request olaylarını tetiklemez (Hermes #79733 parity).

### 11.2 Memory engine (§6)

- Retrieval **enjeksiyon kanalları yalnız ikisi:** (1) oturum başında `MEMORY` bölgesi → frozen
  prefix (sanitize + 6K char elide); (2) oturum içinde memory tool **sonucu** olarak. Retrieval
  pipeline'ının (hybrid → rerank → filter) çıktısı asla geçmiş satırlara yazılamaz — `StabilityGuard`
  `MemoryReload` ile reddeder.
- `select_context` ile request-only retrieval genişletmesi mümkündür (kalıcı transcript dokunulmaz),
  cache kırıcı olduğu işaretlenir (§7.3) ve ekonomik testten geçmelidir.
- Hafızaya yazma: compression fact teklifleri (§9.2 F11) kullanıcı onayı olmadan L3'e girmez — §6'nın
  "hatalı çıkarım kalıcı hafızaya gerçekmiş gibi yazılamaz" kuralına uyum.

### 11.3 Skills engine (§8)

§6'daki sözleşme (manifest frozen, gövde disclosure, SKILL_PRUNED, slash → user satırı). Ek:
`SkillManifest.instructions_ref` arşiv store'u değil registry'den okunur; `skill_view` sonuçları
compression'ın normal nesnesidir.

### 11.4 Provider engine (§4)

- `CompletionRequest` `cache_plan: CacheMarkerPlan` taşır; provider crate `PromptCacheStrategy`
  implementasyonu marker'ları wire'a basar. `hermes-context` provider API şekli bilmez.
- Context window/limit metadata §4'ün model metadata kaynağından gelir; **compressor pencereyi
  provider-düzeltmelerle günceller** (provider-raporlu limit kalıcı; probe hatası 5 dk cooldown —
  Hermes Bedrock cache semantiği parity).
- Native compaction yetenekleri (Responses `context_management`, Codex app-server) provider
  capability bayrağıdır; lokal compressor yedek sahip kalır, eşik ~8K token payla lokalin altında
  clamp'lenir (Hermes parity).

### 11.5 Storage / observability

`CompressionEvent` OpenTelemetry span + shared-metric olarak yayınlanır (PLAN §18 observability);
soft-arşiv ve cooldown durumu SQLite `hermes-state`'te; `ToolArchiveStore` SQLite + dosya hibrit.

---

## 12. Test stratejisi ve kabul kriterleri

### 12.1 PREFIX STABILITY TESTİ (ZORUNLU)

```rust
// docs-örnek imza; gerçek test tests/context/prefix_stability.rs içinde.
#[test]
fn prefix_hash_is_stable_across_a_turn_sequence() {
    // Aynı turn dizisini (kullanıcı satırları + tool sonuçları) sabit tohumla oynat;
    // her turn'de assemble() çağır.
    // INVARYANT 1: prefix_stable == true ve frozen.sha256, turn'ler boyunca DEĞİŞMEZ.
    // INVARYANT 2: CompressionEvent olmadan frozen_prefix_version hiç artmaz.
    // INVARYANT 3: compression tek taahhüdünde hash tam bir kez değişir (compaction notu
    //              dahil); sonraki turn'lerde yeni değer yine sabittir.
    // INVARYANT 4: suffix append-only; replay'de satır {role, uid, tool_call_id} dizisi birebir.
}
```

Bu test, `StabilityGuard`'ın da negatif tablosudur: `SystemPromptMutation` / `ToolsetSwap` /
`MemoryReload` / `PastRowRewrite` mutasyonlarının her biri `MutationDenied` ile REDDEDİLİR ve
prefix hash'i **değişmez** (kırmızı-önce kuralı: her invaryant testi guard'sız kırmızı olmalı).

### 12.2 Diğer test katmanları (Hermes felsefesi: davranış sözleşmesi, değişim dedektörü değil)

1. **Byte-stabil system prompt:** prompt METNİNE snapshot değil, aynı oturumda iki assembly
   çıktısının bayt eşitliği iddiası (Hermes test kuralı parity).
2. **Rol alternasyonu + tool grubu atomikliği:** her assembly ve compaction çıktısında wire-order
   invaryantları (§3.4).
3. **Bütçe allocator property testleri:** determinizm; `Σ allocations ≤ W − R`; `SYSTEM` taşması =
   hata; budama sırası hiyerarşisi (§3.2–3.3) rastgele transcriptlerde sağlanır.
4. **Estimator kalibrasyonu:** cl100k/o200k örnek setlerinde estimate/real oranı bant içinde
   (ASCII ~1.0±0.15; Rusça/Arabice parity düzeltmeleri korunur; Türkçe örnek seti eklenir); CJK-dense
   path birim testleri.
5. **Compaction altın testleri:** sabit transcriptler → beklenen prune/sınır/stub kararları; özet
   metni `SummaryModel` mock'undan; alternasyon-safe özet rolü doğrulanır.
6. **Cooldown state machine:** merdiven yükselmeleri, bypass/force, overload degrade, uzunluk-sınıfı
   ayrımı, kalıcılık (restart sonrası).
7. **Arşiv tamlama:** stub ↔ arşiv byte eşitliği; retention sweep yalnız referanssız kayıtları
   düşürür; sandbox backend stub-path davranışı.
8. **İstek-başı anchor:** usage yoksa bir-istek-bekle; gerçek-eşiküstü ve provider-kanıtlı taşma
   yolları (Hermes `evals/token_accounting/replay_gates` karşılığı, Rust replay ile).
9. **Marker planı:** Anthropic 4 marker sınırı, system_and_3 dizilimi, TTL çözümü (insan/makine
   kaynakları), OpenAI boş plan.

### 12.3 Kabul kriterleri (Phase çıktısı tanımı)

- AC-1: PREFIX_STABILITY testi yeşil; guard reddi tablosu yeşil.
- AC-2: 100-tool-call sentetik oturumda `cache_hit_ratio` p50 ≥ %60 (5. turn'den sonra), engine
  kapalı baseline'a karşı `cost_per_100_turns` ölçülür ve raporlanır (kazanç iddiası ölçüsüz yok).
- AC-3: 500K token sentetik oturumda lean compaction sonrası tutum ≥ %60 (Hermes referansına paralel).
- AC-4: Compaction, tool-grup bölmeden ve kullanıcı satırı garantisiyle taahhüt eder; her taahhüt
  `CompressionEvent` üretir; events content-free'dur.
- AC-5: `cargo test -p hermes-context` provider bağımlılığı olmadan yeşil (crate izolasyonu).

---

## 13. Phase haritası

| Phase (PLAN §15) | Kapsam | Çıktı |
| --- | --- | --- |
| **Phase 0** (bu sprint) | Bu tasarım; §14 açık sorularının ADR'ye taşınması | Bu belge |
| **Phase 1 — Native Core** | `hermes-context` iskeleti: 5 bölge assembly, `TokenBudget` allocator, `RoughTokenEstimator`, `FrozenPrefix` + `PromptCacheKey`, `StabilityGuard`, `UsageAnchor`, PREFIX_STABILITY testi; agent loop'a §11.1 sözleşmesinin 1–5 adımları | AC-1, AC-5 |
| **Phase 2 — Full Agent Runtime** | Compaction motoru (4 faz, lean tail, cooldown merdiveni, in-place), `ToolArchiveStore` + `context_fetch`, `SummaryModel` ilk gerçek implementasyon, `PromptCacheStrategy`: Anthropic (system_and_3 + TTL) ve OpenAI (boş plan + retention alanı), gateway hygiene %85, telemetri → OTel | AC-2, AC-3, AC-4 |
| **Phase 3 — Advanced Ecosystem** | Prepared compaction, native provider compaction adapter'ları, semantic compression deneyleri (§5.5), micro-compaction port kararı (ölçüme bağlı), multi-agent context budget'ları | ölçüm-kararlı |
| **Phase 4** | Cache-edge ekonomik optimizasyonu, iai-callgrind ile estimator hot-path, retention sweep davranışsal kapama | §13 pano dolu |

---

## 14. Açık sorular ve riskler

**Açık sorular (ADR gerektirir):**

1. **tiktoken-rs minimum sürümü ve model coverage:** hangi BPE sözlükleri gemide olacak? Karar
   Phase 1 sonu; varsayılan rough kalır, `precise-tokens` yalnız boundary kararlarında A/B için.
2. **Anthropic'te `tools[]` cache marker'ı:** Hermes tool satırlarına msg-level marker koyuyor
   (native'de); Rust'ta tool şemalarının marker'ı istek kökünde mi (tools[] elemanlarında) mi duracak?
   Provider crate sözleşmesinde netleştirilecek.
3. **Arşiv depolama sınırı:** SQLite blob vs dosya-dizin hibriti; `cache/pruned` parity'sinde hangisi
   varsayılan? Sandbox senkronizasyonu (Hermes bind-mount davranışı) hangi adapter'da yaşayacak?
4. **`select_context`'in cache ekonomisi:** retrieval genişletmesi hangi koşulda `prefix_break`'e
   değer? (ekonomik testin formülü §10.1; eşik ADR'si açık).
5. **Özet modeli pencere yetersizliği:** Hermes'te bilinen en kötü durum özetsiz düşüş (§5.6).
   Chunked/map-reduce özet mi, feasibility clamp'in agresifleştirilmesi mi? Phase 2 ADR.
6. **Multi-agent (§9) context sharing:** subagent'a verilen özetin üst sınırı ve parent'ta geri
   gelen sonuç satırlarının bütçe sınıfı; her subagent kendi `PromptCacheKey`'iyle mi yaşar? (Evet
   öneriyoruz — ayrı oturum = ayrı cache.) ADR açık.
7. **Skill manifest > eşik:** `skill_search` disclosure'un eşiği ve arama motoru (FTS5 mi, embedding
   mi — §6 altyapısını paylaşır mı?).
8. **Türkçe/mixed-script doğruluğu:** kaba tahminin Türkçe metinlerdeki oranı ölçülecek; bant dışıysa
   rough katsayısı Türkçe yoğunluğu için ayrı kalibrasyon (sadece CJK düzeltmesi parity'nin bilinen
   sınırı).

**Riskler ve indirgeme:**

| Risk | Etki | İndirgeme |
| --- | --- | --- |
| Gizli prefix ihlali (bir surface'in bypass'ı) | maliyet patlaması; kullanıcının faturası | `StabilityGuard` tek kapı + PREFIX_STABILITY CI + `prefix_stability_violations` pano metriği = 0 hedefi |
| Özet modeli penceresi < ana model | özetsiz bilgi kaybı | feasibility clamp (P13 parity) + uyarı + ADR 5 |
| Gateway oturumlarında erken/eğer compaction (Hermes dersi: 50% hygiene thrash yaptı) | gereksiz maliyet + gecikme | %85 hygiene sabit kalır; anti-thrash cooldown'lar parity |
| Compaction gecikmesi interaktif oturumu dondurur | UX | deterministik Faz 1 her zaman ucuz; prepared compaction Phase 3;cooldown merdiveni |
| tiktoken/model sözlük sürüklemesi | yanlış bütçe | rough-first karar (§7.2); precise deneysel |
| Native compaction'ın provider uyumsuzluğu (structured rejection → session başına disable) | karmaşıklık | capability bayrağı + rejection'da session-local devre dışı + lokal compressor yedek sahiplik (F10) |
| Arşiv büyümesi | disk | retention sweep + `referenced_archive_refs` koruması (P16) |

---

## 15. Özet: motorun tek cümlelik taahhüdü

**Değişmeyen her şey donmuş, hash'li ve bir kez kurulur; değişen tek şey suffix'tir; suffix'i
küçültme yetkisi yalnız compression'dadır — ve her kırılma, ölçülen bedeliyle kayda geçer.**
