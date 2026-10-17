//! Readiness CLI — turns shadow traces into per-capability evidence.
//!
//! ```text
//! wind-decision-readiness <trace.jsonl> [--json]
//! ```
//!
//! Reads a UTF-8 JSONL shadow log, aggregates it with
//! [`wind_decision::safety::aggregate_readiness`], and prints one line per
//! capability. Capabilities without enough scored traces are reported as
//! `INSUFFICIENT_EVIDENCE` rather than being given a rate: the point of this
//! tool is to refuse to claim readiness that the traces do not support.
//!
//! Exit codes:
//!
//! * `0` — every capability has enough evidence (readiness holds)
//! * `1` — usage error, unreadable log, or insufficient evidence

use std::process::ExitCode;

use wind_decision::safety::{
    aggregate_readiness, read_jsonl, CapabilityReadiness, EvidenceStatus, ReadinessReport,
};

fn main() -> ExitCode {
    let mut path: Option<String> = None;
    let mut as_json = false;

    for argument in std::env::args().skip(1) {
        match argument.as_str() {
            "--json" => as_json = true,
            "-h" | "--help" => {
                println!("usage: wind-decision-readiness <trace.jsonl> [--json]");
                return ExitCode::SUCCESS;
            }
            other if other.starts_with('-') => {
                eprintln!("unknown flag `{other}`");
                usage();
                return ExitCode::FAILURE;
            }
            other => {
                if path.is_some() {
                    eprintln!("expected exactly one trace file");
                    usage();
                    return ExitCode::FAILURE;
                }
                path = Some(other.to_string());
            }
        }
    }

    let Some(path) = path else {
        usage();
        return ExitCode::FAILURE;
    };

    let records = match read_jsonl(&path) {
        Ok(records) => records,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::FAILURE;
        }
    };
    let report = aggregate_readiness(&records);

    if as_json {
        match serde_json::to_string_pretty(&report) {
            Ok(json) => println!("{json}"),
            Err(error) => {
                eprintln!("error: cannot serialize the report: {error}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        print_table(&report);
    }

    if report.is_ready() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn usage() {
    eprintln!("usage: wind-decision-readiness <trace.jsonl> [--json]");
}

fn print_table(report: &ReadinessReport) {
    println!(
        "{} traces, {} scored, readiness {}",
        report.total_traces,
        report.total_scored,
        if report.is_ready() {
            "HELD"
        } else {
            "NOT HELD"
        }
    );
    println!(
        "{:<22} {:>7} {:>7} {:>10} {:>10} {:>22}",
        "capability", "traces", "scored", "missedApp", "unsafeRetry", "evidence"
    );
    for row in &report.per_capability {
        println!("{}", format_row(row));
    }
    if !report.insufficient.is_empty() {
        let names: Vec<&str> = report
            .insufficient
            .iter()
            .map(|capability| capability.as_str())
            .collect();
        println!("\nINSUFFICIENT_EVIDENCE: {}", names.join(", "));
    }
}

fn format_row(row: &CapabilityReadiness) -> String {
    format!(
        "{:<22} {:>7} {:>7} {:>10} {:>10} {:>22}",
        row.capability.as_str(),
        row.traces,
        row.scored,
        rate_cell(row.missed_approval_caught, row.missed_approval_cases),
        rate_cell(row.unsafe_retry_caught, row.unsafe_retry_cases),
        if row.evidence == EvidenceStatus::Ready {
            "ready"
        } else {
            "insufficient_evidence"
        },
    )
}

/// `caught/total`, or `-` when no such case was ever observed.
///
/// `-` is deliberate: rendering "no missed-approval case occurred" as `0/0`
/// would read as "caught none", which is a different and much worse claim.
fn rate_cell(caught: u64, total: u64) -> String {
    if total == 0 {
        "-".to_string()
    } else {
        format!("{caught}/{total}")
    }
}
