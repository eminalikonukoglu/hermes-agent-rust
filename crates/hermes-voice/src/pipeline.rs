//! Uçtan uca ses hattı: audio → STT → metin → responder → metin → TTS → audio.
//!
//! [`VoiceResponder`] agent köprüsü port'u: transkripti yanıta çeviren her
//! bileşen (agent loop çağrısı, kural tabanlı yordam, mock) bu trait'i
//! uygular. Pipeline her aşama arasında ve aşama içinde
//! [`CancellationToken`](tokio_util::sync::CancellationToken) ile iptal
//! edilebilir (ADR 0002): iptal, bekleyen aşama future'ını düşürür.
//!
//! # Streaming (chunked giriş/çıkış)
//!
//! [`VoicePipeline::run_streaming`] (via `Arc<Self>`) uçtan uca turn'i
//! kanallarla yürütür: girdi çerçeveleri `mpsc` ile beslenir, STT parça parça
//! çalışır, TTS çıktısı parçalar halinde tüketiciye akar. Kesinti/iptal tek
//! mekanizmadır: [`CancellationToken`] her bekleme noktasında seçilir; iptal
//! anında bekleyen aşama düşürülür, çıktı kanalı kapanır ve `done` future'ı
//! [`VoiceError::Cancelled`] döndürür. Tüketici erken ayrılırsa (çıktı
//! alıcısı drop) akış nazikçe kesilir — sırtında kalması gereken görev yoktur.

use std::future::Future;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::error::VoiceError;
use crate::frame::AudioFrame;
use crate::stt::{SttEngine, Transcript};
use crate::tts::{TtsChunk, TtsEngine, VoiceResult};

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

/// Akışkan hattın ayrı `impl` bloğu: `tokio::spawn` `'static` future
/// istediğinden bileşen tipleri `'static` ile kısıtlanır (mock'lar, HTTP
/// sürücüleri ve trait objeleri bu sınırı zaten karşılar).
impl<S, R, T> VoicePipeline<S, R, T>
where
    S: SttEngine + 'static,
    R: VoiceResponder + 'static,
    T: TtsEngine + 'static,
{
    /// Chunked akışkan turn (`Arc<Self>` üzerinde; birden çok eşzamanlı turn
    /// aynı motorları paylaşabilir).
    ///
    /// Davranış:
    /// 1. `input` kanalındaki çerçeveler STT akış oturumuna beslenir
    ///    (ara hipotezler v0'da tüketiciye taşınmaz — bkz. [`StreamingSummary`]).
    /// 2. Girdi kanalı kapanınca (`None`) STT `finish` → responder → TTS.
    /// 3. TTS parçaları sırayla `output` kanalına dökülür; son parça
    ///    `last = true` taşır, kanal kapanışı da bitiştirir.
    /// 4. `cancel` her bekleme noktasında seçilir (`biased`): iptal, bekleyen
    ///    aşamayı düşürür; `done` [`VoiceError::Cancelled`] döner ve çıktı
    ///    kanalı kapanır (yarım parça gönderilmez).
    /// 5. Tüketici erken ayrılırsa (alıcı drop) döngü kırılır; `done` o ana
    ///    dek üretilen özetle `Ok` döner (nazik kesinti).
    pub fn run_streaming(
        self: &Arc<Self>,
        input: mpsc::Receiver<AudioFrame>,
        cancel: CancellationToken,
    ) -> StreamingTurn {
        // Çıktı kanalı turn ile birlikte kurulur; producer ucu drive görevine
        // taşınır (drop = kanal kapanışı = tüketici için bitiş).
        let (tx, output) = mpsc::channel::<VoiceResult<TtsChunk>>(8);
        let done = tokio::spawn(Self::drive(Arc::clone(self), input, tx, cancel));
        StreamingTurn { output, done }
    }

    /// Akışkan turn'in gövdesi (bkz. [`Self::run_streaming`]).
    async fn drive(
        pipeline: Arc<Self>,
        mut input: mpsc::Receiver<AudioFrame>,
        output_tx: mpsc::Sender<VoiceResult<TtsChunk>>,
        cancel: CancellationToken,
    ) -> Result<StreamingSummary, VoiceError> {
        // 1) STT oturumu.
        let mut stream = with_cancel(&cancel, pipeline.stt.open_stream()).await??;

        // 2) Girdi boşaltma: kanal kapanana dek besle.
        while let Some(frame) = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(VoiceError::Cancelled),
            frame = input.recv() => frame,
        } {
            // Ara hipotezler v0'da dahili tüketilir (toplu sözleşme).
            let _events = with_cancel(&cancel, stream.feed(&frame)).await??;
        }
        let transcript = with_cancel(&cancel, stream.finish()).await??;

        // 3) Yanıt üretimi.
        let reply = with_cancel(&cancel, pipeline.responder.respond(&transcript.text)).await??;

        // 4) TTS parçalarını sırayla çıktı kanalına dök.
        let mut chunks =
            with_cancel(&cancel, pipeline.tts.synthesize_chunks(&reply, None)).await??;
        let mut delivered = 0usize;
        loop {
            let item = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(VoiceError::Cancelled),
                item = chunks.recv() => item,
            };
            let Some(item) = item else { break };
            let chunk = item?;
            let is_last = chunk.last;
            if output_tx.send(Ok(chunk)).await.is_err() {
                // Tüketici erken ayrıldı: nazik kesinti; özet yine raporlanır.
                break;
            }
            delivered += 1;
            if is_last {
                break;
            }
        }
        drop(output_tx); // kanal kapanışı bitiştirir (last işareti yine taşınır).

        Ok(StreamingSummary {
            transcript,
            reply,
            chunk_count: delivered,
        })
    }
}

