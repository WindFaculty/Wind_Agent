//! File reads, encoding detection and version tokens (DES-G3-040).
//!
//! Reads return the decoded text with its original line endings, a
//! [`VersionToken`] for optimistic concurrency, and a metadata-only result for
//! binary files. Legacy (non-UTF-8) files are decoded lossily and marked
//! read-only. A small LRU cache keyed by `(path, size, mtime)` avoids
//! re-hashing unchanged files.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use encoding_rs::{UTF_16BE, UTF_16LE, WINDOWS_1252};
use similar::{DiffOp, TextDiff};
use windagent_types::SafeU64;
use windagent_workspace_api::VersionToken;

use crate::error::WorkspaceError;
use crate::paths::ResolvedPath;
use crate::util::sha256_hex;

const BINARY_SCAN_BYTES: usize = 8 * 1024;
/// Cached decoded files per workspace.
pub const READ_CACHE_CAPACITY: usize = 256;

const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";
const UTF16LE_BOM: &[u8] = b"\xFF\xFE";
const UTF16BE_BOM: &[u8] = b"\xFE\xFF";

/// Encoding of a text file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextEncoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    /// Non-UTF-8 bytes decoded lossily as Windows-1252; read-only.
    Legacy,
}

/// Line ending style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Eol {
    Lf,
    Crlf,
    Mixed,
}

/// Result of a read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadResult {
    Text(TextRead),
    /// Binary content: metadata only.
    Binary(BinaryRead),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextRead {
    pub text: String,
    pub encoding: TextEncoding,
    pub eol: Eol,
    pub bom: bool,
    pub version: VersionToken,
    pub read_only: bool,
    pub total_lines: u64,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinaryRead {
    pub size: SafeU64,
    pub version: VersionToken,
}

/// What reading needs from an open workspace: its decoded-read cache.
pub trait ReadCacheHost {
    fn read_cache(&self) -> std::sync::MutexGuard<'_, ReadCache>;
}

impl<T: ReadCacheHost + ?Sized> ReadCacheHost for std::sync::Arc<T> {
    fn read_cache(&self) -> std::sync::MutexGuard<'_, ReadCache> {
        (**self).read_cache()
    }
}

/// Reads a whole text file.
pub fn read_text<W: ReadCacheHost + ?Sized>(
    workspace: &W,
    path: &ResolvedPath,
) -> Result<ReadResult, WorkspaceError> {
    read_text_range(workspace, path, None, None)
}

/// Reads lines `start_line..start_line + max_lines` (1-based, inclusive start).
pub fn read_text_range<W: ReadCacheHost + ?Sized>(
    workspace: &W,
    path: &ResolvedPath,
    start_line: Option<u64>,
    max_lines: Option<u64>,
) -> Result<ReadResult, WorkspaceError> {
    let metadata = fs::metadata(&path.absolute).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => WorkspaceError::NotFound(path.display.clone()),
        _ => WorkspaceError::io("stat", path.absolute.clone(), error),
    })?;
    if !metadata.is_file() {
        return Err(WorkspaceError::InvalidParams(format!(
            "not a file: {}",
            path.display
        )));
    }
    let size = metadata.len();
    let mtime_ms = mtime_ms(&metadata);
    let key = CacheKey {
        path: path.absolute.to_string_lossy().to_lowercase(),
        size,
        mtime_ns: mtime_ns(&metadata),
    };

    // A racy mtime cannot prove the file is unchanged: bypass the cache.
    let racy = is_racy(&metadata);
    let cached = if racy {
        None
    } else {
        workspace.read_cache().get(&key)
    };
    let cached = match cached {
        Some(cached) => cached,
        None => {
            let bytes = fs::read(&path.absolute)
                .map_err(|error| WorkspaceError::io("read", path.absolute.clone(), error))?;
            let sha256 = sha256_hex(&bytes);
            let version = version_token(&sha256, size, mtime_ms);
            match decode(&bytes) {
                Decoded::Binary => {
                    return Ok(ReadResult::Binary(BinaryRead {
                        size: SafeU64::saturating(size),
                        version,
                    }));
                }
                Decoded::Text {
                    text,
                    encoding,
                    bom,
                } => {
                    let eol = detect_eol(&text);
                    let cached = std::sync::Arc::new(CachedText {
                        text,
                        encoding,
                        eol,
                        bom,
                        version,
                    });
                    if !racy {
                        workspace
                            .read_cache()
                            .put(key, std::sync::Arc::clone(&cached));
                    }
                    cached
                }
            }
        }
    };

    let lines = parse_lines(&cached.text);
    let total_lines = lines.len() as u64;
    let start = start_line.unwrap_or(1).max(1);
    let start_index = usize::try_from(start - 1).unwrap_or(usize::MAX);
    let start_index = start_index.min(lines.len());
    let max = max_lines.unwrap_or(u64::MAX);
    let end_index = if max == u64::MAX {
        lines.len()
    } else {
        start_index
            .saturating_add(usize::try_from(max).unwrap_or(usize::MAX))
            .min(lines.len())
    };
    let truncated = end_index < lines.len();
    let text = reconstruct(&lines[start_index..end_index]);

    Ok(ReadResult::Text(TextRead {
        text,
        encoding: cached.encoding,
        eol: cached.eol,
        bom: cached.bom,
        version: cached.version.clone(),
        read_only: cached.encoding == TextEncoding::Legacy,
        total_lines,
        truncated,
    }))
}

