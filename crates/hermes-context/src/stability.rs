//! Bağlam mutasyonlarının tek kapısı — `StabilityGuard` (`docs/07-context-engine.md` §4.1, §7.5).
//!
//! KUTSAL KURAL: "Per-conversation prompt caching is sacred". Compression dışı HER bağlam
//! mutasyonu kalıcı cache kırılmasıdır: agent loop ve surface komutları transcript'i
//! doğrudan değiştirMEZ, mutasyon niyetini [`StabilityGuard::check`]'e sunar. Reddedilen
//! her niyet [`StabilityError`] ile patlar.
//!
//! Değişmezler (§4.1): system prompt oturum boyunca byte-stabil; toolset swap yasak;
//! memory reload yasak; geçmiş satır yeniden yazımı yasak; `prefix_version` yalnız
//! compression'ın — "compression is the sanctioned cache break — keep it the only one".

/// `prefix_version` değişim talebinin gerekçesi.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BumpReason {
    /// Compaction taahhüdü — tek onaylı cache kırıcı (§4.1 madde 7). Guard bunu geçerir.
    Compression,
    /// Oturum-baı ilk dondurma. Sürüm DEĞİŞİMİ değildir (v1 başlangıç atamasıdır);
    /// guard açısından geçerli bir bump gerekçesi değildir ve reddedilir.
    Init,
}

/// Bağlam mutasyon niyeti.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mutation {
    /// System prompt'unu oturum ortasında yeniden kurma/düzenleme — HER ZAMAN reddedilir.
    SystemPromptMutation,
    /// `tools[]` kümesini oturum ortasında değiştirme — HER ZAMAN reddedilir.
    ToolsetSwap,
    /// Provider memory context'ini oturum ortasında yeniden yükleme — HER ZAMAN reddedilir.
    MemoryReload,
    /// Gönderilmiş bir geçmiş satırını değiştirme/silme — HER ZAMAN reddedilir.
    PastRowRewrite,
    /// `prefix_version` artış talebi; yalnız [`BumpReason::Compression`] gerekçesiyle geçer.
    PrefixVersionBump {
        /// Artışın gerekçesi — Compression geçer, Init reddedilir.
        reason: BumpReason,
    },
}

/// Mutasyon kapısının reddi.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StabilityError {
    /// Compression dışı mutasyon — kutsal cache'in kalıcı kırılması.
    #[error("forbidden cache break: {0}")]
    ForbiddenCacheBreak(&'static str),
    /// `prefix_version` artışı yalnız Compression gerekçesiyle geçerlidir.
    #[error("prefix_version may only be bumped for Compression, got {0:?}")]
    UnsupportedBumpReason(BumpReason),
}

/// Mutasyon kapısı. Phase 1 dar çekirdek: stateless ve saf (IO yok, kayıt yok);
/// mutasyon geçmişi/telemetri Phase 2'de `CompressionEvent` hattına bağlanır.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StabilityGuard;

impl StabilityGuard {
    /// Kapıyı kurar.
    pub const fn new() -> Self {
        Self
    }

    /// Mutasyon niyetini denetler.
    ///
    /// Geçen tek niyet [`Mutation::PrefixVersionBump`] + [`BumpReason::Compression`];
    /// diğer dört mutasyon ve Init gerekçesi HER ZAMAN reddedilir.
    pub const fn check(&self, mutation: Mutation) -> Result<(), StabilityError> {
        match mutation {
            Mutation::PrefixVersionBump {
                reason: BumpReason::Compression,
            } => Ok(()),
            Mutation::PrefixVersionBump { reason } => {
                Err(StabilityError::UnsupportedBumpReason(reason))
            }
            Mutation::SystemPromptMutation => Err(StabilityError::ForbiddenCacheBreak(
                "system prompt is byte-stable for the life of the session",
            )),
            Mutation::ToolsetSwap => Err(StabilityError::ForbiddenCacheBreak(
                "toolset swap breaks the cached prefix",
            )),
            Mutation::MemoryReload => Err(StabilityError::ForbiddenCacheBreak(
                "memory reload is forbidden mid-session; use memory tool results",
            )),
            Mutation::PastRowRewrite => Err(StabilityError::ForbiddenCacheBreak(
                "past-row rewrite without compression is forbidden",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn compression_bump_is_the_only_approved_mutation() {
        let guard = StabilityGuard::new();
        assert_eq!(
            guard.check(Mutation::PrefixVersionBump {
                reason: BumpReason::Compression
            }),
            Ok(())
        );
    }

    #[test]
    fn init_bump_is_rejected() {
        // Init, sürüm DEĞİŞİMİ değil başlangıç atamasıdır; guard yalnız Compression'ı geçirir.
        let guard = StabilityGuard::new();
        assert_eq!(
            guard.check(Mutation::PrefixVersionBump {
                reason: BumpReason::Init
            }),
            Err(StabilityError::UnsupportedBumpReason(BumpReason::Init))
        );
    }

    #[test]
    fn every_other_mutation_is_always_rejected() {
        let guard = StabilityGuard::new();
        let forbidden = [
            Mutation::SystemPromptMutation,
            Mutation::ToolsetSwap,
            Mutation::MemoryReload,
            Mutation::PastRowRewrite,
        ];
        for mutation in forbidden {
            let error = guard
                .check(mutation)
                .expect_err("compression dışı mutasyon asla geçmez");
            assert!(
                matches!(error, StabilityError::ForbiddenCacheBreak(_)),
                "{mutation:?} için beklenen hata ForbiddenCacheBreak, gelen: {error:?}"
            );
        }
    }

    #[test]
    fn guard_is_stateless_and_repeatable() {
        let guard = StabilityGuard::new();
        for _ in 0..3 {
            assert!(guard.check(Mutation::ToolsetSwap).is_err());
            assert!(
                guard
                    .check(Mutation::PrefixVersionBump {
                        reason: BumpReason::Compression
                    })
                    .is_ok()
            );
        }
    }
}
