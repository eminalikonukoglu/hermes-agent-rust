//! OTLP env yapılandırması: endpoint, resource/service-name, örnekleme ve
//! batch parametreleri.
//!
//! Değişken adları OTel standartlarına parite Tutulur
//! (`OTEL_EXPORTER_OTLP_ENDPOINT`, `OTEL_SERVICE_NAME`,
//! `OTEL_RESOURCE_ATTRIBUTES`, `OTEL_TRACES_SAMPLER_ARG`); HERMES'e özel
//! batch/örnekleme anahtarları `HERMES_OTLP_*` önekiyle ayrıştırılır
//! (modül belgesindeki tablo).
//!
//! Ayrıştırma **saf**tir: [`OtlpConfig::parse`] / [`BatchConfig::parse`]
//! anahtar-değer çiftleriyle çalışır, testler `set_var` gerektirmez
//! (edition 2024'te `set_var` `unsafe`'tir ve crate `forbid(unsafe_code)`
//! derler). `from_env` yalnız `std::env::var` okuyan ince sarmalayıcıdır;
//! ortam **yapım zamanında** okunur, kayıt başına yeniden okunmaz.

use std::time::Duration;

use crate::otlp::sampling::Sampler;

/// Geçersiz/eksik değerlerde kullanılan varsayılan service name
/// (OTel spec: `unknown_service`).
pub const DEFAULT_SERVICE_NAME: &str = "unknown_service";

/// Varsayılan örnekleme oranı: her şey dışa aktarılır.
pub const DEFAULT_SAMPLE_RATE: f64 = 1.0;

/// Varsayılan kuyruk kapasitesi (kayıt adedi).
pub const DEFAULT_BATCH_CAPACITY: usize = 1024;

/// Tek export çağrısına hedeflenen kayıt sayısı.
pub const DEFAULT_BATCH_MAX_RECORDS: usize = 64;

/// Batch aralığı (yavaş akışta bekleyen kayıtların göndderilme periyodu).
pub const DEFAULT_BATCH_INTERVAL: Duration = Duration::from_millis(500);

/// OTLP taşıyıcı yapılandırması: kimlik + hedef + örnekleme.
#[derive(Debug, Clone, PartialEq)]
pub struct OtlpConfig {
    /// `service.name` resource özniteliği.
    pub service_name: String,
    /// Ek resource öznitelikleri (`OTEL_RESOURCE_ATTRIBUTES` sırasıyla).
    pub resource_attributes: Vec<(String, String)>,
    /// İz (trace) export endpoint'i; çözümlenmiş tam URL.
    /// `None` → iz taşıyıcı pasif (yapılandırılmadı).
    pub traces_endpoint: Option<String>,
    /// Metrik export endpoint'i; çözümlenmiş tam URL.
    /// `None` → metrik taşıyıcı pasif.
    pub metrics_endpoint: Option<String>,
    /// Span örnekleme oranı (0.0–1.0).
    pub sample_rate: f64,
}

impl Default for OtlpConfig {
    fn default() -> Self {
        Self {
            service_name: DEFAULT_SERVICE_NAME.to_owned(),
            resource_attributes: Vec::new(),
            traces_endpoint: None,
            metrics_endpoint: None,
            sample_rate: DEFAULT_SAMPLE_RATE,
        }
    }
}

impl OtlpConfig {
    /// Ortamdan okur ([`OtlpConfig::parse`] ince sarmalayıcısı).
    #[must_use]
    pub fn from_env() -> Self {
        Self::parse(std::env::vars())
    }

