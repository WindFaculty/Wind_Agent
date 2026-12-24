//! Xuất thay đổi trong `<root>/work` của guest so với danh sách cơ sở từ host
//! (`changes/export`, ADR-G7-005 quyết định 7).
//!
//! Quy tắc an toàn và nhất quán với phía host:
//! - Bỏ qua các thư mục `target/`, `node_modules/`, `.git/`, `.windagent/`,
//!   `.windagent-cache/`, `.windagent-synced/`.
//! - Không bao giờ đi theo symlink/reparse point hay mở tệp đặc biệt (FIFO,
//!   socket, thiết bị); chỉ báo metadata với `kind = symlink | special`.
//! - Tệp lớn hơn [`GUEST_EXPORT_MAX_FILE_BYTES`] (16 MiB) chỉ báo metadata
//!   (`content_omitted = true`), không đọc hay phát khối nội dung.
//! - Nội dung tệp `added`/`modified` hợp lệ được phát theo khối base64 chuẩn
//!   RFC 4648 qua callback (`changes/chunk`).

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use windagent_agent_api::guest::{
    GUEST_EXPORT_CHUNK_BYTES, GUEST_EXPORT_MAX_FILE_BYTES, GuestChangeChunk, GuestChangeEntry,
    GuestChangeKind, GuestChangesExportParams, GuestChangesExportResult,
};
use windagent_text::encode_base64;
use windagent_types::SafeU64;

/// Các thư mục bỏ qua khi quét cây làm việc trong guest.
pub const EXPORT_SKIP_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    ".windagent",
    ".windagent-cache",
    ".windagent-synced",
];

/// Kích thước khối tối đa cho một thông báo `changes/chunk` (1 MiB byte thô).
const MAX_CHUNK_BYTES: usize = 1024 * 1024;

/// Kết quả xuất gom trọn trong bộ nhớ (thuận tiện cho kiểm thử và gọi thư viện).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedChanges {
    pub result: GuestChangesExportResult,
    pub chunks: Vec<GuestChangeChunk>,
}

fn is_reparse(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

fn file_mode(meta: &Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o7777
    }
    #[cfg(not(unix))]
    {
        if meta.is_file() { 0o644 } else { 0 }
    }
}

fn has_skipped_component(rel: &str) -> bool {
    rel.split('/')
        .any(|part| EXPORT_SKIP_DIRS.contains(&part) || part.eq_ignore_ascii_case(".git"))
}

fn hash_regular_file(path: &Path, expected_max: u64) -> io::Result<Option<(String, u64)>> {
    let mut file = File::open(path)?;
    let opened_meta = file.metadata()?;
    if !opened_meta.is_file() {
        return Ok(None);
    }
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > expected_max {
            return Ok(None);
        }
        hasher.update(&buf[..n]);
    }
    let digest: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(Some((digest, total)))
}

struct PendingRegular {
    entry: GuestChangeEntry,
    abs_path: PathBuf,
}

