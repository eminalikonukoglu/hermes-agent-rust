//! Özet-model sözleşmesi (`docs/07-context-engine.md` §5.2 Faz 3, §7.3).
//!
//! `hermes-context` LLM'i TANIMLAZ: trait'i tanır, uygulaması provider/agent tarafına
//! aittir. Bu crate'te IO YOKTUR — trait yalnız sözleşmedir; compressor testleri mock
//! [`SummaryModel`] uygulamalarıyla deterministiktir.

/// Özet üreten LLM tarafı.
///
/// Lean modun tam çıktısını (yapılandırılmış özet + çapa indeksi + kullanıcı alıntıları +
/// kurtarma işaretçisi — §5.2 Faz 3 şablonu) TEK istekte üretir; iteratif yeniden
/// özetleme güncelleme moduyla sağlayıcı tarafında ele alınır.
#[async_trait::async_trait]
pub trait SummaryModel: Send + Sync {
    /// Transkript metnini yapılandırılmış özete çevirir.
    ///
    /// Hata yönetimi (cooldown merdiveni, deterministic fallback) compressor tarafındadır;
    /// bu trait yalnız tek isteğin sonucunu taşır.
    async fn summarize(&self, transcript: &str) -> anyhow::Result<String>;
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// Mock SummaryModel — LLM yok; sözleşmenin implementasyon-tarafı taşınabilirliğini kanıtlar.
    struct FixedSummary(String);

    #[async_trait::async_trait]
    impl SummaryModel for FixedSummary {
        async fn summarize(&self, transcript: &str) -> anyhow::Result<String> {
            Ok(format!("{} | {}", self.0, transcript))
        }
    }

    #[tokio::test]
    async fn summary_model_contract_is_implementable_off_crate() {
        let model = FixedSummary("## Goal".to_owned());
        let summary = model
            .summarize("merkez bölge transkripti")
            .await
            .expect("mock hata vermez");
        assert!(summary.starts_with("## Goal"));
        assert!(summary.contains("merkez bölge transkripti"));
    }

    #[test]
    fn summary_models_are_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<FixedSummary>();
        assert_send_sync::<Box<dyn SummaryModel>>();
    }
}
