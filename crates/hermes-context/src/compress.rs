//! Bütçe aşımında sıkıştırma hattı (`docs/07-context-engine.md` §5.2, §7.3).
//!
//! [`compress_over_budget`] SAF bir API'dir: transcript + token bütçesi +
//! [`SummaryModel`] alır, bütçeyi aşan orta dilimi TEK özet satırıyla
//! değiştirir. IO yoktur; tüketici (agent loop / session manager) bu fonksiyonu
//! kendi [`crate::stability::StabilityGuard::check`](`Mutation::PrefixVersionBump`)
//! akışının ARKASINDA çağırır — compression tek sanctionlı cache kırıcıdır.
//!
//! Runtime entegrasyon noktası (bilinçli erteleme): `hermes-agent` loop'una
//! enjekte edilmesi ayrı adımdır; loop `ContextProvider` portu üzerinden
//! `system_prompt/stable_prefix_version` zaten görür, transcript mutasyonu
//! ise session manager'ın hükmündedir. Bu crate yalnız saf hattı sunar.
//!
//! Bölge bağlantısı: `budget_tokens` tipik olarak
//! [`crate::budget::TokenBudget::allocate`] sonucunun
//! [`crate::budget::Region::ToolResults`] tahsisidir —
//! [`tool_results_budget`] köprü fonksiyonu bu hesabı tek noktaya alır.

use hermes_core::{Message, Role};

use crate::budget::{ContextError, Region, TokenBudget};
use crate::estimator::estimate_message;
use crate::summarize::SummaryModel;

/// Özet satırının başlığı; compressor hattının imzası olarak transcript'te
/// aranabilir kalır.
pub const SUMMARY_HEADER: &str = "## Önceki bağlamın özeti";

/// Tek bir sıkıştırma kararının sonucu.
///
/// Not: `Eq` türetilmez — [`Message`] yalnız `PartialEq` taşır (id alanı
/// UUID karşılaştırması Eq garanti etmez).
#[derive(Debug, Clone, PartialEq)]
pub struct CompressionOutcome {
    /// Yeni transcript: bütçe aşılmadıysa girdiyle BİREBİR aynıdır.
    pub messages: Vec<Message>,
    /// Sıkıştırma yapıldı mı? (`false` → `messages` girdiyle aynı sırayla.)
    pub compressed: bool,
    /// Girdi transcript'in kaba token tahmini.
    pub estimated_before: u64,
    /// Çıktı transcript'in kaba token tahmini (tek geçişle; aşım kalırsa
    /// tüketici iterasyon/derinleme kararı verir).
    pub estimated_after: u64,
    /// Özete giren orijinal dilim `[start, end)`; sıkıştırma yoksa `(0, 0)`.
    pub summarized_span: (usize, usize),
    /// Özet satırının YENİ transcript'teki indeksi; sıkıştırma yoksa `None`.
    pub summary_index: Option<usize>,
}

/// Verilen model penceresi için `TOOL RESULTS` bölgesi bütçesini üretir —
/// [`crate::budget`] tahsisçisiyle köprü.
///
/// # Hatalar
/// [`ContextError::SystemOverBudget`] / [`ContextError::WindowTooSmall`]
/// (tahsisçi kuralları; sessiz budama yoktur).
pub fn tool_results_budget(model_context_tokens: u64) -> Result<u64, ContextError> {
    let allocation = TokenBudget::reference_200k().allocate(model_context_tokens)?;
    Ok(allocation.get(Region::ToolResults))
}

