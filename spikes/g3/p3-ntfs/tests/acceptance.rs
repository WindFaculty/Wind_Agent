//! PoC P3 acceptance checks C1..C6. Windows-only (uses Win32 sharing modes).

#![cfg(windows)]

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use wa_poc_p3_ntfs::{ChangeSet, Error, Op, Workspace, journal_state, sha256_hex};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_READONLY,
    UnmapViewOfFile,
};

const BOM: &[u8] = b"\xEF\xBB\xBF";

fn test_root(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join(".testtmp")
        .join(format!("{name}-{}-{nanos}", std::process::id()));
    if root.exists() {
        fs::remove_dir_all(&root).unwrap();
    }
    fs::create_dir_all(&root).unwrap();
    root
}

fn write(root: &Path, name: &str, bytes: &[u8]) {
    fs::write(root.join(name), bytes).unwrap();
}

fn read(root: &Path, name: &str) -> Vec<u8> {
    fs::read(root.join(name)).unwrap()
}

fn edit(name: &str, base: &[u8], new: &[u8]) -> Op {
    Op::Edit {
        path: PathBuf::from(name),
        base_sha256: sha256_hex(base),
        new_bytes: new.to_vec(),
    }
}

fn replaced_bytes(source: &[u8], needle: &[u8], replacement: &[u8]) -> Vec<u8> {
    let at = source
        .windows(needle.len())
        .position(|window| window == needle)
        .unwrap_or_else(|| panic!("needle {:?} not found", String::from_utf8_lossy(needle)));
    let mut out = Vec::with_capacity(source.len() - needle.len() + replacement.len());
    out.extend_from_slice(&source[..at]);
    out.extend_from_slice(replacement);
    out.extend_from_slice(&source[at + needle.len()..]);
    out
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, out);
        } else {
            out.push(path);
        }
    }
}

fn temp_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    walk(root, &mut files);
    files
        .into_iter()
        .filter(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().contains(".wa-tmp-"))
                .unwrap_or(false)
        })
        .collect()
}

fn assert_no_temps(root: &Path) {
    let leftovers = temp_files(root);
    assert!(
        leftovers.is_empty(),
        "temp files left behind: {leftovers:?}"
    );
}

#[test]
fn c1_commit_three_edits_create_rename_preserves_bytes() {
    let root = test_root("c1");

    let edit1 = b"alpha\r\nbeta\r\ngamma\r\n".to_vec();
    let edit1_new = replaced_bytes(&edit1, b"beta", b"BETA");

    let mut edit2 = BOM.to_vec();
    edit2.extend_from_slice(b"line one\r\nline two\r\nline three\r\n");
    let edit2_new = replaced_bytes(&edit2, b"line two", b"line 2 changed");

    let edit3 = b"third file, no trailing newline".to_vec();
    let edit3_new = replaced_bytes(&edit3, b"third", b"changed");

    let created = b"created line one\r\ncreated line two\r\n".to_vec();
    let rename_old = b"rename me\r\n".to_vec();

    let mut untouched = BOM.to_vec();
    untouched.extend_from_slice(b"untouched line one\r\nuntouched line two\r\n");

    write(&root, "edit1.txt", &edit1);
    write(&root, "edit2.txt", &edit2);
    write(&root, "edit3.txt", &edit3);
    write(&root, "rename.txt", &rename_old);
    write(&root, "untouched.txt", &untouched);

    let changeset = ChangeSet {
        ops: vec![
            edit("edit1.txt", &edit1, &edit1_new),
            edit("edit2.txt", &edit2, &edit2_new),
            edit("edit3.txt", &edit3, &edit3_new),
            Op::Create {
                path: PathBuf::from("created.txt"),
                new_bytes: created.clone(),
            },
            Op::Rename {
                from: PathBuf::from("rename.txt"),
                to: PathBuf::from("renamed.txt"),
                base_sha256: sha256_hex(&rename_old),
            },
        ],
    };

    let report = Workspace::new(&root).commit(&changeset).expect("commit");
    assert_eq!(report.steps, 5);

    assert_eq!(read(&root, "edit1.txt"), edit1_new);
    assert_eq!(read(&root, "edit2.txt"), edit2_new);
    assert_eq!(read(&root, "edit3.txt"), edit3_new);
    assert_eq!(read(&root, "created.txt"), created);
    assert!(!root.join("rename.txt").exists());
    assert_eq!(read(&root, "renamed.txt"), rename_old);
    assert_eq!(read(&root, "untouched.txt"), untouched);

    // BOM + CRLF evidence on the edited file and on the untouched bystander.
    let after = read(&root, "edit2.txt");
    assert!(after.starts_with(BOM), "UTF-8 BOM lost");
    for (index, byte) in after.iter().enumerate() {
        if *byte == b'\n' {
            assert!(
                index > 0 && after[index - 1] == b'\r',
                "lone LF at offset {index}"
            );
        }
    }
    assert_eq!(&after[..3], BOM);
    let text = std::str::from_utf8(&after[3..]).unwrap();
    let lines: Vec<&str> = text.split("\r\n").collect();
    assert_eq!(lines[0], "line one");
    assert_eq!(lines[1], "line 2 changed");
    assert_eq!(lines[2], "line three");

    let bystander = read(&root, "untouched.txt");
    assert_eq!(bystander, untouched);
    assert_eq!(journal_state(&root).as_deref(), Some("committed"));
    assert_no_temps(&root);
}

