//! `OutputCatalog`: the final-output store over one workspace.
//!
//! Responsibilities, and the order they run in:
//!
//! 1. **The catalog is metadata-only.** `register` writes one row; the bytes
//!    stay wherever the render pipeline put them (`output_location`). No
//!    transaction copies a file; a copy only happens when the user exports.
//! 2. **Paths are untrusted until canonicalized.** Every file action
//!    (`open_folder`, export `copy` / `reveal`) resolves the stored path and
//!    refuses anything that canonicalizes outside the workspace root, so a
//!    corrupt row can never become a way to open or copy arbitrary files.
//! 3. **Export copy is streamed and atomic.** The bytes are read in 1 MiB
//!    blocks into a sibling temp file, fsynced, then renamed to
//!    `<name>-export.<ext>` (or `-export-N` when that name is taken), so a
//!    crash never leaves a half-written file that looks finished.
//! 4. **`transcode` is typed Unsupported.** ffmpeg delivery is not part of
//!    this branch; a well-formed request gets an honest capability error
//!    instead of a fake job.
//!
//! No producer writes rows yet (the render/edit pipeline is Wave B); the
//! public [`OutputCatalog::register`] is the path that producer will use, and
//! it is exercised by the repository tests today.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use wind_kernel::Clock;
use wind_platform::database::Storage;

use super::error::ProjectError;
use super::repository::{OutputRepository, OutputRow};
use super::views::{ExportReport, OpenReport, OutputDetailView, OutputSummaryView};

/// The closed status vocabulary (stored uppercase, serialized lowercase).
pub const OUTPUT_STATUSES: [&str; 3] = ["READY", "EXPORTING", "FAILED"];
/// The containers the renderer contract can name.
pub const OUTPUT_CONTAINERS: [&str; 3] = ["mp4", "mov", "mkv"];
/// The export targets the UI offers.
pub const EXPORT_TARGETS: [&str; 3] = ["copy", "reveal", "transcode"];

/// Filters accepted by [`OutputCatalog::list`]. The V1 wire surface has no
/// query for `projects_outputs_list` (frozen contract), so today the UI filters
/// client-side; this type is the service capability Wave B and tests use.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OutputListQuery {
    /// `READY` / `EXPORTING` / `FAILED`, case-insensitive; `None` = all.
    pub status: Option<String>,
    /// `date` (default, newest first) or `size` (largest first).
    pub sort: Option<String>,
}

/// Opens one folder for the user. Production spawns Explorer; tests inject a
/// recorder so CI never opens a window.
pub trait FolderOpener: Send + Sync {
    fn open(&self, folder: &Path) -> Result<(), ProjectError>;
}

/// The production opener: `explorer.exe <dir>`. Not awaited — Explorer returns
/// immediately and detaches.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemFolderOpener;

impl FolderOpener for SystemFolderOpener {
    fn open(&self, folder: &Path) -> Result<(), ProjectError> {
        std::process::Command::new("explorer.exe")
            .arg(folder)
            .spawn()
            .map(|_| ())
            .map_err(|error| ProjectError::io(folder.display(), error))
    }
}

pub struct OutputCatalog {
    storage: Arc<Storage>,
    workspace_root: PathBuf,
    clock: Arc<dyn Clock>,
    opener: Arc<dyn FolderOpener>,
    counter: AtomicU64,
}

impl OutputCatalog {
    pub fn new(
        storage: Arc<Storage>,
        workspace_root: PathBuf,
        clock: Arc<dyn Clock>,
        opener: Arc<dyn FolderOpener>,
    ) -> Self {
        Self {
            storage,
            workspace_root,
            clock,
            opener,
            counter: AtomicU64::new(0),
        }
    }

    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    /// Register one finished output.
    ///
    /// This is the producer entry point the render/edit pipeline (Wave B)
    /// calls after a render settles; it is not exposed over the V1 control
    /// surface. `created_at` is the caller's row value, `rendered_at` the
    /// render's completion time — the caller knows both better than the
    /// catalog does.
    pub fn register(&self, row: OutputRow) -> Result<OutputDetailView, ProjectError> {
        self.validate(&row)?;
        let output_id = row.output_id.clone();
        self.storage
            .commit(move |tx| OutputRepository.insert(tx, &row))?;
        self.detail(&output_id)
    }

