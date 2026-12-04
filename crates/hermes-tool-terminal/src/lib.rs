//! Terminal tool'u: shell-process backend'leri (native, docker, ssh), arka plan işler ve çıktı akışı.
//!
//! Phase 1 kapsamı (docs/10-adapters.md §5.3, §5.7):
//! - [`backend`]: tüm terminal backend'lerinin ortak sözleşmesi (`TerminalBackend`),
//!   `ExecSpec`/`ExecResult` veri tipleri ve hata taksonomisi.
//! - [`stream`]: sınırlı (bounded) çıktı tamponu — bellek patlamasına karşı sabit üst
//!   sınır, taşan baştan atılır (tail korunur); canlı izleme için broadcast iskeleti.
//! - [`native`]: `tokio::process` tabanlı native backend — spawn-per-call modeli,
//!   çalışma dizini izolasyonu, temiz-env politikası, timeout/cancel ile sonlandırma.
//!   PTY destekli interaktif oturumlar Phase 1'de YOKTUR (`portable-pty` açık sorusu,
//!   docs/10 §14 Q2); ConPTY/ptyprocess entegrasyonu Phase 2'de değerlendirilir.
//! - [`tool`]: `shell` tool sarmalayıcısı (`hermes_core::Tool` uygulaması); §5 sınıf
//!   tablosunda Critical olduğundan onay (approval) akışına düşer.

pub mod backend;
pub mod native;
pub mod stream;

// `hermes-core` Tool sözleşmesi merge edilene kadar kapalı (bkz. Cargo.toml [features]).
#[cfg(feature = "core-tool")]
pub mod tool;

// Phase 1 ara not: `hermes-core` henüz stub olduğu için `tool` modülü kapalıyken
// bağımlılık "kullanılmıyor" uyarısı üretir; merge sonrası bu satır gereksizleşir
// (tool modülü gerçek kullanımı taşır) ve kaldırılır.
use hermes_core as _;
