//! Filesystem allowlist: glob desenleriyle yol kapısı (dep'siz).
//!
//! Eşleme **tamamen sözcük düzeyindedir**: dosya sistemine dokunmaz,
//! symlink çözümlemez. Bu kasıtlıdır — allowlist, verilen yolun *metinsel*
//! biçimine göre karar verir; symlink kaynaklı kaçışlar, yolu diskte
//! canonicalize edip allowlist'i **sonra** çağıran katmanın
//! (ör. `hermes-tool-filesystem::fs_root::FsRoot`) sorumluluğudur.
//!
//! Desteklenen glob alt kümesi:
//!
//! - `**` — sıfır veya daha çok yol segmenti (`/data/**/x` hem `/data/x`
//!   hem `/data/a/b/x` ile eşleşir).
//! - `*`  — tek segment içinde herhangi bir karakter dizisi (`/data/*.txt`).
//! - `?`  — tek segment içinde tek karakter.
//! - diğer tüm karakterler birebir eşleşir; `/` segment ayracıdır.
//!
//! Desenler ve yollar eşleşmeden önce [`normalize_path`] ile normalize
//! edilir: `\` → `/`, art arda ayraçlar tek ayraca iner, `.` bileşenleri
//! düşer ve `..` bileşenleri sözcüksel olarak çözülür (kökten taşma
//! denemeleri eşleşmez). Göreli yollar ise güvenlik gereği **reddedilir**.

use serde::Serialize;

use crate::policy::Decision;

/// Allowlist/glob hataları.
#[derive(Debug, thiserror::Error)]
pub enum PolicyError {
    /// Desen boş veya ayrıştırılamadı (`..` ile kökten taşma vb.).
    #[error("geçersiz allowlist deseni: '{0}'")]
    InvalidPattern(String),
}

/// Normalize edilmiş bir glob deseni (segment listesi).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct GlobPattern {
    /// Normalize edilmiş segmentler (`**`, `*`, `?` dahil).
    segments: Vec<String>,
}

impl GlobPattern {
    /// Deseni ayrıştırır; `..` ile kökten taşan desenler hatadır.
    fn parse(pattern: &str) -> Result<Self, PolicyError> {
        let trimmed = pattern.trim();
        if trimmed.is_empty() {
            return Err(PolicyError::InvalidPattern(pattern.to_owned()));
        }
        match split_normalize(trimmed) {
            Some(segments) => Ok(Self { segments }),
            None => Err(PolicyError::InvalidPattern(pattern.to_owned())),
        }
    }

    /// Desen tamamen glob'suz mu (`*`/`?` yok mu)? Glob'suz desenler
    /// **dizin kökü** anlamına gelir: desen yolu ve altındaki her şey.
    fn is_directory_root(&self) -> bool {
        self.segments.iter().all(|seg| !seg.contains(['*', '?']))
    }

    /// Segment listesiyle yolu eşler.
    fn matches(&self, path_segments: &[String]) -> bool {
        if self.is_directory_root() {
            // Dizin kökü: desen segmentleri yolun öneki olmalı (kendisi
            // ve alt dizinler).
            path_segments.len() >= self.segments.len()
                && path_segments[..self.segments.len()] == self.segments[..]
        } else {
            match_segments(&self.segments, path_segments)
        }
    }
}

/// Dosya sistemi allowlist'i: desenlerden biri eşleşiyorsa yol izinlidir.
///
/// Boş allowlist **hiçbir** yola izin vermez (deny-by-default).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct FsAllowlist {
    patterns: Vec<GlobPattern>,
}

impl FsAllowlist {
    /// Desen listesinden allowlist üretir.
    ///
    /// # Errors
    /// Desenlerden herhangi biri boşsa veya `..` ile kökten taşıyorsa
    /// [`PolicyError::InvalidPattern`].
    pub fn from_patterns<I, S>(patterns: I) -> Result<Self, PolicyError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut parsed = Vec::new();
        for raw in patterns {
            parsed.push(GlobPattern::parse(raw.as_ref())?);
        }
        Ok(Self { patterns: parsed })
    }

    /// Desen sayısı (test/raporlama için).
    #[must_use]
    pub fn len(&self) -> usize {
        self.patterns.len()
    }

    /// Allowlist boş mu? (boş allowlist hiçbir yola izin vermez)
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.patterns.is_empty()
    }

    /// Yol allowlist içinde mi? (salt eşleme; karar sarmalayıcısı
    /// [`FsAllowlist::check`])
    ///
    /// Göreli yollar her zaman `false` döner; `\` ayraçları `/`'e
    /// normalize edilir.
    #[must_use]
    pub fn allows(&self, path: &str) -> bool {
        if !is_absolute_lexical(path) {
            return false;
        }
        let Some(segments) = split_normalize(path) else {
            return false;
        };
        self.patterns.iter().any(|p| p.matches(&segments))
    }

    /// Karar sarmalayıcısı: eşleşme varsa [`Decision::Allow`], yoksa
    /// model-dostu nedenli [`Decision::Deny`].
    #[must_use]
    pub fn check(&self, path: &str) -> Decision {
        if self.allows(path) {
            Decision::Allow
        } else {
            Decision::Deny {
                reason: format!("yol allowlist dışında: {path}"),
            }
        }
    }
}

