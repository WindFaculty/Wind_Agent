#![cfg(windows)]

mod common;

use std::fs;
use std::process::Command;

use common::fixture;
use windagent_workspace::{
    BinaryRead, Eol, OutsideApproval, PathError, ReadResult, TextEncoding, list_tree, read_text,
};
use windagent_workspace_api::TreeEntryKind;

#[test]
fn tc_m1_001_open_list_tree_and_read() {
    let fixture = fixture();
    fixture.write("a.txt", "alpha\nbeta\n");
    fixture.write("src/lib.rs", "pub fn main() {}\n");
    fixture.write("cert.pem", "secret\n");
    fixture.write(".gitignore", "ignored.txt\n");
    fixture.write("ignored.txt", "ignored\n");
    fixture.write(".hidden", "hidden\n");
    fixture.write(".windagent/session.jsonl", "{}\n");

    let root = fixture.resolve("");
    let entries = list_tree(&fixture.workspace, &root, 3, false).expect("list tree");
    let paths: Vec<&str> = entries.iter().map(|entry| entry.path.as_str()).collect();
    assert!(paths.contains(&"a.txt"));
    assert!(paths.contains(&"src/lib.rs"));
    assert!(paths.contains(&"cert.pem"));
    assert!(!paths.contains(&"ignored.txt"));
    assert!(!paths.contains(&".hidden"));
    assert!(!paths.iter().any(|path| path.starts_with(".windagent")));

    let pem = entries
        .iter()
        .find(|entry| entry.path == "cert.pem")
        .unwrap();
    assert!(pem.secret);
    assert_eq!(pem.kind, TreeEntryKind::File);

    let all = list_tree(&fixture.workspace, &root, 3, true).expect("list ignored tree");
    let ignored = all
        .iter()
        .find(|entry| entry.path == "ignored.txt")
        .unwrap();
    assert!(ignored.ignored);
    let hidden = all.iter().find(|entry| entry.path == ".hidden").unwrap();
    assert!(hidden.ignored);
    let visible = all.iter().find(|entry| entry.path == "a.txt").unwrap();
    assert!(!visible.ignored);
    assert!(!all.iter().any(|entry| entry.path.starts_with(".windagent")));
    assert!(!all.iter().any(|entry| entry.path.starts_with(".git/")));

    let shallow = list_tree(&fixture.workspace, &root, 1, false).expect("shallow tree");
    assert!(shallow.iter().all(|entry| !entry.path.contains('/')));
    assert_eq!(
        shallow
            .iter()
            .find(|entry| entry.path == "src")
            .map(|entry| entry.kind),
        Some(TreeEntryKind::Directory)
    );

    let text = fixture.read_text("a.txt");
    assert_eq!(text.text, "alpha\nbeta\n");
    assert_eq!(text.encoding, TextEncoding::Utf8);
    assert_eq!(text.eol, Eol::Lf);
    assert!(!text.bom);
    assert_eq!(text.total_lines, 2);
    assert!(!text.truncated);
    assert!(text.version.sha256.len() == 64);
    assert_eq!(text.version.size.get(), 11);
}

#[test]
fn tc_m1_001_path_escapes_are_rejected() {
    let fixture = fixture();
    fixture.write("a.txt", "alpha\n");
    let outside = fixture.outside_path("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("secret.txt"), "nope\n").unwrap();

    for escape in [r"..\..\x", r"..\outside\secret.txt"] {
        let error = windagent_workspace::resolve(&fixture.workspace, escape, None).unwrap_err();
        assert!(
            matches!(error, PathError::OutsideWorkspace { .. }),
            "{escape}: {error:?}"
        );
    }

    let absolute = outside.join("secret.txt");
    let error = windagent_workspace::resolve(
        &fixture.workspace,
        absolute.to_string_lossy().as_ref(),
        None,
    )
    .unwrap_err();
    assert!(matches!(error, PathError::OutsideWorkspace { .. }));

    for invalid in ["a:stream", "NUL", "con.txt"] {
        let error = windagent_workspace::resolve(&fixture.workspace, invalid, None).unwrap_err();
        assert!(
            matches!(error, PathError::Invalid { .. }),
            "{invalid}: {error:?}"
        );
    }
}

#[test]
fn tc_m1_001_junction_pointing_outside_is_rejected() {
    let fixture = fixture();
    let outside = fixture.outside_path("junction-target");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("secret.txt"), "nope\n").unwrap();

    let link = fixture.path("link");
    let status = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(&outside)
        .status()
        .expect("run mklink");
    assert!(status.success(), "mklink /J failed");

    let error =
        windagent_workspace::resolve(&fixture.workspace, r"link\secret.txt", None).unwrap_err();
    assert!(
        matches!(error, PathError::OutsideWorkspace { .. }),
        "{error:?}"
    );
}

