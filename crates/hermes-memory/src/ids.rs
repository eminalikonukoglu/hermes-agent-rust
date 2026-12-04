//! Bellek kayıt kimlikleri: kalıcı, serde-transparent UUID newtype'lar.
//!
//! `hermes-core::ids` (yalnız `MessageId`) genişletilir; memory alanına özgü
//! kimlikler ADR-0005'in "dar bel ekleme barı" (≥2 bağımsız tüketici) kuralını
//! henüz sağlamadığı için bu crate'te yaşar. İkinci bir tüketici kanıtlanınca
//! terfi ayrı karar konusudur.

use serde::{Deserialize, Serialize};
use std::fmt;
use uuid::Uuid;

/// Kalıcı hafıza kaydı kimliği (L2 episode, L3 fact için ortak uzay).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MemoryId(pub Uuid);

impl MemoryId {
    /// Rastgele (UUID v4) yeni kimlik üretir.
    #[must_use]
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }

    /// İç UUID'yi kopyalar.
    #[must_use]
    pub const fn as_uuid(&self) -> Uuid {
        self.0
    }
}

impl Default for MemoryId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for MemoryId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl From<Uuid> for MemoryId {
    fn from(value: Uuid) -> Self {
        Self(value)
    }
}

/// L3 varlık (entity) düğüm kimliği.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EntityId(pub Uuid);

impl EntityId {
    /// Rastgele (UUID v4) yeni kimlik üretir.
    #[must_use]
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }

    /// İç UUID'yi kopyalar.
    #[must_use]
    pub const fn as_uuid(&self) -> Uuid {
        self.0
    }
}

impl Default for EntityId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for EntityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl From<Uuid> for EntityId {
    fn from(value: Uuid) -> Self {
        Self(value)
    }
}

/// L3 fact (oluğ) kimliği.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FactId(pub Uuid);

impl FactId {
    /// Rastgele (UUID v4) yeni kimlik üretir.
    #[must_use]
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }

    /// İç UUID'yi kopyalar.
    #[must_use]
    pub const fn as_uuid(&self) -> Uuid {
        self.0
    }
}

impl Default for FactId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for FactId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl From<Uuid> for FactId {
    fn from(value: Uuid) -> Self {
        Self(value)
    }
}

/// L3 triple (ilişki) kimliği.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RelationId(pub Uuid);

impl RelationId {
    /// Rastgele (UUID v4) yeni kimlik üretir.
    #[must_use]
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }

    /// İç UUID'yi kopyalar.
    #[must_use]
    pub const fn as_uuid(&self) -> Uuid {
        self.0
    }
}

impl Default for RelationId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for RelationId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl From<Uuid> for RelationId {
    fn from(value: Uuid) -> Self {
        Self(value)
    }
}
