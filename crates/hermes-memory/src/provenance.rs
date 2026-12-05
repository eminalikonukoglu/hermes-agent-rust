//! Provenance sözleşmesi: kaynak, güven katmanı, session/turn bağı.
//!
//! PLAN §6'nın "en önemli noktası" burada tip düzeyinde yaşar: **her** kayıt
//! [`Provenance`] taşır ve bu alan opsiyonel değildir — kayıt oluşturmak için
//! kaynağını beyan etmek zorunludur. [`validate_provenance`] yapısal
//! tutarsızlıkları (boş kimlik, sınır dışı skor, kaynak-katman çelişkisi)
//! reddederek yanlış-provenance'lı yazımın kalıcı hafızaya ulaşmasını engeller.
//!
//! Güven (tier) kaynağın (source) *kökeni* ile çelişmez: agent çıkarımı
//! kullanıcı tarafından onaylandığında tier terfi eder ama köken bilgisi
//! ([`MemorySource::AgentInference`]) korunur — "bu bilgi nereden geldi" ile
//! "bu bilgiyi kim doğruladı" ayrı sorulardır.

use crate::error::{MemResult, MemoryError};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Yazının nereden geldiği (docs/06 §9 provenance tier sınıflandırması).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MemorySource {
    /// Kullanıcı doğrudan söyledi/onayladı. En yüksek güven kökensel işaret.
    ///
    /// # Alanlar
    ///
    /// * `author`: beyanı yapan kullanıcı kimliği (boş olamaz).
    UserStated {
        /// Beyanı yapan kullanıcı kimliği.
        author: String,
    },

    /// Tool çıktısından doğrudan gözlem — iddia değil, ölçüm.
    ///
    /// # Alanlar
    ///
    /// * `tool`: gözlemi üreten tool adı (boş olamaz).
    ToolObservation {
        /// Gözlemi üreten tool adı.
        tool: String,
    },

    /// Model çıkarımı. Kalıcı katmana yazılabilir ama **asla doğrulanmış
    /// gibi işaretlenemez**; retrieval çıktısında `unverified` etiketi taşır.
    ///
    /// # Alanlar
    ///
    /// * `model`: çıkarımı üreten model kimliği (boş olamaz).
    AgentInference {
        /// Çıkarımı üreten model kimliği.
        model: String,
    },

    /// Sistem süreci türetmesi (özetleme, session sonu çıkarımı vb.).
    ///
    /// # Alanlar
    ///
    /// * `process`: türetmeyi yapan süreç adı (boş olamaz).
    SystemDerived {
        /// Türetmeyi yapan süreç adı.
        process: String,
    },
}

impl MemorySource {
    /// Depolama kolonu için kısa tür adı (`user_stated`, `tool_observation`, …).
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::UserStated { .. } => "user_stated",
            Self::ToolObservation { .. } => "tool_observation",
            Self::AgentInference { .. } => "agent_inference",
            Self::SystemDerived { .. } => "system_derived",
        }
    }

    /// Kaynağın taşıdığı kimlik (author/tool/model/process).
    #[must_use]
    pub fn detail(&self) -> &str {
        match self {
            Self::UserStated { author }
            | Self::ToolObservation { tool: author }
            | Self::AgentInference { model: author }
            | Self::SystemDerived { process: author } => author,
        }
    }

    /// Kolon çiftinden (`kind`, `detail`) kaynağı geri çözer.
    ///
    /// Bilinmeyen tür adı `Decode` hatasıdır (fail-closed; sessiz varsayım yok).
    ///
    /// # Errors
    /// `kind` bilinen bir kaynak türü değilse [`MemoryError::Decode`].
    pub fn from_cols(kind: &str, detail: &str) -> MemResult<Self> {
        let detail = detail.to_owned();
        match kind {
            "user_stated" => Ok(Self::UserStated { author: detail }),
            "tool_observation" => Ok(Self::ToolObservation { tool: detail }),
            "agent_inference" => Ok(Self::AgentInference { model: detail }),
            "system_derived" => Ok(Self::SystemDerived { process: detail }),
            other => Err(MemoryError::Decode(format!(
                "bilinmeyen kaynak türü: {other}"
            ))),
        }
    }
}

impl fmt::Display for MemorySource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}({})", self.kind(), self.detail())
    }
}