#[test]
fn c2_base_hash_mismatch_writes_nothing() {
    let root = test_root("c2");
    let a = b"file a original\r\n".to_vec();
    let b = b"file b original\r\n".to_vec();
    let c = b"file c original\r\n".to_vec();
    write(&root, "a.txt", &a);
    write(&root, "b.txt", &b);
    write(&root, "c.txt", &c);

    let changeset = ChangeSet {
        ops: vec![
            edit("a.txt", &a, b"file a new\r\n"),
            Op::Edit {
                path: PathBuf::from("b.txt"),
                base_sha256: "0".repeat(64),
                new_bytes: b"file b new\r\n".to_vec(),
            },
            edit("c.txt", &c, b"file c new\r\n"),
            Op::Create {
                path: PathBuf::from("created.txt"),
                new_bytes: b"created\r\n".to_vec(),
            },
        ],
    };

    let error = Workspace::new(&root).commit(&changeset).unwrap_err();
    match &error {
        Error::Validation(message) => {
            assert!(
                message.contains("base hash mismatch for b.txt"),
                "unexpected message: {message}"
            );
        }
        other => panic!("expected validation error, got {other:?}"),
    }

    assert_eq!(read(&root, "a.txt"), a);
    assert_eq!(read(&root, "b.txt"), b);
    assert_eq!(read(&root, "c.txt"), c);
    assert!(!root.join("created.txt").exists());
    assert!(!root.join(".wa-journal.json").exists());
    assert!(!root.join("store").exists());
    assert_eq!(journal_state(&root), None);
    assert_no_temps(&root);
}

