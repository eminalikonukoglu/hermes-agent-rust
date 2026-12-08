//! Kaynak kotaları: CPU/bellek/çıktı/token/arayan sınırları ve enforce
//! yardımcıları.
//!
//! [`ResourceQuotas`] **tanım**, [`QuotaState`] **durum**, [`QuotaDecision`]
//! **karar**dır. Kotalar tool executor'ları ve plugin host'ları tarafından
//! şu biçimde uygulanır:
//!
//! - `max_calls_per_min` → [`ResourceQuotas::check_call`] (kayan 60 s
//!   pencere; çağrı öncesi).
//! - `max_output_bytes` → [`ResourceQuotas::check_output`] (çağrı
//!   başına/toplam çıktı birikimi).
//! - `max_tokens` → [`ResourceQuotas::check_tokens`] (turn/bağlam başına
//!   token birikimi; PLAN §14 "token quotas" satırının karşılığı).
//! - `max_cpu_secs` → [`ResourceQuotas::check_cpu`] (ölçülen süreyle
//!   karşılaştırma; gerçek CPU sayacı OS kaynaklı izlemede Phase 4).
//! - `max_mem_mb` → süreç bazlı izlemeye danışma limiti; enforce
//!   ([`ResourceQuotas::mem_budget_bytes`]) dış bellek ölçerlerle birlikte
//!   kullanılır.
//!
//! Tüm birikimli kotaların ortak değişmezi: **ret, birikimi değiştirmez**
//! (ret edilen hak tüketmez) ve karar model-dostu ayrıntı taşır.

use std::collections::VecDeque;
use std::time::Duration;

use serde::Serialize;

/// Kaynak kotası türleri (karar mesajlarında adıyla görünür).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum QuotaKind {
    /// CPU saniye bütçesi.
    CpuSeconds,
    /// Bellek MB bütçesi.
    MemoryMb,
    /// Çıktı baytı bütçesi.
    OutputBytes,
    /// Turn/bağlam token bütçesi.
    Tokens,
    /// Dakikada çağrı sayısı.
    CallsPerMinute,
}

impl QuotaKind {
    /// Türkçe etiket (hata mesajları için).
    #[must_use]
    pub fn as_label(self) -> &'static str {
        match self {
            Self::CpuSeconds => "cpu_saniye",
            Self::MemoryMb => "bellek_mb",
            Self::OutputBytes => "cikti_bayt",
            Self::Tokens => "token",
            Self::CallsPerMinute => "cagri_dakika",
        }
    }
}

/// Kota tanımı. [`ResourceQuotas::default`] üretim için makul güvenli
/// başlangıç değerleri taşır.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ResourceQuotas {
    /// Tek çağrı/turn için CPU bütçesi (saniye).
    pub max_cpu_secs: u64,
    /// Süreç/çağrı için bellek üst sınırı (MB).
    pub max_mem_mb: u64,
    /// Tek çağrının üretebileceği en fazla çıktı (bayt, kümülatif).
    pub max_output_bytes: u64,
    /// Turn/bağlam için token bütçesi (kümülatif).
    ///
    /// Varsayılan 1_000_000: normal turn'leri rahat kaldıran ama kaçak
    /// döngüyü sınırlayan runaway korumasıdır (PLAN §14 "token quotas").
    pub max_tokens: u64,
    /// Kayan 60 saniyelik pencerede en fazla çağrı sayısı.
    pub max_calls_per_min: u32,
}

impl Default for ResourceQuotas {
    fn default() -> Self {
        Self {
            max_cpu_secs: 30,
            max_mem_mb: 512,
            max_output_bytes: 1024 * 1024,
            max_tokens: 1_000_000,
            max_calls_per_min: 60,
        }
    }
}

impl ResourceQuotas {
    /// CPU bütçesinin süre karşılığı.
    #[must_use]
    pub const fn cpu_budget(&self) -> Duration {
        Duration::from_secs(self.max_cpu_secs)
    }

    /// Bellek bütçesinin bayt karşılığı.
    #[must_use]
    pub const fn mem_budget_bytes(&self) -> u64 {
        self.max_mem_mb.saturating_mul(1024 * 1024)
    }

    /// Çağrı kotasını denetler ve (izin varsa) kaydeder.
    ///
    /// [`QuotaDecision::Allowed`] dönerse çağrı pencereye yazılmıştır;
    /// aşımda pencere **değişmez** (ret edilen çağrı hak tüketmez).
    pub fn check_call(&self, state: &mut QuotaState, now: std::time::Instant) -> QuotaDecision {
        state.trim_window(now);
        let cap = usize::try_from(self.max_calls_per_min).unwrap_or(usize::MAX);
        if state.call_window.len() >= cap {
            return QuotaDecision::Exceeded {
                quota: QuotaKind::CallsPerMinute,
                detail: format!(
                    "dakikada en fazla {} çağrı; pencerede {} çağrı var",
                    self.max_calls_per_min,
                    state.call_window.len()
                ),
            };
        }
        state.call_window.push_back(now);
        QuotaDecision::Allowed
    }

