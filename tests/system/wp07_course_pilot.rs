//! WP07 — Complete course pipeline gate matrix (COURSE-ACCEPT-01, AC13, AC17).
//!
//! 1. `test_course_schema_and_script_revisions` — the episode/chapter/script/
//!    snapshot schema round-trips through JSON with revisions and before/after
//!    code states;
//! 2. `test_prepare_and_rehearsal_isolated_worktree` — prepare runs the real
//!    chapter test in an isolated worktree (keeping an intentional failure) and
//!    rehearsal flags unreadable pacing before recording;
//! 3. `test_record_with_chapter_markers_and_vscode_actions` — real 1080p60 takes
//!    carry monotonic chapter markers and drive VS Code reveal/type/terminal
//!    actions;
//! 4. `test_ac17_retake_single_chapter_preserves_history_and_assembles_selected_take`
//!    — a single-chapter retake preserves the old take bytes and the master is
//!    assembled from the selected takes only;
//! 5. `test_course_export_bundle_contains_all_deliverables` — the bundle holds
//!    master MP4 + manifest + script + code snapshots + evidence and the master
//!    passes the external FFmpeg decode oracle;
//! 6. `test_ac13_native_1600p60_profile_independent_aspect` — the 2560x1600
//!    profile records and exports without stretching the aspect ratio.

use std::path::{Path, PathBuf};

use wind_capture::media::{FFmpegTool, MediaInfo, PINNED_FFMPEG_MAJOR};
use wind_integration_vscode::{Edit, FixtureVscodeBridge, Position, Range, VscodeBridge};
use wind_runtime::course::{
    sha256_hex, Chapter, ChapterKind, CodeFile, CodeSnapshot, CourseManifest, CoursePipeline,
    CourseProfile, DisplayStep, DisplayStepKind, Episode, ExpectedTestResult, ScriptLine,
    ScriptRevision,
};

fn file(path: &str, content: &str) -> CodeFile {
    CodeFile::new(path, content)
}

/// A real, worktree-scoped test command: succeeds only when `file` contains
/// `needle`. The command runs in the isolated directory, so it also proves the
/// snapshot was materialized there.
#[cfg(windows)]
fn check_file_has(file: &str, needle: &str) -> String {
    format!(
        "powershell -NoProfile -Command \"if (Select-String -Quiet -Path '{file}' -Pattern '{needle}') {{ exit 0 }} else {{ exit 1 }}\""
    )
}

#[cfg(not(windows))]
fn check_file_has(file: &str, needle: &str) -> String {
    format!("grep -q '{needle}' '{file}'")
}

#[allow(clippy::too_many_arguments)]
fn chapter(
    id: &str,
    ordinal: u32,
    kind: ChapterKind,
    title: &str,
    before: Vec<CodeFile>,
    after: Vec<CodeFile>,
    expected: ExpectedTestResult,
    steps: Vec<DisplayStep>,
) -> Chapter {
    Chapter::new(
        id,
        ordinal,
        title,
        kind,
        1,
        CodeSnapshot::new("before", before),
        CodeSnapshot::new("after", after),
        expected,
        steps,
    )
}

