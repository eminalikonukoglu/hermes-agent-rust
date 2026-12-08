//! WAT tabanlı WASM plugin test fixture'ları (yalnızca test derlemeleri).
//!
//! Her fixture el yazımı küçük bir core WASM modülüdür; ABI v0
//! (`memory`, `alloc`, `tools`, `call_tool` + JSON zarfları) uygulanır.
//! Sabit bölgeler (tools listesi, yanıt zarfları) 256 baytluktur ve
//! boşlukla doldurulur — JSON sonrası boşluk meşrudur, uzunluk sabittir.
//!
//! Listeler:
//! - [`hello`] — importsuz iyi huylu plugin; isteğin ilk byte'ını kontrol
//!   ederek host→misafir serileştirmeyi kanıtlar.
//! - [`net_bridge`] / [`fs_access`] — yetki import'larını çağırır.
//! - [`trap`] / [`infinite_loop`] / [`bloat`] / [`fat_memory`] — hata
//!   türlerinin (trap / fuel+zaman aşımı / bellek limiti) her birini
//!   tetikler.
//! - [`foreign_import`] / [`missing_alloc`] — import reddi ve ABI ihlali.
//! - [`component_preamble`] — bileşen-model ikili reddi.
#![allow(clippy::unwrap_used, clippy::expect_used)]

/// Sabit veri bölge boyutu (tools listesi ve yanıt zarfları için).
const REGION: usize = 256;

/// Metni `REGION` boyutuna boşlukla doldurur (JSON sonrası boşluk meşru).
fn pad_to_region(text: &str) -> String {
    assert!(
        text.len() <= REGION,
        "fixture metni {REGION} baytı aştı: {}",
        text.len()
    );
    let mut padded = text.to_owned();
    padded.push_str(&" ".repeat(REGION - text.len()));
    padded
}

/// Bayt dizisini WAT string gömme kuralına göre kaçar.
fn wat_escape(bytes: &[u8]) -> String {
    let mut out = String::new();
    for &b in bytes {
        match b {
            b'\\' => out.push_str("\\\\"),
            b'"' => out.push_str("\\\""),
            0x20..=0x7E => out.push(b as char),
            _ => out.push_str(&format!("\\{b:02x}")),
        }
    }
    out
}

/// WAT metnini wasm baytkoduna derler (fixture hatası = test hatası).
fn compile(wat_text: &str) -> Vec<u8> {
    wat::parse_str(wat_text).expect("fixture WAT derlenemedi")
}

/// Ortak ABI ön bilgisi: memory + alloc + pack + tools export.
/// Döndürülen metin `(module` açılışını ve kapanışı İÇERMEZ; her fixture
/// kendi sarmalayıcısını yazar.
fn abi_preamble(tools_json: &str) -> String {
    format!(
        r#"  (memory (export "memory") 1)
  (global $heap (mut i32) (i32.const 8192))
  (func $alloc (export "alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $heap))
    (global.set $heap (i32.add (global.get $heap)
      (i32.or (local.get $len) (i32.const 3))))
    (local.get $ptr))
  (func $pack (param $ptr i32) (param $len i32) (result i64)
    (i64.or
      (i64.shl (i64.extend_i32_u (local.get $ptr)) (i64.const 32))
      (i64.extend_i32_u (local.get $len))))
  (func (export "tools") (result i64)
    (call $pack (i32.const 2048) (i32.const {REGION_LIT})))
  (data (i32.const 2048) "{tools}")
"#,
        REGION_LIT = REGION,
        tools = wat_escape(pad_to_region(tools_json).as_bytes()),
    )
}

const TOOLS_JSON: &str = r#"[{"name":"echo","description":"Argümanları yankılayan test tool'u","parameters":{"type":"object"}}]"#;

const OK_ENVELOPE: &str = r#"{"ok":true,"value":"merhaba wasm"}"#;

const ERR_ENVELOPE: &str = r#"{"ok":false,"error":"istek beklenen biçimde değildi"}"#;

/// İyi huylu, importsuz plugin. `call_tool` isteğin İLK byte'ını
/// denetler: `'{'` ise başarı zarfı, değilse hata zarfı döndürür —
/// host→misafir istek serileştirmesinin gerçekten işlediğini kanıtlar.
pub fn hello() -> Vec<u8> {
    compile(&format!(
        r#"(module
{preamble}
  (func (export "call_tool") (param $p i32) (param $l i32) (result i64)
    (call $pack
      (if (result i32) (i32.eq (i32.load8_u (local.get $p)) (i32.const 123))
        (then (i32.const 4096))
        (else (i32.const 5120)))
      (i32.const {region})))
  (data (i32.const 4096) "{ok_env}")
  (data (i32.const 5120) "{err_env}")
)
"#,
        preamble = abi_preamble(TOOLS_JSON),
        region = REGION,
        ok_env = wat_escape(pad_to_region(OK_ENVELOPE).as_bytes()),
        err_env = wat_escape(pad_to_region(ERR_ENVELOPE).as_bytes()),
    ))
}

