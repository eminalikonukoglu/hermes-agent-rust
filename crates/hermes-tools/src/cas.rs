//! Paylaşılan kaynak yazmaları için kira + CAS katmanı (Phase 4/J).
//!
//! ADR 0007 §4 ile docs/09 §8'in tools katmanındaki buluşma noktası: bir tool
//! çağrısı paylaşılan bir kaynağa (dosya/kayıt) yazacaksa
//!
//! 1. yazma öncesi [`hermes_scheduler::claim::ClaimRegistry`]'den **exclusive
//!    kira** alınır (aynı anahtarda eşzamanlı yazıcıyı daha kapıda engeller),
//! 2. dispatch boyunca kira [`LeaseKeeper`] ile **çağrı deadline'ına göre
//!    otomatik yenilenir** — her uzatma `min(deadline'a kalan süre, TTL +
//!    heartbeat)`'i hedefler, üst sınır parent bütçesidir (deadline); bütçe
//!    tükenince kira da bütçeyle aynı anda biter,
//! 3. yazım [`hermes_multiagent::conflict::VersionLedger`] üzerinden
//!    **doğrula → yaz → sürümü artır** sırasıyla CAS'lanır; beklenen sürüm
//!    kaymışsa [`ConflictDetected`] döner ve hiçbir sürüm artışı yapılmaz,
//! 4. [`ConflictDetected`] modele **anlamlı tool hatası** olarak döner
//!    ([`conflict_tool_message`]): "yeniden okuyup tekrarla" talimatıyla.
//!
//! Sürüm/kira sayacı hizası kararı: bu kapı [`VersionLedger`] sürümünü
//! yalnız başarılı yazımla artırır (sürüm = yazım sayacı, 0'dan başlar).
//! `WriteGuard::from_claim` + `force_version` hizalaması (conflict.rs'in
//! "entegratör sözleşmesi" notu) kira-seq'ini sürüm tabanı kabul eden
//! akışlar içindir; dosya akışında iki sayacın birleştirilmesi, yeniden
//! kazanım (reclaim) sonrası sürümü **geriye sarmakla** kayıp güncellemeyi
//! maskeler. Kira çalınması bu katmanda commit anındaki canlı-kira
//! denetimiyle ([`SharedLease::is_live`]) yakalanır; CAS ikinci emniyet
//! ağıdır (kira dışı yazımlara karşı).
//!
//! Çakışma penceresi (bilinçli, belgelenmiş): doğrulama ile sürüm artışı
//! arasında tool'un gerçek yazımı yaşanır. Kira, meşru yazıcıları zaten
//! dışlar; kira dışı bir yazım bu pencereye denk gelirse commit CAS'ı
//! bunu **yazımdan sonra** yakalar — dosya içeriği yazılmış olabilir ama
//! çağıran çatışma alır, yeniden okuyup tekrar eder (docs/09 §8.3'ün
//! "model token'ı yakmadan retry" akışı).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use hermes_core::ToolOutput;
use hermes_multiagent::conflict::{ConflictDetected, VersionLedger, WriteGuard};
use hermes_scheduler::claim::{
    Claim, ClaimBatchConflict, ClaimConflict, ClaimError, ClaimRegistry, ResourceKey,
};
use tokio_util::sync::CancellationToken;

use crate::executor::{ApprovalSink, ExecOutcome};
use crate::policy::{ApprovalPolicy, ApprovedSet, Decision};
use crate::registry::ToolRegistry;

/// Varsayılan kira TTL'i (dispatch kiraları; docs/09 §8 örnek ölçeği).
pub const DEFAULT_LEASE_TTL: Duration = Duration::from_secs(30);

/// Varsayılan kira yenileme aralığı (heartbeat): `hermes-multiagent`
/// gözcüsünün 15 s heartbeat'iyle aynı nabız (3 eksik ≈ 45 s kuralı).
pub const DEFAULT_HEARTBEAT: Duration = Duration::from_secs(15);

/// Paylaşılan yazma hataları.
#[derive(Debug, thiserror::Error)]
pub enum SharedWriteError {
    /// Kira artık bu sahibin değil (TTL doldu ve başkası aldı ya da bırakıldı).
    #[error("kira kaybedildi: {key}")]
    LeaseLost {
        /// Kirası düşen kaynak.
        key: ResourceKey,
        /// Varsa yeni kira sahibi.
        holder: Option<String>,
    },
    /// Optimistic çakışma: beklenen sürüm artık geçerli değil; hiçbir yazım
    /// deftere işlenmedi.
    #[error("{0}")]
    Conflict(ConflictDetected),
    /// Yazım uygulaması (I/O) hata verdi; defter değişmedi.
    #[error("paylaşılan yazım uygulanamadı: {0}")]
    Apply(std::io::Error),
}

/// [`SharedWriteError`]'ı model-dostu tool hata metnine çevirir.
///
/// Sözleşme (Phase 4/J): çakışma sessiz veri kaybına değil, "yeniden oku ve
/// tekrarla" talimatına dönüşür (docs/09 §8.3).
#[must_use]
pub fn conflict_tool_message(error: &SharedWriteError) -> String {
    match error {
        SharedWriteError::Conflict(conflict) => format!(
            "çakışma: {key} bu arada başka bir birim tarafından değişti \
             (beklenen sürüm {expected}, gerçek {actual}); \
             kaynağı yeniden okuyup yazmayı tekrarlayın",
            key = conflict.key,
            expected = conflict.expected_seq,
            actual = conflict.actual_seq,
        ),
        SharedWriteError::LeaseLost { key, .. } => format!(
            "kira kaybedildi: {key} kirası bu çağrı sırasında düşti; \
             kaynağı yeniden okuyup kira alarak tekrar deneyin",
            key = key,
        ),
        SharedWriteError::Apply(err) => format!("paylaşılan yazım uygulanamadı: {err}"),
    }
}

/// Kira + sürüm defteri çifti: paylaşılan yazma kapısı.
#[derive(Clone)]
pub struct SharedWriteGate {
    registry: Arc<ClaimRegistry>,
    ledger: Arc<VersionLedger>,
}

impl std::fmt::Debug for SharedWriteGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedWriteGate").finish_non_exhaustive()
    }
}

impl SharedWriteGate {
    /// Kira defteri + sürüm defteriyle kapı açar.
    #[must_use]
    pub fn new(registry: Arc<ClaimRegistry>, ledger: Arc<VersionLedger>) -> Self {
        Self { registry, ledger }
    }

