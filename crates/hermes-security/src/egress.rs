//! Ağ çıkışı (egress) politikası: host allowlist/denylist + wildcard.
//!
//! Kurallar (öncelik sırasıyla):
//!
//! 1. **Deny listesi her zaman kazanır** — allow'da olsa bile reddedilir.
//! 2. Allow listesinde eşleşme → izinli.
//! 3. Ne allow ne deny → [`EgressDefault`] kararı (güvenli varsayılan: deny).
//!
//! Desteklenen desen biçimleri (büyük/küçük harf duyarsız):
//!
//! - `api.example.com` — yalnızca birebir host.
//! - `*.example.com` — alt etki alanları (`a.example.com`,
//!   `x.y.example.com`); **çıplak** `example.com` dahil değildir.
//! - `*` — tüm host'lar (açıkça "hepsine izin/reddet" demek için).
//!
//! Bu katman yalnızca host adına bakar; port/şema/yol denetimi
//! çağıranın (ör. `hermes-plugins::remote`) sorumluluğudur.

use serde::Serialize;

use crate::policy::Decision;

/// Allow/deny dışındaki host'lar için varsayılan karar.
///
/// Varsayılan türev [`EgressDefault::Deny`]'dir (güvenli başlangıç).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub enum EgressDefault {
    /// Listelerde olmayan host'lara izin ver (açık mod).
    Allow,
    /// Listelerde olmayan host'ları reddet (güvenli varsayılan).
    #[default]
    Deny,
}

/// Ağ çıkışı politikası: host allowlist + denylist + varsayılan davranış.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct NetworkEgress {
    allow: Vec<String>,
    deny: Vec<String>,
    default: EgressDefault,
}

impl NetworkEgress {
    /// Yeni politika: allow/deny desenleri + listede olmayan host'lar için
    /// varsayılan karar.
    #[must_use]
    pub fn new<I, I2, S>(allow: I, deny: I2, default: EgressDefault) -> Self
    where
        I: IntoIterator<Item = S>,
        I2: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        Self {
            allow: allow.into_iter().map(|s| s.as_ref().to_owned()).collect(),
            deny: deny.into_iter().map(|s| s.as_ref().to_owned()).collect(),
            default,
        }
    }

    /// Tam kapalı politika: hiçbir host'a izin verilmez.
    #[must_use]
    pub fn deny_all() -> Self {
        Self {
            allow: Vec::new(),
            deny: Vec::new(),
            default: EgressDefault::Deny,
        }
    }

    /// Tam açık politika: `*` deseniyle tüm host'lar allow edilir
    /// (deny listesi yine de kazanır; liste dışına düşecek host kalmaz).
    #[must_use]
    pub fn allow_all() -> Self {
        Self {
            allow: vec!["*".to_owned()],
            deny: Vec::new(),
            default: EgressDefault::Allow,
        }
    }

    /// Allow desenleri (tanılama için).
    #[must_use]
    pub fn allow_patterns(&self) -> &[String] {
        &self.allow
    }

    /// Deny desenleri (tanılama için).
    #[must_use]
    pub fn deny_patterns(&self) -> &[String] {
        &self.deny
    }

    /// Host için karar. Deny listesi her zaman Allow'u bastırır.
    #[must_use]
    pub fn check_host(&self, host: &str) -> Decision {
        let host = host.trim().to_ascii_lowercase();
        if host.is_empty() {
            return Decision::Deny {
                reason: "boş host adı reddedildi".to_owned(),
            };
        }
        if self.deny.iter().any(|p| host_matches(p, &host)) {
            return Decision::Deny {
                reason: format!("host deny listesinde: {host}"),
            };
        }
        if self.allow.iter().any(|p| host_matches(p, &host)) {
            return Decision::Allow;
        }
        match self.default {
            EgressDefault::Allow => Decision::Allow,
            EgressDefault::Deny => Decision::Deny {
                reason: format!("host egress allowlist dışında: {host}"),
            },
        }
    }
}

