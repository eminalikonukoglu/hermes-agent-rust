//! CURATOR: skill ömür döngüsü bakımı (docs/08-skills-learning.md §7.1 yazma
//! yetki matrisi, §8 curator paritesi: `active→stale→archived` geçişleri,
//! konsolidasyon, deprecated işaretleme).
//!
//! **Değişmezler (base-hermes curator paritesi):**
//!
//! - Silme yoktur; arşiv maksimum yıkıcı işlemdir. Arşivden restore mümkündür.
//! - `pinned` her otomatik geçişten ve konsolidasyondan muaftır.
//! - `locked` her curator yazma yolunu reddeder.
//! - Cron işi tarafından referans verilen skill'ler **asla arşivlenmez**.
//! - Yetki matrisi (§7.1): `bundled`/`hub` kökenli skill'lere curator
//!   **dokunamaz**; `user_created` yalnızca açık opt-in ile; `agent_created`
//!   curator'ın asıl alanıdır.
//! - Otomatik değişim sınırlı ve denetlenebilirdir (PLAN §8): her geçiş bir
//!   [`CuratorEvent`] üretir ve [`CuratorSink`] üzerinden uygulanır; çıktı
//!   önce **dry-run** olarak üretilebilir (`Curator::plan`, `run(dry_run=true)`).
//!
//! Konsolidasyonun *içerik üretimi* (şemsiye birleştirme metni) LLM işidir
//! ve bu crate'te değildir; planner **tek taraflı teklif üretir** (`kanonik`
//! aday + kaynaklar), uygulanacak birleşik SKILL.md çağıran tarafından
//! [`CuratorAction::Consolidate`] ile verilir. İçerik verilmeden plan
//! yalnızca plan olarak kalır — sessiz yazma yoktur.

use std::collections::BTreeSet;

use hermes_skills::SkillName;

use crate::error::LearnError;

/// Skill kökeni (docs/08 §3.3 `Provenance.origin` paritesi).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SkillOrigin {
    /// Binary içine gömülü; korumalı liste hariç curator dokunamaz.
    Bundled,
    /// Hub'dan kuruldu; güncelleme yalnız hub akışından.
    Hub,
    /// Kullanıcı yazdı; curator yalnız opt-in ile.
    UserCreated,
    /// Agent öğrenme döngüsü üretti; curator'ın asıl alanı.
    AgentCreated,
}

impl SkillOrigin {
    /// §7.1 matrisi: curator konsolidasyonu/yazması bu kökene yapılabilir mi?
    #[must_use]
    pub fn curator_writable(self, allow_user_consolidation: bool) -> bool {
        match self {
            Self::Bundled | Self::Hub => false,
            Self::UserCreated => allow_user_consolidation,
            Self::AgentCreated => true,
        }
    }

    /// YAML/JSON anahtarına uygun kısa ad (denetim izinde okunur).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bundled => "bundled",
            Self::Hub => "hub",
            Self::UserCreated => "user_created",
            Self::AgentCreated => "agent_created",
        }
    }
}

/// Skill'in curator gözüyle yaşam döngüsü durumu (docs/08 §8: active→stale→archived).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LifecycleState {
    /// Aktif olarak kullanılıyor/index'te.
    Active,
    /// Etkinlik düşük: kullanım yok, arşiv adayı.
    Stale,
    /// Arşivde; restore edilebilir (silme yok).
    Archived,
}

impl LifecycleState {
    /// Denetim izinde okunur kısa ad.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Stale => "stale",
            Self::Archived => "archived",
        }
    }
}

/// Curator'ın baktığı skill anlık görüntüsü (registry/usage'dan türetilir).
///
/// Caller (entegratör) bu yapıyı `hermes-skills::SkillRegistry` + usage
/// kayıtlarından kurar; crate bu snapshot'lar üzerinde deterministik karar
/// verir — dosya sistemi/SQLite'a doğrudan bağımlılık yoktur.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillSnapshot {
    /// Skill adı.
    pub name: SkillName,
    /// Köken (yetki matrisinin girdisi).
    pub origin: SkillOrigin,
    /// Otomatik geçişlerden muaf.
    pub pinned: bool,
    /// Her curator yazmasını reddeder.
    pub locked: bool,
    /// Cron işi referansı: arşiv asla, konsolidasyon planı uyarıyla geçer.
    pub cron_referenced: bool,
    /// Yaşam döngüsü durumu.
    pub state: LifecycleState,
    /// Deprecated işaretli mi?
    pub deprecated: bool,
    /// Etiketler (konsolidasyon benzerliği girdisi).
    pub tags: Vec<String>,
    /// Kategori (konsolidasyon benzerliği girdisi; boş = kategorisiz).
    pub category: Option<String>,
    /// Son kullanımdan bu yana geçen gün (kullanım hiç yoksa kayıt yaşından büyük).
    pub idle_days: u32,
}