    /// Kira defteri (ileri düzey kullanım/testler).
    #[must_use]
    pub fn registry(&self) -> &Arc<ClaimRegistry> {
        &self.registry
    }

    /// Sürüm defteri (ileri düzey kullanım/testler; kira dışı yazım
    /// simülasyonu için de kullanılır).
    #[must_use]
    pub fn ledger(&self) -> &Arc<VersionLedger> {
        &self.ledger
    }

    /// Kaynağın mevcut sürümü (hiç yazılmadıysa 0).
    #[must_use]
    pub fn version(&self, key: &ResourceKey) -> u64 {
        self.ledger.version(key)
    }

    /// Tek anahtar kira alır.
    ///
    /// # Hatalar
    /// Anahtar süresi dolmamış bir kiradaysa [`ClaimConflict::Held`].
    pub fn acquire(
        &self,
        key: ResourceKey,
        owner: &str,
        ttl: Duration,
    ) -> Result<SharedLease, ClaimConflict> {
        let claim = self.registry.claim(key, owner, ttl)?;
        Ok(SharedLease::new(
            Arc::clone(&self.registry),
            Arc::clone(&self.ledger),
            claim,
        ))
    }

    /// Çoklu kira: all-or-nothing (kanonik sıra; docs/09 §8.4 deadlock
    /// önleme). Çakışmada alınan tüm kiralar geri bırakılmış döner.
    ///
    /// # Hatalar
    /// [`ClaimBatchConflict`] — çakışma + rollback edilen anahtarlar.
    pub fn acquire_all(
        &self,
        owner: &str,
        keys: Vec<ResourceKey>,
        ttl: Duration,
    ) -> Result<Vec<SharedLease>, ClaimBatchConflict> {
        let claims = self.registry.acquire_all(owner, keys, ttl)?;
        Ok(claims
            .into_iter()
            .map(|claim| {
                SharedLease::new(Arc::clone(&self.registry), Arc::clone(&self.ledger), claim)
            })
            .collect())
    }
}

/// Sahipliği verilmiş tek kira: canlılık denetimi + CAS commit yüzeyi.
pub struct SharedLease {
    registry: Arc<ClaimRegistry>,
    ledger: Arc<VersionLedger>,
    claim: Claim,
}

impl std::fmt::Debug for SharedLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedLease")
            .field("key", &self.claim.key)
            .field("owner", &self.claim.owner)
            .field("lease_expires_at", &self.claim.lease_expires_at)
            .finish()
    }
}

impl SharedLease {
    fn new(registry: Arc<ClaimRegistry>, ledger: Arc<VersionLedger>, claim: Claim) -> Self {
        Self {
            registry,
            ledger,
            claim,
        }
    }

    /// Kiralanan kaynak.
    #[must_use]
    pub fn key(&self) -> &ResourceKey {
        &self.claim.key
    }

    /// Kira sahibi.
    #[must_use]
    pub fn owner(&self) -> &str {
        &self.claim.owner
    }

    /// Altta yatan kira kaydı.
    #[must_use]
    pub fn claim(&self) -> &Claim {
        &self.claim
    }

    /// Kira hâlâ bu sahibin elinde mi? (TTL dolup başkası aldıysa `false`.)
    #[must_use]
    pub fn is_live(&self) -> bool {
        self.registry
            .inspect(&self.claim.key)
            .is_some_and(|claim| claim.owner == self.claim.owner)
    }

    /// Kira bitişini `şimdi + ttl`'ye uzatır (sahibi olmayan yenileyemez).
    ///
    /// # Hatalar
    /// [`ClaimError::NotHeld`] / [`ClaimError::NotOwner`].
    pub fn renew(&self, ttl: Duration) -> Result<Claim, ClaimError> {
        self.registry.renew(&self.claim.owner, &self.claim.key, ttl)
    }

    /// Kirayı bırakır.
    ///
    /// # Hatalar
    /// [`ClaimError::NotHeld`] / [`ClaimError::NotOwner`] — sessiz kayıp yok.
    pub fn release(self) -> Result<(), ClaimError> {
        self.registry.release(&self.claim.owner, &self.claim.key)
    }

    /// CAS sürüm artışı: kira canlılık denetimi + beklenen sürüm
    /// karşılaştırma + artırım. Uygulama (gerçek yazım) **daha önce**
    /// yapılmış olmalıdır; bu yöntem yalnız defteri ilerletir
    /// ("yaz → sürümü artır" adımı).
    ///
    /// # Hatalar
    /// * [`SharedWriteError::LeaseLost`] — kira canlılık denetimini
    ///   geçemedi,
    /// * [`SharedWriteError::Conflict`] — sürüm `expected_seq` değil.
    pub fn commit(&self, expected_seq: u64) -> Result<u64, SharedWriteError> {
        if let Some(holder) = self.live_thief() {
            return Err(SharedWriteError::LeaseLost {
                key: self.claim.key.clone(),
                holder: Some(holder),
            });
        }
        let guard = WriteGuard {
            key: self.claim.key.clone(),
            expected_seq,
            owner: self.claim.owner.clone(),
        };
        self.ledger
            .commit(&guard)
            .map_err(SharedWriteError::Conflict)
    }

    /// CAS yazım bileşimi: doğrula → `apply` (gerçek yazım) → sürümü artır.
    ///
    /// `apply` kapanışı yazımın kendisidir (dosya/kayıt); hata dönerse defter
    /// değişmez ([`SharedWriteError::Apply`]).
    ///
    /// # Hatalar
    /// [`SharedWriteError`] — kira kaybı / çakışma / uygulama hatası.
    pub async fn write_with<Apply, Fut>(
        &self,
        expected_seq: u64,
        apply: Apply,
    ) -> Result<u64, SharedWriteError>
    where
        Apply: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<(), std::io::Error>>,
    {
        // 1) Doğrula: kira canlı + sürüm beklenen.
        self.check_writable(expected_seq)?;
        // 2) Yaz.
        apply().await.map_err(SharedWriteError::Apply)?;
        // 3) Sürümü artır (CAS).
        self.commit(expected_seq)
    }

    /// [`Self::write_with`]'in dosya kolaylaştırıcısı: `bytes`'i hedefe yazar,
    /// eksik ebeveyn dizinleri üretir.
    ///
    /// # Hatalar
    /// [`SharedWriteError`] — kira kaybı / çakışma / I/O hatası.
    pub async fn write_file(
        &self,
        expected_seq: u64,
        path: impl AsRef<Path>,
        bytes: &[u8],
    ) -> Result<u64, SharedWriteError> {
        let path = path.as_ref().to_path_buf();
        let bytes = bytes.to_vec();
        self.write_with(expected_seq, move || async move {
            if let Some(parent) = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
            {
                tokio::fs::create_dir_all(parent).await?;
            }
            tokio::fs::write(&path, &bytes).await
        })
        .await
    }