    /// Anahtar-değer çiftlerinden ayrıştırır (env-özgür, test edilebilir).
    ///
    /// - `OTEL_EXPORTER_OTLP_ENDPOINT`: yolu olmayan base URL'lere sinyal
    ///   yolu eklenir (`/v1/traces`, `/v1/metrics`); yolu olan URL
    ///   birebir kullanılır (OTel OTLP HTTP spec davranışı).
    /// - `OTEL_SERVICE_NAME`, `OTEL_RESOURCE_ATTRIBUTES` (spec önceliği:
    ///   `OTEL_SERVICE_NAME` kazanır).
    /// - Örnekleme: `HERMES_OTLP_TRACES_SAMPLE_RATE` önce,
    ///   `OTEL_TRACES_SAMPLER_ARG` yedek; 0.0–1.0 dışı değerler kırpılır.
    #[must_use]
    pub fn parse<I, K, V>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<str>,
        V: AsRef<str>,
    {
        let mut config = Self::default();
        let mut endpoint_base: Option<String> = None;
        let mut hermes_rate_set = false;

        for (key, value) in pairs {
            match key.as_ref() {
                "OTEL_EXPORTER_OTLP_ENDPOINT" => {
                    let v = value.as_ref().trim();
                    if !v.is_empty() {
                        endpoint_base = Some(v.to_owned());
                    }
                }
                "OTEL_SERVICE_NAME" => {
                    let v = value.as_ref().trim();
                    if !v.is_empty() {
                        config.service_name = v.to_owned();
                    }
                }
                "OTEL_RESOURCE_ATTRIBUTES" => {
                    let attrs = parse_resource_attributes(value.as_ref());
                    // Spec önceliği: OTEL_SERVICE_NAME kazanır (aşağıda).
                    if config.service_name == DEFAULT_SERVICE_NAME {
                        if let Some((_, v)) = attrs.iter().find(|(k, _)| k == "service.name") {
                            config.service_name = v.clone();
                        }
                    }
                    config.resource_attributes = attrs;
                }
                "HERMES_OTLP_TRACES_SAMPLE_RATE" => {
                    config.sample_rate = parse_rate(value.as_ref(), DEFAULT_SAMPLE_RATE);
                    hermes_rate_set = true;
                }
                "OTEL_TRACES_SAMPLER_ARG" => {
                    // Yalnız HERMES anahtarı yokken devreye girer.
                    if !hermes_rate_set {
                        config.sample_rate = parse_rate(value.as_ref(), DEFAULT_SAMPLE_RATE);
                    }
                }
                _ => {}
            }
        }

        config.traces_endpoint = endpoint_base
            .as_deref()
            .and_then(|base| resolve_endpoint(base, "traces"));
        config.metrics_endpoint = endpoint_base
            .as_deref()
            .and_then(|base| resolve_endpoint(base, "metrics"));
        config
    }

    /// Yapılandırılmış orandan deterministik örnekleme üretir.
    #[must_use]
    pub fn sampler(&self) -> Sampler {
        Sampler::new(self.sample_rate)
    }
}

/// Batch işçi parametreleri: kuyruk + boyut/aralık/taşma.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatchConfig {
    /// Kuyruk kapasitesi (sınırlı kanal; taşma politikası buna bakar).
    pub capacity: usize,
    /// Tek export çağrısına hedeflenen kayıt sayısı.
    pub max_records: usize,
    /// Bekleyen kayıtların en geç bu aralıkta gönderilmesi.
    pub interval: Duration,
    /// Kuyruk doluysa davranış (bkz. [`OverflowPolicy`]).
    pub overflow: OverflowPolicy,
}

impl Default for BatchConfig {
    fn default() -> Self {
        Self {
            capacity: DEFAULT_BATCH_CAPACITY,
            max_records: DEFAULT_BATCH_MAX_RECORDS,
            interval: DEFAULT_BATCH_INTERVAL,
            overflow: OverflowPolicy::default(),
        }
    }
}

impl BatchConfig {
    /// Ortamdan okur ([`BatchConfig::parse`] ince sarmalayıcısı).
    #[must_use]
    pub fn from_env() -> Self {
        Self::parse(std::env::vars())
    }