/// Güven katmanı (docs/06 §5 `ConfidenceTier` v0 küçük kümesi).
///
/// Sıralama anlamlıdır: yüksek değer = yüksek güven; karşılaştırılabilir.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfidenceTier {
    /// Hipotez: şüpheli tahmin. Sadece `Candidate` olarak yaşar.
    Hypothetical = 0,
    /// Çıkarım: model yorumu, doğrulanmamış.
    Inferred = 1,
    /// Gözlenmiş: birincil veriden okundu.
    Observed = 2,
    /// Doğrulanmış: kullanıcı onayladı veya tool kanıtladı.
    Verified = 3,
}

impl ConfidenceTier {
    /// Depolama için sayısal karşılık.
    #[must_use]
    pub const fn as_i64(self) -> i64 {
        self as i64
    }

    /// Sayısal kolondan katmanı çözer; bilinmeyen değer `Decode` hatasıdır.
    ///
    /// # Errors
    /// Değer 0..=3 dışındaysa [`MemoryError::Decode`].
    pub fn from_i64(value: i64) -> MemResult<Self> {
        match value {
            0 => Ok(Self::Hypothetical),
            1 => Ok(Self::Inferred),
            2 => Ok(Self::Observed),
            3 => Ok(Self::Verified),
            other => Err(MemoryError::Decode(format!(
                "bilinmeyen güven katmanı: {other}"
            ))),
        }
    }

    /// Katman doğrulanmış sayılır mı (`Observed` ve üzeri)?
    #[must_use]
    pub const fn is_verified_like(self) -> bool {
        matches!(self, Self::Observed | Self::Verified)
    }
}

/// Güven derecesi: katman + 0.0–1.0 skoru.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Confidence {
    /// Güven katmanı.
    pub tier: ConfidenceTier,
    /// 0.0–1.0 arası sürekli skor; politika eşikleri bunu okur.
    pub score: f32,
}

/// Bir kaydın provenance dörtlüsü: kaynak, güven, session, turn.
///
/// Tüm kayıt tipleri ([`crate::record::Episode`], [`crate::record::Fact`],
/// [`crate::record::Entity`], [`crate::record::Relation`]) bu yapıyı
/// **opsiyonel olmayan** bir alan olarak taşır; provenance'sız kayıt
/// derlenemez.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Provenance {
    /// Bilginin kökeni.
    pub source: MemorySource,
    /// Güven derecesi.
    pub confidence: Confidence,
    /// Üretildiği session kimliği (varsa).
    pub session_id: Option<String>,
    /// Üretildiği turn sırası (varsa).
    pub turn: Option<i64>,
}

/// [`Provenance`] + önem skoru taşıyan yazma taslağı; tüm yazma port'larının
/// girdisidir. `created_at` test amaçlı geri-damgalamaya izin verir
/// (üretimde `None` bırakın: yazma anı damgalanır).
#[derive(Debug, Clone, PartialEq)]
pub struct NewProvenance {
    /// Provenance dörtlüsü.
    pub provenance: Provenance,
    /// Kaydın önemi (0.0–1.0); `None` = tier varsayılanı
    /// ([`default_importance`]).
    pub importance: Option<f64>,
    /// Yazma anı damgası; `None` = gerçek saat.
    pub created_at: Option<i64>,
}

impl NewProvenance {
    /// Varsayılan önemi tier'dan türeterek taslak kurar.
    #[must_use]
    pub const fn new(provenance: Provenance) -> Self {
        Self {
            provenance,
            importance: None,
            created_at: None,
        }
    }

    /// Önemi açıkça verilen taslak.
    #[must_use]
    pub const fn with_importance(mut self, importance: f64) -> Self {
        self.importance = Some(importance);
        self
    }

    /// Geri-damgalı taslak (testler için; üretimde kullanmayın).
    #[must_use]
    pub const fn backdated(mut self, created_at: i64) -> Self {
        self.created_at = Some(created_at);
        self
    }
}

/// Tier varsayılanı önem skoru (docs/06 §7.3 heuristik rerank tablosunun
/// v0 karşılığı): doğrulanmış kaynak yüksek, hipotez çok düşük önem taşır.
#[must_use]
pub fn default_importance(tier: ConfidenceTier) -> f64 {
    match tier {
        ConfidenceTier::Verified => 0.9,
        ConfidenceTier::Observed => 0.7,
        ConfidenceTier::Inferred => 0.4,
        ConfidenceTier::Hypothetical => 0.2,
    }
}