/// A three-chapter lesson (Intro/Setup, BugFix/Test, Coding/Feature) with a
/// deliberate failing test in the middle chapter.
fn standard_episode(now_ms: u64) -> Episode {
    let mut episode = Episode::new(
        "ep-course-01",
        "WindAgent Course Pilot",
        CourseProfile::hd1080p60(),
        now_ms,
    );

    episode.add_chapter(chapter(
        "ch-1",
        1,
        ChapterKind::IntroSetup,
        "Intro and Setup",
        vec![file("notes.txt", "intro setup ready")],
        vec![file("notes.txt", "intro setup ready\nrecorded")],
        ExpectedTestResult::passing(check_file_has("notes.txt", "intro setup ready")),
        vec![
            DisplayStep::new(
                1,
                DisplayStepKind::Reveal,
                None,
                "Welcome to the WindAgent course",
                0,
                800,
            ),
            DisplayStep::new(
                2,
                DisplayStepKind::Type,
                Some("src/main.rs".to_string()),
                "fn main() {",
                20,
                0,
            ),
        ],
    ));
    episode.add_chapter(chapter(
        "ch-2",
        2,
        ChapterKind::BugFixTest,
        "Reproduce and Fix the Bug",
        vec![file("bug.txt", "status=FIXME")],
        vec![file("bug.txt", "status=FIXED")],
        ExpectedTestResult::intentional_failure(
            check_file_has("bug.txt", "status=FIXED"),
            "the failing test is the point of the chapter",
        ),
        vec![
            DisplayStep::new(
                1,
                DisplayStepKind::Reveal,
                Some("bug.txt".to_string()),
                "The test fails because the bug is still present",
                0,
                700,
            ),
            DisplayStep::new(2, DisplayStepKind::TerminalRun, None, "cargo test", 0, 500),
        ],
    ));
    let mut coding = chapter(
        "ch-3",
        3,
        ChapterKind::CodingFeature,
        "Ship the Feature",
        vec![file("feature.txt", "feature scaffold")],
        vec![file("feature.txt", "feature complete")],
        ExpectedTestResult::passing(check_file_has("feature.txt", "feature scaffold")),
        vec![DisplayStep::new(
            1,
            DisplayStepKind::Type,
            Some("src/main.rs".to_string()),
            "fn fixed() { 1 }",
            100,
            0,
        )],
    );
    coding.script_revision = 3;
    episode.add_chapter(coding);

    episode.add_revision(ScriptRevision::new(
        "ch-1",
        1,
        "intro",
        vec![ScriptLine::new("welcome", 20, 800)],
        now_ms,
    ));
    episode.add_revision(ScriptRevision::new(
        "ch-2",
        1,
        "bugfix",
        vec![ScriptLine::new("watch the test fail", 20, 700)],
        now_ms,
    ));
    episode.add_revision(ScriptRevision::new(
        "ch-3",
        3,
        "feature",
        vec![ScriptLine::new("ship it", 100, 0)],
        now_ms,
    ));
    episode
}

fn require_pinned_oracle(tool: &FFmpegTool) {
    match tool.version_major() {
        Some(major) if major == PINNED_FFMPEG_MAJOR => {}
        other => panic!(
            "FFmpeg {other:?} is not the pinned major {PINNED_FFMPEG_MAJOR}: {}",
            tool.version()
        ),
    }
}

fn probe_and_decode(tool: &FFmpegTool, path: &Path) -> MediaInfo {
    let info = tool.probe(path).expect("ffprobe a real media file");
    let decode = tool.decode_oracle(path).expect("run the decode oracle");
    assert!(
        decode.ok(),
        "ffmpeg could not fully decode {}: {}",
        path.display(),
        decode.stderr
    );
    info
}

/// 1 — schema, script revisions and before/after snapshots round-trip.
#[test]
fn test_course_schema_and_script_revisions() {
    let episode = standard_episode(1_000);
    episode.validate().expect("a well-formed episode");

    assert_eq!(episode.chapters.len(), 3);
    assert_eq!(episode.revisions.len(), 3);
    assert_eq!(episode.chapters[0].kind, ChapterKind::IntroSetup);
    assert_eq!(episode.chapters[1].kind, ChapterKind::BugFixTest);
    assert_eq!(episode.chapters[2].kind, ChapterKind::CodingFeature);
    assert_eq!(episode.chapters[2].script_revision, 3);

    let mid = &episode.chapters[1];
    assert_ne!(mid.before.sha256, mid.after.sha256);
    assert_eq!(mid.before.file("bug.txt").unwrap().content, "status=FIXME");
    assert_eq!(mid.after.file("bug.txt").unwrap().content, "status=FIXED");
    assert!(mid.expected_test.intentional());
    assert!(mid.expected_test.rationale.is_some());

    let json = episode.to_json().unwrap();
    let decoded: Episode = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, episode, "the episode must round-trip through JSON");

    assert_eq!(CourseProfile::hd1080p60().aspect_ratio(), (16, 9));
    assert_eq!(CourseProfile::native1600p60().aspect_ratio(), (8, 5));
}