    /// Anahtar-değer çiftlerinden ayrıştırır; geçersiz değerler sessizce
    /// varsayılana düşer (ölçülebilirlik ayarı, hata yüzeyi değildir).
    #[must_use]
    pub fn parse<I, K, V>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<str>,
        V: AsRef<str>,
    {
        let mut config = Self::default();
        for (key, value) in pairs {
            let value = value.as_ref().trim();
            match key.as_ref() {
                "HERMES_OTLP_BATCH_CAPACITY" => {
                    if let Some(cap) = parse_usize(value) {
                        config.capacity = cap;
                    }
                }
                "HERMES_OTLP_BATCH_MAX_RECORDS" => {
                    if let Some(max) = parse_usize(value) {
                        config.max_records = max;
                    }
                }
                "HERMES_OTLP_BATCH_INTERVAL_MS" => {
                    if let Some(ms) = parse_usize(value) {
                        config.interval = Duration::from_millis(ms as u64);
                    }
                }
                "HERMES_OTLP_BATCH_OVERFLOW" => match value.to_ascii_lowercase().as_str() {
                    "drop" => config.overflow = OverflowPolicy::DropNew,
                    "block" => config.overflow = OverflowPolicy::Block,
                    _ => {}
                },
                _ => {}
            }
        }
        config.clamp()
    }

    /// En az 1 olan alanları kestirir (kapasite 0 kuyruk anlamsızdır).
    #[must_use]
    pub fn clamp(mut self) -> Self {
        self.capacity = self.capacity.max(1);
        self.max_records = self.max_records.max(1);
        self
    }
}

/// Kuyruk taşma politikası.
///
/// **Karar:** varsayılan `DropNew` — gözlemlenebilirlik sıcak yolu
/// bloklamamalı; collector erişilemezse veri düşüp sayaç artar.
/// `Block` kritik akışlar/testler içindir.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OverflowPolicy {
    /// Kuyruk doluysa yeni kayıt düşer; [`crate::otlp::BatchExporter::dropped`]
    /// artar (fail-safe; varsayılan).
    #[default]
    DropNew,
    /// Kuyruk doluysa üretici, işçi yer açana kadar bekler.
    Block,
}

/// Base URL'e sinyal yolunu ekler ya da yolu olan URL'yi birebir döner.
///
/// Kural (OTLP/HTTP spec paritesi): yol yok ya da yalnız `/` ise →
/// `base + /v1/<signal>` (çift eğik çizgiye düşülmez); ilk `/`'den sonra
/// gerçek bir yol varsa URL birebir kullanılır (`OTEL_EXPORTER_OTLP_*_ENDPOINT`
/// sinyal-değişkeni birebirlik davranışı).
#[must_use]
pub fn resolve_endpoint(base: &str, signal: &str) -> Option<String> {
    let trimmed = base.trim();
    if trimmed.is_empty() {
        return None;
    }
    // "scheme://" sonrası ilk '/' authority'i bitirir; şemasız girdilerde
    // ilk '/' yol başlangıcıdır (şema slash'ları yol sayılmaz).
    let path_start = match trimmed.find("://") {
        Some(scheme_end) => {
            let start = scheme_end + 3;
            trimmed[start..].find('/').map(|slash| start + slash)
        }
        None => trimmed.find('/'),
    };
    let path = path_start.map(|at| &trimmed[at..]);
    match path {
        None | Some("/") => {
            // Yol yok ya da kök: sinyal yolunu ekle ("/" son ekini kırp).
            let stem = trimmed.strip_suffix('/').unwrap_or(trimmed);
            Some(format!("{stem}/v1/{signal}"))
        }
        Some(_) => Some(trimmed.to_owned()),
    }
}

