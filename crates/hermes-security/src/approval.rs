//! Onay akışının son noktası: [`ApprovalHandler`] trait'i ve yerleşik
//! somutlaşmalar.
//!
//! Parity: `hermes-tools::executor::ApprovalSink` (Phase 1 sequential
//! executor'ın sink'i) ile aynı kavram; bu crate'teki sürüm güvenlik
//! çekirdeğinin bağımsız yüzeyidir — executor, plugin context ve CLI
//! prompt'ları bu trait'e bağlanır. Ham girdi sink'e **asla** gitmez;
//! [`ApprovalRequest`] yalnızca maskeli özet taşır (docs/05 §7.4).

use async_trait::async_trait;
use hermes_core::RiskClass;
use std::future::Future;

/// Onay istek zarfı: kim, neyi, hangi riskle istiyor?
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRequest {
    /// İsteği yapan aktör (agent/session/plug-in kimliği).
    pub actor: String,
    /// Onaylanacak işlem adı (tool veya plugin tool'u).
    pub action: String,
    /// İşlemin statik risk sınıfı.
    pub risk_class: RiskClass,
    /// Maskeli/kırpılmış açıklama (ham girdi içermez).
    pub summary: String,
}

/// Onay verenin kararı.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalVerdict {
    /// Onaylandı; işlem çalışır.
    Approved,
    /// Reddedildi; işlem [`crate::policy::Decision::Deny`] benzeri ret ile
    /// sonuçlanır.
    Denied {
        /// Red nedeni (model-dostu metin).
        reason: String,
    },
}

/// Onay akışının son noktası: CLI prompt, gateway kuyruğu, TUI bildirimi
/// veya otomatik politika.
///
/// Trait sınırı dyn-compatible'dır; [`crate::policy::Decision::RequireApproval`]
/// ile işaretlenen her çağrı bu trait üzerinden karar alır.
#[async_trait]
pub trait ApprovalHandler: Send + Sync {
    /// Bloklayan karar noktası; döndüğünde akış devam eder veya ret eder.
    async fn request(&self, request: ApprovalRequest) -> ApprovalVerdict;
}

/// Her isteği onaylayan yerleşik handler (test/otomatik mod).
#[derive(Debug, Clone, Copy, Default)]
pub struct AutoApprove;

#[async_trait]
impl ApprovalHandler for AutoApprove {
    async fn request(&self, _request: ApprovalRequest) -> ApprovalVerdict {
        ApprovalVerdict::Approved
    }
}

/// Her isteği reddeden yerleşik handler (güvenli varsayılan).
#[derive(Debug, Clone, Copy, Default)]
pub struct DenyAll;

#[async_trait]
impl ApprovalHandler for DenyAll {
    async fn request(&self, _request: ApprovalRequest) -> ApprovalVerdict {
        ApprovalVerdict::Denied {
            reason: "onay akışı reddetti (deny-all)".to_owned(),
        }
    }
}

/// Onay kararı üreten async kapanış imzası (kutulanmış gelecek).
type ApprovalCallback = std::sync::Arc<
    dyn Fn(ApprovalRequest) -> std::pin::Pin<Box<dyn Future<Output = ApprovalVerdict> + Send>>
        + Send
        + Sync,
>;

/// Kapanış (closure) tabanlı handler: karar AsyncCallback'e delege edilir.
///
/// Tipik kullanım: gateway kuyruğuna istek yazıp cevap bekleyen async
/// blok, veya testlerde davranış kaydeden sahte akış.
///
/// ```rust
/// use hermes_security::{ApprovalRequest, ApprovalVerdict, CallbackBased};
///
/// let handler = CallbackBased::new(|req: ApprovalRequest| async move {
///     if req.action == "deploy" {
///         ApprovalVerdict::Denied { reason: "deploy yasak".into() }
///     } else {
///         ApprovalVerdict::Approved
///     }
/// });
/// ```
#[derive(Clone)]
pub struct CallbackBased {
    callback: ApprovalCallback,
}

impl std::fmt::Debug for CallbackBased {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallbackBased").finish_non_exhaustive()
    }
}

impl CallbackBased {
    /// Verilen async kapanışı sarmalar.
    ///
    /// Kapanış [`ApprovalRequest`] alır ve [`ApprovalVerdict`] üreten bir
    /// gelecek döndürür; gelecek kutulanır ve trait sınıfında dinlenir.
    #[must_use]
    pub fn new<F, Fut>(callback: F) -> Self
    where
        F: Fn(ApprovalRequest) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ApprovalVerdict> + Send + 'static,
    {
        Self {
            callback: std::sync::Arc::new(move |request| Box::pin(callback(request))),
        }
    }
}

#[async_trait]
impl ApprovalHandler for CallbackBased {
    async fn request(&self, request: ApprovalRequest) -> ApprovalVerdict {
        (self.callback)(request).await
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn request(action: &str) -> ApprovalRequest {
        ApprovalRequest {
            actor: "agent-1".to_owned(),
            action: action.to_owned(),
            risk_class: RiskClass::High,
            summary: "maskeli özet".to_owned(),
        }
    }

    #[tokio::test]
    async fn auto_approve_always_approves() {
        assert_eq!(
            AutoApprove.request(request("x")).await,
            ApprovalVerdict::Approved
        );
        assert_eq!(
            AutoApprove.request(request("y")).await,
            ApprovalVerdict::Approved
        );
    }

    #[tokio::test]
    async fn deny_all_always_denies_with_reason() {
        match DenyAll.request(request("x")).await {
            ApprovalVerdict::Denied { reason } => assert!(reason.contains("deny-all")),
            other => panic!("Denied bekleniyordu, geldi: {other:?}"),
        }
    }

    #[tokio::test]
    async fn callback_based_decides_per_request() {
        let handler = CallbackBased::new(|req: ApprovalRequest| async move {
            if req.action.starts_with("deploy") {
                ApprovalVerdict::Denied {
                    reason: "deploy yasak".to_owned(),
                }
            } else {
                ApprovalVerdict::Approved
            }
        });
        assert_eq!(
            handler.request(request("deploy_prod")).await,
            ApprovalVerdict::Denied {
                reason: "deploy yasak".to_owned()
            }
        );
        assert_eq!(
            handler.request(request("read_file")).await,
            ApprovalVerdict::Approved
        );
    }

    #[tokio::test]
    async fn callback_based_can_capture_shared_state() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        let handler = CallbackBased::new(move |_req: ApprovalRequest| {
            let counter = Arc::clone(&counter);
            async move {
                counter.fetch_add(1, Ordering::SeqCst);
                ApprovalVerdict::Approved
            }
        });
        handler.request(request("a")).await;
        handler.request(request("b")).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn handler_is_object_safe_via_dyn() {
        let handler: Box<dyn ApprovalHandler> = Box::new(AutoApprove);
        assert_eq!(
            handler.request(request("dyn")).await,
            ApprovalVerdict::Approved
        );
    }
}
