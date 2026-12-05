//! Ağ çıkış (egress) kapısı: tool'ların hangi ana bilgisayarlara bağlanabileceğini
//! kararlaştıran minimal trait (docs/05-tool-engine.md §8.3 "Network egress policy"
//! sözleşmesinin crate-yerel karşılığı).
//!
//! **Entegrasyon notu (hermes-security WIP):** eksiksiz `EgressPolicy`
//! (`default: Deny` + domain-suffix/CIDR/port `HostRule` tablosu) PLAN §14 ve
//! docs/05 §8.3 uyarınca `hermes-security` crate'inde yaşayacaktır. O crate
//! Phase 2 başında WIP olduğu için bu crate **çapraz bağımlılık kurulamaz**;
//! burada yalnızca sözleşmenin çekirdek satırı ([`EgressGate::allow_host`])
//! crate-yerel tanımlanır. `hermes-security` oturduğunda bu trait'in
//! implementasyonu oradaki `EgressPolicy`'ye delege edilecek ve trait ya
//! re-export'a dönüşecek ya da silinip çağrı noktaları güncellenecektir —
//! arama noktaları yalnızca [`crate::fetch`], [`crate::search`] ve
//! [`crate::crawl`] modüllerinde toplanmıştır.
//!
//! Kural: **varsayılan kapalı** ([`DenyAllGate`]); en az bir açık kapı
//! yapılandırılmadan web tool'ları hiçbir ana bilgisayara bağlanamaz.

use std::collections::HashSet;

/// Bir ana bilgisayarın ağ çıkışına izin verilip verilmediğini kararlaştırır.
///
/// `host` tam nitelikli ana bilgisayar adıdır (port/şema içermez; IP adresi de
/// olabilir). Uygulamalar sticky olmamalıdır: aynı `host` için kararlar
/// tutarlı olmalıdır (cache/allowlist okunur, yazar saf kalır).
pub trait EgressGate: Send + Sync {
    /// Bu ana bilgisayara çıkış yapılabiliyor mu?
    fn allow_host(&self, host: &str) -> bool;
}

/// Her ana bilgisayarı reddeden kapı — güvenli varsayılan.
#[derive(Debug, Clone, Copy, Default)]
pub struct DenyAllGate;

impl EgressGate for DenyAllGate {
    fn allow_host(&self, _host: &str) -> bool {
        false
    }
}

/// Her ana bilgisayara izin veren kapı — yalnızca operatörün açıkça
/// yapılandırdığı geliştirme/test senaryoları için; üretimde kullanmayın.
#[derive(Debug, Clone, Copy, Default)]
pub struct AllowAllGate;

impl EgressGate for AllowAllGate {
    fn allow_host(&self, _host: &str) -> bool {
        true
    }
}

/// Sabit bir etki alanı kümesine izin veren kapı.
///
/// Eşleşme kuralları:
/// - Tam eşleşme: `example.org == example.org`.
/// - Alt etki alanı: `docs.example.org` → `example.org` izinlidir (nokta
///   sınırlı sonek eşleşmesi; `notexample.org` **eşleşmez**).
/// - Karşılaştırma ASCII büyük/küçük harf duyarsızdır.
#[derive(Debug, Clone)]
pub struct DomainGate {
    allowed: HashSet<String>,
}

impl DomainGate {
    /// Verilen etki alanlarıyla kapı kurar; boş küme = hepsi reddedilir.
    pub fn new(domains: impl IntoIterator<Item = impl AsRef<str>>) -> Self {
        Self {
            allowed: domains
                .into_iter()
                .map(|d| d.as_ref().trim().to_ascii_lowercase())
                .filter(|d| !d.is_empty())
                .collect(),
        }
    }
}

impl EgressGate for DomainGate {
    fn allow_host(&self, host: &str) -> bool {
        let host = host.trim().to_ascii_lowercase();
        if host.is_empty() {
            return false;
        }
        if self.allowed.contains(&host) {
            return true;
        }
        // Alt etki alanı: "docs.example.org" için "example.org" soneki
        // nokta sınırıyla eşleşmelidir.
        self.allowed
            .iter()
            .any(|root| host.ends_with(root) && host.len() > root.len() && {
                let boundary = host.len() - root.len();
                host.as_bytes()[boundary - 1] == b'.'
            })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn deny_all_rejects_every_host() {
        assert!(!DenyAllGate.allow_host("example.org"));
        assert!(!DenyAllGate.allow_host("127.0.0.1"));
    }

    #[test]
    fn allow_all_permits_every_host() {
        assert!(AllowAllGate.allow_host("example.org"));
    }

    #[test]
    fn domain_gate_matches_exact_and_suffix() {
        let gate = DomainGate::new(["Example.ORG", "docs.local"]);
        assert!(gate.allow_host("example.org"));
        assert!(gate.allow_host("EXAMPLE.ORG"));
        assert!(gate.allow_host("www.example.org"));
        assert!(gate.allow_host("docs.local"));
        assert!(!gate.allow_host("notexample.org"));
        assert!(!gate.allow_host("example.org.evil.test"));
        assert!(!gate.allow_host(""));
    }

    #[test]
    fn empty_domain_gate_denies() {
        let gate = DomainGate::new(Vec::<String>::new());
        assert!(!gate.allow_host("example.org"));
    }
}
