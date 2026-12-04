//! Yürütme politikası: [`RiskClass`] → [`Decision`] matrisi ve üç güvenlik
//! kapısını (dosya allowlist, ağ egress, risk matrisi) birleştiren
//! [`PolicyEngine`].
//!
//! Karar matrisi (PLAN §5/§14 "varsayılan politika güvenli tutulur"):
//!
//! | RiskClass      | Karar                                    |
//! | -------------- | ---------------------------------------- |
//! | `ReadOnly`     | [`Decision::Allow`]                      |
//! | `Low`          | [`Decision::Allow`]                      |
//! | `Medium`       | [`MediumAction`] ile politikaya göre      |
//! | `High`         | [`Decision::RequireApproval`]            |
//! | `Critical`     | [`Decision::Deny`]                       |
//!
//! Not: tool katmanındaki onay seti/oturum onayları
//! `hermes-tools::policy::ApprovalPolicy`'de yaşar; bu crate *mekanizmayı*
//! (kapı + karar tipi) sağlar, tool oturum durumunu bilmez.

use hermes_core::RiskClass;

use crate::allowlist::FsAllowlist;
use crate::egress::NetworkEgress;

/// Güvenlik kapısının kararı.
///
/// [`Decision::Deny`] kalıcıdır (yeniden deneme anlamlı değildir);
/// [`Decision::RequireApproval`] onay akışına ([`crate::approval`]) düşer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Doğrudan çalıştır.
    Allow,
    /// Onay akışına sor; onay gelirse çalıştır.
    RequireApproval,
    /// Çalıştırma; model-dostu neden ekte.
    Deny {
        /// Ret nedeni (model sonuç gövdesine gider).
        reason: String,
    },
}

impl Decision {
    /// Audit/log için kısa etiket: `"allow" | "require_approval" | "deny"`.
    #[must_use]
    pub fn as_label(&self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::RequireApproval => "require_approval",
            Self::Deny { .. } => "deny",
        }
    }

    /// Karar izin mi?
    #[must_use]
    pub const fn is_allowed(&self) -> bool {
        matches!(self, Self::Allow)
    }
}

/// `Medium` risk sınıfının politikaya bağlı davranışı.
///
/// Güvenli varsayılan [`MediumAction::RequireApproval`]'dır (PLAN §14).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MediumAction {
    /// Orta riskli işlemler sessizce çalışır.
    Allow,
    /// Orta riskli işlemler onay akışına düşer (varsayılan).
    #[default]
    RequireApproval,
    /// Orta riskli işlemler tamamen reddedilir.
    Deny,
}

/// Risk sınıfı → karar matrisi. Saf, state'siz.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ExecutionPolicy {
    medium: MediumAction,
}

impl ExecutionPolicy {
    /// Varsayılan politika: `Medium` onaya düşer.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// `Medium` davranışını değiştirir.
    #[must_use]
    pub const fn with_medium(mut self, action: MediumAction) -> Self {
        self.medium = action;
        self
    }

    /// Risk sınıfına karar üretir.
    #[must_use]
    pub fn decide(&self, risk: RiskClass) -> Decision {
        match risk {
            RiskClass::ReadOnly | RiskClass::Low => Decision::Allow,
            RiskClass::Medium => match self.medium {
                MediumAction::Allow => Decision::Allow,
                MediumAction::RequireApproval => Decision::RequireApproval,
                MediumAction::Deny => Decision::Deny {
                    reason: "orta riskli işlem politika gereği reddedildi".to_owned(),
                },
            },
            RiskClass::High => Decision::RequireApproval,
            RiskClass::Critical => Decision::Deny {
                reason: "kritik riskli işlem reddedildi (otomatik çalıştırma yasak)".to_owned(),
            },
        }
    }
}

/// Üç güvenlik kapısını tek noktadan birleştiren politika motoru.
///
/// Tüketiciler (executor, plugin context) tek çağrıyla karar alır:
/// [`PolicyEngine::decide`] tüm geçerli boyutları değerlendirir; deny
/// her zaman RequireApproval'i, RequireApproval her zaman Allow'u bastırır.
#[derive(Debug, Clone, Default)]
pub struct PolicyEngine {
    fs: FsAllowlist,
    egress: NetworkEgress,
    execution: ExecutionPolicy,
}

impl PolicyEngine {
    /// Kapıları açıkça veren kurucu.
    #[must_use]
    pub fn new(fs: FsAllowlist, egress: NetworkEgress, execution: ExecutionPolicy) -> Self {
        Self {
            fs,
            egress,
            execution,
        }
    }

    /// Dosya allowlist'i.
    #[must_use]
    pub const fn fs(&self) -> &FsAllowlist {
        &self.fs
    }

    /// Ağ egress politikası.
    #[must_use]
    pub const fn egress(&self) -> &NetworkEgress {
        &self.egress
    }

    /// Risk matrisi.
    #[must_use]
    pub const fn execution(&self) -> &ExecutionPolicy {
        &self.execution
    }

    /// Yol kapısı: allowlist'te değilse deny.
    #[must_use]
    pub fn check_fs(&self, path: &str) -> Decision {
        self.fs.check(path)
    }

    /// Ağ kapısı: host egress politikasına göre.
    #[must_use]
    pub fn check_egress(&self, host: &str) -> Decision {
        self.egress.check_host(host)
    }

    /// Risk kapısı: statik matris.
    #[must_use]
    pub fn check_risk(&self, risk: RiskClass) -> Decision {
        self.execution.decide(risk)
    }

