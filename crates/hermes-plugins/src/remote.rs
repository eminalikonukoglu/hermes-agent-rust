//! Uzak plugin istemcisi: manifest URL'den alınır, tool çağrıları HTTP
//! JSON üzerinden yürür (PLAN §12 "Remote HTTP/MCP" plugin tipi).
//!
//! Transport soyutlanmıştır ([`RemoteTransport`]): üretimde
//! [`ReqwestTransport`], testlerde sahte transport kullanılır — testler
//! ağa çıkMAZ. Çağrı protokolü:
//!
//! - `GET {base_url}` → manifest JSON (`{"plugin": …, "permissions": …,
//!   "tools": …}`; TOML şemasıyla aynı alanlar).
//! - `POST {base_url}/tools/{name}` → `{"ok": true, "value": …}` veya
//!   `{"ok": false, "error": "…"}`.
//!
//! Egress disiplini: istemci, kendi host'unu [`Plugin::security_hints`]
//! üzerinden politika motoruna bildirir ve `call_tool` içinde ikinci bir
//! egress denetimi yapar (savunma içi — kapıyı doğrudan atlayan
//! çağrılara karşı).

use async_trait::async_trait;
use hermes_core::{ToolOutput, ToolSpec};
use hermes_security::Decision;
use serde_json::Value;

use crate::manifest::PluginManifest;
use crate::plugin::{Plugin, PluginContext, SecurityHints};
use crate::plugin_error::PluginError;

/// Uzak transport hataları.
#[derive(Debug, thiserror::Error)]
pub enum RemoteError {
    /// Bağlantı/serileştirme katmanı arızası.
    #[error("transport hatası: {0}")]
    Transport(String),
    /// HTTP yanıtı başarısız durum kodu döndürdü.
    #[error("HTTP durumu: {0}")]
    Http(u16),
    /// Yanıt gövdesi beklenen zarf biçiminde değil.
    #[error("yanıt beklenen biçimde değil: {0}")]
    BadResponse(String),
}

/// HTTP taşıyıcı port'u: manifest indirme + JSON tool çağrısı.
#[async_trait]
pub trait RemoteTransport: Send + Sync {
    /// `GET url` → JSON gövde.
    ///
    /// # Errors
    /// Ağ arızaları, başarısız durum kodu, geçersiz JSON.
    async fn get_json(&self, url: &str) -> Result<Value, RemoteError>;

    /// `POST url` (JSON gövde) → JSON yanıt.
    ///
    /// # Errors
    /// Ağ arızaları, başarısız durum kodu, geçersiz JSON.
    async fn post_json(&self, url: &str, body: &Value) -> Result<Value, RemoteError>;
}

/// [`reqwest`] tabanlı üretim transport'u.
#[derive(Debug, Clone)]
pub struct ReqwestTransport {
    http: reqwest::Client,
}

impl ReqwestTransport {
    /// Varsayılan istemciyle transport kurar.
    ///
    /// # Errors
    /// TLS/istemci kurulum arızaları.
    pub fn new() -> Result<Self, RemoteError> {
        let http = reqwest::Client::builder()
            .build()
            .map_err(|err| RemoteError::Transport(err.to_string()))?;
        Ok(Self { http })
    }
}

#[async_trait]
impl RemoteTransport for ReqwestTransport {
    async fn get_json(&self, url: &str) -> Result<Value, RemoteError> {
        let response = self
            .http
            .get(url)
            .send()
            .await
            .map_err(|err| RemoteError::Transport(err.to_string()))?;
        if !response.status().is_success() {
            return Err(RemoteError::Http(response.status().as_u16()));
        }
        response
            .json::<Value>()
            .await
            .map_err(|err| RemoteError::Transport(err.to_string()))
    }

    async fn post_json(&self, url: &str, body: &Value) -> Result<Value, RemoteError> {
        let response = self
            .http
            .post(url)
            .json(body)
            .send()
            .await
            .map_err(|err| RemoteError::Transport(err.to_string()))?;
        if !response.status().is_success() {
            return Err(RemoteError::Http(response.status().as_u16()));
        }
        response
            .json::<Value>()
            .await
            .map_err(|err| RemoteError::Transport(err.to_string()))
    }
}

/// Uzak plugin istemcisi: manifest + transport + base URL.
///
/// [`Plugin`] trait'ini uygular; böylece native ve uzak plugin'ler aynı
/// kayıt defterinde ve aynı güvenlik kapısında ([`crate::plugin::gated_tool_call`])
/// çalışır.
pub struct RemotePluginClient<T: RemoteTransport> {
    transport: T,
    base_url: String,
    manifest: PluginManifest,
}