/// 2 — prepare runs real tests in an isolated worktree; rehearsal flags pacing.
#[test]
fn test_prepare_and_rehearsal_isolated_worktree() {
    let dir = tempfile::tempdir().unwrap();
    let mut pipeline = CoursePipeline::open(dir.path(), standard_episode(0)).unwrap();

    let prepare = pipeline.prepare().unwrap();
    assert_eq!(prepare.chapters.len(), 3);
    assert_eq!(prepare.chapters[0].exit_code, 0);
    assert!(prepare.chapters[1].intentional_failure);
    assert_ne!(
        prepare.chapters[1].exit_code, 0,
        "the deliberate failure is kept on camera"
    );
    assert_eq!(prepare.chapters[2].exit_code, 0);

    // Every chapter ran in its own isolated worktree holding exactly the
    // "before" snapshot.
    for chapter in &prepare.chapters {
        let worktree = Path::new(&chapter.worktree);
        assert!(worktree.is_dir(), "worktree {} exists", worktree.display());
    }
    let intro_notes = Path::new(&prepare.chapters[0].worktree).join("notes.txt");
    assert_eq!(
        std::fs::read_to_string(&intro_notes).unwrap(),
        "intro setup ready"
    );
    assert!(
        !Path::new(&prepare.worktree_root)
            .join("ch-1")
            .join("after")
            .exists(),
        "prepare only materializes the before state"
    );
    assert!(Path::new(&prepare.outline_path).exists());
    assert!(Path::new(&prepare.draft_script_path).exists());

    let rehearsal = pipeline.rehearsal().unwrap();
    assert_eq!(rehearsal.chapters.len(), 3);
    assert!(
        !rehearsal.chapters[0].needs_revision,
        "paced chapter 1 must pass: {:?}",
        rehearsal.chapters[0].issues
    );
    assert!(
        rehearsal.chapters[2].needs_revision,
        "the blur-fast typing on chapter 3 must be flagged"
    );
    assert!(rehearsal.chapters[2].max_typing_cps > 40);
    assert_eq!(
        rehearsal.total_duration_ms,
        rehearsal
            .chapters
            .iter()
            .map(|chapter| chapter.estimated_duration_ms)
            .sum::<u64>()
    );
}

/// 3 — real recordings carry monotonic markers and drive VS Code actions.
#[test]
fn test_record_with_chapter_markers_and_vscode_actions() {
    let tool = FFmpegTool::discover().expect("FFmpeg 8.1.2 must be installed");
    require_pinned_oracle(&tool);
    let dir = tempfile::tempdir().unwrap();
    let mut pipeline = CoursePipeline::open(dir.path(), standard_episode(0)).unwrap();
    let mut bridge = FixtureVscodeBridge::seed(pipeline.root().to_path_buf());

    let mut markers = Vec::new();
    let mut previous_end = 0u64;
    let mut type_actions = 0usize;
    let mut terminal_actions = 0usize;

    for chapter_id in ["ch-1", "ch-2", "ch-3"] {
        let report = pipeline.record_chapter(chapter_id, 0).unwrap();
        assert!(
            report.marker.start_ms >= previous_end,
            "chapter markers are monotonic"
        );
        previous_end = report.marker.end_ms;
        assert_eq!(report.marker.chapter_id, chapter_id);
        assert_eq!(report.take.revision, 1);

        let mut previous_at = report.marker.start_ms;
        for action in &report.actions {
            assert!(
                action.at_ms >= previous_at,
                "action timestamps are monotonic"
            );
            assert!(action.at_ms <= report.marker.end_ms + 1);
            previous_at = action.at_ms;
            match action.kind {
                DisplayStepKind::Type => {
                    type_actions += 1;
                    let before = bridge.open_file("src/main.rs").unwrap();
                    let edits = [Edit {
                        range: Range::new(Position::new(0, 0), Position::new(0, 0)),
                        new_text: action.text.clone(),
                    }];
                    bridge
                        .apply_edits("src/main.rs", &edits, &before.version())
                        .unwrap();
                }
                DisplayStepKind::TerminalRun => {
                    terminal_actions += 1;
                    let result = bridge.run_terminal_command(&action.text).unwrap();
                    assert_eq!(result.exit_code, 0);
                }
                _ => {}
            }
        }

        let take_path = PathBuf::from(&report.take.video_segment_path);
        assert!(take_path.exists(), "{} exists", take_path.display());
        assert_eq!(report.take.sha256.len(), 64);
        assert!(report.take.frame_count > 0);
        let info = probe_and_decode(&tool, &take_path);
        pipeline.profile().require_matches(&info).unwrap();
        assert_eq!((info.width, info.height), (1920, 1080));
        markers.push(report.marker);
    }

    assert_eq!(markers.len(), 3);
    assert_eq!(bridge.applied_edits(), type_actions);
    assert!(type_actions >= 2, "the typed steps reached the editor");
    assert_eq!(bridge.terminal_runs().len(), terminal_actions);
    assert!(terminal_actions >= 1);
    assert!(
        !bridge.terminal_runs().is_empty(),
        "the real terminal step ran in the bridge"
    );
}

