//! P14 — production wiring policy.
//!
//! A workspace member that compiles into the release but that no shipped binary
//! can load at runtime is dead weight: it is built, linted and reviewed, but
//! nothing reaches it.
//!
//! Two checks live here, and the second is the load-bearing one.
//!
//! # 1. One-hop caller (`every_production_crate_has_a_caller_or_a_recorded_exception`)
//!
//! * production callers only — `[dependencies]` and `[build-dependencies]`
//!   count, `[dev-dependencies]` does **not** (a crate exercised only by tests
//!   is still unwired in production);
//! * a crate that has no production caller must be recorded in
//!   `architecture-debt.toml` under `[[wiring_debt]]`.
//!
//! This passes a crate whose only caller is itself dead, which is the hole
//! # 2 closes. For the same reason # 1 keeps its hands off entries that *are*
//! recorded: "this crate has a production caller" says nothing about whether a
//! shipped binary can load that caller, so only # 2 can judge staleness.
//!
//! # 2. Reachability from a composition root (`every_production_crate_is_reachable_from_a_binary_root_or_recorded`)
//!
//! A **binary root** is a member that builds an executable: an explicit
//! `[[bin]]`, or the implicit `src/main.rs` Cargo auto-discovers. A crate is
//! **wired** when some binary root reaches it through production dependency
//! edges.
//!
//! * a crate with production source that nothing can reach is a **dead chain**:
//!   record it under `[[wiring_debt]]` or wire it into a root;
//! * a binary root is its own entry point and needs no entry — it is reachable
//!   as a process, not as a dependency;
//! * an entry is stale when its crate became reachable from a root, because
//!   the exception it recorded no longer applies.
//!
//! # 3. Recorded size (`loc` on every entry)
//!
//! `[[wiring_debt]].loc` is the one number that makes an entry auditable: it
//! states how much shipped source the exception covers. The gate measures the
//! same quantity from `Member::production_loc` and reports an entry whose
//! recorded number drifted, so shrinking a dead crate cannot quietly shrink the
//! debt it is supposed to be accounting for.
//!
//! # How the exception groups are told apart
//!
//! `architecture-debt.toml` records three kinds of entry, named by the `reason`
//! prose but separated structurally, because that prose is English text in
//! another file and the gate must not depend on wording it cannot check:
//!
//!   * **entry point** — a binary root (`wind-supervisor`, `wind-desktop-app`,
//!     `wind-host`). It ships an executable, so it is launched as a process
//!     rather than linked into one. The gate recognises this from
//!     `is_binary_root`, never from the reason text.
//!
//!     Not every binary root needs an entry. # 2 skips any root it reaches, so
//!     an entry exists only for a root that *also* trips # 1 by having no
//!     production caller at all — which is why `wind-cli`, `wind-desktop`,
//!     `wind-router`, `wind-capture` and `wind-integration-blender` are absent
//!     here despite all five shipping binaries.
//!   * **real debt** — everything else that survives on an entry
//!     (the `wind-integration-*` adapters). Unreachable from every root, and
//!     the entry is a promise to wire or delete it.
//!   * **dev-only** — `wind-fixtures`, `wind-architecture-tests`. Reached only
//!     through `[dev-dependencies]`, which this policy never counts, so they
//!     are structurally indistinguishable from real debt: both have no
//!     production caller *and* no root reaching them. That is correct rather
//!     than a gap — measured the way this gate measures, a crate only tests
//!     can load is as unreachable from a shipped binary as one nothing loads.
//!
//! Note what "has a production caller" cannot decide: a caller that is itself
//! unreachable makes its dependency look wired to # 1 while the binary still
//! cannot load it. That is why the stale verdict belongs to # 2, which knows
//! reachability, and not to # 1.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs;

use toml::Value;

use wind_architecture_tests::{
    count_lines, debt_file_path, production_rs_files, repo_relative, workspace_members,
};
use wind_cli::deps::{DebtFile, WiringDebt};

/// Sections that make a dependency real for a shipped binary.
const PRODUCTION_SECTIONS: [&str; 2] = ["dependencies", "build-dependencies"];

/// How far `[[wiring_debt]].loc` may drift from the measured production LOC, in
/// percent, before the entry is reported.
///
/// A ceiling rather than an equality test: the entry is a size a human wrote
/// once, and the crate moves underneath it. Any drift worth more than this is a
/// number nobody reconciled.
const LOC_TOLERANCE_PERCENT: usize = 10;

