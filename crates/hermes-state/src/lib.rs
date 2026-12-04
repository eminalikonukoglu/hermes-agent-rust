//! Session ve mesaj durum modeli; kalıcılık çekirdeki saklama trait'leri üzerinden yapılır.
//!
//! Kapsam (Phase 1, Ajan #3): [`SessionSnapshot`] ve [`TurnRecord`] saf veri tipleri
//! (serde türevli); sözleşme veri tipleri (`Message`, `Usage`, …) doğrudan
//! `hermes-core`'dan alınır. SQLite/WAL tabanlı `SessionManager`, durable turn lease
//! ve persist-before-execute sonraki adımlarda gelir (bkz. `docs/03-agent-engine.md`
//! §6.2, §7.4, §7.5).

pub mod record;
pub mod snapshot;

pub use record::TurnRecord;
pub use snapshot::SessionSnapshot;