/// 4 (AC17) — retaking one chapter preserves history and assembles selection.
#[test]
fn test_ac17_retake_single_chapter_preserves_history_and_assembles_selected_take() {
    let tool = FFmpegTool::discover().expect("FFmpeg 8.1.2 must be installed");
    require_pinned_oracle(&tool);
    let dir = tempfile::tempdir().unwrap();
    let mut pipeline = CoursePipeline::open(dir.path(), standard_episode(0)).unwrap();

    for chapter_id in ["ch-1", "ch-2", "ch-3"] {
        pipeline.record_chapter(chapter_id, 0).unwrap();
    }

    let first_take = pipeline
        .episode()
        .chapter("ch-2")
        .unwrap()
        .take("ch-2-take-1")
        .expect("take 1 exists")
        .clone();
    let first_path = PathBuf::from(&first_take.video_segment_path);
    let first_bytes = std::fs::read(&first_path).unwrap();

    // Pause and rewrite only chapter 2's script, then retake just that chapter.
    let rewritten = pipeline.rewrite_script("ch-2", 5_000).unwrap();
    assert_eq!(rewritten.revision, 2);

    // Make the new take meaningfully longer so the assembly is distinguishable.
    let chapter_two_index = pipeline.episode().chapter_index("ch-2").unwrap();
    pipeline.episode_mut().chapters[chapter_two_index]
        .display_steps
        .push(DisplayStep::new(
            3,
            DisplayStepKind::Reveal,
            Some("bug.txt".to_string()),
            "ship the fix",
            0,
            1_000,
        ));

    let retake = pipeline.retake_chapter("ch-2", 6_000).unwrap();
    assert!(retake.retake);
    assert_eq!(retake.take.take_id, "ch-2-take-2");
    assert_eq!(retake.take.revision, 2);

    // The old take is byte-identical and still on disk; both takes are in the
    // manifest and the retake is selected.
    let chapter_two = pipeline.episode().chapter("ch-2").unwrap();
    assert_eq!(chapter_two.takes.len(), 2);
    assert_eq!(chapter_two.takes[0].take_id, "ch-2-take-1");
    assert_eq!(chapter_two.takes[1].take_id, "ch-2-take-2");
    assert_eq!(chapter_two.selected_take.as_deref(), Some("ch-2-take-2"));
    assert!(first_path.exists(), "take 1 media is never deleted");
    assert_eq!(
        sha256_hex(&first_bytes),
        first_take.sha256,
        "take 1 is intact"
    );
    assert_ne!(retake.take.sha256, first_take.sha256);
    assert!(retake.take.duration_ms > first_take.duration_ms);

    // No other chapter was re-recorded.
    for chapter_id in ["ch-1", "ch-3"] {
        assert_eq!(
            pipeline.episode().chapter(chapter_id).unwrap().takes.len(),
            1
        );
    }

    // Explicitly select take 2 for chapter 2 and assemble the master.
    pipeline.select_take("ch-2", "ch-2-take-2").unwrap();
    let export = pipeline.export_deliverables(7_000).unwrap();

    let selected_chapters: Vec<&str> = export
        .selected
        .iter()
        .map(|take| take.chapter_id.as_str())
        .collect();
    assert_eq!(selected_chapters, ["ch-1", "ch-2", "ch-3"]);
    let chapter_two_entry = export
        .manifest
        .chapters
        .iter()
        .find(|entry| entry.chapter_id == "ch-2")
        .unwrap();
    assert_eq!(chapter_two_entry.selected_take, "ch-2-take-2");
    assert_eq!(
        chapter_two_entry.all_take_ids,
        vec!["ch-2-take-1".to_string(), "ch-2-take-2".to_string()]
    );

    // The master reflects the longer selected take (2s + 3s + 1s ~= 6s), not the
    // original 5 second assembly.
    assert!(
        export.master_info.duration_ms >= 5_500,
        "master must use take 2: {} ms",
        export.master_info.duration_ms
    );
    assert!(export.decode.ok());
    let info = probe_and_decode(&tool, &export.master_path);
    assert_eq!(info.codec, "h264");
}

