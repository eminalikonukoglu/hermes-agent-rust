//! # greeter — HERMES Tool ABI v0 örnek plugin (izinli yüzeye giriş)
//!
//! `echo` minimal örneğinin üzerine **host import yüzeyini** ekler:
//! `greet` tool'u mesajını host'a `hermes:plugin.log` import'uyla
//! yazar. Bu import ABI'de **her zaman bağlıdır** çünkü ambient yetki
//! TAŞIMAZ — çıktısı host'a gider ve host (yalnız `tracing`) kaydeder.
//! İzin modelinin tamamı (network/filesystem beyanı + politika +
//! köprü) `docs/17-plugin-sdk.md` §izin modeli'ndedir.
//!
//! ## ABI v0 (uygulanan yüzey — echo ile aynı + log import'u)
//!
//! | Export | İmza | Anlam |
//! | ------ | ---- | ----- |
//! | `memory` | lineer bellek | aktarım alanı |
//! | `alloc(len)` | `[i32]->[i32]` | host→misafir tampon ayırma |
//! | `tools()` | `[]->[i64]` | tool listesi JSON'u (ptr<<32\|len) |
//! | `call_tool(ptr, len)` | `[i32,i32]->[i64]` | tek tool çağrısı |
//!
//! | Import | İmza | Şart |
//! | ------ | ---- | ----- |
//! | `hermes:plugin.log(p, l)` | `[i32,i32]` | her zaman (yetki gerekmez) |
//!
//! ## Davranış sözleşmesi
//!
//! - `greet` tool'u: `args.name` (string, boş olamaz) zorunludur.
//!   Eksik/yanlış tip → **hata zarfı** `{"ok":false,"error":"…"}`;
//!   hata metni model-dostu ve eyleme dönüktür (hangi üye, hangi tip).
//! - Başarı: `{"ok":true,"value":{"selam":"Merhaba, <name>!"}}` ve
//!   `greet: <name>` satırı log kanalına yazılır.
//! - Bilinmeyen tool adı → hata zarfı (host `ToolOutput::Err`'e çevirir).
//!
//! ## Tasarım kararları
//!
//! - Bağımlılık yok, `no_std`; yığıt (bump) allocator + el yapımı JSON
//!   tarama — `examples/echo` ile aynı sınanmış çekirdek.
//! - Log import'u **sonuca dahil değildir**: import çağrısı
//!   fire-and-forget'tir; greeter, log'un başarısından bağımsız yanıt
//!   üretir (host handler'ı asla trap etmez).

#![cfg_attr(all(target_arch = "wasm32", not(test)), no_std)]

/// `tools()` çıktısı: tek tool — `greet` (ABI: JSON dizi).
static TOOLS_JSON: &[u8] = br#"[{"name":"greet","description":"Name alanindan selam uretir; mesaji hermes:plugin.log kanalina yazar","parameters":{"type":"object","required":["name"]}}]"#;

/// Tool adı (istek `name` alanıyla eşleşir).
const GREET: &[u8] = b"greet";

/// Yanıt tamponu kapasitesi (bayt).
const RESPONSE_CAP: usize = 512;

/// Log mesajı tamponu (`greet: <name>` satırı).
const LOG_CAP: usize = 128;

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

/// `key` üyesinin string İÇERİĞİ (tırnaklar hariç; basit ASCII şartı).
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

/// `args` değerinin JSON NESNESİ olduğunu doğrular (tool'lar kendi
/// argüman sözleşmelerini misafirde uygular — hata sözleşmesi örneği).
fn args_is_object(args: &[u8]) -> bool {
    args.first() == Some(&b'{')
}

/// Başarı zarfı: `{"ok":true,"value":{"selam":"Merhaba, <name>!"}}`.
/// `name` basit ASCII olduğu VAR SAYILIR (tarayıcı şartı).
fn compose_greet_response(out: &mut [u8], name: &[u8]) -> Option<usize> {
    let mut w = Writer::new(out);
    w.push(b"{\"ok\":true,\"value\":{\"selam\":\"Merhaba, ")?;
    w.push(name)?;
    w.push(b"!\"}}")?;
    Some(w.pos)
}

/// Hata zarfı: `{"ok":false,"error":"<reason>"}` (`reason` ASCII).
fn compose_error_response(out: &mut [u8], reason: &[u8]) -> Option<usize> {
    let mut w = Writer::new(out);
    w.push(b"{\"ok\":false,\"error\":\"")?;
    w.push(reason)?;
    w.push(b"\"}")?;
    Some(w.pos)
}