#[test]
fn outside_approval_is_bound_to_one_canonical_path() {
    let fixture = fixture();
    let outside = fixture.outside_path("approved.txt");
    fs::write(&outside, "approved\n").unwrap();
    let approval = OutsideApproval::new(&outside).unwrap();
    let resolved = windagent_workspace::resolve(
        &fixture.workspace,
        outside.to_string_lossy().as_ref(),
        Some(&approval),
    )
    .unwrap();
    assert!(resolved.outside);
    assert!(resolved.display.ends_with("approved.txt"));

    let other = fixture.outside_path("other.txt");
    fs::write(&other, "other\n").unwrap();
    let error = windagent_workspace::resolve(
        &fixture.workspace,
        other.to_string_lossy().as_ref(),
        Some(&approval),
    )
    .unwrap_err();
    assert!(matches!(error, PathError::OutsideWorkspace { .. }));
}

#[test]
fn reads_detect_encodings_and_binary_files() {
    let fixture = fixture();
    fixture.write("utf8.txt", "hello\nworld\n");
    fixture.write("bom.txt", b"\xEF\xBB\xBFhello\r\n");
    let mut utf16 = vec![0xFF, 0xFE];
    for unit in "xin chào\r\n".encode_utf16() {
        utf16.extend_from_slice(&unit.to_le_bytes());
    }
    fixture.write("utf16.txt", &utf16);
    fixture.write("legacy.txt", [0xE9, b'x', b'\n']);
    fixture.write("binary.bin", b"a\x00b\x00");

    let utf8 = fixture.read_text("utf8.txt");
    assert_eq!(utf8.encoding, TextEncoding::Utf8);
    assert_eq!(utf8.eol, Eol::Lf);

    let bom = fixture.read_text("bom.txt");
    assert_eq!(bom.encoding, TextEncoding::Utf8Bom);
    assert!(bom.bom);
    assert_eq!(bom.eol, Eol::Crlf);
    assert_eq!(bom.text, "hello\r\n");

    let utf16 = fixture.read_text("utf16.txt");
    assert_eq!(utf16.encoding, TextEncoding::Utf16Le);
    assert!(utf16.bom);
    assert_eq!(utf16.text, "xin chào\r\n");

    let legacy = fixture.read_text("legacy.txt");
    assert_eq!(legacy.encoding, TextEncoding::Legacy);
    assert!(legacy.read_only);
    assert_eq!(legacy.text, "éx\n");

    let path = fixture.resolve("binary.bin");
    let binary = match read_text(&fixture.workspace, &path).unwrap() {
        ReadResult::Binary(BinaryRead { size, version }) => (size, version),
        ReadResult::Text(text) => panic!("expected binary, got {text:?}"),
    };
    assert_eq!(binary.0.get(), 4);
    assert_eq!(binary.1.size.get(), 4);
}

#[test]
fn reads_respect_line_ranges() {
    let fixture = fixture();
    fixture.write("lines.txt", "one\ntwo\nthree\nfour\n");
    let path = fixture.resolve("lines.txt");
    let result = windagent_workspace::read_text_range(&fixture.workspace, &path, Some(2), Some(2))
        .expect("read range");
    let ReadResult::Text(text) = result else {
        panic!("expected text");
    };
    assert_eq!(text.text, "two\nthree\n");
    assert_eq!(text.total_lines, 4);
    assert!(text.truncated);

    let full = windagent_workspace::read_text_range(&fixture.workspace, &path, None, Some(100))
        .expect("read full");
    let ReadResult::Text(text) = full else {
        panic!("expected text");
    };
    assert_eq!(text.text, "one\ntwo\nthree\nfour\n");
    assert!(!text.truncated);
}

#[test]
fn mixed_eol_reads_report_mixed() {
    let fixture = fixture();
    fixture.write("mixed.txt", "a\r\nb\nc\r\n");
    let text = fixture.read_text("mixed.txt");
    assert_eq!(text.eol, Eol::Mixed);
    assert_eq!(text.text, "a\r\nb\nc\r\n");
}

