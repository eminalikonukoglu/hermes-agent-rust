//! İçerik-adresli sürüm deposu iskeleti (doc §4.1 `skills-store/`).
//!
//! Yerleşim (basitleştirilmiş, dosya bazlı):
//!
//! ```text
//! <root>/blobs/sha256/<hex>     # içerik-adresli blob (put/get, dedup)
//! <root>/versions/<skill>.json  # sürüm kayıtları (VersionRecord dizisi)
//! <root>/pointers/<skill>.json  # aktif sürüm işaretçisi (rollback hedefi)
//! ```
//!
//! `record_version` yalnız depoda blob'u **var olan** içeriği kaydeder;
//! `rollback` yalnız kayıtlı sürümlere gider (fail-closed — kısmi geri alma
//! yok). JSON pointer/index yazımları atomicdir: temp dosya + `rename`
//! (Windows'ta `MOVEFILE_REPLACE_EXISTING` karşılığı).

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::Digest;

use crate::error::SkillError;
use crate::manifest::SkillName;

/// Kayıtlı sürüm: blob hash'i + semver + zaman damgası (unix saniye).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionRecord {
    /// Blob sha256 özeti (küçük harf hex).
    pub hash: String,
    /// Sürüm; registry sürüm anahtarı.
    pub version: Version,
    /// Kayıt zamanı (unix saniye).
    pub created_at: u64,
}

/// Skill'in aktif sürüm işaretçisi; rollback bu dosyanın güncellenmesidir.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrentPointer {
    /// Skill adı.
    pub skill: String,
    /// İşaret edilen sürüm.
    pub version: Version,
    /// İşaret edilen blob hash'i.
    pub hash: String,
    /// İşaretçinin son güncellenme zamanı (unix saniye).
    pub updated_at: u64,
}

/// İçerik-adresli sürüm deposu.
#[derive(Debug, Clone)]
pub struct ContentStore {
    root: PathBuf,
}

impl ContentStore {
    /// Depoyu açar (yoksa dizin yapısını kurar).
    pub fn open(root: &Path) -> Result<Self, SkillError> {
        fs::create_dir_all(root.join("blobs").join("sha256"))?;
        fs::create_dir_all(root.join("versions"))?;
        fs::create_dir_all(root.join("pointers"))?;
        Ok(Self {
            root: root.to_path_buf(),
        })
    }

    /// Depo kökü.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// İçeriği depolar ve sha256 özetini (hex) döner. Aynı içerik aynı
    /// hash'e gider: blob yazımı dedup'lıdır (varsa yeniden yazılmaz).
    pub fn put(&self, content: &[u8]) -> Result<String, SkillError> {
        let hash = sha256_hex(content);
        let path = self.blob_path(&hash);
        if !path.exists() {
            atomic_write(&path, content)?;
        }
        Ok(hash)
    }

    /// Hash'e göre blob içeriğini okur; yoksa [`SkillError::NotFound`].
    pub fn get(&self, hash: &str) -> Result<Vec<u8>, SkillError> {
        check_hash(hash)?;
        let path = self.blob_path(hash);
        if !path.is_file() {
            return Err(SkillError::NotFound {
                detail: format!("blob {hash}"),
            });
        }
        Ok(fs::read(&path)?)
    }

    /// Sürüm kaydı ekler. Blob depoda yoksa [`SkillError::NotFound`] (bir
    /// sürüm, içeriği olmayan bir hash'i işaret edemez). Aynı sürüm yeniden
    /// kaydedilirse kayıt güncellenir (idempotent); liste deterministik
    /// sıralıdır: `(created_at, version)`.
    pub fn record_version(
        &mut self,
        skill: &str,
        version: Version,
        hash: &str,
    ) -> Result<VersionRecord, SkillError> {
        let name = SkillName::new(skill)?;
        check_hash(hash)?;
        if !self.blob_path(hash).is_file() {
            return Err(SkillError::NotFound {
                detail: format!("blob {hash} depoda yok; önce put() çağırın"),
            });
        }
        let mut records = self.read_versions(&name)?;
        let record = VersionRecord {
            hash: hash.to_owned(),
            version,
            created_at: now_unix()?,
        };
        records.retain(|existing| existing.version != record.version);
        records.push(record.clone());
        sort_records(&mut records);
        self.write_versions(&name, &records)?;
        Ok(record)
    }