/// Yetki import testlerinin kullandığı ağ hedefi ve misafirin
/// `hermes:net.request`'e göndereceği zarf (`url` zorunludur — host
/// egress kapısı bu alandan host'u çözer).
pub const NET_URL: &str = "https://api.example.com/fetch";
pub const NET_REQUEST_JSON: &str = r#"{"url":"https://api.example.com/fetch"}"#;

/// `hermes:net.request` import'unu ÇAĞIRIR: gelen tool isteğini yok
/// sayar, kendi sabit net zarfını (`NET_REQUEST_JSON`) gönderir ve
/// host'un yazdığı yanıt zarfını tool yanıtı olarak geri döndürür.
pub fn net_bridge() -> Vec<u8> {
    compile(&format!(
        r#"(module
  (import "hermes:net" "request"
    (func $net_request (param i32 i32 i32 i32) (result i32)))
{preamble}
  (func (export "call_tool") (param $p i32) (param $l i32) (result i64)
    (local $buf i32)
    (local $n i32)
    (local.set $buf (call $alloc (i32.const {region})))
    (local.set $n (call $net_request
      (i32.const 7168) (i32.const {req_len})
      (local.get $buf) (i32.const {region})))
    (if (i32.lt_s (local.get $n) (i32.const 0))
      (then (return (call $pack (i32.const 0) (i32.const 0)))))
    (call $pack (local.get $buf) (local.get $n)))
  (data (i32.const 7168) "{net_req}")
)
"#,
        preamble = abi_preamble(TOOLS_JSON),
        region = REGION,
        req_len = NET_REQUEST_JSON.len(),
        net_req = wat_escape(NET_REQUEST_JSON.as_bytes()),
    ))
}

/// WAT'ta NUL sonlandırmalı C-ile dizgi uzunluğu. Fonksiyon sonu i32
/// bırakmak ZORUNDADIR (`block` içinde kalan `$n` fonksiyon sonunda
/// stack'e itilir).
const STRLEN_WAT: &str = r#"  (func $strlen (param $p i32) (result i32)
    (local $n i32)
    (block $done
      (loop $again
        (br_if $done (i32.eqz (i32.load8_u (i32.add (local.get $p) (local.get $n)))))
        (local.set $n (i32.add (local.get $n) (i32.const 1)))
        (br $again)))
    (local.get $n))"#;

/// `hermes:fs.access("read", "/data/wasm-fixture.txt", …)` çağrısı yapar.
pub fn fs_access() -> Vec<u8> {
    compile(&format!(
        r#"(module
  (import "hermes:fs" "access"
    (func $fs_access (param i32 i32 i32 i32 i32 i32 i32 i32) (result i32)))
{preamble}
{strlen}
  (func (export "call_tool") (param $p i32) (param $l i32) (result i64)
    (local $buf i32)
    (local $n i32)
    (local.set $buf (call $alloc (i32.const {region})))
    (local.set $n (call $fs_access
      (i32.const 4608) (call $strlen (i32.const 4608))
      (i32.const 6144) (call $strlen (i32.const 6144))
      (i32.const 0) (i32.const 0)
      (local.get $buf) (i32.const {region})))
    (if (i32.lt_s (local.get $n) (i32.const 0))
      (then (return (call $pack (i32.const 0) (i32.const 0)))))
    (call $pack (local.get $buf) (local.get $n)))
  (data (i32.const 4608) "{op}")
  (data (i32.const 6144) "{path}")
)
"#,
        preamble = abi_preamble(TOOLS_JSON),
        strlen = STRLEN_WAT,
        region = REGION,
        op = wat_escape(b"read\0"),
        path = wat_escape(b"/data/wasm-fixture.txt\0"),
    ))
}