impl SkillSnapshot {
    /// Yetki + kilit guard'larını geçiyor mu (herhangi curator yazması için)?
    #[must_use]
    pub fn curator_writable(&self, allow_user_consolidation: bool) -> bool {
        !self.locked && self.origin.curator_writable(allow_user_consolidation)
    }
}

/// Curator eşiği/kuralları (kural tablosu testlerle sabitlenir).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CuratorConfig {
    /// Bu kadar gün kullanılmayan aktif skill stale olur.
    pub stale_after_days: u32,
    /// Stale skill bu kadar gün kullanılmazsa arşivlenir.
    pub archive_after_days: u32,
    /// Konsolidasyon önerisi için gereken asgari ortak etiket sayısı
    /// (aynı kategoriye ek şart).
    pub merge_min_shared_tags: usize,
    /// `user_created` skill'lere konsolidasyon/patch izni (§7.1 opt-in).
    pub allow_user_consolidation: bool,
}

impl Default for CuratorConfig {
    /// Parite varsayılanları: 30 gün stale, 90 gün arşiv, ≥2 ortak etiket;
    /// `user_created` opt-in kapalı (varsayılan politika güvenli tutulur).
    fn default() -> Self {
        Self {
            stale_after_days: 30,
            archive_after_days: 90,
            merge_min_shared_tags: 2,
            allow_user_consolidation: false,
        }
    }
}

/// Curator karar türü.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CuratorDecision {
    /// Dokunma.
    Keep,
    /// Active → Stale (etkinlik düşüşü).
    MarkStale,
    /// Stale/Active → Archived (silme yok; restore edilebilir).
    MarkArchived,
    /// Deprecated işaretle (halefi kaydeder).
    MarkDeprecated,
    /// Konsolidasyon: kaynak, hedefe birleştirilir.
    Consolidate,
}

/// Tek skill için planlanmış curator aksiyonu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CuratorAction {
    /// Aktif → stale işaretle.
    MarkStale {
        /// Geçiş yapılan skill.
        skill: SkillName,
    },
    /// Arşive al (silme yok; restore mümkün).
    MarkArchived {
        /// Arşivlenen skill.
        skill: SkillName,
    },
    /// Deprecated işaretle; halefi rapor eder.
    MarkDeprecated {
        /// İşaretlenen skill.
        skill: SkillName,
        /// Yerini alan skill (varsa).
        successor: Option<SkillName>,
    },
    /// Konsolidasyon uygulaması: `source` deprecated, `target` birleşik
    /// içerikle yeni sürüme terfi eder (birleşik SKILL.md çağıran üretir —
    /// LLM geçişi entegratörde; crate yalnız denetimli uygulama yapar).
    Consolidate {
        /// Birleştirilen (deprecated olacak) kaynak.
        source: SkillName,
        /// Birleşik içeriğin yazıldığı hedef (kanonik).
        target: SkillName,
        /// Hedefin yeni SKILL.md içeriği.
        merged_skill_md: String,
        /// Hedefin yeni sürümü (semver; hedefin mevcut sürümünden büyük beklenir).
        merged_version: semver::Version,
    },
}

/// Curator denetim izi girdisi (docs/08 §7.4: her mutasyon kayda geçer).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CuratorEvent {
    /// Aksiyon uygulanan skill.
    pub skill: String,
    /// Uygulanan aksiyon türü.
    pub action: CuratorDecision,
    /// İnsan-okur gerekçe (kural adı + eşik değeri).
    pub reason: String,
    /// Aksiyon guard reddiyle **öneri** olarak mı kaldı (`dry_run`)?
    pub dry_run: bool,
}

/// Curator'ın kullandığı kalıcı durum arayüzü: stale/archived/deprecated
/// işaretleri. [`MemoryCuratorState`] varsayılan (bellek-içi) gerçeklemedir;
/// entegratör SQLite/JSON deposu bağlar (docs/08 §4.1 index.sqlite).
pub trait CuratorStateStore {
    /// Skill'in durumunu yazar.
    fn set_state(&mut self, skill: &SkillName, state: LifecycleState) -> Result<(), LearnError>;
    /// Deprecated işareti yazar/halefi kaydeder.
    fn set_deprecated(
        &mut self,
        skill: &SkillName,
        successor: Option<&SkillName>,
    ) -> Result<(), LearnError>;
}

