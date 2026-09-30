//! The five-stage course pipeline (WP07, COURSE-ACCEPT-01).
//!
//! ```text
//! prepare   -> materialize the "before" snapshot in an isolated worktree and
//!              run the real chapter test (an intentional failure is kept);
//! rehearsal -> estimate pacing and flag unreadable steps before recording;
//! record    -> drive the WP06 NativeRecorder for one chapter take, emitting a
//!              monotonic chapter marker and timed reveal/type actions;
//! retake    -> append a new take for a single chapter without touching the
//!              older takes or the rest of the course (AC17);
//! export    -> concat the *selected* takes into a master MP4, verify it with
//!              the external FFmpeg oracle and write the deliverable bundle.
//! ```

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use wind_capture::media::{DecodeReport, FFmpegTool, MediaInfo};
use wind_capture::native::NativeRecorder;
use wind_capture::segments::disk::{DiskSegmentStore, SegmentFormat};

use crate::course::error::CourseError;
use crate::course::runner::{self, CommandOutcome};
use crate::course::schema::{
    sha256_hex, timeline_actions, Chapter, ChapterManifestEntry, ChapterMarker, ChapterTake,
    CodeSnapshot, CourseManifest, CourseProfile, DisplayAction, DisplayStepKind, Episode,
    ScriptRevision,
};

/// A reveal shorter than this is unreadable.
const MIN_REVEAL_DWELL_MS: u64 = 400;
/// A code/terminal step shown for less than this is skipped by the viewer.
const MIN_APPLY_DWELL_MS: u64 = 300;
/// Typing above this many characters per second reads as a blur.
const MAX_TYPING_CPS: u32 = 40;

/// The composition root's adapter for the free-space port.
///
/// `wind-capture` cannot make the OS call itself — `wind-platform` is not one of
/// its allowed edges (`apps/cli/src/deps.rs:447`) and `windows_sys::` belongs to
/// `wind-platform` alone (`tests/architecture/forbidden_imports.rs:63-66`) — so
/// the capability takes the answer through `FreeSpaceProbe`
/// (`features/recording/wind-capture/src/disk.rs:44`). `OsSpaceProbe` is a
/// foreign type behind a foreign trait, so this newtype is the whole bridge:
/// one method forwarded, no translation layer.
struct PlatformSpaceProbe(wind_platform::filesystem::OsSpaceProbe);

impl wind_capture::disk::FreeSpaceProbe for PlatformSpaceProbe {
    fn available_bytes(&self, path: &Path) -> Option<u64> {
        wind_platform::filesystem::SpaceProbe::available_bytes(&self.0, path)
    }
}

/// Open the segment store for one take, with the volume's real free space
/// measured.
///
/// Without a probe the store *carries* its 64 MiB floor but measures nothing,
/// so `admit` passes every write and invariant 7 (below the floor the worker
/// finalizes and stops with `low_disk`) is enforced nowhere on this path — the
/// defect this closes. Attaching the probe object rather than a number also
/// keeps the path choice with the store: `DiskSegmentStore::available_bytes`
/// hands the probe the store's own root (`segments/disk.rs:206-209`), which is
/// this take's directory on the volume the media is actually written to. A
/// probe of the system volume would be the wrong answer for a `root` on any
/// other drive.
fn open_take_store(store_dir: &Path) -> Result<DiskSegmentStore, CourseError> {
    Ok(
        DiskSegmentStore::open(store_dir, SegmentFormat::Mp4)?.with_free_space_probe(Box::new(
            PlatformSpaceProbe(wind_platform::filesystem::OsSpaceProbe),
        )),
    )
}

/// One chapter's prepare result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrepareChapter {
    pub chapter_id: String,
    pub worktree: String,
    pub exit_code: i32,
    pub expected_success: bool,
    pub intentional_failure: bool,
    pub elapsed_ms: u64,
    pub stdout: String,
}

/// The outcome of stage 1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrepareReport {
    pub worktree_root: String,
    pub outline_path: String,
    pub draft_script_path: String,
    pub chapters: Vec<PrepareChapter>,
}