    /// Çıktı bütçesini denetler ve (izin varsa) biriktirir.
    ///
    /// Kümülatiftir: toplam `state.output_bytes + bytes` sınırı aşarsa
    /// ret. Ret durumunda birikim değişmez.
    pub fn check_output(&self, state: &mut QuotaState, bytes: u64) -> QuotaDecision {
        let projected = state.output_bytes.saturating_add(bytes);
        if projected > self.max_output_bytes {
            return QuotaDecision::Exceeded {
                quota: QuotaKind::OutputBytes,
                detail: format!(
                    "çıktı bütçesi {max} bayt; {projected} bayt olurdu",
                    max = self.max_output_bytes
                ),
            };
        }
        state.output_bytes = projected;
        QuotaDecision::Allowed
    }

    /// Token bütçesini denetler ve (izin varsa) biriktirir.
    ///
    /// Kümülatiftir (turn/bağlam başına): toplam `state.tokens_used +
    /// tokens` sınırı aşarsa ret. Ret durumunda birikim değişmez — ret
    /// edilen token hakkı tüketilmez.
    pub fn check_tokens(&self, state: &mut QuotaState, tokens: u64) -> QuotaDecision {
        let projected = state.tokens_used.saturating_add(tokens);
        if projected > self.max_tokens {
            return QuotaDecision::Exceeded {
                quota: QuotaKind::Tokens,
                detail: format!(
                    "token bütçesi {max}; {projected} token olurdu",
                    max = self.max_tokens
                ),
            };
        }
        state.tokens_used = projected;
        QuotaDecision::Allowed
    }

    /// Ölçülen süreyi CPU bütçesiyle karşılaştırır.
    #[must_use]
    pub fn check_cpu(&self, elapsed: Duration) -> QuotaDecision {
        if elapsed > self.cpu_budget() {
            return QuotaDecision::Exceeded {
                quota: QuotaKind::CpuSeconds,
                detail: format!(
                    "CPU bütçesi {} sn; ölçülen {:.1} sn",
                    self.max_cpu_secs,
                    elapsed.as_secs_f32()
                ),
            };
        }
        QuotaDecision::Allowed
    }
}

/// Kota izleme durumu: çağrı penceresi + çıktı/token birikimi.
#[derive(Debug, Clone, Default)]
pub struct QuotaState {
    /// Son çağrıların zaman damgaları (kayan pencere).
    pub call_window: VecDeque<std::time::Instant>,
    /// Bu kez/bağlam için biriken çıktı baytı.
    pub output_bytes: u64,
    /// Bu turn/bağlam için biriken token sayısı.
    pub tokens_used: u64,
}

impl QuotaState {
    /// Boş durum.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Penceredeki süresi dolmuş çağrı kayıtlarını atar.
    fn trim_window(&mut self, now: std::time::Instant) {
        while let Some(&oldest) = self.call_window.front() {
            if now.duration_since(oldest) >= Duration::from_secs(60) {
                self.call_window.pop_front();
            } else {
                break;
            }
        }
    }
}

/// Kota kararı.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuotaDecision {
    /// Kota uygun; işlem (ve kayıt) yapıldı.
    Allowed,
    /// Kota aşıldı; işlem yapılmadı.
    Exceeded {
        /// Hangi kota aştı.
        quota: QuotaKind,
        /// Model-dostu ayrıntı.
        detail: String,
    },
}