/// Bellek-içi curator durumu (testler ve skelet kullanım için varsayılan).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryCuratorState {
    /// Durum haritası.
    pub states: std::collections::BTreeMap<String, LifecycleState>,
    /// Deprecated işaretliler + halefler.
    pub deprecated: std::collections::BTreeMap<String, Option<String>>,
}

impl CuratorStateStore for MemoryCuratorState {
    fn set_state(&mut self, skill: &SkillName, state: LifecycleState) -> Result<(), LearnError> {
        self.states.insert(skill.to_string(), state);
        Ok(())
    }

    fn set_deprecated(
        &mut self,
        skill: &SkillName,
        successor: Option<&SkillName>,
    ) -> Result<(), LearnError> {
        self.deprecated
            .insert(skill.to_string(), successor.map(|name| name.to_string()));
        Ok(())
    }
}

/// Curator aksiyonlarını uygulayan arayüz.
///
/// Varsayılan gerçekleme [`RegistryCuratorSink`]: durum değişikliklerini
/// [`CuratorStateStore`]'a, konsolidasyonu `hermes-skills::ContentStore`
/// sürüm depositine yazar (blob + kayıt + pointer, **fail-closed**).
pub trait CuratorSink {
    /// Tek aksiyonu uygular.
    ///
    /// # Errors
    /// Uygulama hatası [`LearnError`] döner; kısmi uygulama sözleşme dışıdır
    /// (konsolidasyonda blob yazımı kayıttan önce yapılır).
    fn apply(&mut self, action: &CuratorAction) -> Result<CuratorEvent, LearnError>;
}

/// [`CuratorSink`] varsayılan gerçeklemesi: durum deposu + sürüm deposu.
///
/// Bilinçli olarak `Debug`/`Clone` türetmez: içindeki dinamik durum deposu
/// referansı (`&mut dyn CuratorStateStore`) bu özellikleri taşımaz.
pub struct RegistryCuratorSink<'a> {
    state: &'a mut dyn CuratorStateStore,
    store: &'a mut hermes_skills::ContentStore,
}

impl<'a> RegistryCuratorSink<'a> {
    /// Durum deposu + sürüm deposu üzerinde kurucu.
    #[must_use]
    pub fn new(
        state: &'a mut dyn CuratorStateStore,
        store: &'a mut hermes_skills::ContentStore,
    ) -> Self {
        Self { state, store }
    }
}

impl CuratorSink for RegistryCuratorSink<'_> {
    fn apply(&mut self, action: &CuratorAction) -> Result<CuratorEvent, LearnError> {
        match action {
            CuratorAction::MarkStale { skill } => {
                self.state.set_state(skill, LifecycleState::Stale)?;
                Ok(event(
                    skill.as_str(),
                    CuratorDecision::MarkStale,
                    "etkinlik eşiği aşıldı",
                ))
            }
            CuratorAction::MarkArchived { skill } => {
                self.state.set_state(skill, LifecycleState::Archived)?;
                Ok(event(
                    skill.as_str(),
                    CuratorDecision::MarkArchived,
                    "arşiv (silme yok; restore mümkün)",
                ))
            }
            CuratorAction::MarkDeprecated { skill, successor } => {
                self.state.set_deprecated(skill, successor.as_ref())?;
                let reason = match successor {
                    Some(successor) => format!("deprecated; halef: {successor}"),
                    None => "deprecated; halef yok".to_owned(),
                };
                Ok(event(
                    skill.as_str(),
                    CuratorDecision::MarkDeprecated,
                    &reason,
                ))
            }
            CuratorAction::Consolidate {
                source,
                target,
                merged_skill_md,
                merged_version,
            } => {
                // Sıra: blob → kayıt → pointer. Kayıt, blob varlığını doğrular
                // (fail-closed); pointer son çevrilir — kısmi uygulama bırakmaz.
                let hash = self.store.put(merged_skill_md.as_bytes())?;
                self.store
                    .record_version(target.as_str(), merged_version.clone(), &hash)?;
                self.store.rollback(target.as_str(), merged_version)?;
                self.state.set_deprecated(source, Some(target))?;
                Ok(event(
                    source.as_str(),
                    CuratorDecision::Consolidate,
                    &format!("{target}@{merged_version} birleşik sürümüne terfi etti"),
                ))
            }
        }
    }
}

