//! Özet-model sözleşmesi (`docs/07-context-engine.md` §5.2 Faz 3, §7.3).
//!
//! `hermes-context` LLM'i TANIMLAZ: trait'i tanır, uygulaması provider/agent tarafına
//! aittir. Bu crate'te IO YOKTUR — trait yalnız sözleşmedir; compressor testleri mock
//! [`SummaryModel`] uygulamalarıyla deterministiktir.
//!
//! Phase 2 eki — [`ExtractiveSummarizer`]: LLM'siz, TAMAMEN deterministik
//! üretim uygulaması (cümle skoru = pozisyon + anahtar terim yoğunluğu). LLM
//! tabanlı özetler (caliber/quality) provider tarafında aynı trait'i uygular;
//! compressor hattı ([`crate::compress`]) her iki uygulamayı da tüketir.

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

/// Deterministik çıkarımsal özetleyici: LLM YOK.
///
/// Algoritma (saf, test edilebilir):
/// 1. Transkript cümlelere bölünür (`.` `!` `?` ve satır sonu; heuristik —
///    ondalık/ayrıca kısaltma yanlış bölmeleri kabul edilir, özet kalitesini
///    düşürmez).
/// 2. Her cümle skoru: **pozisyon puanı** (erken cümle daha yüksek) +
///    **anahtar terim yoğunluğu** (transkript genelinde ≥2 kez geçen ≥4
///    karakterlik alfanumerik terimler; sık geçen terim cümlede geçiyorsa
///    puan ekler; eşitlikte terim alfabetik sıra kazanır → determinizm).
/// 3. Skora göre EN İYİ [`MAX_SUMMARY_SENTENCES`] cümle seçilir (eşitlikte
///    özgün cümle indeksi kazanır), sonra seçilenler ORİJİNAL sıraya geri
///    dizilerek okunabilirlik korunur.
/// 4. Karakter bütçesi [`ExtractiveSummarizer::max_chars`] aşılırsa son
///    cümle atılır; tek cümle bile sığmıyorsa UTF-8 güvenli sert kesim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractiveSummarizer {
    max_chars: usize,
}

/// [`ExtractiveSummarizer::new`] varsayılan karakter bütçesi.
pub const DEFAULT_SUMMARY_CHAR_LIMIT: usize = 1_200;

/// Anahtar terim havuzunun büyüklüğü (determinizm için sabit).
const KEY_TERM_SLOTS: usize = 8;

/// Özete en fazla kaç cümle seçilir (klasik extractive top-K seçimi).
///
/// Kısa girdilerde TÜM cümleleri taşımak "sıkıştırmayı" anlamsızlaştırır;
/// seçici en iyi K cümleyi alır, gerisi özete girmez (uzun transkriptlerde
/// gerçek küçülme bu cap'ten gelir).
const MAX_SUMMARY_SENTENCES: usize = 5;

impl ExtractiveSummarizer {
    /// Varsayılan karakter bütçesiyle kurar.
    #[must_use]
    pub fn new() -> Self {
        Self {
            max_chars: DEFAULT_SUMMARY_CHAR_LIMIT,
        }
    }

    /// Karakter bütçesini değiştirir (test/kullanım alanına göre).
    #[must_use]
    pub fn with_max_chars(mut self, max_chars: usize) -> Self {
        self.max_chars = max_chars;
        self
    }

