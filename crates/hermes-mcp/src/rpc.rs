//! JSON-RPC 2.0 zarf katmanı: istek/yanıt/bildirim tipleri, hata nesnesi ve
//! standart hata kodları.
//!
//! MCP tüm mesajlarını JSON-RPC 2.0 üzerine oturtur (spec: 2025-06-18). Bu
//! modül protokolden bağımsız zarfı taşır; MCP'anlamlı tipler [`crate::types`]
//! içinde yaşar. Ayrıştırma [`parse_line`] ile yapılır: gelen bir JSONL satırı
//! istek (id + method), bildirim (yalnız method) ya da yanıt (id + result
//! ve/veya error) olarak sınıflandırılır.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// JSON-RPC sürüm damgası; tüm zarflarda `"2.0"` olarak yazılır.
pub const JSONRPC_VERSION: &str = "2.0";

// --- Standart JSON-RPC 2.0 hata kodları (ayrılmış aralık) ------------------

/// Gelen satır geçerli JSON değil.
pub const PARSE_ERROR: i64 = -32700;
/// Mesaj geçerli bir JSON-RPC zarfı değil.
pub const INVALID_REQUEST: i64 = -32600;
/// Sunucuda böyle bir method yok.
pub const METHOD_NOT_FOUND: i64 = -32601;
/// Params geçersiz/eksik.
pub const INVALID_PARAMS: i64 = -32602;
/// Sunucu iç hatası.
pub const INTERNAL_ERROR: i64 = -32603;
/// Sunucu tanımlı uygulama hataları için ayrılmış alt aralığın başlangıcı.
pub const SERVER_ERROR_RANGE_START: i64 = -32000;

/// JSON-RPC istek/yanıt kimliği. `Hash`/`Eq` türetilmiştir: pending id
/// eşlemesinde doğrudan anahtar olarak kullanılır.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RpcId {
    /// Sayısal kimlik (önerilen biçim).
    Number(i64),
    /// Dizge kimlik.
    String(String),
    /// Açık `null` kimlik (ayrıştırılamayan mesajlara verilen hata yanıtlarında).
    Null,
}

impl RpcId {
    /// Sayısal kimlik üretir.
    #[must_use]
    pub fn number(value: i64) -> Self {
        Self::Number(value)
    }
}

/// JSON-RPC hata nesnesi.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcError {
    /// Hata kodu (standart ya da sunucu tanımlı).
    pub code: i64,
    /// Kısa, insan-okur mesaj.
    pub message: String,
    /// Yapılandırılmış ek bilgi (opsiyonel).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl RpcError {
    /// Yeni hata nesnesi.
    #[must_use]
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    /// Ek veriyle hata nesnesi.
    #[must_use]
    pub fn with_data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }

    /// `PARSE_ERROR` fabrikası.
    #[must_use]
    pub fn parse_error(message: impl Into<String>) -> Self {
        Self::new(PARSE_ERROR, message)
    }

    /// `INVALID_REQUEST` fabrikası.
    #[must_use]
    pub fn invalid_request(message: impl Into<String>) -> Self {
        Self::new(INVALID_REQUEST, message)
    }

    /// `METHOD_NOT_FOUND` fabrikası.
    #[must_use]
    pub fn method_not_found(method: impl std::fmt::Display) -> Self {
        Self::new(METHOD_NOT_FOUND, format!("method bulunamadı: {method}"))
    }

    /// `INVALID_PARAMS` fabrikası.
    #[must_use]
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(INVALID_PARAMS, message)
    }

    /// `INTERNAL_ERROR` fabrikası.
    #[must_use]
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(INTERNAL_ERROR, message)
    }
}

/// Bir JSON-RPC isteği (`id` ve `method` zorunlu).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcRequest {
    /// Sürüm damgası (`"2.0"`).
    pub jsonrpc: String,
    /// İstek kimliği.
    pub id: RpcId,
    /// Çağrılan method.
    pub method: String,
    /// Parametreler (opsiyonel; yoksa alanda hiç yazılmaz).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl RpcRequest {
    /// Yeni istek zarfı.
    #[must_use]
    pub fn new(id: RpcId, method: impl Into<String>, params: Option<Value>) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_owned(),
            id,
            method: method.into(),
            params,
        }
    }

    /// Tek JSONL satırına serileştirir (satır sonu hariç).
    ///
    /// # Hatalar
    /// Serileştirme pratikte başarısız olamaz (tüm alanlar JSON temsili olan
    /// tiplerdir); yine de hatayı çağırana yayılır.
    pub fn to_line(&self) -> serde_json::Result<String> {
        serde_json::to_string(self)
    }
}

/// Bir JSON-RPC bildirimi (`id` yoktur; yanıt beklenmez).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcNotification {
    /// Sürüm damgası (`"2.0"`).
    pub jsonrpc: String,
    /// Bildirim methodu.
    pub method: String,
    /// Parametreler (opsiyonel).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

