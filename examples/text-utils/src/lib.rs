//! # text-utils — HERMES Tool ABI v0 tam özellikli örnek plugin
//!
//! Üç tool ile **argüman doğrulama + hata sözleşmesi** örneği (examples
//! ailesinin tam hâli; `echo` minimal, `greeter` import yüzeyi —
//! bkz. `docs/17-plugin-sdk.md`):
//!
//! | Tool | Girdi sözleşmesi | Çıktı zarfı |
//! | ---- | ---------------- | ----------- |
//! | `word-count` | `text` string (zorunlu; boş olabilir) | `{"chars":N,"lines":N,"words":N}` |
//! | `slugify` | `text` string + `separator` opsiyonel (1-4 basit ASCII) | `{"slug":"…"}` |
//! | `reverse` | `text` string (UTF-8 skaler-farkında ters çevirme) | `{"reversed":"…"}` |
//!
//! ## Hata sözleşmesi (bu örneğin ana dersi)
//!
//! Her doğrulama hatası model-görür hata zarfıyla döner — akış
//! düşmez, sessiz varsayılan KULLANILMAZ:
//!
//! ```json
//! {"ok":false,"error":"word-count: 'text' üyesi (string) zorunlu"}
//! ```
//!
//! Kurallar: hata metni `<tool>: <neden>` biçiminde başlar, hangi
//! üyenin/lan tipin hatalı olduğunu söyler ve düzeltme ipucu taşır.
//! Host bu metni `ToolOutput::Err` gövdesine çevirir (modele gider).
//!
//! ## JSON string çözümleme/kodlama kararları
//!
//! - **Çözümleme (istek → misafir):** basit kaçışlar (`\\`, `\"`,
//!   `\/`, `\b`, `\f`, `\n`, `\r`, `\t`) çözülür; `\uXXXX` kaçı
//!   REDDEDİLİR (honest-sınırlılık: misafir tam Unicode çözümleyici
//!   taşımak yerine net bir hata verir — örneği küçük tutar).
//! - **Kodlama (misafir → yanıt):** `"`, `\` ve 0x20-altı kontrol
//!   baytları `\u00XX` kaçışına çevrilir; ≥0x80 baytlar ham geçer
//!   (UTF-8 korunur).
//! - **`reverse` UTF-8 skaler-farkındadır:** baytları değil Unicode
//!   skalerlerini ters çevirir (çok baytlı karakterler bozulmaz).
//! - **Sınırlar:** çözülen metin 4 KiB'yi aşarsa hata; `slugify`
//!   çıktısı 64 baytta durur; yalnız ASCII harfler küçültülür
//!   (yerelleştirme yerine belgelenmiş davranış).

#![cfg_attr(all(target_arch = "wasm32", not(test)), no_std)]

/// `tools()` çıktısı: üç tool (ABI: JSON dizi). Şemalar JSON Schema
/// (2020-12) nesneleridir; `required` + `properties` doğrulama
/// sözleşmesini yansıtır. (Byte-string literal ASCII şartı nedeniyle
/// açıklamalar İngilizcedir.)
static TOOLS_JSON: &[u8] = br#"[
 {"name":"word-count","description":"Counts words, chars (unicode scalars) and lines of the text","parameters":{"type":"object","required":["text"],"properties":{"text":{"type":"string"}}}},
 {"name":"slugify","description":"Slugifies the text: ascii lowercase, non-alnum becomes separator, max 64 bytes","parameters":{"type":"object","required":["text"],"properties":{"text":{"type":"string"},"separator":{"type":"string"}}}},
 {"name":"reverse","description":"Reverses the text by unicode scalars (multi-byte safe)","parameters":{"type":"object","required":["text"],"properties":{"text":{"type":"string"}}}}
]"#;

/// Tool adları (istek `name` alanıyla eşleşir).
const WORD_COUNT: &[u8] = b"word-count";
const SLUGIFY: &[u8] = b"slugify";
const REVERSE: &[u8] = b"reverse";

/// Yanıt tamponu kapasitesi (bayt).
const RESPONSE_CAP: usize = 4096;

/// Çözülen metin tamponu (aynı zamanda metin boyut sınırı).
const TEXT_CAP: usize = 4096;

/// Slug çıktı sınırı (bayt).
const SLUG_MAX_BYTES: usize = 64;

/// Varsayılan slug ayracı.
const SLUG_SEPARATOR_DEFAULT: &[u8] = b"-";

/// Separator üst sınırı (bayt).
const SEPARATOR_MAX_BYTES: usize = 4;

/// `push_json_escaped` için küçük harf onaltılık rakamları.
const HEX: &[u8; 16] = b"0123456789abcdef";

// ─────────────────────────────────────────────────────────────────────────────
// Yazıcı + JSON string kodlama
// ─────────────────────────────────────────────────────────────────────────────

/// Bayt dizisi yazıcı: sığmayan yazıda `None` (sessiz kırpma yok).
struct Writer<'a> {
    out: &'a mut [u8],
    pos: usize,
}

