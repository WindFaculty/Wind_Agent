//! Installs only reviewed npm artifacts. No package manager or scripts run.
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use flate2::read::GzDecoder;
use futures_util::StreamExt;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::sync::Arc;

use windagent_code_api::{LspArtifact, LspArtifactKind, LspCatalogEntry, LspLanguage};

use crate::host::CodeHost;

use super::discover::{artifacts, executable_on_path, installed_entry, installed_root, version};

const MAX_DOWNLOAD: usize = 64 * 1024 * 1024;
const MAX_UNPACKED: u64 = 256 * 1024 * 1024;
const BLOCK: usize = 512;
const RECEIPT: &str = "artifacts.json";

pub(super) fn catalog(language: LspLanguage) -> Option<&'static LspCatalogEntry> {
    static CATALOG: OnceLock<Vec<LspCatalogEntry>> = OnceLock::new();
    CATALOG
        .get_or_init(|| {
            serde_json::from_str(include_str!("catalog.json")).expect("compiled LSP catalog")
        })
        .iter()
        .find(|entry| entry.language == language)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallErrorCode {
    Internal,
    NotFound,
    DownloadFailed,
    HashMismatch,
}

#[derive(Debug)]
pub struct InstallError {
    pub code: InstallErrorCode,
    pub message: String,
}

impl InstallError {
    pub fn new(code: InstallErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl From<io::Error> for InstallError {
    fn from(error: io::Error) -> Self {
        Self::new(
            InstallErrorCode::Internal,
            format!("Cannot stage language server: {error}"),
        )
    }
}

pub(super) fn verified_install(root: &Path, entry: &LspCatalogEntry) -> bool {
    fs::read(root.join(RECEIPT))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Vec<LspArtifact>>(&bytes).ok())
        .is_some_and(|saved| saved == artifacts(entry))
}

pub(super) async fn install(
    profile: &Path,
    entry: &'static LspCatalogEntry,
    host: &Arc<dyn CodeHost>,
) -> Result<(), InstallError> {
    check_node(entry, executable_on_path("node").as_deref())?;
    let client = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(90))
        .build()
        .map_err(download_error)?;
    let mut downloads = Vec::with_capacity(entry.artifacts.len());
    for artifact in &entry.artifacts {
        let url = reqwest::Url::parse(&artifact.url).map_err(download_error)?;
        if url.host_str() != Some("registry.npmjs.org") {
            return Err(download_error("Artifact is outside the npm registry"));
        }
        let bytes = fetch(&client, url).await;
        let downloaded = bytes
            .as_ref()
            .is_ok_and(|bytes| verify(bytes, &artifact.sha256));
        host.record_process(json!({
            "kind": "lsp", "operation": "download", "server_id": entry.server_id,
            "server_version": version(entry), "artifact": artifact.name,
            "version": artifact.version, "sha256": artifact.sha256, "verified": downloaded,
        }));
        downloads.push(bytes?);
        if !downloaded {
            return Err(hash_error(&artifact.name));
        }
    }
    let profile = profile.to_path_buf();
    tokio::task::spawn_blocking(move || stage(&profile, entry, downloads))
        .await
        .map_err(|error| InstallError::new(InstallErrorCode::Internal, error.to_string()))?
}

fn check_node(entry: &LspCatalogEntry, node: Option<&Path>) -> Result<(), InstallError> {
    if entry.requires_node && node.is_none() {
        return Err(InstallError::new(
            InstallErrorCode::NotFound,
            "Node.js is required on PATH to install this language server",
        ));
    }
    Ok(())
}

