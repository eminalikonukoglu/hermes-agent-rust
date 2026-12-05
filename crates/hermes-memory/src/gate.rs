//! Onay kapısı: [`ApprovalPolicy`], tip-düzeyi [`WriteGrant`] ve pending
//! kuyruğu.
//!
//! PLAN §6'nın "en önemli noktası"nın kapı ayağı: **semantic hafızaya yazım
//! ancak kapının ürettiği izinle mümkündür.** [`WriteGrant`]'in
//! constructor'ı crate-içidir; dışarıdan taklit edilemez. Bu sayede
//! [`crate::semantic::SemanticStore`] yazma metotlarını çağıran her kod —
//! "arka kapı" dahil — bir izin kanıtlamak zorundadır.
//!
//! Akış (docs/06 §9.2'nin v0 kırpığı):
//!
//! ```text
//! write_semantic(intent, source)
//!     ├─ Auto                                  → grant → doğrudan yaz
//!     ├─ RequireApproval + doğrulanmış kaynak  → grant → doğrudan yaz
//!     └─ RequireApproval + doğrulanmamış kaynak → pending kuyruğu
//!          ├─ approve(id) → grant + intent → replay yazımı
//!          └─ reject(id)  → kayıt diskarde, yazım hiç oluşmaz
//! ```

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use crate::error::MemResult;
use crate::provenance::ConfidenceTier;

/// Bekleyen (staged) semantic yazım niyeti.
#[derive(Debug, Clone, PartialEq)]
pub enum SemanticIntent {
    /// Yeni varlık.
    Entity {
        /// Varlık türü (`person`, `project`, …).
        kind: String,
        /// Görünen ad.
        name: String,
    },
    /// Yeni oluğ (varlık ad+türü ile çözülür; replay'de resolve-or-create).
    Fact {
        /// Oluğun varlık türü.
        entity_kind: String,
        /// Oluğun varlık adı.
        entity_name: String,
        /// Oluğun metni.
        content: String,
    },
    /// Yeni triple.
    Triple {
        /// Özne türü.
        subject_kind: String,
        /// Özne adı.
        subject_name: String,
        /// Predicate.
        predicate: String,
        /// Nesne türü.
        object_kind: String,
        /// Nesne adı.
        object_name: String,
    },
}

impl SemanticIntent {
    /// Kuyruk görselleştirmesi/audit için kısa özet.
    #[must_use]
    pub fn summary(&self) -> String {
        match self {
            Self::Entity { kind, name } => format!("entity:{kind}:{name}"),
            Self::Fact {
                entity_name,
                content,
                ..
            } => {
                format!("fact:{entity_name}:{content}")
            }
            Self::Triple {
                subject_name,
                predicate,
                object_name,
                ..
            } => format!("triple:{subject_name}-{predicate}->{object_name}"),
        }
    }
}

/// Onay kuyruğundaki tek kayıt.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingApproval {
    /// Kuyruk kimliği.
    pub id: String,
    /// Yazım niyeti.
    pub intent: SemanticIntent,
    /// İstenen kaynak (onayda tier terfisi bunun üzerinden okunur).
    pub origin: crate::provenance::MemorySource,
    /// Stage anı (epoch ms).
    pub staged_at: i64,
}

/// Onay politikası.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalPolicy {
    /// Otomatik: her yazım doğrudan geçer (dev/test modu; inference kayıtları
    /// `Candidate` olarak yazılır ve "unverified" işaretlenir — invariant
    /// M-1 yine korunur).
    Auto,
    /// Onay zorunlu: doğrulanmamış (Hipotez/Çıkarım) semantic yazım pending
    /// kuyruğuna düşer; yalnız kullanıcı onayı yazımı gerçekleştirir.
    RequireApproval,
}

/// Kapı kararının ayrıntısı (audit/debug yüzeyi).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionPath {
    /// Doğrudan yazım: politik izin veya doğrulanmış kaynak.
    Direct,
    /// Pending kuyruğuna alındı: doğrulanmamış kaynak + RequireApproval.
    Staged,
}

/// Kapı üretimi yazma izni. **Constructor crate-içidir** — dış kod izin
/// taklit edemez; semantic yazım ancak kapıdan geçerek gerçekleşebilir.
#[derive(Debug, Clone, Copy)]
pub struct WriteGrant {
    /// İznin kökenini taşıyan özel alan; dışa kapalı.
    _granted_by: GateOrigin,
}