/// One readability problem found during rehearsal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RehearsalIssue {
    pub step_id: u32,
    pub kind: String,
    pub detail: String,
}

/// The pacing estimate for one chapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChapterRehearsal {
    pub chapter_id: String,
    pub estimated_duration_ms: u64,
    pub typing_steps: usize,
    pub reveal_steps: usize,
    pub min_step_ms: u64,
    pub max_typing_cps: u32,
    pub needs_revision: bool,
    pub issues: Vec<RehearsalIssue>,
}

/// The outcome of stage 2.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RehearsalReport {
    pub total_duration_ms: u64,
    pub chapters: Vec<ChapterRehearsal>,
}

/// The outcome of recording one chapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordReport {
    pub chapter_id: String,
    pub take: ChapterTake,
    pub marker: ChapterMarker,
    pub actions: Vec<DisplayAction>,
    pub retake: bool,
}

/// A take chosen for the master, in chapter order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectedTake {
    pub chapter_id: String,
    pub ordinal: u32,
    pub take_id: String,
    pub segment_path: String,
    pub sha256: String,
    pub duration_ms: u64,
}

/// The outcome of stage 5.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportReport {
    pub bundle_dir: PathBuf,
    pub master_path: PathBuf,
    pub master_sha256: String,
    pub master_info: MediaInfo,
    pub decode: DecodeReport,
    pub manifest: CourseManifest,
    pub selected: Vec<SelectedTake>,
}

/// The composition root for the course workflow.
pub struct CoursePipeline {
    root: PathBuf,
    episode: Episode,
    tool: FFmpegTool,
    timeline_ms: u64,
    prepare: Option<PrepareReport>,
    rehearsal: Option<RehearsalReport>,
    export: Option<ExportReport>,
}

impl CoursePipeline {
    /// Open a pipeline, discovering the pinned FFmpeg tool.
    pub fn open(root: impl AsRef<Path>, episode: Episode) -> Result<Self, CourseError> {
        let tool = FFmpegTool::discover()?;
        Self::with_tool(root, episode, tool)
    }

