//! Uçtan uca ses hattı: audio → STT → metin → responder → metin → TTS → audio.
//!
//! [`VoiceResponder`] agent köprüsü port'u: transkripti yanıta çeviren her
//! bileşen (agent loop çağrısı, kural tabanlı yordam, mock) bu trait'i
//! uygular. Pipeline her aşama arasında ve aşama içinde
//! [`CancellationToken`](tokio_util::sync::CancellationToken) ile iptal
//! edilebilir (ADR 0002): iptal, bekleyen aşama future'ını düşürür.

use std::future::Future;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::error::VoiceError;
use crate::frame::AudioFrame;
use crate::stt::{SttEngine, Transcript};
use crate::tts::TtsEngine;

/// Transkripti yanıta çeviren köprü (agent çağrısı ya da basit kural).
#[async_trait]
pub trait VoiceResponder: Send + Sync {
    /// Verilen metne yanıt üretir.
    ///
    /// # Hatalar
    /// [`VoiceError::Responder`] — köprü hatası.
    async fn respond(&self, transcript: &str) -> Result<String, VoiceError>;
}

/// Sabit yanıt veren test/demo responder.
#[derive(Debug, Clone)]
pub struct StaticResponder {
    reply: String,
}

impl StaticResponder {
    /// Sabit yanıt.
    #[must_use]
    pub fn new(reply: impl Into<String>) -> Self {
        Self {
            reply: reply.into(),
        }
    }
}

#[async_trait]
impl VoiceResponder for StaticResponder {
    async fn respond(&self, _transcript: &str) -> Result<String, VoiceError> {
        Ok(self.reply.clone())
    }
}

/// Bir turun bütünsel sonucu.
#[derive(Debug, Clone)]
pub struct VoiceExchange {
    /// Tanınan konuşma.
    pub transcript: Transcript,
    /// Responder'ın metin yanıtı.
    pub reply: String,
    /// Yanıtın sesleştirilmiş hali.
    pub audio: AudioFrame,
}

impl VoiceExchange {
    /// Turu çekirdek mesaj dizisine çevirir: `[user, assistant]`.
    #[must_use]
    pub fn into_messages(self) -> Vec<hermes_core::Message> {
        vec![
            hermes_core::Message::user(self.transcript.text),
            hermes_core::Message::assistant_text(self.reply),
        ]
    }
}

/// Ses hattı bileşimi.
pub struct VoicePipeline<S, R, T> {
    stt: S,
    responder: R,
    tts: T,
}

impl<S: SttEngine, R: VoiceResponder, T: TtsEngine> VoicePipeline<S, R, T> {
    /// Bileşenlerle hattı kurar.
    #[must_use]
    pub fn new(stt: S, responder: R, tts: T) -> Self {
        Self {
            stt,
            responder,
            tts,
        }
    }

    /// Tek turlu akış: STT → responder → TTS.
    ///
    /// `cancel` sinyali her aşamada seçilir; iptal edilmiş token anında
    /// [`VoiceError::Cancelled`] döndürür, çalışmakta olan aşama düşürülür.
    pub async fn run(
        &self,
        audio: AudioFrame,
        cancel: &CancellationToken,
    ) -> Result<VoiceExchange, VoiceError> {
        let transcript = with_cancel(cancel, self.stt.transcribe(&audio)).await??;
        let reply = with_cancel(cancel, self.responder.respond(&transcript.text)).await??;
        let audio_out = with_cancel(cancel, self.tts.synthesize(&reply, None)).await??;
        Ok(VoiceExchange {
            transcript,
            reply,
            audio: audio_out,
        })
    }
}

/// Future'ı iptal token'ına karşı yarıştırır.
///
/// `biased` modu: token önce sınanır — önceden iptal edilmişse bekleyen
/// future hiç poll edilmez (deterministik kısa devre).
async fn with_cancel<F: Future>(
    cancel: &CancellationToken,
    future: F,
) -> Result<F::Output, VoiceError>
where
{
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(VoiceError::Cancelled),
        output = future => Ok(output),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::time::Duration;

    use async_trait::async_trait;

    use super::{
        AudioFrame, CancellationToken, StaticResponder, VoiceError, VoicePipeline, VoiceResponder,
    };
    use crate::mock::{MockStt, MockTts};

    /// Yavaş responder: 30 sn bekler (start_paused simülasyonla atlanır).
    struct SlowResponder;
    #[async_trait]
    impl VoiceResponder for SlowResponder {
        async fn respond(&self, _transcript: &str) -> Result<String, VoiceError> {
            tokio::time::sleep(Duration::from_secs(30)).await;
            Ok("hiç gelmeyecek".into())
        }
    }

    #[tokio::test]
    async fn pipeline_runs_full_flow_with_mocks() {
        let pipeline = VoicePipeline::new(
            MockStt::new(["siparişim nerede"]),
            StaticResponder::new("yolda, 20 dakika"),
            MockTts::new(),
        );
        let exchange = pipeline
            .run(AudioFrame::silence(16_000, 50), &CancellationToken::new())
            .await
            .unwrap();

        assert_eq!(exchange.transcript.text, "siparişim nerede");
        assert_eq!(exchange.reply, "yolda, 20 dakika");
        assert!(!exchange.audio.to_i16().iter().all(|sample| *sample == 0));

        let messages = exchange.into_messages();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].text(), "siparişim nerede");
        assert_eq!(messages[1].text(), "yolda, 20 dakika");
    }

    #[tokio::test]
    async fn pre_cancelled_token_short_circuits() {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let pipeline = VoicePipeline::new(
            MockStt::new(["x"]),
            StaticResponder::new("y"),
            MockTts::new(),
        );
        let result = pipeline.run(AudioFrame::silence(16_000, 1), &cancel).await;
        assert!(matches!(result, Err(VoiceError::Cancelled)));
    }

    #[tokio::test(start_paused = true)]
    async fn cancel_mid_flight_drops_pending_stage() {
        let pipeline = VoicePipeline::new(MockStt::new(["merhaba"]), SlowResponder, MockTts::new());
        let cancel = CancellationToken::new();
        let cancel_task = {
            let cancel = cancel.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(500)).await;
                cancel.cancel();
            })
        };

        let started = std::time::Instant::now();
        let result = pipeline.run(AudioFrame::silence(16_000, 1), &cancel).await;
        cancel_task.await.unwrap();

        assert!(matches!(result, Err(VoiceError::Cancelled)));
        // Paused saat: 500 ms sanal sürede biter, gerçek duvar saatiyle kısa.
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn exhausted_script_surfaces_as_stt_error() {
        let pipeline = VoicePipeline::new(
            MockStt::new(Vec::<String>::new()),
            StaticResponder::new("y"),
            MockTts::new(),
        );
        let result = pipeline
            .run(AudioFrame::silence(16_000, 1), &CancellationToken::new())
            .await;
        assert!(matches!(result, Err(VoiceError::ScriptExhausted)));
    }
}