fn mtime_ms(metadata: &fs::Metadata) -> u64 {
    metadata
        .modified()
        .unwrap_or(SystemTime::UNIX_EPOCH)
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0)
}

/// Window inside which a file's mtime is too close to "now" to prove it has
/// not changed since: NTFS stamps LastWriteTime from the coarse system clock
/// (1-16 ms), so two same-size writes can share one mtime. Like git's
/// "racily clean" rule, hashes taken inside this window are never reused.
const RACY_WINDOW: std::time::Duration = std::time::Duration::from_secs(2);

fn is_racy(metadata: &fs::Metadata) -> bool {
    metadata
        .modified()
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .is_none_or(|age| age < RACY_WINDOW)
}

/// Full-resolution modification time (NTFS: 100 ns). Cache keys use it so a
/// same-size rewrite inside one millisecond is never mistaken for "unchanged".
fn mtime_ns(metadata: &fs::Metadata) -> u128 {
    metadata
        .modified()
        .unwrap_or(SystemTime::UNIX_EPOCH)
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0)
}

fn version_token(sha256: &str, size: u64, mtime_ms: u64) -> VersionToken {
    VersionToken {
        sha256: sha256.to_string(),
        size: SafeU64::saturating(size),
        mtime_ms: SafeU64::saturating(mtime_ms),
    }
}

/// Reads a file's bytes and computes its version token.
pub(crate) fn read_file_with_version(
    path: &Path,
) -> Result<(Vec<u8>, VersionToken), WorkspaceError> {
    let metadata = fs::metadata(path).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => WorkspaceError::NotFound(path.to_string_lossy().into_owned()),
        _ => WorkspaceError::io("stat", path.to_path_buf(), error),
    })?;
    if !metadata.is_file() {
        return Err(WorkspaceError::InvalidParams(format!(
            "not a file: {}",
            path.display()
        )));
    }
    let bytes =
        fs::read(path).map_err(|error| WorkspaceError::io("read", path.to_path_buf(), error))?;
    let version = version_token(&sha256_hex(&bytes), bytes.len() as u64, mtime_ms(&metadata));
    Ok((bytes, version))
}

#[derive(Hash, PartialEq, Eq, Clone)]
struct CacheKey {
    path: String,
    size: u64,
    mtime_ns: u128,
}

struct CachedText {
    text: String,
    encoding: TextEncoding,
    eol: Eol,
    bom: bool,
    version: VersionToken,
}

/// LRU cache of decoded reads.
pub struct ReadCache {
    capacity: usize,
    map: HashMap<CacheKey, std::sync::Arc<CachedText>>,
    order: VecDeque<CacheKey>,
}

impl ReadCache {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            capacity,
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn get(&mut self, key: &CacheKey) -> Option<std::sync::Arc<CachedText>> {
        let value = self.map.get(key).cloned()?;
        self.order.retain(|candidate| candidate != key);
        self.order.push_back(key.clone());
        Some(value)
    }