    /// Open with an explicit tool (tests / shared worker reuse one build).
    pub fn with_tool(
        root: impl AsRef<Path>,
        episode: Episode,
        tool: FFmpegTool,
    ) -> Result<Self, CourseError> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(&root).map_err(|error| CourseError::io(&root, error))?;
        episode.validate()?;
        Ok(Self {
            root,
            episode,
            tool,
            timeline_ms: 0,
            prepare: None,
            rehearsal: None,
            export: None,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn episode(&self) -> &Episode {
        &self.episode
    }

    pub fn episode_mut(&mut self) -> &mut Episode {
        &mut self.episode
    }

    pub fn profile(&self) -> CourseProfile {
        self.episode.profile
    }

    pub fn prepare_report(&self) -> Option<&PrepareReport> {
        self.prepare.as_ref()
    }

    pub fn rehearsal_report(&self) -> Option<&RehearsalReport> {
        self.rehearsal.as_ref()
    }

    pub fn export_report(&self) -> Option<&ExportReport> {
        self.export.as_ref()
    }

    pub fn manifest(&self) -> Option<&CourseManifest> {
        self.export.as_ref().map(|export| &export.manifest)
    }

    // --- Stage 1: prepare -------------------------------------------------

    /// Materialize the "before" code in an isolated worktree and run each
    /// chapter's real test. An intentional failure is retained (never an error);
    /// an intentional-failure chapter that unexpectedly passes is rejected.
    pub fn prepare(&mut self) -> Result<PrepareReport, CourseError> {
        let worktree_root = self.root.join("worktrees").join(&self.episode.episode_id);
        fs::create_dir_all(&worktree_root)
            .map_err(|error| CourseError::io(&worktree_root, error))?;

        let mut chapters = Vec::new();
        for chapter in &self.episode.chapters {
            let dir = worktree_root.join(&chapter.chapter_id);
            runner::materialize(&dir, &chapter.before.files)?;
            let outcome: CommandOutcome =
                runner::run_command(&chapter.expected_test.command, &dir)?;
            self.evaluate_prepare(chapter, &outcome)?;
            chapters.push(PrepareChapter {
                chapter_id: chapter.chapter_id.clone(),
                worktree: dir.to_string_lossy().to_string(),
                exit_code: outcome.exit_code,
                expected_success: chapter.expected_test.expect_success,
                intentional_failure: chapter.expected_test.intentional(),
                elapsed_ms: outcome.elapsed_ms,
                stdout: outcome.stdout,
            });
        }

        let prepare_dir = self.root.join("prepare");
        fs::create_dir_all(&prepare_dir).map_err(|error| CourseError::io(&prepare_dir, error))?;
        let outline_path = prepare_dir.join("outline.md");
        let draft_script_path = prepare_dir.join("draft_script.json");
        fs::write(&outline_path, self.outline_markdown())
            .map_err(|error| CourseError::io(&outline_path, error))?;
        let script = serde_json::to_string_pretty(&self.episode.revisions)
            .map_err(|error| CourseError::Json(error.to_string()))?;
        fs::write(&draft_script_path, script)
            .map_err(|error| CourseError::io(&draft_script_path, error))?;

        let report = PrepareReport {
            worktree_root: worktree_root.to_string_lossy().to_string(),
            outline_path: outline_path.to_string_lossy().to_string(),
            draft_script_path: draft_script_path.to_string_lossy().to_string(),
            chapters,
        };
        self.prepare = Some(report.clone());
        self.persist()?;
        Ok(report)
    }

    fn evaluate_prepare(
        &self,
        chapter: &Chapter,
        outcome: &CommandOutcome,
    ) -> Result<(), CourseError> {
        if chapter.expected_test.expect_success {
            if outcome.exit_code != chapter.expected_test.expected_exit_code {
                return Err(CourseError::PrepareTestFailed {
                    chapter: chapter.chapter_id.clone(),
                    exit_code: outcome.exit_code,
                    expected: chapter.expected_test.expected_exit_code,
                });
            }
        } else if outcome.exit_code == 0 {
            return Err(CourseError::IntentionalFailurePassed {
                chapter: chapter.chapter_id.clone(),
            });
        }
        Ok(())
    }

    fn outline_markdown(&self) -> String {
        let mut outline = format!("# {}\n\n", self.episode.title);
        outline.push_str(&format!("Profile: {}\n\n", self.episode.profile.label()));
        for chapter in &self.episode.chapters {
            outline.push_str(&format!(
                "{}. {} [{:?}]\n",
                chapter.ordinal, chapter.title, chapter.kind
            ));
            if chapter.expected_test.intentional() {
                outline.push_str("   - keeps a deliberately failing test on camera\n");
            }
            for step in &chapter.display_steps {
                outline.push_str(&format!(
                    "   - {:?} ({} ms)\n",
                    step.kind,
                    step.duration_ms()
                ));
            }
        }
        outline
    }

    // --- Stage 2: rehearsal ----------------------------------------------

    /// Estimate each chapter's duration and flag unreadable pacing before the
    /// expensive real recording starts.
    pub fn rehearsal(&mut self) -> Result<RehearsalReport, CourseError> {
        let mut chapters = Vec::new();
        let mut total = 0u64;
        for chapter in &self.episode.chapters {
            let report = rehearse_chapter(chapter);
            total = total.saturating_add(report.estimated_duration_ms);
            chapters.push(report);
        }
        let report = RehearsalReport {
            total_duration_ms: total,
            chapters,
        };
        self.rehearsal = Some(report.clone());
        self.persist()?;
        Ok(report)
    }

    // --- Stage 3/4: record and retake ------------------------------------

    /// Record the first take of a chapter (a second call needs a retake).
    pub fn record_chapter(
        &mut self,
        chapter_id: &str,
        now_ms: u64,
    ) -> Result<RecordReport, CourseError> {
        if !self
            .episode
            .chapter(chapter_id)
            .ok_or_else(|| CourseError::ChapterNotFound(chapter_id.to_string()))?
            .takes
            .is_empty()
        {
            return Err(CourseError::AlreadyRecorded(chapter_id.to_string()));
        }
        self.record_take(chapter_id, now_ms, false)
    }

    /// Append a new take for one chapter, preserving every older take (AC17).
    pub fn retake_chapter(
        &mut self,
        chapter_id: &str,
        now_ms: u64,
    ) -> Result<RecordReport, CourseError> {
        self.record_take(chapter_id, now_ms, true)
    }

    fn record_take(
        &mut self,
        chapter_id: &str,
        now_ms: u64,
        retake: bool,
    ) -> Result<RecordReport, CourseError> {
        let index = self.episode.chapter_index(chapter_id)?;
        let chapter = self.episode.chapters[index].clone();
        if retake && chapter.takes.is_empty() {
            return Err(CourseError::Invalid(format!(
                "chapter {chapter_id:?} has no take to retake"
            )));
        }

        let take_number = chapter.takes.len() as u32 + 1;
        let take_id = format!("{chapter_id}-take-{take_number}");
        let store_dir = self.root.join("takes").join(chapter_id).join(&take_id);
        fs::create_dir_all(&store_dir).map_err(|error| CourseError::io(&store_dir, error))?;

        let seconds = ((chapter.estimated_duration_ms() + 999) / 1_000).max(1) as u32;
        let spec = self.episode.profile.media_spec(seconds);
        let start_ms = self.timeline_ms;

        let mut store = open_take_store(&store_dir)?;
        let mut recorder = NativeRecorder::start(self.tool.clone(), spec.clone(), start_ms)?;
        let record = recorder.record_segment(&mut store, start_ms)?;
        let path = store.published_path(&record.segment_id).ok_or_else(|| {
            CourseError::TakeSegmentMissing {
                take: take_id.clone(),
                path: store_dir.to_string_lossy().to_string(),
            }
        })?;

        let info = self.tool.probe(&path)?;
        self.episode.profile.require_matches(&info)?;

        let duration_ms = record.time_span_ms.max(spec.segment_ms());
        let end_ms = start_ms.saturating_add(duration_ms);
        self.timeline_ms = end_ms;

        let take = ChapterTake {
            take_id: take_id.clone(),
            chapter_id: chapter_id.to_string(),
            revision: take_number,
            video_segment_path: path.to_string_lossy().to_string(),
            duration_ms,
            sha256: record.sha256.clone(),
            segment_id: record.segment_id.0.clone(),
            frame_count: u64::from(record.frame_count),
            created_at_ms: now_ms,
            start_ms,
            end_ms,
        };
        let actions = timeline_actions(&chapter.display_steps, start_ms);
        let marker = ChapterMarker {
            chapter_id: chapter_id.to_string(),
            ordinal: chapter.ordinal,
            take_id: take_id.clone(),
            start_ms,
            end_ms,
            frame_count: u64::from(record.frame_count),
        };

        let chapter = &mut self.episode.chapters[index];
        chapter.takes.push(take.clone());
        chapter.selected_take = Some(take_id);
        self.persist()?;

        Ok(RecordReport {
            chapter_id: chapter_id.to_string(),
            take,
            marker,
            actions,
            retake,
        })
    }

    /// Rewrite a chapter's script into a new revision without touching media.
    pub fn rewrite_script(
        &mut self,
        chapter_id: &str,
        now_ms: u64,
    ) -> Result<ScriptRevision, CourseError> {
        let index = self.episode.chapter_index(chapter_id)?;
        let base = self
            .episode
            .latest_revision(chapter_id)
            .cloned()
            .ok_or_else(|| {
                CourseError::Invalid(format!("chapter {chapter_id:?} has no script revision"))
            })?;
        let narration = format!("{} (revised to r{})", base.narration, base.revision + 1);
        let revised = base.next(narration, now_ms);
        self.episode.chapters[index].script_revision = revised.revision;
        self.episode.revisions.push(revised.clone());
        self.persist()?;
        Ok(revised)
    }

    /// Approve a specific take for the final assembly.
    pub fn select_take(&mut self, chapter_id: &str, take_id: &str) -> Result<(), CourseError> {
        let index = self.episode.chapter_index(chapter_id)?;
        self.episode.chapters[index].select_take(take_id)?;
        self.persist()
    }

    // --- Stage 5: export --------------------------------------------------

    /// Concatenate the selected takes into a master MP4, validate it with the
    /// external decode oracle, and write the full deliverable bundle.
    pub fn export_deliverables(&mut self, now_ms: u64) -> Result<ExportReport, CourseError> {
        let bundle_dir = self.root.join("bundle");
        fs::create_dir_all(&bundle_dir).map_err(|error| CourseError::io(&bundle_dir, error))?;

        let mut selected = Vec::new();
        let mut paths = Vec::new();
        for chapter in &self.episode.chapters {
            let take = chapter
                .selected()
                .ok_or_else(|| CourseError::NoSelectedTake(chapter.chapter_id.clone()))?
                .clone();
            let path = PathBuf::from(&take.video_segment_path);
            let bytes = fs::read(&path).map_err(|_| CourseError::TakeSegmentMissing {
                take: take.take_id.clone(),
                path: path.to_string_lossy().to_string(),
            })?;
            let actual = sha256_hex(&bytes);
            if actual != take.sha256 {
                return Err(CourseError::TakeIntegrity {
                    take: take.take_id.clone(),
                    expected: take.sha256.clone(),
                    actual,
                });
            }
            paths.push(path.clone());
            selected.push(SelectedTake {
                chapter_id: chapter.chapter_id.clone(),
                ordinal: chapter.ordinal,
                take_id: take.take_id.clone(),
                segment_path: take.video_segment_path.clone(),
                sha256: take.sha256.clone(),
                duration_ms: take.duration_ms,
            });
        }
        if paths.is_empty() {
            return Err(CourseError::NoSelectedTake(self.episode.episode_id.clone()));
        }

        let master_path = bundle_dir.join("master.mp4");
        if master_path.exists() {
            fs::remove_file(&master_path).map_err(|error| CourseError::io(&master_path, error))?;
        }
        let list_file = bundle_dir.join("concat.txt");
        let master_info = self.tool.concat_copy(&paths, &list_file, &master_path)?;
        self.episode.profile.require_matches(&master_info)?;

        let decode = self.tool.decode_oracle(&master_path)?;
        if !decode.ok() {
            return Err(CourseError::DecodeOracleFailed(decode.stderr.clone()));
        }
        let master_bytes =
            fs::read(&master_path).map_err(|error| CourseError::io(&master_path, error))?;
        let master_sha256 = sha256_hex(&master_bytes);

        let entries = self.manifest_entries()?;
        let mut bundle_files = Vec::new();
        bundle_files.push("master.mp4".to_string());
        bundle_files.push("manifest.json".to_string());
        bundle_files.push("scripts.json".to_string());
        bundle_files.push("episode.json".to_string());
        bundle_files.push("evidence/test_evidence.json".to_string());

        // Script + episode artifacts.
        write_json(&bundle_dir.join("scripts.json"), &self.episode.revisions)?;
        write_json(&bundle_dir.join("episode.json"), &self.episode)?;

        // Code snapshots: raw before/after files plus a hashed index.
        let code_root = bundle_dir.join("code");
        let mut snapshots: Vec<CodeSnapshot> = Vec::new();
        for chapter in &self.episode.chapters {
            for snapshot in [&chapter.before, &chapter.after] {
                let dir = code_root
                    .join(&chapter.chapter_id)
                    .join(snapshot.label.to_lowercase());
                runner::materialize(&dir, &snapshot.files)?;
                for file in &snapshot.files {
                    bundle_files.push(format!(
                        "code/{}/{}/{}",
                        chapter.chapter_id,
                        snapshot.label.to_lowercase(),
                        file.path
                    ));
                }
                snapshots.push(snapshot.clone());
            }
        }
        write_json(&code_root.join("snapshots.json"), &snapshots)?;
        bundle_files.push("code/snapshots.json".to_string());

        // Test evidence: prepare outcomes, take integrity and the decode report.
        let evidence = serde_json::json!({
            "episode_id": self.episode.episode_id.clone(),
            "profile": self.episode.profile,
            "prepare": self.prepare.clone(),
            "selected_takes": selected.clone(),
            "decode_oracle_exit_code": decode.exit_code,
            "decode_oracle_ok": decode.ok(),
            "master_sha256": master_sha256.clone(),
            "master_duration_ms": master_info.duration_ms,
        });
        let evidence_path = bundle_dir.join("evidence").join("test_evidence.json");
        if let Some(parent) = evidence_path.parent() {
            fs::create_dir_all(parent).map_err(|error| CourseError::io(parent, error))?;
        }
        write_json(&evidence_path, &evidence)?;

        let manifest = CourseManifest {
            episode_id: self.episode.episode_id.clone(),
            title: self.episode.title.clone(),
            profile: self.episode.profile,
            master_mp4: master_path.to_string_lossy().to_string(),
            master_sha256: master_sha256.clone(),
            master_duration_ms: master_info.duration_ms,
            generated_at_ms: now_ms,
            chapters: entries,
            bundle_files,
        };
        write_json(&bundle_dir.join("manifest.json"), &manifest)?;

        let report = ExportReport {
            bundle_dir,
            master_path,
            master_sha256,
            master_info,
            decode,
            manifest,
            selected,
        };
        self.export = Some(report.clone());
        self.persist()?;
        Ok(report)
    }

    fn manifest_entries(&self) -> Result<Vec<ChapterManifestEntry>, CourseError> {
        let mut entries = Vec::new();
        for chapter in &self.episode.chapters {
            let selected = chapter
                .selected()
                .ok_or_else(|| CourseError::NoSelectedTake(chapter.chapter_id.clone()))?
                .clone();
            entries.push(ChapterManifestEntry {
                chapter_id: chapter.chapter_id.clone(),
                ordinal: chapter.ordinal,
                title: chapter.title.clone(),
                kind: chapter.kind,
                selected_take: selected.take_id.clone(),
                script_revision: chapter.script_revision,
                before_sha256: chapter.before.sha256.clone(),
                after_sha256: chapter.after.sha256.clone(),
                test_command: chapter.expected_test.command.clone(),
                intentional_failure: chapter.expected_test.intentional(),
                selected,
                all_take_ids: chapter
                    .takes
                    .iter()
                    .map(|take| take.take_id.clone())
                    .collect(),
            });
        }
        Ok(entries)
    }

    /// Persist the current episode beside the media so history survives.
    pub fn persist(&mut self) -> Result<(), CourseError> {
        let path = self.root.join("episode.json");
        let bytes = serde_json::to_vec_pretty(&self.episode)
            .map_err(|error| CourseError::Json(error.to_string()))?;
        fs::write(&path, bytes).map_err(|error| CourseError::io(&path, error))
    }
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), CourseError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| CourseError::io(parent, error))?;
    }
    let bytes =
        serde_json::to_vec_pretty(value).map_err(|error| CourseError::Json(error.to_string()))?;
    fs::write(path, bytes).map_err(|error| CourseError::io(path, error))
}