    /// Birleşik karar: tool adı + risk sınıfı + (opsiyonel) erişilecek yol
    /// ve/veya host.
    ///
    /// Öncelik: herhangi bir boyut [`Decision::Deny`] diyorsa ilk deny
    /// döner; aksi halde risk matrisinin kararı (Allow ya da
    /// RequireApproval) döner. Nedenler model-dostudur ve tool adını taşır.
    #[must_use]
    pub fn decide(
        &self,
        tool: &str,
        risk: RiskClass,
        fs_path: Option<&str>,
        egress_host: Option<&str>,
    ) -> Decision {
        if let Some(path) = fs_path {
            if let Decision::Deny { reason } = self.check_fs(path) {
                return Decision::Deny {
                    reason: format!("tool '{tool}': {reason}"),
                };
            }
        }
        if let Some(host) = egress_host {
            if let Decision::Deny { reason } = self.check_egress(host) {
                return Decision::Deny {
                    reason: format!("tool '{tool}': {reason}"),
                };
            }
        }
        self.check_risk(risk)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::egress::EgressDefault;

    fn engine(medium: MediumAction) -> PolicyEngine {
        PolicyEngine::new(
            FsAllowlist::from_patterns(["/data/**"]).unwrap(),
            NetworkEgress::new(["*.trusted.dev"], [], EgressDefault::Deny),
            ExecutionPolicy::new().with_medium(medium),
        )
    }

    #[test]
    fn decision_matrix_matches_plan() {
        let strict = ExecutionPolicy::new(); // Medium → RequireApproval
        assert_eq!(strict.decide(RiskClass::ReadOnly), Decision::Allow);
        assert_eq!(strict.decide(RiskClass::Low), Decision::Allow);
        assert_eq!(strict.decide(RiskClass::Medium), Decision::RequireApproval);
        assert_eq!(strict.decide(RiskClass::High), Decision::RequireApproval);
        assert!(matches!(
            strict.decide(RiskClass::Critical),
            Decision::Deny { .. }
        ));
    }

    #[test]
    fn medium_action_is_policy_driven() {
        let permissive = ExecutionPolicy::new().with_medium(MediumAction::Allow);
        assert_eq!(permissive.decide(RiskClass::Medium), Decision::Allow);

        let hard = ExecutionPolicy::new().with_medium(MediumAction::Deny);
        match hard.decide(RiskClass::Medium) {
            Decision::Deny { reason } => assert!(reason.contains("orta riskli")),
            other => panic!("Deny bekleniyordu, geldi: {other:?}"),
        }
        // Yüksek/kritik MediumAction'dan bağımsızdır.
        assert_eq!(hard.decide(RiskClass::High), Decision::RequireApproval);
        assert!(matches!(
            hard.decide(RiskClass::Critical),
            Decision::Deny { .. }
        ));
    }

    #[test]
    fn critical_is_never_silently_allowed() {
        for medium in [
            MediumAction::Allow,
            MediumAction::RequireApproval,
            MediumAction::Deny,
        ] {
            let policy = ExecutionPolicy::new().with_medium(medium);
            assert!(!policy.decide(RiskClass::Critical).is_allowed());
        }
    }

    #[test]
    fn engine_fs_and_egress_gates() {
        let e = engine(MediumAction::RequireApproval);
        assert_eq!(e.check_fs("/data/a.txt"), Decision::Allow);
        assert!(matches!(e.check_fs("/etc/passwd"), Decision::Deny { .. }));
        assert_eq!(e.check_egress("api.trusted.dev"), Decision::Allow);
        assert!(matches!(
            e.check_egress("api.untrusted.dev"),
            Decision::Deny { .. }
        ));
        assert_eq!(e.check_risk(RiskClass::High), Decision::RequireApproval);
    }

    #[test]
    fn combined_decide_prefers_deny_then_approval_then_allow() {
        let e = engine(MediumAction::RequireApproval);

        // Hepsi izinli → risk kapısının kararı (Medium → onay).
        assert_eq!(
            e.decide(
                "write_file",
                RiskClass::Medium,
                Some("/data/x"),
                Some("api.trusted.dev")
            ),
            Decision::RequireApproval
        );
        // FS deny → deny kazanır (risk onay istese bile).
        assert!(matches!(
            e.decide("read_file", RiskClass::ReadOnly, Some("/etc/shadow"), None),
            Decision::Deny { .. }
        ));
        // Egress deny → deny kazanır.
        assert!(matches!(
            e.decide("web_fetch", RiskClass::ReadOnly, None, Some("evil.io")),
            Decision::Deny { .. }
        ));
        // Risk deny → boyutlar izinli olsa bile deny.
        assert!(matches!(
            e.decide(
                "sudo",
                RiskClass::Critical,
                Some("/data/x"),
                Some("api.trusted.dev")
            ),
            Decision::Deny { .. }
        ));
        // Tamamen izinli senaryo (ReadOnly + izinli yol/host).
        assert_eq!(
            e.decide(
                "read_file",
                RiskClass::ReadOnly,
                Some("/data/x"),
                Some("api.trusted.dev")
            ),
            Decision::Allow
        );
    }

    #[test]
    fn decision_labels_and_helpers() {
        assert_eq!(Decision::Allow.as_label(), "allow");
        assert_eq!(Decision::RequireApproval.as_label(), "require_approval");
        assert_eq!(Decision::Deny { reason: "x".into() }.as_label(), "deny");
        assert!(Decision::Allow.is_allowed());
        assert!(!Decision::RequireApproval.is_allowed());
        assert!(!Decision::Deny { reason: "x".into() }.is_allowed());
    }
}