    /// Skill'in sürüm kayıtları; deterministik sırada (kayıt sırası değil,
    /// `(created_at, version)` sıralaması).
    pub fn versions(&self, skill: &str) -> Result<Vec<VersionRecord>, SkillError> {
        let name = SkillName::new(skill)?;
        self.read_versions(&name)
    }

    /// Aktif işaretçiyi verilen **kayıtlı** sürüme çevirir (rollback).
    /// Sürüm kayıtlı değilse [`SkillError::NotFound`]: fail-closed.
    pub fn rollback(&mut self, skill: &str, to: &Version) -> Result<(), SkillError> {
        let name = SkillName::new(skill)?;
        let records = self.read_versions(&name)?;
        let record = records
            .iter()
            .find(|existing| existing.version == *to)
            .ok_or_else(|| SkillError::NotFound {
                detail: format!("skill {skill}: sürüm {to} kayıtlı değil"),
            })?;
        let pointer = CurrentPointer {
            skill: name.to_string(),
            version: record.version.clone(),
            hash: record.hash.clone(),
            updated_at: now_unix()?,
        };
        let bytes = serde_json::to_vec_pretty(&pointer).map_err(json_error)?;
        atomic_write(&self.pointer_path(&name)?, &bytes)?;
        Ok(())
    }

    /// Aktif sürüm işaretçisi; hiç rollback/pointer yazılmadıysa `None`.
    pub fn current(&self, skill: &str) -> Result<Option<CurrentPointer>, SkillError> {
        let name = SkillName::new(skill)?;
        let path = self.pointer_path(&name)?;
        if !path.is_file() {
            return Ok(None);
        }
        let raw = fs::read(&path)?;
        serde_json::from_slice(&raw).map(Some).map_err(json_error)
    }

    fn blob_path(&self, hash: &str) -> PathBuf {
        self.root.join("blobs").join("sha256").join(hash)
    }

    fn versions_path(&self, name: &SkillName) -> PathBuf {
        self.root
            .join("versions")
            .join(format!("{}.json", name.as_str()))
    }

    fn pointer_path(&self, name: &SkillName) -> Result<PathBuf, SkillError> {
        Ok(self
            .root
            .join("pointers")
            .join(format!("{}.json", name.as_str())))
    }

    fn read_versions(&self, name: &SkillName) -> Result<Vec<VersionRecord>, SkillError> {
        let path = self.versions_path(name);
        if !path.is_file() {
            return Ok(Vec::new());
        }
        let raw = fs::read(&path)?;
        serde_json::from_slice(&raw).map_err(json_error)
    }

    fn write_versions(
        &self,
        name: &SkillName,
        records: &[VersionRecord],
    ) -> Result<(), SkillError> {
        let bytes = serde_json::to_vec_pretty(records).map_err(json_error)?;
        atomic_write(&self.versions_path(name), &bytes)
    }
}

/// Kayıt listesini deterministik sıraya dizer: `(created_at, version)`.
fn sort_records(records: &mut [VersionRecord]) {
    records.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.version.cmp(&b.version))
    });
}

/// `sha256` özetini küçük harf hex olarak döner (içerik-adres anahtarı).
pub fn sha256_hex(content: &[u8]) -> String {
    let digest = sha2::Sha256::digest(content);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        hex.push(char::from_digit(u32::from(byte) / 16, 16).unwrap_or('0'));
        hex.push(char::from_digit(u32::from(byte) % 16, 16).unwrap_or('0'));
    }
    hex
}