    fn put(&mut self, key: CacheKey, value: std::sync::Arc<CachedText>) {
        if self.map.insert(key.clone(), value).is_none() {
            self.order.push_back(key);
        }
        while self.map.len() > self.capacity {
            if let Some(evicted) = self.order.pop_front() {
                self.map.remove(&evicted);
            } else {
                break;
            }
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.map.len()
    }
}

enum Decoded {
    Text {
        text: String,
        encoding: TextEncoding,
        bom: bool,
    },
    Binary,
}

fn decode(bytes: &[u8]) -> Decoded {
    if let Some(rest) = bytes.strip_prefix(UTF8_BOM) {
        return Decoded::Text {
            text: String::from_utf8_lossy(rest).into_owned(),
            encoding: TextEncoding::Utf8Bom,
            bom: true,
        };
    }
    if let Some(rest) = bytes.strip_prefix(UTF16LE_BOM) {
        let (text, had_errors) = UTF_16LE.decode_without_bom_handling(rest);
        if had_errors {
            return Decoded::Binary;
        }
        return Decoded::Text {
            text: text.into_owned(),
            encoding: TextEncoding::Utf16Le,
            bom: true,
        };
    }
    if let Some(rest) = bytes.strip_prefix(UTF16BE_BOM) {
        let (text, had_errors) = UTF_16BE.decode_without_bom_handling(rest);
        if had_errors {
            return Decoded::Binary;
        }
        return Decoded::Text {
            text: text.into_owned(),
            encoding: TextEncoding::Utf16Be,
            bom: true,
        };
    }
    let scan = &bytes[..bytes.len().min(BINARY_SCAN_BYTES)];
    if scan.contains(&0) {
        return Decoded::Binary;
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => Decoded::Text {
            text: text.to_string(),
            encoding: TextEncoding::Utf8,
            bom: false,
        },
        Err(_) => {
            let (text, _) = WINDOWS_1252.decode_without_bom_handling(bytes);
            Decoded::Text {
                text: text.into_owned(),
                encoding: TextEncoding::Legacy,
                bom: false,
            }
        }
    }
}

fn detect_eol(text: &str) -> Eol {
    let mut crlf = 0usize;
    let mut lf = 0usize;
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\n' {
            if index > 0 && bytes[index - 1] == b'\r' {
                crlf += 1;
            } else {
                lf += 1;
            }
        }
        index += 1;
    }
    match (crlf, lf) {
        (0, 0) => Eol::Lf,
        (_, 0) => Eol::Crlf,
        (0, _) => Eol::Lf,
        _ => Eol::Mixed,
    }
}

/// Line terminator of one decoded line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LineTerminator {
    Lf,
    Crlf,
    Cr,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DocumentLine {
    pub content: String,
    pub terminator: LineTerminator,
}

fn parse_lines(text: &str) -> Vec<DocumentLine> {
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                    lines.push(DocumentLine {
                        content: std::mem::take(&mut current),
                        terminator: LineTerminator::Crlf,
                    });
                } else {
                    lines.push(DocumentLine {
                        content: std::mem::take(&mut current),
                        terminator: LineTerminator::Cr,
                    });
                }
            }
            '\n' => lines.push(DocumentLine {
                content: std::mem::take(&mut current),
                terminator: LineTerminator::Lf,
            }),
            other => current.push(other),
        }
    }
    if !current.is_empty() {
        lines.push(DocumentLine {
            content: current,
            terminator: LineTerminator::None,
        });
    }
    lines
}

fn reconstruct(lines: &[DocumentLine]) -> String {
    let mut out = String::new();
    for line in lines {
        out.push_str(&line.content);
        match line.terminator {
            LineTerminator::Lf => out.push('\n'),
            LineTerminator::Crlf => out.push_str("\r\n"),
            LineTerminator::Cr => out.push('\r'),
            LineTerminator::None => {}
        }
    }
    out
}

/// A text file decoded for editing: LF-normalised lines plus the original
/// encoding, BOM and per-line terminators.
#[derive(Debug, Clone)]
pub(crate) struct Document {
    pub lines: Vec<DocumentLine>,
    pub encoding: TextEncoding,
    pub bom: bool,
    pub eol: Eol,
}

impl Document {
    pub(crate) fn load(path: &Path, bytes: &[u8]) -> Result<Self, WorkspaceError> {
        let Decoded::Text {
            text,
            encoding,
            bom,
        } = decode(bytes)
        else {
            return Err(WorkspaceError::InvalidParams(format!(
                "binary file cannot be edited: {}",
                path.display()
            )));
        };
        if encoding == TextEncoding::Legacy {
            return Err(WorkspaceError::InvalidParams(format!(
                "legacy-encoded file cannot be edited: {}",
                path.display()
            )));
        }
        Ok(Self {
            lines: parse_lines(&text),
            encoding,
            bom,
            eol: detect_eol(&text),
        })
    }

    pub(crate) fn lf_text(&self) -> String {
        lines_to_lf(&self.lines)
    }