    /// The catalog, filtered and sorted. Unknown sort values fall back to the
    /// default (newest first) instead of failing a list read; the UI only ever
    /// sends the two it offers.
    pub fn list(&self, query: &OutputListQuery) -> Result<Vec<OutputSummaryView>, ProjectError> {
        let rows = self.storage.read(|conn| OutputRepository.list_all(conn))?;
        let status = query
            .status
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_ascii_uppercase);
        let mut items: Vec<OutputSummaryView> = Vec::new();
        for row in &rows {
            if let Some(wanted) = status.as_deref() {
                if row.status != wanted {
                    continue;
                }
            }
            items.push(OutputSummaryView::from_row(row)?);
        }
        match query.sort.as_deref().unwrap_or("date") {
            "size" => items.sort_by(|a, b| {
                b.size_bytes
                    .cmp(&a.size_bytes)
                    .then_with(|| a.id.cmp(&b.id))
            }),
            _ => items.sort_by(|a, b| {
                b.rendered_at
                    .cmp(&a.rendered_at)
                    .then_with(|| a.id.cmp(&b.id))
            }),
        }
        Ok(items)
    }

    pub fn detail(&self, output_id: &str) -> Result<OutputDetailView, ProjectError> {
        OutputDetailView::from_row(&self.row(output_id)?)
    }

    /// Open the folder that contains the delivered file. The stored path is
    /// canonicalized and must stay inside the workspace root. The file itself
    /// may still be exporting; only its folder has to exist.
    pub fn open_folder(&self, output_id: &str) -> Result<OpenReport, ProjectError> {
        let row = self.row(output_id)?;
        let declared = Path::new(&row.output_location);
        let declared_folder = declared
            .parent()
            .filter(|path| !path.as_os_str().is_empty());
        let Some(declared_folder) = declared_folder else {
            return Err(ProjectError::Invalid(format!(
                "output location has no parent folder: {}",
                declared.display()
            )));
        };
        if !declared_folder.is_dir() {
            return Err(ProjectError::Invalid(format!(
                "output folder does not exist: {}",
                declared_folder.display()
            )));
        }
        let folder = self.ensure_within_workspace(declared_folder)?;
        self.opener.open(&folder)?;
        Ok(OpenReport { opened: true })
    }

    /// Run one export target: `copy` writes `<name>-export.<ext>` next to the
    /// delivered file, `reveal` opens its folder, `transcode` is a typed
    /// Unsupported (ffmpeg wiring is not this branch).
    pub fn export(&self, output_id: &str, target: &str) -> Result<ExportReport, ProjectError> {
        match target {
            "copy" => self.export_copy(output_id),
            "reveal" => {
                self.open_folder(output_id)?;
                Ok(ExportReport {
                    job_id: self.receipt("reveal", output_id),
                })
            }
            "transcode" => Err(ProjectError::Unsupported(
                "transcode is not wired yet: ffmpeg delivery is a later branch".to_string(),
            )),
            other => Err(ProjectError::Invalid(format!(
                "export target must be one of {} (got {other})",
                EXPORT_TARGETS.join(", ")
            ))),
        }
    }

    fn export_copy(&self, output_id: &str) -> Result<ExportReport, ProjectError> {
        let row = self.row(output_id)?;
        let declared = Path::new(&row.output_location);
        if !declared.is_file() {
            return Err(ProjectError::Invalid(format!(
                "the output file does not exist: {}",
                declared.display()
            )));
        }
        let source = self.ensure_within_workspace(declared)?;
        let destination = free_export_path(&source);
        copy_stream(&source, &destination)?;
        Ok(ExportReport {
            job_id: self.receipt("copy", output_id),
        })
    }

    fn row(&self, output_id: &str) -> Result<OutputRow, ProjectError> {
        let id = output_id.to_string();
        let row = self
            .storage
            .read(move |conn| OutputRepository.get(conn, &id))?;
        row.ok_or_else(|| ProjectError::NotFound(output_id.to_string()))
    }

    fn validate(&self, row: &OutputRow) -> Result<(), ProjectError> {
        if row.output_id.trim().is_empty() {
            return Err(ProjectError::Invalid(
                "output id must not be empty".to_string(),
            ));
        }
        if row.title.trim().is_empty() {
            return Err(ProjectError::Invalid(
                "output title must not be empty".to_string(),
            ));
        }
        if !OUTPUT_STATUSES.contains(&row.status.as_str()) {
            return Err(ProjectError::Invalid(format!(
                "output status must be one of {} (got {:?})",
                OUTPUT_STATUSES.join(", "),
                row.status
            )));
        }
        if !OUTPUT_CONTAINERS.contains(&row.container.as_str()) {
            return Err(ProjectError::Invalid(format!(
                "container must be one of {} (got {:?})",
                OUTPUT_CONTAINERS.join(", "),
                row.container
            )));
        }
        Ok(())
    }

    fn ensure_within_workspace(&self, candidate: &Path) -> Result<PathBuf, ProjectError> {
        let root = fs::canonicalize(&self.workspace_root)
            .map_err(|error| ProjectError::io(self.workspace_root.display(), error))?;
        let target = fs::canonicalize(candidate)
            .map_err(|error| ProjectError::io(candidate.display(), error))?;
        if !target.starts_with(&root) {
            return Err(ProjectError::OutsideWorkspace(
                candidate.display().to_string(),
            ));
        }
        Ok(target)
    }

    /// One idempotent receipt id per completed action. There is no queue; the
    /// frozen `ExportJob` response only needs an id the caller can log.
    fn receipt(&self, kind: &str, output_id: &str) -> String {
        let sequence = self.counter.fetch_add(1, Ordering::Relaxed);
        format!(
            "{kind}-{output_id}-{}-{sequence}",
            self.clock.now().unix_millis()
        )
    }
}