/// Olay üretim yardımcısı.
fn event(skill: &str, action: CuratorDecision, reason: &str) -> CuratorEvent {
    CuratorEvent {
        skill: skill.to_owned(),
        action,
        reason: reason.to_owned(),
        dry_run: false,
    }
}

/// Tek skill için planlanmış aksiyon (dry-run çıktısı da bu tip taşır).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedAction {
    /// Aksiyon.
    pub action: CuratorAction,
    /// Gerekçe.
    pub reason: String,
}

/// Curator çalışma raporu.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CuratorRunReport {
    /// Uygulanan (veya dry-run'da önerilen) aksiyonlar.
    pub applied: Vec<CuratorEvent>,
    /// Guard nedeniyle **atlanan** aksiyonlar (pinned/locked/cron…).
    pub skipped: Vec<CuratorEvent>,
}

impl CuratorRunReport {
    /// Toplam işlem sayısı.
    #[must_use]
    pub fn len(&self) -> usize {
        self.applied.len() + self.skipped.len()
    }

    /// Boş mu?
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.applied.is_empty() && self.skipped.is_empty()
    }
}

/// Konsolidasyon tespiti: aynı kategori + ≥ eşik ortak etiket.
///
/// Deterministik aday listesi: ad sırasına göre deterministiktir; her çift
/// en fazla bir kez önerilir (`(a, b)` ile `a < b`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsolidationPair {
    /// Kanonik (kalan) skill.
    pub target: SkillName,
    /// Birleştirilmesi önerilen kaynak.
    pub source: SkillName,
    /// Ortak etiket sayısı.
    pub shared_tags: usize,
    /// Ortak etiketler (rapor için; sıralı).
    pub shared_tag_list: Vec<String>,
}

/// Curator motoru: yaşam döngüsü walker'ı + konsolidasyon planner'ı.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Curator {
    /// Eşikler ve opt-in anahtarları.
    pub config: CuratorConfig,
}

impl Default for Curator {
    /// [`CuratorConfig::default`] eşikleri.
    fn default() -> Self {
        Self {
            config: CuratorConfig::default(),
        }
    }
}

impl Curator {
    /// Eşiklerle kurar.
    #[must_use]
    pub fn new(config: CuratorConfig) -> Self {
        Self { config }
    }

    /// Tek skill için beklenen geçişi karar verir (kural tablosu, testlerle
    /// sabit: `test_curator_gecis_matrisi`).
    ///
    /// Sıra: guard'lar → arşiv → stale → keep. Pinned skill **hiçbir** otomatik
    /// geçişe girmez; cron-referenced arşivleşmez ama stale olabilir (§7.1).
    #[must_use]
    pub fn decide(&self, skill: &SkillSnapshot) -> CuratorDecision {
        // Guard'lar: pinned muaf; locked/kökene göre yazma kapalıysa dokunma.
        if skill.pinned || !skill.curator_writable(self.config.allow_user_consolidation) {
            return CuratorDecision::Keep;
        }
        if skill.state == LifecycleState::Archived {
            // Arşivde kalan skill yeni geçiş almaz (restore ayrı aksiyondur).
            return CuratorDecision::Keep;
        }
        if skill.deprecated {
            // Deprecated zaten son durum; tekrar işaretleme üretmez.
            return CuratorDecision::Keep;
        }
        // Cron referansı arşivlenemez (base-hermes cron-referenced guard).
        if skill.idle_days >= self.config.archive_after_days && !skill.cron_referenced {
            return CuratorDecision::MarkArchived;
        }
        if skill.idle_days >= self.config.stale_after_days {
            return CuratorDecision::MarkStale;
        }
        CuratorDecision::Keep
    }

    /// Konsolidasyon aday çiftlerini üretir (deterministik sıra).
    ///
    /// Kural: aynı kategori + ≥ [`CuratorConfig::merge_min_shared_tags`] ortak
    /// etiket; guard'lı (pinned/locked/bundled/hub) skill'ler hedef veya
    /// kaynak olamaz; deprecated ve arşivliler aday listesine girmez.
    #[must_use]
    pub fn consolidation_candidates(&self, skills: &[SkillSnapshot]) -> Vec<ConsolidationPair> {
        let mut eligible: Vec<&SkillSnapshot> = skills
            .iter()
            .filter(|skill| {
                self.eligible_for_merge(skill)
                    && !skill.deprecated
                    && skill.state != LifecycleState::Archived
            })
            .collect();
        // Çift üretim, çağıranın liste sırasından bağımsız: ad sırası.
        eligible.sort_by(|a, b| a.name.cmp(&b.name));
        let mut pairs = Vec::new();
        for window in eligible.windows(2) {
            let (a, b) = (window[0], window[1]);
            if a.category.is_none() || a.category != b.category {
                continue;
            }
            let shared = shared_tags(&a.tags, &b.tags);
            if shared.len() >= self.config.merge_min_shared_tags {
                let (target, source) = if a.name <= b.name { (a, b) } else { (b, a) };
                pairs.push(ConsolidationPair {
                    target: target.name.clone(),
                    source: source.name.clone(),
                    shared_tags: shared.len(),
                    shared_tag_list: shared,
                });
            }
        }
        pairs
    }