/// Hash biçimi denetimi: 64 küçük harf hex.
fn check_hash(hash: &str) -> Result<(), SkillError> {
    let valid = hash.len() == 64
        && hash
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    if valid {
        Ok(())
    } else {
        Err(SkillError::Validation {
            detail: format!("geçersiz sha256 özeti: '{hash}' (64 hex bekleniyordu)"),
        })
    }
}

/// Şimdiki zaman (unix saniye); saat epoch öncesine saptıysa IO hatası.
fn now_unix() -> Result<u64, SkillError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| SkillError::Io {
            source: io::Error::other(e.to_string()),
        })
        .map(|duration| duration.as_secs())
}

/// Serde JSON hatası → [`SkillError::Parse`] (tek varyant sözleşmesi içinde).
fn json_error(error: serde_json::Error) -> SkillError {
    SkillError::Parse {
        detail: format!("depo JSON işlemi başarısız: {error}"),
    }
}

/// Atomik dosya yazımı: aynı dizinde geçici dosyaya yaz, `rename` ile yerleştir.
pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), SkillError> {
    let dir = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    fs::create_dir_all(&dir)?;
    let file_name = path
        .file_name()
        .map(|n| n.to_os_string())
        .ok_or_else(|| SkillError::Io {
            source: io::Error::other("hedef yolun dosya adı yok"),
        })?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let tmp = dir.join(format!(
        ".{}.tmp-{}-{stamp}",
        file_name.to_string_lossy(),
        std::process::id()
    ));

    let result = (|| -> io::Result<()> {
        let mut file = File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        // Windows'ta MOVEFILE_REPLACE_EXISTING karşılığı: mevcut dosyayı değiştirir.
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if let Err(source) = result {
        let _ = fs::remove_file(&tmp);
        return Err(SkillError::Io { source });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blobs_dir(store: &ContentStore) -> PathBuf {
        store.root().join("blobs").join("sha256")
    }

    #[test]
    fn put_get_roundtrip_ve_dedup() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = ContentStore::open(dir.path())?;

        let hash = store.put(b"skill icerigi")?;
        assert_eq!(hash.len(), 64);
        assert_eq!(store.get(&hash)?, b"skill icerigi");

        // Aynı içerik → aynı hash, tek blob (dedup).
        let again = store.put(b"skill icerigi")?;
        assert_eq!(hash, again);
        assert_eq!(fs::read_dir(blobs_dir(&store))?.count(), 1);

        // Farklı içerik → farklı hash.
        let other = store.put(b"farkli icerik")?;
        assert_ne!(hash, other);
        assert_eq!(fs::read_dir(blobs_dir(&store))?.count(), 2);
        Ok(())
    }

    #[test]
    fn hash_beklenen_deger() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = ContentStore::open(dir.path())?;
        // sha256("abc") = ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad
        let hash = store.put(b"abc")?;
        assert_eq!(
            hash,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        Ok(())
    }

    #[test]
    fn get_hatalari() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = ContentStore::open(dir.path())?;

        let not_found = store
            .get(&"a".repeat(64))
            .err()
            .ok_or_else(|| anyhow::anyhow!("NotFound bekleniyordu"))?;
        assert!(
            matches!(not_found, SkillError::NotFound { .. }),
            "{not_found}"
        );

        let invalid = store
            .get("ZZ-kısa")
            .err()
            .ok_or_else(|| anyhow::anyhow!("Validation bekleniyordu"))?;
        assert!(
            matches!(invalid, SkillError::Validation { .. }),
            "{invalid}"
        );
        Ok(())
    }

    #[test]
    fn blob_olmadan_surum_kaydi_notfound() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = ContentStore::open(dir.path())?;
        let err = store
            .record_version("demo", Version::new(1, 0, 0), &"a".repeat(64))
            .err()
            .ok_or_else(|| anyhow::anyhow!("NotFound bekleniyordu"))?;
        assert!(matches!(err, SkillError::NotFound { .. }), "{err}");
        Ok(())
    }

    #[test]
    fn surum_kaydi_siralamasi_deterministik() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = ContentStore::open(dir.path())?;
        let h1 = store.put(b"v1")?;
        let h2 = store.put(b"v2")?;
        let h3 = store.put(b"v3")?;

        store.record_version("demo", Version::new(1, 2, 0), &h2)?;
        store.record_version("demo", Version::new(1, 0, 0), &h1)?;
        store.record_version("demo", Version::new(1, 1, 0), &h3)?;

        let records = store.versions("demo")?;
        assert_eq!(records.len(), 3);
        // Deterministik sıra: liste kendi (created_at, version) sıralamasına eşittir.
        let mut expected = records.clone();
        expected.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.version.cmp(&b.version))
        });
        assert_eq!(records, expected);
        // İçerik sözleşmesi: her sürüm doğru blob'a işaret eder.
        let hash_of = |version: &Version, records: &[VersionRecord]| -> anyhow::Result<String> {
            records
                .iter()
                .find(|record| record.version == *version)
                .map(|record| record.hash.clone())
                .ok_or_else(|| anyhow::anyhow!("{version} kaydı yok"))
        };
        assert_eq!(hash_of(&Version::new(1, 0, 0), &records)?, h1);
        assert_eq!(hash_of(&Version::new(1, 1, 0), &records)?, h3);
        assert_eq!(hash_of(&Version::new(1, 2, 0), &records)?, h2);

        // Aynı sürüm yeniden kaydedilirse kayıt güncellenir (idempotent);
        // liste uzunluğu değişmez ve iki çağrı aynı sırayı döner.
        store.record_version("demo", Version::new(1, 1, 0), &h1)?;
        let records_again = store.versions("demo")?;
        assert_eq!(records_again.len(), 3);
        assert_eq!(hash_of(&Version::new(1, 1, 0), &records_again)?, h1);
        let mut sorted_again = records_again.clone();
        sorted_again.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.version.cmp(&b.version))
        });
        assert_eq!(records_again, sorted_again);
        Ok(())
    }

    #[test]
    fn rollback_ve_current_pointer() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = ContentStore::open(dir.path())?;
        let h1 = store.put(b"surum-1")?;
        let h2 = store.put(b"surum-2")?;

        store.record_version("demo", Version::new(1, 0, 0), &h1)?;
        store.record_version("demo", Version::new(1, 1, 0), &h2)?;

        // Başlangıçta işaretçi yok.
        assert!(store.current("demo")?.is_none());

        // Kayıtlı olmayan sürüme rollback → NotFound (fail-closed).
        let err = store
            .rollback("demo", &Version::new(9, 9, 9))
            .err()
            .ok_or_else(|| anyhow::anyhow!("NotFound bekleniyordu"))?;
        assert!(matches!(err, SkillError::NotFound { .. }), "{err}");

        // Geri alma = işaretçi çevirme; dosya üstüne yazma yok.
        store.rollback("demo", &Version::new(1, 0, 0))?;
        let pointer = store
            .current("demo")?
            .ok_or_else(|| anyhow::anyhow!("pointer bekleniyordu"))?;
        assert_eq!(pointer.version, Version::new(1, 0, 0));
        assert_eq!(pointer.hash, h1);
        assert_eq!(pointer.skill, "demo");
        assert_eq!(store.get(&pointer.hash)?, b"surum-1");
        Ok(())
    }

    #[test]
    fn atomic_write_mevcut_dosyayi_degistirir() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("pointer.json");
        atomic_write(&path, b"bir")?;
        atomic_write(&path, b"iki")?;
        assert_eq!(fs::read(&path)?, b"iki");
        // Geçici dosya kalmaz.
        let leftovers: Vec<_> = fs::read_dir(dir.path())?
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        Ok(())
    }
}