    /// Encodes `new_lf` as a full rewrite using the dominant EOL style.
    pub(crate) fn encode_full(&self, new_lf: &str) -> Result<Vec<u8>, WorkspaceError> {
        let contents = lines_from_lf(new_lf);
        let dominant = self.dominant();
        let trailing = new_lf.ends_with('\n');
        let count = contents.len();
        let mut lines = Vec::with_capacity(count);
        for (index, content) in contents.into_iter().enumerate() {
            let last = index + 1 == count;
            let terminator = if last && !trailing {
                LineTerminator::None
            } else {
                dominant
            };
            lines.push(DocumentLine {
                content,
                terminator,
            });
        }
        self.encode_lines(&lines)
    }

    /// Encodes `new_lf`, keeping the original terminator of lines that are
    /// unchanged between `old_lf` and `new_lf`; new lines use the dominant EOL.
    pub(crate) fn encode_edited(
        &self,
        old_lf: &str,
        new_lf: &str,
    ) -> Result<Vec<u8>, WorkspaceError> {
        let old_contents = lines_from_lf(old_lf);
        let expected: Vec<&str> = self
            .lines
            .iter()
            .map(|line| line.content.as_str())
            .collect();
        let matches_document = old_contents.len() == expected.len()
            && old_contents
                .iter()
                .zip(&expected)
                .all(|(left, right)| left == right);
        if !matches_document {
            return self.encode_full(new_lf);
        }
        let new_contents = lines_from_lf(new_lf);
        let old_refs: Vec<&str> = old_contents.iter().map(String::as_str).collect();
        let new_refs: Vec<&str> = new_contents.iter().map(String::as_str).collect();
        let diff = TextDiff::from_slices(&old_refs, &new_refs);
        let mut mapped: Vec<Option<usize>> = vec![None; new_contents.len()];
        for op in diff.ops() {
            if let DiffOp::Equal {
                old_index,
                new_index,
                len,
            } = op
            {
                for offset in 0..*len {
                    if let (Some(slot), Some(old)) = (
                        mapped.get_mut(new_index + offset),
                        old_index.checked_add(offset),
                    ) {
                        *slot = Some(old);
                    }
                }
            }
        }
        let dominant = self.dominant();
        let trailing = new_lf.ends_with('\n');
        let count = new_contents.len();
        let mut lines = Vec::with_capacity(count);
        for (index, content) in new_contents.into_iter().enumerate() {
            let last = index + 1 == count;
            let terminator = if last && !trailing {
                LineTerminator::None
            } else {
                match mapped.get(index).copied().flatten() {
                    Some(old_index) => {
                        match self.lines.get(old_index).map(|line| line.terminator) {
                            Some(LineTerminator::None) | None => dominant,
                            Some(terminator) => terminator,
                        }
                    }
                    None => dominant,
                }
            };
            lines.push(DocumentLine {
                content,
                terminator,
            });
        }
        self.encode_lines(&lines)
    }

    fn dominant(&self) -> LineTerminator {
        match self.eol {
            Eol::Crlf => LineTerminator::Crlf,
            Eol::Lf | Eol::Mixed => {
                let crlf = self
                    .lines
                    .iter()
                    .filter(|line| line.terminator == LineTerminator::Crlf)
                    .count();
                let lf = self
                    .lines
                    .iter()
                    .filter(|line| line.terminator == LineTerminator::Lf)
                    .count();
                if crlf > lf {
                    LineTerminator::Crlf
                } else {
                    let cr = self
                        .lines
                        .iter()
                        .filter(|line| line.terminator == LineTerminator::Cr)
                        .count();
                    if cr > lf && cr > crlf {
                        LineTerminator::Cr
                    } else {
                        LineTerminator::Lf
                    }
                }
            }
        }
    }

    fn encode_lines(&self, lines: &[DocumentLine]) -> Result<Vec<u8>, WorkspaceError> {
        let text = reconstruct(lines);
        encode_text(&text, self.encoding, self.bom)
    }
}

fn lines_to_lf(lines: &[DocumentLine]) -> String {
    let mut out = String::new();
    for (index, line) in lines.iter().enumerate() {
        out.push_str(&line.content);
        if index + 1 < lines.len() {
            out.push('\n');
        }
    }
    if lines.last().is_some() {
        out.push('\n');
    }
    // The loop above adds a final newline for every non-empty line set; strip
    // it when the last line has no terminator.
    if lines
        .last()
        .map(|line| line.terminator == LineTerminator::None)
        .unwrap_or(false)
    {
        out.pop();
    }
    out
}

fn lines_from_lf(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let body = text.strip_suffix('\n').unwrap_or(text);
    body.split('\n').map(str::to_string).collect()
}

