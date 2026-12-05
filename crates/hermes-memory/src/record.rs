//! Kayıt omurgası: katman etiketi, yaşam durumu ve L2/L3 kayıt tipleri.
//!
//! docs/06 §5'teki tek `MemoryRecord` omurgasının v0 karşılığı: ortak
//! provenance ([`Provenance`]) + ortak yaşam-döngüsü alanları; katmana özgü
//! içerik tipte ayrışır (L2 [`Episode`], L3 [`Fact`]/[`Entity`]/[`Relation`]).
//! L4/L5 kayıtları Phase 3'te aynı omurgaya eklenir.

use crate::ids::{EntityId, FactId, MemoryId, RelationId};
use crate::provenance::Provenance;
use serde::{Deserialize, Serialize};

/// Hafıza katmanı — PLAN §6 tablosunun tiplemesi.
///
/// v0 backend desteği L1 (`Working`), L2 (`Episodic`) ve L3 (`Semantic`)
/// içindir; `Procedural`/`Organizational` Phase 3'te (docs/06 §13) devreye
/// girer ve bugün retrieval'da hedef olarak kullanılmaz.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryLayer {
    /// L1 — Working: aktif konuşma, geçici durum, mevcut task (RAM, disk yok).
    Working,
    /// L2 — Episodic: geçmiş konuşmalar, olaylar, session history (SQLite+FTS5).
    Episodic,
    /// L3 — Semantic: kişiler, bilgiler, ilişkiler, kavramlar (SQLite).
    Semantic,
    /// L4 — Procedural: skills, workflow'lar (Phase 3; içerik hermes-skills'te).
    Procedural,
    /// L5 — Organizational: paylaşılan bilgi (Phase 3; PostgreSQL).
    Organizational,
}

/// Kaydın yaşam durumu (docs/06 §5 promotion akışı).
///
/// Sıralama önemlidir: `Candidate` henüz terfi bekliyor; `Active` retrieval'a
/// tam katılır; `Archived` düşük ağırlıkta durur; `Retired` geri çekilmiştir.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryStatus {
    /// Aday: yazıldı ama kalıcı terfi bekliyor (onay ya da doğrulama).
    Candidate,
    /// Onaylandı/doğrulandı — retrieval'a tam katılır.
    Active,
    /// Decay/arkşiv: retrieval'da düşük ağırlık; veri durur.
    Archived,
    /// Kullanıcı veya policy tarafından geri çekildi.
    Retired,
}

impl MemoryStatus {
    /// Depolama için metin karşılık (`candidate`, `active`, …).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Candidate => "candidate",
            Self::Active => "active",
            Self::Archived => "archived",
            Self::Retired => "retired",
        }
    }

    /// Kolon metninden durumu çözer; bilinmeyen değer `Decode` hatasıdır.
    ///
    /// # Errors
    /// Metin bilinen bir durum değilse [`crate::error::MemoryError::Decode`].
    pub fn parse(status: &str) -> crate::error::MemResult<Self> {
        match status {
            "candidate" => Ok(Self::Candidate),
            "active" => Ok(Self::Active),
            "archived" => Ok(Self::Archived),
            "retired" => Ok(Self::Retired),
            other => Err(crate::error::MemoryError::Decode(format!(
                "bilinmeyen durum: {other}"
            ))),
        }
    }
}

/// Ortak kayıt yaşam-döngüsü alanları (L2/L3 tüm kayıtlar taşır).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Lifecycle {
    /// Oluşturma zamanı (epoch ms).
    pub created_at: i64,
    /// Son yazma zamanı (epoch ms).
    pub updated_at: i64,
    /// Son retrieval erişimi (epoch ms) — decay/reinforcement girdisi.
    pub last_accessed_at: i64,
    /// Toplam retrieval erişim sayısı — erişim pekiştirmesinin girdisi.
    pub access_count: u64,
    /// Politik süre sonu (epoch ms); `None` = zamanla dolmaz.
    pub expires_at: Option<i64>,
}