/// `call_tool` ilk çağrıda `unreachable` trap'ler.
pub fn trap() -> Vec<u8> {
    compile(&format!(
        r#"(module
{preamble}
  (func (export "call_tool") (param $p i32) (param $l i32) (result i64)
    (unreachable))
)
"#,
        preamble = abi_preamble(TOOLS_JSON),
    ))
}

/// `call_tool` sonsuz döngüde döner (fuel VE epoch kesintisi testi).
pub fn infinite_loop() -> Vec<u8> {
    compile(&format!(
        r#"(module
{preamble}
  (func (export "call_tool") (param $p i32) (param $l i32) (result i64)
    (loop $spin (br $spin))
    (unreachable))
)
"#,
        preamble = abi_preamble(TOOLS_JSON),
    ))
}

/// `call_tool` belleği 1024 sayfa (64 MiB) büyütmeye çalışır; liman
/// reddeder, misafir -1 görür ama host ihbarı fail-closed hata verir.
pub fn bloat() -> Vec<u8> {
    compile(&format!(
        r#"(module
{preamble}
  (func (export "call_tool") (param $p i32) (param $l i32) (result i64)
    (drop (memory.grow (i32.const 1024)))
    (call $pack (i32.const 4096) (i32.const {region})))
  (data (i32.const 4096) "{ok_env}")
)
"#,
        preamble = abi_preamble(TOOLS_JSON),
        region = REGION,
        ok_env = wat_escape(pad_to_region(OK_ENVELOPE).as_bytes()),
    ))
}

/// Başlangıçta 1024 sayfalık (64 MiB) bellek talep eden modül:
/// instantiation sırasında liman devreye girer.
pub fn fat_memory() -> Vec<u8> {
    compile(&format!(
        r#"(module
  (memory (export "memory") 1024)
  (global $heap (mut i32) (i32.const 4194304))
  (func $pack (param $ptr i32) (param $len i32) (result i64)
    (i64.or
      (i64.shl (i64.extend_i32_u (local.get $ptr)) (i64.const 32))
      (i64.extend_i32_u (local.get $len))))
  (func (export "alloc") (param $len i32) (result i32) (i32.const 4194304))
  (func (export "tools") (result i64)
    (call $pack (i32.const 2048) (i32.const {region})))
  (func (export "call_tool") (param $p i32) (param $l i32) (result i64)
    (call $pack (i32.const 2048) (i32.const {region})))
  (data (i32.const 2048) "{tools}")
)
"#,
        region = REGION,
        tools = wat_escape(pad_to_region(TOOLS_JSON).as_bytes()),
    ))
}

/// Bilinmeyen `evil:sys` namespace'inden import beyan eder.
pub fn foreign_import() -> Vec<u8> {
    compile(&format!(
        r#"(module
  (import "evil:sys" "poke" (func $poke (param i32 i32) (result i32)))
{preamble}
  (func (export "call_tool") (param $p i32) (param $l i32) (result i64)
    (call $pack (i32.const 4096) (i32.const {region})))
  (data (i32.const 4096) "{ok_env}")
)
"#,
        preamble = abi_preamble(TOOLS_JSON),
        region = REGION,
        ok_env = wat_escape(pad_to_region(OK_ENVELOPE).as_bytes()),
    ))
}

/// Zorunlu `alloc` export'u yok (ABI ihlali).
pub fn missing_alloc() -> Vec<u8> {
    compile(&format!(
        r#"(module
  (memory (export "memory") 1)
  (func $pack (param $ptr i32) (param $len i32) (result i64)
    (i64.or
      (i64.shl (i64.extend_i32_u (local.get $ptr)) (i64.const 32))
      (i64.extend_i32_u (local.get $len))))
  (func (export "tools") (result i64)
    (call $pack (i32.const 2048) (i32.const {region})))
  (func (export "call_tool") (param $p i32) (param $l i32) (result i64)
    (call $pack (i32.const 4096) (i32.const {region})))
  (data (i32.const 2048) "{tools}")
  (data (i32.const 4096) "{ok_env}")
)
"#,
        region = REGION,
        tools = wat_escape(pad_to_region(TOOLS_JSON).as_bytes()),
        ok_env = wat_escape(pad_to_region(OK_ENVELOPE).as_bytes()),
    ))
}