/// Quét `work_dir`, so với `params.base_files`, phát các khối nội dung base64
/// qua `on_chunk`, và trả danh sách thay đổi đã sắp xếp theo `rel`.
pub fn export_changes_streaming<F>(
    work_dir: &Path,
    params: &GuestChangesExportParams,
    mut on_chunk: F,
) -> io::Result<GuestChangesExportResult>
where
    F: FnMut(GuestChangeChunk) -> io::Result<()>,
{
    let work_meta = fs::symlink_metadata(work_dir)?;
    if work_meta.file_type().is_symlink() || is_reparse(&work_meta) || !work_meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("thư mục work không hợp lệ: {}", work_dir.display()),
        ));
    }

    let chunk_size = params
        .chunk_bytes
        .map(|v| (v.get() as usize).clamp(1, MAX_CHUNK_BYTES))
        .unwrap_or(GUEST_EXPORT_CHUNK_BYTES);

    let mut base_map: BTreeMap<String, String> = BTreeMap::new();
    for item in &params.base_files {
        let rel = item.rel.replace('\\', "/");
        if rel.is_empty() || has_skipped_component(&rel) {
            continue;
        }
        base_map.insert(rel, item.sha256.to_ascii_lowercase());
    }

    let mut seen: HashSet<String> = HashSet::new();
    let mut pending_regular: Vec<PendingRegular> = Vec::new();
    let mut metadata_only: Vec<GuestChangeEntry> = Vec::new();

    let mut stack: Vec<PathBuf> = vec![work_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let mut dir_entries: Vec<fs::DirEntry> = Vec::new();
        for item in fs::read_dir(&dir)? {
            dir_entries.push(item?);
        }
        dir_entries.sort_by_key(fs::DirEntry::file_name);

        for dir_entry in dir_entries {
            let path = dir_entry.path();
            let name = dir_entry.file_name();
            let name_lossy = name.to_string_lossy();
            let Ok(rel_path) = path.strip_prefix(work_dir) else {
                continue;
            };
            let rel = rel_path.to_string_lossy().replace('\\', "/");
            if rel.is_empty() {
                continue;
            }

            let meta = fs::symlink_metadata(&path)?;
            if meta.file_type().is_symlink() || is_reparse(&meta) {
                if EXPORT_SKIP_DIRS.contains(&name_lossy.as_ref()) {
                    continue;
                }
                seen.insert(rel.clone());
                metadata_only.push(GuestChangeEntry {
                    rel,
                    kind: GuestChangeKind::Symlink,
                    sha256: None,
                    size: SafeU64::saturating(meta.len()),
                    mode: file_mode(&meta),
                    content_omitted: true,
                });
                continue;
            }

            if meta.is_dir() {
                if EXPORT_SKIP_DIRS.contains(&name_lossy.as_ref())
                    || name_lossy.eq_ignore_ascii_case(".git")
                {
                    continue;
                }
                stack.push(path);
                continue;
            }

            if !meta.is_file() {
                seen.insert(rel.clone());
                metadata_only.push(GuestChangeEntry {
                    rel,
                    kind: GuestChangeKind::Special,
                    sha256: None,
                    size: SafeU64::saturating(meta.len()),
                    mode: file_mode(&meta),
                    content_omitted: true,
                });
                continue;
            }

            seen.insert(rel.clone());
            let size = meta.len();
            let mode = file_mode(&meta);
            let in_base = base_map.get(&rel);

            if size > GUEST_EXPORT_MAX_FILE_BYTES {
                let kind = if in_base.is_some() {
                    GuestChangeKind::Modified
                } else {
                    GuestChangeKind::Added
                };
                metadata_only.push(GuestChangeEntry {
                    rel,
                    kind,
                    sha256: None,
                    size: SafeU64::saturating(size),
                    mode,
                    content_omitted: true,
                });
                continue;
            }

            let Some((sha256, actual_size)) =
                hash_regular_file(&path, GUEST_EXPORT_MAX_FILE_BYTES)?
            else {
                // Tệp vừa tăng vượt 16 MiB hoặc không còn là tệp thường khi mở.
                let latest_size = fs::symlink_metadata(&path).map(|m| m.len()).unwrap_or(size);
                let kind = if in_base.is_some() {
                    GuestChangeKind::Modified
                } else {
                    GuestChangeKind::Added
                };
                metadata_only.push(GuestChangeEntry {
                    rel,
                    kind,
                    sha256: None,
                    size: SafeU64::saturating(latest_size),
                    mode,
                    content_omitted: true,
                });
                continue;
            };

            match in_base {
                Some(base_sha) if base_sha == &sha256 => {
                    // Nội dung khớp cơ sở: không cần xuất.
                }
                Some(_) => {
                    pending_regular.push(PendingRegular {
                        entry: GuestChangeEntry {
                            rel,
                            kind: GuestChangeKind::Modified,
                            sha256: Some(sha256),
                            size: SafeU64::saturating(actual_size),
                            mode,
                            content_omitted: false,
                        },
                        abs_path: path,
                    });
                }
                None => {
                    pending_regular.push(PendingRegular {
                        entry: GuestChangeEntry {
                            rel,
                            kind: GuestChangeKind::Added,
                            sha256: Some(sha256),
                            size: SafeU64::saturating(actual_size),
                            mode,
                            content_omitted: false,
                        },
                        abs_path: path,
                    });
                }
            }
        }
    }

    // Mọi tệp nằm trong cơ sở nhưng không còn trong `<root>/work` là đã bị xóa.
    for rel in base_map.keys() {
        if !seen.contains(rel) {
            metadata_only.push(GuestChangeEntry {
                rel: rel.clone(),
                kind: GuestChangeKind::Deleted,
                sha256: None,
                size: SafeU64::new(0),
                mode: 0,
                content_omitted: true,
            });
        }
    }

    pending_regular.sort_by(|a, b| a.entry.rel.cmp(&b.entry.rel));

    let mut entries: Vec<GuestChangeEntry> =
        Vec::with_capacity(pending_regular.len() + metadata_only.len());

    let mut buf = vec![0u8; chunk_size];
    for mut item in pending_regular {
        let meta = fs::symlink_metadata(&item.abs_path)?;
        if meta.file_type().is_symlink()
            || is_reparse(&meta)
            || !meta.is_file()
            || meta.len() > GUEST_EXPORT_MAX_FILE_BYTES
        {
            item.entry.content_omitted = true;
            item.entry.sha256 = None;
            item.entry.size = SafeU64::saturating(meta.len());
            entries.push(item.entry);
            continue;
        }

        let mut file = File::open(&item.abs_path)?;
        let mut hasher = Sha256::new();
        let mut total = 0u64;
        let mut chunk_index = 0u64;
        let mut pending_data: Option<Vec<u8>> = None;

        loop {
            let n = read_chunk(&mut file, &mut buf)?;
            if n == 0 {
                match pending_data.take() {
                    Some(last) => {
                        on_chunk(GuestChangeChunk {
                            export_id: params.export_id.clone(),
                            rel: item.entry.rel.clone(),
                            chunk_index: SafeU64::saturating(chunk_index),
                            data_base64: encode_base64(&last),
                            eof: true,
                        })?;
                    }
                    None => {
                        // Tệp 0 byte: phát đúng 1 chunk rỗng với `eof: true`.
                        on_chunk(GuestChangeChunk {
                            export_id: params.export_id.clone(),
                            rel: item.entry.rel.clone(),
                            chunk_index: SafeU64::new(0),
                            data_base64: String::new(),
                            eof: true,
                        })?;
                    }
                }
                break;
            }
            total = total.saturating_add(n as u64);
            if total > GUEST_EXPORT_MAX_FILE_BYTES {
                item.entry.content_omitted = true;
                item.entry.sha256 = None;
                item.entry.size = SafeU64::saturating(total);
                break;
            }
            hasher.update(&buf[..n]);
            if let Some(prev) = pending_data.replace(buf[..n].to_vec()) {
                on_chunk(GuestChangeChunk {
                    export_id: params.export_id.clone(),
                    rel: item.entry.rel.clone(),
                    chunk_index: SafeU64::saturating(chunk_index),
                    data_base64: encode_base64(&prev),
                    eof: false,
                })?;
                chunk_index = chunk_index.saturating_add(1);
            }
        }

        if !item.entry.content_omitted {
            let digest: String = hasher
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            item.entry.sha256 = Some(digest);
            item.entry.size = SafeU64::saturating(total);
        }
        entries.push(item.entry);
    }

    entries.extend(metadata_only);
    entries.sort_by(|a, b| a.rel.cmp(&b.rel));

    Ok(GuestChangesExportResult {
        export_id: params.export_id.clone(),
        entries,
    })
}