#[test]
fn c3_injected_failure_after_step_2_rolls_back() {
    let root = test_root("c3");
    let originals: Vec<Vec<u8>> = (0..4)
        .map(|i| format!("original file {i}\r\nsecond line\r\n").into_bytes())
        .collect();
    for (i, bytes) in originals.iter().enumerate() {
        write(&root, &format!("f{i}.txt"), bytes);
    }

    let ops = originals
        .iter()
        .enumerate()
        .map(|(i, bytes)| {
            let mut new = bytes.clone();
            new.extend_from_slice(b"modified\r\n");
            edit(&format!("f{i}.txt"), bytes, &new)
        })
        .collect();
    let changeset = ChangeSet { ops };

    let result = Workspace::new(&root).commit_with_hook(&changeset, |index| {
        if index == 1 {
            Err("injected failure after step 2 of 4".to_string())
        } else {
            Ok(())
        }
    });

    let failure = match result {
        Err(Error::Commit(failure)) => failure,
        other => panic!("expected commit failure, got {other:?}"),
    };
    assert_eq!(failure.step, Some(1));
    assert_eq!(failure.os_code, None);
    assert!(
        failure.rolled_back,
        "rollback errors: {:?}",
        failure.rollback_errors
    );
    assert!(failure.rollback_errors.is_empty());
    assert!(failure.message.contains("injected failure"));

    for (i, bytes) in originals.iter().enumerate() {
        assert_eq!(
            &read(&root, &format!("f{i}.txt")),
            bytes,
            "f{i} not restored"
        );
    }
    assert_eq!(journal_state(&root).as_deref(), Some("rolled-back"));
    assert_no_temps(&root);

    println!(
        "C3 injected at step 2/4: os_code={:?} rolled_back={} errors={:?}",
        failure.os_code, failure.rolled_back, failure.rollback_errors
    );
}

#[test]
fn c4_process_exit_after_step_2_then_recovery() {
    let root = test_root("c4");
    let originals: Vec<Vec<u8>> = (0..4)
        .map(|i| format!("crash original {i}\r\nsecond line\r\n").into_bytes())
        .collect();
    for (i, bytes) in originals.iter().enumerate() {
        write(&root, &format!("f{i}.txt"), bytes);
    }

    let output = Command::new(env!("CARGO_BIN_EXE_wa_crash"))
        .arg(&root)
        .arg("2")
        .output()
        .expect("spawn crash child");
    assert_eq!(
        output.status.code(),
        Some(99),
        "child did not crash as expected; stdout={:?} stderr={:?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        journal_state(&root).as_deref(),
        Some("committing"),
        "journal should be mid-commit after the crash"
    );

    // Crash happened after step 2's replacement but before its journal mark;
    // step 1 is marked done. Recovery must still restore both.
    let report = Workspace::new(&root)
        .recover()
        .expect("recover")
        .expect("journal should exist");
    assert_eq!(report.journal_state, "rolled-back");
    assert!(
        report.errors.is_empty(),
        "recovery errors: {:?}",
        report.errors
    );
    assert!(
        report
            .actions
            .iter()
            .any(|action| action.contains("f0.txt")),
        "f0 not restored: {:?}",
        report.actions
    );
    assert!(
        report
            .actions
            .iter()
            .any(|action| action.contains("f1.txt")),
        "f1 not restored: {:?}",
        report.actions
    );

    for (i, bytes) in originals.iter().enumerate() {
        assert_eq!(
            &read(&root, &format!("f{i}.txt")),
            bytes,
            "f{i} not byte-identical after recovery"
        );
    }
    assert_eq!(journal_state(&root).as_deref(), Some("rolled-back"));
    assert_no_temps(&root);
    assert!(
        Workspace::new(&root).recover().unwrap().is_none(),
        "second recovery should be a no-op"
    );

    println!(
        "C4 child exit={:?}; recovery actions={:?}",
        output.status.code(),
        report.actions
    );
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LockMode {
    ShareRead,
    ShareReadWrite,
    ShareAll,
    Mapped,
}

impl LockMode {
    fn label(self) -> &'static str {
        match self {
            LockMode::ShareRead => "FILE_SHARE_READ",
            LockMode::ShareReadWrite => "FILE_SHARE_READ|WRITE",
            LockMode::ShareAll => "FILE_SHARE_READ|WRITE|DELETE",
            LockMode::Mapped => "mapped-section",
        }
    }

    fn dir_label(self) -> &'static str {
        match self {
            LockMode::ShareRead => "share-read",
            LockMode::ShareReadWrite => "share-read-write",
            LockMode::ShareAll => "share-all",
            LockMode::Mapped => "mapped",
        }
    }

    fn share_mode(self) -> u32 {
        match self {
            LockMode::ShareRead => FILE_SHARE_READ,
            LockMode::ShareReadWrite => FILE_SHARE_READ | FILE_SHARE_WRITE,
            LockMode::ShareAll | LockMode::Mapped => {
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
            }
        }
    }
}