/// `k=v,k=v` biçimli resource özniteliklerini ayrıştırır.
///
/// Değer içindeki `=` korunur (`split_once`); URL çözümü kasıtlı olarak
/// yapılmaz (karar notu: collector'larda yaygın değerler zaten düz
/// metindir; çözüm gerektiren alan env'e kodlanmaz).
#[must_use]
pub fn parse_resource_attributes(raw: &str) -> Vec<(String, String)> {
    raw.split(',')
        .filter_map(|pair| {
            let pair = pair.trim();
            if pair.is_empty() {
                return None;
            }
            let (key, value) = pair.split_once('=')?;
            let key = key.trim();
            if key.is_empty() {
                return None;
            }
            Some((key.to_owned(), value.trim().to_owned()))
        })
        .collect()
}

/// Oran metnini [0.0, 1.0] aralığına kırpıp döner; ayrıştırılamazsa
/// `fallback` döner.
fn parse_rate(raw: &str, fallback: f64) -> f64 {
    match raw.trim().parse::<f64>() {
        Ok(rate) if rate.is_finite() => rate.clamp(0.0, 1.0),
        _ => fallback,
    }
}

/// Pozitif usize metni; geçersiz/0 değeri `None` döner.
fn parse_usize(raw: &str) -> Option<usize> {
    raw.parse::<usize>().ok().filter(|n| *n > 0)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn bos_config_pasif_tasiyici() {
        let config = OtlpConfig::parse(Vec::<(String, String)>::new());
        assert_eq!(config.service_name, "unknown_service");
        assert!(config.resource_attributes.is_empty());
        assert!(config.traces_endpoint.is_none(), "endpoint yok → pasif");
        assert!(config.metrics_endpoint.is_none());
        assert_eq!(config.sample_rate, 1.0);
    }

    #[test]
    fn endpoint_temel_url_sinyal_yolu_alir() {
        let config = OtlpConfig::parse(pairs(&[(
            "OTEL_EXPORTER_OTLP_ENDPOINT",
            "http://collector:4318",
        )]));
        assert_eq!(
            config.traces_endpoint.as_deref(),
            Some("http://collector:4318/v1/traces")
        );
        assert_eq!(
            config.metrics_endpoint.as_deref(),
            Some("http://collector:4318/v1/metrics")
        );
    }

    #[test]
    fn endpoint_yolu_olan_url_birebir_kullanilir() {
        let config = OtlpConfig::parse(pairs(&[(
            "OTEL_EXPORTER_OTLP_ENDPOINT",
            "https://gw.example.com/otel/v1/traces",
        )]));
        // Yol verildiği için /v1/traces tekrar eklenmez.
        assert_eq!(
            config.traces_endpoint.as_deref(),
            Some("https://gw.example.com/otel/v1/traces")
        );
        // Aynı yol metrik hedefi olarak da birebir taşınır (operatör
        // kasıtlı olarak sinyal başına ayrı URL yazmış kabul edilir).
        assert_eq!(
            config.metrics_endpoint.as_deref(),
            Some("https://gw.example.com/otel/v1/traces")
        );
    }

    #[test]
    fn service_name_onceligi_spec_uyar() {
        let config = OtlpConfig::parse(pairs(&[
            ("OTEL_SERVICE_NAME", "hermes-agent"),
            (
                "OTEL_RESOURCE_ATTRIBUTES",
                "service.name=fallback,region=tr",
            ),
        ]));
        assert_eq!(config.service_name, "hermes-agent");
        assert!(
            config
                .resource_attributes
                .iter()
                .any(|(k, v)| k == "region" && v == "tr")
        );

        // OTEL_SERVICE_NAME yoksa resource attributes'taki service.name kullanılır.
        let config = OtlpConfig::parse(pairs(&[(
            "OTEL_RESOURCE_ATTRIBUTES",
            "deployment=prod,service.name=fallback",
        )]));
        assert_eq!(config.service_name, "fallback");
    }

    #[test]
    fn oran_kirpilir_ve_onceliklenir() {
        let config = OtlpConfig::parse(pairs(&[("HERMES_OTLP_TRACES_SAMPLE_RATE", "1.7")]));
        assert_eq!(config.sample_rate, 1.0);

        let config = OtlpConfig::parse(pairs(&[("HERMES_OTLP_TRACES_SAMPLE_RATE", "-3")]));
        assert_eq!(config.sample_rate, 0.0);

        // HERMES anahtarı OTEL_TRACES_SAMPLER_ARG'ı ezer.
        let config = OtlpConfig::parse(pairs(&[
            ("OTEL_TRACES_SAMPLER_ARG", "0.25"),
            ("HERMES_OTLP_TRACES_SAMPLE_RATE", "0.4"),
        ]));
        assert_eq!(config.sample_rate, 0.4);

        // HERMES yoksa OTEL_TRACES_SAMPLER_ARG kullanılır.
        let config = OtlpConfig::parse(pairs(&[("OTEL_TRACES_SAMPLER_ARG", "0.25")]));
        assert_eq!(config.sample_rate, 0.25);

        // Geçersiz → varsayılan.
        let config = OtlpConfig::parse(pairs(&[("OTEL_TRACES_SAMPLER_ARG", "abc")]));
        assert_eq!(config.sample_rate, 1.0);
    }

    #[test]
    fn batch_config_varsayilan_ve_gecersizler() {
        let config = BatchConfig::parse(Vec::<(String, String)>::new());
        assert_eq!(config, BatchConfig::default());

        let config = BatchConfig::parse(pairs(&[
            ("HERMES_OTLP_BATCH_CAPACITY", "0"),
            ("HERMES_OTLP_BATCH_MAX_RECORDS", "-5"),
            ("HERMES_OTLP_BATCH_INTERVAL_MS", "abc"),
            ("HERMES_OTLP_BATCH_OVERFLOW", "BLOCK"),
        ]));
        // Geçersizler (0, negatif, harf) varsayılana düşer;
        // overflow bayan/küçük harf duyarsız.
        assert_eq!(config.capacity, DEFAULT_BATCH_CAPACITY);
        assert_eq!(config.max_records, DEFAULT_BATCH_MAX_RECORDS);
        assert_eq!(config.interval, DEFAULT_BATCH_INTERVAL);
        assert_eq!(config.overflow, OverflowPolicy::Block);

        let config = BatchConfig::parse(pairs(&[
            ("HERMES_OTLP_BATCH_CAPACITY", "8"),
            ("HERMES_OTLP_BATCH_MAX_RECORDS", "4"),
            ("HERMES_OTLP_BATCH_INTERVAL_MS", "25"),
            ("HERMES_OTLP_BATCH_OVERFLOW", "drop"),
        ]));
        assert_eq!(config.capacity, 8);
        assert_eq!(config.max_records, 4);
        assert_eq!(config.interval, Duration::from_millis(25));
        assert_eq!(config.overflow, OverflowPolicy::DropNew);
    }

    #[test]
    fn resource_attrs_bos_ve_bozuk_girdiler() {
        assert!(parse_resource_attributes("").is_empty());
        let attrs = parse_resource_attributes("a=1, , =2, b=x=y");
        assert_eq!(
            attrs,
            vec![
                ("a".to_owned(), "1".to_owned()),
                ("b".to_owned(), "x=y".to_owned())
            ]
        );
    }

    #[test]
    fn endpoint_cozumleyici_kenalari() {
        assert_eq!(
            resolve_endpoint("http://h:1", "traces").as_deref(),
            Some("http://h:1/v1/traces")
        );
        // Yalnız kök yolu ("/") yol sayılmaz: sinyal yolu eklenir.
        assert_eq!(
            resolve_endpoint("http://h:1/", "traces").as_deref(),
            Some("http://h:1/v1/traces")
        );
        assert_eq!(resolve_endpoint("  ", "traces"), None);
        assert_eq!(
            resolve_endpoint("localhost:4318", "metrics").as_deref(),
            Some("localhost:4318/v1/metrics")
        );
    }
}