/// İznin kökeni (audit etiketi); crate-içi.
#[derive(Debug, Clone, Copy)]
pub(crate) enum GateOrigin {
    /// `Auto` politikasının anında onayı.
    Auto,
    /// Doğrulanmış kaynağın politika muafiyeti.
    VerifiedSource,
    /// Kullanıcı onayı (pending replay).
    Approved,
}

impl WriteGrant {
    /// Yalnız kapı bileşenleri izin basabilir (crate-içi).
    pub(crate) const fn new(origin: GateOrigin) -> Self {
        Self {
            _granted_by: origin,
        }
    }

    /// İznin audit etiketi ("auto" / "verified_source" / "approved").
    #[must_use]
    pub fn origin_label(&self) -> &'static str {
        match self._granted_by {
            GateOrigin::Auto => "auto",
            GateOrigin::VerifiedSource => "verified_source",
            GateOrigin::Approved => "approved",
        }
    }
}

/// Onay kapısı + pending kuyruğu. Paylaşımlı servis; tüm klonlar aynı
/// kuyruğu görür.
#[derive(Debug, Clone)]
pub struct ApprovalGate {
    policy: ApprovalPolicy,
    queue: std::sync::Arc<Mutex<VecDeque<PendingApproval>>>,
    counter: std::sync::Arc<std::sync::atomic::AtomicU64>,
    now: fn() -> i64,
}

/// Kuyruk kilidini poison'dan kurtararak alır: `VecDeque` üzerindeki
/// işlemler (push/remove) panik-güvenli midir ve kurtarılan durum
/// tutarlıdır (panik eden yazıcı yarım işlem bırakamaz).
fn lock_queue(
    queue: &Mutex<VecDeque<PendingApproval>>,
) -> std::sync::MutexGuard<'_, VecDeque<PendingApproval>> {
    queue
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl ApprovalGate {
    /// Politikayla kapı kurar.
    #[must_use]
    pub fn new(policy: ApprovalPolicy) -> Self {
        Self {
            policy,
            queue: std::sync::Arc::new(Mutex::new(VecDeque::new())),
            counter: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1)),
            now: crate::time::unix_millis,
        }
    }

    /// Aktif politika.
    #[must_use]
    pub const fn policy(&self) -> ApprovalPolicy {
        self.policy
    }

    /// Yazım kararı: izin bas ya da pending'e al.
    ///
    /// `tier`: yazım taslağının güven katmanı; `origin_label`: audit için
    /// kaynak türü.
    ///
    /// # Errors
    /// Kapı kendisi hata üretmez; döngüdeki [`MemResult`] tüketiciye
    /// ergonomik birleşim için tutulmuştur.
    pub fn decide(&self, tier: ConfidenceTier) -> MemResult<WriteDecision> {
        match self.policy {
            ApprovalPolicy::Auto => Ok(WriteDecision {
                grant: Some(WriteGrant::new(GateOrigin::Auto)),
                path: DecisionPath::Direct,
            }),
            ApprovalPolicy::RequireApproval => {
                if tier.is_verified_like() {
                    Ok(WriteDecision {
                        grant: Some(WriteGrant::new(GateOrigin::VerifiedSource)),
                        path: DecisionPath::Direct,
                    })
                } else {
                    Ok(WriteDecision {
                        grant: None,
                        path: DecisionPath::Staged,
                    })
                }
            }
        }
    }

    /// Pending kuyruğuna niyet ekler; kuyruk kimliği döner.
    pub fn stage(&self, intent: SemanticIntent, origin: crate::provenance::MemorySource) -> String {
        let id = self.next_id();
        let mut queue = lock_queue(&self.queue);
        queue.push_back(PendingApproval {
            id: id.clone(),
            intent,
            origin,
            staged_at: (self.now)(),
        });
        id
    }

    /// Pending kaydı onaylar: izin + niyet döner (replay yazımı bununla
    /// yapılır). Kimlik bilinmiyorsa `None`.
    pub fn approve(&self, id: &str) -> Option<(WriteGrant, PendingApproval)> {
        let mut queue = lock_queue(&self.queue);
        let position = queue.iter().position(|pending| pending.id == id)?;
        let pending = queue.remove(position)?;
        Some((WriteGrant::new(GateOrigin::Approved), pending))
    }

    /// Pending kaydı reddeder: kuyruktan düşer, yazım hiç oluşmaz.
    /// Kimlik bilinmiyorsa `None`.
    pub fn reject(&self, id: &str) -> Option<PendingApproval> {
        let mut queue = lock_queue(&self.queue);
        let position = queue.iter().position(|pending| pending.id == id)?;
        queue.remove(position)
    }

    /// Bekleyen onaylar (staged anı sırasıyla).
    #[must_use]
    pub fn pending(&self) -> Vec<PendingApproval> {
        let queue = lock_queue(&self.queue);
        queue.iter().cloned().collect()
    }

    /// Bekleyen onay sayısı.
    #[must_use]
    pub fn pending_count(&self) -> usize {
        lock_queue(&self.queue).len()
    }

    /// Sıradaki kuyruk kimliği (`pa-<sayaç>`).
    fn next_id(&self) -> String {
        let seq = self
            .counter
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        format!("pa-{seq}")
    }
}

