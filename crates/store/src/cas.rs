//! Content-addressed object store for pre-images and large outputs (DES-G3-006).

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use sha2::{Digest, Sha256};

use crate::paths::ProfileRoot;
use crate::{Result, StoreError};

const HEX: &[u8; 16] = b"0123456789abcdef";
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Lowercase hex SHA-256 of stored bytes.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Sha256Hex(String);

impl Sha256Hex {
    pub fn from_digest(digest: &[u8]) -> Self {
        let mut text = String::with_capacity(digest.len() * 2);
        for byte in digest {
            text.push(HEX[usize::from(byte >> 4)] as char);
            text.push(HEX[usize::from(byte & 0x0f)] as char);
        }
        Self(text)
    }

    pub fn parse(value: &str) -> Result<Self> {
        let valid = value.len() == 64
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        if valid {
            Ok(Self(value.to_string()))
        } else {
            Err(StoreError::InvalidHash(value.to_string()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Sha256Hex {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl AsRef<str> for Sha256Hex {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// Metadata of one stored object.
#[derive(Debug, Clone)]
pub struct ObjectMeta {
    pub hash: Sha256Hex,
    pub len: u64,
    pub modified: SystemTime,
}

/// Objects live at `store/objects/<aa>/<sha256>`.
#[derive(Debug, Clone)]
pub struct ObjectStore {
    root: PathBuf,
}

impl ObjectStore {
    pub fn new(profile: &ProfileRoot) -> Self {
        Self {
            root: profile.objects_dir(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn path_of(&self, hash: &Sha256Hex) -> PathBuf {
        let text = hash.as_str();
        self.root.join(&text[..2]).join(text)
    }

    pub fn exists(&self, hash: &Sha256Hex) -> bool {
        self.path_of(hash).is_file()
    }

    /// Writes bytes atomically and returns their hash. Idempotent for existing
    /// objects: the stored file is not rewritten.
    pub fn put_bytes(&self, bytes: &[u8]) -> Result<Sha256Hex> {
        let hash = Sha256Hex::from_digest(&Sha256::digest(bytes));
        if self.exists(&hash) {
            return Ok(hash);
        }
        fs::create_dir_all(&self.root)?;
        let temp = self.staging_path();
        let written = (|| -> Result<()> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            Ok(())
        })();
        if let Err(error) = written {
            let _ = fs::remove_file(&temp);
            return Err(error);
        }
        self.commit_temp(&temp, &hash)
    }

    /// Streams a file into the store without loading it into memory.
    pub fn put_file(&self, source: &Path) -> Result<Sha256Hex> {
        fs::create_dir_all(&self.root)?;
        let temp = self.staging_path();
        let mut reader = File::open(source)?;
        let written = (|| -> Result<Sha256Hex> {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)?;
            let mut hasher = Sha256::new();
            let mut buffer = [0u8; 64 * 1024];
            loop {
                let read = reader.read(&mut buffer)?;
                if read == 0 {
                    break;
                }
                hasher.update(&buffer[..read]);
                file.write_all(&buffer[..read])?;
            }
            file.sync_all()?;
            Ok(Sha256Hex::from_digest(hasher.finalize().as_slice()))
        })();
        let hash = match written {
            Ok(hash) => hash,
            Err(error) => {
                let _ = fs::remove_file(&temp);
                return Err(error);
            }
        };
        if self.exists(&hash) {
            let _ = fs::remove_file(&temp);
            return Ok(hash);
        }
        self.commit_temp(&temp, &hash)
    }

    pub fn get(&self, hash: &Sha256Hex) -> Result<Vec<u8>> {
        Ok(fs::read(self.path_of(hash))?)
    }

    pub fn open(&self, hash: &Sha256Hex) -> Result<File> {
        Ok(File::open(self.path_of(hash))?)
    }

    /// Removes one object; returns `false` when it was already gone.
    pub fn remove(&self, hash: &Sha256Hex) -> Result<bool> {
        match fs::remove_file(self.path_of(hash)) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// Lists every stored object, ignoring temporary files.
    pub fn list_objects(&self) -> Result<Vec<ObjectMeta>> {
        let mut objects = Vec::new();
        let entries = match fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(objects),
            Err(error) => return Err(error.into()),
        };
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            for file in fs::read_dir(entry.path())? {
                let file = file?;
                let metadata = file.metadata()?;
                if !metadata.is_file() {
                    continue;
                }
                let Some(name) = file.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                let Ok(hash) = Sha256Hex::parse(&name) else {
                    continue;
                };
                objects.push(ObjectMeta {
                    hash,
                    len: metadata.len(),
                    modified: metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                });
            }
        }
        objects.sort_by(|left, right| left.hash.cmp(&right.hash));
        Ok(objects)
    }

    fn staging_path(&self) -> PathBuf {
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        self.root
            .join(format!(".tmp-{}-{counter}", std::process::id()))
    }

    fn commit_temp(&self, temp: &Path, hash: &Sha256Hex) -> Result<Sha256Hex> {
        let destination = self.path_of(hash);
        if let Some(parent) = destination.parent() {
            fs::create_dir_all(parent)?;
        }
        match fs::rename(temp, &destination) {
            Ok(()) => Ok(hash.clone()),
            Err(error) => {
                let _ = fs::remove_file(temp);
                Err(error.into())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn hash_round_trips_and_rejects_invalid_input() {
        let hash = Sha256Hex::from_digest(&Sha256::digest(b"abc"));
        assert_eq!(
            hash.as_str(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(Sha256Hex::parse(hash.as_str()).unwrap(), hash);
        assert!(Sha256Hex::parse("ABC").is_err());
        assert!(Sha256Hex::parse(&"g".repeat(64)).is_err());
    }

    #[test]
    fn put_get_and_idempotency() {
        let dir = tempdir().unwrap();
        let profile = ProfileRoot::new(dir.path());
        let store = ObjectStore::new(&profile);

        let hash = store.put_bytes(b"hello").unwrap();
        assert!(store.exists(&hash));
        assert_eq!(store.get(&hash).unwrap(), b"hello");
        assert_eq!(
            store.path_of(&hash),
            profile
                .objects_dir()
                .join(&hash.as_str()[..2])
                .join(hash.as_str())
        );

        let before = fs::metadata(store.path_of(&hash))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(store.put_bytes(b"hello").unwrap(), hash);
        let after = fs::metadata(store.path_of(&hash))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(before, after, "existing objects are not rewritten");
    }

    #[test]
    fn put_file_matches_put_bytes() {
        let dir = tempdir().unwrap();
        let profile = ProfileRoot::new(dir.path());
        let store = ObjectStore::new(&profile);
        let source = dir.path().join("source.bin");
        fs::write(&source, b"streamed content").unwrap();

        let from_file = store.put_file(&source).unwrap();
        let from_bytes = store.put_bytes(b"streamed content").unwrap();
        assert_eq!(from_file, from_bytes);

        let mut file = store.open(&from_file).unwrap();
        let mut content = String::new();
        file.read_to_string(&mut content).unwrap();
        assert_eq!(content, "streamed content");
    }

    #[test]
    fn list_objects_skips_staging_files() {
        let dir = tempdir().unwrap();
        let profile = ProfileRoot::new(dir.path());
        let store = ObjectStore::new(&profile);
        let hash = store.put_bytes(b"listed").unwrap();
        fs::create_dir_all(store.root()).unwrap();
        fs::write(store.root().join(".tmp-1-0"), b"staging").unwrap();

        let objects = store.list_objects().unwrap();
        assert_eq!(objects.len(), 1);
        assert_eq!(objects[0].hash, hash);
        assert_eq!(objects[0].len, 6);
    }
}