/// Transcript bütçeyi aşıyorsa orta dilimi tek özet satırıyla değiştirir.
///
/// Dilim kuralı (deterministik):
/// - `head` = ilk satır (sohbet açılışı/system korunur),
/// - `tail` = SON kullanıcı satırından itibaren her şey korunur (aktif talep
///   asla özetle değiştirilmez; son kullanıcı satırı yoksa son satır),
/// - `middle` = head ile tail arası → [`SummaryModel`] ile özetlenir ve TEK
///   kullanıcı-kanalı satırına ([`SUMMARY_HEADER`]) düşürülür. Kullanıcı
///   kanalı seçimi docs/03 §5.2 parity'sidir: enjeksiyonlar system prompt'a
///   yazılmaz.
///
/// Bütçe aşımı yoksa hiçbir değişiklik yapılmaz ve summarizer ÇAĞRILMAZ.
/// Orta dilim boşsa (sığmaz ama bölünecek içerik yok) sıkıştırma yapılmaz.
///
/// # Hatalar
/// Yalnız summarizer'ın kendi hataları (trait sözleşmesi `anyhow::Result`).
pub async fn compress_over_budget(
    messages: &[Message],
    budget_tokens: u64,
    summarizer: &dyn SummaryModel,
) -> anyhow::Result<CompressionOutcome> {
    let estimated_before: u64 = messages.iter().map(estimate_message).sum();
    let unchanged = || CompressionOutcome {
        messages: messages.to_vec(),
        compressed: false,
        estimated_before,
        estimated_after: estimated_before,
        summarized_span: (0, 0),
        summary_index: None,
    };
    if estimated_before <= budget_tokens || messages.is_empty() {
        return Ok(unchanged());
    }

    let tail_start = last_user_index(messages).unwrap_or(messages.len() - 1);
    let middle_start = 1usize; // head: ilk satır
    if tail_start <= middle_start {
        // Bölünecek orta dilim yok (tail head'i kapsıyor): güvenli no-op.
        return Ok(unchanged());
    }

    let mut transcript = String::new();
    for message in &messages[middle_start..tail_start] {
        if !transcript.is_empty() {
            transcript.push('\n');
        }
        transcript.push_str(&format!("{} {}", message.role, message.text()));
    }
    let summary = summarizer.summarize(&transcript).await?;

    let mut compressed_messages = Vec::with_capacity(messages.len() - (tail_start - middle_start));
    compressed_messages.push(messages[0].clone());
    compressed_messages.push(Message::user(format!("{SUMMARY_HEADER}\n{summary}")));
    compressed_messages.extend(messages[tail_start..].iter().cloned());

    let estimated_after: u64 = compressed_messages.iter().map(estimate_message).sum();
    Ok(CompressionOutcome {
        messages: compressed_messages,
        compressed: true,
        estimated_before,
        estimated_after,
        summarized_span: (middle_start, tail_start),
        summary_index: Some(1),
    })
}

