//! P14 — production wiring policy.
//!
//! A workspace member that compiles into the release but that no other
//! workspace member depends on **for production** is dead weight: it is built,
//! linted and reviewed, but nothing can reach it at runtime.
//!
//! Rules:
//! * production callers only — `[dependencies]` and `[build-dependencies]`
//!   count, `[dev-dependencies]` does **not** (a crate exercised only by tests
//!   is still unwired in production);
//! * a path dependency under any other section is a violation;
//! * a crate that has no production caller must be recorded in
//!   `architecture-debt.toml` under `[[wiring_debt]]`;
//! * a recorded crate that gained a production caller makes the entry stale —
//!   the entry must be deleted in the same change.
//!
//! Binary roots (`wind`, `wind-desktop`, `wind-supervisor`) legitimately have
//! no caller. They are recorded with that reason rather than special-cased, so
//! the allowlist stays a readable inventory of the exceptions.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;

use toml::Value;

use wind_architecture_tests::{
    count_lines, debt_file_path, production_rs_files, repo_relative, workspace_members,
};
use wind_cli::deps::{DebtFile, WiringDebt};

/// Sections that make a dependency real for a shipped binary.
const PRODUCTION_SECTIONS: [&str; 2] = ["dependencies", "build-dependencies"];

#[derive(Debug)]
struct Member {
    package: String,
    dir: std::path::PathBuf,
    production_dependents: BTreeSet<String>,
    production_loc: usize,
}