impl<'a> Writer<'a> {
    fn new(out: &'a mut [u8]) -> Self {
        Self { out, pos: 0 }
    }

    fn push(&mut self, bytes: &[u8]) -> Option<()> {
        let end = self.pos.checked_add(bytes.len())?;
        if end > self.out.len() {
            return None;
        }
        self.out[self.pos..end].copy_from_slice(bytes);
        self.pos = end;
        Some(())
    }

    /// İçeriği JSON string gövdesi olarak yazar: `"`, `\` ve 0x20-altı
    /// kontrol baytları kaçılır; ≥0x80 baytlar ham geçer (UTF-8 korunur).
    fn push_json_escaped(&mut self, content: &[u8]) -> Option<()> {
        for &byte in content {
            match byte {
                b'"' => self.push(b"\\\"")?,
                b'\\' => self.push(b"\\\\")?,
                0x00..=0x1F => {
                    self.push(b"\\u00")?;
                    let hex = [HEX[(byte >> 4) as usize], HEX[(byte & 0x0F) as usize]];
                    self.push(&hex)?;
                }
                other => {
                    let byte_arr = [other];
                    self.push(&byte_arr)?;
                }
            }
        }
        Some(())
    }

    /// Sayıyı ondalık olarak yazar (no_std: tampon + geri yazım).
    fn push_decimal(&mut self, mut value: usize) -> Option<()> {
        if value == 0 {
            return self.push(b"0");
        }
        // usize en çok ~20 hanedir (64-bit → 20).
        let mut digits = [0u8; 20];
        let mut count = 0usize;
        while value > 0 {
            digits[count] = b'0' + (value % 10) as u8;
            value /= 10;
            count += 1;
        }
        while count > 0 {
            count -= 1;
            let one = [digits[count]];
            self.push(&one)?;
        }
        Some(())
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// JSON string çözümleme (kaçış çözümü; \u red)
// ─────────────────────────────────────────────────────────────────────────────

/// String çözümleme hataları (hata zarfı metinlerine ölçeklenir).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DecodeError {
    /// Çözülen içerik hedef tampona sığmadı (metin sınırı).
    TooLong,
    /// Desteklenmeyen/bozuk kaçış dizisi (`\uXXXX` ya da yarım kaçış).
    BadEscape,
}

/// JSON string İÇERİĞİNİ (tırnaklar hariç) çözümler: basit kaçışlar
/// çözülür, `\uXXXX` reddedilir, diğer baytlar ham kopyalanır.
/// Dönen değer: yazılan bayt sayısı.
fn decode_json_string(content: &[u8], out: &mut [u8]) -> Result<usize, DecodeError> {
    let mut pos = 0usize;
    let mut i = 0usize;
    while i < content.len() {
        let byte = content[i];
        if byte != b'\\' {
            if pos >= out.len() {
                return Err(DecodeError::TooLong);
            }
            out[pos] = byte;
            pos += 1;
            i += 1;
            continue;
        }
        // Kaçış: bir sonraki bayt zorunlu.
        let Some(&escaped) = content.get(i + 1) else {
            return Err(DecodeError::BadEscape); // yarım kaçış
        };
        let decoded: u8 = match escaped {
            b'"' => b'"',
            b'\\' => b'\\',
            b'/' => b'/',
            b'b' => 0x08,
            b'f' => 0x0C,
            b'n' => b'\n',
            b'r' => b'\r',
            b't' => b'\t',
            b'u' => {
                // Honest sınırlılık: \uXXXX çözümlenmez, net hata verir.
                return Err(DecodeError::BadEscape);
            }
            _ => return Err(DecodeError::BadEscape),
        };
        if pos >= out.len() {
            return Err(DecodeError::TooLong);
        }
        out[pos] = decoded;
        pos += 1;
        i += 2;
    }
    Ok(pos)
}

// ─────────────────────────────────────────────────────────────────────────────
// İstek tarama yardımcıları (echo örneğiyle aynı çekirdek)
// ─────────────────────────────────────────────────────────────────────────────

/// `start`'taki JSON string'inin kapanış tırnağından SONRAKİ dizin.
fn string_end(buf: &[u8], start: usize) -> Option<usize> {
    if buf.get(start) != Some(&b'"') {
        return None;
    }
    let mut i = start + 1;
    while i < buf.len() {
        match buf[i] {
            b'\\' => i += 2,
            b'"' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

/// `start`'ta başlayan JSON değerinin SONRAKİ dizini (değer dahil).
fn value_end(buf: &[u8], start: usize) -> Option<usize> {
    match *buf.get(start)? {
        b'"' => string_end(buf, start),
        b'{' | b'[' => {
            let mut depth = 0usize;
            let mut i = start;
            while i < buf.len() {
                match buf[i] {
                    b'"' => {
                        i = string_end(buf, i)?;
                        continue;
                    }
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(i + 1);
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            None
        }
        _ => {
            let mut i = start;
            while i < buf.len() && buf[i] != b',' && buf[i] != b'}' {
                i += 1;
            }
            while i > start && matches!(buf[i - 1], b' ' | b'\t' | b'\n' | b'\r') {
                i -= 1;
            }
            Some(i)
        }
    }
}

/// Üst düzey nesnede `key` üyesinin değer token aralığı (sıra-bağımsız).
fn find_raw_value(buf: &[u8], key: &str) -> Option<core::ops::Range<usize>> {
    let mut i = skip_ws(buf, 0);
    if buf.get(i) != Some(&b'{') {
        return None;
    }
    i += 1;
    let mut found: Option<core::ops::Range<usize>> = None;
    loop {
        i = skip_ws(buf, i);
        match buf.get(i) {
            Some(b'}') => return found,
            Some(b'"') => {}
            _ => return None,
        }
        let key_end = string_end(buf, i)?;
        let key_span = i + 1..key_end - 1;
        i = skip_ws(buf, key_end);
        if buf.get(i) != Some(&b':') {
            return None;
        }
        i = skip_ws(buf, i + 1);
        let vstart = i;
        let vend = value_end(buf, vstart)?;
        if found.is_none() && buf[key_span] == *key.as_bytes() {
            found = Some(vstart..vend);
        }
        i = skip_ws(buf, vend);
        match buf.get(i) {
            Some(b',') => i += 1,
            Some(b'}') => return found,
            _ => return None,
        }
    }
}

/// `[i..)` aralığındaki boşlukları atlar.
fn skip_ws(buf: &[u8], mut i: usize) -> usize {
    while i < buf.len() && matches!(buf[i], b' ' | b'\t' | b'\n' | b'\r') {
        i += 1;
    }
    i
}

/// `key` üyesinin string İÇERİĞİ (tırnaklar hariç; basit ASCII şartı —
/// separator gibi güvenli gömme gerektiren alanlar için).
fn find_plain_string_value(buf: &[u8], key: &str) -> Option<core::ops::Range<usize>> {
    let span = find_raw_value(buf, key)?;
    if span.end - span.start < 2 {
        return None;
    }
    if buf.get(span.start) != Some(&b'"') || buf.get(span.end - 1) != Some(&b'"') {
        return None;
    }
    let inner = span.start + 1..span.end - 1;
    let content = &buf[inner.clone()];
    if content
        .iter()
        .all(|&b| (0x20..=0x7E).contains(&b) && b != b'"' && b != b'\\')
    {
        Some(inner)
    } else {
        None
    }
}

/// `key` üyesinin string TIRNAKLARI DAHİL ham aralığı (kaçış/Unicode
/// taşıyabilir — `text` alanı için kullanılır).
fn find_quoted_string_span(buf: &[u8], key: &str) -> Option<core::ops::Range<usize>> {
    let span = find_raw_value(buf, key)?;
    if span.end - span.start < 2 {
        return None;
    }
    if buf.get(span.start) != Some(&b'"') || buf.get(span.end - 1) != Some(&b'"') {
        return None;
    }
    Some(span)
}

/// `args` değerinin JSON NESNESİ olduğunu doğrular.
fn args_is_object(args: &[u8]) -> bool {
    args.first() == Some(&b'{')
}

// ─────────────────────────────────────────────────────────────────────────────
// Tool iş mantıkları (saf; native test edilebilir)
// ─────────────────────────────────────────────────────────────────────────────

/// UTF-8 skaler sayısı: baştama baytları (`10xxxxxx` OLMAYAN) sayar.
/// Girdi host'tan gelir ve her zaman geçerli UTF-8'dir (serde_json).
const fn utf8_scalar_count(bytes: &[u8]) -> usize {
    let mut count = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] & 0xC0 != 0x80 {
            count += 1;
        }
        i += 1;
    }
    count
}

/// Kelime + satır sayımı. Kelime: ASCII boşluk (` `, `\t`, `\n`, `\r`,
/// `\x0B`, `\x0C`) olmayan en uzun diziler; ≥0x80 baytlar kelime
/// parçasıdır. Satır: `\n` sayısı + 1 (boş metin 0 satır).
const fn word_and_line_count(content: &[u8]) -> (usize, usize) {
    let mut words = 0usize;
    let mut in_word = false;
    let mut newlines = 0usize;
    let mut i = 0usize;
    while i < content.len() {
        let byte = content[i];
        let is_ws = matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C);
        if is_ws {
            in_word = false;
            if byte == b'\n' {
                newlines += 1;
            }
        } else if !in_word {
            in_word = true;
            words += 1;
        }
        i += 1;
    }
    let lines = if content.is_empty() { 0 } else { newlines + 1 };
    (words, lines)
}

/// Slug yazımı: ASCII A-Z → a-z; `a-z`/`0-9` korunur; diğer her bayt
/// (Unicode dahil) ayraç olur; ardışık ayraçlar tekilleşir; uç
/// ayraçlar bırakılmaz; `SLUG_MAX_BYTES`'te durur.
fn push_slug(w: &mut Writer<'_>, content: &[u8], separator: &[u8]) -> Option<()> {
    let mut pending_separator = false;
    let mut emitted = 0usize;
    for &byte in content {
        match byte {
            b'A'..=b'Z' => {
                if flush_separator(w, separator, &mut pending_separator, &mut emitted)? {
                    break; // sınır: dur (belgelenmiş davranış; sessiz kırpma değil)
                }
                if emitted >= SLUG_MAX_BYTES {
                    break;
                }
                let lowered = [byte + 32];
                w.push(&lowered)?;
                emitted += 1;
            }
            b'a'..=b'z' | b'0'..=b'9' => {
                if flush_separator(w, separator, &mut pending_separator, &mut emitted)? {
                    break;
                }
                if emitted >= SLUG_MAX_BYTES {
                    break;
                }
                let kept = [byte];
                w.push(&kept)?;
                emitted += 1;
            }
            _ => pending_separator = true,
        }
    }
    Some(())
}

/// Bekleyen ayracı (sınavdan geçmişse) yazar. Sınır aşıldıysa
/// `Some(true)` döner (çağıran yazarı durdurur). Baştaki ayracın
/// önüne geçer (`emitted == 0` iken hiçbir şey yazmaz).
fn flush_separator(
    w: &mut Writer<'_>,
    separator: &[u8],
    pending: &mut bool,
    emitted: &mut usize,
) -> Option<bool> {
    if !*pending {
        return Some(false);
    }
    *pending = false;
    if *emitted == 0 {
        return Some(false); // baştaki ayraç: bırak
    }
    if *emitted + separator.len() > SLUG_MAX_BYTES {
        return Some(true); // sınır: dur
    }
    w.push(separator)?;
    *emitted += separator.len();
    Some(false)
}

/// Ters çeviriyi skaler-farkında yazar: sondan başa her skalerin
/// (baştama + devamlı baytları) bayt dizisini ham yazar.
fn push_reversed(w: &mut Writer<'_>, content: &[u8]) -> Option<()> {
    let mut end = content.len();
    while end > 0 {
        let mut start = end - 1;
        while start > 0 && content[start] & 0xC0 == 0x80 {
            start -= 1; // devam baytı: skaler başlangıcına geri yürü
        }
        w.push(&content[start..end])?;
        end = start;
    }
    Some(())
}

/// Başarı zarfı (`word-count`): karakter/satır/kelime alanları.
fn compose_word_count_response(out: &mut [u8], content: &[u8]) -> Option<usize> {
    let (words, lines) = word_and_line_count(content);
    let chars = utf8_scalar_count(content);
    let mut w = Writer::new(out);
    w.push(b"{\"ok\":true,\"value\":{\"chars\":")?;
    w.push_decimal(chars)?;
    w.push(b",\"lines\":")?;
    w.push_decimal(lines)?;
    w.push(b",\"words\":")?;
    w.push_decimal(words)?;
    w.push(b"}}")?;
    Some(w.pos)
}

/// Başarı zarfı (`slugify`): slug alanı (JSON-kaçışlı). Slug önce
/// karış tamponunda kurulur (sınır davranışı burada uygulanır), sonra
/// tek kod yoluyla kaçışlı yazılır.
fn compose_slug_response(out: &mut [u8], content: &[u8], separator: &[u8]) -> Option<usize> {
    let mut scratch = [0u8; SLUG_MAX_BYTES + SEPARATOR_MAX_BYTES];
    // Ödünç kapsamı: yazıcı (writer) burada ölür; dilim (slice) sonrasında alınır.
    let slug_len = {
        let mut scratch_writer = Writer::new(&mut scratch);
        if push_slug(&mut scratch_writer, content, separator).is_none() {
            return None;
        }
        scratch_writer.pos
    };
    let slug = &scratch[..slug_len];
    let mut w = Writer::new(out);
    w.push(b"{\"ok\":true,\"value\":{\"slug\":\"")?;
    w.push_json_escaped(slug)?;
    w.push(b"\"}}")?;
    Some(w.pos)
}

/// Başarı zarfı (`reverse`): reversed alanı (JSON-kaçışlı). Ters
/// çevirme önce karış tamponunda yapılır (skaler sırası), sonra
/// kaçışlı yazılır.
fn compose_reverse_response(out: &mut [u8], content: &[u8]) -> Option<usize> {
    let mut scratch = [0u8; TEXT_CAP];
    // Ödünç kapsamı: yazıcı (writer) burada ölür; dilim (slice) sonrasında alınır.
    let reversed_len = {
        let mut scratch_writer = Writer::new(&mut scratch);
        if push_reversed(&mut scratch_writer, content).is_none() {
            return None;
        }
        scratch_writer.pos
    };
    let reversed = &scratch[..reversed_len];
    let mut w = Writer::new(out);
    w.push(b"{\"ok\":true,\"value\":{\"reversed\":\"")?;
    w.push_json_escaped(reversed)?;
    w.push(b"\"}}")?;
    Some(w.pos)
}

/// Hata zarfı: `{"ok":false,"error":"<neden>"}`. `reason` tırnak/
/// ters-bölü taşıMAMALIDIR (gömme güvenliği); UTF-8 çok baytlı
/// karakterler JSON string içinde geçerlidir ve ham geçer.
fn compose_error_response(out: &mut [u8], reason: &[u8]) -> Option<usize> {
    let mut w = Writer::new(out);
    w.push(b"{\"ok\":false,\"error\":\"")?;
    w.push(reason)?;
    w.push(b"\"}")?;
    Some(w.pos)
}

// ─────────────────────────────────────────────────────────────────────────────
// wasm32 misafir bağlaması (yalnız gerçek wasm derlemelerinde)
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(all(target_arch = "wasm32", not(test)))]
mod guest {
    use core::arch::wasm32;
    use core::sync::atomic::{AtomicUsize, Ordering};

    use super::{
        args_is_object, compose_error_response, compose_reverse_response, compose_slug_response,
        compose_word_count_response, decode_json_string, find_plain_string_value,
        find_quoted_string_span, find_raw_value, DecodeError, RESPONSE_CAP, REVERSE,
        SEPARATOR_MAX_BYTES, SLUGIFY, SLUG_SEPARATOR_DEFAULT, TEXT_CAP, TOOLS_JSON, WORD_COUNT,
    };

    /// Panik = trap: host `WasmError::Trap` üretir (fail-closed).
    #[panic_handler]
    fn panic(_info: &core::panic::PanicInfo) -> ! {
        wasm32::unreachable()
    }

    extern "C" {
        /// rustc/lld'nin ürettiği yığın başlangıcı (statik verinin sonu).
        static __heap_base: u8;
    }

    /// Yığın imleci (0 = henüz başlatılmadı → `__heap_base`).
    static HEAP: AtomicUsize = AtomicUsize::new(0);

    /// `__heap_base` globalinin adres değeri.
    fn heap_base() -> usize {
        // SAFETY: lld tarafından tanımlanan immutable global; adresi
        // yığın başlangıcıdır. Tek kanallı wasm'de değişmez.
        unsafe { &__heap_base as *const u8 as usize }
    }

    /// Host→misafir tampon ayırma (ABI). Sığmazsa/büyüme reddedilirse
    /// `-1` (host `Protocol` hatası üretir).
    #[no_mangle]
    pub extern "C" fn alloc(len: i32) -> i32 {
        if len <= 0 {
            return -1;
        }
        let len = len as usize;
        loop {
            let cur = HEAP.load(Ordering::Relaxed);
            let base = if cur == 0 { heap_base() } else { cur };
            let aligned = (base + 3) & !3;
            let Some(next) = aligned.checked_add(len) else {
                return -1;
            };
            let size_bytes = wasm32::memory_size(0) * 65_536;
            if next <= size_bytes {
                if HEAP
                    .compare_exchange(cur, next, Ordering::Relaxed, Ordering::Relaxed)
                    .is_ok()
                {
                    return aligned as i32;
                }
                continue;
            }
            let deficit = next - size_bytes;
            let pages = deficit.div_ceil(65_536);
            let prev = wasm32::memory_grow(0, pages);
            if prev == usize::MAX {
                return -1;
            }
        }
    }

    /// Tool listesi (ABI): sabit JSON.
    #[no_mangle]
    pub extern "C" fn tools() -> i64 {
        pack(TOOLS_JSON.as_ptr() as usize, TOOLS_JSON.len())
    }

    /// Tek tool çağrısı (ABI): istek çözümle → tool sözleşmesi → zarf.
    #[no_mangle]
    pub extern "C" fn call_tool(ptr: i32, len: i32) -> i64 {
        let Some(req) = guest_slice(ptr, len) else {
            return error_reply("istek tamponu okunamadı");
        };
        if req.first() != Some(&b'{') {
            return error_reply("istek üst düzey JSON nesnesi değil");
        }
        let Some(name) = find_plain_string_value(req, "name") else {
            return error_reply("istek çözümlenemedi ('name' üyesi yok ya da güvenli ASCII değil)");
        };

        let Some(args) = find_raw_value(req, "args") else {
            return error_reply("istek çözümlenemedi ('args' üyesi yok)");
        };
        if !args_is_object(&req[args.clone()]) {
            return error_reply("'args' JSON nesnesi olmalı");
        }
        let args = &req[args];

        if req[name.clone()] == *WORD_COUNT {
            return word_count_tool(args);
        }
        if req[name.clone()] == *SLUGIFY {
            return slugify_tool(args);
        }
        if req[name.clone()] == *REVERSE {
            return reverse_tool(args);
        }
        // İçerik basit ASCII olduğu doğrulandı → zarfa ham gömülebilir.
        let mut msg = [0u8; 160];
        let mut used = 0usize;
        for src in [b"bilinmeyen tool: ".as_slice(), &req[name]] {
            if used + src.len() > msg.len() {
                return error_reply("bilinmeyen tool");
            }
            msg[used..used + src.len()].copy_from_slice(src);
            used += src.len();
        }
        match core::str::from_utf8(&msg[..used]) {
            Ok(text) => error_reply(text),
            Err(_) => error_reply("bilinmeyen tool"),
        }
    }

    /// Ortak sözleşme: `text` üyesi string OLMALI; çözülmüş içerik
    /// çağrılan işleve verilir. Her hata model-görür zarfla döner —
    /// akış düşmez, sessiz varsayılan yoktur. Hata metinleri
    /// `<tool>: <neden>` önekli ve tırnak/ters-bölü TAŞIMAZ (zarf
    /// gömme güvenliği).
    fn with_decoded_text(tool: &[u8], run: impl FnOnce(&[u8]) -> i64, args: &[u8]) -> i64 {
        let Some(span) = find_quoted_string_span(args, "text") else {
            return tool_error(
                tool,
                "'text' üyesi (string) zorunlu; örnek: {'text':'merhaba'}",
            );
        };
        // Çözüm tamponu bu çağrının yığıtında yaşar; `run` onunla
        // bitmeden döner (öz-sahiplik: closure dışına taşınmaz).
        let mut buffer = [0u8; TEXT_CAP];
        match decode_json_string(&args[span.start + 1..span.end - 1], &mut buffer) {
            Ok(decoded_len) => run(&buffer[..decoded_len]),
            Err(DecodeError::TooLong) => tool_error(
                tool,
                "'text' çözülmüş 4096 bayt sınırını aşıyor; metni bölmeyi deneyin",
            ),
            Err(DecodeError::BadEscape) => tool_error(
                tool,
                "'text' u-kaçışı (unicode escape) desteklenmiyor; basit kaçışlar çözülür",
            ),
        }
    }

    /// Tool-önekli hata zarfı: `<tool>: <neden>` (tampon birleşimi;
    /// tırnak/ters-bölü yok — gömme güvenliği).
    fn tool_error(tool: &[u8], reason: &str) -> i64 {
        let mut msg = [0u8; 256];
        let mut used = 0usize;
        for src in [tool, b": ".as_slice(), reason.as_bytes()] {
            if used + src.len() > msg.len() {
                return error_reply("hata metni sınırı aşıldı");
            }
            msg[used..used + src.len()].copy_from_slice(src);
            used += src.len();
        }
        match core::str::from_utf8(&msg[..used]) {
            Ok(text) => error_reply(text),
            Err(_) => error_reply("hata metni bozuk"),
        }
    }

    fn word_count_tool(args: &[u8]) -> i64 {
        with_decoded_text(
            WORD_COUNT,
            |content| {
                let Some(resp) = response_slice() else {
                    return pack(0, 0);
                };
                match compose_word_count_response(resp, content) {
                    Some(n) => pack(resp.as_ptr() as usize, n),
                    None => tool_error(WORD_COUNT, "yanit tamponu asildi (4 KiB siniri)"),
                }
            },
            args,
        )
    }

    fn slugify_tool(args: &[u8]) -> i64 {
        with_decoded_text(
            SLUGIFY,
            |content| {
                // Separator: yoksa "-"; varsa basit ASCII + boyut sözleşmesi.
                let separator: &[u8] = match find_plain_string_value(args, "separator") {
                    None => SLUG_SEPARATOR_DEFAULT,
                    Some(span) => {
                        let bytes = &args[span.clone()];
                        if bytes.is_empty() {
                            return tool_error(SLUGIFY, "'separator' boş olamaz");
                        }
                        if bytes.len() > SEPARATOR_MAX_BYTES {
                            return tool_error(SLUGIFY, "'separator' 4 baytı aşamaz");
                        }
                        bytes
                    }
                };
                let Some(resp) = response_slice() else {
                    return pack(0, 0);
                };
                match compose_slug_response(resp, content, separator) {
                    Some(n) => pack(resp.as_ptr() as usize, n),
                    None => tool_error(SLUGIFY, "yanit tamponu asildi (4 KiB siniri)"),
                }
            },
            args,
        )
    }

    fn reverse_tool(args: &[u8]) -> i64 {
        with_decoded_text(
            REVERSE,
            |content| {
                let Some(resp) = response_slice() else {
                    return pack(0, 0);
                };
                match compose_reverse_response(resp, content) {
                    Some(n) => pack(resp.as_ptr() as usize, n),
                    None => tool_error(REVERSE, "yanit tamponu asildi (4 KiB siniri)"),
                }
            },
            args,
        )
    }

    /// Hata zarfı yolu: tampon ayır, hata zarfı yaz, paketle.
    /// `reason` tırnak/ters-bölü taşımamalıdır (gömme güvenliği).
    fn error_reply(reason: &str) -> i64 {
        let Some(resp) = response_slice() else {
            return pack(0, 0);
        };
        match compose_error_response(resp, reason.as_bytes()) {
            Some(n) => pack(resp.as_ptr() as usize, n),
            None => pack(0, 0),
        }
    }

    /// Yanıt tamponu: yığıttan `RESPONSE_CAP` bayt.
    ///
    /// # Güvenlik (SAFETY)
    /// Dilim yığıt ayrımcısından gelir; çağrı başına ayrılır ve yalnız
    /// bu fonksiyon zinciri yazar. wasm tek kanallıdır.
    fn response_slice() -> Option<&'static mut [u8]> {
        let ptr = alloc(RESPONSE_CAP as i32);
        if ptr < 0 {
            return None;
        }
        // SAFETY: `alloc` dönen adres en az RESPONSE_CAP bayt kullanılabilir
        // alan gösterir (yığıt sözleşmesi; büyüme yukarıda garanti edildi).
        Some(unsafe { core::slice::from_raw_parts_mut(ptr as usize as *mut u8, RESPONSE_CAP) })
    }

    /// Misafir belleğinden `[ptr, ptr+len)` dilimi (sınır denetimli).
    fn guest_slice(ptr: i32, len: i32) -> Option<&'static [u8]> {
        if ptr < 0 || len <= 0 {
            return None;
        }
        let (ptr, len) = (ptr as usize, len as usize);
        let size_bytes = wasm32::memory_size(0) * 65_536;
        if ptr.checked_add(len)? > size_bytes {
            return None;
        }
        // SAFETY: yukarıdaki sınır denetimi geçerli aralığı garanti eder.
        Some(unsafe { core::slice::from_raw_parts(ptr as *const u8, len) })
    }