    /// Tek skill merge-eligibility guard'ı.
    fn eligible_for_merge(&self, skill: &SkillSnapshot) -> bool {
        !skill.pinned
            && !skill.locked
            && skill.curator_writable(self.config.allow_user_consolidation)
    }

    /// Snapshot kümesi üzerinden plan üretir: yaşam döngüsü geçişleri +
    /// konsolidasyon teklifleri. **Yazma yapmaz** — aksiyonlar guard'lı
    /// sıralı listede döner; uygulama `run`'ın işidir.
    ///
    /// Kronolojik sıra: önce stale/arşiv geçişleri (ad sırası), sonra
    /// konsolidasyon önerileri (ad sırası). Konsolidasyon planı *öneri*
    /// düzeyinde kalır: [`CuratorAction::Consolidate`] birleşik içerik
    /// gerektirir ve planner içerik üretmez — `run`'a verilmez, raporlanır.
    #[must_use]
    pub fn plan(&self, skills: &[SkillSnapshot]) -> Vec<PlannedAction> {
        let mut plans = Vec::new();
        for skill in skills {
            let decision = self.decide(skill);
            let action = match decision {
                CuratorDecision::MarkStale => Some(CuratorAction::MarkStale {
                    skill: skill.name.clone(),
                }),
                CuratorDecision::MarkArchived => Some(CuratorAction::MarkArchived {
                    skill: skill.name.clone(),
                }),
                CuratorDecision::Keep
                | CuratorDecision::MarkDeprecated
                | CuratorDecision::Consolidate => None,
            };
            if let Some(action) = action {
                plans.push(PlannedAction {
                    action,
                    reason: format!(
                        "state={} idle_days={} >= eşik",
                        skill.state.as_str(),
                        skill.idle_days
                    ),
                });
            }
        }
        for pair in self.consolidation_candidates(skills) {
            plans.push(PlannedAction {
                action: CuratorAction::Consolidate {
                    source: pair.source.clone(),
                    target: pair.target.clone(),
                    merged_skill_md: String::new(),
                    merged_version: semver::Version::new(0, 0, 0),
                },
                reason: format!(
                    "konsolidasyon önerisi: {} ortak etiket {:?}",
                    pair.shared_tags, pair.shared_tag_list
                ),
            });
        }
        plans
    }

    /// Planı uygular: guard'ları yeniden değerlendirir, geçerli aksiyonları
    /// sink'e yazar, engellenenleri raporlar.
    ///
    /// Dry-run modunda hiçbir şey uygulanmaz; aksiyonlar `skipped` yerine
    /// `applied` içinde `dry_run=true` olarak raporlanır (§7.4: dry-run → canlı).
    ///
    /// # Errors
    /// Sink uygulama hataları ([`LearnError`]) aksiyonun reddi olarak
    /// `skipped`'a yazılır; stok hatası vitrine çıkar (sessiz kayıp yok).
    pub fn run(
        &self,
        skills: &[SkillSnapshot],
        sink: &mut dyn CuratorSink,
        dry_run: bool,
    ) -> Result<CuratorRunReport, LearnError> {
        let mut report = CuratorRunReport::default();
        for planned in self.plan(skills) {
            // İçerik verilmemiş konsolidasyon önerisi: plan raporunda kalır,
            // uygulanmaz (sessiz yazma yok).
            if let CuratorAction::Consolidate {
                source,
                merged_skill_md,
                ..
            } = &planned.action
                && merged_skill_md.is_empty()
            {
                report.skipped.push(CuratorEvent {
                    skill: source.to_string(),
                    action: CuratorDecision::Consolidate,
                    reason: format!("öneri: {} (birleşik içerik gerekli)", planned.reason),
                    dry_run,
                });
                continue;
            }
            let skill_label = match &planned.action {
                CuratorAction::MarkStale { skill }
                | CuratorAction::MarkArchived { skill }
                | CuratorAction::MarkDeprecated { skill, .. }
                | CuratorAction::Consolidate { source: skill, .. } => skill.to_string(),
            };
            if dry_run {
                report.applied.push(CuratorEvent {
                    skill: skill_label,
                    action: decision_of(&planned.action),
                    reason: planned.reason,
                    dry_run: true,
                });
                continue;
            }
            match sink.apply(&planned.action) {
                Ok(mut event) => {
                    event.reason = planned.reason;
                    report.applied.push(event);
                }
                Err(err) => {
                    report.skipped.push(CuratorEvent {
                        skill: skill_label,
                        action: decision_of(&planned.action),
                        reason: format!("uygulama hatası: {err}"),
                        dry_run: false,
                    });
                }
            }
        }
        Ok(report)
    }
}