/// Log satırını tampona kurar: `greet: <name>`. Sığmazsa `None`.
fn compose_log_line(out: &mut [u8], name: &[u8]) -> Option<usize> {
    let mut w = Writer::new(out);
    w.push(b"greet: ")?;
    w.push(name)?;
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
        args_is_object, compose_error_response, compose_greet_response, compose_log_line,
        find_plain_string_value, find_raw_value, GREET, LOG_CAP, RESPONSE_CAP, TOOLS_JSON,
    };

    /// Panik = trap: host `WasmError::Trap` üretir (fail-closed).
    #[panic_handler]
    fn panic(_info: &core::panic::PanicInfo) -> ! {
        wasm32::unreachable()
    }

    // Güvenli log kanalı: modül adı TEL ABI sözleşmesidir
    // (`hermes:plugin` + `log`). İzin gerektirmez; host çıktıyı
    // `tracing::debug!(target: "hermes::plugin::wasm")` ile kaydeder.
    #[link(wasm_import_module = "hermes:plugin")]
    extern "C" {
        fn log(ptr: i32, len: i32);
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

    /// Tek tool çağrısı (ABI): `greet` → args.name zorunlu → log + selam.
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
        if req[name.clone()] != *GREET {
            return error_reply("bilinmeyen tool");
        }
        // ── Tool sözleşmesi: args nesne + 'name' string (boş olamaz) ──
        let Some(args) = find_raw_value(req, "args") else {
            return error_reply("greet: 'args' üyesi zorunlu");
        };
        if !args_is_object(&req[args.clone()]) {
            return error_reply("greet: 'args' JSON nesnesi olmalı");
        }
        let Some(who) = find_plain_string_value(&req[args.clone()], "name") else {
            return error_reply("greet: 'name' üyesi (string) zorunlu");
        };
        let who_bytes = &req[args.start + who.start..args.start + who.end];
        if who_bytes.is_empty() {
            return error_reply("greet: 'name' boş olamaz");
        }

        // Log kanalı (fire-and-forget): başarısı yanıta girmez.
        //
        // SAFETY: `log` host tarafından bağlanan ABI import'unudur;
        // `[ptr, ptr+len)` yukarıdaki compose_log_line yazımıyla geçerli
        // bellektir (tampondan uzunluk). Host handler'ı trap etmez.
        let mut log_buf = [0u8; LOG_CAP];
        if let Some(n) = compose_log_line(&mut log_buf, who_bytes) {
            unsafe { log(log_buf.as_ptr() as i32, n as i32) };
        }

        let Some(resp) = response_slice() else {
            return pack(0, 0);
        };
        match compose_greet_response(resp, who_bytes) {
            Some(n) => pack(resp.as_ptr() as usize, n),
            None => error_reply("yanıt tamponu aşıldı (greeter 512 bayt sınırı)"),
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

    /// BTreeMap sıralı host isteği: `args` üstte, `name` altta.
    fn request(args_json: &str) -> Vec<u8> {
        format!(r#"{{"args":{args_json},"name":"greet"}}"#).into_bytes()
    }

    #[test]
    fn greet_flow_composes_expected_envelope() {
        let req = request(r#"{"name":"Ada"}"#);
        let args = find_raw_value(&req, "args").unwrap();
        assert!(args_is_object(&req[args.clone()]));
        let who = find_plain_string_value(&req[args.clone()], "name").unwrap();
        let who_bytes = &req[args.start + who.start..args.start + who.end];
        assert_eq!(who_bytes, b"Ada");

        let mut buf = [0u8; RESPONSE_CAP];
        let n = compose_greet_response(&mut buf, who_bytes).unwrap();
        assert_eq!(
            core::str::from_utf8(&buf[..n]).unwrap(),
            r#"{"ok":true,"value":{"selam":"Merhaba, Ada!"}}"#
        );

        let mut log_buf = [0u8; LOG_CAP];
        let n = compose_log_line(&mut log_buf, who_bytes).unwrap();
        assert_eq!(core::str::from_utf8(&log_buf[..n]).unwrap(), "greet: Ada");
    }

    #[test]
    fn missing_or_empty_name_is_a_contract_error() {
        // 'name' üyesi yok → tarayıcı None (hata zarfı yolu). Not:
        // `args` değer NESNE olduğu için plain-string tarayıcısı
        // "args" üyesini kasıtlı olarak BULAMAZ (yörünge testi).
        let req = request(r#"{}"#);
        assert!(find_raw_value(&req, "args").is_some());
        let args = find_raw_value(&req, "args").unwrap();
        assert!(find_plain_string_value(&req[args], "name").is_none());

        // Boş name → sözleşme hatası (misafir tarafı kural).
        let req = request(r#"{"name":""}"#);
        let args = find_raw_value(&req, "args").unwrap();
        let who = find_plain_string_value(&req[args], "name").unwrap();
        assert!(who.is_empty());
    }

    #[test]
    fn args_of_wrong_type_is_rejected() {
        let req = request(r#"42"#);
        let args = find_raw_value(&req, "args").unwrap();
        assert!(!args_is_object(&req[args]));
    }

    #[test]
    fn unknown_tool_name_is_detected() {
        let req = br#"{"args":{"name":"Ada"},"name":"ghost"}"#;
        let name = find_plain_string_value(req, "name").unwrap();
        assert!(req[name.clone()] != *GREET);
    }

    #[test]
    fn nested_name_does_not_shadow_member() {
        let req = br#"{"args":{"name":"sahte"},"name":"greet"}"#;
        let name = find_plain_string_value(req, "name").unwrap();
        assert_eq!(&req[name], b"greet");
    }

    #[test]
    fn tools_json_describes_single_greet_tool() {
        let obj_start = TOOLS_JSON.iter().position(|&b| b == b'{').unwrap();
        let name = find_plain_string_value(&TOOLS_JSON[obj_start..], "name").unwrap();
        assert_eq!(&TOOLS_JSON[obj_start + name.start..obj_start + name.end], b"greet");
    }
}
