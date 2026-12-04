//! Sınırlı (bounded) çıktı arabelleği ve canlı akış aboneliği iskeleti.
//!
//! docs/10-adapters.md §5.7 ("output streaming") ve §15.6 kararına göre: her akış
//! sabit üst sınırlı bir ring buffer'a yazılır; üst sınır aşılırsa **baştan**
//! atılır (tail korunur) ve atılan byte sayacı tutulur. Bellek patlamasına karşı
//! tek savunma hattı budur: sonsuz çıktı üreten süreç bile sınırlı bellek kullanır.
//!
//! Canlı izleme (`OutputStream::subscribe` karşılığı) Phase 2'nin ProcessRegistry
//! işidir; bu modül yalnızca **tip ve abonelik iskeletini** hazır eder:
//! [`OutputBuffer::enable_broadcast`] ile açılan bir `tokio::sync::broadcast`
//! kanalına her push bir [`OutputChunk`] olarak duyurulur. Abone yoksa duyuru
//! maliyetsizdir (hata sessizce yutulur).

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard};

use tokio::sync::broadcast;

/// Akış başına üst sınır: 1 MiB (docs/10 §5.3 native backend notu, görev sözleşmesi).
pub const MAX_STREAM_BYTES: usize = 1_048_576;

/// Canlı izleme kanalında taşınan olası veri (Phase 2 canlı API iskeleti).
///
/// `seq`, üretici sırasındaki monoton artan numaradır; abone lag durumunda
/// kayıp aralıkları `Lagged` hatası + `seq` karşılaştırması üzerinden algılanır.
#[derive(Debug, Clone)]
pub struct OutputChunk {
    /// Üretici sırasındaki monoton artan parça numarası (1'den başlar).
    pub seq: u64,
    /// Ham çıktı parçası (arabellek kırpımından ÖNCE alınan gerçek veri).
    pub data: Vec<u8>,
}

/// Sınırlı ring buffer: yeni veri eklenirken üst sınır aşılırsa baştan atılır.
///
/// Tüm metotlar kısa kritik bölümler içerdikinden `std::sync::Mutex` kullanır;
/// async bağlamda kilit tutarken `await` YOKTUR (docs §5.7'deki `tokio::sync::Mutex`
/// yerine bilinçli seçim: kısa bölüm + poison toleransı).
pub struct OutputBuffer {
    inner: Mutex<Inner>,
}

struct Inner {
    capacity: usize,
    buf: VecDeque<u8>,
    /// Üst sınır aşımı nedeniyle baştan atılan toplam byte.
    dropped: u64,
    /// Arabelleğe sunulan (atılanlar dahil) toplam byte.
    total: u64,
    /// Son üretilen `OutputChunk::seq` değeri.
    seq: u64,
    tx: Option<broadcast::Sender<OutputChunk>>,
}

impl OutputBuffer {
    /// Verilen kapasiteyle arabellek oluşturur; kapasite en az 1'e yuvarlanır.
    pub fn new(capacity: usize) -> Self {
        Self {
            inner: Mutex::new(Inner {
                capacity: capacity.max(1),
                buf: VecDeque::new(),
                dropped: 0,
                total: 0,
                seq: 0,
                tx: None,
            }),
        }
    }

    /// Yapılandırılan üst sınır (byte).
    pub fn capacity(&self) -> usize {
        self.lock().capacity
    }

    /// Şu an arabellekte tutulan byte sayısı (kapasiteyi geçmez).
    pub fn len(&self) -> usize {
        self.lock().buf.len()
    }

    /// Arabellek boş mu?
    pub fn is_empty(&self) -> bool {
        self.lock().buf.is_empty()
    }

    /// Başından atılan toplam byte sayısı.
    pub fn dropped_bytes(&self) -> u64 {
        self.lock().dropped
    }

    /// Arabelleğe sunulan toplam byte (atılanlar dahil) — akış hacmi denetimi için.
    pub fn total_bytes(&self) -> u64 {
        self.lock().total
    }

    /// Son `n` byte'ı döndürür; `n` içerikten büyükse tüm içeriği döndürür.
    pub fn tail(&self, n: usize) -> Vec<u8> {
        let g = self.lock();
        let start = g.buf.len().saturating_sub(n);
        g.buf.iter().skip(start).copied().collect()
    }

    /// Arabellekte kalan tüm içeriğin kopyası (en fazla `capacity` byte).
    pub fn snapshot(&self) -> Vec<u8> {
        self.lock().buf.iter().copied().collect()
    }

    /// Arabelleği boşaltır; sayaçlar (`dropped`/`total`) korunur.
    pub fn clear(&self) {
        let mut g = self.lock();
        g.buf.clear();
    }

