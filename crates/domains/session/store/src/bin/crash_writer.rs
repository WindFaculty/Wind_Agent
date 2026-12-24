//! Crash-injection helper for `tests/crash_recovery.rs`.
//!
//! Writes N complete batches, then a torn batch (three complete event lines and
//! one partial line, no sync line), signals readiness and waits to be killed.

use std::fs;
use std::io::{self, Write as _};
use std::path::PathBuf;
use std::time::Duration;

use windagent_session_api::log::EventRecord;
use windagent_session_store::append_batch;
use windagent_types::SessionId;

fn main() -> io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let path = PathBuf::from(next_arg(&mut args, "log path")?);
    let batches: u64 = parse_arg(&mut args, "batch count")?;
    let batch_size: u64 = parse_arg(&mut args, "batch size")?;
    let ready = PathBuf::from(next_arg(&mut args, "ready marker")?);

    let session = SessionId::from("crash");
    let mut seq = 1u64;
    for _ in 0..batches {
        let events = (0..batch_size)
            .map(|_| {
                let event = EventRecord::item_delta(session.clone(), seq, "item", "text");
                seq += 1;
                event
            })
            .collect::<Vec<_>>();
        append_batch(&path, &events).map_err(|error| io::Error::other(error.to_string()))?;
    }

    // Torn batch: complete event lines without a sync line, then a partial line.
    let mut file = fs::OpenOptions::new().append(true).open(&path)?;
    for _ in 0..3 {
        let event = EventRecord::item_delta(session.clone(), seq, "item", "torn");
        seq += 1;
        serde_json::to_writer(&mut file, &event)?;
        file.write_all(b"\n")?;
    }
    file.write_all(b"{\"v\":1,\"seq\":")?;
    file.sync_data()?;
    fs::write(&ready, b"ready")?;

    std::thread::sleep(Duration::from_secs(60));
    Ok(())
}

fn next_arg(
    args: &mut impl Iterator<Item = std::ffi::OsString>,
    name: &str,
) -> io::Result<std::ffi::OsString> {
    args.next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, format!("missing {name}")))
}

fn parse_arg(args: &mut impl Iterator<Item = std::ffi::OsString>, name: &str) -> io::Result<u64> {
    let value = next_arg(args, name)?;
    value
        .to_string_lossy()
        .parse()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, format!("invalid {name}")))
}
