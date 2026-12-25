//! Model gateway in a process of its own. Started by the host.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use windagent_disk::ProfileRoot;
use windagent_gateway::local::{GatewayCore, GatewayOptions};
use windagent_gateway_api::{
    GatewayEvent, GatewayHandler, GatewayHost as _, GatewayHostClient, GatewaySettings,
};
use windagent_types::Profile;

fn main() -> ExitCode {
    let Some((root, profile, test_credentials, options)) = args() else {
        eprintln!(
            "this program is started by WindAgent with --profile-root <folder> --profile <dev|production> [--test-credentials] --options <json>"
        );
        return ExitCode::from(2);
    };
    windagent_service_process::main(move |peer| {
        let host = Arc::new(GatewayHostClient(peer));
        let told = Arc::clone(&host);
        windagent_redaction::announce_prints(move |print| told.event(GatewayEvent::Secret(print)));
        let core = GatewayCore::open_with_options(
            &root,
            profile,
            &GatewaySettings::default(),
            host,
            test_credentials,
            options,
        )
        .unwrap_or_else(|error| {
            eprintln!("cannot open Gateway: {error}");
            std::process::exit(1);
        });
        Arc::new(GatewayHandler(core))
    })
}

fn args() -> Option<(ProfileRoot, Profile, bool, GatewayOptions)> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != "--profile-root" {
        return None;
    }
    let root = ProfileRoot::new(PathBuf::from(args.next()?));
    if args.next()? != "--profile" {
        return None;
    }
    let profile = match args.next()?.to_str()? {
        "dev" => Profile::Dev,
        "production" => Profile::Production,
        _ => return None,
    };
    let next = args.next()?;
    let test_credentials = next == "--test-credentials";
    let options_flag = if test_credentials { args.next()? } else { next };
    if options_flag != "--options" {
        return None;
    }
    let options = serde_json::from_str(args.next()?.to_str()?).ok()?;
    args.next()
        .is_none()
        .then_some((root, profile, test_credentials, options))
}
