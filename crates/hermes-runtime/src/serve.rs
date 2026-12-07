//! `hermes serve` bileşimi: [`hermes_api`] router'ını (OpenAI-uyumlu Axum
//! yüzeyi) mock ya da gerçek upstream backend ile çalıştırır.
//!
//! Karar matrisi (bkz. PLAN §2 "API Server", §18 "API: Axum"):
//!
//! | Koşul | Backend | Model kataloğu |
//! | --- | --- | --- |
//! | `HERMES_PROVIDER_BASE_URL` / `HERMES_PROVIDER_API_KEY` / `OPENAI_API_KEY` set | [`ProviderBackend`] (gerçek upstream) | `HERMES_PROVIDER_MODELS` |
//! | Yukarıdakilerin hiçbiri set değil | offline [`MockModelProvider`] | `hermes-mock` |
//!
//! Böylece `hermes serve` API anahtarı olmayan makinelerde de tam işlevsel
//! çalışır; gerçek provider'a geçiş env ile tek adımdadır.
//!
//! Auth: `HERMES_API_TOKEN` set ise Bearer zorunlu, değilse dev modu (bkz.
//! `hermes_api::config` güvenlik notu). Token değeri hiçbir yerde
//! günlüğe/yansıtılmaz; yalnızca set/unset bilgisi basılır.

use std::sync::Arc;

use anyhow::Context as _;
use hermes_api::{ApiBackend, AppState, AuthConfig, ProviderBackend, ServerConfig};
use hermes_core::ModelProvider;

use crate::mock::MockModelProvider;

/// Serve kurulumunda seçilen backend türü.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServeBackend {
    /// Offline mock provider (upstream env'i yapılandırılmamış).
    Mock,
    /// OpenAI-uyumlu gerçek upstream (env ile yapılandırılmış).
    Upstream,
}

/// Backend seçimi: env tabanlı mı, yoksa doğrudan mı (testlerde determinizm).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendChoice {
    /// Ortam değişkenlerine bak (`decide_backend`).
    FromEnv,
    /// Zorla offline mock.
    Mock,
    /// Zorla gerçek upstream config'i.
    Upstream,
}

impl BackendChoice {
    /// Env'e bakarak çözer (`FromEnv` olmayanlar kendileridir).
    #[must_use]
    pub fn resolve(self) -> ServeBackend {
        match self {
            Self::FromEnv => decide_backend(),
            Self::Mock => ServeBackend::Mock,
            Self::Upstream => ServeBackend::Upstream,
        }
    }
}

/// Upstream env'lerinden en az biri dolu mu?
///
/// (`ServerConfig::from_env` varsayılan base_url'e geri düştüğü için karar
/// burada env'e doğrudan bakılarak verilir; "kullanıcı gerçekten bir upstream
/// istedi" sinyali yalnızca açık env'dir.)
#[must_use]
pub fn decide_backend() -> ServeBackend {
    let non_empty = |key: &str| {
        std::env::var(key)
            .ok()
            .is_some_and(|value| !value.trim().is_empty())
    };
    if non_empty("HERMES_PROVIDER_BASE_URL")
        || non_empty("HERMES_PROVIDER_API_KEY")
        || non_empty("OPENAI_API_KEY")
    {
        ServeBackend::Upstream
    } else {
        ServeBackend::Mock
    }
}

/// Çalışmaya hazır serve kurulumu: listener + paylaşılan AppState.
pub struct ServePlan {
    /// Dinlenecek adres (istenen biçimde, raporlama için).
    pub bind: String,
    /// Seçilen backend türü.
    pub kind: ServeBackend,
    /// Bearer auth zorunlu mu?
    pub auth_secured: bool,
    listener: tokio::net::TcpListener,
    state: AppState,
}

impl ServePlan {
    /// Router'ı listener üzerinde çalıştırır; normal çıkış, accept döngüsü
    /// kırıldığında (Ctrl+C/SIGTERM süreç düzeyinde bitirir) döner.
    ///
    /// # Hatalar
    /// `axum::serve` accept/io hatası verirse.
    pub async fn run(self) -> std::io::Result<()> {
        hermes_api::serve(self.listener, self.state).await
    }
}

/// [`BackendChoice`]e göre AppState kurar (ağ bağlantısı AÇMAZ; bağlantı
/// yalnız ilk istek anında kurulur).
#[must_use]
pub fn app_state(choice: BackendChoice, config: &ServerConfig) -> (AppState, ServeBackend) {
    let kind = choice.resolve();
    let backend: Arc<dyn ApiBackend> = match kind {
        ServeBackend::Mock => {
            let provider = Arc::new(MockModelProvider::new()) as Arc<dyn ModelProvider>;
            Arc::new(ProviderBackend::new(
                provider,
                vec!["hermes-mock".to_owned()],
            ))
        }
        ServeBackend::Upstream => Arc::new(ProviderBackend::from_config(&config.provider)),
    };
    let auth = match &config.api_token {
        Some(token) => AuthConfig::secured(token.clone()),
        None => AuthConfig::open(),
    };
    (AppState { backend, auth }, kind)
}

/// `hermes serve` kurulumu: backend seç + listener bağla.
///
/// # Hatalar
/// Adres/port dinlenemezse (örn. port zaten kullanımda) Türkçe bağlamla hata.
///
/// # Panikler
/// Yok (tüm hatalar `Result` ile).
pub async fn prepare(bind: &str, config: ServerConfig) -> anyhow::Result<ServePlan> {
    let (state, kind) = app_state(BackendChoice::FromEnv, &config);
    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .with_context(|| format!("'{bind}' adresi dinlenemedi (port kullanımda olabilir)"))?;
    Ok(ServePlan {
        bind: bind.to_owned(),
        kind,
        auth_secured: state.auth.token.is_some(),
        listener,
        state,
    })
}