    /// Yazma öncesi doğrulama: kira canlı mı + sürüm beklenen mi?
    fn check_writable(&self, expected_seq: u64) -> Result<(), SharedWriteError> {
        if let Some(holder) = self.live_thief() {
            return Err(SharedWriteError::LeaseLost {
                key: self.claim.key.clone(),
                holder: Some(holder),
            });
        }
        let actual = self.ledger.version(&self.claim.key);
        if actual != expected_seq {
            return Err(SharedWriteError::Conflict(ConflictDetected {
                key: self.claim.key.clone(),
                expected_seq,
                actual_seq: actual,
            }));
        }
        Ok(())
    }

    /// Kira bu sahibin değilse mevcut (yeni) sahibi döndürür; canlıysa `None`.
    fn live_thief(&self) -> Option<String> {
        self.registry
            .inspect(&self.claim.key)
            .filter(|claim| claim.owner != self.claim.owner)
            .map(|claim| claim.owner)
    }
}

/// Dispatch boyunca kiraları yenileyen bekçi (ADR 0007 §4).
///
/// Koşan çağrı için alınan kiraları [`Self::heartbeat`] aralıklarıyla
/// uzatır; her uzatma `min(deadline'a kalan süre, ttl + heartbeat)`
/// değerini hedefler ve **deadline'ı asla aşmaz** — parent bütçesi üst
/// sınırdır. Bütçe tükenirse bekçi durur; çağrı kendi deadline'ıyla
/// kapanır (executor'da zaman aşımı → `Err` çıktısı; ADR'deki
/// `Cancelled(BudgetExhausted)` kapanışının tools katmanı karşılığı).
#[derive(Debug, Clone)]
pub struct LeaseKeeper {
    registry: Arc<ClaimRegistry>,
    owner: String,
    ttl: Duration,
    heartbeat: Duration,
}

/// Bir bekçi koşumunun sonucu.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RenewReport {
    /// Başarılı yenileme sayısı (tüm anahtarlar toplamı).
    pub renewals: usize,
    /// Bir yenileme başarısız olduysa `true` (kira kaybı/sahiplik hatası);
    /// bekçi o anda durur.
    pub failed: bool,
    /// Son hata açıklaması.
    pub last_error: Option<String>,
}

impl LeaseKeeper {
    /// Varsayılan TTL + heartbeat ile bekçi.
    #[must_use]
    pub fn new(registry: Arc<ClaimRegistry>, owner: impl Into<String>, ttl: Duration) -> Self {
        Self {
            registry,
            owner: owner.into(),
            ttl,
            heartbeat: DEFAULT_HEARTBEAT,
        }
    }

    /// Yenileme aralığını değiştirir (testler: kısa aralık).
    #[must_use]
    pub fn with_heartbeat(mut self, heartbeat: Duration) -> Self {
        self.heartbeat = heartbeat;
        self
    }

    /// Bir sonraki yenilemenin hedef TTL'i (ADR 0007 formülü).
    ///
    /// Deadline yoksa `ttl + heartbeat`; deadline varsa `min(ttl + heartbeat,
    /// deadline'a kalan süre)` — kira parent bütçesini asla aşamaz.
    #[must_use]
    pub fn renewal_ttl(&self, deadline: Option<Instant>, now: Instant) -> Duration {
        let extended = self.ttl.saturating_add(self.heartbeat);
        match deadline {
            None => extended,
            Some(deadline) => {
                let remaining = deadline.saturating_duration_since(now);
                if remaining.is_zero() {
                    // Bütçe doldu: çağrı kapanmak üzere; kira bütçeyle aynı
                    // anda biter (ADR 0007 §4) — hedef TTL sıfır.
                    Duration::ZERO
                } else {
                    extended.min(remaining)
                }
            }
        }
    }

    /// Kiraları `done` sinyaline (çağrı sonu), deadline dolmasına ya da ilk
    /// yenileme hatasına dek periyodik yeniler.
    pub async fn run(
        &self,
        keys: Vec<ResourceKey>,
        deadline: Option<Instant>,
        done: CancellationToken,
    ) -> RenewReport {
        let mut report = RenewReport::default();
        loop {
            tokio::select! {
                _ = done.cancelled() => return report,
                _ = tokio::time::sleep(self.heartbeat) => {}
            }
            // Bütçe denetimi: deadline geçtiyse kira bütçeyle biter.
            if let Some(deadline) = deadline
                && Instant::now() >= deadline
            {
                return report;
            }
            let ttl = self.renewal_ttl(deadline, Instant::now());
            for key in &keys {
                match self.registry.renew(&self.owner, key, ttl) {
                    Ok(_) => report.renewals += 1,
                    Err(err) => {
                        // Kira kaybı: yenilemeye devam anlamsız; CAS + release
                        // hattı sonucu taşır.
                        report.failed = true;
                        report.last_error = Some(err.to_string());
                        return report;
                    }
                }
            }
        }
    }
}

/// CAS-uyumlu dispatch seçenekleri.
#[derive(Debug, Clone)]
pub struct CasOptions {
    /// Kira sahibi kimliği (ajan/oturum adı; claim defterinde görünür).
    pub owner: String,
    /// Başlangıç kira TTL'i ([`DEFAULT_LEASE_TTL`]).
    pub lease_ttl: Duration,
    /// Yazıcı sayılan tool adları: yalnız bu adlar kira + CAS hattına girer.
    /// (Okuma tool'larının `path` argümanı sürüm artırmamalıdır — yanlış
    /// pozitif çakışma üretirdi.)
    pub write_tools: Vec<String>,
}

impl CasOptions {
    /// Varsayılan TTL/heartbeat'li seçenekler.
    #[must_use]
    pub fn new(owner: impl Into<String>, write_tools: Vec<String>) -> Self {
        Self {
            owner: owner.into(),
            lease_ttl: DEFAULT_LEASE_TTL,
            write_tools,
        }
    }
}