    /// ABI paketleme: `(ptr: u32 << 32) | len: u32`.
    fn pack(ptr: usize, len: usize) -> i64 {
        let bits = ((ptr as u64) << 32) | (len as u64 & 0xFFFF_FFFF);
        bits as i64
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Native unit testler (host target — `cargo test`)
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn decoded(text_json: &str) -> Vec<u8> {
        let quoted = format!("\"{text_json}\"");
        let mut buf = vec![0u8; TEXT_CAP];
        let n = decode_json_string(quoted[1..quoted.len() - 1].as_bytes(), &mut buf)
            .expect("çözümleme başarılı olmalı");
        buf.truncate(n);
        buf
    }

    #[test]
    fn simple_escapes_are_decoded() {
        assert_eq!(decoded(r#"a\nb\tc\\d\"e\/f"#), b"a\nb\tc\\d\"e/f".to_vec());
    }

    #[test]
    fn unicode_escapes_are_rejected_with_clear_signal() {
        let mut buf = [0u8; TEXT_CAP];
        assert_eq!(decode_json_string(br#"\u00e9"#, &mut buf), Err(DecodeError::BadEscape));
        // Yarım kaçış da reddedilir.
        assert_eq!(decode_json_string(b"abc\\", &mut buf), Err(DecodeError::BadEscape));
    }

    #[test]
    fn oversized_text_is_reported() {
        let mut buf = [0u8; 8];
        assert_eq!(
            decode_json_string(b"123456789", &mut buf),
            Err(DecodeError::TooLong)
        );
    }

    #[test]
    fn utf8_scalar_count_counts_leading_bytes_only() {
        // "ğ" = 2 bayt, "i" = 1, "̇" birleştirici = 2 → 3 skaler, 5 bayt.
        let text = "ği̇".as_bytes();
        assert_eq!(text.len(), 5);
        assert_eq!(utf8_scalar_count(text), 3);
        assert_eq!(utf8_scalar_count(b"abc"), 3);
        assert_eq!(utf8_scalar_count(b""), 0);
    }

    #[test]
    fn word_and_line_counts_follow_contract() {
        assert_eq!(word_and_line_count(b""), (0, 0));
        assert_eq!(word_and_line_count(b"merhaba"), (1, 1));
        assert_eq!(word_and_line_count(b"merhaba dunya"), (2, 1));
        assert_eq!(word_and_line_count(b"a\nb\nc"), (3, 3));
        assert_eq!(word_and_line_count(b"  \t iki  kelime \r\n"), (2, 2));
        // Çok baytlı karakterler kelime parçasıdır.
        assert_eq!(word_and_line_count("ığdır".as_bytes()), (1, 1));
    }

    #[test]
    fn slugify_rules() {
        let render = |text: &str, sep: &[u8]| -> String {
            let mut buf = [0u8; 256];
            // Borrow kapsamı: yazıcı burada ölür; dilim sonrasında.
            let written = {
                let mut w = Writer::new(&mut buf);
                push_slug(&mut w, text.as_bytes(), sep).unwrap();
                w.pos
            };
            core::str::from_utf8(&buf[..written]).unwrap().to_owned()
        };
        // Unicode baytlar ayraç olur; ardışıklar tekilleşir (ü=2 bayt → 1 ayraç).
        assert_eq!(render("Merhaba Dünya", b"-"), "merhaba-d-nya");
        assert_eq!(render("Güzel Örnek", b"__"), "g__zel__rnek");
        assert_eq!(render("AB9", b"_"), "ab9");
        // Sınır: 64 baytta durur.
        let long = "a".repeat(100);
        assert_eq!(render(&long, b"-"), "a".repeat(SLUG_MAX_BYTES));
        // Baştaki/sondaki ayraçlar bırakılmaz.
        assert_eq!(render("--x--", b"-"), "x");
    }

    #[test]
    fn reverse_preserves_multibyte_scalars() {
        let mut buf = [0u8; 128];
        let written = {
            let mut w = Writer::new(&mut buf);
            push_reversed(&mut w, "ağβc".as_bytes()).unwrap();
            w.pos
        };
        assert_eq!(
            core::str::from_utf8(&buf[..written]).unwrap(),
            "cβğa",
            "skaler sırası ters, UTF-8 geçerli kalmalı"
        );
    }

    #[test]
    fn json_escaping_covers_quote_backslash_and_control() {
        let mut buf = [0u8; 64];
        // 0xC3 0xA9 = "é" UTF-8; 0x7F ve üstü ham geçer.
        let written = {
            let mut w = Writer::new(&mut buf);
            w.push_json_escaped(b"a\"b\\c\x01d\x7F\xC3\xA9").unwrap();
            w.pos
        };
        let text = core::str::from_utf8(&buf[..written]).unwrap();
        assert_eq!(text, "a\\\"b\\\\c\\u0001d\u{7F}é");
    }

    #[test]
    fn decimal_writes_into_writer() {
        let render = |value: usize| -> String {
            let mut buf = [0u8; 32];
            let written = {
                let mut w = Writer::new(&mut buf);
                w.push_decimal(value).unwrap();
                w.pos
            };
            core::str::from_utf8(&buf[..written]).unwrap().to_owned()
        };
        assert_eq!(render(0), "0");
        assert_eq!(render(7), "7");
        assert_eq!(render(123_456), "123456");
        assert_eq!(render(usize::MAX), "18446744073709551615");
    }

    #[test]
    fn envelopes_match_contract_shape() {
        let mut buf = [0u8; RESPONSE_CAP];
        // word-count: 20 bayt, 2 satır, 3 kelime.
        let n = compose_word_count_response(&mut buf, b"merhaba dunya\nikinci").unwrap();
        assert_eq!(
            core::str::from_utf8(&buf[..n]).unwrap(),
            r#"{"ok":true,"value":{"chars":20,"lines":2,"words":3}}"#
        );
        // slugify (varsayılan ayraç).
        let n = compose_slug_response(&mut buf, b"Selam Dunya", SLUG_SEPARATOR_DEFAULT).unwrap();
        assert_eq!(
            core::str::from_utf8(&buf[..n]).unwrap(),
            r#"{"ok":true,"value":{"slug":"selam-dunya"}}"#
        );
        // reverse (kaçışlı içerik: " tırnağı kaçışla döner).
        let n = compose_reverse_response(&mut buf, b"a\"b".as_slice()).unwrap();
        assert_eq!(
            core::str::from_utf8(&buf[..n]).unwrap(),
            r#"{"ok":true,"value":{"reversed":"b\"a"}}"#
        );
        // Hata zarfı: tool-önekli model-dostu ASCII metin.
        let n = compose_error_response(
            &mut buf,
            b"word-count: 'text' uyesi (string) zorunlu",
        )
        .unwrap();
        assert_eq!(
            core::str::from_utf8(&buf[..n]).unwrap(),
            r#"{"ok":false,"error":"word-count: 'text' uyesi (string) zorunlu"}"#
        );
    }

    #[test]
    fn tools_json_describes_three_tools() {
        for expected in [WORD_COUNT, SLUGIFY, REVERSE] {
            let needle: Vec<u8> = [b"\"name\":\"".as_slice(), expected, b"\"".as_slice()].concat();
            assert!(
                TOOLS_JSON.windows(needle.len()).any(|w| w == needle),
                "tools.json '{:?}' girdisini taşımalı",
                core::str::from_utf8(expected)
            );
        }
        // JSON biçimi ayrıştırılabilir (host tarafı şemasıyla uyum).
        let parsed: Vec<serde_json::Value> = serde_json::from_slice(TOOLS_JSON).unwrap();
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0]["name"], "word-count");
        assert_eq!(parsed[1]["name"], "slugify");
        assert_eq!(parsed[2]["name"], "reverse");
        assert!(parsed[0]["parameters"]["required"].is_array());
        assert_eq!(parsed[1]["parameters"]["properties"]["separator"]["type"], "string");
    }

    #[test]
    fn quoted_string_span_finds_unicode_content() {
        // "text" kaçış/Unicode taşıyabilir: plain-string tarayıcısı bu
        // girdiyi RED eder; quoted-span tarayıcısı ham aralığı verir.
        let req = format!(r#"{{"args":{{"text":"ğ\n\u0041"}},"name":"reverse"}}"#).into_bytes();
        let args = find_raw_value(&req, "args").unwrap();
        assert!(find_plain_string_value(&req[args.clone()], "text").is_none());
        let span = find_quoted_string_span(&req[args.clone()], "text").unwrap();
        let content = &req[args.start + span.start + 1..args.start + span.end - 1];
        assert_eq!(content, r"ğ\n\u0041".as_bytes());
    }
}
