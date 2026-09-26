//! Course lesson schema (WP07, COURSE-ACCEPT-01).
//!
//! The pipeline is modelled as data first: an [`Episode`] owns ordered
//! [`Chapter`]s, every chapter carries a scripted narration ([`ScriptRevision`]),
//! an explicit code state before and after ([`CodeSnapshot`]), the test it is
//! expected to produce ([`ExpectedTestResult`]) and the on-screen rhythm
//! ([`DisplayStep`]). Each recording attempt is an immutable
//! [`ChapterTake`] — retakes append, they never overwrite, so the history stays
//! byte-comparable.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use wind_capture::media::{MediaInfo, MediaSpec};

use crate::course::error::CourseError;

const DEFAULT_BITRATE_1080P: u32 = 12_000;
const DEFAULT_BITRATE_1600P: u32 = 20_000;
const AUDIO_SAMPLE_HZ: u32 = 48_000;

/// Lowercase hex sha256 of a byte buffer.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let remainder = a % b;
        a = b;
        b = remainder;
    }
    a.max(1)
}

fn reduce(width: u32, height: u32) -> (u32, u32) {
    let divisor = gcd(width, height);
    (width / divisor, height / divisor)
}

/// The video shape a course is recorded at (AC13).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CourseProfile {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

impl CourseProfile {
    /// 16:9 tutorial profile.
    pub fn hd1080p60() -> Self {
        Self {
            width: 1920,
            height: 1080,
            fps: 60,
        }
    }

    /// 16:10 native display profile.
    pub fn native1600p60() -> Self {
        Self {
            width: 2560,
            height: 1600,
            fps: 60,
        }
    }

    pub fn label(&self) -> String {
        format!("{}x{}@{}", self.width, self.height, self.fps)
    }

    /// The reduced (display) aspect ratio, e.g. `(16, 9)`.
    pub fn aspect_ratio(&self) -> (u32, u32) {
        reduce(self.width, self.height)
    }

    pub fn validate(&self) -> Result<(), CourseError> {
        if self.width == 0 || self.height == 0 || self.fps == 0 {
            return Err(CourseError::Invalid(
                "profile width, height and fps must be non-zero".to_string(),
            ));
        }
        Ok(())
    }

    /// The capture media spec for a chapter of `segment_seconds` seconds.
    pub fn media_spec(&self, segment_seconds: u32) -> MediaSpec {
        MediaSpec {
            width: self.width,
            height: self.height,
            fps: self.fps,
            bitrate_kbps: if self.height >= 1600 {
                DEFAULT_BITRATE_1600P
            } else {
                DEFAULT_BITRATE_1080P
            },
            segment_seconds: segment_seconds.max(1),
            audio: true,
            audio_sample_hz: AUDIO_SAMPLE_HZ,
        }
    }

    /// Independently accept a decoded segment: exact shape and the *reduced
    /// aspect ratio* must agree, so a stretched frame is never accepted (AC13).
    pub fn require_matches(&self, info: &MediaInfo) -> Result<(), CourseError> {
        if info.codec != "h264" {
            return Err(CourseError::ProfileMismatch(format!(
                "codec is {} not h264",
                info.codec
            )));
        }
        if info.width != self.width || info.height != self.height {
            return Err(CourseError::ProfileMismatch(format!(
                "resolution is {}x{} not {}x{}",
                info.width, info.height, self.width, self.height
            )));
        }
        if info.fps_num != self.fps || info.fps_den != 1 {
            return Err(CourseError::ProfileMismatch(format!(
                "fps is {}/{} not {}/1",
                info.fps_num, info.fps_den, self.fps
            )));
        }
        let expected = self.aspect_ratio();
        let actual = reduce(info.width, info.height);
        if actual != expected {
            return Err(CourseError::ProfileMismatch(format!(
                "aspect ratio is {}:{} not {}:{}",
                actual.0, actual.1, expected.0, expected.1
            )));
        }
        Ok(())
    }
}

/// One source file inside a snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodeFile {
    pub path: String,
    pub content: String,
}

impl CodeFile {
    pub fn new(path: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            content: content.into(),
        }
    }
}

/// The code state before or after a chapter, hashed for evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodeSnapshot {
    pub label: String,
    pub files: Vec<CodeFile>,
    pub sha256: String,
}

impl CodeSnapshot {
    pub fn new(label: impl Into<String>, files: Vec<CodeFile>) -> Self {
        let sha256 = Self::hash(&files);
        Self {
            label: label.into(),
            files,
            sha256,
        }
    }