fn encode_text(text: &str, encoding: TextEncoding, bom: bool) -> Result<Vec<u8>, WorkspaceError> {
    let mut bytes = match encoding {
        TextEncoding::Utf8 | TextEncoding::Utf8Bom => text.as_bytes().to_vec(),
        TextEncoding::Utf16Le => text
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<u8>>(),
        TextEncoding::Utf16Be => text
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect::<Vec<u8>>(),
        TextEncoding::Legacy => {
            return Err(WorkspaceError::InvalidParams(
                "legacy-encoded files are read-only".to_string(),
            ));
        }
    };
    if bom && matches!(encoding, TextEncoding::Utf16Le) {
        let mut prefixed = UTF16LE_BOM.to_vec();
        prefixed.append(&mut bytes);
        return Ok(prefixed);
    }
    if bom && matches!(encoding, TextEncoding::Utf16Be) {
        let mut prefixed = UTF16BE_BOM.to_vec();
        prefixed.append(&mut bytes);
        return Ok(prefixed);
    }
    if bom && matches!(encoding, TextEncoding::Utf8Bom) {
        let mut prefixed = UTF8_BOM.to_vec();
        prefixed.append(&mut bytes);
        return Ok(prefixed);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(text: &str) -> Document {
        Document {
            lines: parse_lines(text),
            encoding: TextEncoding::Utf8,
            bom: false,
            eol: detect_eol(text),
        }
    }

    #[test]
    fn lines_round_trip_through_all_terminators() {
        for text in ["", "a", "a\n", "a\r\n", "a\nb", "a\r\nb\n", "a\n\n", "\n"] {
            let lines = parse_lines(text);
            assert_eq!(reconstruct(&lines), text, "{text:?}");
            assert_eq!(lines_to_lf(&lines), text.replace("\r\n", "\n"), "{text:?}");
            assert_eq!(
                lines_from_lf(&lines_to_lf(&lines)),
                lines
                    .iter()
                    .map(|line| line.content.clone())
                    .collect::<Vec<_>>(),
                "{text:?}"
            );
        }
    }

    #[test]
    fn eol_detection_distinguishes_lf_crlf_and_mixed() {
        assert_eq!(detect_eol("a\nb\n"), Eol::Lf);
        assert_eq!(detect_eol("a\r\nb\r\n"), Eol::Crlf);
        assert_eq!(detect_eol("a\r\nb\n"), Eol::Mixed);
        assert_eq!(detect_eol("plain"), Eol::Lf);
    }

    #[test]
    fn mixed_eol_edits_keep_untouched_line_endings() {
        let document = document("a\r\nb\nc\r\nd");
        let old = document.lf_text();
        let new = old.replace("b\n", "B\n");
        let bytes = document.encode_edited(&old, &new).unwrap();
        assert_eq!(String::from_utf8(bytes).unwrap(), "a\r\nB\r\nc\r\nd");
    }

    #[test]
    fn uniform_crlf_edit_keeps_crlf_everywhere() {
        let document = document("a\r\nb\r\n");
        let old = document.lf_text();
        let new = old.replace("b", "B");
        let bytes = document.encode_edited(&old, &new).unwrap();
        assert_eq!(String::from_utf8(bytes).unwrap(), "a\r\nB\r\n");
    }

    #[test]
    fn bom_and_utf16_round_trip() {
        let document = Document {
            lines: parse_lines("xin chào\r\n"),
            encoding: TextEncoding::Utf16Le,
            bom: true,
            eol: Eol::Crlf,
        };
        let bytes = document.encode_edited("xin chào\n", "xin chào\n").unwrap();
        assert_eq!(&bytes[..2], UTF16LE_BOM);
        let (text, _) = UTF_16LE.decode_without_bom_handling(&bytes[2..]);
        assert_eq!(text, "xin chào\r\n");
    }

    #[test]
    fn read_cache_evicts_the_least_recently_used_entry() {
        let mut cache = ReadCache::new(2);
        let make = |name: &str| {
            std::sync::Arc::new(CachedText {
                text: name.to_string(),
                encoding: TextEncoding::Utf8,
                eol: Eol::Lf,
                bom: false,
                version: version_token("0", 0, 0),
            })
        };
        let key = |name: &str| CacheKey {
            path: name.to_string(),
            size: 0,
            mtime_ns: 0,
        };
        cache.put(key("a"), make("a"));
        cache.put(key("b"), make("b"));
        assert!(cache.get(&key("a")).is_some());
        cache.put(key("c"), make("c"));
        assert_eq!(cache.len(), 2);
        assert!(cache.get(&key("a")).is_some());
        assert!(cache.get(&key("b")).is_none());
    }
}