struct HeldLock {
    _file: File,
    mapping: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    view_len: usize,
}

impl HeldLock {
    fn mapped_bytes(&self) -> &[u8] {
        if self.view.Value.is_null() {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.view.Value as *const u8, self.view_len) }
        }
    }
}

impl Drop for HeldLock {
    fn drop(&mut self) {
        unsafe {
            if !self.view.Value.is_null() {
                UnmapViewOfFile(self.view);
            }
            if !self.mapping.is_null() {
                CloseHandle(self.mapping);
            }
        }
    }
}

fn hold(path: &Path, mode: LockMode) -> HeldLock {
    let file = OpenOptions::new()
        .read(true)
        .share_mode(mode.share_mode())
        .open(path)
        .expect("open lock handle");
    let mut mapping: HANDLE = std::ptr::null_mut();
    let mut view = MEMORY_MAPPED_VIEW_ADDRESS {
        Value: std::ptr::null_mut(),
    };
    let mut view_len = 0;
    if mode == LockMode::Mapped {
        mapping = unsafe {
            CreateFileMappingW(
                file.as_raw_handle() as HANDLE,
                std::ptr::null(),
                PAGE_READONLY,
                0,
                0,
                std::ptr::null(),
            )
        };
        assert!(
            !mapping.is_null(),
            "CreateFileMappingW failed: {}",
            io::Error::last_os_error()
        );
        view = unsafe { MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0) };
        assert!(
            !view.Value.is_null(),
            "MapViewOfFile failed: {}",
            io::Error::last_os_error()
        );
        view_len = fs::metadata(path).unwrap().len() as usize;
    }
    HeldLock {
        _file: file,
        mapping,
        view,
        view_len,
    }
}

fn outcome_text(
    result: &Result<wa_poc_p3_ntfs::CommitReport, Error>,
) -> (String, bool, Option<bool>) {
    match result {
        Ok(_) => ("OK".into(), true, None),
        Err(Error::Commit(failure)) => (
            format!(
                "ERR win32={:?} message={}",
                failure.os_code, failure.message
            ),
            false,
            Some(failure.rolled_back),
        ),
        Err(other) => (format!("ERR-OTHER {other}"), false, Some(false)),
    }
}