/// `<stem>-export.<ext>`, then `-export-2`, `-export-3`, ... A pre-existing
/// export is never overwritten.
fn free_export_path(source: &Path) -> PathBuf {
    let parent = source.parent().unwrap_or_else(|| Path::new("."));
    let stem = source
        .file_stem()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .unwrap_or("output");
    let extension = source.extension().and_then(|value| value.to_str());
    for attempt in 1..=9_999u32 {
        let suffix = if attempt == 1 {
            "export".to_string()
        } else {
            format!("export-{attempt}")
        };
        let candidate = match extension {
            Some(extension) => parent.join(format!("{stem}-{suffix}.{extension}")),
            None => parent.join(format!("{stem}-{suffix}")),
        };
        if !candidate.exists() {
            return candidate;
        }
    }
    // Not a real state: ten thousand colliding exports in one folder.
    parent.join(format!("{stem}-export-{}", std::process::id()))
}

/// Copy bytes in 1 MiB blocks through a sibling temp file, fsync, rename. The
/// source is never read whole into memory, and a crash leaves a `.partial-`
/// file, not a plausible-looking export.
fn copy_stream(source: &Path, destination: &Path) -> Result<(), ProjectError> {
    let temp = destination.with_file_name(format!(
        "{}.partial-{}",
        destination
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("export"),
        std::process::id()
    ));
    let copied = copy_inner(source, &temp);
    if let Err(error) = copied {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    fs::rename(&temp, destination).map_err(|error| {
        let _ = fs::remove_file(&temp);
        ProjectError::io(destination.display(), error)
    })
}

fn copy_inner(source: &Path, temp: &Path) -> Result<(), ProjectError> {
    let mut reader =
        File::open(source).map_err(|error| ProjectError::io(source.display(), error))?;
    let mut writer = File::create(temp).map_err(|error| ProjectError::io(temp.display(), error))?;
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|error| ProjectError::io(source.display(), error))?;
        if read == 0 {
            break;
        }
        writer
            .write_all(&buffer[..read])
            .map_err(|error| ProjectError::io(temp.display(), error))?;
    }
    writer
        .sync_all()
        .map_err(|error| ProjectError::io(temp.display(), error))
}