/// Component-model ön bilgisi (katman baytı 1): [`Unsupported`] yolu.
pub fn component_preamble() -> Vec<u8> {
    // 00 61 73 6D | 0D 00 01 00 (component) + en az bir bölüm baytı
    vec![
        0x00, 0x61, 0x73, 0x6D, 0x0D, 0x00, 0x01, 0x00, 0x01, 0x04, 0x00,
    ]
}

// ── Compat matrisi için ek fixture'lar (faz 4 I) ────────────────────────────

/// Çok büyük yanıt uzunluğu BEYAN eden misafir (uzunluk alanı yalan
/// söyler): host, sınır aşımını belleğe HİÇ GİTMEDEN reddetmelidir.
pub const HUGE_CLAIM: i32 = 134_217_728; // 128 MiB

/// `call_tool` yanıt uzunluğunu [`HUGE_CLAIM`] olarak bildirir →
/// çağrı yolu [`crate::wasm::WasmError::OutputTooLarge`].
pub fn huge_tool_output() -> Vec<u8> {
    compile(&format!(
        r#"(module
{preamble}
  (func (export "call_tool") (param $p i32) (param $l i32) (result i64)
    (call $pack (i32.const 4096) (i32.const {claim})))
  (data (i32.const 4096) "{ok_env}")
)
"#,
        preamble = abi_preamble(TOOLS_JSON),
        claim = HUGE_CLAIM,
        ok_env = wat_escape(pad_to_region(OK_ENVELOPE).as_bytes()),
    ))
}

/// `tools()` liste uzunluğunu [`HUGE_CLAIM`] olarak bildirir → yükleme
/// yolu [`crate::wasm::WasmError::OutputTooLarge`].
pub fn huge_tools_list() -> Vec<u8> {
    compile(&format!(
        r#"(module
  (memory (export "memory") 1)
  (global $heap (mut i32) (i32.const 8192))
  (func $alloc (export "alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $heap))
    (global.set $heap (i32.add (global.get $heap)
      (i32.or (local.get $len) (i32.const 3))))
    (local.get $ptr))
  (func $pack (param $ptr i32) (param $len i32) (result i64)
    (i64.or
      (i64.shl (i64.extend_i32_u (local.get $ptr)) (i64.const 32))
      (i64.extend_i32_u (local.get $len))))
  (func (export "tools") (result i64)
    (call $pack (i32.const 2048) (i32.const {claim})))
  (func (export "call_tool") (param $p i32) (param $l i32) (result i64)
    (call $pack (i32.const 4096) (i32.const {region})))
  (data (i32.const 2048) "{tools}")
  (data (i32.const 4096) "{ok_env}")
)
"#,
        claim = HUGE_CLAIM,
        region = REGION,
        tools = wat_escape(pad_to_region(TOOLS_JSON).as_bytes()),
        ok_env = wat_escape(pad_to_region(OK_ENVELOPE).as_bytes()),
    ))
}

/// `tools()` sonsuz döngüde döner: yükteki envanter çağrısının fuel
/// bütçesiyle durdurulması gerekir (load-path fuel koruması).
pub fn tools_spin() -> Vec<u8> {
    compile(&format!(
        r#"(module
  (memory (export "memory") 1)
  (global $heap (mut i32) (i32.const 8192))
  (func $alloc (export "alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $heap))
    (global.set $heap (i32.add (global.get $heap)
      (i32.or (local.get $len) (i32.const 3))))
    (local.get $ptr))
  (func $pack (param $ptr i32) (param $len i32) (result i64)
    (i64.or
      (i64.shl (i64.extend_i32_u (local.get $ptr)) (i64.const 32))
      (i64.extend_i32_u (local.get $len))))
  (func (export "tools") (result i64)
    (loop $spin (br $spin))
    (call $pack (i32.const 0) (i32.const 0)))
  (func (export "call_tool") (param $p i32) (param $l i32) (result i64)
    (call $pack (i32.const 4096) (i32.const {region})))
  (data (i32.const 4096) "{ok_env}")
)
"#,
        region = REGION,
        ok_env = wat_escape(pad_to_region(OK_ENVELOPE).as_bytes()),
    ))
}