    /// Yapılandırılmış özeti üretir (senkron çekirdek; trait metodu bunu sarar).
    ///
    /// # Hatalar
    /// Uygulama saf olduğu için hata üretmez; trait sözleşmesine uyum için
    /// imza `Result` taşır ve her zaman `Ok` döner.
    fn summarize_sync(&self, transcript: &str) -> String {
        let sentences = split_sentences(transcript);
        if sentences.is_empty() {
            return String::new();
        }
        let key_terms = key_terms(&sentences);
        let total = sentences.len();
        let mut scored: Vec<(usize, u64)> = sentences
            .iter()
            .enumerate()
            .map(|(index, sentence)| (index, score_sentence(index, total, sentence, &key_terms)))
            .collect();
        // Skor büyük → iyi; eşitlikte erken indeks kazanır (stabil determinizm).
        scored.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));

        let mut selected: Vec<usize> = Vec::new();
        let mut used = 0usize;
        for (index, _) in &scored {
            if selected.len() >= MAX_SUMMARY_SENTENCES {
                break;
            }
            let len = sentences[*index].chars().count();
            if used + len > self.max_chars {
                continue;
            }
            used += len + 1; // +1: araya giren boşluk payı
            selected.push(*index);
            if used >= self.max_chars {
                break;
            }
        }
        if selected.is_empty() {
            // Hiçbir cümle bütçeye sığmıyorsa ilk cümle UTF-8 güvenli kesilir.
            let first = &sentences[0];
            return first
                .char_indices()
                .nth(self.max_chars)
                .map_or_else(|| first.to_owned(), |(idx, _)| first[..idx].to_owned());
        }
        selected.sort_unstable();
        selected
            .iter()
            .map(|index| sentences[*index].as_str())
            .collect::<Vec<_>>()
            .join(" ")
    }
}

impl Default for ExtractiveSummarizer {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait::async_trait]
impl SummaryModel for ExtractiveSummarizer {
    async fn summarize(&self, transcript: &str) -> anyhow::Result<String> {
        Ok(self.summarize_sync(transcript))
    }
}

