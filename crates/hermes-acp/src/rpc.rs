//! JSON-RPC 2.0 zarf alt kümesi (ACP mesaj zarfı).
//!
//! ACP, Agent Client Protocol (Zed ve uyumlu editörler) olarak JSON-RPC 2.0
//! üzeri JSONL satır akışıyla konuşur. Bu modül yalnızca ACP'nin ihtiyaç
//! duyduğu zarfı taşır; session tipleri [`crate::types`]'ta yaşar.
//!
//! Not: JSON-RPC zarfı bu crate ile `hermes-mcp` arasında **bilinçli olarak
//! ikizlenmiştir** (34-crate workspace kısıtı; ortak crate'e v1'de terfi
//! edebilir).

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// JSON-RPC sürüm damgası; tüm zarflarda `"2.0"` olarak yazılır.
pub const JSONRPC_VERSION: &str = "2.0";

// --- Standart JSON-RPC 2.0 hata kodları ------------------------------------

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

/// JSON-RPC istek/yanıt kimliği (`Hash`/`Eq`: pending eşlemesi için).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RpcId {
    /// Sayısal kimlik.
    Number(i64),
    /// Dizge kimlik.
    String(String),
    /// Açık `null` kimlik.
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
    /// Hata kodu.
    pub code: i64,
    /// Kısa mesaj.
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

    /// `INTERNAL_ERROR` fabrikası.
    #[must_use]
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(INTERNAL_ERROR, message)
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
}

impl From<serde_json::Error> for RpcError {
    fn from(err: serde_json::Error) -> Self {
        Self::internal(format!("serileştirme hatası: {err}"))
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
    /// Parametreler (opsiyonel).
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
    /// Pratikte başarısız olamaz; yine de çağırana yayılır.
    pub fn to_line(&self) -> serde_json::Result<String> {
        serde_json::to_string(self)
    }
}

/// Bir JSON-RPC bildirimi (`id` yoktur).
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

/// Bir JSON-RPC yanıtı: ya `result` ya da `error`.
///
/// Not (v0): `result: null` ile `result` alanının hiç olmaması aynı ele
/// alınır; ACP sözleşmemizde `result` her zaman nesnedir.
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
/// çıkarılabilen istek kimliği.
#[derive(Debug, Clone, PartialEq)]
pub struct RpcParseError {
    /// Mümkünse hatalı mesajın id'si.
    pub id: Option<RpcId>,
    /// Telde yazılacak hata nesnesi.
    pub error: RpcError,
}

/// Bir JSONL satırını JSON-RPC zarfına sınıflandırır (kurallar:
/// `method`+`id` → istek; yalnız `method` → bildirim; `method`suz + `id`'li
/// satırda `result`/`error` → yanıt; kalanı `INVALID_REQUEST`).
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
    fn request_and_notification_round_trip() {
        let request = RpcRequest::new(
            RpcId::Number(11),
            "session/prompt",
            Some(json!({"sessionId": "s1"})),
        );
        let line = request.to_line().unwrap();
        assert!(line.contains(r#""method":"session/prompt""#));
        let back: RpcRequest = serde_json::from_str(&line).unwrap();
        assert_eq!(back, request);

        let notification = RpcNotification::new("session/update", Some(json!({"update": {}})));
        let line = notification.to_line().unwrap();
        assert!(!line.contains("\"id\""));
        let back: RpcNotification = serde_json::from_str(&line).unwrap();
        assert_eq!(back, notification);
    }

    #[test]
    fn response_error_round_trips_with_data() {
        let ok = RpcResponse::success(RpcId::Number(3), json!({"stopReason": "end_turn"}));
        let back: RpcResponse = serde_json::from_str(&ok.to_line().unwrap()).unwrap();
        assert_eq!(back, ok);

        let err = RpcResponse::failure(
            RpcId::String("p-1".into()),
            RpcError::method_not_found("session/halbuki").with_data(json!({"suggest": "yok"})),
        );
        let line = err.to_line().unwrap();
        let back: RpcResponse = serde_json::from_str(&line).unwrap();
        assert_eq!(back, err);
        assert!(line.contains(r#""code":-32601"#));
    }

    #[test]
    fn id_variants_round_trip_and_reject_exotics() {
        for (raw, expected) in [
            ("-7", RpcId::Number(-7)),
            (r#""kimlik""#, RpcId::String("kimlik".into())),
            ("null", RpcId::Null),
        ] {
            let id: RpcId = serde_json::from_str(raw).unwrap();
            assert_eq!(id, expected);
            assert_eq!(serde_json::to_string(&id).unwrap(), raw);
        }
        assert!(serde_json::from_str::<RpcId>("0.25").is_err());
    }

    #[test]
    fn parse_line_classifies_all_three_shapes() {
        let incoming = parse_line(r#"{"jsonrpc":"2.0","id":5,"method":"session/new"}"#).unwrap();
        assert!(matches!(incoming, Incoming::Request(_)));

        let incoming = parse_line(r#"{"jsonrpc":"2.0","method":"session/cancel"}"#).unwrap();
        assert!(matches!(incoming, Incoming::Notification(_)));

        let incoming =
            parse_line(r#"{"jsonrpc":"2.0","id":5,"error":{"code":-32601,"message":"yok"}}"#)
                .unwrap();
        assert!(matches!(incoming, Incoming::Response(_)));
    }

    #[test]
    fn parse_line_error_codes_are_wire_ready() {
        let err = parse_line("{{{{").unwrap_err();
        assert_eq!(err.error.code, PARSE_ERROR);

        let err = parse_line(r#""dizge""#).unwrap_err();
        assert_eq!(err.error.code, INVALID_REQUEST);

        let err = parse_line(r#"{"jsonrpc":"2.0","id":2,"method":7}"#).unwrap_err();
        assert_eq!(err.error.code, INVALID_REQUEST);
        assert_eq!(err.id, Some(RpcId::Number(2)));

        let err = parse_line(r#"{"jsonrpc":"1.9","id":3,"result":{}}"#).unwrap_err();
        assert_eq!(err.error.code, INVALID_REQUEST);
    }
}
