//! Process-tree helper for the P03 broker acceptance (test tooling only).
//!
//! `--parent <pid-file>` spawns a long-lived child copy of itself (`--child`),
//! writes the child pid to `<pid-file>` and then sleeps. The broker's Job
//! Object timeout must terminate the whole tree, so the acceptance can assert
//! the child did not survive without depending on a shell or an optional
//! interpreter being installed.

use std::io::Write;
use std::process::Command;

fn main() {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--child") => {
            std::thread::sleep(std::time::Duration::from_secs(120));
        }
        Some("--parent") => {
            let pid_file = args.next().expect("parent requires a pid file path");
            let exe = std::env::current_exe().expect("current executable");
            let child = Command::new(exe)
                .arg("--child")
                .spawn()
                .expect("spawn the child process");
            let mut file = std::fs::File::create(&pid_file).expect("create the pid file");
            write!(file, "{}", child.id()).expect("write the child pid");
            let _ = file.flush();
            // Keep the child handle alive for the whole sleep; the Job Object
            // owns it, so no explicit kill is needed here.
            let _child = child;
            std::thread::sleep(std::time::Duration::from_secs(120));
        }
        _ => {
            eprintln!("usage: wind-tree-helper --parent <pid-file> | --child");
            std::process::exit(2);
        }
    }
}
