//! Tablo-güdümlü onay politikası (docs/05 §7'nin Phase 1 alt kümesi).
//!
//! Karar fonksiyonu saftır: kalıcı engel listesi (deny) dışında hiçbir state
//! tutmaz; oturum/kalıcı onaylar [`ApprovedSet`]'te yaşar ve `decide`'e
//! parametre olarak girer. Parity: `approval/floors.py` (kalıcı allowlist ve
//! kullanıcı deny kuralı) + statik risk tablosu.

use std::collections::HashMap;

use hermes_core::{RiskClass, ToolDefinition};
use serde_json::Value;

/// Politika kararı.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Doğrudan çalıştır.
    Allow,
    /// [`crate::executor::ApprovalSink`] üzerinden onay iste.
    RequireApproval,
    /// Çalıştırma; model-dostu neden ektedir.
    Deny {
        /// Ret nedeni (model sonuç gövdesine gider).
        reason: String,
    },
}

/// Oturum ve kalıcı onay kayıtları.
///
/// Parity: `session_approved` seti + kalıcı allowlist. Kalıcı kayıtlar
/// tenant/profil bazlı kabul edilir; burada sadece isim kümesi taşınır.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApprovedSet {
    session: std::collections::HashSet<String>,
    permanent: std::collections::HashSet<String>,
}

impl ApprovedSet {
    /// Boş küme.
    pub fn new() -> Self {
        Self::default()
    }

    /// Bu oturum için onay kaydet (tur sonunda sıfırlanabilir).
    pub fn approve_session(&mut self, tool: &str) {
        self.session.insert(tool.to_owned());
    }

    /// Kalıcı allowlist'e ekle.
    pub fn approve_permanent(&mut self, tool: &str) {
        self.permanent.insert(tool.to_owned());
    }

    /// Tool oturumda onaylı mı?
    pub fn is_session_approved(&self, tool: &str) -> bool {
        self.session.contains(tool)
    }

    /// Tool kalıcı allowlist'te mi?
    pub fn is_permanently_approved(&self, tool: &str) -> bool {
        self.permanent.contains(tool)
    }

    /// Tool her iki yoldan biriyle onaylı mı?
    pub fn is_approved(&self, tool: &str) -> bool {
        self.is_session_approved(tool) || self.is_permanently_approved(tool)
    }
}

/// Statik risk tablosuna göre karar üreten politika motoru.
///
/// Karar sırası (docs/05-tool-engine.md briefing kuralları):
/// 1. deny listesindeki tool → [`Decision::Deny`] (parity: kullanıcı deny kuralı)
/// 2. `Critical` → **her zaman** [`Decision::RequireApproval`]; onay seti
///    Critical'ı asla bypass etmez
/// 3. `ReadOnly` → [`Decision::Allow`]
/// 4. `Medium` + `read_only=true` → [`Decision::Allow`]
/// 5. onay setinde (oturum veya kalıcı) → [`Decision::Allow`]
/// 6. diğer tüm durumlar → [`Decision::RequireApproval`]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApprovalPolicy {
    /// Kalıcı olarak engellenen tool'lar ve nedenleri.
    denied_tools: HashMap<String, String>,
}

impl ApprovalPolicy {
    /// Varsayılan politika (deny listesi boş).
    pub fn new() -> Self {
        Self::default()
    }

    /// Tool'u kalıcı olarak engeller (operatör deny kuralı).
    pub fn deny_tool(&mut self, tool: &str, reason: impl Into<String>) {
        self.denied_tools.insert(tool.to_owned(), reason.into());
    }

    /// Tool deny listesinde mi?
    pub fn is_denied(&self, tool: &str) -> bool {
        self.denied_tools.contains_key(tool)
    }