    /// Arabelleğe veri ekler; üst sınır aşılırsa BAŞTAN atar (tail korunur) ve
    /// atılan miktarı [`Self::dropped_bytes`] sayacına ekler.
    ///
    /// Aynı veri, kırpımdan bağımsız olarak ham hâliyle broadcast kanalına (açıksa)
    /// duyurulur — canlı abone akışın tamamını görür, yalnızca `snapshot` sınırlıdır.
    pub fn push(&self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        let mut g = self.lock();
        g.total += data.len() as u64;
        g.seq += 1;
        if let Some(tx) = &g.tx {
            // Abone yoksa/lag'de ise hata döner — canlı izlemede beklenen durum, yutulur.
            let _ = tx.send(OutputChunk {
                seq: g.seq,
                data: data.to_vec(),
            });
        }
        let cap = g.capacity;
        if data.len() >= cap {
            // Tek parça kapasiteyi aşıyor: eski içerik + fazlalık baştan gider,
            // yalnızca gelen verinin SON `cap` byte'ı tutulur.
            let excess = (data.len() - cap) as u64;
            g.dropped += excess + g.buf.len() as u64;
            g.buf.clear();
            g.buf.extend(data[data.len() - cap..].iter().copied());
        } else {
            g.buf.extend(data.iter().copied());
            let excess = g.buf.len().saturating_sub(cap);
            if excess > 0 {
                g.dropped += excess as u64;
                g.buf.drain(..excess);
            }
        }
    }

    /// Phase 2 canlı izleme iskeleti: verilen kanal kapasitesiyle broadcast'ı açar
    /// ve `self`'i o kanalın üreticisi yapar. Tek kanal; tekrar çağrı kanalı değiştirir.
    pub fn enable_broadcast(&self, capacity: usize) {
        let mut g = self.lock();
        let (tx, _) = broadcast::channel(capacity.max(1));
        g.tx = Some(tx);
    }

    /// Canlı izleme aboneliği; broadcast açık değilse `None` (Phase 2'de registry
    /// her süreç için kanalı açar ve `OutputStream::subscribe` sözleşmesini taşır).
    pub fn subscribe(&self) -> Option<broadcast::Receiver<OutputChunk>> {
        self.lock().tx.as_ref().map(broadcast::Sender::subscribe)
    }

    /// Poison toleranslı kilit: panik eden bir akış işi tüm backend'i kilitlemesin.
    fn lock(&self) -> MutexGuard<'_, Inner> {
        match self.inner.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

impl std::fmt::Debug for OutputBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let g = self.lock();
        f.debug_struct("OutputBuffer")
            .field("capacity", &g.capacity)
            .field("len", &g.buf.len())
            .field("dropped", &g.dropped)
            .field("total", &g.total)
            .field("broadcast", &g.tx.is_some())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Küçük push'lar arabelleğe düzgün yazılır; snapshot/tail tutarlıdır.
    #[test]
    fn push_and_snapshot() {
        let buf = OutputBuffer::new(16);
        buf.push(b"hello ");
        buf.push(b"world");
        assert_eq!(buf.len(), 11);
        assert_eq!(buf.snapshot(), b"hello world");
        assert_eq!(buf.tail(5), b"world");
        assert_eq!(buf.tail(100), b"hello world");
        assert_eq!(buf.dropped_bytes(), 0);
        assert_eq!(buf.total_bytes(), 11);
    }

    /// Üst sınır aşımı: baştan atılır, tail korunur, sayaç artar.
    #[test]
    fn overflow_drops_head_keeps_tail() {
        let buf = OutputBuffer::new(8);
        buf.push(b"12345"); // 5 byte
        buf.push(b"67890"); // toplam 10 → 2 byte baştan atılır
        assert_eq!(buf.len(), 8);
        assert_eq!(buf.snapshot(), b"34567890");
        assert_eq!(buf.dropped_bytes(), 2);
        assert_eq!(buf.total_bytes(), 10);
        assert_eq!(buf.tail(4), b"7890");
    }

    /// Gelen tek parça kapasiteden büyükse: yalnızca son `capacity` byte tutulur.
    #[test]
    fn oversized_single_push_keeps_last_bytes() {
        let buf = OutputBuffer::new(4);
        buf.push(b"abcdefgh"); // 8 byte → son 4 byte
        assert_eq!(buf.snapshot(), b"efgh");
        assert_eq!(buf.dropped_bytes(), 4);
    }

    /// clear içerik temizler, sayaçları korur.
    #[test]
    fn clear_keeps_counters() {
        let buf = OutputBuffer::new(4);
        buf.push(b"abcdef");
        buf.clear();
        assert!(buf.is_empty());
        assert_eq!(buf.dropped_bytes(), 2);
        assert_eq!(buf.total_bytes(), 6);
    }

    /// Broadcast iskeleti: abone her push'u ham hâliyle, seq artan alır.
    #[test]
    fn broadcast_skeleton_delivers_chunks() {
        let buf = OutputBuffer::new(4);
        assert!(buf.subscribe().is_none(), "broadcast kapalıyken abone yok");
        buf.enable_broadcast(4);
        let mut rx = match buf.subscribe() {
            Some(rx) => rx,
            None => panic!("broadcast açıkken abone dönmeliydi"),
        };
        buf.push(b"abc"); // buffer 3 byte tutar
        buf.push(b"defg"); // buffer kırpılır ama duyuru ham 4 byte taşır
        match rx.try_recv() {
            Ok(chunk) => {
                assert_eq!(chunk.seq, 1);
                assert_eq!(chunk.data, b"abc");
            }
            Err(err) => panic!("ilk duyuru beklenirdi, hata: {err}"),
        }
        match rx.try_recv() {
            Ok(chunk) => {
                assert_eq!(chunk.seq, 2);
                assert_eq!(chunk.data, b"defg");
            }
            Err(err) => panic!("ikinci duyuru beklenirdi, hata: {err}"),
        }
        // Abone yokken push hata üretmez.
        drop(rx);
        buf.push(b"zz");
    }
}
