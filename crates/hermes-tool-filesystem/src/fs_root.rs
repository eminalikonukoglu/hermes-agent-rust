//! Filesystem allowlist kökü (docs/05 §8.2).
//!
//! Tüm tool işlemleri yolu bu modülden geçirmek zorundadır: mutlak yollar ve
//! `..` kaçışları sözcük düzeyinde reddedilir; ayrıca sonuç canonicalize
//! edilerek **symlink ile kök kaçışı** ikinci kapıda yakalanır. Var olmayan
//! hedefler için en derin mevcut ata canonicalize edilip kalan bileşenler
//! üzerine eklenir (yazma tool'ları henüz var olmayan dosyaya yazabilir).

use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

/// Yol çözümleme hataları.
#[derive(Debug, thiserror::Error)]
pub enum PathError {
    /// Yol boş veya boşluktan ibaret.
    #[error("yol boş olamaz")]
    Empty,
    /// Mutlak yol veya sürücü/UNC öneki: kök göreli yol beklenir.
    #[error("mutlak yol kabul edilmez (kök göreli beklenir): '{0}'")]
    Absolute(String),
    /// Sözcük veya canonical çözümleme sonucu kök dizin dışına çıkıyor.
    #[error("kök dizin dışına çıkış reddedildi: '{0}'")]
    OutsideRoot(String),
    /// Temel I/O arızası.
    #[error("yol çözümlenemedi: {0}")]
    Io(#[from] std::io::Error),
}

/// Allowlist kökü — canonicalize edilmiş tek bir dizin.
#[derive(Debug, Clone)]
pub struct FsRoot {
    root: PathBuf,
}

impl FsRoot {
    /// Yeni kök. Yol mevcut bir dizin olmalı ve symlink OLMAMALI
    /// (kökün kendisi allowlist sınırı olmalı, takma adı değil).
    pub fn new(path: impl AsRef<Path>) -> Result<Self, PathError> {
        let given = path.as_ref();
        let meta = std::fs::symlink_metadata(given)?;
        if meta.file_type().is_symlink() {
            return Err(PathError::Io(std::io::Error::other(
                "kök dizin bir symlink olamaz",
            )));
        }
        if !meta.is_dir() {
            return Err(PathError::Io(std::io::Error::other(
                "kök bir dizin olmalıdır",
            )));
        }
        let canonical = std::fs::canonicalize(given)?;
        Ok(Self { root: canonical })
    }

    /// Canonical kök yolu.
    pub fn path(&self) -> &Path {
        &self.root
    }

    /// Göreli yolu kök altında güvenle çözümler.
    ///
    /// Kurallar:
    /// - boş yol → [`PathError::Empty`]
    /// - mutlak yol / sürücü öneki → [`PathError::Absolute`]
    /// - `..` ile kökten çıkış → [`PathError::OutsideRoot`]
    /// - symlink ile kökten çıkış → [`PathError::OutsideRoot`]
    /// - `"."` → kökün kendisi (list_dir için anlamlı)
    pub fn resolve(&self, relative: &str) -> Result<PathBuf, PathError> {
        if relative.trim().is_empty() {
            return Err(PathError::Empty);
        }
        let candidate = Path::new(relative);
        if candidate.is_absolute() {
            return Err(PathError::Absolute(relative.to_owned()));
        }

        // Sözcük düzeyi denetim: `..` kökten dışarı çıkamaz.
        let mut depth: usize = 0;
        for component in candidate.components() {
            match component {
                Component::CurDir => {}
                Component::Normal(_) => depth += 1,
                Component::ParentDir => {
                    if depth == 0 {
                        return Err(PathError::OutsideRoot(relative.to_owned()));
                    }
                    depth -= 1;
                }
                // RootDir ve Prefix (C:\, \\server\share) mutlak sayılır.
                Component::RootDir | Component::Prefix(_) => {
                    return Err(PathError::Absolute(relative.to_owned()));
                }
            }
        }

        let joined = self.root.join(candidate);
        let canonical = canonicalize_existing_prefix(&joined)?;
        if !canonical.starts_with(&self.root) {
            // Symlink vb. ile kök dışına sarkma.
            return Err(PathError::OutsideRoot(relative.to_owned()));
        }
        Ok(canonical)
    }
}

/// Yolu canonicalize eder; hedef yoksa en derin mevcut ata canonicalize
/// edilip silinen bileşenler (symlink'siz) üzerine eklenir.
fn canonicalize_existing_prefix(path: &Path) -> Result<PathBuf, PathError> {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return Ok(canonical);
    }

