//! Child process for the crash test: applies 4 edits, then exits(99) right
//! after the requested 1-based step has been replaced.

use std::io::Write;
use std::path::PathBuf;

use wa_poc_p3_ntfs::{ChangeSet, Op, Workspace, sha256_hex};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        eprintln!("usage: wa-crash <workspace-root> <crash-after-step-1-based>");
        std::process::exit(2);
    }
    let root = PathBuf::from(&args[1]);
    let crash_after: usize = args[2].parse().expect("numeric crash step");

    let mut ops = Vec::new();
    for i in 0..4 {
        let rel = PathBuf::from(format!("f{i}.txt"));
        let old = std::fs::read(root.join(&rel)).expect("seed file");
        let mut new_bytes = old.clone();
        new_bytes.extend_from_slice(b"-child-modified");
        ops.push(Op::Edit {
            path: rel,
            base_sha256: sha256_hex(&old),
            new_bytes,
        });
    }

    let result = Workspace::new(&root).commit_with_hook(&ChangeSet { ops }, |index| {
        if index + 1 == crash_after {
            println!("exiting(99) right after step {}", index + 1);
            let _ = std::io::stdout().flush();
            std::process::exit(99);
        }
        Ok(())
    });
    eprintln!("expected to crash, but commit returned: {result:?}");
    std::process::exit(1);
}
