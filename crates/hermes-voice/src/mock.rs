//! Betikli sahte motorlar — offline testler (gerçek ağ YOK).
//!
//! [`MockStt`] sıralı betikten transkript döndürür; [`MockTts`] sentezlenen
//! metinleri kaydeder ve deterministik sinüs tonu üretir (ses verisi
//! boş-olmayan örneklerle test edilebilsin).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio::sync::mpsc;

use crate::error::VoiceError;
use crate::frame::AudioFrame;
use crate::stt::{SttEngine, SttStream, Transcript, TranscriptEvent};
use crate::tts::{TtsChunk, TtsEngine, VoiceResult};

/// Mock motorların ortak saati: her `transcribe` çağrısı bir "adım"tır —
/// betik sırayla adım başına bir metin tüketir.
#[derive(Debug)]
pub struct MockStt {
    script: Arc<Mutex<VecDeque<String>>>,
    /// Akış başına beslemede kaç kelime `Partial` edilir.
    words_per_feed: usize,
}

impl MockStt {
    /// Betikli mock: her çağrı sıradaki betik girdisini döndürür.
    #[must_use]
    pub fn new<I, S>(script: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            script: Arc::new(Mutex::new(script.into_iter().map(Into::into).collect())),
            words_per_feed: 2,
        }
    }

    /// Besleme başına `Partial` kelime sayısını ayarlar.
    #[must_use]
    pub fn with_words_per_feed(mut self, words: usize) -> Self {
        self.words_per_feed = words.max(1);
        self
    }

    /// Betikte kalan girdi sayısı.
    #[must_use]
    pub fn remaining(&self) -> usize {
        match self.script.lock() {
            Ok(script) => script.len(),
            Err(_) => 0,
        }
    }

    /// Sıradaki betik girdisini çeker.
    fn pop_next(&self) -> Result<String, VoiceError> {
        match self.script.lock() {
            Ok(mut script) => script.pop_front().ok_or(VoiceError::ScriptExhausted),
            Err(_) => Err(VoiceError::Stt("betik kilidi zehirlendi".into())),
        }
    }
}

/// [`MockStt`] akış oturumu: beslemelerde `Partial`, kapanışta `Final`
/// (birikmiş tam metin — beslenen + kalan kelimeler).
pub struct MockSttStream {
    /// Akışı sürdüren betik girdisinin kelimeleri.
    words: VecDeque<String>,
    /// Besleme başına Partial kelime sayısı.
    words_per_feed: usize,
    /// Bugüne dek söylenen kelimeler (Final bu birikimdir).
    spoken: Vec<String>,
    finished: bool,
}

#[async_trait]
impl SttStream for MockSttStream {
    async fn feed(&mut self, _frame: &AudioFrame) -> Result<Vec<TranscriptEvent>, VoiceError> {
        if self.finished {
            return Err(VoiceError::StreamClosed);
        }
        let mut partial_words = Vec::with_capacity(self.words_per_feed);
        for _ in 0..self.words_per_feed {
            if let Some(word) = self.words.pop_front() {
                partial_words.push(word);
            }
        }
        if partial_words.is_empty() {
            return Ok(Vec::new());
        }
        self.spoken.extend(partial_words.iter().cloned());
        Ok(vec![TranscriptEvent::Partial {
            text: partial_words.join(" "),
        }])
    }

    async fn finish(&mut self) -> Result<Transcript, VoiceError> {
        if self.finished {
            return Err(VoiceError::StreamClosed);
        }
        self.finished = true;
        while let Some(word) = self.words.pop_front() {
            self.spoken.push(word);
        }
        Ok(Transcript::new(self.spoken.join(" ")).with_meta(None, Some(1.0)))
    }
}

#[async_trait]
impl SttEngine for MockStt {
    async fn transcribe(&self, _audio: &AudioFrame) -> Result<Transcript, VoiceError> {
        let text = self.pop_next()?;
        Ok(Transcript::new(text).with_meta(None, Some(1.0)))
    }

    async fn open_stream(&self) -> Result<Box<dyn SttStream>, VoiceError> {
        let text = self.pop_next()?;
        let words: VecDeque<String> = text.split_whitespace().map(str::to_owned).collect();
        Ok(Box::new(MockSttStream {
            words,
            words_per_feed: self.words_per_feed,
            spoken: Vec::new(),
            finished: false,
        }))
    }
}

/// [`MockTts`] yapılandırması.
#[derive(Debug, Clone)]
pub struct MockTtsConfig {
    /// Üretilen çerçevelerin örnekleme hızı.
    pub sample_rate: u32,
    /// Ton frekansı (Hz).
    pub tone_hz: f32,
    /// Genlik (i16 tavanın oranıyla; güvenli 0..32_000 aralığı).
    pub amplitude: i16,
    /// Metindeki her karakter için milisaniye.
    pub ms_per_char: u32,
}

impl Default for MockTtsConfig {
    /// 16 kHz, 440 Hz, ±8000, 20 ms/karakter.
    fn default() -> Self {
        Self {
            sample_rate: 16_000,
            tone_hz: 440.0,
            amplitude: 8_000,
            ms_per_char: 20,
        }
    }
}

/// Betikli/sızdıran TTS mock'u.
#[derive(Debug, Clone)]
pub struct MockTts {
    config: MockTtsConfig,
    synthesized: Arc<Mutex<Vec<String>>>,
}

impl Default for MockTts {
    /// Varsayılan yapılandırma.
    fn default() -> Self {
        Self::new()
    }
}