#[derive(Debug)]
struct Member {
    package: String,
    dir: std::path::PathBuf,
    production_dependents: BTreeSet<String>,
    /// Production dependencies of this member, resolved to package names.
    /// The forward edges; `production_dependents` is the reverse. Reachability
    /// walks the forward edges outward from the binary roots.
    production_dependencies: BTreeSet<String>,
    /// Whether this member builds an executable — explicit `[[bin]]`, or the
    /// implicit `src/main.rs`. Cargo auto-discovers `src/main.rs` unless the
    /// manifest sets `autobins = false`, so both spellings make a binary root.
    is_binary_root: bool,
    production_loc: usize,
}

/// P14 — one-hop caller: every crate with shipped source must have a
/// production dependent, or a recorded exception.
///
/// This gate deliberately has **no** stale check, and that is the whole reason
/// the two gates split. "Has a production caller" is not "reachable": a caller
/// that no binary root reaches still counts here, so a crate can hold a caller
/// and still need its `[[wiring_debt]]` entry. Running a stale loop here would
/// therefore forbid the entry that
/// `every_production_crate_is_reachable_from_a_binary_root_or_recorded` requires
/// in order to pass, and no entry could satisfy both at once. Staleness is the
/// reachability gate's call, because that is the gate that knows reachability.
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

    let mut violations = Vec::new();

    for member in &members {
        // A crate with no shipped source cannot be unreachable.
        if member.production_loc == 0 {
            continue;
        }
        if !member.production_dependents.is_empty() {
            continue;
        }
        if !recorded.contains_key(member.package.as_str()) {
            violations.push(format!(
                "{} ({}) has {} LOC but no production caller; record it under \
                 [[wiring_debt]] or wire it into the composition root",
                member.package,
                member.dir_display(),
                member.production_loc
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "production wiring violations:\n{}",
        violations.join("\n")
    );
}

/// P14 — multi-hop reachability from a composition root.
///
/// The one-hop gate above is satisfied by *any* production dependent, including
/// one that is itself unreachable. That admits a dead chain: `C` is depended on
/// by `D`, `D` only by `E`, and `E` is nobody's dependency. Every link in that
/// chain has a caller, so the one-hop rule is green, yet no shipped binary can
/// load `C` — the chain only exists inside the release build.
///
/// This test walks production dependency edges outward from every binary root
/// instead of counting inbound edges, so the whole chain is unreachable together.
#[test]
fn every_production_crate_is_reachable_from_a_binary_root_or_recorded() {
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

    let by_package: BTreeMap<&str, &Member> = members
        .iter()
        .map(|member| (member.package.as_str(), member))
        .collect();

    let mut roots: Vec<&str> = members
        .iter()
        .filter(|member| member.is_binary_root)
        .map(|member| member.package.as_str())
        .collect();
    roots.sort_unstable();
    assert!(
        !roots.is_empty(),
        "no binary root found: reachability would be vacuous and every crate \
         would look dead"
    );

    // Breadth-first from the roots over forward production edges: a FIFO
    // `VecDeque`, so the first root recorded for a crate is the one reaching it
    // in the fewest hops — the shortest composition root to wire it into. Every
    // root that reaches a crate is recorded, so a violation names the real roots
    // rather than an arbitrary one.
    //
    // Order does not change the verdict: reachability is order-independent, and
    // the frontier terminates because each (crate, root) pair expands once.
    let mut reached_from: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut frontier: VecDeque<(&str, &str)> = roots.iter().map(|root| (*root, *root)).collect();
    while let Some((root, current)) = frontier.pop_front() {
        let Some(member) = by_package.get(current) else {
            continue;
        };
        match reached_from.get_mut(current) {
            Some(paths) => {
                if paths.contains(&root) {
                    continue;
                }
                paths.push(root);
            }
            None => {
                reached_from.insert(current, vec![root]);
            }
        }
        for dependency in &member.production_dependencies {
            if by_package.contains_key(dependency.as_str()) {
                frontier.push_back((root, dependency.as_str()));
            }
        }
    }

    // A binary root is reachable as a process, so it never needs an entry to
    // justify being caller-less. It is also not debt: the `reason` prose in
    // the allowlist says as much, and this is the structural check for the
    // same fact.
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut violations = Vec::new();

    for member in &members {
        // A crate with no shipped source cannot be unreachable.
        if member.production_loc == 0 {
            continue;
        }
        // Binary roots are entry points; their recorded entries stay valid.
        if member.is_binary_root {
            seen.insert(member.package.clone());
            continue;
        }
        // Wired: a shipped binary loads it. If an entry still claims otherwise
        // the entry loop below reports it stale, naming the root that reaches it.
        if reached_from.contains_key(member.package.as_str()) {
            continue;
        }
        match recorded.get(member.package.as_str()) {
            Some(_) => {
                seen.insert(member.package.clone());
            }
            None => violations.push(format!(
                "{} ({}) has {} LOC but no binary root reaches it (dead chain: \
                 dependents {}); record it under [[wiring_debt]] with the reason it \
                 may stay unreachable, or wire it into a composition root",
                member.package,
                member.dir_display(),
                member.production_loc,
                if member.production_dependents.is_empty() {
                    "none".to_string()
                } else {
                    member
                        .production_dependents
                        .iter()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            )),
        }
    }

    // An entry that no longer describes an exception must be deleted, mirroring
    // the stale check in file_size.rs — otherwise the allowlist accretes
    // silently and hides the next real violation.
    //
    // This is the only stale check in the file. The one-hop gate above cannot
    // own it: "has a production caller" is not "reachable", so a crate can hold
    // a caller, still need this entry, and be reported stale by a gate that
    // never learned whether a binary root reaches it.
    for entry in &debt.wiring_debt {
        if seen.contains(&entry.crate_name) {
            continue;
        }
        let status = match members.iter().find(|m| m.package == entry.crate_name) {
            None => "the crate no longer exists".to_string(),
            Some(m) if m.production_loc == 0 => "the crate has no production source".to_string(),
            Some(m) => match reached_from.get(m.package.as_str()) {
                Some(roots) => {
                    format!("it is reachable from binary root(s) {}", roots.join(", "))
                }
                None => format!(
                    "it has {} LOC and no binary root reaches it",
                    m.production_loc
                ),
            },
        };
        violations.push(format!(
            "stale wiring_debt entry {}: {status}; remove it",
            entry.crate_name
        ));
    }

    // `loc` is the recorded size of the exception, and it is the only figure
    // that makes the entry auditable: without it the allowlist is a list of
    // crate names, and a crate that quietly shed half its source would still be
    // exempt under the same stale number. No other assertion reads the field,
    // so this is where it is checked against `Member::production_loc`.
    //
    // Reported on drift rather than on any difference at all, so ordinary
    // editing does not churn the allowlist; an entry that grew or shrank past
    // the tolerance is a number someone has to reconcile with the crate.
    for entry in &debt.wiring_debt {
        let Some(member) = members.iter().find(|m| m.package == entry.crate_name) else {
            continue; // the stale loop above already reports a missing crate
        };
        // `loc` defaults to 0 when omitted, so a missing field is a recorded
        // number of zero and cannot be told apart from a real zero without this.
        if entry.loc == 0 {
            violations.push(format!(
                "wiring_debt entry {} records loc = 0 but the crate has {} LOC of \
                 production source; set loc to the measured size or delete the entry",
                entry.crate_name, member.production_loc
            ));
            continue;
        }
        let drift = member.production_loc.abs_diff(entry.loc);
        if drift * 100 > entry.loc * LOC_TOLERANCE_PERCENT {
            violations.push(format!(
                "wiring_debt entry {} records loc = {} but the crate measures {} LOC \
                 of production source ({}% drift, tolerance {}%); update loc to the \
                 measured size",
                entry.crate_name,
                entry.loc,
                member.production_loc,
                drift * 100 / entry.loc,
                LOC_TOLERANCE_PERCENT,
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
            production_dependencies: BTreeSet::new(),
            is_binary_root: builds_a_binary(&manifest, &dir),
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
    let mut dependencies: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (package, deps) in &declared {
        for dep in deps {
            let Some(target) = package_for_name(dep) else {
                continue; // an external crate, not a workspace member
            };
            dependents
                .entry(target.clone())
                .or_default()
                .insert(package.clone());
            dependencies
                .entry(package.clone())
                .or_default()
                .insert(target);
        }
    }

    for member in &mut members {
        member.production_dependents = dependents.remove(&member.package).unwrap_or_default();
        member.production_dependencies = dependencies.remove(&member.package).unwrap_or_default();
    }
    members
}

/// Whether a member builds an executable, making it a binary root.
///
/// Cargo discovers targets two ways and both count:
/// * an explicit `[[bin]]` array in the manifest;
/// * an implicit `src/main.rs`, which Cargo compiles to a binary of the same
///   name unless the manifest sets `package.autobins = false`.
///
/// The implicit form matters: `wind-desktop-app` (Tauri) declares no `[[bin]]`
/// yet ships an executable, and a gate that only read `[[bin]]` would call the
/// whole desktop tree dead.
fn builds_a_binary(manifest: &Value, dir: &std::path::Path) -> bool {
    if manifest
        .get("bin")
        .and_then(Value::as_array)
        .is_some_and(|bins| !bins.is_empty())
    {
        return true;
    }
    let autobins = manifest
        .get("package")
        .and_then(|package| package.get("autobins"))
        .and_then(Value::as_bool);
    autobins != Some(false) && dir.join("src").join("main.rs").is_file()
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