/// L2 — Episodic kayıt: bir turn/olayın saklanmış metni.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Episode {
    /// Kalıcı kayıt kimliği.
    pub id: MemoryId,
    /// Provenance dörtlüsü (source/confidence/session/turn) — zorunlu.
    pub provenance: Provenance,
    /// Yaşam durumu.
    pub status: MemoryStatus,
    /// Kayıt içeriği (serbest metin; FTS5 indekslenir).
    pub content: String,
    /// Önemi (0.0–1.0) — fusion importance kanalının girdisi.
    pub importance: f64,
    /// Yaşam-döngüsü alanları.
    pub lifecycle: Lifecycle,
}

/// L3 — Semantic varlık düğümü: normalize ad + tür + önem.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entity {
    /// Varlık kimliği.
    pub id: EntityId,
    /// Varlık türü (`person`, `project`, `tool`, `concept`, …).
    pub kind: String,
    /// Görünen ad.
    pub name: String,
    /// Provenance dörtlüsü — varlığı ilk açan kaynağın izi.
    pub provenance: Provenance,
    /// Önemi (0.0–1.0); tekrar eden referanslarla pekişir.
    pub importance: f64,
    /// Yaşam-döngüsü alanları.
    pub lifecycle: Lifecycle,
}

/// L3 — Semantic oluğ: bir varlığa bağlı doğrulanabilir ifade.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Fact {
    /// Oluğ kimliği.
    pub id: FactId,
    /// Oluğun bağlı olduğu varlık.
    pub entity: EntityId,
    /// Provenance dörtlüsü — zorunlu.
    pub provenance: Provenance,
    /// Yaşam durumu (invariant M-1: inference fact onaysız `Active` olamaz).
    pub status: MemoryStatus,
    /// Oluğun metni (FTS5 indekslenir).
    pub content: String,
    /// Önemi (0.0–1.0).
    pub importance: f64,
    /// Yaşam-döngüsü alanları.
    pub lifecycle: Lifecycle,
}

/// L3 — Semantic ilişki (triple): `subject --predicate--> object`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Relation {
    /// İlişki kimliği.
    pub id: RelationId,
    /// Özne varlığı.
    pub subject: EntityId,
    /// Predicate (`works_on`, `prefers`, `depends_on`, …).
    pub predicate: String,
    /// Nesne varlığı.
    pub object: EntityId,
    /// Provenance dörtlüsü — zorunlu.
    pub provenance: Provenance,
    /// Yaşam durumu.
    pub status: MemoryStatus,
    /// Yazım zamanı (epoch ms).
    pub created_at: i64,
    /// Geçerlilik bitişi; `None` = hâlâ geçerli.
    pub valid_until: Option<i64>,
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::error::MemoryError;

    #[test]
    fn status_roundtrips_through_column_text() {
        for status in [
            MemoryStatus::Candidate,
            MemoryStatus::Active,
            MemoryStatus::Archived,
            MemoryStatus::Retired,
        ] {
            assert_eq!(MemoryStatus::parse(status.as_str()).unwrap(), status);
        }
        assert!(
            MemoryStatus::parse("bilinmeyen")
                .unwrap_err()
                .to_string()
                .starts_with("kod çözme hatası")
        );
        assert!(matches!(
            MemoryStatus::parse("x"),
            Err(MemoryError::Decode(_))
        ));
    }

    #[test]
    fn status_ordering_matches_lifecycle() {
        assert!(MemoryStatus::Candidate < MemoryStatus::Active);
        assert!(MemoryStatus::Active < MemoryStatus::Archived);
        assert!(MemoryStatus::Archived < MemoryStatus::Retired);
    }

    #[test]
    fn layer_serde_is_snake_case() {
        assert_eq!(
            serde_json::to_string(&MemoryLayer::Working).unwrap(),
            "\"working\""
        );
        let back: MemoryLayer = serde_json::from_str("\"semantic\"").unwrap();
        assert_eq!(back, MemoryLayer::Semantic);
    }
}