#[test]
fn c5_locking_behaviour_replace_and_move() {
    let mut lines = Vec::new();

    for mode in [
        LockMode::ShareRead,
        LockMode::ShareReadWrite,
        LockMode::ShareAll,
        LockMode::Mapped,
    ] {
        // (1) ReplaceFileW path: two edits, second target is locked.
        let root = test_root(&format!("c5-edit-{}", mode.dir_label()));
        let orig_a = b"orig A\r\n".to_vec();
        let orig_b = b"orig B\r\n".to_vec();
        write(&root, "a.txt", &orig_a);
        write(&root, "b.txt", &orig_b);
        let held = hold(&root.join("b.txt"), mode);
        let changeset = ChangeSet {
            ops: vec![
                edit("a.txt", &orig_a, b"new A\r\n"),
                edit("b.txt", &orig_b, b"new B\r\n"),
            ],
        };
        let result = Workspace::new(&root).commit(&changeset);
        let (result_text, succeeded, rolled_back) = outcome_text(&result);
        let mapped_old = if mode == LockMode::Mapped {
            held.mapped_bytes() == &orig_b[..]
        } else {
            false
        };
        let a_after = read(&root, "a.txt");
        let b_after = read(&root, "b.txt");
        lines.push(format!(
            "C5 mode={:<30} op=ReplaceFileW result={} rollback_clean={:?} a_original={} b_original={} a_new={} b_new={} mapped_view_old={} journal={:?}",
            mode.label(),
            result_text,
            rolled_back,
            a_after == orig_a,
            b_after == orig_b,
            a_after == b"new A\r\n",
            b_after == b"new B\r\n",
            mapped_old,
            journal_state(&root)
        ));
        drop(held);
        assert_no_temps(&root);
        let state = journal_state(&root).unwrap();
        assert!(
            ["committed", "rolled-back", "rollback-failed"].contains(&state.as_str()),
            "unexpected journal state {state}"
        );
        if !succeeded && rolled_back == Some(true) {
            assert_eq!(a_after, orig_a, "clean rollback must restore a.txt");
            assert_eq!(b_after, orig_b, "clean rollback must restore b.txt");
        }

        // (2) MoveFileExW path: rename a->a2 succeeds, rename r->r2 is locked.
        let root = test_root(&format!("c5-rename-{}", mode.dir_label()));
        let orig_a = b"orig A\r\n".to_vec();
        let orig_r = b"orig R\r\n".to_vec();
        write(&root, "a.txt", &orig_a);
        write(&root, "r.txt", &orig_r);
        let held = hold(&root.join("r.txt"), mode);
        let changeset = ChangeSet {
            ops: vec![
                Op::Rename {
                    from: PathBuf::from("a.txt"),
                    to: PathBuf::from("a2.txt"),
                    base_sha256: sha256_hex(&orig_a),
                },
                Op::Rename {
                    from: PathBuf::from("r.txt"),
                    to: PathBuf::from("r2.txt"),
                    base_sha256: sha256_hex(&orig_r),
                },
            ],
        };
        let result = Workspace::new(&root).commit(&changeset);
        let (result_text, succeeded, rolled_back) = outcome_text(&result);
        let a_orig = fs::read(root.join("a.txt")).ok();
        let a2 = fs::read(root.join("a2.txt")).ok();
        let r_orig = fs::read(root.join("r.txt")).ok();
        let r2 = fs::read(root.join("r2.txt")).ok();
        lines.push(format!(
            "C5 mode={:<30} op=MoveFileExW  result={} rollback_clean={:?} a_original={} a2_exists={} r_original={} r2_exists={} journal={:?}",
            mode.label(),
            result_text,
            rolled_back,
            a_orig.as_deref() == Some(&orig_a[..]),
            a2.is_some(),
            r_orig.as_deref() == Some(&orig_r[..]),
            r2.is_some(),
            journal_state(&root)
        ));
        drop(held);
        assert_no_temps(&root);
        if !succeeded && rolled_back == Some(true) {
            assert_eq!(a_orig.as_deref(), Some(&orig_a[..]), "a.txt not restored");
            assert!(a2.is_none(), "a2.txt left behind after rollback");
            assert_eq!(
                r_orig.as_deref(),
                Some(&orig_r[..]),
                "r.txt not byte-identical"
            );
            assert!(r2.is_none(), "r2.txt should not exist");
        }
    }

    for line in &lines {
        println!("{line}");
    }
    assert_eq!(lines.len(), 8);
}