/// Son `Role::User` satırının indeksi; hiç yoksa `None`.
fn last_user_index(messages: &[Message]) -> Option<usize> {
    messages
        .iter()
        .rposition(|message| message.role == Role::User)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::summarize::ExtractiveSummarizer;
    use hermes_core::ContentBlock;

    fn text_message(role: Role, text: &str) -> Message {
        Message {
            role,
            content: vec![ContentBlock::Text {
                text: text.to_owned(),
            }],
            ..Message::default()
        }
    }

    fn sample_transcript() -> Vec<Message> {
        vec![
            text_message(Role::System, "Sen yardımcı bir agentsın."),
            text_message(
                Role::User,
                "Merkez bölge envanterini çıkardık ve depo klasörünü listeledik.",
            ),
            text_message(
                Role::Assistant,
                "Depo klasöründe 42 kalem bulundu; envanter raporu merkez bölge ile eşleşti.",
            ),
            text_message(
                Role::Tool,
                "search çıktısı: envanter raporu kaydedildi, yedek dosyalar listelendi.",
            ),
            text_message(
                Role::Assistant,
                "Envanter doğrulandı; fark bulunamadı ve rapor merkez bölge kaydına yazıldı.",
            ),
            text_message(
                Role::Tool,
                "diff çıktısı: yedek klasör iki faz içeriyor, ilk faz temiz geçti.",
            ),
            text_message(
                Role::Assistant,
                "İlk faz temiz; ikinci fazda üç kayıt çakıştı ve çakışan satırlar rapora eklendi.",
            ),
            text_message(
                Role::Tool,
                "resolve çıktısı: çakışan üç kayıt el ile birleştirildi, günlüğe yazıldı.",
            ),
            text_message(
                Role::Assistant,
                "Birleştirme tamamlandı; envanter sayacı güncellendi ve yedek arşiv yenilendi.",
            ),
            text_message(
                Role::Assistant,
                "Arşiv boyutu 42 megabayta ulaştı; günlük kayıtları da saklandı.",
            ),
            text_message(Role::User, "Şimdi fark analizini yaz."),
        ]
    }

    #[tokio::test]
    async fn under_budget_leaves_transcript_untouched() {
        let summarizer = ExtractiveSummarizer::new();
        let messages = sample_transcript();
        let outcome = compress_over_budget(&messages, u64::MAX, &summarizer)
            .await
            .unwrap();
        assert!(!outcome.compressed);
        assert_eq!(outcome.messages, messages);
        assert_eq!(outcome.summary_index, None);
        assert_eq!(outcome.estimated_before, outcome.estimated_after);
    }

    #[tokio::test]
    async fn over_budget_replaces_middle_with_single_summary_line() {
        let summarizer = ExtractiveSummarizer::new();
        let messages = sample_transcript();
        // Küçük bütçe: kesin aşım (orta dilim ~10 cümle; özet cap'le
        // seçildiği için tahmin GERÇEKTEN küçülür).
        let budget = 10;
        let outcome = compress_over_budget(&messages, budget, &summarizer)
            .await
            .unwrap();

        assert!(outcome.compressed);
        assert_eq!(outcome.summarized_span, (1, 10));
        // head + özet + tail(son user satırı): 3 satır.
        assert_eq!(outcome.messages.len(), 3);
        assert_eq!(outcome.messages[0], messages[0]);
        assert_eq!(outcome.summary_index, Some(1));
        assert_eq!(outcome.messages[1].role, Role::User);
        assert!(
            outcome.messages[1].text().starts_with(SUMMARY_HEADER),
            "özet satırı başlıklı olmalı"
        );
        assert_eq!(outcome.messages[2], *messages.last().unwrap());
        assert!(outcome.estimated_after < outcome.estimated_before);
    }

    #[tokio::test]
    async fn keeps_active_user_request_unsummarized() {
        let summarizer = ExtractiveSummarizer::new();
        let messages = sample_transcript();
        let outcome = compress_over_budget(&messages, 10, &summarizer)
            .await
            .unwrap();
        let last = outcome.messages.last().unwrap();
        assert_eq!(last.role, Role::User);
        assert_eq!(last.text(), "Şimdi fark analizini yaz.");
    }

    #[tokio::test]
    async fn without_user_rows_keeps_last_row_as_tail() {
        let summarizer = ExtractiveSummarizer::new();
        let messages = vec![
            text_message(Role::System, "sistem"),
            text_message(Role::Assistant, "bir"),
            text_message(Role::Assistant, "iki"),
            text_message(Role::Assistant, "üç"),
        ];
        // Bütçe, girdi tahmininin KESİN altında olmalı (tahmin ≈ 5 token;
        // eşitlik no-op tetikler).
        let outcome = compress_over_budget(&messages, 1, &summarizer)
            .await
            .unwrap();
        assert!(outcome.compressed);
        assert_eq!(outcome.messages.len(), 3);
        assert_eq!(outcome.messages[0], messages[0]);
        assert_eq!(outcome.messages[2], messages[3]);
        assert_eq!(outcome.summarized_span, (1, 3));
    }

    #[tokio::test]
    async fn unsplittable_transcript_is_safe_noop() {
        let summarizer = ExtractiveSummarizer::new();
        let messages = vec![
            text_message(Role::User, "tek satır"),
            text_message(Role::Assistant, "cevap"),
        ];
        let outcome = compress_over_budget(&messages, 1, &summarizer)
            .await
            .unwrap();
        assert!(!outcome.compressed);
        assert_eq!(outcome.messages, messages);
    }

    #[tokio::test]
    async fn empty_transcript_is_noop() {
        let summarizer = ExtractiveSummarizer::new();
        let outcome = compress_over_budget(&[], 0, &summarizer).await.unwrap();
        assert!(!outcome.compressed);
        assert!(outcome.messages.is_empty());
    }

    #[tokio::test]
    async fn summary_uses_the_extractive_model_content() {
        let summarizer = ExtractiveSummarizer::new().with_max_chars(10_000);
        let messages = sample_transcript();
        let outcome = compress_over_budget(&messages, 10, &summarizer)
            .await
            .unwrap();
        let summary_line = outcome.messages[outcome.summary_index.unwrap()].text();
        // Çıkarımsal özet kaynağı cümlelerden terim taşır (LLM'siz determinizm).
        assert!(
            summary_line.contains("envanter") || summary_line.contains("depo"),
            "özet içeriği: {summary_line}"
        );
    }

    #[test]
    fn tool_results_budget_bridges_the_region_allocator() {
        // 200K referans pencerede TOOL RESULTS = 154.500 (docs/07 §3.2 tablosu).
        assert_eq!(tool_results_budget(200_000).unwrap(), 154_500);
        // 100K pencere oranla ölçeklenir: 73.250.
        assert_eq!(tool_results_budget(100_000).unwrap(), 73_250);
        assert!(tool_results_budget(8_000).is_err());
    }
}