    /// The content hash of an ordered file set.
    pub fn hash(files: &[CodeFile]) -> String {
        let mut hasher = Sha256::new();
        for file in files {
            hasher.update(file.path.as_bytes());
            hasher.update([0]);
            hasher.update(file.content.as_bytes());
            hasher.update([0xff]);
        }
        hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    pub fn file(&self, path: &str) -> Option<&CodeFile> {
        self.files.iter().find(|file| file.path == path)
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
}

/// One spoken/written line of a script revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptLine {
    pub text: String,
    pub typing_cps: u32,
    pub dwell_ms: u64,
}

impl ScriptLine {
    pub fn new(text: impl Into<String>, typing_cps: u32, dwell_ms: u64) -> Self {
        Self {
            text: text.into(),
            typing_cps,
            dwell_ms,
        }
    }
}

/// An immutable script revision for one chapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptRevision {
    pub chapter_id: String,
    pub revision: u32,
    pub narration: String,
    pub lines: Vec<ScriptLine>,
    pub created_at_ms: u64,
}

impl ScriptRevision {
    pub fn new(
        chapter_id: impl Into<String>,
        revision: u32,
        narration: impl Into<String>,
        lines: Vec<ScriptLine>,
        created_at_ms: u64,
    ) -> Self {
        Self {
            chapter_id: chapter_id.into(),
            revision,
            narration: narration.into(),
            lines,
            created_at_ms,
        }
    }

    /// Clone this revision at the next number with a rewritten narration.
    pub fn next(&self, narration: impl Into<String>, created_at_ms: u64) -> Self {
        Self {
            chapter_id: self.chapter_id.clone(),
            revision: self.revision + 1,
            narration: narration.into(),
            lines: self.lines.clone(),
            created_at_ms,
        }
    }
}

/// The test a chapter is expected to produce before/after the fix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedTestResult {
    pub command: String,
    pub expect_success: bool,
    pub expected_exit_code: i32,
    /// Present when a chapter deliberately keeps a failing test on camera.
    pub rationale: Option<String>,
}

impl ExpectedTestResult {
    pub fn passing(command: impl Into<String>) -> Self {
        Self {
            command: command.into(),
            expect_success: true,
            expected_exit_code: 0,
            rationale: None,
        }
    }

    /// A real command that must fail on camera while the bug is explained.
    pub fn intentional_failure(command: impl Into<String>, rationale: impl Into<String>) -> Self {
        Self {
            command: command.into(),
            expect_success: false,
            expected_exit_code: 1,
            rationale: Some(rationale.into()),
        }
    }

    pub fn intentional(&self) -> bool {
        !self.expect_success
    }

    /// Evaluate a real exit code against the expectation.
    pub fn evaluate(&self, exit_code: i32) -> Result<(), CourseError> {
        if self.expect_success {
            if exit_code != self.expected_exit_code {
                return Err(CourseError::PrepareTestFailed {
                    chapter: String::new(),
                    exit_code,
                    expected: self.expected_exit_code,
                });
            }
        } else if exit_code == 0 {
            return Err(CourseError::IntentionalFailurePassed {
                chapter: String::new(),
            });
        }
        Ok(())
    }
}

/// The kind of on-screen step (reveal/type/apply a diff/run terminal).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DisplayStepKind {
    Reveal,
    Type,
    ApplyCode,
    TerminalRun,
}

impl DisplayStepKind {
    pub fn as_str(self) -> &'static str {
        match self {
            DisplayStepKind::Reveal => "REVEAL",
            DisplayStepKind::Type => "TYPE",
            DisplayStepKind::ApplyCode => "APPLY_CODE",
            DisplayStepKind::TerminalRun => "TERMINAL_RUN",
        }
    }
}

/// One orchestrated action with its typing rhythm.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisplayStep {
    pub step_id: u32,
    pub kind: DisplayStepKind,
    pub file: Option<String>,
    pub text: String,
    pub typing_cps: u32,
    pub dwell_ms: u64,
}

impl DisplayStep {
    pub fn new(
        step_id: u32,
        kind: DisplayStepKind,
        file: Option<String>,
        text: impl Into<String>,
        typing_cps: u32,
        dwell_ms: u64,
    ) -> Self {
        Self {
            step_id,
            kind,
            file,
            text: text.into(),
            typing_cps,
            dwell_ms,
        }
    }

    /// Type steps take length/rate; every other step is a fixed dwell.
    pub fn duration_ms(&self) -> u64 {
        match self.kind {
            DisplayStepKind::Type => {
                let cps = u64::from(self.typing_cps.max(1));
                (self.text.chars().count() as u64).saturating_mul(1_000) / cps
            }
            _ => self.dwell_ms,
        }
    }