/// Yol/URL olmayan metinler için sözcük düzeyi "mutlak mı?" denetimi.
///
/// `/…`, `\…`, UNC (`\\sunucu\…`) ve sürücü önekli (`C:\…`, `C:/…`)
/// biçimler mutlak sayılır.
#[must_use]
pub fn is_absolute_lexical(path: &str) -> bool {
    let p = path.trim();
    if p.is_empty() {
        return false;
    }
    if p.starts_with('/') || p.starts_with('\\') {
        return true;
    }
    // Sürücü öneki: "C:" gibi tek harf + ':' (UNC zaten üstte yakalandı).
    let bytes = p.as_bytes();
    bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic()
}

/// Yolu normalize edip segment listesine çevirir.
///
/// Kurallar: `\` → `/`; `//`, `./` ve sondaki `/` temizlenir; `..` bir üst
/// segmenti sözcüksel olarak yok eder; kök üstüne taşma (`..`'un yutacak
/// segment bulamaması) `None` döndürür — bu yol allowlist'le **asla**
/// eşleşmez.
#[must_use]
pub fn split_normalize(path: &str) -> Option<Vec<String>> {
    let mut segments: Vec<String> = Vec::new();
    for raw in path.replace('\\', "/").split('/') {
        match raw {
            "" | "." => {}
            ".." => {
                // Kökten taşma: yutacak segment yoksa yol eşleşemez.
                segments.pop()?;
            }
            other => segments.push(other.to_owned()),
        }
    }
    Some(segments)
}

/// Segment listeleri arasında glob eşleme (`**` çok segmentli, `*`/`?`
/// segment içi).
fn match_segments(pattern: &[String], path: &[String]) -> bool {
    let Some(first) = pattern.first() else {
        return path.is_empty();
    };
    if first == "**" {
        let rest = &pattern[1..];
        if rest.is_empty() {
            return true;
        }
        return (0..=path.len()).any(|skip| match_segments(rest, &path[skip..]));
    }
    let Some(segment) = path.first() else {
        return false;
    };
    segment_match(first, segment) && match_segments(&pattern[1..], &path[1..])
}

/// Tek segment eşlemesi: `*` boş dahil her diziyi, `?` tek karakteri
/// yakalar; `/` zaten segmente ayrıldığı için burada görünmez.
fn segment_match(pattern: &str, segment: &str) -> bool {
    let pat = pattern.as_bytes();
    let seg = segment.as_bytes();
    let (mut pi, mut si) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut star_si = 0usize;

    while si < seg.len() {
        if pi < pat.len() && (pat[pi] == b'?' || pat[pi] == seg[si]) {
            pi += 1;
            si += 1;
        } else if pi < pat.len() && pat[pi] == b'*' {
            star = Some(pi);
            star_si = si;
            pi += 1;
        } else if let Some(star_pos) = star {
            // Yıldıza bir karakter daha yutturup yeniden dene.
            pi = star_pos + 1;
            star_si += 1;
            si = star_si;
        } else {
            return false;
        }
    }
    while pi < pat.len() && pat[pi] == b'*' {
        pi += 1;
    }
    pi == pat.len()
}