/// 5 — the export bundle carries every deliverable and decodes externally.
#[test]
fn test_course_export_bundle_contains_all_deliverables() {
    let tool = FFmpegTool::discover().expect("FFmpeg 8.1.2 must be installed");
    require_pinned_oracle(&tool);
    let dir = tempfile::tempdir().unwrap();
    let mut pipeline = CoursePipeline::open(dir.path(), standard_episode(0)).unwrap();
    pipeline.prepare().unwrap();
    for chapter_id in ["ch-1", "ch-2", "ch-3"] {
        pipeline.record_chapter(chapter_id, 0).unwrap();
    }

    let export = pipeline.export_deliverables(9_000).unwrap();
    let bundle = &export.bundle_dir;

    assert!(bundle.join("master.mp4").is_file());
    assert!(bundle.join("manifest.json").is_file());
    assert!(bundle.join("scripts.json").is_file());
    assert!(bundle.join("episode.json").is_file());
    assert!(bundle.join("evidence").join("test_evidence.json").is_file());
    assert!(bundle
        .join("code")
        .join("ch-2")
        .join("before")
        .join("bug.txt")
        .is_file());
    assert!(bundle
        .join("code")
        .join("ch-2")
        .join("after")
        .join("bug.txt")
        .is_file());

    // The manifest is a real, parseable artifact listing all three chapters.
    let manifest_text = std::fs::read_to_string(bundle.join("manifest.json")).unwrap();
    let manifest: CourseManifest = serde_json::from_str(&manifest_text).unwrap();
    assert_eq!(manifest.chapters.len(), 3);
    assert_eq!(manifest.chapters[0].before_sha256.len(), 64);
    assert!(manifest.chapters[1].intentional_failure);
    assert!(manifest
        .bundle_files
        .iter()
        .any(|entry| entry == "master.mp4"));
    assert_eq!(manifest.master_sha256, export.master_sha256);

    // The master is verified by the external oracle, not by our own muxer.
    pipeline
        .profile()
        .require_matches(&export.master_info)
        .unwrap();
    assert_eq!(export.decode.exit_code, 0);
    let info = probe_and_decode(&tool, &export.master_path);
    assert_eq!((info.width, info.height), (1920, 1080));
    assert_eq!((info.fps_num, info.fps_den), (60, 1));
    assert!(info.duration_ms >= 4_000);
}

/// 6 (AC13) — the 2560x1600@60 profile records and exports unstretched.
#[test]
fn test_ac13_native_1600p60_profile_independent_aspect() {
    let tool = FFmpegTool::discover().expect("FFmpeg 8.1.2 must be installed");
    require_pinned_oracle(&tool);

    let mut episode = Episode::new(
        "ep-native",
        "Native Display Course",
        CourseProfile::native1600p60(),
        0,
    );
    episode.add_chapter(chapter(
        "ch-native",
        1,
        ChapterKind::IntroSetup,
        "Native profile intro",
        vec![file("notes.txt", "native profile ready")],
        vec![file("notes.txt", "native profile done")],
        ExpectedTestResult::passing(check_file_has("notes.txt", "native profile ready")),
        vec![DisplayStep::new(
            1,
            DisplayStepKind::Reveal,
            None,
            "2560x1600 native display",
            0,
            1_000,
        )],
    ));
    episode.add_revision(ScriptRevision::new(
        "ch-native",
        1,
        "native",
        vec![ScriptLine::new("native", 20, 1_000)],
        0,
    ));

    let dir = tempfile::tempdir().unwrap();
    let mut pipeline = CoursePipeline::open(dir.path(), episode).unwrap();
    assert_eq!(pipeline.profile().aspect_ratio(), (8, 5));
    assert_ne!(pipeline.profile().aspect_ratio(), (16, 9));

    let report = pipeline.record_chapter("ch-native", 0).unwrap();
    let take_path = PathBuf::from(&report.take.video_segment_path);
    let take_info = probe_and_decode(&tool, &take_path);
    pipeline.profile().require_matches(&take_info).unwrap();
    assert_eq!((take_info.width, take_info.height), (2560, 1600));
    assert_eq!((take_info.fps_num, take_info.fps_den), (60, 1));

    let export = pipeline.export_deliverables(1_000).unwrap();
    let master_info = probe_and_decode(&tool, &export.master_path);
    pipeline.profile().require_matches(&master_info).unwrap();
    assert_eq!((master_info.width, master_info.height), (2560, 1600));
    assert_eq!(master_info.codec, "h264");
    assert!(export.decode.ok());
}