#[test]
fn every_production_crate_has_a_caller_or_a_recorded_exception() {
    let debt = DebtFile::load(&debt_file_path()).expect("load architecture-debt.toml");
    let recorded: HashMap<&str, &WiringDebt> = debt
        .wiring_debt
        .iter()
        .map(|entry| (entry.crate_name.as_str(), entry))
        .collect();

    let members = read_members();
    assert!(
        members.len() > 20,
        "unexpected workspace member count: {}",
        members.len()
    );

    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut violations = Vec::new();

    for member in &members {
        // A crate with no shipped source cannot be unreachable.
        if member.production_loc == 0 {
            continue;
        }
        if !member.production_dependents.is_empty() {
            continue;
        }
        match recorded.get(member.package.as_str()) {
            Some(_) => {
                seen.insert(member.package.clone());
            }
            None => violations.push(format!(
                "{} ({}) has {} LOC but no production caller; record it under \
                 [[wiring_debt]] or wire it into the composition root",
                member.package,
                member.dir_display(),
                member.production_loc
            )),
        }
    }

    // An entry that stopped being an exception must be deleted, mirroring the
    // stale check in file_size.rs — otherwise the allowlist accretes silently.
    for entry in &debt.wiring_debt {
        if !seen.contains(&entry.crate_name) {
            let status = match members.iter().find(|m| m.package == entry.crate_name) {
                None => "the crate no longer exists".to_string(),
                Some(m) if m.production_loc == 0 => {
                    "the crate has no production source".to_string()
                }
                Some(m) => format!(
                    "it now has production callers: {}",
                    m.production_dependents
                        .iter()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            };
            violations.push(format!(
                "stale wiring_debt entry {}: {status}; remove it",
                entry.crate_name
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "production wiring violations:\n{}",
        violations.join("\n")
    );
}

impl Member {
    fn dir_display(&self) -> String {
        repo_relative(&self.dir)
    }
}

/// Read every workspace member: its package name, lib target name, production
/// dependents and production LOC.
fn read_members() -> Vec<Member> {
    // package name -> lib target name, needed to recognise a renamed dependency
    // such as `blender = { package = "wind-integration-blender", ... }`.
    let mut lib_names: BTreeMap<String, String> = BTreeMap::new();
    // package name -> the production dependency names that member declares.
    let mut declared: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut members = Vec::new();

    for dir in workspace_members() {
        let manifest_path = dir.join("Cargo.toml");
        let text = fs::read_to_string(&manifest_path)
            .unwrap_or_else(|error| panic!("read {}: {error}", manifest_path.display()));
        let manifest: Value = text
            .parse()
            .unwrap_or_else(|error| panic!("parse {}: {error}", manifest_path.display()));

        let Some(package) = manifest
            .get("package")
            .and_then(|p| p.get("name"))
            .and_then(Value::as_str)
        else {
            continue;
        };

        // Cargo derives the lib target name from the package name unless the
        // manifest names one explicitly.
        let lib_name = manifest
            .get("lib")
            .and_then(|l| l.get("name"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| package.replace('-', "_"));

        lib_names.insert(package.to_string(), lib_name);
        declared.insert(package.to_string(), read_production_dependents(&manifest));
        members.push(Member {
            package: package.to_string(),
            dir: dir.clone(),
            production_dependents: BTreeSet::new(),
            production_loc: count_production_loc(&dir),
        });
    }

    // Invert the map: a crate is wired when some *other* member declares it in
    // a production section. Resolve each declared name to the package it
    // actually refers to, since a dependency may be named by lib name, by
    // package name, or through an explicit `package = "..."` rename.
    let package_for_name = |name: &str| -> Option<String> {
        lib_names
            .iter()
            .find(|(_, lib)| lib.as_str() == name)
            .map(|(package, _)| package.clone())
            .or_else(|| {
                lib_names
                    .keys()
                    .find(|package| package.as_str() == name)
                    .cloned()
            })
    };

    let mut dependents: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (package, deps) in &declared {
        for dep in deps {
            let Some(target) = package_for_name(dep) else {
                continue; // an external crate, not a workspace member
            };
            dependents
                .entry(target)
                .or_default()
                .insert(package.clone());
        }
    }

    for member in &mut members {
        member.production_dependents = dependents.remove(&member.package).unwrap_or_default();
    }
    members
}

/// Dependency names declared in a production section of the manifest.
///
/// `[dependencies]` and `[build-dependencies]` count, including the
/// target-specific forms (`[target.'cfg(windows)'.dependencies]`) — this
/// workspace is Windows-first, so a `cfg(windows)` dependency is exactly as
/// production as an unconditional one.
///
/// `[dev-dependencies]` is deliberately ignored at every level: a crate only
/// tests can reach is still unreachable in a shipped binary.
fn read_production_dependents(manifest: &Value) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Some(root) = manifest.as_table() else {
        return out;
    };

    for (section, table) in root {
        if let Some(table) = table.as_table() {
            if PRODUCTION_SECTIONS.contains(&section.as_str()) {
                collect_dependency_names(table, &mut out);
                continue;
            }
            // `[target.'cfg(windows)'.dependencies]`
            if section == "target" {
                for target in table.values().filter_map(Value::as_table) {
                    for inner in target.iter() {
                        if PRODUCTION_SECTIONS.contains(&inner.0.as_str()) {
                            if let Some(inner_table) = inner.1.as_table() {
                                collect_dependency_names(inner_table, &mut out);
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

fn collect_dependency_names(table: &toml::map::Map<String, Value>, out: &mut BTreeSet<String>) {
    for (key, spec) in table {
        // `blender = { package = "wind-integration-blender" }` declares a
        // dependency on `package`, not on the local alias `key`.
        let renamed = spec.get("package").and_then(Value::as_str);
        out.insert(renamed.unwrap_or(key).to_string());
    }
}

/// Production LOC for a member, counting every module under `src/`.
///
/// `production_rs_files` is workspace-wide, so per-member LOC is recounted here
/// to keep the number attached to the crate the violation names.
fn count_production_loc(dir: &std::path::Path) -> usize {
    let src = dir.join("src");
    if !src.is_dir() {
        return 0;
    }
    production_rs_files()
        .into_iter()
        .filter(|file| file.starts_with(&src))
        .map(|file| count_lines(&file))
        .sum()
}