impl<T: RemoteTransport> std::fmt::Debug for RemotePluginClient<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Transport iç durumu Debug'a sızmaz.
        f.debug_struct("RemotePluginClient")
            .field("base_url", &self.base_url)
            .field("manifest", &self.manifest)
            .finish_non_exhaustive()
    }
}

impl<T: RemoteTransport> RemotePluginClient<T> {
    /// Base URL'den manifest indirip istemci kurar.
    ///
    /// # Errors
    /// Transport arızaları ([`RemoteError`]) ve manifest doğrulama
    /// ([`crate::manifest_error::ManifestError`]) hataya sarmalı döner.
    pub async fn connect(transport: T, base_url: &str) -> Result<Self, PluginError> {
        let value = transport.get_json(base_url).await?;
        let manifest = PluginManifest::from_json(&value)?;
        Ok(Self {
            transport,
            base_url: base_url.trim_end_matches('/').to_owned(),
            manifest,
        })
    }

    /// Bağlı olunan manifest URL'i.
    ///
    /// Tool çağrıları bu URL'in **dosya bileşeni** (nokta içeren son
    /// segment) atılarak kökten yürür: `…/github-tools/manifest.json` →
    /// `…/github-tools/tools/<ad>`.
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Egress denetimi için host ('None' → çözümlenemedi; kapı reddeder).
    #[must_use]
    pub fn host(&self) -> Option<String> {
        url_host(&self.base_url)
    }

    /// Tool çağrı kökü: manifest URL'inin dosya bileşeni atılmış hâli.
    fn tool_root(&self) -> &str {
        if let Some(idx) = self.base_url.rfind('/') {
            let last = &self.base_url[idx + 1..];
            if last.contains('.') && !last.is_empty() {
                return &self.base_url[..idx];
            }
        }
        &self.base_url
    }

    /// Tool çağrı URL'si.
    fn tool_url(&self, name: &str) -> String {
        format!("{}/tools/{name}", self.tool_root())
    }
}

#[async_trait]
impl<T: RemoteTransport> Plugin for RemotePluginClient<T> {
    fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }

    fn tools(&self) -> Vec<ToolSpec> {
        self.manifest
            .tools
            .enabled
            .iter()
            .map(|name| {
                ToolSpec::new(
                    name.clone(),
                    format!("uzak plugin tool'u ({})", self.base_url),
                    serde_json::json!({"type": "object"}),
                )
            })
            .collect()
    }

    fn security_hints(&self, _tool: &str) -> SecurityHints {
        match self.host() {
            Some(host) => SecurityHints::host(host),
            None => SecurityHints::default(),
        }
    }

    async fn call_tool(
        &self,
        name: &str,
        args: Value,
        ctx: &PluginContext,
    ) -> Result<ToolOutput, PluginError> {
        // Manifest beyanı (kapı dışı doğrudan çağrılara karşı).
        if !self.manifest.enables_tool(name) {
            return Err(PluginError::UnknownTool {
                name: name.to_owned(),
            });
        }
        // Savunma içi egress denetimi: host poltika motoruna bilinmeli.
        if let Some(host) = self.host() {
            if let Decision::Deny { reason } = ctx.policy.check_egress(&host) {
                return Ok(ToolOutput::Denied(format!("tool '{name}': {reason}")));
            }
        }

        let response = self
            .transport
            .post_json(&self.tool_url(name), &args)
            .await?;
        let ok = response
            .get("ok")
            .and_then(Value::as_bool)
            .ok_or_else(|| RemoteError::BadResponse("'ok' boolean alanı eksik".to_owned()))?;
        if ok {
            let value = response.get("value").cloned().unwrap_or(Value::Null);
            Ok(ToolOutput::ok_json(value))
        } else {
            let error = response
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("bilinmeyen uzak hata")
                .to_owned();
            Ok(ToolOutput::Err(error))
        }
    }
}

