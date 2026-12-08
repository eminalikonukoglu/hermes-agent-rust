//! Platform payload'ları → [`IncomingMessage`] normalizasyonu.
//!
//! Her platform modülü tek bir `parse` fonksiyonu sunar: ham JSON'ı tarar,
//! mesaj-civarı olay yoksa `Ok(None)` döner (edit/callback/typing gibi
//! sesilsiler), varsa normalize edilmiş [`IncomingMessage`] üretir.
//!
//! Ek ilkesi (bkz. [`crate::message::Attachment`]): platform dosya
//! kimlikleri `<platform>://file/<id>` sözde-adresiyle `MediaData::Url`
//! olarak taşınır; doğrudan CDN adresi varsa gerçek URL korunur.

pub mod discord;
pub mod email;
pub mod generic;
pub mod matrix;
pub mod slack;
pub mod telegram;
pub mod whatsapp;
