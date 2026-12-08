//! OpenAI-uyumlu hata şeması ve [`ApiError`] yanıt tipi.
//!
//! Her hata gövdesi OpenAI Chat Completions sözleşmesine uyar:
//!
//! ```json
//! {"error": {"message": "...", "type": "invalid_request_error", "code": "model_not_found"}}
//! ```
//!
//! HTTP kodları: 400 (geçersiz istek), 401 (kimlik doğrulama), 403 (kapsam
//! yetkisi yok), 404 (bilinmeyen model/rota), 429 (hız sınırı), 500
//! (iç/upstream hata). 429 yanıtı ek olarak `Retry-After` başlığı taşır.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;

/// OpenAI hata gövdesinin iç nesnesi (`error` anahtarının değeri).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ApiErrorBody {
    /// İnsan-okur hata açıklaması.
    pub message: String,
    /// OpenAI hata sınıfı (`invalid_request_error`, `authentication_error`,
    /// `api_error`, …). `type` ayrılmış anahtar olduğundan alan adı farklıdır.
    #[serde(rename = "type")]
    pub error_type: String,
    /// Makine-okur hata kodu (`model_not_found`, `invalid_api_key`, …);
    /// yoksa `null` olarak serileştirilir (OpenAI biçimi).
    pub code: Option<String>,
}

/// `{"error": {…}}` zarfını üretir; hem [`ApiError::into_response`] hem de SSE
/// akış içi hata çerçevesi tek biçimi buradan alır.
#[must_use]
pub fn error_envelope(body: &ApiErrorBody) -> serde_json::Value {
    serde_json::json!({ "error": body })
}

/// API hata yanıtı: HTTP durum kodu + OpenAI-uyumlu JSON gövdesi.
///
/// Handler'lar `Result<_, ApiError>` döner; [`IntoResponse`] impl gövdeyi
/// `application/json` olarak yazar.
#[derive(Debug, Clone)]
pub struct ApiError {
    /// HTTP durum kodu.
    status: StatusCode,
    /// Serilelenecek hata gövdesi.
    body: ApiErrorBody,
    /// 429 yanıtlarda `Retry-After` saniyesi.
    retry_after_secs: Option<u64>,
}