    pub fn chars(&self) -> usize {
        self.text.chars().count()
    }
}

/// One immutable recording attempt for a chapter (AC17 history).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChapterTake {
    pub take_id: String,
    pub chapter_id: String,
    /// Monotonic take revision (`1`, `2`, ...).
    pub revision: u32,
    pub video_segment_path: String,
    pub duration_ms: u64,
    pub sha256: String,
    pub segment_id: String,
    pub frame_count: u64,
    pub created_at_ms: u64,
    pub start_ms: u64,
    pub end_ms: u64,
}

impl ChapterTake {
    pub fn is_selected_by(&self, selected: Option<&str>) -> bool {
        selected == Some(self.take_id.as_str())
    }
}

/// A chapter of the episode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Chapter {
    pub chapter_id: String,
    pub ordinal: u32,
    pub title: String,
    pub kind: ChapterKind,
    /// The script revision this chapter currently records against.
    pub script_revision: u32,
    pub before: CodeSnapshot,
    pub after: CodeSnapshot,
    pub expected_test: ExpectedTestResult,
    pub display_steps: Vec<DisplayStep>,
    pub takes: Vec<ChapterTake>,
    pub selected_take: Option<String>,
}

impl Chapter {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        chapter_id: impl Into<String>,
        ordinal: u32,
        title: impl Into<String>,
        kind: ChapterKind,
        script_revision: u32,
        before: CodeSnapshot,
        after: CodeSnapshot,
        expected_test: ExpectedTestResult,
        display_steps: Vec<DisplayStep>,
    ) -> Self {
        Self {
            chapter_id: chapter_id.into(),
            ordinal,
            title: title.into(),
            kind,
            script_revision,
            before,
            after,
            expected_test,
            display_steps,
            takes: Vec::new(),
            selected_take: None,
        }
    }

    /// A conservative recording length from the scripted rhythm.
    pub fn estimated_duration_ms(&self) -> u64 {
        self.display_steps
            .iter()
            .map(DisplayStep::duration_ms)
            .sum::<u64>()
            .max(1_000)
    }

    pub fn take(&self, take_id: &str) -> Option<&ChapterTake> {
        self.takes.iter().find(|take| take.take_id == take_id)
    }

    pub fn selected(&self) -> Option<&ChapterTake> {
        let selected = self.selected_take.as_deref()?;
        self.take(selected)
    }

    pub fn select_take(&mut self, take_id: &str) -> Result<(), CourseError> {
        if self.take(take_id).is_none() {
            return Err(CourseError::TakeNotFound {
                chapter: self.chapter_id.clone(),
                take: take_id.to_string(),
            });
        }
        self.selected_take = Some(take_id.to_string());
        Ok(())
    }
}

/// The kind of lesson a chapter is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ChapterKind {
    IntroSetup,
    CodingFeature,
    BugFixTest,
}

/// The whole lesson: ordered chapters plus the script revision history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Episode {
    pub episode_id: String,
    pub title: String,
    pub profile: CourseProfile,
    pub created_at_ms: u64,
    pub chapters: Vec<Chapter>,
    pub revisions: Vec<ScriptRevision>,
}

impl Episode {
    pub fn new(
        episode_id: impl Into<String>,
        title: impl Into<String>,
        profile: CourseProfile,
        created_at_ms: u64,
    ) -> Self {
        Self {
            episode_id: episode_id.into(),
            title: title.into(),
            profile,
            created_at_ms,
            chapters: Vec::new(),
            revisions: Vec::new(),
        }
    }

    pub fn add_chapter(&mut self, chapter: Chapter) {
        self.chapters.push(chapter);
    }

    pub fn add_revision(&mut self, revision: ScriptRevision) {
        self.revisions.push(revision);
    }

    pub fn chapter(&self, chapter_id: &str) -> Option<&Chapter> {
        self.chapters
            .iter()
            .find(|chapter| chapter.chapter_id == chapter_id)
    }

    pub fn chapter_index(&self, chapter_id: &str) -> Result<usize, CourseError> {
        self.chapters
            .iter()
            .position(|chapter| chapter.chapter_id == chapter_id)
            .ok_or_else(|| CourseError::ChapterNotFound(chapter_id.to_string()))
    }

    pub fn latest_revision(&self, chapter_id: &str) -> Option<&ScriptRevision> {
        self.revisions
            .iter()
            .filter(|revision| revision.chapter_id == chapter_id)
            .max_by_key(|revision| revision.revision)
    }