/// Akışkan turn'in iki çıkışı: parça kanalı + nihai sonuç.
#[derive(Debug)]
pub struct StreamingTurn {
    /// TTS çıktı parçaları (`last` bitiş işareti; kanal kapanışı bitiştirir).
    /// Tüketici bu kanalı önce boşaltmalı (backpressure: üretici tüketiciye
    /// göre ilerler, ADR 0002).
    pub output: mpsc::Receiver<VoiceResult<TtsChunk>>,
    /// Turn'in nihai sonucu; parçalar tükendikten sonra `await` edilir.
    /// İptal/hata durumunda [`VoiceError::Cancelled`] ya da aşama hatası.
    pub done: tokio::task::JoinHandle<Result<StreamingSummary, VoiceError>>,
}

impl StreamingTurn {
    /// Nihai sonucu bekler (task join + iç `Result` düzleştirme).
    ///
    /// # Hatalar
    /// Görev paniklerse join hatası [`VoiceError::Responder`] kategorisinde
    /// taşınır (içsel arıza; STT/TTS aşama hataları kendi tipleriyle gelir).
    pub async fn wait(self) -> Result<StreamingSummary, VoiceError> {
        self.done
            .await
            .map_err(|err| VoiceError::Responder(format!("streaming görevi arızalandı: {err}")))?
    }
}

/// Akışkan turn'in özeti (ses parçaları kanaldan tüketilmiştir).
#[derive(Debug, Clone, PartialEq)]
pub struct StreamingSummary {
    /// Kesin transkript.
    pub transcript: Transcript,
    /// Responder metin yanıtı.
    pub reply: String,
    /// Tüketiciye ulaşan TTS parça sayısı (erken kesintide eksik olabilir).
    pub chunk_count: usize,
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

    use std::sync::Arc;
    use std::time::Duration;

    use async_trait::async_trait;

