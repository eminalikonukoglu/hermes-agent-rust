//! Skill kayıt, doğrulama ve versiyonlama; agentskills.io uyumlu format.
//!
//! Modül haritası (docs/08-skills-learning.md §3–§4; Phase 1 iskeleti):
//!
//! - [`manifest`] — [`SkillManifest`]/[`HermesExt`] türleri ve HARDLINE doğrulama
//!   (isim kuralı, `description` ≤ 60).
//! - [`frontmatter`] — SKILL.md ayrıştırıcı: YAML frontmatter + Markdown gövde;
//!   base-hermes biçimi (`metadata.hermes.*`) ile Extended düz biçimin birleşimi.
//! - [`registry`] — [`SkillRegistry`]: `SKILL.md` ağacı taraması ve byte-stable
//!   index (`list()` ad sırasına göre deterministiktir).
//! - [`store`] — [`ContentStore`]: içerik-adresli sürüm deposu iskeleti
//!   (put/get/versions/rollback, atomic JSON pointer).
//! - [`error`] — [`SkillError`]: tek hata türü (Parse/Validation/NotFound/Io).
//!
//! Phase 2'de bu iskeletin üstüne index+delta, guards, security scan ve
//! üç-seviyeli executor eklenir; Phase 3'te hermes-learning bu crate'i
//! staging/onay kapısı olarak kullanır.

pub mod error;
pub mod frontmatter;
pub mod manifest;
pub mod registry;
pub mod store;

pub use error::SkillError;
pub use frontmatter::{ParsedSkill, parse_skill_file};
pub use manifest::{HermesExt, SkillManifest, SkillName};
pub use registry::{LoadReport, LoadedSkill, SkillIndexEntry, SkillLoadIssue, SkillRegistry};
pub use store::{ContentStore, CurrentPointer, VersionRecord};