/// Score one chapter's pacing and list the steps that need editing.
pub fn rehearse_chapter(chapter: &Chapter) -> ChapterRehearsal {
    let mut issues = Vec::new();
    let mut typing_steps = 0usize;
    let mut reveal_steps = 0usize;
    let mut min_step_ms = u64::MAX;
    let mut max_typing_cps = 0u32;

    for step in &chapter.display_steps {
        let duration = step.duration_ms();
        min_step_ms = min_step_ms.min(duration);
        match step.kind {
            DisplayStepKind::Type => {
                typing_steps += 1;
                max_typing_cps = max_typing_cps.max(step.typing_cps);
                if step.typing_cps > MAX_TYPING_CPS {
                    issues.push(RehearsalIssue {
                        step_id: step.step_id,
                        kind: step.kind.as_str().to_string(),
                        detail: format!(
                            "typing {} cps exceeds the {MAX_TYPING_CPS} cps readability ceiling",
                            step.typing_cps
                        ),
                    });
                }
                if duration < MIN_APPLY_DWELL_MS {
                    issues.push(RehearsalIssue {
                        step_id: step.step_id,
                        kind: step.kind.as_str().to_string(),
                        detail: format!(
                            "typing shows for {duration} ms (< {MIN_APPLY_DWELL_MS} ms)"
                        ),
                    });
                }
            }
            DisplayStepKind::Reveal => {
                reveal_steps += 1;
                if duration < MIN_REVEAL_DWELL_MS {
                    issues.push(RehearsalIssue {
                        step_id: step.step_id,
                        kind: step.kind.as_str().to_string(),
                        detail: format!("reveal dwell {duration} ms (< {MIN_REVEAL_DWELL_MS} ms)"),
                    });
                }
            }
            DisplayStepKind::ApplyCode | DisplayStepKind::TerminalRun => {
                if duration < MIN_APPLY_DWELL_MS {
                    issues.push(RehearsalIssue {
                        step_id: step.step_id,
                        kind: step.kind.as_str().to_string(),
                        detail: format!("step dwell {duration} ms (< {MIN_APPLY_DWELL_MS} ms)"),
                    });
                }
            }
        }
    }

    ChapterRehearsal {
        chapter_id: chapter.chapter_id.clone(),
        estimated_duration_ms: chapter.estimated_duration_ms(),
        typing_steps,
        reveal_steps,
        min_step_ms: if min_step_ms == u64::MAX {
            0
        } else {
            min_step_ms
        },
        max_typing_cps,
        needs_revision: !issues.is_empty(),
        issues,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_capture::disk::DEFAULT_RESERVE_BYTES;
    use wind_capture::CaptureError;

    /// The take store the pipeline actually builds must measure free space.
    /// A store that only carries the floor admits every write, which is how a
    /// 64 MiB reserve stays unenforced without anything failing loudly.
    #[test]
    fn the_take_store_carries_a_free_space_probe() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_take_store(dir.path()).unwrap();
        assert!(
            store.has_free_space_probe(),
            "a take store with no probe reports free space as unknown and admits every write"
        );
        // The probe is asked about the store's own root, so the answer is about
        // the volume the take is written to rather than the system volume.
        assert_eq!(store.root(), dir.path());
    }

    /// The floor is enforced against a measured answer, in both directions, and
    /// the refusal is the typed one.
    ///
    /// Uses the store's own virtual free-space limit, not a real volume: no disk
    /// is filled, and the outcome does not depend on how full the CI machine is.
    /// The limit also wins over the real probe, so this asserts the production
    /// store's own `reserve` and `admit` rather than the platform's answer.
    #[test]
    fn the_take_store_refuses_below_its_floor_and_admits_above_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = open_take_store(dir.path()).unwrap();

        // Exactly at the floor is not below it: a 1-byte write would leave less
        // than the reserve, so it is refused.
        store.set_available_bytes(DEFAULT_RESERVE_BYTES);
        let error = store.admit(1).unwrap_err();
        assert!(
            matches!(error, CaptureError::DiskReserve { .. }),
            "a volume holding only the reserve must refuse a write: {error:?}"
        );

        store.set_available_bytes(DEFAULT_RESERVE_BYTES + 1);
        assert!(
            store.admit(1).is_ok(),
            "one byte above the floor admits a 1-byte write"
        );
    }
}