/// Đọc đủ một khối tối đa `buf.len()` byte (hoặc ít hơn khi chạm EOF).
fn read_chunk(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(filled)
}

/// Phiên bản thuận tiện thu gom cả `result` và `chunks` trong bộ nhớ.
pub fn export_changes(
    work_dir: &Path,
    params: &GuestChangesExportParams,
) -> io::Result<ExportedChanges> {
    let mut chunks = Vec::new();
    let result = export_changes_streaming(work_dir, params, |chunk| {
        chunks.push(chunk);
        Ok(())
    })?;
    Ok(ExportedChanges { result, chunks })
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_agent_api::guest::GuestBaseFile;
    use windagent_text::decode_base64;

    fn sha256_of(bytes: &[u8]) -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    #[test]
    fn export_changes_detects_added_modified_deleted_and_skips_ignored_dirs() {
        let temp = tempfile::tempdir().expect("tempdir");
        let work = temp.path();

        fs::create_dir_all(work.join("src")).expect("src dir");
        fs::create_dir_all(work.join("target/debug")).expect("target dir");
        fs::create_dir_all(work.join("node_modules/pkg")).expect("node_modules dir");
        fs::create_dir_all(work.join(".git/objects")).expect(".git dir");
        fs::create_dir_all(work.join(".windagent-cache")).expect("cache dir");

        fs::write(work.join("src/keep.rs"), "unchanged\n").expect("keep");
        fs::write(work.join("src/edit.rs"), "new content\n").expect("edit");
        fs::write(work.join("src/added.rs"), "brand new file").expect("added");
        fs::write(work.join("empty.txt"), "").expect("empty");
        fs::write(work.join("target/debug/app"), "artifact").expect("target file");
        fs::write(work.join("node_modules/pkg/index.js"), "pkg").expect("nm file");
        fs::write(work.join(".git/config"), "[core]\n").expect("git config");
        fs::write(work.join(".windagent-cache/tmp"), "cache").expect("cache file");

        let params = GuestChangesExportParams {
            base_files: vec![
                GuestBaseFile {
                    rel: "src/keep.rs".to_string(),
                    sha256: sha256_of(b"unchanged\n"),
                },
                GuestBaseFile {
                    rel: "src/edit.rs".to_string(),
                    sha256: sha256_of(b"old content\n"),
                },
                GuestBaseFile {
                    rel: "src/deleted.rs".to_string(),
                    sha256: sha256_of(b"gone\n"),
                },
            ],
            chunk_bytes: Some(SafeU64::new(5)),
            export_id: Some("exp-unit".to_string()),
        };

        let exported = export_changes(work, &params).expect("export");
        assert_eq!(exported.result.export_id.as_deref(), Some("exp-unit"));

        let by_rel: BTreeMap<&str, &GuestChangeEntry> = exported
            .result
            .entries
            .iter()
            .map(|e| (e.rel.as_str(), e))
            .collect();

        // Không có tệp không đổi và không có thư mục bỏ qua.
        assert!(!by_rel.contains_key("src/keep.rs"));
        assert!(!by_rel.contains_key("target/debug/app"));
        assert!(!by_rel.contains_key("node_modules/pkg/index.js"));
        assert!(!by_rel.contains_key(".git/config"));
        assert!(!by_rel.contains_key(".windagent-cache/tmp"));

        assert_eq!(by_rel["src/added.rs"].kind, GuestChangeKind::Added);
        assert_eq!(by_rel["src/edit.rs"].kind, GuestChangeKind::Modified);
        assert_eq!(by_rel["src/deleted.rs"].kind, GuestChangeKind::Deleted);
        assert_eq!(by_rel["empty.txt"].kind, GuestChangeKind::Added);
        assert!(by_rel["src/deleted.rs"].content_omitted);
        assert!(!by_rel["src/added.rs"].content_omitted);

        // Kiểm tra ghép khối cho `src/added.rs` (14 byte chia thành khối 5, 5, 4).
        let added_chunks: Vec<&GuestChangeChunk> = exported
            .chunks
            .iter()
            .filter(|c| c.rel == "src/added.rs")
            .collect();
        assert_eq!(added_chunks.len(), 3);
        assert!(!added_chunks[0].eof);
        assert!(!added_chunks[1].eof);
        assert!(added_chunks[2].eof);
        let mut reassembled = Vec::new();
        for chunk in added_chunks {
            reassembled.extend(decode_base64(&chunk.data_base64).expect("b64"));
        }
        assert_eq!(reassembled, b"brand new file");

        // Tệp rỗng phát đúng 1 chunk rỗng với eof = true.
        let empty_chunks: Vec<&GuestChangeChunk> = exported
            .chunks
            .iter()
            .filter(|c| c.rel == "empty.txt")
            .collect();
        assert_eq!(empty_chunks.len(), 1);
        assert!(empty_chunks[0].eof);
        assert!(empty_chunks[0].data_base64.is_empty());
    }

    #[test]
    fn export_changes_omits_content_for_files_over_16_mib() {
        let temp = tempfile::tempdir().expect("tempdir");
        let work = temp.path();

        let big_path = work.join("big.bin");
        let big_file = File::create(&big_path).expect("create big");
        big_file
            .set_len(GUEST_EXPORT_MAX_FILE_BYTES + 1024)
            .expect("set_len");

        let exported =
            export_changes(work, &GuestChangesExportParams::default()).expect("export big");
        assert_eq!(exported.result.entries.len(), 1);
        let entry = &exported.result.entries[0];
        assert_eq!(entry.rel, "big.bin");
        assert_eq!(entry.kind, GuestChangeKind::Added);
        assert!(entry.content_omitted);
        assert!(entry.sha256.is_none());
        assert_eq!(entry.size.get(), GUEST_EXPORT_MAX_FILE_BYTES + 1024);
        assert!(exported.chunks.is_empty());
    }

    #[test]
    fn export_changes_reports_symlink_without_following() {
        let temp = tempfile::tempdir().expect("tempdir");
        let work = temp.path().join("work");
        let outside = temp.path().join("outside.txt");
        fs::create_dir_all(&work).expect("work dir");
        fs::write(&outside, "secret outside").expect("outside");

        let link_path = work.join("escape-link");
        let created = {
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(&outside, &link_path).is_ok()
            }
            #[cfg(windows)]
            {
                std::os::windows::fs::symlink_file(&outside, &link_path).is_ok()
            }
        };
        if !created {
            // Trên Windows không bật Developer Mode/quyền symlink thì bỏ qua kiểm tra này.
            return;
        }

        let exported =
            export_changes(&work, &GuestChangesExportParams::default()).expect("export symlink");
        assert_eq!(exported.result.entries.len(), 1);
        let entry = &exported.result.entries[0];
        assert_eq!(entry.rel, "escape-link");
        assert_eq!(entry.kind, GuestChangeKind::Symlink);
        assert!(entry.content_omitted);
        assert!(entry.sha256.is_none());
        assert!(exported.chunks.is_empty());
    }
}
