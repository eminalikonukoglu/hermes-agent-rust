//! Tool paydaşları: argüman okuma, hata dönüştürme ve gösterim yardımcıları.

use std::path::Path;

use serde_json::Value;

/// Girdiden zorunlu string alanını okur.
pub(crate) fn arg_str<'a>(input: &'a Value, field: &str) -> anyhow::Result<&'a str> {
    input
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("'{field}' alanı string olarak zorunludur"))
}

/// Zorunlu string alanı; boş geçilemez.
pub(crate) fn arg_str_required_non_empty<'a>(
    input: &'a Value,
    field: &str,
) -> anyhow::Result<&'a str> {
    let value = arg_str(input, field)?;
    if value.is_empty() {
        anyhow::bail!("'{field}' alanı boş olamaz");
    }
    Ok(value)
}

/// Girdiden opsiyonel bool alanı okur (yoksa `default`).
pub(crate) fn arg_bool(input: &Value, field: &str, default: bool) -> anyhow::Result<bool> {
    match input.get(field) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(value)) => Ok(*value),
        Some(other) => Err(anyhow::anyhow!(
            "'{field}' alanı boolean olmalı, {other} geldi"
        )),
    }
}

/// Girdiden opsiyonel sayı alanı okur (yoksa `default`), üst sınıra sıkıştırır.
pub(crate) fn arg_u64_capped(
    input: &Value,
    field: &str,
    default: u64,
    cap: u64,
) -> anyhow::Result<u64> {
    match input.get(field) {
        None | Some(Value::Null) => Ok(default),
        Some(value @ Value::Number(_)) => {
            let raw = value
                .as_u64()
                .or_else(|| {
                    value
                        .as_f64()
                        .and_then(|f| if f >= 0.0 { Some(f as u64) } else { None })
                })
                .ok_or_else(|| anyhow::anyhow!("'{field}' alanı negatif olmayan sayı olmalı"))?;
            Ok(raw.min(cap))
        }
        Some(other) => Err(anyhow::anyhow!(
            "'{field}' alanı sayı olmalı, {other} geldi"
        )),
    }
}

/// Display hataları anyhow'a taşır.
pub(crate) fn to_anyhow<E: std::fmt::Display>(error: E) -> anyhow::Error {
    anyhow::Error::msg(error.to_string())
}

/// Kök göreli gösterimi: öneki kırpar, ters bölüleri düz bölüye çevirir.
/// Kökün kendisi `"."` olarak gösterilir.
pub(crate) fn display_relative(path: &Path, root: &Path) -> String {
    let relative = path
        .strip_prefix(root)
        .map_or_else(
            |_| path.display().to_string(),
            |rel| rel.display().to_string(),
        )
        .replace('\\', "/");
    if relative.is_empty() {
        ".".to_owned()
    } else {
        relative
    }
}

/// Metni satır başına en fazla `limit` karakterde kırpır (UTF-8 güvenli).
pub(crate) fn clip_line(line: &str, limit: usize) -> String {
    match line.char_indices().nth(limit) {
        Some((idx, _)) => format!("{}…", &line[..idx]),
        None => line.to_owned(),
    }
}