    /// Structural validation before any stage runs.
    pub fn validate(&self) -> Result<(), CourseError> {
        self.profile.validate()?;
        if self.episode_id.trim().is_empty() {
            return Err(CourseError::Invalid("episode_id must not be empty".into()));
        }
        if self.chapters.is_empty() {
            return Err(CourseError::Invalid(
                "episode needs at least one chapter".into(),
            ));
        }
        for (index, chapter) in self.chapters.iter().enumerate() {
            if chapter.chapter_id.trim().is_empty() {
                return Err(CourseError::Invalid(format!(
                    "chapter #{index} has an empty chapter_id"
                )));
            }
            if self.latest_revision(&chapter.chapter_id).is_none() {
                return Err(CourseError::Invalid(format!(
                    "chapter {:?} has no script revision",
                    chapter.chapter_id
                )));
            }
        }
        Ok(())
    }

    pub fn to_json(&self) -> Result<String, CourseError> {
        serde_json::to_string_pretty(self).map_err(|error| CourseError::Json(error.to_string()))
    }
}

/// One chapter entry in the exported manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChapterManifestEntry {
    pub chapter_id: String,
    pub ordinal: u32,
    pub title: String,
    pub kind: ChapterKind,
    pub selected_take: String,
    pub script_revision: u32,
    pub before_sha256: String,
    pub after_sha256: String,
    pub test_command: String,
    pub intentional_failure: bool,
    pub selected: ChapterTake,
    pub all_take_ids: Vec<String>,
}

/// The bundle manifest produced by export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CourseManifest {
    pub episode_id: String,
    pub title: String,
    pub profile: CourseProfile,
    pub master_mp4: String,
    pub master_sha256: String,
    pub master_duration_ms: u64,
    pub generated_at_ms: u64,
    pub chapters: Vec<ChapterManifestEntry>,
    pub bundle_files: Vec<String>,
}

/// A chapter marker written during recording (monotonic timeline).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChapterMarker {
    pub chapter_id: String,
    pub ordinal: u32,
    pub take_id: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub frame_count: u64,
}

/// One reveal/type/apply/terminal action observed while recording.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DisplayAction {
    pub at_ms: u64,
    pub kind: DisplayStepKind,
    pub file: Option<String>,
    pub text: String,
}

/// Turn a chapter's scripted steps into timed actions on the course timeline.
pub fn timeline_actions(steps: &[DisplayStep], chapter_start_ms: u64) -> Vec<DisplayAction> {
    let mut at = chapter_start_ms;
    let mut actions = Vec::new();
    for step in steps {
        at = at.saturating_add(step.duration_ms());
        actions.push(DisplayAction {
            at_ms: at,
            kind: step.kind,
            file: step.file.clone(),
            text: step.text.clone(),
        });
    }
    actions
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, content: &str) -> CodeFile {
        CodeFile::new(path, content)
    }

    #[test]
    fn profiles_reduce_to_their_true_aspect_ratio() {
        assert_eq!(CourseProfile::hd1080p60().aspect_ratio(), (16, 9));
        assert_eq!(CourseProfile::native1600p60().aspect_ratio(), (8, 5));
        assert_eq!(CourseProfile::hd1080p60().media_spec(5).width, 1920);
        assert_eq!(CourseProfile::native1600p60().media_spec(1).height, 1600);
    }

    #[test]
    fn a_stretched_frame_is_rejected_even_at_the_right_resolution() {
        let profile = CourseProfile::native1600p60();
        let mut info = MediaInfo {
            codec: "h264".to_string(),
            width: 2560,
            height: 1600,
            fps_num: 60,
            fps_den: 1,
            duration_ms: 1_000,
            nb_frames: 60,
            has_audio: true,
        };
        assert!(profile.require_matches(&info).is_ok());
        info.width = 1920;
        info.height = 1200;
        assert!(matches!(
            profile.require_matches(&info),
            Err(CourseError::ProfileMismatch(_))
        ));
    }

    #[test]
    fn snapshots_hash_ordered_files() {
        let a = CodeSnapshot::new("before", vec![file("a.rs", "a")]);
        let b = CodeSnapshot::new("before", vec![file("a.rs", "b")]);
        assert_ne!(a.sha256, b.sha256);
        assert_eq!(a.sha256.len(), 64);
    }

    #[test]
    fn intentional_failure_only_accepts_a_nonzero_exit() {
        let expected = ExpectedTestResult::intentional_failure("cmd", "explain the bug");
        assert!(expected.evaluate(1).is_ok());
        assert!(expected.evaluate(0).is_err());
        assert!(ExpectedTestResult::passing("cmd").evaluate(0).is_ok());
    }
}