impl MockTts {
    /// Varsayılan yapılandırma.
    #[must_use]
    pub fn new() -> Self {
        Self::with_config(MockTtsConfig::default())
    }

    /// Özel yapılandırma.
    #[must_use]
    pub fn with_config(config: MockTtsConfig) -> Self {
        Self {
            config,
            synthesized: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Bugüne kadar sentezlenen metinler (sırayla).
    #[must_use]
    pub fn synthesized_texts(&self) -> Vec<String> {
        match self.synthesized.lock() {
            Ok(synthesized) => synthesized.clone(),
            Err(_) => Vec::new(),
        }
    }

    /// Karakter sayısına göre süre ve deterministik sinüs tonu.
    fn tone_frame(&self, duration_ms: u32) -> AudioFrame {
        let sample_count = ((u64::from(self.config.sample_rate) * u64::from(duration_ms) / 1_000)
            as usize)
            .min(4_000_000);
        let mut samples = Vec::with_capacity(sample_count);
        let step =
            2.0 * std::f32::consts::PI * self.config.tone_hz / self.config.sample_rate as f32;
        for index in 0..sample_count {
            let value = (step * index as f32).sin() * self.config.amplitude as f32;
            samples.push(value as i16);
        }
        AudioFrame::from_i16(self.config.sample_rate, &samples)
    }

    fn record(&self, text: &str) {
        if let Ok(mut synthesized) = self.synthesized.lock() {
            synthesized.push(text.to_owned());
        }
    }
}

#[async_trait]
impl TtsEngine for MockTts {
    async fn synthesize(&self, text: &str, _voice: Option<&str>) -> Result<AudioFrame, VoiceError> {
        self.record(text);
        let duration = (text.chars().count() as u32).saturating_mul(self.config.ms_per_char);
        Ok(self.tone_frame(duration.max(10)))
    }

    async fn synthesize_chunks(
        &self,
        text: &str,
        _voice: Option<&str>,
    ) -> Result<mpsc::Receiver<VoiceResult<TtsChunk>>, VoiceError> {
        self.record(text);
        let (tx, rx) = mpsc::channel(8);
        let config = self.config.clone();
        let words: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
        tokio::spawn(async move {
            let engine = MockTts::with_config(config);
            let total = words.len();
            for (index, word) in words.iter().enumerate() {
                let duration = (word.chars().count() as u32)
                    .saturating_mul(engine.config.ms_per_char)
                    .max(10);
                let chunk = TtsChunk {
                    frame: engine.tone_frame(duration),
                    last: index + 1 == total,
                };
                if tx.send(Ok(chunk)).await.is_err() {
                    return; // tüketici kapandı
                }
            }
            if total == 0 {
                let _ = tx
                    .send(Ok(TtsChunk {
                        frame: engine.tone_frame(10),
                        last: true,
                    }))
                    .await;
            }
        });
        Ok(rx)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[tokio::test]
    async fn mock_stt_pops_script_in_order_then_exhausts() {
        let stt = MockStt::new(["birinci", "ikinci"]);
        let silence = AudioFrame::silence(16_000, 10);

        let first = stt.transcribe(&silence).await.unwrap();
        assert_eq!(first.text, "birinci");
        assert_eq!(first.confidence, Some(1.0));

        let second = stt.transcribe(&silence).await.unwrap();
        assert_eq!(second.text, "ikinci");
        assert!(matches!(
            stt.transcribe(&silence).await,
            Err(VoiceError::ScriptExhausted)
        ));
    }

    #[tokio::test]
    async fn mock_stt_stream_partials_then_final() {
        let stt = MockStt::new(["merhaba dünya hoş geldin"]);
        let mut stream = stt.open_stream().await.unwrap();
        let silence = AudioFrame::silence(16_000, 10);

        let first = stream.feed(&silence).await.unwrap();
        assert_eq!(
            first,
            vec![TranscriptEvent::Partial {
                text: "merhaba dünya".into()
            }]
        );
        let second = stream.feed(&silence).await.unwrap();
        assert_eq!(
            second,
            vec![TranscriptEvent::Partial {
                text: "hoş geldin".into()
            }]
        );
        let none = stream.feed(&silence).await.unwrap();
        assert!(none.is_empty());

        let final_transcript = stream.finish().await.unwrap();
        assert_eq!(final_transcript.text, "merhaba dünya hoş geldin");
        assert!(matches!(
            stream.finish().await,
            Err(VoiceError::StreamClosed)
        ));
        assert!(matches!(
            stream.feed(&silence).await,
            Err(VoiceError::StreamClosed)
        ));
    }

    #[tokio::test]
    async fn mock_tts_records_and_emits_silence_free_frames() {
        let tts = MockTts::new();
        let frame = tts.synthesize("selam", None).await.unwrap();
        assert_eq!(frame.sample_rate, 16_000);
        assert!(!frame.to_i16().iter().all(|sample| *sample == 0));
        assert_eq!(tts.synthesized_texts(), vec!["selam".to_owned()]);
    }

    #[tokio::test]
    async fn mock_tts_chunks_end_with_last_flag() {
        let tts = MockTts::new();
        let mut rx = tts.synthesize_chunks("bir iki üç", None).await.unwrap();
        let mut flags = Vec::new();
        while let Some(chunk) = rx.recv().await {
            flags.push(chunk.unwrap().last);
        }
        assert_eq!(flags, vec![false, false, true]);
        assert_eq!(tts.synthesized_texts(), vec!["bir iki üç".to_owned()]);
    }
}