async fn fetch(client: &reqwest::Client, url: reqwest::Url) -> Result<Vec<u8>, InstallError> {
    let response = client
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(download_error)?;
    let mut bytes = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(download_error)?;
        if bytes.len().saturating_add(chunk.len()) > MAX_DOWNLOAD {
            return Err(download_error("Artifact exceeds the download limit"));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn download_error(error: impl std::fmt::Display) -> InstallError {
    InstallError::new(
        InstallErrorCode::DownloadFailed,
        format!("Language server download failed: {error}"),
    )
}

fn hash_error(name: &str) -> InstallError {
    InstallError::new(
        InstallErrorCode::HashMismatch,
        format!("Pinned SHA-256 mismatch for {name}"),
    )
}

fn verify(bytes: &[u8], expected: &str) -> bool {
    format!("{:x}", Sha256::digest(bytes)) == expected
}

fn stage(
    profile: &Path,
    entry: &LspCatalogEntry,
    downloads: Vec<Vec<u8>>,
) -> Result<(), InstallError> {
    if downloads.len() != entry.artifacts.len() {
        return Err(InstallError::new(
            InstallErrorCode::DownloadFailed,
            "Incomplete language server download",
        ));
    }
    for (bytes, artifact) in downloads.iter().zip(&entry.artifacts) {
        if !verify(bytes, &artifact.sha256) {
            return Err(hash_error(&artifact.name));
        }
    }
    let target = installed_root(profile, entry);
    let parent = target
        .parent()
        .ok_or_else(|| invalid("Invalid installation path"))?;
    fs::create_dir_all(parent)?;
    let staged = tempfile::Builder::new()
        .prefix(".install-")
        .tempdir_in(parent)?;
    for (bytes, artifact) in downloads.iter().zip(&entry.artifacts) {
        if artifact.kind != LspArtifactKind::NpmTarball {
            return Err(invalid("Unsupported language server artifact").into());
        }
        let destination = staged.path().join("node_modules").join(&artifact.name);
        fs::create_dir_all(&destination)?;
        unpack(bytes, &destination)?;
    }
    if !installed_entry(staged.path(), entry.language).is_file()
        || (entry.language == LspLanguage::Typescript
            && !staged
                .path()
                .join("node_modules/typescript/lib/tsserver.js")
                .is_file())
    {
        return Err(invalid("Language server artifact is missing its entry point").into());
    }
    fs::write(
        staged.path().join(RECEIPT),
        serde_json::to_vec(&artifacts(entry)).map_err(io::Error::other)?,
    )?;
    // An existing but invalid installation (missing entry or receipt) is moved
    // aside first so a reinstall can repair it.
    let stale = if target.exists() {
        let stale = tempfile::Builder::new()
            .prefix(".stale-")
            .tempdir_in(parent)?;
        fs::rename(&target, stale.path().join("old"))?;
        Some(stale)
    } else {
        None
    };
    fs::rename(staged.path(), &target)?;
    drop(stale);
    Ok(())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Accepts the npm tar subset (regular files, directories, and local PAX
/// metadata). It never creates links or consults paths outside staging.
fn unpack(bytes: &[u8], destination: &Path) -> io::Result<()> {
    let mut archive = GzDecoder::new(bytes);
    let mut header = [0; BLOCK];
    let mut unpacked = 0;
    let mut next_path = None;
    loop {
        archive.read_exact(&mut header)?;
        if header == [0; BLOCK] {
            archive.read_exact(&mut header)?;
            if header != [0; BLOCK] || next_path.is_some() {
                return Err(invalid("Invalid tar terminator"));
            }
            // Drain and validate the gzip checksum. Only zero padding is legal.
            let mut padding = [0; BLOCK];
            loop {
                let n = archive.read(&mut padding)?;
                unpacked += n as u64;
                if n == 0 {
                    return Ok(());
                }
                if unpacked > MAX_UNPACKED || padding[..n].iter().any(|byte| *byte != 0) {
                    return Err(invalid("Invalid tar padding"));
                }
            }
        }
        let sum = header
            .iter()
            .enumerate()
            .map(|(index, &byte)| {
                u64::from(if (148..156).contains(&index) {
                    b' '
                } else {
                    byte
                })
            })
            .sum::<u64>();
        if sum != octal(&header[148..156])? || &header[257..262] != b"ustar" {
            return Err(invalid("Invalid tar header"));
        }
        let size = octal(&header[124..136])?;
        let padding = (BLOCK as u64 - size % BLOCK as u64) % BLOCK as u64;
        unpacked = unpacked
            .saturating_add(BLOCK as u64)
            .saturating_add(size)
            .saturating_add(padding);
        if unpacked > MAX_UNPACKED {
            return Err(invalid("Tar archive exceeds the extraction limit"));
        }
        let name = field(&header[..100])?;
        let prefix = field(&header[345..500])?;
        let path = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}/{name}")
        };
        let mut data = archive.by_ref().take(size);
        match header[156] {
            b'x' => {
                safe_tar_path(&format!("package/{path}"), false)?;
                if size > 65536 || next_path.is_some() {
                    return Err(invalid("Invalid tar PAX metadata"));
                }
                let mut metadata = Vec::new();
                data.read_to_end(&mut metadata)?;
                next_path = pax_path(&metadata)?;
            }
            kind @ (0 | b'0' | b'5') => {
                let directory = kind == b'5';
                // Validate the raw path too, even if a PAX record overrides it.
                let raw = safe_tar_path(&path, directory)?;
                let relative = if let Some(path) = next_path.take() {
                    safe_tar_path(&path, directory)?
                } else {
                    raw
                };
                let target = destination.join(relative);
                if directory {
                    if size != 0 {
                        return Err(invalid("Tar directory contains data"));
                    }
                    fs::create_dir_all(target)?;
                } else {
                    let parent = target
                        .parent()
                        .ok_or_else(|| invalid("Missing tar parent"))?;
                    fs::create_dir_all(parent)?;
                    let mut file = OpenOptions::new()
                        .create_new(true)
                        .write(true)
                        .open(target)?;
                    io::copy(&mut data, &mut file)?;
                }
            }
            _ => return Err(invalid("Unsupported tar entry type")),
        }
        if data.limit() != 0 {
            return Err(invalid("Truncated tar entry"));
        }
        archive.read_exact(&mut [0; BLOCK][..padding as usize])?;
    }
}

fn field(bytes: &[u8]) -> io::Result<&str> {
    let end = bytes
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(bytes.len());
    std::str::from_utf8(&bytes[..end]).map_err(io::Error::other)
}

fn octal(bytes: &[u8]) -> io::Result<u64> {
    u64::from_str_radix(field(bytes)?.trim(), 8).map_err(io::Error::other)
}

fn pax_path(mut bytes: &[u8]) -> io::Result<Option<String>> {
    let mut path = None;
    while !bytes.is_empty() {
        let space = bytes
            .iter()
            .position(|&byte| byte == b' ')
            .ok_or_else(|| invalid("Invalid PAX record"))?;
        let length = std::str::from_utf8(&bytes[..space])
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|&n| n > space + 2 && n <= bytes.len())
            .ok_or_else(|| invalid("Invalid PAX record length"))?;
        if bytes[length - 1] != b'\n' {
            return Err(invalid("Invalid PAX record"));
        }
        let record =
            std::str::from_utf8(&bytes[space + 1..length - 1]).map_err(io::Error::other)?;
        let (key, value) = record
            .split_once('=')
            .ok_or_else(|| invalid("Invalid PAX record"))?;
        match key {
            "path" if path.is_none() => path = Some(value.to_owned()),
            "path" | "size" | "linkpath" => return Err(invalid("Unsupported PAX override")),
            _ => {}
        }
        bytes = &bytes[length..];
    }
    Ok(path)
}

fn safe_tar_path(path: &str, directory: bool) -> io::Result<PathBuf> {
    let path = if directory {
        path.trim_end_matches('/')
    } else {
        path
    };
    let mut parts = path.split('/');
    if parts.next() != Some("package") {
        return Err(invalid("Tar entry is outside the package directory"));
    }
    let mut relative = PathBuf::new();
    for part in parts {
        let stem = part
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end_matches(' ')
            .to_ascii_uppercase();
        let reserved = matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ) || ["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|n| {
                matches!(
                    n,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        });
        if part.is_empty()
            || part.ends_with(['.', ' '])
            || reserved
            || part
                .chars()
                .any(|c| c.is_control() || "\\:*?\"<>|".contains(c))
        {
            return Err(invalid("Unsafe tar entry path"));
        }
        relative.push(part);
    }
    if relative.as_os_str().is_empty() && !directory {
        return Err(invalid("Missing tar entry path"));
    }
    Ok(relative)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::{Compression, write::GzEncoder};

    use super::*;

    fn tarball(path: &str, data: &[u8]) -> Vec<u8> {
        let mut header = [0; BLOCK];
        header[..path.len()].copy_from_slice(path.as_bytes());
        let size = format!("{:011o}\0", data.len());
        header[124..136].copy_from_slice(size.as_bytes());
        header[148..156].fill(b' ');
        header[156] = b'0';
        header[257..265].copy_from_slice(b"ustar\x0000");
        let sum: u32 = header.iter().map(|&byte| u32::from(byte)).sum();
        header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        let mut gzip = GzEncoder::new(Vec::new(), Compression::fast());
        gzip.write_all(&header).unwrap();
        gzip.write_all(data).unwrap();
        gzip.write_all(&vec![
            0;
            data.len().next_multiple_of(BLOCK) - data.len()
                + 2 * BLOCK
        ])
        .unwrap();
        gzip.finish().unwrap()
    }

    fn fixture(bytes: &[u8]) -> LspCatalogEntry {
        let mut entry = catalog(LspLanguage::Python).unwrap().clone();
        entry.artifacts[0].sha256 = format!("{:x}", Sha256::digest(bytes));
        entry
    }

    #[test]
    fn hash_mismatch_leaves_profile_empty() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = tarball("package/langserver.index.js", b"// test fixture");
        let mut entry = fixture(&bytes);
        entry.artifacts[0].sha256 = "0".repeat(64);
        let error = stage(dir.path(), &entry, vec![bytes]).unwrap_err();
        assert_eq!(error.code, InstallErrorCode::HashMismatch);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn tar_traversal_is_rejected_and_staging_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        for path in [
            "../escaped.js",
            "package/../escaped.js",
            "package/a\\..\\escaped.js",
            "package/file.js:stream",
            "package/NUL.txt",
            "package/foo./test.js",
        ] {
            let bytes = tarball(path, b"test");
            let entry = fixture(&bytes);
            let error = stage(dir.path(), &entry, vec![bytes]).unwrap_err();
            assert!(
                error.message.contains("tar entry") || error.message.contains("Tar entry"),
                "{}",
                error.message
            );
            let target = installed_root(dir.path(), &entry);
            assert!(!target.exists());
            assert_eq!(fs::read_dir(target.parent().unwrap()).unwrap().count(), 0);
        }
    }

    #[test]
    fn node_is_required_before_download() {
        let error = check_node(catalog(LspLanguage::Python).unwrap(), None).unwrap_err();
        assert_eq!(error.code, InstallErrorCode::NotFound);
        assert!(error.message.contains("Node.js") && error.message.contains("PATH"));
    }

    #[test]
    fn local_npm_tarball_installs_without_running_scripts() {
        let dir = tempfile::tempdir().unwrap();
        let content = b"throw new Error('installer must never run the entry point')";
        let bytes = tarball("package/langserver.index.js", content);
        let entry = fixture(&bytes);
        stage(dir.path(), &entry, vec![bytes]).unwrap();
        let target = installed_root(dir.path(), &entry);
        assert_eq!(
            fs::read(installed_entry(&target, LspLanguage::Python)).unwrap(),
            content
        );
        assert!(verified_install(&target, &entry));
        assert_eq!(fs::read_dir(target.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn reinstall_repairs_an_installation_missing_its_entry_and_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let content = b"// entry";
        let bytes = tarball("package/langserver.index.js", content);
        let entry = fixture(&bytes);
        stage(dir.path(), &entry, vec![bytes.clone()]).unwrap();
        let target = installed_root(dir.path(), &entry);
        fs::remove_file(installed_entry(&target, LspLanguage::Python)).unwrap();
        fs::remove_file(target.join(RECEIPT)).unwrap();
        assert!(!verified_install(&target, &entry));

        stage(dir.path(), &entry, vec![bytes]).unwrap();
        assert!(verified_install(&target, &entry));
        assert_eq!(
            fs::read(installed_entry(&target, LspLanguage::Python)).unwrap(),
            content
        );
        assert_eq!(fs::read_dir(target.parent().unwrap()).unwrap().count(), 1);
    }
}