/// Boş allowlist'in deny-by-default olduğunu ve hata mesajının
/// model-dostu olduğunu doğrulayan küçük yardımcı testler.
#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn allowlist(patterns: &[&str]) -> FsAllowlist {
        FsAllowlist::from_patterns(patterns.iter().copied()).unwrap()
    }

    #[test]
    fn empty_allowlist_denies_everything() {
        let empty = FsAllowlist::default();
        assert!(empty.is_empty());
        assert_eq!(empty.len(), 0);
        assert!(!empty.allows("/data/x.txt"));
        match empty.check("/data/x.txt") {
            Decision::Deny { reason } => assert!(reason.contains("allowlist dışında")),
            other => panic!("Deny bekleniyordu, geldi: {other:?}"),
        }
    }

    #[test]
    fn invalid_patterns_are_rejected() {
        for bad in ["", "   ", "/data/../..", "a/../../b"] {
            let err = FsAllowlist::from_patterns([bad]).unwrap_err();
            assert!(
                err.to_string().contains(bad),
                "mesaj deseni içermeli: {bad}"
            );
        }
    }

    #[test]
    fn absolute_paths_match_exact_and_prefix_patterns() {
        let fs = allowlist(&["/data"]);
        // Desen dizin kökü olarak hem kendisi hem altındaki her şey.
        assert!(fs.allows("/data"));
        assert!(fs.allows("/data/x.txt"));
        assert!(fs.allows("/data/sub/x.txt"));
        // Kardeş dizin eşleşmez.
        assert!(!fs.allows("/database"));
        assert!(!fs.allows("/dat"));
    }

    #[test]
    fn relative_paths_are_always_denied() {
        let fs = allowlist(&["data", "./data", "**"]);
        assert!(!fs.allows("data"));
        assert!(!fs.allows("data/x.txt"));
        assert!(!fs.allows("./data/x.txt"));
        // check() da aynı kararı model-dostu nedenle verir.
        assert!(matches!(fs.check("data"), Decision::Deny { .. }));
    }

    #[test]
    fn parent_escape_is_denied_lexically() {
        let fs = allowlist(&["/data/**"]);
        // ".." çözülünce allowlist dışına düşer.
        assert!(!fs.allows("/data/../etc/passwd"));
        assert!(!fs.allows("/data/../../etc"));
        // Kök içinde dönüp kalan yol geçerlidir.
        assert!(fs.allows("/data/sub/../sub/x.txt"));
        // Kökten tamamen taşan yol (".." yutacak segment yok) eşleşmez.
        assert!(!fs.allows("/../etc"));
    }

    #[test]
    fn double_star_matches_zero_or_more_segments() {
        let fs = allowlist(&["/data/**/secret.txt"]);
        assert!(fs.allows("/data/secret.txt")); // ** = sıfır segment
        assert!(fs.allows("/data/a/secret.txt"));
        assert!(fs.allows("/data/a/b/c/secret.txt"));
        assert!(!fs.allows("/other/secret.txt"));

        let tree = allowlist(&["/data/**"]);
        assert!(tree.allows("/data"));
        assert!(tree.allows("/data/a/b/c/d.txt"));
        assert!(!tree.allows("/database/a.txt"));
    }

    #[test]
    fn single_star_and_question_mark_stay_within_segment() {
        let fs = allowlist(&["/logs/*.txt", "/tmp/file?.bin"]);
        assert!(fs.allows("/logs/app.txt"));
        assert!(!fs.allows("/logs/app.log"));
        assert!(!fs.allows("/logs/sub/app.txt"), "* alt dizine sarkmamalı");
        assert!(fs.allows("/tmp/file1.bin"));
        assert!(fs.allows("/tmp/fileZ.bin"));
        assert!(
            !fs.allows("/tmp/file12.bin"),
            "? tek karaktere denk gelmeli"
        );
    }

    #[test]
    fn any_pattern_allows_every_absolute_path() {
        let fs = allowlist(&["/**"]);
        assert!(fs.allows("/etc/passwd"));
        assert!(fs.allows("/C:/Windows/system32"));
        assert!(!fs.allows("relative/path"));
    }

    #[test]
    fn windows_style_separators_and_drive_prefixes_normalize() {
        let fs = allowlist(&["C:/workspace/**"]);
        assert!(fs.allows("C:\\workspace\\src\\main.rs"));
        assert!(fs.allows("C:/workspace/src/main.rs"));
        assert!(!fs.allows("C:/other/x.rs"));
        // Sürücü önekli yol mutlak sayılır.
        assert!(is_absolute_lexical("C:\\temp"));
        assert!(is_absolute_lexical("/etc"));
        assert!(is_absolute_lexical("\\\\sunucu\\paylas"));
        assert!(!is_absolute_lexical("etc/passwd"));
        assert!(!is_absolute_lexical(""));
    }

    #[test]
    fn matching_is_case_sensitive_by_design() {
        // Linux dosya sistemleri büyük/küçük harf duyarlıdır; allowlist de
        // öyle davranır (Windows katmanı canonicalize ederek kendi kuralını
        // uygular).
        let fs = allowlist(&["/Data/**"]);
        assert!(fs.allows("/Data/x"));
        assert!(!fs.allows("/data/x"));
    }

    #[test]
    fn check_allow_carries_no_reason_noise() {
        let fs = allowlist(&["/data/**"]);
        assert_eq!(fs.check("/data/a"), Decision::Allow);
    }

    #[test]
    fn pattern_serializes_for_diagnostics() {
        let fs = allowlist(&["/data/**"]);
        let json = serde_json::to_string(&fs).unwrap();
        assert!(json.contains("\"segments\""), "serileştirildi: {json}");
    }
}