/// Provenance'ı **yapısal olarak** doğrular; hatalıysa [`MemoryError::InvalidProvenance`].
///
/// Her yazım yolu (ilk yazım ve onaylı replay) bu kuralları uygular:
/// 1. Skor 0.0–1.0 aralığında olmalı (NaN dahil reddedilir).
/// 2. Kaynak kimliği (author/tool/model/process) boş olamaz.
/// 3. `session_id`/`turn` birlikte tutarlı olmalı: turn ancak session ile
///    anlamlıdır.
///
/// # Errors
/// Kurallardan biri bozulursa [`MemoryError::InvalidProvenance`].
pub fn validate_provenance(prov: &Provenance) -> MemResult<()> {
    let score = prov.confidence.score;
    if !score.is_finite() || !(0.0..=1.0).contains(&score) {
        return Err(MemoryError::InvalidProvenance(format!(
            "güven skoru 0.0-1.0 dışında: {score}"
        )));
    }

    if prov.source.detail().trim().is_empty() {
        return Err(MemoryError::InvalidProvenance(format!(
            "kaynak kimliği boş olamaz (tür: {})",
            prov.source.kind()
        )));
    }

    if prov.turn.is_some() && prov.session_id.is_none() {
        return Err(MemoryError::InvalidProvenance(
            "turn kimliği session olmadan anlamsız".to_owned(),
        ));
    }

    Ok(())
}

/// **İlk yazım** provenance'ını doğrular: yapısal kurallar + kaynak-tier
/// çelişki kuralları.
///
/// Çelişki kuralları yalnız ilk yazımda uygulanır; onaylı replay tier'ı
/// kasten terfi ettirir (köken [`MemorySource::AgentInference`] kalır,
/// güven kullanıcı onayıyla `Verified` olur — köken ve vekil ayrı
/// kavramlardır):
///
/// * `UserStated`/`ToolObservation` en az `Observed` taşır — kullanıcı
///   beyanı/ölçüm hipotez yazılamaz.
/// * `AgentInference` en fazla `Inferred` taşır — çıkarım yazım anında
///   doğrulanmış işaretlenemez (invariant M-1'in yazım ayağı).
///
/// # Errors
/// Kurallardan biri bozulursa [`MemoryError::InvalidProvenance`].
pub fn validate_write_provenance(prov: &Provenance) -> MemResult<()> {
    validate_provenance(prov)?;

    let tier = prov.confidence.tier;
    match &prov.source {
        MemorySource::UserStated { .. } | MemorySource::ToolObservation { .. }
            if !tier.is_verified_like() =>
        {
            return Err(MemoryError::InvalidProvenance(format!(
                "{} kaynağı en az Observed tier taşımalı, gelen: {:?}",
                prov.source.kind(),
                tier
            )));
        }
        MemorySource::AgentInference { .. } if tier.is_verified_like() => {
            return Err(MemoryError::InvalidProvenance(
                "çıkarım yazım anında Observed/Verified işaretlenemez".to_owned(),
            ));
        }
        _ => {}
    }

    Ok(())
}