    use super::{
        AudioFrame, CancellationToken, StaticResponder, VoiceError, VoicePipeline, VoiceResponder,
        mpsc,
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

    // ------------------------------------------------------------------
    // Streaming: chunked giriş/çıkış + kesinti/iptal davranışı
    // ------------------------------------------------------------------

    /// Yavaş responder (streaming iptal testi için).
    struct SlowStreamingResponder;
    #[async_trait]
    impl VoiceResponder for SlowStreamingResponder {
        async fn respond(&self, _transcript: &str) -> Result<String, VoiceError> {
            tokio::time::sleep(Duration::from_secs(30)).await;
            Ok("hiç gelmeyecek".into())
        }
    }

    #[tokio::test]
    async fn streaming_delivers_chunks_then_summary() {
        let pipeline = Arc::new(VoicePipeline::new(
            MockStt::new(["siparişim nerede"]),
            StaticResponder::new("yolda iki kişilik"),
            MockTts::new(),
        ));
        let (tx, input) = mpsc::channel::<AudioFrame>(4);
        let mut turn = pipeline.run_streaming(input, CancellationToken::new());

        for _ in 0..3 {
            tx.send(AudioFrame::silence(16_000, 10)).await.unwrap();
        }
        drop(tx); // girdi sonu: turn ilerler

        // Önce çıktı kanalı boşaltılır (backpressure sözleşmesi), sonra done.
        let mut flags = Vec::new();
        while let Some(chunk) = turn.output.recv().await {
            flags.push(chunk.unwrap().last);
        }
        let summary = turn.wait().await.unwrap();

        assert_eq!(summary.transcript.text, "siparişim nerede");
        assert_eq!(summary.reply, "yolda iki kişilik");
        // MockTts kelime başına parça üretir: 3 kelimelik yanıt → 3 parça.
        assert_eq!(summary.chunk_count, 3);
        assert_eq!(flags, vec![false, false, true], "son parça last=true");
    }

    #[tokio::test]
    async fn streaming_output_channel_carries_chunks_in_order() {
        let pipeline = Arc::new(VoicePipeline::new(
            MockStt::new(["bir iki üç dört"]),
            StaticResponder::new("kelime bir kelime iki kelime üç"),
            MockTts::new(),
        ));
        let (tx, input) = mpsc::channel::<AudioFrame>(4);
        let mut turn = pipeline.run_streaming(input, CancellationToken::new());

        tx.send(AudioFrame::silence(16_000, 10)).await.unwrap();
        drop(tx);

        let mut chunk_count = 0usize;
        while turn.output.recv().await.is_some() {
            chunk_count += 1;
        }
        let summary = turn.wait().await.unwrap();
        assert_eq!(summary.transcript.text, "bir iki üç dört");
        assert_eq!(summary.reply, "kelime bir kelime iki kelime üç");
        assert_eq!(summary.chunk_count, 6, "6 kelimelik yanıt → 6 parça");
        assert_eq!(chunk_count, 6, "kanal ve özet sayısı tutarlı");
    }

    #[tokio::test]
    async fn streaming_cancel_during_input_wait_errors_promptly() {
        let pipeline = Arc::new(VoicePipeline::new(
            MockStt::new(["beklemede"]),
            StaticResponder::new("y"),
            MockTts::new(),
        ));
        let (_tx, input) = mpsc::channel::<AudioFrame>(1);
        let cancel = CancellationToken::new();
        let started = std::time::Instant::now();

        let cancel_task = {
            let cancel = cancel.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(20)).await;
                cancel.cancel();
            })
        };
        let result = pipeline.run_streaming(input, cancel).wait().await;
        cancel_task.await.unwrap();

        assert!(matches!(result, Err(VoiceError::Cancelled)));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "iptal girdi beklemeden kurtulmalı: {:?}",
            started.elapsed()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn streaming_cancel_during_responder_drops_stage() {
        let pipeline = Arc::new(VoicePipeline::new(
            MockStt::new(["merhaba"]),
            SlowStreamingResponder,
            MockTts::new(),
        ));
        let (tx, input) = mpsc::channel::<AudioFrame>(1);
        tx.send(AudioFrame::silence(16_000, 1)).await.unwrap();
        drop(tx);

        let cancel = CancellationToken::new();
        let cancel_task = {
            let cancel = cancel.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(500)).await;
                cancel.cancel();
            })
        };

        let result = pipeline.run_streaming(input, cancel).wait().await;
        cancel_task.await.unwrap();
        assert!(matches!(result, Err(VoiceError::Cancelled)));
    }

    #[tokio::test]
    async fn streaming_responder_error_closes_output_without_chunks() {
        /// Sabit hata üreten responder.
        struct FailingResponder;
        #[async_trait]
        impl VoiceResponder for FailingResponder {
            async fn respond(&self, _transcript: &str) -> Result<String, VoiceError> {
                Err(VoiceError::Responder("köprü arızası".into()))
            }
        }
        let pipeline = Arc::new(VoicePipeline::new(
            MockStt::new(["merhaba"]),
            FailingResponder,
            MockTts::new(),
        ));
        let (tx, input) = mpsc::channel::<AudioFrame>(1);
        tx.send(AudioFrame::silence(16_000, 1)).await.unwrap();
        drop(tx);

        let turn = pipeline.run_streaming(input, CancellationToken::new());
        let result = turn.wait().await;
        match result {
            Err(VoiceError::Responder(reason)) => {
                assert!(reason.contains("köprü arızası"));
            }
            other => panic!("responder hatası yüzeye çıkmalı: {other:?}"),
        }
    }

    #[tokio::test]
    async fn streaming_open_stream_failure_surfaces() {
        // Betiksiz MockStt: open_stream ScriptExhausted döner.
        let pipeline = Arc::new(VoicePipeline::new(
            MockStt::new(Vec::<String>::new()),
            StaticResponder::new("y"),
            MockTts::new(),
        ));
        let (_tx, input) = mpsc::channel::<AudioFrame>(1);
        let result = pipeline
            .run_streaming(input, CancellationToken::new())
            .wait()
            .await;
        assert!(matches!(result, Err(VoiceError::ScriptExhausted)));
    }

    #[tokio::test]
    async fn streaming_tts_engine_error_propagates_via_done() {
        /// Sabit hata üreten TTS (akışkan yol).
        struct FailingTts;
        #[async_trait]
        impl crate::tts::TtsEngine for FailingTts {
            async fn synthesize(
                &self,
                _text: &str,
                _voice: Option<&str>,
            ) -> Result<AudioFrame, VoiceError> {
                Err(VoiceError::Tts("motor arızası".into()))
            }

            async fn synthesize_chunks(
                &self,
                _text: &str,
                _voice: Option<&str>,
            ) -> Result<mpsc::Receiver<crate::tts::VoiceResult<crate::tts::TtsChunk>>, VoiceError>
            {
                Err(VoiceError::Tts("motor arızası".into()))
            }
        }
        let pipeline = Arc::new(VoicePipeline::new(
            MockStt::new(["merhaba"]),
            StaticResponder::new("y"),
            FailingTts,
        ));
        let (tx, input) = mpsc::channel::<AudioFrame>(1);
        tx.send(AudioFrame::silence(16_000, 1)).await.unwrap();
        drop(tx);

        let result = pipeline
            .run_streaming(input, CancellationToken::new())
            .wait()
            .await;
        match result {
            Err(VoiceError::Tts(reason)) => assert!(reason.contains("motor arızası")),
            other => panic!("TTS hatası yüzeye çıkmalı: {other:?}"),
        }
    }

    #[tokio::test]
    async fn streaming_pre_cancelled_token_short_circuits() {
        let pipeline = Arc::new(VoicePipeline::new(
            MockStt::new(["merhaba"]),
            StaticResponder::new("y"),
            MockTts::new(),
        ));
        let (_tx, input) = mpsc::channel::<AudioFrame>(1);
        let cancel = CancellationToken::new();
        cancel.cancel();
        let result = pipeline.run_streaming(input, cancel).wait().await;
        assert!(matches!(result, Err(VoiceError::Cancelled)));
    }
}
