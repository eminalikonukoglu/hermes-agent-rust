//! Sabit-zamanlı (constant-time) bayt dizisi karşılaştırması.
//!
//! [`constant_time_eq`] bearer token doğrulaması gibi zamanlama yoluyla
//! bilgi sızmaya açık olabilecek karşılaştırmalar içindir: klasik
//! `a == b` eşitlik kontrolü ilk farklı baytta kısa devre yapar ve
//! eşleşen önek uzunluğunu ölçülebilir yanıt süreleriyle ele verir.
//! Buradaki gerçekleme tamamını taramadan sonuç üretmez — döngü
//! uzunluğu girdilerin **uzunluğuna** bağlıdır, içeriklerine değil.
//!
//! `subtle` gibi harici crate'lere güvenmek yerine tek ihtiyaç duyulan
//! XOR-fold birikimi elle yazılmıştır (bağımlılık disiplini: harici
//! surface'i küçük tut).

/// İki dizgeyi sabit zamanda karşılaştırır; sonuç içerikle ve uzunlukla
/// doğru biçimde belirlenir ancak denetim akışı girdi içeriğine bağlı
/// dallanmaz.
///
/// Garanti: döngü **her zaman** iki girdinin uzunluklarının büyüğü
/// kadar tur atar; karşılaştırma sonucu döngü bütünlüğü tamamlandıktan
/// sonra hesaplanır (erken dönüş yoktur). Uzunluk farkı döngüden ÖNCE
/// bir `bool`'a kaydedilir ve ancak döngü sonrasında sonuca katılır —
/// böylece eşleşen önekin boyutu bile zamanlamada belirsizleşmez.
///
/// # Notlar
/// - Uzunluklar gizli kabul edilmez (HTTP header boyutu zaten
///   gözlenebilirdir); gizli olan *içeriktir*. Yine de kısa devre
///   yapmamak standart bir derinleştirme savunmasıdır.
/// - Karşılaştırma UTF-8 baytları üzerinden yapılır; Unicode dizgeler
///   bayt dizileriyle aynı kurallara tabidir.
#[must_use]
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let left = a.as_bytes();
    let right = b.as_bytes();
    // Uzunluk farkı erken çıkış yerine kaydedilir: döngü tur sayısı
    // yalnızca maksimum uzunluğa bağlı kalır.
    let length_mismatch = left.len() != right.len();
    let mut diff: u8 = 0;
    for index in 0..left.len().max(right.len()) {
        // Sınır dışı okuma 0'a düşer: kısa girdinin "eksik baytı" uzun
        // girdinin karşılık gelen baytıyla XOR'lanır ve fark birikir.
        let left_byte = left.get(index).copied().unwrap_or(0);
        let right_byte = right.get(index).copied().unwrap_or(0);
        // Bit düzeyinde eşitsizlik birikir: herhangi bir turda fark
        // varsa `diff` biti kalır (XOR-fold).
        diff |= left_byte ^ right_byte;
    }
    // Kaydedilen uzunluk farkı döngü SONRASI sonuca katılır.
    (diff | u8::from(length_mismatch)) == 0
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::constant_time_eq;

    #[test]
    fn esit_dizgeler_kabul_edilir() {
        assert!(constant_time_eq("secret-token", "secret-token"));
        assert!(constant_time_eq("", ""));
        assert!(constant_time_eq("a", "a"));
    }

    #[test]
    fn farkli_icerik_reddedilir() {
        // Aynı uzunlukta ama farklı içerik: tek bayt farkı bile yetmelidir.
        assert!(!constant_time_eq("secret-token", "secRet-token"));
        assert!(!constant_time_eq("aaaa", "aaab"));
        assert!(!constant_time_eq("xxxx", "axxx"));
        assert!(!constant_time_eq("xxxx", "xxxa"));
    }

    #[test]
    fn farkli_uzunluk_reddedilir() {
        // Önek/eke rağmen uzunluk farkı eşitlik değildir.
        assert!(!constant_time_eq("secret", "secret-tokens"));
        assert!(!constant_time_eq("secret-tokens", "secret"));
        assert!(!constant_time_eq("secret-token", "secret-token "));
        assert!(!constant_time_eq("", "x"));
        assert!(!constant_time_eq("x", ""));
    }

    #[test]
    fn bos_dizge_ve_utf8_bayt_eslesmesi() {
        assert!(constant_time_eq("", ""));
        assert!(!constant_time_eq("", "boş değil"));
        // Çok baytlı UTF-8 karakterler bayt düzeyinde eşleşmelidir.
        assert!(constant_time_eq("hermes ✓", "hermes ✓"));
        assert!(!constant_time_eq("hermes ✓", "hermes ✗"));
    }
}
