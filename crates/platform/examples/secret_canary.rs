//! Secret canary for the M1 acceptance harness (TC-M1-018 complement).
//!
//! Reads the Dev-provider keys (the two model providers of M1 plus the M2
//! search keys) through the platform crate and counts how many times each
//! value appears in the given files/directories. Values are never printed or
//! written anywhere; only counts are reported. A key that is not stored is
//! reported as absent and skipped.
//!
//! Usage:
//!   cargo run -p windagent-platform --example secret_canary -- \
//!     [--profile dev|production] [--write-dummy <provider>] \
//!     [--delete-dummy <provider>] [<path> ...]
//!
//! `--write-dummy` / `--delete-dummy` install or remove a fixed dummy key for
//! the latency measurement's loopback provider. The value never comes from
//! the command line.

use std::{
    env, fs,
    io::{self, Write as _},
    path::{Path, PathBuf},
};

use windagent_platform::cred;
use windagent_protocol::Profile;

const PROVIDERS: [&str; 4] = ["nvidia", "openrouter", "gemini", "exa"];
const DUMMY_SECRET: &str = "windagent-m1-dummy-key";

fn main() {
    if let Err(error) = run() {
        eprintln!("secret_canary: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut profile = Profile::Dev;
    let mut write_dummy = None;
    let mut delete_dummy = None;
    let mut paths = Vec::new();
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--profile" => {
                profile = match args.next().as_deref() {
                    Some("dev") => Profile::Dev,
                    Some("production") => Profile::Production,
                    other => return Err(format!("invalid --profile value: {other:?}").into()),
                }
            }
            "--write-dummy" => {
                write_dummy = Some(args.next().ok_or("--write-dummy needs a provider id")?);
            }
            "--delete-dummy" => {
                delete_dummy = Some(args.next().ok_or("--delete-dummy needs a provider id")?);
            }
            other if other.starts_with("--") => {
                return Err(format!("unknown flag: {other}").into());
            }
            other => paths.push(PathBuf::from(other)),
        }
    }

    if let Some(provider) = write_dummy {
        let target = cred::target(profile, &provider);
        // Never overwrite a real key: only an empty target or the dummy itself.
        if cred::read(&target)?.is_some_and(|value| value.as_str() != DUMMY_SECRET) {
            return Err(format!("{target} already holds a non-dummy key; refusing").into());
        }
        cred::write(&target, DUMMY_SECRET)?;
        println!(
            "{}",
            serde_json::json!({ "written": true, "provider": provider })
        );
        return Ok(());
    }
    if let Some(provider) = delete_dummy {
        let target = cred::target(profile, &provider);
        match cred::read(&target)? {
            Some(value) if value.as_str() == DUMMY_SECRET => cred::delete(&target)?,
            Some(_) => {
                return Err(format!("{target} holds a non-dummy key; refusing").into());
            }
            None => {}
        }
        println!(
            "{}",
            serde_json::json!({ "deleted": true, "provider": provider })
        );
        return Ok(());
    }

    let keys: Vec<Option<String>> = PROVIDERS
        .iter()
        .map(|provider| {
            cred::read(&cred::target(profile, provider))
                .map(|value| value.map(|secret| secret.to_string()))
        })
        .collect::<Result<_, _>>()?;

    let mut files = Vec::new();
    for path in &paths {
        collect_files(path, &mut files)?;
    }
    let mut counts = [0u64; PROVIDERS.len()];
    let mut bytes_scanned = 0u64;
    let mut files_scanned = 0u64;
    let mut skipped = 0u64;
    for file in &files {
        let Ok(bytes) = fs::read(file) else {
            skipped += 1;
            continue;
        };
        bytes_scanned = bytes_scanned.saturating_add(bytes.len() as u64);
        files_scanned += 1;
        for (index, key) in keys.iter().enumerate() {
            if let Some(key) = key {
                counts[index] = counts[index].saturating_add(count_occurrences(&bytes, key));
            }
        }
    }

    let present: Vec<bool> = keys.iter().map(Option::is_some).collect();
    let leak_total: u64 = counts.iter().sum();
    let counts_json: serde_json::Map<String, serde_json::Value> = PROVIDERS
        .iter()
        .zip(counts.iter())
        .map(|(provider, count)| (provider.to_string(), serde_json::json!(count)))
        .collect();
    let present_json: serde_json::Map<String, serde_json::Value> = PROVIDERS
        .iter()
        .zip(present.iter())
        .map(|(provider, present)| (provider.to_string(), serde_json::json!(present)))
        .collect();
    let report = serde_json::json!({
        "profile": match profile {
            Profile::Dev => "dev",
            Profile::Production => "production",
        },
        "keys_present": present_json,
        "counts": counts_json,
        "leak_total": leak_total,
        "files_scanned": files_scanned,
        "bytes_scanned": bytes_scanned,
        "skipped_files": skipped,
        "complete": present.iter().all(|present| *present),
        "pass": leak_total == 0,
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    io::stdout().flush()?;
    Ok(())
}

fn collect_files(path: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    let metadata = fs::metadata(path)?;
    if metadata.is_file() {
        files.push(path.to_path_buf());
        return Ok(());
    }
    if !metadata.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            collect_files(&entry.path(), files)?;
        } else if file_type.is_file() {
            files.push(entry.path());
        }
    }
    Ok(())
}

fn count_occurrences(haystack: &[u8], needle: &str) -> u64 {
    let needle = needle.as_bytes();
    if needle.is_empty() || needle.len() > haystack.len() {
        return 0;
    }
    let mut count = 0u64;
    let mut rest = haystack;
    while let Some(position) = find(rest, needle) {
        count += 1;
        rest = &rest[position + needle.len()..];
    }
    count
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}