/// Kira yönetimi raporu ([`CasExecOutcome::leases`]).
#[derive(Debug, Default, Clone)]
pub struct LeaseReport {
    /// Alınan kiraların anahtarları (kanonik sıra; `acquire_all` sırası).
    pub claimed: Vec<ResourceKey>,
    /// Başarılı otomatik yenileme sayısı.
    pub renewals: usize,
    /// Yenileme sırasında kira kaybedildiyse `true`.
    pub lease_lost: bool,
    /// Yazım sonrası CAS çakışması (yazıcı akışta; model hatasına çevrilir).
    pub conflict: Option<ConflictDetected>,
    /// Kiralar çağrı sonunda bırakılabildiyse `true` (bırakma hataları
    /// `warn` loglanır; kira yine de TTL ile düşer).
    pub released: bool,
}

/// [`execute_call_claimed`] çıktısı: standart outcome + kira raporu.
#[derive(Debug)]
pub struct CasExecOutcome {
    /// Standart executor sonucu (çakışma/kira kaybı modelleri `Err` gövdeli).
    pub outcome: ExecOutcome,
    /// Kira/CAS muhasebesi.
    pub leases: LeaseReport,
}

/// Yerleşik anahtar çıkarımı: girdideki `path` alanını
/// [`ResourceKey::Path`]e çevirir; tool `write_tools` kümesinde değilse ya
/// da `path` yoksa boş döner (CAS'sız düz dispatch).
#[must_use]
pub fn path_resource_keys(
    write_tools: &[String],
    name: &str,
    input: &serde_json::Value,
) -> Vec<ResourceKey> {
    if !write_tools.iter().any(|tool| tool == name) {
        return Vec::new();
    }
    match input.get("path").and_then(serde_json::Value::as_str) {
        Some(path) if !path.trim().is_empty() => vec![ResourceKey::Path(path.to_owned())],
        _ => Vec::new(),
    }
}

/// Girdideki opsiyonel `expected_version` alanı (CAS çağıranı sürüm bilen
/// akışta taşır; yoksa mevcut sürüm anlık görüntüsü esas alınır).
fn expected_version_from(input: &serde_json::Value) -> Option<u64> {
    input
        .get("expected_version")
        .and_then(serde_json::Value::as_u64)
}

/// Paylaşılan kaynakları kira + CAS korumasında çalıştıran executor sarmalı.
///
/// [`crate::executor::execute_call`] ile aynı doğrulama/politika/onay/timeout
/// hattı; ek olarak:
///
/// 1. `keys_of` boş dönerse düz dispatch (davranış farkı yok),
/// 2. anahtarlar varsa [`ClaimRegistry::acquire_all`] ile all-or-nothing kira;
///    çakışmada tool **çalıştırılmaz**, model-dostu meşgul hatası döner,
/// 3. girdide `expected_version` verildiyse sürüm CAS ön-denetimi yapılır;
///    uyuşmazsa tool yine çalıştırılmaz (kısmi yazım yok),
/// 4. dispatch boyunca [`LeaseKeeper`] kiraları deadline'a göre yeniler,
/// 5. tool `Ok` dönerse kiralar canlılık + CAS commit ile sürüm artırılır;
///    çakışma/kira kaybı çıktı [`ToolOutput::Err`]e çevrilir
///    ([`conflict_tool_message`]),
/// 6. kiralar her durumda (hata/çakışma/iptal) bırakılır.
///
/// # Hatalar
/// [`crate::executor::execute_call`] ile aynı (beklenmedik iç arızalar).
// Argüman sayısı, `execute_call` hattının kira/CAS uzantısı; sözdizimsel
// gruplama (seçenek struct'ı) sözleşmeyi bulanıklaştırır — bilinçli istisna.
#[allow(clippy::too_many_arguments)]
pub async fn execute_call_claimed(
    registry: &ToolRegistry,
    policy: &ApprovalPolicy,
    approved: &ApprovedSet,
    approver: &dyn ApprovalSink,
    gate: &SharedWriteGate,
    options: &CasOptions,
    keys_of: &dyn Fn(&str, &serde_json::Value) -> Vec<ResourceKey>,
    name: &str,
    input: serde_json::Value,
    ctx: hermes_core::ToolExecContext,
) -> anyhow::Result<CasExecOutcome> {
    let started = std::time::Instant::now();
    let keys = keys_of(name, &input);

    if keys.is_empty() {
        // Paylaşılmayan çağrı: standart hattan akar.
        let outcome =
            crate::executor::execute_call(registry, policy, approved, approver, name, input, ctx)
                .await?;
        return Ok(CasExecOutcome {
            outcome,
            leases: LeaseReport::default(),
        });
    }

    // 1) Kira: all-or-nothing. Çakışmada model-dostu meşgul hatası.
    let leases = match gate.acquire_all(&options.owner, keys, options.lease_ttl) {
        Ok(leases) => leases,
        Err(batch) => {
            let (busy_key, holder) = match batch.conflict {
                ClaimConflict::Held { key, holder, .. } => (key, holder),
            };
            let message = format!(
                "kaynak {conflict} şu anda başka bir birimin kirasında ({holder}); \
                 kirası bitince yeniden deneyin",
                conflict = busy_key,
                holder = holder,
            );
            return Ok(CasExecOutcome {
                outcome: rejected_claim_outcome(started, name, input, message),
                leases: LeaseReport::default(),
            });
        }
    };
    let claim_keys: Vec<ResourceKey> = leases.iter().map(|lease| lease.key().clone()).collect();

    // 2) CAS ön-denetimi: çağıran sürüm bildiyse ve sürüm kaymışsa tool hiç
    //    çalışmaz (kısmi yazım yok). Bildmediyse mevcut sürüm taban alınır.
    let mut expected: HashMap<ResourceKey, u64> = HashMap::new();
    let declared = expected_version_from(&input);
    let mut early_conflict: Option<ConflictDetected> = None;
    for lease in &leases {
        let current = gate.version(lease.key());
        if let Some(expected_seq) = declared
            && expected_seq != current
        {
            early_conflict = Some(ConflictDetected {
                key: lease.key().clone(),
                expected_seq,
                actual_seq: current,
            });
            break;
        }
        expected.insert(lease.key().clone(), declared.unwrap_or(current));
    }
    if let Some(conflict) = early_conflict {
        let message = conflict_tool_message(&SharedWriteError::Conflict(conflict.clone()));
        let report = LeaseReport {
            claimed: claim_keys,
            conflict: Some(conflict),
            released: drop_leases(leases),
            ..LeaseReport::default()
        };
        return Ok(CasExecOutcome {
            outcome: rejected_claim_outcome(started, name, input, message),
            leases: report,
        });
    }

    // 3) Dispatch + otomatik kira yenileme (ADR 0007 §4). Bekçi, çağrı
    //    deadline'ını üst sınır kabul eder; iptal/çağrı sonunda durur.
    let done = CancellationToken::new();
    let keeper = LeaseKeeper::new(
        Arc::clone(gate.registry()),
        options.owner.clone(),
        options.lease_ttl,
    );
    let deadline = ctx.deadline;
    let renew_keys = claim_keys.clone();
    let keeper_done = done.clone();
    let renew_task =
        tokio::spawn(async move { keeper.run(renew_keys, deadline, keeper_done).await });

    let mut outcome =
        crate::executor::execute_call(registry, policy, approved, approver, name, input, ctx)
            .await?;

    done.cancel();
    let renew_report = match renew_task.await {
        Ok(report) => report,
        Err(join_error) => {
            tracing::warn!(error = %join_error, "kira bekçisi görevi beklenmedik bitti");
            Default::default()
        }
    };

    // 4) Yazım sonrası sürüm artışı: yalnız tool başarılıysa ve yazıcı
    //    akıştaysa. Çakışma/kira kaybı model-dostu `Err` gövdesine döner.
    let mut report = LeaseReport {
        claimed: claim_keys,
        renewals: renew_report.renewals,
        lease_lost: renew_report.failed,
        conflict: None,
        released: false,
    };
    if matches!(outcome.output, ToolOutput::Ok(_)) {
        for lease in &leases {
            let key = lease.key().clone();
            let expected_seq = expected
                .get(&key)
                .copied()
                .unwrap_or_else(|| gate.version(&key));
            match lease.commit(expected_seq) {
                Ok(_) => {}
                Err(SharedWriteError::Conflict(conflict)) => {
                    let message =
                        conflict_tool_message(&SharedWriteError::Conflict(conflict.clone()));
                    report.conflict = Some(conflict);
                    outcome = conflict_outcome(outcome, message);
                    break;
                }
                Err(SharedWriteError::LeaseLost { key, .. }) => {
                    report.lease_lost = true;
                    let message = conflict_tool_message(&SharedWriteError::LeaseLost {
                        key: key.clone(),
                        holder: None,
                    });
                    outcome = conflict_outcome(outcome, message);
                    break;
                }
                Err(SharedWriteError::Apply(_)) => unreachable!("commit yolu Apply üretmez"),
            }
        }
    }

    // 5) Kiralar her durumda bırakılır.
    report.released = drop_leases(leases);
    Ok(CasExecOutcome {
        outcome,
        leases: report,
    })
}

