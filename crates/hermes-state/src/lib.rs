//! Session ve mesaj durum modeli; kalıcılık çekirdeki saklama trait'leri üzerinden yapılır.
//!
//! Kapsam (Phase 1, Ajan #3): [`SessionSnapshot`] ve [`TurnRecord`] saf veri tipleri
//! (serde türevli) ile hermes-core sözleşmesinin geçici aynası ([`contract`]).
//! SQLite/WAL tabanlı `SessionManager`, durable turn lease ve persist-before-execute
//! sonraki adımlarda gelir (bkz. `docs/03-agent-engine.md` §6.2, §7.4, §7.5).

pub mod contract;
pub mod record;
pub mod snapshot;

pub use record::TurnRecord;
pub use snapshot::SessionSnapshot;