/// [`ApprovalGate::decide`] çıktısı: izin varsa doğrudan yaz; yoksa stage.
#[derive(Debug, Clone, Copy)]
pub struct WriteDecision {
    /// İzin (`None` = pending kuyruğuna alındı).
    pub grant: Option<WriteGrant>,
    /// Karar yolu (audit).
    pub path: DecisionPath,
}

/// Periyodik decay task'ı için ticker aralığı önerisi.
///
/// V0: 5 dakika. Task gerçekte [`crate::engine::MemoryEngine::spawn_decay_task`]
/// içinde kurulur; bu sabit yalnızca dokümantasyon/varsayılan amaçlıdır.
#[must_use]
pub const fn suggested_decay_interval() -> Duration {
    Duration::from_secs(300)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::provenance::MemorySource;

    #[test]
    fn auto_policy_always_grants() {
        let gate = ApprovalGate::new(ApprovalPolicy::Auto);
        for tier in [
            ConfidenceTier::Hypothetical,
            ConfidenceTier::Inferred,
            ConfidenceTier::Observed,
            ConfidenceTier::Verified,
        ] {
            let decision = gate.decide(tier).unwrap();
            assert_eq!(decision.path, DecisionPath::Direct);
            assert!(decision.grant.is_some());
        }
        assert_eq!(gate.pending_count(), 0);
    }

    #[test]
    fn require_approval_stages_unverified_sources() {
        let gate = ApprovalGate::new(ApprovalPolicy::RequireApproval);

        let inference = gate.decide(ConfidenceTier::Inferred).unwrap();
        assert_eq!(inference.path, DecisionPath::Staged);
        assert!(inference.grant.is_none());

        let verified = gate.decide(ConfidenceTier::Verified).unwrap();
        assert_eq!(verified.path, DecisionPath::Direct);
        assert!(verified.grant.is_some());
    }

    #[test]
    fn approve_replays_and_reject_discards() {
        let gate = ApprovalGate::new(ApprovalPolicy::RequireApproval);
        let origin = MemorySource::AgentInference {
            model: "m".to_owned(),
        };
        let id = gate.stage(
            SemanticIntent::Fact {
                entity_kind: "person".to_owned(),
                entity_name: "ali".to_owned(),
                content: "X".to_owned(),
            },
            origin.clone(),
        );

        assert_eq!(gate.pending().len(), 1);

        // Reddis: kuyruk boşalır, yazım yok.
        assert!(gate.reject(&id).is_some());
        assert_eq!(gate.pending_count(), 0);
        assert!(gate.approve(&id).is_none(), "reddedilen onaylanamaz");

        // Onay: izin + niyet döner.
        let id2 = gate.stage(
            SemanticIntent::Entity {
                kind: "project".to_owned(),
                name: "hermes".to_owned(),
            },
            origin,
        );
        let (grant, pending) = gate.approve(&id2).unwrap();
        assert_eq!(pending.intent.summary(), "entity:project:hermes");
        assert_eq!(grant.origin_label(), "approved");
        assert_eq!(gate.pending_count(), 0);
    }

    #[test]
    fn unknown_ids_are_none() {
        let gate = ApprovalGate::new(ApprovalPolicy::RequireApproval);
        assert!(gate.approve("yok").is_none());
        assert!(gate.reject("yok").is_none());
    }
}
