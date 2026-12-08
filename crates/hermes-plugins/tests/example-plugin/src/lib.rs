//! # Rust → wasm32 örnek plugin — HERMES Tool ABI v0
//!
//! Bu proje, bir plugin yazarının **sıfır bağımlılıkla** Tool ABI v0
//! uyumlu bir WASM plugin'i nasıl yazarını gösterir (PLAN §12
//! ekosistem hedefi; `wasm.rs` modül doc'undaki ABI tablosu).
//!
//! ## ABI v0 sözleşmesi (uygulanan yüzey)
//!
//! | Export | İmza | Anlam |
//! | ------ | ---- | ----- |
//! | `memory` | lineer bellek | aktarım alanı (rustc otomatik export eder) |
//! | `alloc(len) -> i32` | `[i32]->[i32]` | host→misafir tampon ayırma |
//! | `tools() -> i64` | `[]->[i64]` | tool listesi JSON'u (ptr<<32\|len) |
//! | `call_tool(ptr, len) -> i64` | `[i32,i32]->[i64]` | tek tool çağrısı |
//!
//! İstek gövdesi: `{"args":{…},"name":"echo"}` (host `serde_json`
//! BTreeMap sıralamasıyla yazar; tarama anahtar sırasına BAĞIMLI
//! DEĞİLDİR). Yanıt zarfı PLAN §12 uzak protokolüyle aynıdır:
//! `{"ok":true,"value":{…}}` / `{"ok":false,"error":"…"}`.
//!
//! ## Tasarım kararları
//!
//! - **Bağımlılık yok, `no_std` (wasm32):** ikili birkaç KB'de kalır;
//!   artifact commit'i mümkün olur (bkz. `README.md` kararı).
//! - **Ayırıcısız yığıt (bump) allocator:** `alloc` rustc'nin
//!   `__heap_base` globalinden başlar ve gerektiğinde `memory.grow`
//!   ile büyür; host bellek limanı reddederse `-1` döner (host
//!   `Protocol` hatası üretir — fail-closed zincir).
//! - **El yapımı JSON tarama:** istek, üst düzey üye gezginiyle
//!   (string/kaçış/ıç içe dengeleyici) taranır; `args` değeri HAM
//!   bayt aralığı olarak yanıta kopyalanır (yeniden serileştirme yok
//!   → kayıpsız yankı). Bu işlevler saf Rust'tır ve native hedefte
//!   unit test edilir (`cargo test` — host target).
//! - **Tek tool:** `echo` — `{"tool":"<ad>","args":<ham>}` döner;
//!   bilinmeyen ad hata zarfı üretir (host `ToolOutput::Err`).
//! - **Yanıt kotası:** yanıt tamponu 2 KiB'dir; aşılırsa hata zarfına
//!   düşer (asla sessiz kırpma yok).
//!
//! ## Güvenlik notu
//!
//! `unsafe` yalnızca üç mikro yardımcıda (`guest_slice`,
//! `response_slice`, `heap_base`) ve wasm doğrusal bellek erişimi
//! için kullanılır; her biri SAFETY gerekçesi taşır. Plugin'in
//! Politika/izin modeliyle ilgisi yoktur — yetkiler host'ta
//! (manifest + PolicyEngine) empoze edilir.

#![cfg_attr(all(target_arch = "wasm32", not(test)), no_std)]

/// `tools()` çıktısı: tek tool — `echo` (ABI: JSON dizi).
static TOOLS_JSON: &str = concat!(
    r#"[{"name":"echo","#,
    r#""description":"İsteği {tool,args} zarfıyla yankılar","#,
    r#""parameters":{"type":"object"}}]"#
);

/// Örnek tool adı (işlevsel davranışa bağlanan sabit).
const ECHO: &[u8] = b"echo";

/// Yanıt tamponu kapasitesi (bayt). Yanıt sığmazsa hata zarfı üretilir.
const RESPONSE_CAP: usize = 2048;

// ─────────────────────────────────────────────────────────────────────────────
// Saf ABI yardımcıları (host target'ta da derlenir → native unit test)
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
}

/// `start`'taki JSON string'inin kapanış tırnağından SONRAKİ dizin.
/// Kaçış dizileri (`\x`) tek bayt tüketicilir.
fn string_end(buf: &[u8], start: usize) -> Option<usize> {
    if buf.get(start) != Some(&b'"') {
        return None;
    }
    let mut i = start + 1;
    while i < buf.len() {
        match buf[i] {
            b'\\' => i += 2, // kaçış: sonraki bayt da tüketilir
            b'"' => return Some(i + 1),
            _ => i += 1,
        }
    }
    None
}

/// `start`'ta başlayan JSON değerinin SONRAKİ dizini (değer dahil).
/// Nesne/dizi: string-farkında dengeleyici tarama; ilkel: `,`/`}`
/// duraklarına kadar.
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
            // Sondaki boşlukları kırp ( değer aralığı temiz kalsın).
            while i > start && matches!(buf[i - 1], b' ' | b'\t' | b'\n' | b'\r') {
                i -= 1;
            }
            Some(i)
        }
    }
}

