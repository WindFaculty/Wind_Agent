//! Running git on the store, away from the user's own repository and settings.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::Path;
use std::process::{Command, Stdio};

use tokio_util::sync::CancellationToken;
use windagent_types::ErrorCode;

use crate::restore::{map_fs_io_error, safe_restore_path};
use crate::{CheckpointError, CheckpointManager, EMPTY_GITCONFIG_NAME, TreeEntry};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

impl CheckpointManager {
    pub(crate) fn list_tree(
        &self,
        store: &Path,
        tree: &str,
    ) -> Result<BTreeMap<String, TreeEntry>, CheckpointError> {
        let out = self
            .git_bare(store, &["ls-tree", "-r", "-z", tree])
            .map_err(|error| CheckpointError::Failed(error.to_string()))?;
        if !out.status.success() {
            return Err(CheckpointError::Failed(format!(
                "git ls-tree failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        let mut entries = BTreeMap::new();
        for record in out.stdout.split(|byte| *byte == 0) {
            if record.is_empty() {
                continue;
            }
            let text = String::from_utf8_lossy(record);
            let Some((meta, path)) = text.split_once('\t') else {
                continue;
            };
            let mut cols = meta.split_whitespace();
            let Some(mode) = cols.next() else {
                continue;
            };
            let Some(_obj_type) = cols.next() else {
                continue;
            };
            let Some(oid) = cols.next() else {
                continue;
            };
            entries.insert(
                path.to_string(),
                TreeEntry {
                    mode: mode.to_string(),
                    oid: oid.to_string(),
                },
            );
        }
        Ok(entries)
    }

    pub(crate) fn cat_file_batch(
        &self,
        store: &Path,
        root: &Path,
        writes: Vec<(String, String)>,
        skipped: &mut Vec<String>,
    ) -> Result<Vec<String>, CheckpointError> {
        let mut restored = Vec::with_capacity(writes.len());
        if writes.is_empty() {
            return Ok(restored);
        }
        let mut cmd = self.base_git_cmd(store);
        cmd.arg("cat-file")
            .arg("--batch")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = cmd
            .spawn()
            .map_err(|error| CheckpointError::Failed(error.to_string()))?;
        let result = (|| {
            let mut input = child.stdin.take().expect("piped cat-file stdin");
            let mut output = BufReader::new(child.stdout.take().expect("piped cat-file stdout"));
            let mut header = String::new();
            // Drain each response before sending another request, even for large blobs.
            for (path, oid) in writes {
                let Some(full_path) = safe_restore_path(root, &path)? else {
                    skipped.push(path);
                    continue;
                };
                let parent = full_path.parent().expect("workspace file has a parent");
                fs::create_dir_all(parent).map_err(|error| map_fs_io_error(&path, error))?;

                writeln!(input, "{oid}").map_err(|error| map_fs_io_error(&path, error))?;
                header.clear();
                output
                    .read_line(&mut header)
                    .map_err(|error| map_fs_io_error(&path, error))?;
                let mut fields = header.split_whitespace();
                let size = match (fields.next(), fields.next(), fields.next()) {
                    (Some(actual), Some("blob"), Some(size)) if actual == oid => {
                        size.parse::<u64>().map_err(|error| {
                            CheckpointError::Failed(format!("bad cat-file size: {error}"))
                        })?
                    }
                    _ => {
                        return Err(CheckpointError::Failed(format!(
                            "missing blob {oid} for {path}"
                        )));
                    }
                };
                // Recheck after directory creation and the Git request, at the point of use.
                let mut blob = (&mut output).take(size);
                let copied = if let Some(full_path) = safe_restore_path(root, &path)? {
                    let mut file = fs::File::create(full_path)
                        .map_err(|error| map_fs_io_error(&path, error))?;
                    let copied = io::copy(&mut blob, &mut file)
                        .map_err(|error| map_fs_io_error(&path, error))?;
                    restored.push(path);
                    copied
                } else {
                    skipped.push(path);
                    io::copy(&mut blob, &mut io::sink())
                        .map_err(|error| CheckpointError::Failed(error.to_string()))?
                };
                let mut delimiter = [0];
                if copied != size
                    || output.read_exact(&mut delimiter).is_err()
                    || delimiter != *b"\n"
                {
                    return Err(CheckpointError::Failed(
                        "truncated cat-file --batch stream".to_string(),
                    ));
                }
            }
            Ok(restored)
        })();
        if result.is_err() {
            let _ = child.kill();
        }
        let status = child.wait();
        let restored = result?;
        let status = status.map_err(|error| CheckpointError::Failed(error.to_string()))?;
        if !status.success() {
            return Err(CheckpointError::Failed(
                "git cat-file --batch failed".to_string(),
            ));
        }

        Ok(restored)
    }

    pub(crate) fn base_git_cmd(&self, store: &Path) -> Command {
        let mut cmd = Command::new(&self.git_binary);
        let empty_cfg = store.join(EMPTY_GITCONFIG_NAME);
        cmd.arg("--no-pager")
            .arg(format!("--git-dir={}", store.display()))
            .arg("-c")
            .arg("core.autocrlf=false")
            .arg("-c")
            .arg("core.eol=lf")
            .arg("-c")
            .arg("core.longpaths=true")
            .arg("-c")
            .arg("core.quotePath=false")
            .arg("-c")
            .arg("gc.auto=0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_PAGER", "cat")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", empty_cfg)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
            .env_remove("GIT_INDEX_FILE");
        apply_no_window(&mut cmd);
        cmd
    }

    pub(crate) fn git_bare(
        &self,
        store: &Path,
        args: &[&str],
    ) -> std::io::Result<std::process::Output> {
        let mut cmd = self.base_git_cmd(store);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd.output()
    }

    pub(crate) fn run_git_worktree(
        &self,
        store: &Path,
        work_tree: &Path,
        index_path: &Path,
        args: &[&str],
        stdin_bytes: Option<&[u8]>,
        cancel: Option<&CancellationToken>,
    ) -> std::io::Result<std::process::Output> {
        let mut cmd = self.base_git_cmd(store);
        cmd.arg(format!("--work-tree={}", work_tree.display()))
            .args(args)
            .current_dir(work_tree)
            .env("GIT_INDEX_FILE", index_path)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(cancel) = cancel {
            use tokio::io::AsyncWriteExt as _;

            let mut cmd = tokio::process::Command::from(cmd);
            cmd.kill_on_drop(true);
            cmd.stdin(if stdin_bytes.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            });
            // This runs on the blocking capture worker, which owns the store lock.
            return tokio::runtime::Handle::current().block_on(async {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => Err(io::ErrorKind::Interrupted.into()),
                    () = self.shutdown.cancelled() => Err(io::ErrorKind::Interrupted.into()),
                    output = async {
                        let mut child = cmd.spawn()?;
                        let stdin = child.stdin.take();
                        let send = async {
                            if let (Some(mut stdin), Some(bytes)) = (stdin, stdin_bytes) {
                                stdin.write_all(bytes).await?;
                            }
                            Ok(())
                        };
                        let (out, ()) = tokio::try_join!(child.wait_with_output(), send)?;
                        Ok(out)
                    } => output,
                }
            });
        }
        if let Some(bytes) = stdin_bytes {
            cmd.stdin(Stdio::piped());
            let mut child = cmd.spawn()?;
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(bytes)?;
            }
            child.wait_with_output()
        } else {
            cmd.stdin(Stdio::null());
            cmd.output()
        }
    }
}

#[cfg(windows)]
pub(crate) fn apply_no_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt as _;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
pub(crate) fn apply_no_window(_cmd: &mut Command) {}

pub(crate) fn map_git_failure(stderr: String) -> CheckpointError {
    let lower = stderr.to_lowercase();
    if (lower.contains("permission denied")
        || lower.contains("sharing violation")
        || lower.contains("being used by another process")
        || lower.contains("unable to open"))
        && let Some(path) = extract_locked_path_from_git_stderr(&stderr)
    {
        return CheckpointError::Code(ErrorCode::FileLocked { path });
    }
    CheckpointError::Failed(stderr)
}

pub(crate) fn extract_locked_path_from_git_stderr(stderr: &str) -> Option<String> {
    for line in stderr.lines() {
        // Git formats e.g. `error: open("locked.txt"): Permission denied`
        if let Some(start) = line.find("open(\"") {
            let rest = &line[start + 6..];
            if let Some(end) = rest.find("\")") {
                return Some(rest[..end].to_string());
            }
        }
        // Or `fatal: unable to open 'locked.txt': Permission denied`
        if let Some(start) = line.find('\'')
            && let Some(end) = line[start + 1..].find('\'')
        {
            return Some(line[start + 1..start + 1 + end].to_string());
        }
    }
    None
}