/// Kiraları en iyi çabayla bırakır; bırakma hataları `warn` loglanır.
fn drop_leases(leases: Vec<SharedLease>) -> bool {
    let mut released = true;
    for lease in leases {
        let key = lease.key().clone();
        if let Err(err) = lease.release() {
            tracing::warn!(key = %key, error = %err, "kira bırakma başarısız");
            released = false;
        }
    }
    released
}

/// Çakışma/kira kaybını mevcut outcome'a yazar (karar alanı korunur).
fn conflict_outcome(mut outcome: ExecOutcome, message: String) -> ExecOutcome {
    outcome.output = ToolOutput::Err(message.clone());
    outcome.text = message;
    outcome
}

/// Kira/CAS akışında tool'a gitmeden dönen red outcome'u.
fn rejected_claim_outcome(
    started: std::time::Instant,
    name: &str,
    input: serde_json::Value,
    reason: String,
) -> ExecOutcome {
    ExecOutcome {
        tool: name.to_owned(),
        input,
        decision: Decision::Deny {
            reason: reason.clone(),
        },
        output: ToolOutput::Err(reason.clone()),
        text: reason,
        truncated: false,
        omitted_bytes: 0,
        duration: started.elapsed(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::sync::atomic::{AtomicBool, Ordering};

    use hermes_core::{RiskClass, Tool, ToolCall, ToolCategory, ToolDefinition, ToolExecContext};
    use hermes_scheduler::clock::{SystemClock, VirtualClock};
    use serde_json::json;

    use super::*;
    use crate::executor::AutoApprove;
    use crate::test_support::{TempDir, must};

    fn path(id: &str) -> ResourceKey {
        ResourceKey::Path(id.to_owned())
    }

    fn gate_with(clock: Arc<dyn hermes_scheduler::clock::Clock>) -> SharedWriteGate {
        SharedWriteGate::new(
            Arc::new(ClaimRegistry::new(clock)),
            Arc::new(VersionLedger::new()),
        )
    }

    fn gate() -> SharedWriteGate {
        gate_with(Arc::new(SystemClock::new()))
    }

    fn try_write(lease: &SharedLease, expected: u64) -> Result<u64, SharedWriteError> {
        // Uygulamasız commit (yazım zaten yapılmış kabulü).
        lease.commit(expected)
    }

    /// Kapı: aynı anahtarda ikinci sahip engellenir; bırakınca kazanılır.
    #[test]
    fn gate_claim_excludes_second_owner_until_release() {
        let gate = gate();
        let lease_a = gate
            .acquire(path("doc.md"), "agent-a", Duration::from_secs(5))
            .unwrap_or_else(|err| panic!("kira reddedildi: {err}"));

        let denied = gate.acquire(path("doc.md"), "agent-b", Duration::from_secs(5));
        assert!(matches!(denied, Err(ClaimConflict::Held { holder, .. }) if holder == "agent-a"));

        // Toplu talep de çatışır (all-or-nothing; docs/09 §8.4).
        let batch = gate.acquire_all(
            "agent-b",
            vec![path("diğer.md"), path("doc.md")],
            Duration::from_secs(5),
        );
        assert!(batch.is_err(), "kiralı anahtar toplu talepte de çatışmalı");

        assert!(lease_a.release().is_ok());
        let lease_b = gate
            .acquire(path("doc.md"), "agent-b", Duration::from_secs(5))
            .unwrap_or_else(|err| panic!("bırakım sonrası kira reddedildi: {err}"));
        assert_eq!(lease_b.owner(), "agent-b");
    }

    /// CAS yazım: sürüm doğrulanır, dosya yazılır, sürüm artar; bayat sürüm
    /// hem dosyayı yazmaz hem defteri değiştirmez.
    #[tokio::test]
    async fn cas_write_file_verifies_then_writes_then_bumps() {
        let dir = TempDir::new();
        let target = dir.path().join("rapor.md");
        let gate = gate();
        let lease = gate
            .acquire(path("rapor.md"), "agent-a", Duration::from_secs(5))
            .unwrap_or_else(|err| panic!("kira reddedildi: {err}"));
        assert_eq!(gate.version(&path("rapor.md")), 0, "taze kaynak sürüm 0");

        let first = lease.write_file(0, &target, b"birinci").await;
        assert_eq!(must(first), 1, "ilk yazım sürümü 1'e taşır");
        assert_eq!(must(std::fs::read(&target)), b"birinci");

        // İkinci yazım güncel sürümle (1) kabul edilir.
        assert_eq!(must(lease.write_file(1, &target, b"ikinci").await), 2);
        assert_eq!(must(std::fs::read(&target)), b"ikinci");

        // Bayat sürüm (0) çakışır: dosya korunur, defter değişmez.
        let conflict = lease.write_file(0, &target, b"saldiri").await;
        match conflict {
            Err(SharedWriteError::Conflict(detected)) => {
                assert_eq!(detected.expected_seq, 0);
                assert_eq!(detected.actual_seq, 2);
            }
            other => panic!("çakışma bekleniyordu, geldi: {other:?}"),
        }
        assert_eq!(must(std::fs::read(&target)), b"ikinci");
        assert_eq!(gate.version(&path("rapor.md")), 2);
    }

    /// Kira dışı (registry'yi bypass eden) yazım defteri ilerletir; kiralı
    /// yazıcının bayat commit'i çakışır — CAS ikinci emniyet ağıdır.
    #[test]
    fn out_of_band_write_conflicts_the_lease_holder() {
        let gate = gate();
        let lease = gate
            .acquire(path("data.json"), "agent-a", Duration::from_secs(5))
            .unwrap_or_else(|err| panic!("kira reddedildi: {err}"));

        // Kira dışı yazıcı doğrudan defterle yazar (0 → 1).
        let foreign = gate.ledger().write_guard(&path("data.json"), "yabancı");
        assert_eq!(must(gate.ledger().commit(&foreign)), 1);

        let conflict = try_write(&lease, 0);
        match conflict {
            Err(SharedWriteError::Conflict(detected)) => {
                assert_eq!(detected.expected_seq, 0);
                assert_eq!(detected.actual_seq, 1);
            }
            other => panic!("çakışma bekleniyordu, geldi: {other:?}"),
        }

        // Yeniden oku → yaz (docs/09 §8.3 akışı).
        assert_eq!(must(try_write(&lease, 1)), 2);
    }

    /// Kira çalınması (TTL + reclaim): eski sahibin commit'i LeaseLost alır —
    /// canlı-kira denetimi; sürüm hizasına gerek kalmadan tespit.
    #[test]
    fn stolen_lease_blocks_commit_with_lease_lost() {
        let clock = Arc::new(VirtualClock::new(0));
        let gate = gate_with(clock.clone());
        let lease_a = gate
            .acquire(path("shared.rs"), "agent-a", Duration::from_millis(100))
            .unwrap_or_else(|err| panic!("kira reddedildi: {err}"));

        clock.advance_ms(100);
        let lease_c = gate
            .acquire(path("shared.rs"), "agent-c", Duration::from_millis(100))
            .unwrap_or_else(|err| panic!("geri kazanım reddedildi: {err}"));
        assert!(!lease_a.is_live(), "TTL dolunca kira canlı olmamalı");
        assert_eq!(lease_c.owner(), "agent-c");

        let error = try_write(&lease_a, 0);
        match error {
            Err(SharedWriteError::LeaseLost { holder, .. }) => {
                assert_eq!(holder.as_deref(), Some("agent-c"));
            }
            other => panic!("kira kaybı bekleniyordu, geldi: {other:?}"),
        }

        // Yeni sahibin yazımı akar.
        assert_eq!(must(try_write(&lease_c, 0)), 1);
        // Model-dostu metin çakışma nedenini taşır.
        let message = conflict_tool_message(&try_write(&lease_a, 0).unwrap_err());
        assert!(message.contains("kira kaybedildi"), "{message}");
    }

    /// ADR 0007 §4: her uzatma `min(deadline'a kalan, ttl + heartbeat)`'i
    /// hedefler; deadline'a sahip bekçi kirayı bütçenin ötesine uzatmaz.
    #[test]
    fn renewal_ttl_never_exceeds_parent_budget() {
        let keeper = LeaseKeeper::new(
            Arc::new(ClaimRegistry::new(Arc::new(SystemClock::new()))),
            "agent-a",
            Duration::from_secs(30),
        )
        .with_heartbeat(Duration::from_secs(5));

        let now = std::time::Instant::now();
        // Deadline yok: ttl + heartbeat.
        assert_eq!(
            keeper.renewal_ttl(None, now),
            Duration::from_secs(35),
            "deadline'sız akışta uzatma ttl + heartbeat"
        );
        // Deadline'a 10 sn kala: uzatma bütçeyle kırpılır.
        let deadline = now + Duration::from_secs(10);
        assert_eq!(
            keeper.renewal_ttl(Some(deadline), now),
            Duration::from_secs(10),
            "kira parent bütçesini aşamaz"
        );
        // Bütçe doldu (deadline geçti): hedef sıfır — kira bütçeyle aynı anda biter.
        let after_deadline = deadline + Duration::from_secs(1);
        assert_eq!(
            keeper.renewal_ttl(Some(deadline), after_deadline),
            Duration::ZERO
        );
    }

    /// Bekçi kirayı otomatik yeniler: yenilemesiz TTL dolarken yenilemeli
    /// kira ayakta kalır (kesintisiz uzun çağrı senaryosu).
    #[tokio::test]
    async fn keeper_renews_lease_beyond_single_ttl() {
        let clock = Arc::new(SystemClock::new());
        let gate = gate_with(clock.clone());
        let ttl = Duration::from_millis(200);
        let lease = gate
            .acquire(path("uzun.is"), "agent-a", ttl)
            .unwrap_or_else(|err| panic!("kira reddedildi: {err}"));

        let keeper = LeaseKeeper::new(Arc::clone(gate.registry()), "agent-a", ttl)
            .with_heartbeat(Duration::from_millis(50));
        let done = CancellationToken::new();
        let task = {
            let done = done.clone();
            tokio::spawn(async move { keeper.run(vec![path("uzun.is")], None, done).await })
        };

        // Tek TTL'i (200 ms) aşan pencere: yenilemesiz kira 200 ms'de düşerdi.
        tokio::time::sleep(Duration::from_millis(600)).await;
        done.cancel();
        let report = task
            .await
            .unwrap_or_else(|err| panic!("bekçi paniği: {err}"));
        assert!(
            report.renewals >= 2,
            "en az iki yenileme beklenir, geldi: {report:?}"
        );
        assert!(!report.failed, "yenileme hatasız olmalı: {report:?}");
        assert!(
            lease.is_live(),
            "yenilemeli kira tek TTL'i aşmalı (ADR 0007 §4)"
        );
    }

    /// Bekçi deadline dolunca durur; kira bütçeyi aşmaz.
    #[tokio::test]
    async fn keeper_stops_at_deadline_and_lease_expires() {
        let clock = Arc::new(SystemClock::new());
        let gate = gate_with(clock.clone());
        let ttl = Duration::from_millis(500);
        let lease = gate
            .acquire(path("kısa.is"), "agent-a", ttl)
            .unwrap_or_else(|err| panic!("kira reddedildi: {err}"));

        let keeper = LeaseKeeper::new(Arc::clone(gate.registry()), "agent-a", ttl)
            .with_heartbeat(Duration::from_millis(40));
        let deadline = std::time::Instant::now() + Duration::from_millis(120);
        let done = CancellationToken::new();
        let task = {
            let done = done.clone();
            tokio::spawn(async move {
                keeper
                    .run(vec![path("kısa.is")], Some(deadline), done)
                    .await
            })
        };

        tokio::time::sleep(Duration::from_millis(120)).await;
        done.cancel();
        let report = task
            .await
            .unwrap_or_else(|err| panic!("bekçi paniği: {err}"));
        assert!(
            report.renewals >= 1,
            "deadline öncesi en az bir yenileme: {report:?}"
        );

        // Bütçe bitince kira de biter: son uzatma deadline'a kırpılmıştı.
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(
            !lease.is_live(),
            "kira parent bütçesinin ötesinde yaşayamaz"
        );
    }

    /// Uçtan uca: execute_call_claimed kira alır, tool'u çalıştırır, sürümü
    /// artırır ve kirayı bırakır.
    #[tokio::test]
    async fn claimed_dispatch_writes_and_bumps_version() {
        let dir = TempDir::new();
        let gate = gate();
        let tool = Arc::new(FakeWriteTool::default());
        let registry = ToolRegistry::new();
        must(registry.register(tool.clone()));

        let options = CasOptions::new("agent-a", vec!["write_file".to_owned()]);
        let ctx = ToolExecContext {
            session_id: Some("sess-1".to_owned()),
            ..ToolExecContext::default()
        };

        let cas = must(
            execute_call_claimed(
                &registry,
                &ApprovalPolicy::new(),
                &ApprovedSet::new(),
                &AutoApprove,
                &gate,
                &options,
                &|name, input| path_resource_keys(&options.write_tools, name, input),
                "write_file",
                json!({"path": dir.path().join("cikti.txt").to_string_lossy(), "content": "selam"}),
                ctx,
            )
            .await,
        );
        assert!(matches!(cas.outcome.output, ToolOutput::Ok(_)));
        assert!(tool.executed_flag(), "tool çalışmalıydı");
        assert_eq!(cas.leases.claimed.len(), 1);
        assert!(cas.leases.released, "kira çağrı sonunda bırakılmalı");
        assert_eq!(cas.leases.conflict, None, "temiz akışta çakışma yok");
        assert_eq!(
            gate.version(&ResourceKey::Path(
                dir.path().join("cikti.txt").to_string_lossy().to_string()
            )),
            1
        );
        assert_eq!(must(std::fs::read(dir.path().join("cikti.txt"))), b"selam");
        // Kiralar bırakıldı: aynı sahip yeniden kira alabilir.
        assert!(
            gate.acquire(
                ResourceKey::Path(dir.path().join("cikti.txt").to_string_lossy().to_string()),
                "agent-a",
                Duration::from_secs(1),
            )
            .is_ok()
        );
    }

    /// Kiralı kaynakta ikinci birim dispatch edemez: model-dostu meşgul hatası.
    #[tokio::test]
    async fn claimed_dispatch_reports_busy_resource_when_lease_held() {
        let dir = TempDir::new();
        let gate = gate();
        let tool = Arc::new(FakeWriteTool::default());
        let registry = ToolRegistry::new();
        must(registry.register(tool.clone()));

        // Başka birim kirayı tutuyor — anahtar, dispatch çıkarımıyla aynıdır
        // (girdideki tam yol).
        let busy_key =
            ResourceKey::Path(dir.path().join("kilitli.txt").to_string_lossy().to_string());
        let holder = gate
            .acquire(busy_key, "agent-b", Duration::from_secs(5))
            .unwrap_or_else(|err| panic!("kira reddedildi: {err}"));

        let options = CasOptions::new("agent-a", vec!["write_file".to_owned()]);
        let cas = must(
            execute_call_claimed(
                &registry,
                &ApprovalPolicy::new(),
                &ApprovedSet::new(),
                &AutoApprove,
                &gate,
                &options,
                &|name, input| path_resource_keys(&options.write_tools, name, input),
                "write_file",
                json!({"path": dir.path().join("kilitli.txt").to_string_lossy(), "content": "x"}),
                ToolExecContext::default(),
            )
            .await,
        );
        match cas.outcome.output {
            ToolOutput::Err(message) => {
                assert!(message.contains("kirasında"), "{message}");
                assert!(message.contains("agent-b"), "{message}");
            }
            other => panic!("meşgul hatası bekleniyordu, geldi: {other:?}"),
        }
        assert!(
            !tool.executed_flag(),
            "kiralı kaynakta tool çalıştırılmamalı"
        );
        drop(holder);
    }

    /// Bayat expected_version: tool'a gitmeden çakışma hatası.
    #[tokio::test]
    async fn stale_expected_version_rejects_before_tool_runs() {
        let dir = TempDir::new();
        let gate = gate();
        let tool = Arc::new(FakeWriteTool::default());
        let registry = ToolRegistry::new();
        must(registry.register(tool.clone()));

        // Kaynak defterde zaten bir kez yazılmış: sürüm 1. Kirayı hazırlık
        // sahibi bırakır (aksi halde agent-a meşgul hatası alırdı). Anahtar,
        // dispatch çıkarımıyla aynıdır (girdideki tam yol).
        let warm_key = ResourceKey::Path(dir.path().join("evrim.md").to_string_lossy().to_string());
        let warm = gate
            .acquire(warm_key, "hazırlık", Duration::from_secs(5))
            .unwrap_or_else(|err| panic!("kira reddedildi: {err}"));
        must(warm.write_file(0, dir.path().join("evrim.md"), b"v1").await);
        must(warm.release());

        let options = CasOptions::new("agent-a", vec!["write_file".to_owned()]);
        let cas = must(
            execute_call_claimed(
                &registry,
                &ApprovalPolicy::new(),
                &ApprovedSet::new(),
                &AutoApprove,
                &gate,
                &options,
                &|name, input| path_resource_keys(&options.write_tools, name, input),
                "write_file",
                json!({
                    "path": dir.path().join("evrim.md").to_string_lossy(),
                    "content": "v2",
                    "expected_version": 0
                }),
                ToolExecContext::default(),
            )
            .await,
        );
        match cas.outcome.output {
            ToolOutput::Err(message) => {
                assert!(message.contains("çakışma"), "{message}");
                assert!(message.contains("yeniden okuyup"), "{message}");
            }
            other => panic!("çakışma hatası bekleniyordu, geldi: {other:?}"),
        }
        assert!(
            !tool.executed_flag(),
            "bayat sürümde tool çalıştırılmamalı (kısmi yazım yok)"
        );
        assert!(cas.leases.released);
        assert!(cas.leases.conflict.is_some());
        // Defter değişmedi.
        assert_eq!(
            gate.version(&ResourceKey::Path(
                dir.path().join("evrim.md").to_string_lossy().to_string()
            )),
            1
        );
    }

    /// Yazma sonrası CAS çakışması: tool çalıştı ama commit çakıştı →
    /// çıktı anlamlı hata gövdesine çevrilir (ConflictDetected → tool hatası).
    #[tokio::test]
    async fn post_write_conflict_becomes_tool_error() {
        let dir = TempDir::new();
        let gate = gate();

        // Tool'un yazım penceresinde defteri ilerleten "yabancı" yazım:
        // FakeWriteTool'un yazım-öncesi kancasıyla (deterministik).
        let foreign_key = dir.path().join("yarış.txt").to_string_lossy().to_string();
        let hook_key = foreign_key.clone();
        let hook_ledger = Arc::clone(gate.ledger());
        let tool = Arc::new(FakeWriteTool {
            on_execute: Some(Arc::new(move || {
                let guard =
                    hook_ledger.write_guard(&ResourceKey::Path(hook_key.clone()), "yabancı");
                if let Err(err) = hook_ledger.commit(&guard) {
                    panic!("yabancı yazım reddedildi: {err}");
                }
            })),
            ..FakeWriteTool::default()
        });
        let registry = ToolRegistry::new();
        must(registry.register(tool.clone()));

        let options = CasOptions::new("agent-a", vec!["write_file".to_owned()]);
        let cas = must(
            execute_call_claimed(
                &registry,
                &ApprovalPolicy::new(),
                &ApprovedSet::new(),
                &AutoApprove,
                &gate,
                &options,
                &|name, input| path_resource_keys(&options.write_tools, name, input),
                "write_file",
                json!({
                    "path": foreign_key,
                    "content": "yarış"
                }),
                ToolExecContext::default(),
            )
            .await,
        );
        match cas.outcome.output {
            ToolOutput::Err(message) => {
                assert!(message.contains("çakışma"), "{message}");
                assert!(message.contains("gerçek 1"), "{message}");
            }
            other => panic!("yazım-sonrası çakışma bekleniyordu: {other:?}"),
        }
        assert!(cas.leases.conflict.is_some());
        assert!(cas.leases.released);
        // Defter yabancı yazımda kaldı: çakışan commit iz bırakmadı.
        assert_eq!(gate.version(&ResourceKey::Path(foreign_key)), 1);
    }

    /// Yerleşik çıkarım: yalnız yazıcı tool'ların `path`'i anahtar olur.
    #[test]
    fn path_resource_keys_only_for_writers() {
        let writers = vec!["write_file".to_owned()];
        assert_eq!(
            path_resource_keys(&writers, "read_file", &json!({"path": "a"})),
            Vec::<ResourceKey>::new(),
            "okuma tool'u anahtar üretmez"
        );
        assert_eq!(
            path_resource_keys(&writers, "write_file", &json!({"content": "x"})),
            Vec::<ResourceKey>::new(),
            "path'siz girdi anahtar üretmez"
        );
        assert_eq!(
            path_resource_keys(&writers, "write_file", &json!({"path": "b.txt"})),
            vec![ResourceKey::Path("b.txt".to_owned())]
        );
        assert_eq!(
            path_resource_keys(&writers, "write_file", &json!({"path": "   "})),
            Vec::<ResourceKey>::new(),
            "boş path anahtar üretmez"
        );
    }

    // --- test yardımcıları -------------------------------------------------

    /// Gerçek dosyaya yazan sahte tool (uçtan uca dispatch testleri için).
    /// `on_execute` kancası, tool'un gerçek yazımından hemen ÖNCE çalışır:
    /// "doğrula → yaz → artır" penceresine bilinçli girişim taklidi.
    #[derive(Default)]
    struct FakeWriteTool {
        executed: AtomicBool,
        on_execute: Option<Arc<dyn Fn() + Send + Sync>>,
    }

    impl FakeWriteTool {
        fn executed_flag(&self) -> bool {
            self.executed.load(Ordering::SeqCst)
        }
    }

    #[async_trait::async_trait]
    impl Tool for FakeWriteTool {
        fn definition(&self) -> &ToolDefinition {
            static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
            DEFINITION.get_or_init(|| ToolDefinition {
                name: "write_file".to_owned(),
                description: "sahte paylaşılan yazıcı".to_owned(),
                parameters: json!({
                    "type": "object",
                    "properties": {
                        "path": {"type": "string"},
                        "content": {"type": "string"}
                    },
                    "required": ["path", "content"]
                }),
                category: ToolCategory::Filesystem,
                risk: RiskClass::Medium,
                read_only: false,
                max_result_chars: crate::DEFAULT_MAX_RESULT_CHARS,
                default_timeout: Some(Duration::from_secs(5)),
            })
        }

        async fn call(
            &self,
            call: &ToolCall,
            _ctx: &ToolExecContext,
        ) -> anyhow::Result<ToolOutput> {
            self.executed.store(true, Ordering::SeqCst);
            let input = call.parse_arguments()?;
            let path = input
                .get("path")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let content = input
                .get("content")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned();
            if let Some(hook) = &self.on_execute {
                hook();
            }
            tokio::fs::write(&path, content.as_bytes()).await?;
            Ok(ToolOutput::ok_json(
                json!({"path": path, "bytes": content.len()}),
            ))
        }
    }
}
