//! DEP-001..004: dependency direction enforcement for the CLI (P12).
//!
//! The CLI is a thin client over the runtime composition root: it must not
//! depend on capability crates, storage, providers or infrastructure directly.

use std::fs;
use std::path::{Path, PathBuf};

use wind_cli::deps::DebtFile;

const ALLOWED_DEPENDENCIES: &[&str] = &["wind-runtime", "clap", "serde", "serde_json", "toml"];

const FORBIDDEN_SOURCE_PATTERNS: &[&str] = &[
    "wind_app::",
    "wind_contracts::",
    "wind_domain::",
    "wind_kernel::",
    "wind_protocol::",
    "wind_platform::configuration::",
    "wind_platform::observability::",
    "wind_storage::",
    "wind_artifacts::",
    "wind_secrets::",
    "wind_model::",
    "wind_providers::",
    "wind_context::",
    "wind_agent_runtime::",
    "wind_tool_runtime::",
    "wind_tooling::",
    "wind_security::",
    "wind_platform::",
    "wind_session::",
    "wind_workspace::",
    "rusqlite::",
    "sqlx::",
    "reqwest::",
    "tauri::",
    "hyper::",
];

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read_dir") {
        let entry = entry.expect("entry");
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn cli_dependencies_are_allowlisted() {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    let doc: toml::Value = text.parse().unwrap();
    let deps = doc["dependencies"].as_table().expect("[dependencies]");
    for name in deps.keys() {
        assert!(
            ALLOWED_DEPENDENCIES.contains(&name.as_str()),
            "apps/cli must not depend on {name:?}; allowed: {ALLOWED_DEPENDENCIES:?}"
        );
    }
}

#[test]
fn cli_only_enters_through_the_runtime_facade() {
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs_files(&src, &mut files);
    let mut violations = Vec::new();
    for file in files {
        let text = fs::read_to_string(&file).unwrap();
        let code: String = text
            .lines()
            .map(|line| line.split("//").next().unwrap_or(""))
            .collect::<Vec<_>>()
            .join("\n");
        for pattern in FORBIDDEN_SOURCE_PATTERNS {
            if code.contains(pattern) {
                violations.push(format!("{} contains {pattern:?}", file.display()));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "CLI facade violations: {violations:#?}"
    );
}

fn load_debt_fixture(name: &str, contents: &str) -> Result<DebtFile, String> {
    let path = std::env::temp_dir().join(format!("wind-{name}-{}.toml", std::process::id()));
    fs::write(&path, contents).expect("write debt fixture");
    let result = DebtFile::load(&path);
    fs::remove_file(path).expect("remove debt fixture");
    result
}

#[test]
fn debt_allowlist_requires_reason_and_removal_phase() {
    let missing_reason = r#"
version = 1
[[dependency_debt]]
package = "wind-fixtures"
dependency = "wind-adapters"
remove_by_phase = "P13"
"#;
    assert!(load_debt_fixture("missing-reason", missing_reason).is_err());

    let missing_phase = r#"
version = 1
[[dependency_debt]]
package = "wind-fixtures"
dependency = "wind-adapters"
reason = "legacy dependency"
"#;
    assert!(load_debt_fixture("missing-phase", missing_phase).is_err());
}

#[test]
fn debt_allowlist_rejects_unknown_schema_and_phase() {
    assert!(load_debt_fixture("version", "version = 2\n").is_err());
    let invalid_phase = r#"
version = 1
[[dependency_debt]]
package = "wind-fixtures"
dependency = "wind-adapters"
reason = "legacy dependency"
remove_by_phase = "later"
"#;
    assert!(load_debt_fixture("phase", invalid_phase).is_err());
}
