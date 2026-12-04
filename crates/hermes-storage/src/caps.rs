//! Backend yetenek deklarasyonu — base-hermes `PersistenceCapabilities`
//! ilkesinin (docs/06 §8.1) minimal Rust karşılığı.
//!
//! Yönetim kuralı: uygulama kodu backend **adına** değil, ilan edilen
//! **yeteneklere** göre dallanır. Örnek: `full_text == false` ise uygulama
//! FTS kanalını devre dışı bırakır ya da Tantivy gibi ayrı bir backend
//! bekler; `transactional == false` bir index backend'inde store yazma ile
//! index yazma arasına outbox tablosu gerekir.

/// Bir persistence backend'inin ilan ettiği yetenek kümesi.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PersistenceCapabilities {
    /// Backend, store yazma ile türetilmiş index yazmasını tek ACID
    /// transaction'da birlikte uygulayabiliyor mu?
    pub transactional: bool,
    /// Backend tam-metin arama (FTS5/tsvector/BM25) sunuyor mu?
    pub full_text: bool,
    /// Backend vektör benzerliği arama (ANN) sunuyor mu?
    pub vector: bool,
}

impl PersistenceCapabilities {
    /// SQLite (rusqlite, WAL) backend'inin Phase 1 yetenek bildirimi.
    ///
    /// * `transactional: true` — SQLite transaction'ları yerel ve ACID'dir;
    ///   mesaj append (seq ataması) + session zaman damgası güncellemesi tek
    ///   transaction içinde atömidir.
    /// * `full_text: false` — FTS5 tabloları Phase 2'de (docs/06 §15) gelir;
    ///   bugün keyword kanalı bu backend üzerinden sunulmaz.
    /// * `vector: false` — vektör kanalı Qdrant/sqlite-vec backend'lerine aittir.
    pub const SQLITE: Self = Self {
        transactional: true,
        full_text: false,
        vector: false,
    };

    /// Yetenek bildirimini kullanım kararına çeviren yardımcı: tam-metin
    /// kanalı bu backend'de sunuluyor mu?
    pub const fn supports_full_text(&self) -> bool {
        self.full_text
    }

    /// Vektör kanalı bu backend'de sunuluyor mu?
    pub const fn supports_vector(&self) -> bool {
        self.vector
    }
}