impl ApiError {
    /// 400 — istek gövdesi bozuk / sözleşmeye aykırı.
    #[must_use]
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            body: ApiErrorBody {
                message: message.into(),
                error_type: "invalid_request_error".to_string(),
                code: None,
            },
            retry_after_secs: None,
        }
    }

    /// 401 — Bearer token eksik veya hatalı (auth zorunlu mod).
    #[must_use]
    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            body: ApiErrorBody {
                message: message.into(),
                error_type: "authentication_error".to_string(),
                code: Some("invalid_api_key".to_string()),
            },
            retry_after_secs: None,
        }
    }

    /// 403 — kimlik doğrulandı ama istenen kapsam yetkisi yok (RBAC).
    #[must_use]
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            body: ApiErrorBody {
                message: message.into(),
                error_type: "permission_error".to_string(),
                code: Some("insufficient_permissions".to_string()),
            },
            retry_after_secs: None,
        }
    }

    /// 429 — anahtar-başına hız sınırı aşıldı; `Retry-After` başlığı eklenir.
    #[must_use]
    pub fn rate_limited(message: impl Into<String>, retry_after_secs: u64) -> Self {
        Self {
            status: StatusCode::TOO_MANY_REQUESTS,
            body: ApiErrorBody {
                message: message.into(),
                error_type: "rate_limit_error".to_string(),
                code: Some("rate_limit_exceeded".to_string()),
            },
            retry_after_secs: Some(retry_after_secs.max(1)),
        }
    }

    /// 404 — istenen model bu backend'in kataloğunda yok (OpenAI `model_not_found`).
    #[must_use]
    pub fn model_not_found(model: &str) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            body: ApiErrorBody {
                message: format!("The model `{model}` does not exist."),
                error_type: "invalid_request_error".to_string(),
                code: Some("model_not_found".to_string()),
            },
            retry_after_secs: None,
        }
    }

    /// 404 — eşleşmeyen rota (fallback).
    #[must_use]
    pub fn route_not_found() -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            body: ApiErrorBody {
                message: "Unknown request URL.".to_string(),
                error_type: "invalid_request_error".to_string(),
                code: Some("not_found".to_string()),
            },
            retry_after_secs: None,
        }
    }

    /// 405 — rota var, HTTP metodu yanlış.
    #[must_use]
    pub fn method_not_allowed() -> Self {
        Self {
            status: StatusCode::METHOD_NOT_ALLOWED,
            body: ApiErrorBody {
                message: "HTTP method not allowed for this endpoint.".to_string(),
                error_type: "invalid_request_error".to_string(),
                code: Some("method_not_allowed".to_string()),
            },
            retry_after_secs: None,
        }
    }

    /// 500 — backend/upstream hatası. Detay log'a yazılır, yanıta açık mesaj
    /// konur (v0: mesaj doğrudan taşınır; maskeleme katmanı sonraki adımda).
    #[must_use]
    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            body: ApiErrorBody {
                message: message.into(),
                error_type: "api_error".to_string(),
                code: None,
            },
            retry_after_secs: None,
        }
    }

    /// HTTP durum kodu (test ve handler gerekçeleri için).
    #[must_use]
    pub const fn status(&self) -> StatusCode {
        self.status
    }

    /// Hata mesajı (log/denetim ve test gerekçeleri için).
    #[must_use]
    pub fn message(&self) -> &str {
        &self.body.message
    }

    /// Hata gövdesini SSE veri çerçevesine çevirir (`data: {…}\n\n`).
    ///
    /// Akış başladıktan sonra oluşan backend hataları OpenAI uyumluluğu için
    /// `data:` çerçevesiyle taşınır; `[DONE]` gönderilmeden akış kapatılır.
    #[must_use]
    pub fn to_sse_frame(&self) -> String {
        let envelope = error_envelope(&self.body);
        match serde_json::to_string(&envelope) {
            Ok(json) => format!("data: {json}\n\n"),
            Err(_) => "data: {\"error\":{\"message\":\"internal serialization failure\",\"type\":\"api_error\",\"code\":null}}\n\n".to_string(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let envelope = error_envelope(&self.body);
        let mut response = (self.status, Json(envelope)).into_response();
        if let Some(retry_after) = self.retry_after_secs
            && let Ok(value) = retry_after.to_string().parse::<axum::http::HeaderValue>()
        {
            response
                .headers_mut()
                .insert(axum::http::header::RETRY_AFTER, value);
        }
        response
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn error_body_serializes_openai_shape() {
        let body = ApiErrorBody {
            message: "boom".to_string(),
            error_type: "api_error".to_string(),
            code: None,
        };
        let value = serde_json::to_value(&body).unwrap();
        assert_eq!(value["message"], serde_json::json!("boom"));
        assert_eq!(value["type"], serde_json::json!("api_error"));
        assert!(value["code"].is_null());

        let coded = ApiErrorBody {
            message: "nope".to_string(),
            error_type: "invalid_request_error".to_string(),
            code: Some("model_not_found".to_string()),
        };
        let value = serde_json::to_value(&coded).unwrap();
        assert_eq!(value["code"], serde_json::json!("model_not_found"));
    }

    #[test]
    fn error_envelope_wraps_under_error_key() {
        let body = ApiErrorBody {
            message: "m".to_string(),
            error_type: "t".to_string(),
            code: None,
        };
        let value = error_envelope(&body);
        assert!(value.get("error").is_some());
        assert!(value.as_object().unwrap().len() == 1);
    }

    #[test]
    fn sse_error_frame_is_single_data_line() {
        let err = ApiError::internal("stream patladı");
        let frame = err.to_sse_frame();
        assert!(frame.starts_with("data: "));
        assert!(frame.ends_with("\n\n"));
        assert!(!frame.contains("\ndata:")); // tek çerçeve
        let json_part = frame
            .strip_prefix("data: ")
            .and_then(|rest| rest.strip_suffix("\n\n"))
            .unwrap();
        let value: serde_json::Value = serde_json::from_str(json_part).unwrap();
        assert_eq!(value["error"]["type"], serde_json::json!("api_error"));
    }

    /// RBAC kapsam hatası 403 + `permission_error` / `insufficient_permissions`
    /// zarfı taşır.
    #[tokio::test]
    async fn forbidden_maps_to_permission_error_envelope() {
        let err = ApiError::forbidden("kapsam yok");
        assert_eq!(err.status(), StatusCode::FORBIDDEN);
        let response = err.into_response();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            value["error"]["type"],
            serde_json::json!("permission_error")
        );
        assert_eq!(
            value["error"]["code"],
            serde_json::json!("insufficient_permissions")
        );
    }

    /// Hız sınırı hatası 429 + `rate_limit_error` / `rate_limit_exceeded`
    /// zarfı + Retry-After başlığı taşır.
    #[tokio::test]
    async fn rate_limited_sets_status_code_and_retry_after_header() {
        let err = ApiError::rate_limited("hız sınırı", 30);
        assert_eq!(err.status(), StatusCode::TOO_MANY_REQUESTS);
        let response = err.into_response();
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            response
                .headers()
                .get(axum::http::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok()),
            Some("30")
        );
    }
}
