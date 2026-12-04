# HERMES RUST — Teknik Tasarım 08: Skills ve Learning Loop

> **Kapsam:** PLAN.md §8 "Skills ve Learning Loop" + §19.7 "Self-Improving Skills" + §20 öncelikler.
> **Durum:** Phase 0 tasarım çıktısı (Ajan #8). Referans kod tabanı: `base-hermes/` (salt-okunur).
> **Phase kararı:** Skill sistemi **Phase 2**, learning loop **Phase 3** (§15).

---

## 1. Amaç ve kapsam

Agent yalnızca görev yapmakla kalmamalı; tekrarladığı başarılı davranışları **test edilebilir,
versiyonlanabilir ve onaylanabilir** skill'lere dönüştürebilmelidir (§19.7). Bu doküman iki sistemi tasarlar:

1. **hermes-skills** — Skill formatı, registry (yükleme/versiyonlama/rollback), progressive disclosure,
   çalıştırma modeli ve güvenlik taraması. Statik, deterministik, LLM'siz test edilebilir bir temel.
2. **hermes-learning** — Learning loop: görev sonrası outcome değerlendirme, tekrar kullanılabilir
   desen tespiti, skill taslağı üretimi, doğrulama, onay ve registry'e alma; ayrıca skill ömür döngüsü
   bakımı (curator).

Tasarımın iki sert kısıtı:

- **agentskills.io uyumluluğu:** Skill paketi, diğer ekosistemlerin okuyabileceği standart formatta
  kalmalı; kendi formatımıza bağımlılık ihmal edilebilir bir sorun olmalı (§8).
- **Otomatik değişim sınırlı ve denetlenebilir:** Agent'in kendi skill'lerini değiştirmesi staging +
  doğrulama + onay kapısı + denetim kaydı + regresyon testi zincirinden geçer; her değişim geri
  alınabilir (§8: "eski sürüm geri alınabilir").

Kapsam **dışı**: skill'lerin ağ üzerinden pazarlanması (skills hub topluluk kataloğunun Rust tarafı
ayrı bir tasarım notuna bırakıldı — §13 Açık sorular), memory engine ile içerik paylaşımı (MD-08
dokümanının yetkisinde), plugin/WASM işlevselliği (hermes-plugins'e ait).

---

## 2. Crate yapısı: `hermes-skills`, `hermes-learning`

PLAN.md §2 workspace'indeki iki crate'in rolleri ve bağımlılık yönleri:

```text
crates/
├── hermes-skills/        # Format + registry + disclosure + executor
│   ├── manifest/         #   SKILL.md parse, doğrulama, serde tipler
│   ├── registry/         #   yükleme, sürüm deposu, rollback, kaynak doğrulama
│   ├── index/            #   <available_skills> üretimi + delta hesabı
│   ├── tools/            #   skills_list / skill_view / skill_manage native tool'ları
│   ├── guards/           #   pinned/locked/read-before-write/delete guard'ları
│   ├── security/         #   statik tarama (regex + AST) ve credential kuralları
│   ├── executor/         #   3-seviyeli çalıştırma modeli (bkz. §9)
│   └── tests-fixtures/   #   doğrulama paketi (bkz. §12)
└── hermes-learning/      # Learning loop + curator
    ├── outcome/          #   OutcomeRecord toplama ve skorlama
    ├── detect/           #   desen tespiti (deterministik sinyaller + LLM sınıflandırma)
    ├── draft/            #   taslak üretim fork'u (LLM, tool whitelist'li)
    ├── validation/       #   manifest lint + security scan + regresyon test çalıştırıcı
    ├── approval/         #   onay kapısı ve politika motoru arabirimi
    └── curator/          #   ömür döngüsi: active→stale→archived, consolidation
```

**Bağımlılık kuralları (PLAN.md §2 "kritik tasarım kararı" ile uyumlu):**

```text
hermes-skills  → hermes-core (türler), hermes-storage (SQLite index), hermes-security (politika tipi,
                 imza doğrulama), hermes-observability (olay yayını)
hermes-learning → hermes-skills, hermes-core, hermes-storage, hermes-agent (OutcomeRecord olayları,
                 review fork için agent runner arayüzü — trait üzerinden, ters bağımlılık yok),
                 hermes-scheduler (curator periodik işleri, Phase 3'te)
```

- `hermes-skills` **hiçbir LLM provider'ına bağlı değildir**; `hermes-learning` LLM'i yalnızca
  `hermes-agent`'ın sunduğu `AuxiliaryRunner` trait'i üzerinden kullanır (base-hermes'teki
  `auxiliary` çözümlemesinin karşılığı: curator/review fork LLM çağrıları ana döngüden bağımsız
  çözümlenir, kendi model/fallback zinciri vardır).
- `hermes-learning` → `hermes-agent` bağımlılığı tek yönlü ve trait'e indirgenmiştir; agent çekirdeği
  learning'den habersiz çalışabilmelidir (skill sistemi Phase 2'de, learning Phase 3'te devreye girecek).
- Paylaşılan türler (`SkillName`, `ContentHash`, `VersionSelector`) `hermes-core`'da yaşar.

---

## 3. Skill manifest tasarımı

### 3.1 Format kararı

Tek format: **`SKILL.md` = agentskills.io uyumlu YAML frontmatter + Markdown gövde**, Hermes
uzantıları `metadata.hermes.*` alt ad alanında. Nedenler:

- base-hermes zaten bu şekildedir (`skills/AGENTS.md`: name, description, version, author, license,
  platforms, `metadata.hermes.{tags,category,related_skills,config}`); birebir okuma backward compat
  hedefini bedavaya getirir.
- agentskills.io standardı `name` (≤64, `[a-z0-9-]`, tire kuralları), `description` (≤1024),
  `license`, `compatibility` (≤500), `metadata` (string→string), `allowed-tools` alanlarını tanımlar.
  Zengin tiplerimiz (listeler, şemalar, test case'leri) standardın `metadata` haritasına sığmaz;
  bunları `metadata.hermes.*` ad alanına koyar, standart alanları bozmayız.

**Uyumluluk modu:** Ayrıştırıcı iki mod çalışır.

- `Strict` — agentskills.io doğrulaması: standart alan kuralları + `metadata` değerlerinin string
  olması. Dışa aktarma (`hermes skills export --strict`) hermes uzantılarını ya string'e indirger
  (ör. `tags: "a,b,c"`) ya da `metadata.hermes` girdisini düşürür; çıktı `skills-ref validate`
  temizdir.
- `Extended` — Hermes parite modu: `metadata.hermes` altında yapılandırılmış değerler kabul edilir;
  Hermes'in top-level `version`/`author`/`platforms`/`tags`/`category` alanları da okunup
  normalizasyonda `metadata.hermes`'e taşınır (base-hermes yükleyicisinin tersine çevirdiği
  yansıtmanın aynısı).

### 3.2 Frontmatter örneği (Extended mod — learning loop'un üreteceği biçim)

```yaml
---
# ——— agentskills.io standart alanları ———
name: pdf-invoice-splitter
description: "Split invoice PDFs per vendor and extract totals. Use when batching invoices."
license: MIT
compatibility: "Requires pdftotext and network access to vendor portals"
allowed-tools: "read_file terminal"
metadata:
  hermes:
    version: "1.2.0"                    # semver; registry sürüm anahtarı
    author: "Ayşe Yılmaz (@ayse), Hermes Agent"
    category: productivity
    tags: [pdf, invoice, finance]
    related_skills: [pdf-processing]
    platforms: [linux, macos, windows]  # OS kapısı (Hermes paritesi)
    # ——— Hermes uzantıları ———
    level: steps                        # prompt | steps | workflow  (bkz. §9)
    inputs:                             # JSON Schema (serileştirilmiş)
      type: object
      properties:
        pdf_path: { type: string }
      required: [pdf_path]
    outputs:
      type: object
      properties:
        rows: { type: array, items: { type: object } }
    dependencies:
      - { kind: cli, name: pdftotext, check: "pdftotext -v" }
      - { kind: mcp, name: gsheets, setup: "## Prerequisites bölümüne bak" }
    test_cases:
      - id: splits-three-vendors
        kind: golden_prompt             # golden_prompt | script_eval | tool_trace | static_check
        input: { fixture: "fixtures/3-invoices.pdf" }
        expect: { rows_min: 3, contains: ["vendor_total"] }
      - id: handles-encrypted-pdf
        kind: script_eval
        script: scripts/selftest.py
        expect: { exit: 0 }
    permissions:
      tools: [read_file, terminal]      # allowed-tools ile hizalı; executor izin seti
      network: { hosts: ["invoices.example.com"] }
      filesystem: { write: ["${HERMES_SKILL_DIR}/out"] }
      secrets: []                       # isimlendirilmiş secret referansları; boşsa .env okunamaz
    provenance:
      origin: agent_created             # bundled | user_created | agent_created | hub
      created_by: { agent: { session: "ses_01H...", task: "tsk_..." } }
      created_at: "2026-12-04T10:12:00Z"
      derived_from: []                  # [(skill_name, content_hash)]
      task_ids: [tsk_a1, tsk_b7]        # hangi görevlerden öğrenildi
      confidence: 0.82                  # outcome değerlendirmesinden
    config:                             # config.yaml'dan `skills.config.<key>` ile enjekte edilir
      output_dir: { prompt: "Faturalar hangi klasöre yazılsın?", default: "~/invoices" }
---
# Gövde: `# <Skill> Skill`, 2-3 cümle giriş, ## When to Use, ## Prerequisites, ## How to Run,
# ## Quick Reference, ## Procedure, ## Pitfalls, ## Verification (Hermes authoring sırası korunur).
```

### 3.3 Rust tipleri

```rust
// crates/hermes-skills/src/manifest/mod.rs
pub type SkillName = Arc<str>;   // doğrulanmış: ^[a-z0-9]+(-[a-z0-9]+)*$, ≤64, dizin adıyla eşleşir
pub type ContentHash = [u8; 32]; // sha256

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillManifest {
    // agentskills.io standart alanları
    pub name: SkillName,
    pub description: String,                 // ≤1024; görüntü limiti 60 ayrı kuraldır
    pub license: Option<String>,
    pub compatibility: Option<String>,       // ≤500
    #[serde(default)]
    pub allowed_tools: Option<AllowedTools>, // boşlukla ayrılmış string → parse edilir
    // Hermes uzantı bloğu
    #[serde(default)]
    pub hermes: HermesMeta,
    // Standardın metadata haritası (string→string); hermes bloğu ayrıştırıldıktan sonraki artıklar
    #[serde(flatten)]
    pub extra_metadata: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HermesMeta {
    pub version: Version,                    // semver
    pub author: String,                      // insan önce (authoring kuralı)
    pub category: Option<Category>,
    pub tags: Vec<String>,
    pub related_skills: Vec<SkillName>,
    pub platforms: Vec<Platform>,            // boş = tüm OS
    pub level: SkillLevel,                   // Prompt | Steps | Workflow
    pub inputs: Option<JsonValue>,           // JSON Schema belgesi
    pub outputs: Option<JsonValue>,
    pub dependencies: Vec<Dependency>,       // Cli | Mcp | Skill | PythonPkg | Binary
    pub test_cases: Vec<TestCase>,
    pub permissions: PermissionSet,
    pub provenance: Provenance,
    pub config: BTreeMap<String, ConfigSpec>,
    pub blueprint: Option<BlueprintSpec>,    // cron köprüsü (parite: metadata.hermes.blueprint)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillLevel { Prompt, Steps, Workflow }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestCase {
    pub id: String,
    pub kind: TestCaseKind,                  // StaticCheck | ScriptEval | GoldenPrompt | ToolTrace
    pub input: TestInput,                    // fixture yolu veya satır-içi değerler
    pub expect: TestExpectation,             // exit kod, içerik iddiası, şema uyumu
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Provenance {
    pub origin: Origin,
    pub created_by: Actor,                   // Human { name, handle } | Agent { session, task }
    pub created_at: DateTime<Utc>,
    pub derived_from: Vec<(SkillName, ContentHash)>,
    pub task_ids: Vec<TaskId>,
    pub confidence: Option<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionSet {
    pub tools: BTreeSet<String>,
    pub network: NetworkPolicy,              // None | Hosts(BTreeSet<String>) | All
    pub filesystem: FilesystemScope,         // read/write path desenleri
    pub secrets: BTreeSet<String>,           // isimlendirilmiş referanslar; executor sadece bunları görür
    pub requires_approval: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillBody {                      // SKILL.md gövdesi (instructions)
    pub markdown: String,
    pub resources: Vec<ResourceRef>,         // references/ templates/ scripts/ assets/ envanteri
}
```

**Doğrulama kuralları (`manifest::validate`)** — deterministik, iki kaynaklı:

1. agentskills.io: `name` biçimi/dizin eşleşmesi, `description` 1–1024, `compatibility` ≤500,
   metadata string değerleri.
2. Hermes authoring standartları (base-hermes `tests/skills/test_authoring_standards.py`
   karşılığı, uyarı→hata kademeli): `description` ≤60 karakter, tek cümle, nokta ile biter, pazarlama
   sözcüğü yok; gövde native tool/MCP adlarını backtick ile anar; `platforms` kapısı POSIX-spesifik
   desenler ile çelişmez; `author` insanı önce yazar; bölüm sırası.

---

## 4. Skill Registry: yükleme, versiyonlama, rollback, doğrulama

### 4.1 Depo yerleşimi

Hermes paritesi için **aktif görünüm** `skills/<category>/<name>/SKILL.md` ağacı olarak kalır
(kullanıcı ve dış araçlar aynı düzeni görür); gerçeğin kaynağı ise içerik-adresli sürüm deposudur:

```text
$HERMES_HOME/
├── skills/                          # AKTİF GÖRÜNÜM (Hermes uyumlu): <category>/<name>/SKILL.md
│   ├── .archive/<name>/<ts>-<ver>/  # arşiv (silme yok; restore edilebilir — curator paritesi)
│   ├── .usage/usage.sqlite          # telemetry (Hermes: .usage.json; ikisi de okunur, yazma sqlite)
│   └── .ledger.jsonl                # değişim denetim defteri (Hermes: .curator_ledger.jsonl)
├── skills-store/                    # SÜRÜM DEPOSU (gerçeğin kaynağı)
│   ├── blobs/sha256/<hex>           # içerik-adresli dosya gövdeleri
│   ├── versions/<name>/<semver>/    # sürüm manifest + dosya manifest + imza
│   └── index.sqlite                 # registry index (hermes-storage)
└── skills-staging/<draft_id>/       # onay bekleyen taslaklar (learning loop yazma hedefi)
```

- Aktif görünümdeki her klasör, sürüm deposundaki bir `VersionRecord`'a işaret eden bir pointer
  dosyasıdır (`.hermes-skill-pointer`: `{version, content_hash}`). Rollback = pointer'ın önceki
  sürüme çevrilmesi + ledger kaydı; dosyalar blob deposundan yeniden materialize edilir.
- `optional-skills/` karşılığı: registry'de `state: optional` kayıtlar; `hermes skills install
  official/<category>/<skill>` aktif görünüme taşır (parite: `OptionalSkillSource`).

### 4.2 Registry API

```rust
pub struct SkillRegistry { store: Arc<VersionStore>, index: Arc<RegistryIndexDb>, policy: Arc<InstallPolicy> }

impl SkillRegistry {
    pub async fn install(&self, bundle: &SkillBundle, source: SourceRef) -> Result<InstalledSkill, InstallError>;
    pub async fn patch(&self, name: &SkillName, patch: &SkillPatch, actor: &Actor) -> Result<VersionRecord, PatchError>;
    pub async fn resolve(&self, name: &SkillName) -> Result<ResolvedSkill, ResolveError>;   // aktif sürüm
    pub async fn versions(&self, name: &SkillName) -> Vec<VersionRecord>;
    pub async fn rollback(&self, name: &SkillName, to: VersionSelector) -> Result<(), RollbackError>;
    pub async fn archive(&self, name: &SkillName, actor: &Actor) -> Result<(), ArchiveError>; // silme YOK
    pub async fn restore(&self, name: &SkillName, version: VersionSelector) -> Result<(), RestoreError>;
}

pub struct VersionRecord {
    pub name: SkillName,
    pub version: Version,
    pub content_hash: ContentHash,      // manifest + dosya manifest'in birleşik hash'i
    pub files: Vec<FileEntry>,          // path → blob hash
    pub state: SkillState,              // Active | Staged | Archived | Optional
    pub pinned: bool, pub locked: bool,
    pub approved_by: Option<ApprovalRef>,
    pub created_at: DateTime<Utc>,
}
```

### 4.3 Yükleme akışı (install pipeline — base-hermes `skills_hub_install` paritesi)

1. **Karantina:** paket `skills-staging/incoming-<id>/` altına açılır; hiçbir adım aktif ağaca
   doğrudan yazmaz.
2. **Statik tarama (`hermes-skills::security`):** regex katmanı (güven duyulmuş depo kuralları,
   agent-config hedefli shell deseni, credential kuralları) + AST derin taraması (dinamik import /
   dynamic attribute — uyarı, kapı değil). Base-hermes'teki üç güven katmanı korunur:
   `builtin` (taranmaz), `trusted` (bilinen kaynaklar; "caution" bulguları geçer), `community`
   (her bulgu `--force` olmadan engeller). NVIDIA SkillEvaluator Tier 1 taraması **danışsal
   (advisory) eklenti** olarak bağlanır: uyarır, engellemez.
3. **Hedef güvenliği:** symlink/junction kontrolü, kategori kovası, iç içe skill tespiti, ad çakışması.
4. **Manifest doğrulama:** §3.3 kuralları; `test_cases` varsa kurulumda **kurulum-sonrası smoke
   çalıştırması** (sandbox'ta `static_check` + `script_eval` türleri) koşulur.
5. **Sürüm yazımı:** blob deposuna içerik yaz, `VersionRecord` oluştur, pointer'ı çevir, index
   güncelle, ledger'a `install` girdisi yaz, **imza/kaynak doğrulaması** (§4.4) sonucunu kaydet.
6. **Delta yayını:** index değişti → ContextEngine'e `SkillIndexDelta` olayı (§8).

### 4.4 İmza / kaynak doğrulama

- `SourceRef` üç kaynak tipi taşır: `Bundled` (binary içine gömülü, hash dökümüyle karşılaştırılır),
  `Official` (resmî katalog; imzalı manifest), `Community` (git/hub URL).
- İmza: sürüm manifest'inin **minisign** imzası; resmî katalog anahtarı binary'ye gömülüdür.
  Community paketleri için imza opsiyoneldir; imzasız community içeriği `community-untrusted`
  sayılır ve tarama bulgusu ne kadar küçük olursa olsun açık onay ister.
- Her `VersionRecord` doğrulama sonucunu taşır (`TrustVerdict`); runtime, izin uygulamasında
  (§9) bu hükmi kullanır: doğrulanmamış skill'in `permissions.network: All` iddiası politika
  tarafından redde tabi tutulur.

### 4.5 Versiyonlama ve rollback kuralları

- Sürümler semver; **patch** girişleri agent veya kullanıcı tarafından üretilir; her patch yeni
  `VersionRecord` oluşturur (dosya üstüne yazma yok).
- `rollback(name, to)` yalnız var olan kayıtlı sürümlere gider; hedef sürümün dosya blob'ları
  eksikse **fail-closed** (kısmi geri alma yok). Rollback bir ledger girdisi yazar ve delta yayınlar.
- Silme yoktur; arşiv maksimum yıkıcı işlemdir (base-hermes curator invariant'ı).

---

## 5. Learning Loop pipeline'ı

§8 diyagramının her aşaması bir tür ve bir sahibiyle somutlaştırılır. Sahiplik kolonu
"kim çalıştırıyor" sorusunu yanıtlar: **agent** = kullanıcının konuşmasında aktif agent döngüsü,
**fork** = ana konuşmadan kopmuş arka plan görevi (tokio task; base-hermes'teki review fork'un
async karşılığı — prompt cache'i paylaşmaz, konuşmayı asla bloklamaz), **cron** = scheduler işi,
**deterministik** = LLM'siz, test edilebilir saf kod.

| # | Aşama | Girdi → Çıktı | Sahip | Not |
|---|-------|---------------|-------|-----|
| 1 | **TASK COMPLETED** | turn sonu → `OutcomeRecord` | agent (turn finalizer) | Olay §19.6 Execution Replay iz kaydıyla eşleşir |
| 2 | **OUTCOME EVALUATION** | `OutcomeRecord` → `Evaluation` | fork (eşik tetikli) veya kullanıcı (`/refine`) | §6 |
| 3 | **REUSABLE PATTERN DETECTED?** | `Evaluation` → `Option<PatternCandidate>` | fork; deterministik sinyaller + LLM sınıflandırma | eşik altındaysa akış durur, hiçbir şey yazılmaz |
| 4 | **SKILL DRAFT** | `PatternCandidate` + transcript → `SkillDraft` | fork (tool whitelist: skill_view, skill_manage-staging) | yazma hedefi her zaman `skills-staging/` |
| 5 | **VALIDATION** | `SkillDraft` → `ValidationReport` | deterministik (hermes-skills::validation) | manifest lint, security scan, skill'in kendi test case'leri sandbox'ta |
| 6 | **USER / POLICY APPROVAL** | `ValidationReport` → `ApprovalDecision` | politika motoru (otomatik) veya kullanıcı kapısı | §7 |
| 7 | **SKILL REGISTRY** | `SkillDraft` + onay → `VersionRecord` | hermes-skills install/patch | pointer çevrilir, ledger + delta |
| 8 | **FUTURE TASK RETRIEVAL** | — → index satırı kullanıcı bağlamında | ContextEngine | §8 |

```rust
pub struct OutcomeRecord { /* §6'da tam tanım */ }
pub struct Evaluation { pub task_id: TaskId, pub outcome: Outcome, pub score: f32,
                        pub signals: Vec<Signal>, pub reusable: ReusableVerdict }
pub struct PatternCandidate { pub kind: PatternKind,      // Correction | Technique | WorkflowFix
                              pub target: DraftTarget,    // PatchExisting{name,section} | NewSkill{class_name}
                              pub evidence: Vec<EvidenceRef> }
pub struct SkillDraft { pub draft_id: DraftId, pub manifest: SkillManifest,
                        pub body: SkillBody, pub origin: Origin, pub created_at: DateTime<Utc> }
pub struct ValidationReport { pub draft_id: DraftId, pub lint: LintResult, pub scan: ScanResult,
                              pub tests: TestRunSummary, pub verdict: Verdict }  // Pass | PassWithWarnings | Fail
pub enum ApprovalDecision { AutoApproved { policy_ref: PolicyRef }, QueuedForUser { queue_id: QueueId },
                            Denied { reason: DenialReason } }
```

**Tetikleme (Stage 1→2 ne zaman çalışır?):** base-hermes eşik modeli korunur ve iki ayrı sayaç
olarak taşınır — `memory.nudge_interval` ve `skills.creation_nudge_interval` (her ikisi varsayılan
10 tur/iterasyon). `n` iterasyon tamamlandığında finalizer bir review fork'u kuyruğa alır; fork
aynı anda tek olur (yeni tetik, çalışan review varken düşürülür), derin delegasyon çocuklarında
otomatik review çalışmaz. Yönetilen yerel llama-server çalıştıran kurulumlarda review, makine
boşta kuyruğuna ertelenir (parite: `review_idle_queue`). Kullanıcı `/refine <focus>` ile manuel
tetikleyebilir; manuel tetik otomatik kapıları (enabled/idle) bypass eder.

**Stage 4 fork'un davranış sözleşmesi (base-hermes `_SKILL_REVIEW_PROMPT` paritesi):** fork,
transcript'ten şu sinyalleri arar: kullanıcının stil/iş akışı düzeltmeleri ("bunu yapma", "çok
uzun"), ortaya çıkan teknik/workaround, yüklü bir skill'in hatalı/eksik çıkması. Tercih sırası:
(1) o turda **yüklü olan** skill'i yamala → (2) mevcut sınıf-düzeyi skill'i genişlet → (3) mevcut
şemsiye skill'e destek dosyası ekle (references/templates/scripts) → (4) ancak sınıf kapsamı boşsa
yeni, **sınıf-adında** skill taslağı oluştur (PR numarası/oturum artefaktı adı = ret). Read-before-write
kuralı korur: mevcut bir dosyayı yamalamadan önce o tur içinde `skill_view` ile taze yüklemiş olmak
zorunludur; bu kural guard'da LLM'e güvenmeden uygulanır.

**Sad-path'ler:** değerlendirme `Failure` dönerse stage 3 yalnız "nasıl başarısız olunduğu"
teknik içeriyorsa aday üretir (başarısızlık anlatısı → skill değil); validation `Fail` dönerse taslak
staging'de kalır ve gerekçesi kullanıcıya sunulur (`hermes skills drafts`); onay reddedilirse taslak
arşive iner, ledger'a `denied` girdisi yazılır; ikinci reddi gelen benzer taslaklar aynı
`PatternKind` için sessizleşir (spam koruması, eşik sinyalle ayarlanır).

---

## 6. Outcome evaluation: görev başarı metriği

`OutcomeRecord`, agent motorunun **zaten ürettiği** verilerden kurulur; ayrıca bir ölçüm
altyapısı gerektirmez (§19.6 Execution Replay ile aynı olay akışını paylaşır):

```rust
pub struct OutcomeRecord {
    pub task_id: TaskId,
    pub session_id: SessionId,
    pub goal: String,                      // kullanıcının istek cümlesi
    pub trace_id: TraceId,                 // tool çağrı zinciri replay kaydı
    pub tests: Option<TestSummary>,        // görev içinde koşulan testler (geçen/toplam)
    pub retries: u32,
    pub errors: Vec<ErrorEvent>,           // hata sınıfı + hangi adımda
    pub budget: BudgetSummary,             // token/adım/süre harcaması vs. bütçe
    pub user_feedback: Option<UserFeedback>,
    pub outcome: Outcome,                  // Success | Partial | Failure | Aborted
}

pub enum UserFeedback {
    Explicit { rating: Option<u8>, correction: Option<String> }, // kanal varsa
    Implicit { correction_detected: bool, correction_excerpt: Option<String> }, // transkript sinyali
}
```

Skorlama (`outcome::score`) kaba ve açıklanabilir tutulur — learning loop'un kalitesini belirleyen
skorun kendisi değil, **sinyallerin** (stage 3) doğruluğudur:

- **Deterministik bileşen:** test sonucu (varsa ağırlıklı), hata sayısı/oranı, retry sayısı, budget
  aşımı, delegasyon tamamlanma durumu → 0..1 skala.
- **Kullanıcı bileşeni:** düzeltme sinyali varsa skoru düşürür ama **asla tek başına karar verdirmez**;
  düzeltme metni stage 3'e kanıt olarak taşınır (`EvidenceRef`).
- **Ambiguity:** `Partial` sonuçlar skill üretimine değil, mevcut skill'in "Pitfalls" bölümüne aday
  olur (düzeltme hangi seviyeye yazılacağına dair base-hermes tercihi: memory = "kim/ne", skill =
  "bu iş nasıl yapılır").

Kullanılmayan hiçbir metrik toplanmaz; `OutcomeRecord` alanlarının tamamı replay log'undan
türetilebilir, böylece §21.2'deki "test fixture stratejisi" hedefiyle uyumludur (değerlendirme
testleri gerçek transkript fixture'ları üzerinde koşar).

---

## 7. Otomatik skill güncelleme politikası: sınırlı + denetlenebilir

Planın madde hedefi: "yeni sürüm önce test ortamında doğrulanır, eski sürüm geri alınabilir."
Politika dört katmandan oluşur:

### 7.1 Kim neyi değiştirebilir (yazma yetki matrisi)

| Kaynak (provenance.origin) | Agent patch'i | Curator konsolidasyonu | Not |
|---|---|---|---|
| `bundled` | hayır (korumalı liste hariç) | hayır | slash komut taşıyıcıları `PROTECTED_BUILTINS` |
| `hub` (installed) | hayır | hayır | güncelleme yalnız hub akışından |
| `user_created` | opt-in (`policy.allow_agent_patches_user`) | opt-in | kilitliyse asla |
| `agent_created` | evet (staging zorunlu) | evet | curator'ın asıl alanı |

- `pinned` her otomatik geçişten ve LLM incelemesinden muaf; `locked` her yazma yolunu reddeder
  (`--yolo` dahil — parite: skill_lock).
- Cron işi tarafından referans verilen skill'ler asla arşivlenmez; konsolidasyon bunlara dokunabilir
  ancak **scheduler referans yeniden yazımı** curator tarafından tetiklenir (parite:
  `_rewrite_cron_refs`).
- Silme yok: arşiv maksimum; arşivden restore mümkün.

### 7.2 Staging ve doğrulama (yeni sürüm önce test ortamında)

- Fork kaynaklı her yazma `skills-staging/` altına gider (Rust'ta varsayılan **açık**; base-hermes'te
  `guard_agent_created` opt-in'di — self-improving skills farklılaştırıcısı olduğumuz için sıkılaştırıldı).
- Doğrulama zinciri: manifest lint → security scan (baseline diff: yalnız **yeni** bulgular sayılır,
  parite `_scan_baseline`) → skill'in kendi `test_cases`'i sandbox'ta koşar (`script_eval` + `static_check`
  her zaman; `golden_prompt` LLM varsa örneklemeli). Regresyon testi **fail ⇒ publish yok**;
  taslak gerekçeyle staged kalır.
- Foreground (kullanıcının doğrudan istediği) yazmalar doğrudan aktif ağaca gider ama yine taranır;
  provenance ayrımı ContextVar karşılığı olan task-scope bayrağıyla yapılır (`write_origin`:
  `Foreground | BackgroundReview | Refine`).

### 7.3 Onay kapısı (approval gate)

Üç mod, config anahtarı `skills.approval`:

| Mod | Davranış | Varsayılan |
|---|---|---|
| `auto` | politika koşulları sağlanırsa user'a sormadan uygula | — |
| `inline` | etkileşimli yüzeylerde satır içi sor; asenkron yüzeylerde kuyruk (`/skills pending`) | CLI/desktop |
| `queue` | her değişim kuyruğa; kullanıcı toplu onaylar | gateway/messaging |

Politika koşulları (`PolicyRef` ile sürümlenir, audit'e işlenir): başarılı doğrulama, skor ≥ eşik,
diff boyutu < eşik, security findings = 0, test green, hedef skill `agent_created|user_created`
ve kilitli değil. **Değişmez:** otomatik geçiş olsa bile değişim ledger'a yazılır ve 24 saat
boyunca tek komutla geri alınabilir durumda saklanır (önceki sürüm pointer'ı arşivlenmez).

### 7.4 Denetim kaydı (audit)

Base-hermes `skill_ledger` birebir taşınır ve güçlendirilir:

- Her mutasyon bir JSONL girdisi: `{ts, actor, action, skill, from_ver, to_ver, file_manifest_before,
  file_manifest_after, blobs: [sha256], policy_ref, approval}`.
- Blob'lar içerik-adresli saklanır → **tek-edit rollback** ve tam geri yükleme mümkündür; rollback
  yolu kendi güvenlik yakalamasını yapamazsa **fail-closed**.
- Telemetry-not-a-gate ilkesi korunur: ledger yazma hatası normal yazmayı bloklamaz; yalnız
  rollback kendi bütünlüğünü zorlar.

---

## 8. Progressive disclosure entegrasyonu (§7 ContextEngine sözleşmesi)

**Sözleşme:** metadata ContextEngine'e gider, gövde yalnızca talep üzerine. Bu, PLAN.md §7'nin
"Progressive skill disclosure" maddesinin somut trait'idir:

```rust
#[async_trait]
pub trait SkillSource: Send + Sync {
    /// Startup'ta mtime-önbellekli tarama;ContextEngine SkillIndex bölümünü bunlarla kurar.
    fn index(&self) -> Vec<SkillIndexEntry>;
    /// Gövde: yalnızca aktivasyon sonrası (skill_view tool'u veya slash komutu).
    async fn load_body(&self, name: &SkillName) -> Result<Arc<SkillBody>, SkillError>;
    /// references/ | templates/ | scripts/ | assets/ altından tek dosya, talep üzerine.
    async fn load_resource(&self, name: &SkillName, path: &RelPath) -> Result<Bytes, SkillError>;
    /// Konuşma ortasında index değişikliği → ContextEngine'e delta.
    fn subscribe_delta(&self) -> broadcast::Receiver<SkillIndexDelta>;
}

pub struct SkillIndexEntry {
    pub name: SkillName,
    pub description_display: String,   // ≤60 (SKILL_PROMPT_DESC_LIMIT paritesi; kullanıcı
                                       // skills.index_desc_limit ile yalnız kendi index'ini genişletir)
    pub category: Option<Category>,
    pub tags: Vec<String>,
    pub level: SkillLevel,             // runtime'a hangi çalıştırma modelinin geçerli olduğunu söyler
    pub state: SkillState,
}
```

Kurallar (base-hermes davranış paritesi):

- **Index byte-stability:** `<available_skills>` bloğu konuşma ömrü boyunca sabittir; prompt cache
  kutsaldır (§7). Bir skill kurulur/oluşturulur/kaldırılırken fark, **tur başına kullanıcı-mesajı
  notu kanalıyla** cached prefix'in ardına iletilir (parite: `skills_index_delta`, cloudflare-os#267
  yaklaşımı). Her not prompt'un taşıdığı index'e göre TAM farkı bildirir; en yeni not + prompt =
  modelin gördüğü tam kayıt.
- **Sayfalama yok:** skill yükleyici tool'larda `offset/limit` yasaktır; agent bir skill'i tam okur
  (kök rubric). Uzun SKILL.md (>~24k karakter) doğrulama uyarısı alır: derinlik `references/`'a
  itilmeli (curator konsolidasyon hedefi de budur).
- **Bütçe:** SkillIndex, §7 bağlam bütçesinde kendi bölümüne sahiptir; aşım durumunda kategori
  demotion'u (yalnız adlar) uygulanır — parite davranış korunur.
- **Aktivasyon yolları:** `skill_view(name)` tool çağrısı (model başlatmalı) veya slash komutu
  (`/skill-name`) — slash komutu **kullanıcı mesajı olarak** enjekte edilir, sistem prompt'una
  asla dokunmaz (parite: `skill_commands`).
- **Envanter token maliyeti:** hedef — 100 skill'lik kurulumda index ≤ ~2.5k token; benchmark
  senaryosu B-skills ile ölçülür (§13).

---

## 9. Skill çalıştırma modeli: üç seviye

Skill tek şey değildir; üç seviye tanımlanır ve manifest `level` alanı hangisinin geçerli olduğunu
söyler. Üçü de aynı registry ve aynı doğrulama zincirinden geçer; seviye yalnızca **çalıştırma**
sözleşmesini değiştirir.

### Seviye 1 — Prompt skill (`level: prompt`)

- **Nedir:** SKILL.md gövdesi = talimatlar. Base-hermes'in bugünkü her skill'i bu seviyededir.
- **Çalıştırma:** aktivasyonda gövde bağlama girer (skill_view ya da slash injection); model
  talimatları izler; tool seçimini model yapar.
- **Doğrulama:** statik lint + security scan (+ golden_prompt testleri LLM varsa).
- **Risk profili:** en düşük; deterministik davranış garantisi yoktur ama talimat sayılır.

### Seviye 2 — Step skill (`level: steps`)

- **Nedir:** manifest'te adım listesi: her adımın id'si, doğal dil talimatı, izinli tool'ları ve
  beklenen çıktı şeması (JSON Schema) vardır.
- **Çalıştırma:** model yine yürütücüdür ama runtime her adımı doğrular: adımın tool izni
  (`permissions.tools` alt kümesi), şema uygunluğu, zorunlu sıra (`requires` zinciri). Şema ihlali
  adımı başarısız işaretler; model bir kez düzeltir, sonra skill hata mesajıyla durur.
- **Doğrulama:** `tool_trace` test case'leri — kayıtlı iz replay'i adım dizisiyle karşılaştırılır.
- **Kim kullanır:** learning loop'un ürettiği skill'ler en az L2'de doğrulanabilir olmak zorundadır
  (test edilebilirlik §19.7'nin şartı).

### Seviye 3 — Workflow skill (`level: workflow`)

- **Nedir:** deterministik DAG: düğümler `tool` (ad + argüman şablonu), `script` (skill'in
  `scripts/` altındaki kod, sandbox'ta), `judgment` (LLM karar düğümü) ve `gate` (onay/duraklat).
- **Çalıştırma:** executor (`hermes-skills::executor`) DAG'i koşturur; LLM yalnız judgment düğümlerinde
  devreye girer. Replay/audit doğaldır: her düğüm girdi/çıktısı ledger'a yazar; Execution Replay
  (§19.6) workflow koşusunu düğüm düzeyinde oynatabilir.
- **İzin:** manifest `permissions` executor'da **sert uygulanır** (tool beyaz listesi, ağ host
  listesi, dosya yolları); izin dışı düğüm koşum öncesi reddedilir.
- **Kim kullanır:** kurumsal/tekrarlı süreçler (haftalık rapor, fatura ayırma); blueprint köprüsü
  (cron) öncelikle L3 skill'leri hedefler.

```rust
pub enum SkillProgram {
    Prompt(Arc<SkillBody>),
    Steps(StepList),
    Workflow(WorkflowDag),
}
pub struct Step { pub id: StepId, pub instruction: String,
                  pub tools: BTreeSet<String>, pub requires: Vec<StepId>,
                  pub output_schema: Option<JsonValue> }
pub enum WorkflowNode { Tool { name: String, args: JsonValue }, Script { path: RelPath, entry: String },
                        Judgment { prompt: String, schema: JsonValue }, Gate { label: String } }
```

**Seviye terfisi:** taslaklar her zaman L1 doğar; L2 terfisi en az bir `tool_trace` testini,
L3 terfisi tam `WorkflowDag` doğrulaması + onayı gerektirir. Terfi curated bir işlemdir
(`hermes skills promote`), model kendi başına seviye yükseltemez.

---

## 10. base-hermes parity haritası

| base-hermes | HERMES RUST | Parite hedefi |
|---|---|---|
| `SKILL.md` YAML frontmatter (name, description, version, author, license, platforms, `metadata.hermes.*`) | `SkillManifest` + `HermesMeta` (serde, §3) | **Okumada birebir** (mevcut skill ağacı değişmeden yüklenir); yazmada Extended, dışa aktarımda Strict |
| `skills/` + `optional-skills/` iki yüzey | aktif görünüm + `state: optional` kayıtlar | birebir (kurulum komutu dahil) |
| `skills_list` (yalnız ad+açıklama) / `skill_view` (tam + bağlı dosyalar) | aynı ad ve sözleşme, native tool | birebir; offset/limit yok |
| `<available_skills>` index + "yüklemeden yanıt verme" yönlendirmesi | ContextEngine `SkillIndex` bölümü + yönlendirme metni paritesi | davranışsal parite |
| `skills_index_delta` (tur başına kullanıcı-notu kanalı) | `SkillIndexDelta` broadcast + not kanalı | birebir yaklaşım |
| slash komut skill enjeksiyonu (kullanıcı mesajı) | aynı kural, prompt-cache değişmezi korunur | birebir |
| `${HERMES_SKILL_DIR}` token'ları + satır-içi `` !`cmd` `` | şablon motoru (output cap 4000) | birebir |
| `skill_manage` (create/patch/write_file/remove_file/delete) | aynı aksiyon seti + `submit_draft` | birebir + staging |
| Guard'lar: pinned, locked, read-before-write, background delete, cron-referenced | `guards/` modülü, aynı invariant'lar | birebir; guard kararı LLM'den bağımsız |
| `skills_guard` regex tarama + credential kuralları (`.env`/provider key okuma = yüksek bulgu) | `security/` regex katmanı | birebir kural seti (fixture'larla port) |
| `skills_ast_audit` (AST derin tarama, danışsal) | `security/` AST katmanı | birebir (hint, verdict değil) |
| NVIDIA SkillEvaluator Tier 1 (advisory) | opsiyonel advisory eklenti | opsiyonel |
| Trust katmanları: builtin / trusted / community(+force) | `TrustVerdict` + install politikası | birebir + imza (§4.4 eklenir) |
| `.usage.json` telemetry (use/view/patch count, last_activity, state, pinned) | `usage.sqlite` (+ json okuma) | birebir anlamlar |
| `.curator_ledger.jsonl` (before/after manifest, blob'lar, rollback) | `.ledger.jsonl` + blob deposu | birebir; rollback fail-closed korunur |
| `agent/curator.py` — otomatik geçişler (active→stale→archived), seed/reanchor, dry-run→canlı | `hermes-learning::curator` lifecycle walker | davranışsal parite; kural tablosu testlere sabitlenir |
| Curator LLM konsolidasyon geçişi (şemsiye birleştirme, adlandırma disiplini) | aynı prompt felsefesi + ayrık stage 3/4 | parite; dry-run-first korunur |
| `curator_backup.py` (koşu-öncesi tar.gz) | snapshot arşivi (blob deposundan) | birebir |
| `hermes curator status\|run\|pause\|...\|rollback` CLI | `hermes skills curator ...` alt komutları | birebir |
| Review fork (`background_review.py`): transkript replay, tool whitelist, combined/memory/skill prompt'ları | `ReviewFork` async task + aynı prompt üçlüsü | parite (sync daemon thread → async task; iptal/devir ve bekleyen-turu-bekletme davranışı korunur) |
| `creation_nudge_interval` / `memory.nudge_interval` eşikleri (varsayılan 10) | `ReviewTrigger` eşikleri | birebir varsayılanlar |
| `skill_provenance` write-origin (foreground vs background_review) | task-scope `WriteOrigin` | birebir; bilinmeyen origin fork guard'ını alır (fail-strict) |
| Blueprint (`metadata.hermes.blueprint` → cron `create_job`) | `BlueprintSpec` → hermes-scheduler | birebir |
| `skills.config.<key>` enjeksiyonu + setup soruları | `ConfigSpec` + enjeksiyon | birebir |
| `tests/skills/test_authoring_standards.py` | `hermes-skills::tests_fixtures` doğrulama paketi | birebir kurallar |

**Curator'daki bilinçli farklılıklar (sapma gerekçeleriyle):**

1. **Aşama ayrımı:** base-hermes curator, değerlendirme+taslak+yazmayı tek LLM fork'unda yapar;
   Rust sürümü stage 2–7'yi ayırır — validasyon deterministik hale gelir ve onay kapısı araya girer.
2. **Staging varsayılan açık:** `guard_agent_created` opt-in'den varsayılana çevrilir (farklılaştırıcı
   §19.7 "test edilebilir" sözünün önkoşulu).
3. **Versiyon deposu:** base-hermes dosya-üstüne-yazar + ledger ile rollback yapar; Rust'ta her
   patch yeni sürümdür, rollback pointer çevirmedir (daha ucuz ve tam).
4. **Consolidation cron-yeniden-yazımı:** scheduler API çağrısına indirgenir (dosya grep'i değil).

**Backward compat taahhüdü:** mevcut bir Hermes `~/.hermes/skills/` ağacı, HERMES RUST ilk
başlatmada **değiştirilmeden** yüklenir (Extended mod). Kullanıcı opt-in etmeden hiçbir skill
dosyası yeniden yazılmaz; registry'ye alma (versiyon deposuna göç) `hermes skills migrate`
komutuyla ve geri döndürülebilir şekilde yapılır.

---

## 11. Test stratejisi ve kabul kriterleri

### 11.1 Test stratejisi

**`hermes-skills` birim/kontrakt testleri:**

- Manifest round-trip: Extended→parse→serialize→parse eşdeğerliği; Strict mod reddi (standart
  ihlali örnekleri) ve kabulü (agentskills.io belge örnekleri fixture olarak).
- Platform kapısı, config enjeksiyonu, index üretimi (sıralama kararlılığı — prompt cache için
  byte-stability testi), delta hesap doğruluğu (ekle/çıkar/yeniden-adlandır matrisi).
- Install pipeline: karantina → tarama → pointer çevrimi; symlink/junction reddi; community +
  bulgu ⇒ block; `--force` akışı.
- Rollback: normal geri alma; **fail-closed** (blob eksik) testi; arşiv→restore.
- Guard matrisi: pinned/locked/cron-referenced/bundled hedeflerinde her aksiyonun beklenen reddi.
- Ledger: her mutasyonda girdi; rollback fail-closed; blob içerik-adres eşleşmesi.
- Security scan fixture'ları: base-hermes skills_guard kural deseni başına bir pozitif + bir
  negatif fixture; credential kuralları için `.env` okuma / provider-key bildirme vakaları.

**`hermes-learning` learning loop testleri:**

- **Happy path (uçtan uca, mock LLM + gerçek dosya sistemi):** başarılı görev transkripti →
  eşik tetikleri → fork çalışır → `PatternCandidate` → `SkillDraft` staging'de → validasyon
  (test case'leri koşar) → `auto` politika onayı → registry'de yeni sürüm → index delta notu
  turda iletilir → sonraki senaryoda skill index'te görünür.
- **Sad path'ler:** lint fail (60-karakter açıklama ihlali) ⇒ publish yok, gerekçe kuyrukta;
  security bulgu ⇒ block; regresyon testi fail ⇒ staged kalır; kullanıcı reddi ⇒ arşiv + `denied`
  ledger girdisi; tekrar eden benzer taslak ⇒ sessizleşme; fork iptali (kullanıcı turn'i) ⇒ yarım
  yazma yok (staging atomik).
- **Curator geçiş matrisi:** pinned/locked/cron/bundled/young-never-used kombinasyonları — her
  hücre beklenen geçiş; seed/reanchor davranışı.
- **Determinizm:** review fork'u kaldırıp sadece deterministik aşamalarla aynı girdiden aynı
  `ValidationReport` (LLM'siz tekrar üretilebilirlik — §21.5 ruhu).
- **Fixture stratejisi:** base-hermes `skills/` ağacından lisans-uyumlu 5–10 skill (küçük, bağımsız)
  fixture olarak alınır; gerçekte yüklenebilmeleri backward compat testinin kendisidir. Senaryo
  transkriptleri §21.2 fixture hedefine yazılır.

### 11.2 Kabul kriterleri (Phase 2–3 çıkış ölçütleri)

1. base-hermes'in `skills/` ağacı %100 yüklenebilir; hiçbir skill değiştirilmeden.
2. `skills_list`/`skill_view`/`skill_manage` sözleşme testleri Hermes davranışını birebir kilitler
   (offset/limit reddi dahil).
3. Index byte-stability + delta notu testi yeşil: konuşma ortasında skill kurulduğunda prompt cache
   bozulmaz, fark notla ulaşır.
4. Her install/patch sonrası ledger girdisi + geri alınabilirlik (rollback testi) kanıtlanır.
5. Learning loop happy path uçtan uca koşar; **her** sad path için taslak staging'de kalır ve
   kullanıcıya gerekçe gösterilir (sessiz veri kaybı yok).
6. Otomatik geçişler politika matrisiyle sınırlıdır; matris dışı hiçbir yazma yolu yoktur (kod
   incelemesi + test ile kanıtlanır).
7. Agent'in ayarlanabilir hızı: `skills.creation_nudge_interval` ile review sıklığı kapatılabilir
   (`0` = kapalı); review fork'u ana döngüyü hiçbir koşulda bloklamaz (latency bütçe testi).
8. Doğrulama paketi, authoring standartlarının tamamını deterministik kural olarak uygular
   (LLM'siz); standart değişimi tek modülde olur.

---

## 12. Phase haritası

| Phase | Kapsam | Çıkış kriteri |
|---|---|---|
| **Phase 0** (şimdi) | Bu tasarım + `SkillSource`/`SkillRegistry` trait eskizleri, agentskills.io uyumluluk kararları | Bu doküman + ADR'ye işlenen format kararı |
| **Phase 2 — skill sistemi** | `hermes-skills`: manifest, registry+versiyon deposu, guards, security scan, index+delta, `skills_list`/`skill_view`/`skill_manage`, slash injection, `skills.config` enjeksiyonu, optional yüzey, doğrulama paketi | Kabul kriterleri 1–4, 8 |
| **Phase 3 — learning loop** | `hermes-learning`: outcome değerlendirme, review fork, pattern detection, staging+validasyon, approval kapısı (CLI inline / kuyruk), curator + CLI, blueprint→cron köprüsü, Execution Replay olay bağlantısı | Kabul kriterleri 5–7 |
| Phase 4 | Performans: index tarama maliyeti, büyük registry ölçümü, security scan hızı | Benchmark raporu (§13) |

Bağımlılık notları: Phase 2 için `hermes-storage` (SQLite) ve `hermes-security` politika tipi hazır
olmalıdır; Phase 3 için `hermes-agent` (OutcomeRecord/turn finalizer kancası) ve `hermes-scheduler`
(curator periodik işi, blueprint cron köprüsü) gereklidir. Learning loop, Execution Replay (§19.6)
olmadan `tests: None` modunda çalışabilir; replay hazır olduğunda test-tabanlı skorlama devreye girer.

---

## 13. Açık sorular / riskler

**Açık sorular**

1. **Onay deneyimi yüzey başına:** gateway/messaging yüzeylerinde inline onay yok — kuyruk modu
   yeterli mi, yoksa zaman pencereli "sessiz onay" (X saat içinde itiraz gelmezse uygula) desenine
   mi izin vermeliyiz? (Güvenlik incelemesi gerekir; varsayılan kuyruk.)
2. **Şema dili:** `inputs/outputs` için JSON Schema'yı kitliyoruz; daha hafif bir sözleşme (örn.
   örnek tabanlı) L2/L3 doğrulamayı zorlaştırır. Alternatif: JSON Schema alt kümesi sınırı çizmek.
3. **Çoklu-agent sahipliği:** delegasyon çocuğu tamamladığında `OutcomeRecord` kime aittir — ebeveyn
   task'ına mı, çocuğun kendi task kimliğine mi? (Öneri: çocuk üretir, ebeveyn agregasyonu yapar;
   stage 3 yalnız ebeveyn seviyesinde çalışır — taslak spam'ini önler.)
4. **Imza altyapısı:** resmî katalog için minisign yeterli mi, yoksa Sigstore/WebAuthn tabanlı
   akış mı? Phase 3 sonuna kadar karar; Phase 2'de imza alanları rezerve.
5. **Dağıtık registry:** gelecekteki distributed runtime (P2 "İleri aşama") için sürüm deposunun
   cihazlar arası senkronizasyonu (ör. content-addressed çoğaltma) şimdi tasarımda yer ayırıp
   sonra mı bağlanmalı?
6. **Skill pazarı:** topluluk kataloğu (hub) Rust tarafında ayrı bir tasarım dosyası mı olmalı?
   (Öneri: evet — `09-skills-hub.md`; bu doküman yalnız SourceRef/Trust arayüzünü tanımlar.)
7. **Dil/kategori taksonomisi:** kategori adları Hermes kategorileriyle sabit mi kalmalı (parity)
   yoksa serbest mi (ekosistem)? (Öneri: parite + serbest kategori ekleme, lint uyarısıyla.)

**Riskler**

- **R-1 Prompt cache kırılması:** index delta kanalı yanlış uygulanırsa (ör. notu sistem
  prompt'una yazmak) §7 değişmezi ve maliyet hedefleri bozulur. *Azaltım:* byte-stability testi
  CI'da bloklayıcı (kabul kriteri 3).
- **R-2 Self-improvement spam:** sinyal eşiği düşükse her turda taslak üretilir, kullanıcı onay
  yorgunluğuna düşer. *Azaltım:* eşik varsayılanları Hermes paritesi (10), tekrar-taslak
  sessizleştirme, kuyruk modunda toplu onay.
- **R-3 Güvenlik: LLM ürettiği skill kodu:** `scripts/` içine sızan zararlı kod. *Azaltım:* staging
  zorunlu, tarama katmanları, izin seti executor'da sert uygulanır, community+imzasız içeriğe
  kapalı varsayılan; credential kuralları (çocuk süreç `.env` göremez) parite olarak taşınır.
- **R-4 Parite sürüklenmesi:** Extended mod, zamanla standarttan sapan alanlar biriktirebilir.
  *Azaltım:* `hermes skills export --strict` + CI'da örnek skill'lerin strict doğrulaması.
- **R-5 Validasyon maliyeti:** her patch'te sandbox test koşusu pahalı olabilir (golden_prompt LLM
  çağrıları). *Azaltım:* statik katmanlar önce, LLM testleri örnekleme + bütçe tavanı, auto-politikada
  LLM testi zorunluluğu yalnız `requires_approval` skill'lerde.
- **R-6 Tek-dosya-kuralı ihlalleri:** uzun SKILL.md'ler disclosure avantajını yok eder. *Azaltım:*
  lint uyarısı + curator konsolidasyon hedefi (base-hermes 24k karakter eşiği korunur).