/// Yazım anındaki başlangıç durumu (docs/06 §9.1 promotion kuralı):
/// doğrulanmış-benzeri tier doğrudan `Active`, aksi `Candidate`.
#[must_use]
pub const fn initial_status(tier: ConfidenceTier) -> crate::record::MemoryStatus {
    if tier.is_verified_like() {
        crate::record::MemoryStatus::Active
    } else {
        crate::record::MemoryStatus::Candidate
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn prov(source: MemorySource, tier: ConfidenceTier, score: f32) -> Provenance {
        Provenance {
            source,
            confidence: Confidence { tier, score },
            session_id: Some("s1".to_owned()),
            turn: Some(1),
        }
    }

    #[test]
    fn valid_provenances_pass() {
        validate_provenance(&prov(
            MemorySource::UserStated {
                author: "ali".to_owned(),
            },
            ConfidenceTier::Verified,
            1.0,
        ))
        .unwrap();

        validate_provenance(&prov(
            MemorySource::AgentInference {
                model: "gpt".to_owned(),
            },
            ConfidenceTier::Inferred,
            0.4,
        ))
        .unwrap();

        validate_provenance(&prov(
            MemorySource::ToolObservation {
                tool: "read_file".to_owned(),
            },
            ConfidenceTier::Observed,
            0.7,
        ))
        .unwrap();

        validate_provenance(&prov(
            MemorySource::SystemDerived {
                process: "compress".to_owned(),
            },
            ConfidenceTier::Hypothetical,
            0.2,
        ))
        .unwrap();
    }

    #[test]
    fn score_out_of_range_rejected() {
        assert!(
            validate_provenance(&prov(
                MemorySource::UserStated {
                    author: "ali".to_owned()
                },
                ConfidenceTier::Verified,
                1.5,
            ))
            .is_err()
        );

        assert!(
            validate_provenance(&prov(
                MemorySource::UserStated {
                    author: "ali".to_owned()
                },
                ConfidenceTier::Verified,
                f32::NAN,
            ))
            .is_err()
        );
    }

    #[test]
    fn empty_source_detail_rejected() {
        let err = validate_provenance(&prov(
            MemorySource::ToolObservation {
                tool: "  ".to_owned(),
            },
            ConfidenceTier::Observed,
            0.5,
        ))
        .unwrap_err();
        assert!(matches!(err, MemoryError::InvalidProvenance(_)));
    }

    #[test]
    fn user_stated_cannot_be_hypothetical() {
        let err = validate_write_provenance(&prov(
            MemorySource::UserStated {
                author: "ali".to_owned(),
            },
            ConfidenceTier::Hypothetical,
            0.3,
        ))
        .unwrap_err();
        assert!(matches!(err, MemoryError::InvalidProvenance(_)));
    }

    #[test]
    fn inference_cannot_be_verified_at_write_time() {
        // Invariant M-1 (yazım ayağı): çıkarım, doğrulanmış işaretlenerek
        // ilk yazımda arka kapıdan geçemez.
        let err = validate_write_provenance(&prov(
            MemorySource::AgentInference {
                model: "gpt".to_owned(),
            },
            ConfidenceTier::Verified,
            0.9,
        ))
        .unwrap_err();
        assert!(matches!(err, MemoryError::InvalidProvenance(_)));

        // Yapısal doğrulama ise onaylı replay'in tier terfisini engellemez:
        // köken (agent çıkarımı) korunur, vekil (kullanıcı onayı) terfi eder.
        validate_provenance(&prov(
            MemorySource::AgentInference {
                model: "gpt".to_owned(),
            },
            ConfidenceTier::Verified,
            0.9,
        ))
        .unwrap();
    }

    #[test]
    fn turn_without_session_rejected() {
        let bad = Provenance {
            source: MemorySource::SystemDerived {
                process: "compress".to_owned(),
            },
            confidence: Confidence {
                tier: ConfidenceTier::Observed,
                score: 0.5,
            },
            session_id: None,
            turn: Some(3),
        };
        assert!(validate_provenance(&bad).is_err());
    }

    #[test]
    fn source_roundtrips_through_columns() {
        let source = MemorySource::AgentInference {
            model: "m".to_owned(),
        };
        let back = MemorySource::from_cols(source.kind(), source.detail()).unwrap();
        assert_eq!(back, source);

        assert!(MemorySource::from_cols("bilinmeyen", "x").is_err());
    }

    #[test]
    fn tier_roundtrips_and_initial_status_matches_m1() {
        assert_eq!(
            ConfidenceTier::from_i64(ConfidenceTier::Verified.as_i64()).unwrap(),
            ConfidenceTier::Verified
        );
        assert!(ConfidenceTier::from_i64(7).is_err());

        assert_eq!(
            initial_status(ConfidenceTier::Verified),
            crate::record::MemoryStatus::Active
        );
        assert_eq!(
            initial_status(ConfidenceTier::Inferred),
            crate::record::MemoryStatus::Candidate
        );
        assert!(!ConfidenceTier::Inferred.is_verified_like());
        assert!(ConfidenceTier::Observed.is_verified_like());
    }

    #[test]
    fn default_importance_follows_tier_order() {
        assert!(
            default_importance(ConfidenceTier::Verified)
                > default_importance(ConfidenceTier::Observed)
        );
        assert!(
            default_importance(ConfidenceTier::Observed)
                > default_importance(ConfidenceTier::Inferred)
        );
        assert!(
            default_importance(ConfidenceTier::Inferred)
                > default_importance(ConfidenceTier::Hypothetical)
        );
    }
}