impl QuotaDecision {
    /// Karar izin mi?
    #[must_use]
    pub const fn is_allowed(&self) -> bool {
        matches!(self, Self::Allowed)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::time::Instant;

    use super::*;

    fn quotas(calls: u32, output: u64, cpu: u64) -> ResourceQuotas {
        ResourceQuotas {
            max_calls_per_min: calls,
            max_output_bytes: output,
            max_cpu_secs: cpu,
            max_tokens: 1_000_000,
            max_mem_mb: 512,
        }
    }

    fn quotas_with_tokens(calls: u32, output: u64, cpu: u64, tokens: u64) -> ResourceQuotas {
        ResourceQuotas {
            max_tokens: tokens,
            ..quotas(calls, output, cpu)
        }
    }

    #[test]
    fn defaults_are_conservative() {
        let q = ResourceQuotas::default();
        assert_eq!(q.max_cpu_secs, 30);
        assert_eq!(q.max_mem_mb, 512);
        assert_eq!(q.max_output_bytes, 1024 * 1024);
        assert_eq!(q.max_calls_per_min, 60);
        assert_eq!(q.cpu_budget(), Duration::from_secs(30));
        assert_eq!(q.mem_budget_bytes(), 512 * 1024 * 1024);
    }

    #[test]
    fn rate_limit_allows_up_to_cap_then_denies() {
        let q = quotas(3, 1_000, 10);
        let mut state = QuotaState::new();
        let t0 = Instant::now();

        assert!(q.check_call(&mut state, t0).is_allowed());
        assert!(q.check_call(&mut state, t0).is_allowed());
        assert!(q.check_call(&mut state, t0).is_allowed());

        let denied = q.check_call(&mut state, t0);
        match denied {
            QuotaDecision::Exceeded { quota, detail } => {
                assert_eq!(quota, QuotaKind::CallsPerMinute);
                assert!(detail.contains("en fazla 3"));
            }
            other => panic!("Exceeded bekleniyordu, geldi: {other:?}"),
        }
        // Ret edilen çağrı hak tüketmez; pencere hâlâ 3.
        assert_eq!(state.call_window.len(), 3);
    }

    #[test]
    fn rate_limit_window_slides_over_time() {
        let q = quotas(2, 1_000, 10);
        let mut state = QuotaState::new();
        let t0 = Instant::now();
        let later = t0 + Duration::from_secs(61);

        assert!(q.check_call(&mut state, t0).is_allowed());
        assert!(q.check_call(&mut state, t0).is_allowed());
        assert!(!q.check_call(&mut state, t0).is_allowed());

        // 61 sn sonra eskiler pencere dışına düşer → tekrar izin.
        assert!(q.check_call(&mut state, later).is_allowed());
    }

    #[test]
    fn output_quota_is_cumulative() {
        let q = quotas(10, 100, 10);
        let mut state = QuotaState::new();

        assert!(q.check_output(&mut state, 60).is_allowed());
        assert!(q.check_output(&mut state, 40).is_allowed());
        assert_eq!(state.output_bytes, 100);

        let denied = q.check_output(&mut state, 1);
        match denied {
            QuotaDecision::Exceeded { quota, detail } => {
                assert_eq!(quota, QuotaKind::OutputBytes);
                assert!(detail.contains("101"), "ayrıntı: {detail}");
            }
            other => panic!("Exceeded bekleniyordu, geldi: {other:?}"),
        }
        // Ret birikimi değiştirmez.
        assert_eq!(state.output_bytes, 100);
    }

    #[test]
    fn cpu_quota_compares_measured_time() {
        let q = quotas(10, 1_000, 5);
        assert!(q.check_cpu(Duration::from_secs(4)).is_allowed());
        assert!(q.check_cpu(Duration::from_secs(5)).is_allowed()); // sınırda izin
        match q.check_cpu(Duration::from_secs(6)) {
            QuotaDecision::Exceeded { quota, detail } => {
                assert_eq!(quota, QuotaKind::CpuSeconds);
                assert!(detail.contains("6.0"));
            }
            other => panic!("Exceeded bekleniyordu, geldi: {other:?}"),
        }
    }

    #[test]
    fn quota_kind_labels_and_serialization() {
        assert_eq!(QuotaKind::MemoryMb.as_label(), "bellek_mb");
        let json = serde_json::to_string(&ResourceQuotas::default()).unwrap();
        assert!(json.contains("max_calls_per_min"));
        assert!(json.contains("max_output_bytes"));
    }

    #[test]
    fn zero_quota_denies_immediately() {
        let q = quotas(0, 0, 0);
        let mut state = QuotaState::new();
        assert!(!q.check_call(&mut state, Instant::now()).is_allowed());
        assert!(!q.check_output(&mut state, 1).is_allowed());
        assert!(!q.check_cpu(Duration::from_millis(1)).is_allowed());
    }

    #[test]
    fn token_quota_is_cumulative_and_ret_does_not_consume() {
        let q = quotas_with_tokens(10, 1_000, 10, 500);
        let mut state = QuotaState::new();

        assert!(q.check_tokens(&mut state, 300).is_allowed());
        assert_eq!(state.tokens_used, 300);

        // Sınırda izin: 300 + 200 = 500 == bütçe.
        assert!(q.check_tokens(&mut state, 200).is_allowed());
        assert_eq!(state.tokens_used, 500);

        // Aşım: ret, birikim değişmez.
        let denied = q.check_tokens(&mut state, 1);
        match denied {
            QuotaDecision::Exceeded { quota, detail } => {
                assert_eq!(quota, QuotaKind::Tokens);
                assert_eq!(quota.as_label(), "token");
                assert!(detail.contains("501"), "ayrıntı: {detail}");
            }
            other => panic!("Exceeded bekleniyordu, geldi: {other:?}"),
        }
        assert_eq!(state.tokens_used, 500, "ret hak tüketmemeli");
    }

    #[test]
    fn token_quota_huge_chunk_saturates_without_panic() {
        let q = quotas_with_tokens(10, 1_000, 10, 100);
        let mut state = QuotaState::new();
        // u64 taşması tokmağı: dev bir talep ret döner, panic yok.
        let denied = q.check_tokens(&mut state, u64::MAX);
        assert!(!denied.is_allowed());
        assert_eq!(state.tokens_used, 0);
    }

    #[test]
    fn mem_budget_saturates_at_extreme_config() {
        let q = ResourceQuotas {
            max_mem_mb: u64::MAX,
            ..ResourceQuotas::default()
        };
        assert_eq!(q.mem_budget_bytes(), u64::MAX, "taşma tokmak: saturating");
    }

    #[test]
    fn defaults_include_token_budget() {
        let q = ResourceQuotas::default();
        assert_eq!(q.max_tokens, 1_000_000, "runaway koruması varsayılanı");
        let json = serde_json::to_string(&q).unwrap();
        assert!(json.contains("max_tokens"), "serileştirme: {json}");
    }
}