#[test]
fn registry_opens_several_workspaces_and_matches_case_insensitively() {
    let dir = tempfile::tempdir().unwrap();
    let profile = windagent_store::paths::ProfileRoot::new(dir.path().join("profile"));
    let registry = windagent_workspace::WorkspaceRegistry::new(profile);
    let first_root = dir.path().join("Alpha");
    let second_root = dir.path().join("Beta");
    std::fs::create_dir_all(&first_root).unwrap();
    std::fs::create_dir_all(&second_root).unwrap();

    let first = registry.open(&first_root).unwrap();
    let same = registry
        .open(first_root.to_string_lossy().to_uppercase())
        .unwrap();
    assert_eq!(first.id(), same.id());
    assert_eq!(registry.list().len(), 1);

    let second = registry.open(&second_root).unwrap();
    assert_ne!(first.id(), second.id());
    assert_eq!(registry.list().len(), 2);
    assert!(registry.get(first.id()).is_some());

    registry.close(first.id()).unwrap();
    assert!(registry.get(first.id()).is_none());
    assert!(matches!(
        registry.close(first.id()),
        Err(windagent_workspace::WorkspaceError::NotFound(_))
    ));
}

#[test]
fn grep_and_glob_follow_ignore_and_secret_rules() {
    let fixture = fixture();
    fixture.write("src/a.rs", "fn needle_one() {}\n");
    fixture.write("src/b.txt", "needle_two here\n");
    fixture.write("src/ignored.rs", "needle_three ignored\n");
    fixture.write(".gitignore", "src/ignored.rs\n");
    fixture.write("cert.pem", "needle_four secret\n");

    let result = windagent_workspace::grep(
        &fixture.workspace,
        &windagent_workspace::GrepOptions {
            pattern: "needle_",
            glob: None,
            case_insensitive: false,
            max_results: 100,
            include_secret: false,
            path_prefix: None,
        },
    )
    .unwrap();
    let mut paths: Vec<&str> = result.matches.iter().map(|hit| hit.path.as_str()).collect();
    paths.sort();
    assert_eq!(paths, vec!["src/a.rs", "src/b.txt"]);
    let lines: Vec<u64> = result.matches.iter().map(|hit| hit.line).collect();
    assert_eq!(lines, vec![1, 1]);

    let with_secret = windagent_workspace::grep(
        &fixture.workspace,
        &windagent_workspace::GrepOptions {
            pattern: "needle_",
            glob: Some("*.pem"),
            case_insensitive: false,
            max_results: 100,
            include_secret: true,
            path_prefix: None,
        },
    )
    .unwrap();
    assert_eq!(with_secret.matches.len(), 1);
    assert_eq!(with_secret.matches[0].path, "cert.pem");

    let globbed = windagent_workspace::glob(&fixture.workspace, "*.rs").unwrap();
    assert_eq!(globbed, vec!["src/a.rs".to_string()]);
}

/// Hồi quy: `path_prefix` phải áp trước khi đếm về phía `max_results`.
/// Thư mục `a/` có 50 dòng khớp, `b/sub/x.txt` có đúng 1; tìm trong `b/sub`
/// với hạn mức 10 vẫn phải thấy dòng khớp đó và không bị cắt.
#[test]
fn grep_path_prefix_applies_before_max_results() {
    let fixture = fixture();
    let mut a_lines = String::new();
    for index in 0..50 {
        a_lines.push_str(&format!("needle a{index}\n"));
    }
    fixture.write("a/many.txt", a_lines);
    fixture.write("b/sub/x.txt", "the only needle here\n");

    let result = windagent_workspace::grep(
        &fixture.workspace,
        &windagent_workspace::GrepOptions {
            pattern: "needle",
            glob: None,
            case_insensitive: false,
            max_results: 10,
            include_secret: false,
            path_prefix: Some("b/sub"),
        },
    )
    .unwrap();
    assert_eq!(result.matches.len(), 1, "{:?}", result.matches);
    assert_eq!(result.matches[0].path, "b/sub/x.txt");
    assert!(!result.truncated);

    // Không có phạm vi thì hạn mức 10 vẫn cắt ở `a/` như trước.
    let unscoped = windagent_workspace::grep(
        &fixture.workspace,
        &windagent_workspace::GrepOptions {
            pattern: "needle",
            glob: None,
            case_insensitive: false,
            max_results: 10,
            include_secret: false,
            path_prefix: None,
        },
    )
    .unwrap();
    assert_eq!(unscoped.matches.len(), 10);
    assert!(unscoped.truncated);
}