    /// Tek karar noktası — saf, yan etkisiz.
    ///
    /// `_input` Phase 1'de kullanılmaz: içerik temelli dinamik risk
    /// yükseltme (terminal komut taraması, yol analizi) Phase 2'de
    /// `PolicyEngine` sözleşmesiyle gelir; parametre sözleşmenin parçası
    /// olarak tutulmuştur.
    pub fn decide(&self, def: &ToolDefinition, _input: &Value, approved: &ApprovedSet) -> Decision {
        if let Some(reason) = self.denied_tools.get(def.name.as_str()) {
            return Decision::Deny {
                reason: reason.clone(),
            };
        }

        match def.risk {
            // Critical asla sessizce geçmez (onay seti dahil).
            RiskClass::Critical => return Decision::RequireApproval,
            RiskClass::ReadOnly => return Decision::Allow,
            RiskClass::Medium if def.read_only => return Decision::Allow,
            RiskClass::Low | RiskClass::Medium | RiskClass::High => {}
        }

        if approved.is_approved(def.name.as_str()) {
            return Decision::Allow;
        }
        Decision::RequireApproval
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    fn def(name: &str, risk: RiskClass, read_only: bool) -> ToolDefinition {
        ToolDefinition {
            name: name.to_owned(),
            description: "test".to_owned(),
            parameters: json!({"type": "object"}),
            category: hermes_core::ToolCategory::System,
            risk,
            read_only,
            max_result_chars: 100,
            default_timeout: Some(Duration::from_secs(5)),
        }
    }

    #[test]
    fn decision_table_matches_briefing() {
        let policy = ApprovalPolicy::new();
        let empty = ApprovedSet::new();
        let input = json!({});

        // ReadOnly → Allow
        assert_eq!(
            policy.decide(&def("r", RiskClass::ReadOnly, true), &input, &empty),
            Decision::Allow
        );
        // Medium + read_only → Allow
        assert_eq!(
            policy.decide(&def("w", RiskClass::Medium, true), &input, &empty),
            Decision::Allow
        );
        // Critical → her zaman RequireApproval
        assert_eq!(
            policy.decide(&def("c", RiskClass::Critical, false), &input, &empty),
            Decision::RequireApproval
        );
        assert_eq!(
            policy.decide(&def("c", RiskClass::Critical, true), &input, &empty),
            Decision::RequireApproval
        );
        // Diğerleri → RequireApproval (Low, Medium yazma, High)
        assert_eq!(
            policy.decide(&def("l", RiskClass::Low, true), &input, &empty),
            Decision::RequireApproval
        );
        assert_eq!(
            policy.decide(&def("l", RiskClass::Low, false), &input, &empty),
            Decision::RequireApproval
        );
        assert_eq!(
            policy.decide(&def("m", RiskClass::Medium, false), &input, &empty),
            Decision::RequireApproval
        );
        assert_eq!(
            policy.decide(&def("h", RiskClass::High, false), &input, &empty),
            Decision::RequireApproval
        );
        assert_eq!(
            policy.decide(&def("h", RiskClass::High, true), &input, &empty),
            Decision::RequireApproval
        );
    }

    #[test]
    fn approved_set_unlocks_require_approval_but_not_critical() {
        let policy = ApprovalPolicy::new();
        let input = json!({});
        let mut approved = ApprovedSet::new();
        approved.approve_session("terminal");
        approved.approve_permanent("deploy");

        // Onaylı High → Allow
        assert_eq!(
            policy.decide(&def("terminal", RiskClass::High, false), &input, &approved),
            Decision::Allow
        );
        // Onaylı Low → Allow
        assert_eq!(
            policy.decide(&def("deploy", RiskClass::Low, false), &input, &approved),
            Decision::Allow
        );
        // Onaylı olsa bile Critical → RequireApproval
        let mut crit = ApprovedSet::new();
        crit.approve_session("critical_tool");
        crit.approve_permanent("critical_tool");
        assert_eq!(
            policy.decide(
                &def("critical_tool", RiskClass::Critical, false),
                &input,
                &crit
            ),
            Decision::RequireApproval
        );
        // Onaysız tool → RequireApproval
        assert_eq!(
            policy.decide(&def("other", RiskClass::High, false), &input, &approved),
            Decision::RequireApproval
        );
    }

    #[test]
    fn deny_list_wins_over_everything() {
        let mut policy = ApprovalPolicy::new();
        policy.deny_tool("risky", "operatör kararı");
        let empty = ApprovedSet::new();
        let input = json!({});

        let expected = Decision::Deny {
            reason: "operatör kararı".to_owned(),
        };
        assert_eq!(
            policy.decide(&def("risky", RiskClass::ReadOnly, true), &input, &empty),
            expected
        );
        assert_eq!(
            policy.decide(&def("risky", RiskClass::Critical, false), &input, &empty),
            expected
        );
        assert!(policy.is_denied("risky"));
        assert!(!policy.is_denied("benign"));

        let mut approved = ApprovedSet::new();
        approved.approve_permanent("risky");
        assert_eq!(
            policy.decide(&def("risky", RiskClass::Low, false), &input, &approved),
            expected
        );
    }

    #[test]
    fn approved_set_membership_queries() {
        let mut set = ApprovedSet::new();
        set.approve_session("a");
        set.approve_permanent("b");
        assert!(set.is_session_approved("a"));
        assert!(!set.is_permanently_approved("a"));
        assert!(set.is_permanently_approved("b"));
        assert!(set.is_approved("a"));
        assert!(!set.is_approved("c"));
    }
}
