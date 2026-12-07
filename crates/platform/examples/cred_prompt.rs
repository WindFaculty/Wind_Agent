//! Manual CredUI smoke test: `cargo run -p windagent-platform --example cred_prompt -- <provider> [dev|production]`.
//! Prints only `Stored` or `Cancelled`; the secret never leaves the platform crate.

use windagent_platform::cred::{self, PromptOutcome};
use windagent_protocol::Profile;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let Some(provider) = args.next() else {
        eprintln!("usage: cred_prompt <provider> [dev|production]");
        std::process::exit(2);
    };
    let profile = match args.next().as_deref() {
        None | Some("dev") => Profile::Dev,
        Some("production") => Profile::Production,
        Some(other) => {
            eprintln!("unknown profile: {other}");
            std::process::exit(2);
        }
    };
    let target = cred::target(profile, &provider);
    match cred::prompt(&target, &provider, 0)? {
        PromptOutcome::Stored => println!("Stored"),
        PromptOutcome::Cancelled => println!("Cancelled"),
    }
    Ok(())
}