#[test]
fn delete_commit_and_create_delete_rollback() {
    let root = test_root("delete");
    let doomed = b"doomed content\r\n".to_vec();
    let keep = b"keep content\r\n".to_vec();
    write(&root, "doomed.txt", &doomed);
    write(&root, "keep.txt", &keep);

    // Successful delete commit.
    let first = ChangeSet {
        ops: vec![Op::Delete {
            path: PathBuf::from("doomed.txt"),
            base_sha256: sha256_hex(&doomed),
        }],
    };
    Workspace::new(&root).commit(&first).expect("delete commit");
    assert!(!root.join("doomed.txt").exists());
    assert_eq!(journal_state(&root).as_deref(), Some("committed"));

    // Failure after create+delete+edit were applied: rollback must remove the
    // created file, restore the deleted file, and restore the edit.
    let keep2 = read(&root, "keep.txt");
    let mut changed = keep2.clone();
    changed.extend_from_slice(b"changed\r\n");
    let second = ChangeSet {
        ops: vec![
            Op::Create {
                path: PathBuf::from("fresh.txt"),
                new_bytes: b"fresh\r\n".to_vec(),
            },
            Op::Delete {
                path: PathBuf::from("keep.txt"),
                base_sha256: sha256_hex(&keep2),
            },
            edit("other.txt", b"other content\r\n", b"other changed\r\n"),
        ],
    };
    write(&root, "other.txt", b"other content\r\n");
    let result = Workspace::new(&root).commit_with_hook(&second, |index| {
        if index == 2 {
            Err("fail after create+delete+edit".to_string())
        } else {
            Ok(())
        }
    });
    let failure = match result {
        Err(Error::Commit(failure)) => failure,
        other => panic!("expected commit failure, got {other:?}"),
    };
    assert!(failure.rolled_back, "{:?}", failure.rollback_errors);
    assert!(!root.join("fresh.txt").exists(), "created file not removed");
    assert_eq!(read(&root, "keep.txt"), keep2, "deleted file not restored");
    assert_eq!(
        read(&root, "other.txt"),
        b"other content\r\n",
        "edit not restored"
    );
    assert_eq!(journal_state(&root).as_deref(), Some("rolled-back"));
    assert_no_temps(&root);
}

#[test]
fn c6_timing_50_files_20kb() {
    const FILES: usize = 50;
    const SIZE: usize = 20 * 1024;
    const ROUNDS: usize = 5;
    let root = test_root("c6");

    let mut times = Vec::new();
    for round in 0..ROUNDS {
        let mut bases = Vec::with_capacity(FILES);
        for i in 0..FILES {
            let mut base = vec![b'a' + (i % 26) as u8; SIZE];
            let header = format!("file {i:02} round {round:02} base\n");
            base[..header.len()].copy_from_slice(header.as_bytes());
            fs::write(root.join(format!("f{i:02}.dat")), &base).unwrap();
            bases.push(base);
        }

        let mut ops = Vec::new();
        let mut expected = Vec::new();
        for (i, base) in bases.iter().enumerate() {
            let mut new = base.clone();
            for (j, byte) in new.iter_mut().enumerate() {
                *byte = byte.wrapping_add(1 + (j % 7) as u8 + round as u8);
            }
            expected.push(new.clone());
            ops.push(edit(&format!("f{i:02}.dat"), base, &new));
        }
        let changeset = ChangeSet { ops };

        let started = Instant::now();
        let report = Workspace::new(&root)
            .commit(&changeset)
            .unwrap_or_else(|e| panic!("round {round} commit failed: {e}"));
        let elapsed = started.elapsed();
        assert_eq!(report.steps, FILES);
        for (i, bytes) in expected.iter().enumerate() {
            assert_eq!(
                &read(&root, &format!("f{i:02}.dat")),
                bytes,
                "round {round} file {i} bytes wrong"
            );
        }
        times.push(elapsed.as_secs_f64() * 1000.0);
        println!(
            "C6 round={round} files={FILES} bytes_per_file={SIZE} total_bytes={} elapsed_ms={:.3}",
            FILES * SIZE,
            times.last().unwrap()
        );
    }

    let mut sorted = times.clone();
    sorted.sort_by(f64::total_cmp);
    let median = sorted[sorted.len() / 2];
    println!(
        "C6 rounds_ms={:?} median_ms={:.3}",
        times.iter().map(|t| format!("{t:.3}")).collect::<Vec<_>>(),
        median
    );
    assert_no_temps(&root);
    assert_eq!(journal_state(&root).as_deref(), Some("committed"));
}