impl RpcNotification {
    /// Yeni bildirim zarfı.
    #[must_use]
    pub fn new(method: impl Into<String>, params: Option<Value>) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_owned(),
            method: method.into(),
            params,
        }
    }

    /// Tek JSONL satırına serileştirir (satır sonu hariç).
    ///
    /// # Hatalar
    /// [`RpcRequest::to_line`] ile aynı.
    pub fn to_line(&self) -> serde_json::Result<String> {
        serde_json::to_string(self)
    }
}

/// Bir JSON-RPC yanıtı: ya `result` ya da `error` taşımalıdır.
///
/// Not (v0): `result: null` ile `result` alanının hiç olmaması aynı ele
/// alınır; sözleşmemizde `result` her zaman JSON nesnesidir.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RpcResponse {
    /// Sürüm damgası (`"2.0"`).
    pub jsonrpc: String,
    /// İsteğe geri verilen kimlik.
    pub id: RpcId,
    /// Başarı yükü.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    /// Hata yükü.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

impl RpcResponse {
    /// Başarı yanıtı kurar.
    #[must_use]
    pub fn success(id: RpcId, result: Value) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_owned(),
            id,
            result: Some(result),
            error: None,
        }
    }

    /// Hata yanıtı kurar.
    #[must_use]
    pub fn failure(id: RpcId, error: RpcError) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION.to_owned(),
            id,
            result: None,
            error: Some(error),
        }
    }

    /// Tek JSONL satırına serileştirir (satır sonu hariç).
    ///
    /// # Hatalar
    /// [`RpcRequest::to_line`] ile aynı.
    pub fn to_line(&self) -> serde_json::Result<String> {
        serde_json::to_string(self)
    }
}

/// Gelen bir satırın sınıflandırılmış zarfı.
#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    /// İstek (id + method).
    Request(RpcRequest),
    /// Bildirim (yalnız method).
    Notification(RpcNotification),
    /// Yanıt (id + result/error).
    Response(RpcResponse),
}

/// Ayrıştırma hatası: telde yazılacak hazır [`RpcError`] ve varsa ele
/// çıkarılabilen istek kimliğini birlikte taşır.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcParseError {
    /// Mümkünse hatalı mesajın id'si (yanıtı yönlendirebilmek için).
    pub id: Option<RpcId>,
    /// Telde yazılacak hata nesnesi.
    pub error: RpcError,
}