/// Desen-host eşlemesi: `*` hepsi; `*.suffix` alt etki alanı soneki;
/// diğerleri birebir (büyük/küçük harf duyarsız).
fn host_matches(pattern: &str, host: &str) -> bool {
    let pattern = pattern.trim().to_ascii_lowercase();
    if pattern.is_empty() {
        return false;
    }
    if pattern == "*" {
        return true;
    }
    if let Some(suffix) = pattern.strip_prefix("*.") {
        // "*.example.com" → host ".example.com" ile bitmeli; çıplak
        // "example.com" eşleşmez.
        let dotted = format!(".{suffix}");
        return host.len() > dotted.len() && host.ends_with(&dotted);
    }
    pattern == host
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn egress(allow: &[&str], deny: &[&str], default: EgressDefault) -> NetworkEgress {
        NetworkEgress::new(allow.iter().copied(), deny.iter().copied(), default)
    }

    #[test]
    fn exact_allow_with_default_deny() {
        let net = egress(&["api.example.com"], &[], EgressDefault::Deny);
        assert_eq!(net.check_host("api.example.com"), Decision::Allow);
        assert!(matches!(
            net.check_host("other.example.com"),
            Decision::Deny { .. }
        ));
        // Büyük/küçük harf duyarsız.
        assert_eq!(net.check_host("API.EXAMPLE.COM"), Decision::Allow);
    }

    #[test]
    fn wildcard_matches_subdomains_but_not_bare_domain() {
        let net = egress(&["*.example.com"], &[], EgressDefault::Deny);
        assert_eq!(net.check_host("a.example.com"), Decision::Allow);
        // Çok seviyeli alt etki alanları da sonekle eşleşir.
        assert_eq!(net.check_host("x.y.example.com"), Decision::Allow);
        assert!(matches!(
            net.check_host("example.com"),
            Decision::Deny { .. }
        ));
        assert!(matches!(
            net.check_host("evilexample.com"),
            Decision::Deny { .. }
        ));
    }

    #[test]
    fn deny_list_beats_allow_list() {
        let net = egress(
            &["*.example.com"],
            &["evil.example.com"],
            EgressDefault::Allow,
        );
        assert_eq!(net.check_host("good.example.com"), Decision::Allow);
        match net.check_host("evil.example.com") {
            Decision::Deny { reason } => assert!(reason.contains("deny listesinde")),
            other => panic!("Deny bekleniyordu, geldi: {other:?}"),
        }
        // Default Allow olsa bile deny dışındaki… bu host default'a düşer:
        assert_eq!(net.check_host("unknown.dev"), Decision::Allow);
    }

    #[test]
    fn default_stances_apply_to_unlisted_hosts() {
        let open = egress(&[], &[], EgressDefault::Allow);
        assert_eq!(open.check_host("anything.dev"), Decision::Allow);

        let closed = egress(&[], &[], EgressDefault::Deny);
        assert!(matches!(
            closed.check_host("anything.dev"),
            Decision::Deny { .. }
        ));
        // Reason, allowlist dışı olduğunu açıkça söyler.
        match closed.check_host("anything.dev") {
            Decision::Deny { reason } => assert!(reason.contains("allowlist dışında")),
            other => panic!("Deny bekleniyordu, geldi: {other:?}"),
        }
    }

    #[test]
    fn star_pattern_and_blank_hosts() {
        let net = egress(&["*"], &[], EgressDefault::Deny);
        assert_eq!(net.check_host("herhangi.host"), Decision::Allow);

        let denied = NetworkEgress::deny_all();
        assert!(matches!(
            denied.check_host("example.com"),
            Decision::Deny { .. }
        ));
        assert!(matches!(denied.check_host(""), Decision::Deny { .. }));
        assert!(matches!(denied.check_host("   "), Decision::Deny { .. }));

        let open = NetworkEgress::allow_all();
        assert_eq!(open.check_host("example.com"), Decision::Allow);
        assert_eq!(open.allow_patterns(), ["*"]);
        assert!(open.deny_patterns().is_empty());
    }

    #[test]
    fn patterns_are_reported_for_diagnostics() {
        let net = egress(&["a.dev"], &["b.dev"], EgressDefault::Deny);
        assert_eq!(net.allow_patterns(), ["a.dev"]);
        assert_eq!(net.deny_patterns(), ["b.dev"]);
        let json = serde_json::to_string(&net).unwrap();
        assert!(json.contains("default"));
    }
}