    let mut components: Vec<OsString> = path
        .components()
        .map(|c| c.as_os_str().to_os_string())
        .collect();
    let mut removed: Vec<OsString> = Vec::new();
    while components.len() > 1 {
        let Some(last) = components.pop() else { break };
        removed.push(last);
        let candidate: PathBuf = components.iter().collect();
        if let Ok(base) = std::fs::canonicalize(&candidate) {
            let mut resolved = base;
            for component in removed.iter().rev() {
                resolved.push(component);
            }
            return Ok(resolved);
        }
    }
    Err(PathError::Io(std::io::Error::from(ErrorKind::NotFound)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{TempDir, must};
    use std::fs;

    #[test]
    fn new_accepts_existing_dir_only() {
        let dir = TempDir::new();
        must(FsRoot::new(dir.path()));

        // Var olmayan yol reddedilir.
        let missing = dir.path().join("yok");
        assert!(FsRoot::new(&missing).is_err());

        // Dosya kök olamaz.
        let file_path = dir.path().join("dosya.txt");
        must(fs::write(&file_path, "içerik"));
        assert!(FsRoot::new(&file_path).is_err());
    }

    #[test]
    fn resolve_happy_paths() {
        let dir = TempDir::new();
        let root = must(FsRoot::new(dir.path()));
        must(fs::create_dir_all(dir.path().join("alt/dir")));
        must(fs::write(dir.path().join("alt/dir/f.txt"), "x"));

        let resolved = must(root.resolve("alt/dir/f.txt"));
        assert_eq!(
            resolved,
            must(fs::canonicalize(dir.path().join("alt/dir/f.txt")))
        );

        // "." → kökün kendisi.
        assert_eq!(must(root.resolve(".")), must(fs::canonicalize(dir.path())));

        // Noktalı bileşenler sözcük düzeyinde çözülür.
        let dotted = must(root.resolve("alt/../alt/dir/f.txt"));
        assert_eq!(dotted, resolved);
    }

    #[test]
    fn resolve_rejects_escape_attempts() {
        let dir = TempDir::new();
        let root = must(FsRoot::new(dir.path()));

        // Yol ayırıcı semantiği platforma göredir: POSIX'te ters-bölü
        // (\) yol ayırıcı DEĞİL, geçerli dosya-adı karakteridir. Windows
        // ayağı ayırıcı olarak kabul eder ve kaçışı reddeder; POSIX ayağı
        // aynı dizgeyi kök-içi tek bileşen olarak çözer (Ok) — iki sözleşme
        // de kasıtlıdır (bkz. docs/14 fs_root sözleşmesi).
        #[cfg(windows)]
        {
            for evil in ["../dış", "a/../../dış", "..", "..\\..\\x"] {
                match root.resolve(evil) {
                    Err(PathError::OutsideRoot(reason)) => assert_eq!(reason, evil),
                    other => panic!("OutsideRoot bekleniyordu ({evil}), geldi: {other:?}"),
                }
            }
        }
        #[cfg(not(windows))]
        {
            for evil in ["../dış", "a/../../dış", ".."] {
                match root.resolve(evil) {
                    Err(PathError::OutsideRoot(reason)) => assert_eq!(reason, evil),
                    other => panic!("OutsideRoot bekleniyordu ({evil}), geldi: {other:?}"),
                }
            }
            // POSIX'te ters-bölü içeren dizge kök-içi meşru bir addır.
            let backslashed = must(root.resolve("..\\..\\x"));
            assert!(backslashed.starts_with(must(fs::canonicalize(dir.path()))));
        }

        // "a/.." köke döner (sınır dışına çıkmaz) → kök içinde kalmalı.
        // Windows'ta canonicalize `..`'yi leksik çöker (köke eşit); POSIX'te
        // `a` mevcut değilse kuyruk korunur (`resolve_supports_not_yet_
        // existing_targets` sözleşmesi). Taşıyıcı özellik: kök içinde kalmak.
        assert!(must(root.resolve("a/..")).starts_with(must(fs::canonicalize(dir.path()))));
        #[cfg(windows)]
        assert_eq!(
            must(root.resolve("a/..")),
            must(fs::canonicalize(dir.path())),
            "Windows'ta `a/..` köke leksik çöker"
        );

        // Mutlak yollar platform semantiğiyle reddedilir: POSIX'te yalnız
        // '/'-başlangıçlı yollar mutlaktır; sürücü-harfi/UNC dizgeleri orada
        // göreli addır ve kök içinde çözülür (Ok).
        #[cfg(windows)]
        {
            for absolute in ["/etc/passwd", "C:\\Windows", "\\\\sunucu\\paylas"] {
                match root.resolve(absolute) {
                    Err(PathError::Absolute(reason)) => assert_eq!(reason, absolute),
                    other => panic!("Absolute bekleniyordu ({absolute}), geldi: {other:?}"),
                }
            }
        }
        #[cfg(not(windows))]
        {
            match root.resolve("/etc/passwd") {
                Err(PathError::Absolute(reason)) => assert_eq!(reason, "/etc/passwd"),
                other => panic!("Absolute bekleniyordu (/etc/passwd), geldi: {other:?}"),
            }
            for posix_relative in ["C:\\Windows", "\\\\sunucu\\paylas"] {
                let resolved = must(root.resolve(posix_relative));
                assert!(resolved.starts_with(must(fs::canonicalize(dir.path()))));
            }
        }

        assert!(matches!(root.resolve(""), Err(PathError::Empty)));
        assert!(matches!(root.resolve("   "), Err(PathError::Empty)));
    }

    #[test]
    fn resolve_supports_not_yet_existing_targets() {
        let dir = TempDir::new();
        let root = must(FsRoot::new(dir.path()));
        let target = must(root.resolve("yeni/derin/dosya.txt"));
        // Mevcut olmayan bileşenler korunur; kök altında kalır.
        assert!(target.starts_with(must(fs::canonicalize(dir.path()))));
        assert!(target.ends_with("dosya.txt"));
    }

    #[test]
    fn symlink_escape_is_rejected() {
        let dir = TempDir::new();
        let outside = TempDir::new();
        let root = must(FsRoot::new(dir.path()));
        must(fs::create_dir(dir.path().join("icerdek")));
        let link_path = dir.path().join("koprü");

        // Kök DIŞINDAKİ ikinci geçici dizine işaret eden symlink.
        let created = make_symlink_dir(&link_path, outside.path());
        if created.is_err() {
            eprintln!("symlink üretilemedi (yetki); symlink kaçış testi atlandı");
            return;
        }

        match root.resolve("koprü/x.txt") {
            Err(PathError::OutsideRoot(_)) => {}
            other => panic!("symlink kaçışı reddedilmeliydi, geldi: {other:?}"),
        }
        // Kök içine işaret eden symlink sorunsuz çözülür.
        must(fs::create_dir(dir.path().join("ic")));
        let inside_link = dir.path().join("ic_koprü");
        let inside_target = dir.path().join("ic");
        if make_symlink_dir(&inside_link, &inside_target).is_err() {
            eprintln!("symlink üretilemedi (yetki); iç symlink testi atlandı");
            return;
        }
        assert!(must(root.resolve("ic_koprü/x.txt")).starts_with(root.path()));
    }

    /// Platforma göre dizin symlinki üretir.
    #[cfg(unix)]
    fn make_symlink_dir(link: &Path, target: &Path) -> std::io::Result<()> {
        std::os::unix::fs::symlink(target, link)
    }

    /// Platforma göre dizin symlinki üretir.
    #[cfg(windows)]
    fn make_symlink_dir(link: &Path, target: &Path) -> std::io::Result<()> {
        std::os::windows::fs::symlink_dir(target, link)
    }
}