/// Aksiyonun karar türü karşılığı.
fn decision_of(action: &CuratorAction) -> CuratorDecision {
    match action {
        CuratorAction::MarkStale { .. } => CuratorDecision::MarkStale,
        CuratorAction::MarkArchived { .. } => CuratorDecision::MarkArchived,
        CuratorAction::MarkDeprecated { .. } => CuratorDecision::MarkDeprecated,
        CuratorAction::Consolidate { .. } => CuratorDecision::Consolidate,
    }
}

/// İki etiket listesinin kesişimi (sıralı, tekrarsız).
fn shared_tags(a: &[String], b: &[String]) -> Vec<String> {
    let set: BTreeSet<&String> = a.iter().collect();
    let mut shared: Vec<String> = b.iter().filter(|tag| set.contains(tag)).cloned().collect();
    shared.sort();
    shared.dedup();
    shared
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use hermes_skills::ContentStore;
    use tempfile::TempDir;

    /// Standart skill snapshot üretici (defaults: agent_created, aktif, korumasız).
    fn snapshot(name: &str, idle_days: u32) -> SkillSnapshot {
        SkillSnapshot {
            name: SkillName::new(name).unwrap(),
            origin: SkillOrigin::AgentCreated,
            pinned: false,
            locked: false,
            cron_referenced: false,
            state: LifecycleState::Active,
            deprecated: false,
            tags: Vec::new(),
            category: None,
            idle_days,
        }
    }

    fn with_tags(mut skill: SkillSnapshot, category: &str, tags: &[&str]) -> SkillSnapshot {
        skill.category = Some(category.to_owned());
        skill.tags = tags.iter().map(|tag| (*tag).to_owned()).collect();
        skill
    }

    #[test]
    fn test_curator_gecis_matrisi() {
        let curator = Curator::default();
        // Genç aktif skill → keep.
        assert_eq!(
            curator.decide(&snapshot("taze-skill", 5)),
            CuratorDecision::Keep
        );
        // 30 gün üzeri boşta → stale.
        assert_eq!(
            curator.decide(&snapshot("bayat-skill", 30)),
            CuratorDecision::MarkStale
        );
        // 90 gün üzeri → arşiv.
        assert_eq!(
            curator.decide(&snapshot("eski-skill", 90)),
            CuratorDecision::MarkArchived
        );
        // Cron referansı arşivi engeller; stale olabilir.
        let mut cron_skill = snapshot("cron-referans", 120);
        cron_skill.cron_referenced = true;
        assert_eq!(curator.decide(&cron_skill), CuratorDecision::MarkStale);
        // Pinned muaf.
        let mut pinned = snapshot("pinned-skill", 300);
        pinned.pinned = true;
        assert_eq!(curator.decide(&pinned), CuratorDecision::Keep);
        // Locked reddedilir.
        let mut locked = snapshot("locked-skill", 300);
        locked.locked = true;
        assert_eq!(curator.decide(&locked), CuratorDecision::Keep);
        // Bundled/hub kökeni dokunulmaz.
        let mut bundled = snapshot("bundled-skill", 300);
        bundled.origin = SkillOrigin::Bundled;
        assert_eq!(curator.decide(&bundled), CuratorDecision::Keep);
        let mut hub = snapshot("hub-skill", 300);
        hub.origin = SkillOrigin::Hub;
        assert_eq!(curator.decide(&hub), CuratorDecision::Keep);
        // user_created opt-in'siz dokunulmaz; opt-in ile geçer.
        let mut user_skill = snapshot("user-skill", 120);
        user_skill.origin = SkillOrigin::UserCreated;
        assert_eq!(curator.decide(&user_skill), CuratorDecision::Keep);
        let optin = Curator::new(CuratorConfig {
            allow_user_consolidation: true,
            ..CuratorConfig::default()
        });
        assert_eq!(optin.decide(&user_skill), CuratorDecision::MarkArchived);
        // Arşivde kalan yeni geçiş almaz.
        let mut archived = snapshot("arsivdeki-skill", 300);
        archived.state = LifecycleState::Archived;
        assert_eq!(curator.decide(&archived), CuratorDecision::Keep);
        // Deprecated tekrar işaretlenmez.
        let mut deprecated = snapshot("bayat-ama-deprecated", 120);
        deprecated.deprecated = true;
        assert_eq!(curator.decide(&deprecated), CuratorDecision::Keep);
        // Young-never-used: hiç kullanılmamış ama kayıt genç → keep.
        assert_eq!(
            curator.decide(&snapshot("yeni-kayit", 1)),
            CuratorDecision::Keep
        );
    }

    #[test]
    fn esik_config_i_ozellestirilir() {
        let curator = Curator::new(CuratorConfig {
            stale_after_days: 7,
            archive_after_days: 14,
            ..CuratorConfig::default()
        });
        assert_eq!(
            curator.decide(&snapshot("hizli-bayat", 7)),
            CuratorDecision::MarkStale
        );
        assert_eq!(
            curator.decide(&snapshot("hizli-eski", 14)),
            CuratorDecision::MarkArchived
        );
    }

    #[test]
    fn konsolidasyon_ayni_kategori_ve_etiket_kesisimi_ister() {
        let curator = Curator::default();
        let skills = vec![
            with_tags(
                snapshot("pdf-split", 0),
                "productivity",
                &["pdf", "invoice"],
            ),
            with_tags(
                snapshot("pdf-merge", 0),
                "productivity",
                &["pdf", "invoice", "ocr"],
            ),
            with_tags(snapshot("mail-sort", 0), "comms", &["pdf", "invoice"]),
        ];
        let pairs = curator.consolidation_candidates(&skills);
        // pdf-split < pdf-merge (ad sırası kanonik); mail-sort kategori uyumsuz.
        assert_eq!(pairs.len(), 1, "{pairs:?}");
        assert_eq!(pairs[0].target.as_str(), "pdf-merge");
        assert_eq!(pairs[0].source.as_str(), "pdf-split");
        assert_eq!(pairs[0].shared_tags, 2);
        assert_eq!(
            pairs[0].shared_tag_list,
            vec!["invoice".to_owned(), "pdf".to_owned()]
        );

        // Etiket eşiği yükselirse öneri kaybolur.
        let strict = Curator::new(CuratorConfig {
            merge_min_shared_tags: 3,
            ..CuratorConfig::default()
        });
        assert!(strict.consolidation_candidates(&skills).is_empty());
    }

    #[test]
    fn konsolidasyon_guardli_skillleri_aday_yapmaz() {
        let curator = Curator::default();
        let mut pinned = with_tags(
            snapshot("pdf-alpha", 0),
            "productivity",
            &["pdf", "invoice"],
        );
        pinned.pinned = true;
        let mut bundled = with_tags(snapshot("pdf-beta", 0), "productivity", &["pdf", "invoice"]);
        bundled.origin = SkillOrigin::Bundled;
        assert!(
            curator
                .consolidation_candidates(&[pinned.clone(), bundled.clone()])
                .is_empty()
        );

        // Cron referanslı kaynak aday olabilir ama arşivliler olamaz.
        let mut archived = with_tags(
            snapshot("pdf-gamma", 0),
            "productivity",
            &["pdf", "invoice"],
        );
        archived.state = LifecycleState::Archived;
        let candidate = with_tags(
            snapshot("pdf-delta", 0),
            "productivity",
            &["pdf", "invoice"],
        );
        assert!(
            curator
                .consolidation_candidates(&[archived, candidate.clone()])
                .is_empty(),
            "arşivli aday olmamalı"
        );
        // Deprecated da aday olmamalı.
        let mut deprecated = with_tags(
            snapshot("pdf-epsilon", 0),
            "productivity",
            &["pdf", "invoice"],
        );
        deprecated.deprecated = true;
        assert!(
            curator
                .consolidation_candidates(&[deprecated, candidate])
                .is_empty()
        );
    }

    #[test]
    fn dry_run_yazmaz_canli_rapor_yazar() {
        let curator = Curator::default();
        let mut stale = snapshot("bayat-skill", 40);
        stale.tags = vec!["usage".to_owned()];
        stale.category = Some("misc".to_owned());
        let mut state = MemoryCuratorState::default();
        let dir = TempDir::new().unwrap();
        let mut store = ContentStore::open(dir.path()).unwrap();
        let skills = vec![stale];

        // Dry-run: event'ler dry_run=true, durum deposu boş kalır.
        {
            let mut sink = RegistryCuratorSink::new(&mut state, &mut store);
            let report = curator.run(&skills, &mut sink, true).unwrap();
            assert!(report.applied.iter().all(|event| event.dry_run));
            assert!(report.skipped.is_empty());
            assert!(state.states.is_empty(), "dry-run durum yazmamalı");
        }
        // Canlı: uygulama yapılır.
        {
            let mut sink = RegistryCuratorSink::new(&mut state, &mut store);
            let report = curator.run(&skills, &mut sink, false).unwrap();
            assert_eq!(report.applied.len(), 1);
            assert!(!report.applied[0].dry_run);
            assert_eq!(report.applied[0].action, CuratorDecision::MarkStale);
        }
        assert_eq!(
            state.states.get("bayat-skill"),
            Some(&LifecycleState::Stale)
        );
    }

    #[test]
    fn konsolidasyon_uygulamasi_sorum_deposu_yazar_ve_kaynagi_deprecated_yapar() {
        let dir = TempDir::new().unwrap();
        let mut store = ContentStore::open(dir.path()).unwrap();
        // Hedef skill v0.1.0 kurulu.
        let base = "# pdf-merge Skill\n\nmevcut gövde\n";
        let hash = store.put(base.as_bytes()).unwrap();
        store
            .record_version("pdf-merge", semver::Version::new(0, 1, 0), &hash)
            .unwrap();
        store
            .rollback("pdf-merge", &semver::Version::new(0, 1, 0))
            .unwrap();

        let mut state = MemoryCuratorState::default();
        let action = CuratorAction::Consolidate {
            source: SkillName::new("pdf-split").unwrap(),
            target: SkillName::new("pdf-merge").unwrap(),
            merged_skill_md: "# pdf-merge Skill\n\nbirleşik gövde\n".to_owned(),
            merged_version: semver::Version::new(0, 2, 0),
        };
        {
            let mut sink = RegistryCuratorSink::new(&mut state, &mut store);
            let event = sink.apply(&action).unwrap();
            assert_eq!(event.action, CuratorDecision::Consolidate);
            assert!(event.reason.contains("0.2.0"), "{event:?}");
        }
        let pointer = store.current("pdf-merge").unwrap().unwrap();
        assert_eq!(pointer.version.to_string(), "0.2.0");
        assert_eq!(store.versions("pdf-merge").unwrap().len(), 2);
        assert_eq!(
            state
                .deprecated
                .get("pdf-split")
                .map(|inner| inner.as_deref()),
            Some(Some("pdf-merge"))
        );
        // Yeni sürüm gerçekten yazıldı (boş içerikle değil).
        let body = String::from_utf8(store.get(&pointer.hash).unwrap()).unwrap();
        assert!(body.contains("birleşik gövde"));
    }

    #[test]
    fn icerik_verilmeyen_konsolidasyon_onerisi_uygulanmaz() {
        let curator = Curator::default();
        let skills = vec![
            with_tags(
                snapshot("pdf-split", 0),
                "productivity",
                &["pdf", "invoice"],
            ),
            with_tags(
                snapshot("pdf-merge", 0),
                "productivity",
                &["pdf", "invoice"],
            ),
        ];
        let dir = TempDir::new().unwrap();
        let mut store = ContentStore::open(dir.path()).unwrap();
        let mut state = MemoryCuratorState::default();
        {
            let mut sink = RegistryCuratorSink::new(&mut state, &mut store);
            let report = curator.run(&skills, &mut sink, false).unwrap();
            // Öneri skipped'a düşer; store/state boş kalır.
            assert_eq!(report.skipped.len(), 1);
            assert_eq!(report.skipped[0].action, CuratorDecision::Consolidate);
            assert!(report.applied.is_empty());
        }
        assert!(state.deprecated.is_empty());
        drop(store);
        drop(dir);
    }

    #[test]
    fn cift_yonlu_etiket_kesisimi_simetriktir() {
        assert_eq!(
            shared_tags(
                &["a".to_owned(), "b".to_owned()],
                &["b".to_owned(), "c".to_owned()]
            ),
            vec!["b".to_owned()]
        );
        assert!(shared_tags(&[], &["a".to_owned()]).is_empty());
    }
}