/// Üst düzey nesnede `key` üyesinin değer token aralığı (boşluksuz).
///
/// Üyeler BAŞTAN sırayla gezilir; `"args"` altında bir iç `"name"`
/// görse bile onu üye SANMAZ (naif substring arama değil). Nesne
/// KAPANIŞI doğrulanır: eşleşen üye bulunduğunda bile gezinti tamamlanır;
/// kesik/bozuk JSON `None` döner (fail-closed — host bu isteği asla
/// üretmez ama misafir dayanıklıdır).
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
            Some(b'}') => return found, // nesne kapandı: ilk eşleşme ya da None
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
            Some(b'}') => return found, // normal kapanış
            _ => return None,           // kesik → bulunsa bile yok say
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

/// `key` üyesinin string İÇERİĞİ (tırnaklar hariç). İçerik basit
/// ASCII olmalıdır (kaçış/tırnak taşımaz); aksi hâlde `None` — ad
/// zarflara ham gömülebilirliği için güvenlik şartıdır.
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

/// Başarı zarfı: `{"ok":true,"value":{"tool":"<tool>","args":<ham>}}`.
/// `args_raw` geçerli bir JSON token'ı olduğu VAR SAYILIR (istekten
/// dengeli taramayla kesildi) → bileşim her zaman geçerli JSON'dur.
/// Yazılan bayt sayısı döner; sığmazsa `None`.
fn compose_ok_response(out: &mut [u8], tool: &[u8], args_raw: &[u8]) -> Option<usize> {
    let mut w = Writer::new(out);
    w.push(b"{\"ok\":true,\"value\":{\"tool\":\"")?;
    w.push(tool)?;
    w.push(b"\",\"args\":")?;
    w.push(args_raw)?;
    w.push(b"}}")?;
    Some(w.pos)
}

