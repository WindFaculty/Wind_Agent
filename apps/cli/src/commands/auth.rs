//! `wind auth set|status|remove` (P25, PHASE 5).
//!
//! Credentials live in Windows Credential Manager under `WindAgent/<provider>`;
//! the plaintext value is written once and never echoed back. `status` renders
//! only presence, never the value.

use crate::exit;
use crate::runtime_support::{exit_for_error, open_runtime, print_json, RuntimeArgs};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::io::{BufRead, IsTerminal, Write};
use wind_runtime::WindRuntime;

/// Read a secret from the terminal (prompt) or a pipe without echoing it back.
fn read_secret(prompt: &str) -> Result<String, String> {
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        eprint!("{prompt}");
        let _ = std::io::stderr().flush();
    }
    let mut line = String::new();
    stdin
        .lock()
        .read_line(&mut line)
        .map_err(|error| error.to_string())?;
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

/// User-facing backend label; the raw backend id is an implementation detail.
fn backend_label(backend: &str) -> &str {
    match backend {
        "windows-credential-manager" | "os+environment" => "Windows Credential Manager",
        other => other,
    }
}

fn report_error(json_output: bool, message: &str) -> i32 {
    if json_output {
        println!("{}", json!({"status": "error", "error": message}));
    } else {
        eprintln!("[fail] {message}");
    }
    exit::INVALID
}

/// `wind auth set <provider> [--key <secret>]`.
pub fn set(args: RuntimeArgs, provider: String, key: Option<String>) -> i32 {
    let secret = match key {
        Some(value) => value,
        None => match read_secret("API key: ") {
            Ok(value) if !value.is_empty() => value,
            Ok(_) => return report_error(args.json, "no credential value provided on stdin"),
            Err(error) => {
                return report_error(args.json, &format!("could not read credential: {error}"))
            }
        },
    };
    let runtime = match open_runtime(&args) {
        Ok(runtime) => runtime,
        Err(error) => return report_error(args.json, &error.to_string()),
    };
    let result = runtime.models.set_credential(&provider, &secret);
    let _ = runtime.shutdown();
    match result {
        Ok(()) => {
            if args.json {
                print_json(true, &json!({"status": "ok", "provider": provider, "action": "set"}));
            } else {
                println!(
                    "Credential for '{provider}' stored in Windows Credential Manager."
                );
            }
            exit::OK
        }
        Err(error) => {
            if args.json {
                println!("{}", json!({"status": "error", "error": error.to_string()}));
            } else {
                eprintln!("[fail] {error}");
            }
            exit_for_error(&error)
        }
    }
}

/// `wind auth status`.
pub fn status(args: RuntimeArgs) -> i32 {
    let runtime: WindRuntime = match open_runtime(&args) {
        Ok(runtime) => runtime,
        Err(error) => return report_error(args.json, &error.to_string()),
    };
    let backend = backend_label(runtime.models.credential_backend()).to_string();
    let mut providers: BTreeSet<String> = runtime
        .models
        .providers_config()
        .instances
        .iter()
        .map(|instance| instance.provider.clone())
        .collect();
    // Common provider: always surfaced so `auth status` is useful before setup.
    providers.insert("openrouter".to_string());
    let mut rows = Vec::new();
    for provider in providers {
        let present = runtime.models.has_credential(&provider).unwrap_or(false);
        rows.push((provider, present));
    }
    let _ = runtime.shutdown();

    if args.json {
        let entries: Vec<Value> = rows
            .iter()
            .map(|(provider, present)| {
                json!({
                    "provider": provider,
                    "backend": backend,
                    "status": if *present { "CONFIGURED" } else { "MISSING" },
                })
            })
            .collect();
        print_json(true, &Value::Array(entries));
    } else {
        println!("{:<12} {:<30} Status", "Provider", "Backend");
        for (provider, present) in &rows {
            let status = if *present { "CONFIGURED" } else { "MISSING" };
            println!("{provider:<12} {backend:<30} {status}");
        }
    }
    exit::OK
}

/// `wind auth remove <provider>`.
pub fn remove(args: RuntimeArgs, provider: String) -> i32 {
    let runtime = match open_runtime(&args) {
        Ok(runtime) => runtime,
        Err(error) => return report_error(args.json, &error.to_string()),
    };
    let result = runtime.models.delete_credential(&provider);
    let _ = runtime.shutdown();
    match result {
        Ok(()) => {
            if args.json {
                print_json(
                    true,
                    &json!({"status": "ok", "provider": provider, "action": "remove"}),
                );
            } else {
                println!(
                    "Credential for '{provider}' removed from Windows Credential Manager."
                );
            }
            exit::OK
        }
        Err(error) => {
            if args.json {
                println!("{}", json!({"status": "error", "error": error.to_string()}));
            } else {
                eprintln!("[fail] {error}");
            }
            exit_for_error(&error)
        }
    }
}