/// Basit URL host çıkarımı (bağımlılıksız):
/// `https://api.example.com/v1/manifest` → `api.example.com`.
///
/// Port, userinfo ve IPv6 köşeli parantezleri soyulur; şema yoksa
/// `None` (egress kapısı reddeder).
#[must_use]
pub fn url_host(url: &str) -> Option<String> {
    let (_, rest) = url.split_once("://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);

    // IPv6 değişmezi: [::1] biçimi.
    if let Some(inner) = host_port.strip_prefix('[') {
        if let Some(close) = inner.find(']') {
            let host = &inner[..close];
            return (!host.is_empty()).then(|| host.to_ascii_lowercase());
        }
        return None;
    }
    // host:port → host.
    let host = host_port.rsplit_once(':').map_or(host_port, |(h, _)| h);
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::collections::HashMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use hermes_security::{
        AutoApprove, EgressDefault, NetworkEgress, PolicyEngine, ResourceQuotas,
    };

    use super::*;
    use crate::plugin::gated_tool_call;
    use crate::test_support::must;

    const MANIFEST_JSON: &str = r#"
    {
        "plugin": {"name": "github-tools", "version": "1.0.0", "api_version": "1", "description": "GitHub integration"},
        "permissions": {"network": true, "filesystem": false},
        "tools": {"enabled": ["search_repositories", "read_issue"]}
    }"#;

    /// Rota tabanlı sahte transport: `get_json` manifest döner,
    /// `post_json` tool çağrı zarfı döner. Ağ çıkışı YOKTUR.
    struct MockTransport {
        get_routes: HashMap<String, Value>,
        post_routes: HashMap<String, Value>,
        post_calls: Arc<AtomicUsize>,
    }

    impl MockTransport {
        fn new() -> (Self, Arc<AtomicUsize>) {
            let calls = Arc::new(AtomicUsize::new(0));
            let mut get_routes = HashMap::new();
            get_routes.insert(
                "https://plugins.example.com/github-tools/manifest.json".to_owned(),
                serde_json::from_str(MANIFEST_JSON).unwrap(),
            );
            let mut post_routes = HashMap::new();
            post_routes.insert(
                "https://plugins.example.com/github-tools/tools/search_repositories".to_owned(),
                serde_json::json!({ "ok": true, "value": { "stars": 42 } }),
            );
            post_routes.insert(
                "https://plugins.example.com/github-tools/tools/read_issue".to_owned(),
                serde_json::json!({ "ok": false, "error": "rate limited" }),
            );
            (
                Self {
                    get_routes,
                    post_routes,
                    post_calls: Arc::clone(&calls),
                },
                calls,
            )
        }
    }

    #[async_trait]
    impl RemoteTransport for MockTransport {
        async fn get_json(&self, url: &str) -> Result<Value, RemoteError> {
            self.get_routes
                .get(url)
                .cloned()
                .ok_or_else(|| RemoteError::Http(404))
        }

        async fn post_json(&self, url: &str, _body: &Value) -> Result<Value, RemoteError> {
            self.post_calls.fetch_add(1, Ordering::SeqCst);
            self.post_routes
                .get(url)
                .cloned()
                .ok_or_else(|| RemoteError::Http(404))
        }
    }

    fn context_for(policy: PolicyEngine) -> PluginContext {
        PluginContext::new(
            "github-tools",
            "agent-1",
            Arc::new(policy),
            Arc::new(ResourceQuotas::default()),
            Arc::new(AutoApprove),
        )
    }

    fn open_policy() -> PolicyEngine {
        PolicyEngine::new(
            hermes_security::FsAllowlist::default(),
            NetworkEgress::new(["*.example.com"], [], EgressDefault::Deny),
            hermes_security::ExecutionPolicy::new()
                .with_medium(hermes_security::MediumAction::Allow),
        )
    }

    async fn connected_client() -> (RemotePluginClient<MockTransport>, Arc<AtomicUsize>) {
        let (transport, calls) = MockTransport::new();
        let client = RemotePluginClient::connect(
            transport,
            "https://plugins.example.com/github-tools/manifest.json",
        )
        .await
        .unwrap();
        (client, calls)
    }

    #[tokio::test]
    async fn connect_fetches_and_validates_manifest() {
        let (client, _) = connected_client().await;
        assert_eq!(client.manifest().plugin.name, "github-tools");
        assert!(client.manifest().permissions.network);
        assert_eq!(
            client.base_url(),
            "https://plugins.example.com/github-tools/manifest.json"
        );
        assert_eq!(client.host().as_deref(), Some("plugins.example.com"));
    }

    #[tokio::test]
    async fn connect_rejects_bad_manifests() {
        let mut routes = HashMap::new();
        routes.insert(
            "https://bad.example.com/manifest.json".to_owned(),
            serde_json::json!({ "plugin": { "name": "bozuk", "version": "nope", "api_version": "1" } }),
        );
        let transport = TransportFromRoutes {
            get_routes: routes,
            post_routes: HashMap::new(),
        };
        let err = RemotePluginClient::connect(transport, "https://bad.example.com/manifest.json")
            .await
            .unwrap_err();
        assert!(err.to_string().contains("sürüm"), "hata: {err}");
    }

    #[tokio::test]
    async fn tools_lists_manifest_enabled_specs() {
        let (client, _) = connected_client().await;
        let tools = client.tools();
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0].name, "search_repositories");
        assert_eq!(tools[0].parameters, serde_json::json!({"type": "object"}));
    }

    #[tokio::test]
    async fn call_tool_maps_envelope_to_tool_output() {
        let (client, calls) = connected_client().await;
        let ctx = context_for(open_policy());

        let ok = client
            .call_tool(
                "search_repositories",
                serde_json::json!({"q": "rust"}),
                &ctx,
            )
            .await
            .unwrap();
        assert_eq!(ok, ToolOutput::ok_json(serde_json::json!({ "stars": 42 })));

        let failed = client
            .call_tool("read_issue", serde_json::json!({}), &ctx)
            .await
            .unwrap();
        match failed {
            ToolOutput::Err(reason) => assert!(reason.contains("rate limited")),
            other => panic!("Err bekleniyordu, geldi: {other:?}"),
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn unknown_tool_is_an_error() {
        let (client, _) = connected_client().await;
        let ctx = context_for(open_policy());
        let err = client
            .call_tool("delete_everything", serde_json::json!({}), &ctx)
            .await
            .unwrap_err();
        assert!(matches!(err, PluginError::UnknownTool { .. }));
    }

    #[tokio::test]
    async fn egress_denied_host_blocks_before_transport() {
        let (client, calls) = connected_client().await;
        // plugins.example.com allowlist dışı → kapı ve savunma içi denetim
        // transport'a hiç vurmadan reddeder.
        let policy = PolicyEngine::new(
            hermes_security::FsAllowlist::default(),
            NetworkEgress::new(["*.trusted.dev"], [], EgressDefault::Deny),
            hermes_security::ExecutionPolicy::new()
                .with_medium(hermes_security::MediumAction::Allow),
        );
        let ctx = context_for(policy);

        let out =
            gated_tool_call(&client, &ctx, "search_repositories", serde_json::json!({})).await;
        match out {
            ToolOutput::Denied(reason) => assert!(reason.contains("allowlist dışında")),
            other => panic!("Denied bekleniyordu, geldi: {other:?}"),
        }
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "reddedilen çağrı transport'a gitmemeli"
        );
    }

    #[tokio::test]
    async fn missing_route_surfaces_as_err_output() {
        // Manifest rotası var; POST rotası hiç yok → transport 404 döner,
        // gate bunu model-dostu Err gövdesine çevirir.
        let mut get_routes = HashMap::new();
        get_routes.insert(
            "https://plugins.example.com/other/manifest.json".to_owned(),
            serde_json::from_str::<Value>(MANIFEST_JSON).unwrap(),
        );
        let client = RemotePluginClient::connect(
            TransportFromRoutes {
                get_routes,
                post_routes: HashMap::new(),
            },
            "https://plugins.example.com/other/manifest.json",
        )
        .await
        .unwrap();
        let ctx = context_for(open_policy());
        let out =
            gated_tool_call(&client, &ctx, "search_repositories", serde_json::json!({})).await;
        match out {
            ToolOutput::Err(reason) => assert!(reason.contains("HTTP durumu: 404")),
            other => panic!("Err bekleniyordu, geldi: {other:?}"),
        }
    }

    /// Rota tablosuyla kurulan yardımcı transport (başarısız manifest
    /// senaryoları için).
    struct TransportFromRoutes {
        get_routes: HashMap<String, Value>,
        post_routes: HashMap<String, Value>,
    }

    #[async_trait]
    impl RemoteTransport for TransportFromRoutes {
        async fn get_json(&self, url: &str) -> Result<Value, RemoteError> {
            self.get_routes
                .get(url)
                .cloned()
                .ok_or_else(|| RemoteError::Http(404))
        }

        async fn post_json(&self, url: &str, _body: &Value) -> Result<Value, RemoteError> {
            self.post_routes
                .get(url)
                .cloned()
                .ok_or_else(|| RemoteError::Http(404))
        }
    }

    #[test]
    fn url_host_extracts_hosts_and_strips_ports() {
        assert_eq!(
            url_host("https://api.example.com/v1/manifest?q=1"),
            Some("api.example.com".to_owned())
        );
        assert_eq!(
            url_host("http://localhost:8347/manifest"),
            Some("localhost".to_owned())
        );
        assert_eq!(
            url_host("https://user:pass@api.example.com/x"),
            Some("api.example.com".to_owned())
        );
        assert_eq!(
            url_host("https://[::1]:8080/manifest"),
            Some("::1".to_owned())
        );
        assert_eq!(
            url_host("ftp://files.example.com/x"),
            Some("files.example.com".to_owned())
        );
        assert_eq!(url_host("/relatif/yol"), None);
        assert_eq!(url_host("https://"), None);
    }

    #[tokio::test]
    async fn reqwest_transport_constructs_offline() {
        // Ağ çağrısı YOK: yalnızca istemcinin kurulumunun başarılı olduğu
        // doğrulanır.
        must(ReqwestTransport::new());
    }
}