/// Cümle bölücü: `.` `!` `?` ve satır sonunda böler, boş parçaları atar.
fn split_sentences(transcript: &str) -> Vec<String> {
    transcript
        .split(['.', '!', '?', '\n'])
        .map(str::trim)
        .filter(|piece| !piece.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Terim frekans tablosundan deterministik anahtar terim kümesi üretir.
///
/// Terim: ≥4 karakterlik alfanumerik diziler (küçük harfe indirgenir).
/// Anahtar: frekansı ≥2 olanlar; sık geçen önce, eşitlikte alfabetik önce.
fn key_terms(sentences: &[String]) -> Vec<String> {
    let mut frequencies: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    for sentence in sentences {
        for term in terms(sentence) {
            *frequencies.entry(term).or_insert(0) += 1;
        }
    }
    let mut keys: Vec<(String, usize)> = frequencies
        .into_iter()
        .filter(|(_, count)| *count >= 2)
        .collect();
    keys.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    keys.truncate(KEY_TERM_SLOTS);
    keys.into_iter().map(|(term, _)| term).collect()
}

/// Cümleyi terimlerine ayırır (≥4 karakter, alfanumerik, küçük harf).
fn terms(sentence: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let mut current = String::new();
    for ch in sentence.chars() {
        if ch.is_ascii_alphanumeric() {
            current.push(ch.to_ascii_lowercase());
        } else if !current.is_empty() {
            if current.chars().count() >= 4 {
                terms.push(std::mem::take(&mut current));
            } else {
                current.clear();
            }
        }
    }
    if current.chars().count() >= 4 {
        terms.push(current);
    }
    terms
}

/// Cümle skoru: pozisyon puanı (erken öncelikli) + anahtar terim puanı.
fn score_sentence(index: usize, total: usize, sentence: &str, key_terms: &[String]) -> u64 {
    // Pozisyon: toplam uzunluk ile aradaki mesafe (erken cümle yüksek).
    let position = (total - index) as u64;
    let sentence_terms = terms(sentence);
    let density = key_terms
        .iter()
        .filter(|term| sentence_terms.contains(term))
        .count() as u64;
    position + density * 3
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

    fn transcript() -> String {
        [
            "Turn başında kullanıcı merkez bölgenin envanterini istedi.",
            "Ajan ilk olarak depot klasörünü listeledi.",
            "Envanter raporu 42 kalem içeriyordu ve merkez bölge ile eşleşti.",
            "Depot klasöründe üç yedek dosya bulunduğu kaydedildi.",
            "Kullanıcı raporun merkez bölge raporuyla karşılaştırılmasını istedi.",
            "Karşılaştırma sonunda fark yoktu; envanter doğrulandı.",
        ]
        .join("\n")
    }

    #[tokio::test]
    async fn extractive_summarizer_is_deterministic() {
        let model = ExtractiveSummarizer::new();
        let first = model.summarize(&transcript()).await.unwrap();
        let second = model.summarize(&transcript()).await.unwrap();
        assert_eq!(first, second);
        assert!(!first.is_empty());
    }

    #[tokio::test]
    async fn respects_char_limit() {
        let long = "Bu cümle oldukça uzun kelimeler içeriyor ve tekrar ediyor. ".repeat(50);
        let model = ExtractiveSummarizer::new().with_max_chars(80);
        let summary = model.summarize(&long).await.unwrap();
        assert!(
            summary.chars().count() <= 80,
            "özet bütçeyi aştı: {}",
            summary.chars().count()
        );
        assert!(!summary.is_empty());
    }

    #[tokio::test]
    async fn prefers_key_term_sentences() {
        // "envanter" ve "merkez" terimleri tekrar eden cümleler öne çıkar.
        let model = ExtractiveSummarizer::new().with_max_chars(10_000);
        let summary = model.summarize(&transcript()).await.unwrap();
        assert!(summary.contains("envanter"), "özet: {summary}");
        assert!(summary.contains("merkez"), "özet: {summary}");
    }

    #[tokio::test]
    async fn keeps_original_sentence_order() {
        let text = "Alfa bölge temizlendi.\
                    Beta bölge alfa kaydıyla eşleşti.\
                    Gama bölge raporu yazıldı.";
        let model = ExtractiveSummarizer::new().with_max_chars(10_000);
        let summary = model.summarize(text).await.unwrap();
        let positions = [
            summary.find("Alfa bölge temizlendi"),
            summary.find("Beta bölge alfa kaydıyla eşleşti"),
            summary.find("Gama bölge raporu yazıldı"),
        ];
        for window in positions.windows(2) {
            match (window[0], window[1]) {
                (Some(first), Some(second)) => assert!(first < second),
                _ => panic!("seçilen cümleler özetin tamamında bulunmalı: {summary}"),
            }
        }
    }

    #[tokio::test]
    async fn empty_transcript_yields_empty_summary() {
        let model = ExtractiveSummarizer::new();
        let summary = model.summarize("").await.unwrap();
        assert!(summary.is_empty());
    }

    #[tokio::test]
    async fn oversized_first_sentence_is_hard_cut() {
        let long_sentence = "kelime ".repeat(400);
        let model = ExtractiveSummarizer::new().with_max_chars(20);
        let summary = model.summarize(long_sentence.trim()).await.unwrap();
        assert_eq!(summary.chars().count(), 20);
    }

    #[tokio::test]
    async fn sentence_cap_selects_only_top_ranked() {
        // 10 cümle: her biri benzersiz dolgu terimi taşır; cap (5) aşan
        // cümleler özete GİRMEZ — çıkarımsal özet gerçekten seçicidir.
        let sentences: Vec<String> = (0..10)
            .map(|i| {
                format!(
                    "Bolum{} ekip görevleri {} kayıt üzerinde tamamlandı.",
                    i,
                    (i + 1) * 7
                )
            })
            .collect();
        let text = sentences.join("\n");
        let model = ExtractiveSummarizer::new().with_max_chars(10_000);
        let summary = model.summarize(&text).await.unwrap();

        // split_sentences sonlandırıcıları atar: karşılaştırma sondaki nokta
        // olmadan yapılır.
        fn probe(sentence: &str) -> &str {
            sentence.trim_end_matches('.')
        }
        let kept = sentences
            .iter()
            .filter(|sentence| summary.contains(probe(sentence)))
            .count();
        assert_eq!(kept, MAX_SUMMARY_SENTENCES, "özet: {summary}");
        // Seçilenler orijinal sırayla dizilmeli: özetteki ilk cümle, seçilen
        // en erken indeks olmalı (pozisyon puanı erken cümleyi öne çıkarır).
        let first_kept = sentences
            .iter()
            .position(|sentence| summary.contains(probe(sentence)))
            .expect("en az bir cümle seçilir");
        assert_eq!(
            first_kept, 0,
            "en yüksek skorlu erken cümle başta: {summary}"
        );
    }

    #[test]
    fn default_config_is_documented_limit() {
        assert_eq!(
            ExtractiveSummarizer::new().max_chars,
            DEFAULT_SUMMARY_CHAR_LIMIT
        );
    }
}