/// Hata zarfı: `{"ok":false,"error":"<reason>"}`. `reason` basit
/// ASCII olmalıdır (gömme güvenliği — çağıran doğrular).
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
        compose_error_response, compose_ok_response, find_plain_string_value, find_raw_value, ECHO,
        RESPONSE_CAP, TOOLS_JSON,
    };

    /// Panik = trap: host [`WasmError::Trap`] üretir (fail-closed).
    #[panic_handler]
    fn panic(_info: &core::panic::PanicInfo) -> ! {
        wasm32::unreachable()
    }

    extern "C" {
        /// rustc/lld'nin ürettiği yığıt başlangıcı (statik verinin sonu).
        static __heap_base: u8;
    }

    /// Yığıt imleci (0 = henüz başlatılmadı → `__heap_base`).
    static HEAP: AtomicUsize = AtomicUsize::new(0);

    /// `__heap_base` globalinin adres değeri.
    fn heap_base() -> usize {
        // SAFETY: lld tarafından tanımlanan immutable global; adresi
        // yığıt başlangıcıdır. Tek kanallı wasm'de yenmedir.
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
            // wasm doğrusal bellek sorgusu (güvenli intrinsic).
            let size_bytes = wasm32::memory_size(0) * 65_536;
            if next <= size_bytes {
                if HEAP
                    .compare_exchange(cur, next, Ordering::Relaxed, Ordering::Relaxed)
                    .is_ok()
                {
                    return aligned as i32;
                }
                continue; // CAS yarışını yeniden dene (pratikte tek kanal)
            }
            // Sayfa büyütme: host limanı reddederse -1.
            let deficit = next - size_bytes;
            let pages = deficit.div_ceil(65_536);
            // Sonuç eski sayfa sayısı ya da MAX (red).
            let prev = wasm32::memory_grow(0, pages);
            if prev == usize::MAX {
                return -1;
            }
            // Döngü: güncellenmiş memory_size ile yeniden dene.
        }
    }

    /// Tool listesi (ABI): sabit JSON.
    #[no_mangle]
    pub extern "C" fn tools() -> i64 {
        pack(TOOLS_JSON.as_ptr() as usize, TOOLS_JSON.len())
    }

    /// Tek tool çağrısı (ABI): isteği tara, zarf üret, (ptr|len) paketle.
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
        if req[name.clone()] != *ECHO {
            // İçerik basit ASCII olduğu doğrulandı → zarfa ham gömülebilir.
            let mut msg = [0u8; 192];
            let mut used = 0usize;
            for src in [b"bilinmeyen tool: ".as_slice(), &req[name]] {
                if used + src.len() > msg.len() {
                    return error_reply("bilinmeyen tool");
                }
                msg[used..used + src.len()].copy_from_slice(src);
                used += src.len();
            }
            return error_reply(core::str::from_utf8(&msg[..used]).unwrap_or("bilinmeyen tool"));
        }
        let Some(args) = find_raw_value(req, "args") else {
            return error_reply("istek çözümlenemedi ('args' üyesi yok)");
        };

        // Yanıt tamponu yığıt'ten ayırılır (büyüme host limanına tabi).
        let Some(resp) = response_slice() else {
            return pack(0, 0);
        };
        match compose_ok_response(resp, ECHO, &req[args]) {
            Some(n) => {
                let ptr = resp.as_ptr() as usize;
                pack(ptr, n)
            }
            None => error_reply("yanıt tamponu aşıldı (örnek plugin 2 KiB sınırı)"),
        }
    }

    /// Hata zarfı yolu: tampon ayır, hata zarfı yaz, paketle.
    fn error_reply(reason: &str) -> i64 {
        let Some(resp) = response_slice() else {
            return pack(0, 0);
        };
        match compose_error_response(resp, reason.as_bytes()) {
            Some(n) => pack(resp.as_ptr() as usize, n),
            None => pack(0, 0),
        }
    }

    /// Yanıt tamponu: yığıt'ten `RESPONSE_CAP` bayt.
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
    ///
    /// # Güvenlik (SAFETY)
    /// `ptr+len` `memory_size` ile denetlenir; dilim yalnız bu modülde
    /// okunur. Tek kanallı wasm'de eşzamanlı yazma yoktur.
    fn guest_slice(ptr: i32, len: i32) -> Option<&'static [u8]> {
        if ptr < 0 || len <= 0 {
            return None;
        }
        let (ptr, len) = (ptr as usize, len as usize);
        // Bellek boyutu sorgusu (güvenli intrinsic).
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

    /// serde_json (BTreeMap sıralı) biçimine uygun örnek istek.
    const REQ: &str = concat!(
        r#"{"args":{"selam":"dunya","n":7,"ic":{"dizi":[1,2,{"k":"v\"}son"}]}},"#,
        r#""name":"echo"}"#
    );

    #[test]
    fn finds_name_and_args_in_any_order() {
        let req = REQ.as_bytes();
        let name = find_plain_string_value(req, "name").unwrap();
        assert_eq!(&req[name], b"echo");

        let args = find_raw_value(req, "args").unwrap();
        let args_text = core::str::from_utf8(&req[args]).unwrap();
        assert_eq!(
            args_text,
            r#"{"selam":"dunya","n":7,"ic":{"dizi":[1,2,{"k":"v\"}son"}]}}"#
        );
    }

    #[test]
    fn key_inside_nested_value_is_not_matched() {
        // "name" kelimesi args İÇİNDE geçiyor; üst düzey tarama onu üye sanmamalı.
        let tricky = r#"{"args":{"name":"sahte"},"name":"echo"}"#;
        let req = tricky.as_bytes();
        let name = find_plain_string_value(req, "name").unwrap();
        assert_eq!(&req[name], b"echo");
        let args = find_raw_value(req, "args").unwrap();
        // args'ın DEĞERİ nesnedir: {"name":"sahte"} (tırnaklar dahil ham span).
        assert_eq!(&req[args], br#"{"name":"sahte"}"#);
    }

    #[test]
    fn missing_or_weird_members_return_none() {
        assert!(find_raw_value(b"[]", "name").is_none());
        assert!(find_raw_value(br#"{"other":1}"#, "name").is_none());
        assert!(find_raw_value(br#"{"name":"a""#, "name").is_none()); // kapanış yok
                                                                      // Kaçışlı içerik "basit ASCII" şartını ihlal eder.
        assert!(find_plain_string_value(br#"{"name":"a\"b"}"#, "name").is_none());
    }

    #[test]
    fn ws_and_primitives_are_scanned() {
        let req = br#" { "name" : "echo" , "args" : 42 , "extra": null } "#;
        let name = find_plain_string_value(req, "name").unwrap();
        assert_eq!(&req[name], b"echo");
        let args = find_raw_value(req, "args").unwrap();
        assert_eq!(&req[args], b"42");
    }

    #[test]
    fn ok_response_is_composable_and_trim_exact() {
        let mut buf = [0u8; RESPONSE_CAP];
        let n = compose_ok_response(&mut buf, ECHO, br#"{"a":1}"#).unwrap();
        let text = core::str::from_utf8(&buf[..n]).unwrap();
        assert_eq!(
            text,
            r#"{"ok":true,"value":{"tool":"echo","args":{"a":1}}}"#
        );
    }

    #[test]
    fn oversized_response_returns_none_then_error_fits() {
        let mut small = [0u8; 32];
        // 32 bayta sığmayan başarı zarfı → None.
        assert!(compose_ok_response(&mut small, ECHO, &[b'a'; 64]).is_none());
        // Hata zarfı küçüktür → sığar.
        let n = compose_error_response(&mut small, b"kisa").unwrap();
        assert_eq!(
            core::str::from_utf8(&small[..n]).unwrap(),
            r#"{"ok":false,"error":"kisa"}"#
        );
    }

    #[test]
    fn tools_json_describes_single_echo_tool() {
        let tools = TOOLS_JSON.as_bytes();
        // Kendi tarayıcımızla biçim öz-denetimi: dizi biçimi + name üyesi.
        assert_eq!(tools.first(), Some(&b'['));
        assert!(tools.last() == Some(&b']'));
        let obj_start = tools.iter().position(|&b| b == b'{').unwrap();
        let name = find_plain_string_value(&tools[obj_start..], "name").unwrap();
        assert_eq!(
            &tools[obj_start + name.start..obj_start + name.end],
            b"echo"
        );
    }
}