/// Bir JSONL satırını JSON-RPC zarfına sınıflandırır.
///
/// Ayrıştırma kuralları:
/// - Satır geçerli JSON değilse `PARSE_ERROR` (id: null).
/// - JSON nesnesi değilse `INVALID_REQUEST` (id: null).
/// - `method` + `id` → istek; yalnız `method` → bildirim; `method`suz ve
///   `id`'li satırda `result` ya da `error` → yanıt; kalanı `INVALID_REQUEST`.
pub fn parse_line(line: &str) -> Result<Incoming, RpcParseError> {
    let value: Value = serde_json::from_str(line).map_err(|err| RpcParseError {
        id: None,
        error: RpcError::parse_error(format!("satır geçerli JSON değil: {err}")),
    })?;

    let object = match value.as_object() {
        Some(object) => object,
        None => {
            return Err(RpcParseError {
                id: None,
                error: RpcError::invalid_request("mesaj bir JSON nesnesi olmalı"),
            });
        }
    };

    if let Some(jsonrpc) = object.get("jsonrpc") {
        if jsonrpc.as_str() != Some(JSONRPC_VERSION) {
            return Err(RpcParseError {
                id: None,
                error: RpcError::invalid_request(format!(
                    "jsonrpc alanı {JSONRPC_VERSION:?} olmalı"
                )),
            });
        }
    }

    let id = match object.get("id") {
        Some(raw) => match serde_json::from_value::<RpcId>(raw.clone()) {
            Ok(id) => Some(id),
            Err(_) => {
                return Err(RpcParseError {
                    id: None,
                    error: RpcError::invalid_request(
                        "id sayı, dizge ya da null olmalı (kayıtlı aralık)",
                    ),
                });
            }
        },
        None => None,
    };

    let method = match object.get("method") {
        None => None,
        Some(raw) => match raw.as_str() {
            Some(method) => Some(method.to_owned()),
            None => {
                return Err(RpcParseError {
                    id,
                    error: RpcError::invalid_request("method alanı dizge olmalı"),
                });
            }
        },
    };

    let params = object.get("params").cloned();

    match (method, id) {
        (Some(method), Some(id)) => Ok(Incoming::Request(RpcRequest {
            jsonrpc: JSONRPC_VERSION.to_owned(),
            id,
            method,
            params,
        })),
        (Some(method), None) => Ok(Incoming::Notification(RpcNotification {
            jsonrpc: JSONRPC_VERSION.to_owned(),
            method,
            params,
        })),
        (None, Some(id)) => {
            let error = object.get("error").cloned();
            let error = match error {
                Some(raw) => match serde_json::from_value::<RpcError>(raw) {
                    Ok(error) => Some(error),
                    Err(_) => {
                        return Err(RpcParseError {
                            id: Some(id),
                            error: RpcError::invalid_request("error nesnesi geçersiz"),
                        });
                    }
                },
                None => None,
            };
            let result = object.get("result").cloned();
            match (result, error) {
                (Some(result), None) => Ok(Incoming::Response(RpcResponse {
                    jsonrpc: JSONRPC_VERSION.to_owned(),
                    id,
                    result: Some(result),
                    error: None,
                })),
                (None, Some(error)) => Ok(Incoming::Response(RpcResponse {
                    jsonrpc: JSONRPC_VERSION.to_owned(),
                    id,
                    result: None,
                    error: Some(error),
                })),
                _ => Err(RpcParseError {
                    id: Some(id),
                    error: RpcError::invalid_request("yanıt ya result ya da error taşmalı"),
                }),
            }
        }
        (None, None) => Err(RpcParseError {
            id: None,
            error: RpcError::invalid_request("mesajda method ya da id yok"),
        }),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use serde_json::json;

    #[test]
    fn request_serializes_and_round_trips() {
        let request = RpcRequest::new(
            RpcId::Number(7),
            "tools/list",
            Some(json!({"cursor": "c1"})),
        );
        let line = request.to_line().unwrap();
        assert!(line.contains(r#""jsonrpc":"2.0""#));
        assert!(line.contains(r#""id":7"#));
        assert!(line.contains(r#""method":"tools/list""#));

        let parsed = serde_json::from_str::<RpcRequest>(&line).unwrap();
        assert_eq!(parsed, request);

        // params yoksa alanda hiç yazılmaz.
        let bare = RpcRequest::new(RpcId::String("a".into()), "ping", None);
        let bare_line = bare.to_line().unwrap();
        assert!(!bare_line.contains("params"));
    }

    #[test]
    fn response_round_trips_result_and_error() {
        let ok = RpcResponse::success(RpcId::Number(1), json!({"tools": []}));
        let back: RpcResponse = serde_json::from_str(&ok.to_line().unwrap()).unwrap();
        assert_eq!(back, ok);
        assert!(back.error.is_none());

        let err = RpcResponse::failure(
            RpcId::String("x".into()),
            RpcError::method_not_found("tools/x").with_data(json!({"hint": "yok"})),
        );
        let line = err.to_line().unwrap();
        let back: RpcResponse = serde_json::from_str(&line).unwrap();
        assert_eq!(back, err);
        assert!(line.contains(r#""code":-32601"#));
        assert!(line.contains(r#""data""#));
    }

    #[test]
    fn id_accepts_number_string_and_null() {
        for (raw, expected) in [
            ("42", RpcId::Number(42)),
            (r#""abc""#, RpcId::String("abc".into())),
            ("null", RpcId::Null),
        ] {
            let id: RpcId = serde_json::from_str(raw).unwrap();
            assert_eq!(id, expected);
            let serialized = serde_json::to_string(&id).unwrap();
            assert_eq!(serialized, raw);
        }

        // Kayıtlı aralık dışı kimlik türleri reddedilir.
        assert!(serde_json::from_str::<RpcId>("1.5").is_err());
        assert!(serde_json::from_str::<RpcId>("true").is_err());
    }

    #[test]
    fn parse_line_classifies_request_notification_response() {
        let incoming = parse_line(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#).unwrap();
        match incoming {
            Incoming::Request(request) => {
                assert_eq!(request.id, RpcId::Number(1));
                assert_eq!(request.method, "ping");
                assert_eq!(request.params, None);
            }
            other => panic!("beklenmedik sınıflandırma: {other:?}"),
        }

        let incoming =
            parse_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).unwrap();
        assert!(matches!(incoming, Incoming::Notification(_)));

        let incoming =
            parse_line(r#"{"jsonrpc":"2.0","id":"a","result":{"protocolVersion":"2025-06-18"}}"#)
                .unwrap();
        assert!(matches!(incoming, Incoming::Response(_)));
    }

    #[test]
    fn parse_line_rejects_bad_input_with_wire_ready_errors() {
        let err = parse_line("not json").unwrap_err();
        assert_eq!(err.error.code, PARSE_ERROR);
        assert_eq!(err.id, None);

        let err = parse_line("[1,2]").unwrap_err();
        assert_eq!(err.error.code, INVALID_REQUEST);

        let err = parse_line(r#"{"jsonrpc":"2.0","id":2}"#).unwrap_err();
        assert_eq!(err.error.code, INVALID_REQUEST);
        assert_eq!(err.id, Some(RpcId::Number(2)));

        let err =
            parse_line(r#"{"jsonrpc":"2.0","id":3,"result":{},"error":{"code":1,"message":"m"}}"#)
                .unwrap_err();
        assert_eq!(err.error.code, INVALID_REQUEST);

        let err = parse_line(r#"{"jsonrpc":"1.0","id":4,"method":"ping"}"#).unwrap_err();
        assert_eq!(err.error.code, INVALID_REQUEST);
    }

    #[test]
    fn parse_line_keeps_request_params_untouched() {
        let incoming = parse_line(
            r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"echo"}}"#,
        )
        .unwrap();
        let Incoming::Request(request) = incoming else {
            panic!("istek bekleniyordu");
        };
        assert_eq!(request.params, Some(json!({"name": "echo"})));
    }
}
