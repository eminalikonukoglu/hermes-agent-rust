//! Şema-lite JSON Schema doğrulama.
//!
//! `jsonschema` crate'ine geçiş yapılana kadar yalnızca minimum alt küme
//! kontrol edilir: `type: "object"` şemalarında `required` alanlarının
//! varlığı ve `properties` türlerinin uyumu (`string`, `number`, `integer`,
//! `boolean`, `array`, `object`, `null`).
//!
//! Bilinçli tolerans (docs/05 §13 Q8): bilinmeyen üst-seviye anahtarlar ve
//! bilinmeyen tür bildirimleri reddedilmez; tam doğrulama jsonschema geçişi
//! sonrasına bırakılır (hook: [`validate_input`]).

use serde_json::Value;

/// Doğrulama hataları.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ValidationError {
    /// Şema kökü beklenen formda değil (nesne değil).
    #[error("şema bir JSON nesnesi olmalıdır")]
    InvalidSchema,
    /// Girdi kökü bir JSON nesnesi değil.
    #[error("girdi bir JSON nesnesi olmalıdır")]
    NotAnObject,
    /// Şemada `required` olarak bildirilen alan girdide yok.
    #[error("zorunlu alan eksik: '{0}'")]
    MissingField(String),
    /// Alanın türü şema bildirimiyle uyuşmuyor.
    #[error("'{field}' alanı {expected} türünde olmalı, {found} geldi")]
    TypeMismatch {
        /// Alan adı.
        field: String,
        /// Şemanın beklediği tür.
        expected: String,
        /// Girdideki gerçek tür.
        found: String,
    },
}

/// `schema` ile `input`'u minimum JSON Schema alt kümesine göre doğrular.
///
/// Şema kökü `{"type": "object"}` değilse doğrulama pas geçer (tam jsonschema
/// doğrulaması sonraki aşamanın işi); `type: "object"` ise zorunlu alanlar ve
/// bildirilen özellik türleri kontrol edilir.
pub fn validate_input(schema: &Value, input: &Value) -> Result<(), ValidationError> {
    let schema_obj = match schema.as_object() {
        Some(obj) => obj,
        None => return Err(ValidationError::InvalidSchema),
    };

    // Sadece object şemalar bu katmanın sorumluluğundadır.
    if schema_obj.get("type").and_then(Value::as_str) != Some("object") {
        return Ok(());
    }

    let input_obj = match input.as_object() {
        Some(obj) => obj,
        None => return Err(ValidationError::NotAnObject),
    };

    if let Some(Value::Array(required)) = schema_obj.get("required") {
        for item in required {
            let Some(field) = item.as_str() else { continue };
            if !input_obj.contains_key(field) {
                return Err(ValidationError::MissingField(field.to_owned()));
            }
        }
    }

    if let Some(Value::Object(properties)) = schema_obj.get("properties") {
        for (field, spec) in properties {
            let Some(value) = input_obj.get(field) else {
                continue; // opsiyonel alan: yokluğu sorun değil
            };
            let Some(expected) = spec.get("type").and_then(Value::as_str) else {
                continue; // tür bildirimi yok: jsonschema hook'una bırak
            };
            check_type(field, value, expected)?;
        }
    }

    Ok(())
}

fn check_type(field: &str, value: &Value, expected: &str) -> Result<(), ValidationError> {
    let ok = match expected {
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        "number" => value.is_number(),
        "integer" => is_integer(value),
        "array" => value.is_array(),
        "object" => value.is_object(),
        // Bilinmeyen tür bildirimi: pas (jsonschema hook'u tam kontrol eder).
        _ => true,
    };
    if ok {
        Ok(())
    } else {
        Err(ValidationError::TypeMismatch {
            field: field.to_owned(),
            expected: expected.to_owned(),
            found: json_type(value).to_owned(),
        })
    }
}

/// JSON değerinin tamsayı olup olmadığı (2.0 sayısal olarak tamsayıdır).
fn is_integer(value: &Value) -> bool {
    if !value.is_number() {
        return false;
    }
    if value.is_i64() || value.is_u64() {
        return true;
    }
    value
        .as_f64()
        .is_some_and(|f| f.is_finite() && f.fract() == 0.0)
}

/// Bir JSON değerin tür adı (hata mesajları ve testler için).
pub fn json_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn accepts_valid_input() {
        let schema = json!({
            "type": "object",
            "properties": {
                "path": {"type": "string"},
                "count": {"type": "integer"},
                "ratio": {"type": "number"},
                "flags": {"type": "array"},
                "meta": {"type": "object"},
                "enabled": {"type": "boolean"}
            },
            "required": ["path"]
        });
        let input = json!({"path": "a.txt", "count": 3, "ratio": 0.5, "flags": [], "meta": {}, "enabled": true});
        assert_eq!(validate_input(&schema, &input), Ok(()));

        // 2.0 tamsayı sayılır.
        let float_integer = json!({"path": "a.txt", "count": 2.0});
        assert_eq!(validate_input(&schema, &float_integer), Ok(()));

        // Opsiyonel alanların yokluğu sorun değil.
        let minimal = json!({"path": "a.txt"});
        assert_eq!(validate_input(&schema, &minimal), Ok(()));

        // Bilinmeyen anahtar toleranslı (jsonschema hook'una bırakıldı).
        let extra = json!({"path": "a.txt", "unknown": 1});
        assert_eq!(validate_input(&schema, &extra), Ok(()));
    }

    #[test]
    fn rejects_missing_required_field() {
        let schema = json!({"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]});
        let input = json!({"other": 1});
        assert_eq!(
            validate_input(&schema, &input),
            Err(ValidationError::MissingField("path".to_owned()))
        );
    }

    #[test]
    fn rejects_type_mismatch() {
        let schema = json!({
            "type": "object",
            "properties": {
                "path": {"type": "string"},
                "count": {"type": "integer"},
                "enabled": {"type": "boolean"},
                "tags": {"type": "array"},
                "meta": {"type": "object"}
            }
        });

        let cases = [
            (json!({"path": 1}), "path"),
            (json!({"count": "3"}), "count"),
            (json!({"enabled": "yes"}), "enabled"),
            (json!({"tags": {}}), "tags"),
            (json!({"meta": []}), "meta"),
            (json!({"count": 2.5}), "count"),
        ];
        for (input, field) in cases {
            match validate_input(&schema, &input) {
                Err(ValidationError::TypeMismatch { field: f, .. }) => assert_eq!(f, field),
                other => panic!("TypeMismatch bekleniyordu ({field}), geldi: {other:?}"),
            }
        }
    }

    #[test]
    fn rejects_non_object_input() {
        let schema = json!({"type": "object", "properties": {}});
        assert_eq!(
            validate_input(&schema, &json!([])),
            Err(ValidationError::NotAnObject)
        );
        assert_eq!(
            validate_input(&schema, &json!("x")),
            Err(ValidationError::NotAnObject)
        );
    }

    #[test]
    fn rejects_non_object_schema_and_passes_non_object_schemas() {
        // Kök nesne değilse şema kendisi geçersizdir.
        assert_eq!(
            validate_input(&json!([]), &json!({})),
            Err(ValidationError::InvalidSchema)
        );

        // type:object olmayan şemalar bu katmanda pas geçer (hook).
        let string_schema = json!({"type": "string"});
        assert_eq!(validate_input(&string_schema, &json!("her şey")), Ok(()));
    }
}
