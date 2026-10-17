//! P14 — AI navigation acceptance.
//!
//! This suite turns the P01 navigation contract (`docs/architecture/ai-navigation.md`)
//! into an executable acceptance gate. It checks three things a coding agent
//! depends on:
//!
//! 1. every capability exposes a `README.md` with an `IF YOU NEED TO CHANGE`
//!    routing table plus an `ARCHITECTURE.md` (authority + invariants);
//! 2. every routing target — in capability READMEs and in the contract itself —
//!    resolves to a real file or directory, so following the table cannot lead
//!    to a dead end;
//! 3. each acceptance case routes from a capability README to real files,
//!    stays inside its declared capabilities and fits the navigation budget:
//!
//!    ```text
//!    primary capability    <= 1
//!    supporting capability <= 2
//!    top-level areas       <= 3
//!    primary files         <= 6
//!    context               <= ~2000 LOC
//!    ```
//!
//! P14 case 1 (`agent-no-terminate`) additionally proves that an agent
//! completion/termination change never needs the model adapter, SQLite
//! mechanics or the runtime composition root — not in its navigation set and
//! not through the `wind-agent` manifest.
//!
//! Budget definitions (contract §1):
//!
//! * primary capability — capability that contains the fix;
//! * supporting capability — capability read to understand a port/event the
//!   fix touches;
//! * primary file — file touched by the fix;
//! * context — primary + supporting files read to understand the invariant
//!   (the navigation set below).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use wind_architecture_tests::{count_lines, workspace_root};

const MAX_SUPPORTING_CAPABILITIES: usize = 2;
const MAX_TOP_LEVEL_AREAS: usize = 3;
const MAX_PRIMARY_FILES: usize = 6;
const MAX_CONTEXT_LOC: usize = 2000;

/// Routing targets across every doc must stay above this count: the gate must
/// keep validating the real tables, not an empty parse.
const MIN_ROUTING_TARGETS: usize = 150;

/// Capability roots that must expose both `README.md` (routing table) and
/// `ARCHITECTURE.md` (authority + invariant map).
const CAPABILITY_DOCS: &[&str] = &[
    "core/kernel",
    "agent/wind-agent",
    "services/router/wind-model",
    "runtime/execution/wind-tooling",
    "agent/session/wind-session",
    "agent/context/wind-context",
    "features/coding",
    "features",
    "runtime/security/wind-security",
    "runtime/workspace/wind-workspace",
    "infrastructure/adapters/wind-adapters",
    "infrastructure/platform/wind-platform",
    "runtime/wind-runtime",
    "core/protocol/wind-protocol",
];

/// Documents whose routing tables are parsed; every target must resolve.
const ROUTING_DOCS: &[&str] = &[
    "core/kernel/README.md",
    "agent/wind-agent/README.md",
    "services/router/wind-model/README.md",
    "runtime/execution/wind-tooling/README.md",
    "agent/session/wind-session/README.md",
    "agent/context/wind-context/README.md",
    "features/coding/README.md",
    "features/README.md",
    "runtime/security/wind-security/README.md",
    "runtime/workspace/wind-workspace/README.md",
    "infrastructure/adapters/wind-adapters/README.md",
    "infrastructure/platform/wind-platform/README.md",
    "runtime/wind-runtime/README.md",
    "core/protocol/wind-protocol/README.md",
    "tests/support/wind-fixtures/README.md",
    "docs/architecture/ai-navigation.md",
];

/// Capability roots used to attribute a file to an owner.
const CAPABILITIES: &[&str] = &[
    "agent/session",
    "agent/context",
    "agent",
    // Order matters: `capability_of` returns the first matching root, so
    // `features/coding` must stay ahead of the broader `features` root —
    // the nested `intelligence` capability owns `wind-code-intelligence` and
    // the `code-intelligence-index` case declares `features/coding` as its
    // primary capability. Listing `features` at all also stops every vertical
    // subtree (`features/browser/`, `features/film/…`, `features/recording/`,
    // …) from falling through to the "outside every known capability root" panic.
    "features/coding",
    "features",
    "runtime/execution",
    "runtime/workspace",
    "runtime/security",
    "services/router",
    "core/kernel",
    "infrastructure/adapters",
    "infrastructure/platform",
    "runtime",
    "core/protocol",
    "apps",
];

#[derive(Clone, Copy)]
struct RouteExpectation {
    doc: &'static str,
    span: &'static str,
}

struct AcceptanceCase {
    id: &'static str,
    /// P14 test case number (P14 §Test Case 1-4); `None`
    /// for the remaining P01 contract cases.
    p14_case: Option<u8>,
    prompt: &'static str,
    primary_capability: &'static str,
    supporting_capabilities: &'static [&'static str],
    /// Everything the agent reads: README + fix files + regression tests.
    navigation_files: &'static [&'static str],
    /// Files the fix is expected to touch (subset of `navigation_files`).
    primary_files: &'static [&'static str],
    /// Areas the case must not need (checked against the navigation set).
    forbidden_prefixes: &'static [&'static str],
    /// README rows that lead from a capability doc to the fix area.
    routes: &'static [RouteExpectation],
}

const ACCEPTANCE_CASES: &[AcceptanceCase] = &[
    AcceptanceCase {
        id: "agent-no-terminate",
        p14_case: Some(1),
        prompt: "Agent không terminate sau khi đã có valid completion.",
        primary_capability: "agent",
        supporting_capabilities: &[],
        navigation_files: &[
            "agent/wind-agent/README.md",
            "agent/wind-agent/src/completion/classifier.rs",
            "agent/wind-agent/src/completion/completion_output.rs",
            "agent/wind-agent/src/termination/termination_policy.rs",
            "agent/wind-agent/src/termination/stop_condition.rs",
            "agent/wind-agent/tests/completion.rs",
        ],
        primary_files: &[
            "agent/wind-agent/src/completion/classifier.rs",
            "agent/wind-agent/src/termination/termination_policy.rs",
            "agent/wind-agent/tests/completion.rs",
        ],
        forbidden_prefixes: &[
            "infrastructure/adapters/",
            "infrastructure/platform/",
            "runtime/wind-runtime/",
            "services/router/",
            "agent/session/wind-session/",
        ],
        routes: &[
            RouteExpectation {
                doc: "agent/wind-agent/README.md",
                span: "src/completion/",
            },
            RouteExpectation {
                doc: "agent/wind-agent/README.md",
                span: "src/termination/termination_policy.rs",
            },
        ],
    },
    AcceptanceCase {
        id: "agent-duplicate-tool-calls",
        p14_case: None,
        prompt: "Agent gọi lặp cùng một tool.",
        primary_capability: "agent",
        supporting_capabilities: &[],
        navigation_files: &[
            "agent/wind-agent/README.md",
            "agent/wind-agent/src/execution/execution_loop.rs",
            "agent/wind-agent/src/execution/tool_step.rs",
            "agent/wind-agent/src/termination/termination_policy.rs",
            "agent/wind-agent/src/termination/stop_condition.rs",
        ],
        primary_files: &[
            "agent/wind-agent/src/execution/execution_loop.rs",
            "agent/wind-agent/src/execution/tool_step.rs",
            "agent/wind-agent/src/termination/termination_policy.rs",
        ],
        forbidden_prefixes: &[
            "infrastructure/adapters/",
            "infrastructure/platform/",
            "runtime/wind-runtime/",
            "services/router/",
            "agent/session/wind-session/",
        ],
        routes: &[
            RouteExpectation {
                doc: "agent/wind-agent/README.md",
                span: "src/execution/execution_loop.rs",
            },
            RouteExpectation {
                doc: "agent/wind-agent/README.md",
                span: "src/execution/tool_step.rs",
            },
        ],
    },
    AcceptanceCase {
        id: "reasoning-stream-timeout",
        p14_case: Some(2),
        prompt: "Reasoning stream vẫn hoạt động nhưng gateway timeout.",
        primary_capability: "services/router",
        supporting_capabilities: &[],
        navigation_files: &[
            "services/router/wind-model/README.md",
            "services/router/wind-model/src/streaming/assembler.rs",
            "services/router/wind-model/src/routing/timeouts.rs",
            "services/router/wind-model/src/application/timeout_gate.rs",
            "services/router/wind-model/src/application/attempt.rs",
            "services/router/wind-model/tests/stream_invariants.rs",
        ],
        primary_files: &[
            "services/router/wind-model/src/streaming/assembler.rs",
            "services/router/wind-model/src/routing/timeouts.rs",
            "services/router/wind-model/src/application/attempt.rs",
        ],
        forbidden_prefixes: &["infrastructure/platform/", "runtime/wind-runtime/"],
        routes: &[
            RouteExpectation {
                doc: "services/router/wind-model/README.md",
                span: "src/streaming/assembler.rs",
            },
            RouteExpectation {
                doc: "services/router/wind-model/README.md",
                span: "src/routing/timeouts.rs",
            },
            RouteExpectation {
                doc: "services/router/wind-model/README.md",
                span: "src/application/attempt.rs",
            },
        ],
    },
    AcceptanceCase {
        id: "provider-parser-bug",
        p14_case: None,
        prompt: "Provider parser bug (response sai schema).",
        primary_capability: "infrastructure/adapters",
        supporting_capabilities: &[],
        navigation_files: &[
            "infrastructure/adapters/wind-adapters/README.md",
            "infrastructure/adapters/wind-adapters/src/providers/openrouter_parse.rs",
            "infrastructure/adapters/wind-adapters/src/providers/openrouter_body.rs",
            "infrastructure/adapters/wind-adapters/src/providers/sse.rs",
        ],
        primary_files: &[
            "infrastructure/adapters/wind-adapters/src/providers/openrouter_parse.rs",
            "infrastructure/adapters/wind-adapters/src/providers/sse.rs",
        ],
        forbidden_prefixes: &["runtime/wind-runtime/", "agent/"],
        routes: &[RouteExpectation {
            doc: "infrastructure/adapters/wind-adapters/README.md",
            span: "src/providers/",
        }],
    },
    AcceptanceCase {
        id: "session-recovery-bug",
        p14_case: None,
        prompt: "Session recovery bug sau restart.",
        primary_capability: "agent/session",
        supporting_capabilities: &["infrastructure/adapters"],
        navigation_files: &[
            "agent/session/wind-session/README.md",
            "agent/session/wind-session/src/recovery/coordinator.rs",
            "agent/session/wind-session/src/recovery/mod.rs",
            "agent/session/wind-session/src/lifecycle/hold.rs",
            "infrastructure/adapters/wind-adapters/tests/session_recovery.rs",
        ],
        primary_files: &[
            "agent/session/wind-session/src/recovery/coordinator.rs",
            "agent/session/wind-session/src/lifecycle/hold.rs",
        ],
        forbidden_prefixes: &[
            "infrastructure/platform/",
            "runtime/wind-runtime/",
            "agent/wind-agent/",
        ],
        routes: &[RouteExpectation {
            doc: "agent/session/wind-session/README.md",
            span: "src/recovery/coordinator.rs",
        }],
    },
    AcceptanceCase {
        id: "protected-file-violation",
        p14_case: Some(4),
        prompt: "Tool gọi đúng nhưng protected file bị sửa.",
        primary_capability: "runtime/security",
        supporting_capabilities: &["runtime/workspace", "infrastructure/adapters"],
        navigation_files: &[
            "runtime/security/wind-security/README.md",
            "runtime/security/wind-security/src/policy/engine.rs",
            "runtime/security/wind-security/src/sandbox/preflight.rs",
            "runtime/workspace/wind-workspace/src/authority.rs",
            "runtime/workspace/wind-workspace/src/path.rs",
            "infrastructure/adapters/wind-adapters/src/tools/pipeline/execution.rs",
        ],
        primary_files: &[
            "runtime/security/wind-security/src/policy/engine.rs",
            "runtime/security/wind-security/src/sandbox/preflight.rs",
            "runtime/workspace/wind-workspace/src/authority.rs",
            "runtime/workspace/wind-workspace/src/path.rs",
            "infrastructure/adapters/wind-adapters/src/tools/pipeline/execution.rs",
        ],
        forbidden_prefixes: &["runtime/wind-runtime/", "services/router/"],
        routes: &[
            RouteExpectation {
                doc: "runtime/security/wind-security/README.md",
                span: "src/policy/engine.rs",
            },
            RouteExpectation {
                doc: "runtime/security/wind-security/README.md",
                span: "src/sandbox/preflight.rs",
            },
            RouteExpectation {
                doc: "runtime/workspace/wind-workspace/README.md",
                span: "src/authority.rs",
            },
            RouteExpectation {
                doc: "runtime/workspace/wind-workspace/README.md",
                span: "src/path.rs",
            },
            RouteExpectation {
                doc: "infrastructure/adapters/wind-adapters/README.md",
                span: "src/tools/",
            },
        ],
    },
    AcceptanceCase {
        id: "wrong-context-history",
        p14_case: None,
        prompt: "Sai context/history đưa vào model.",
        primary_capability: "agent/context",
        supporting_capabilities: &[],
        navigation_files: &[
            "agent/context/wind-context/README.md",
            "agent/context/wind-context/src/context_builder.rs",
            "agent/context/wind-context/src/history/message.rs",
            "agent/context/wind-context/src/budget/token_budget.rs",
            "agent/context/wind-context/src/instruction/set.rs",
            "agent/context/wind-context/tests/context_assembly.rs",
        ],
        primary_files: &[
            "agent/context/wind-context/src/context_builder.rs",
            "agent/context/wind-context/src/history/message.rs",
            "agent/context/wind-context/tests/context_assembly.rs",
        ],
        forbidden_prefixes: &[
            "infrastructure/adapters/",
            "infrastructure/platform/",
            "runtime/wind-runtime/",
        ],
        routes: &[
            RouteExpectation {
                doc: "agent/context/wind-context/README.md",
                span: "src/context_builder.rs",
            },
            RouteExpectation {
                doc: "agent/context/wind-context/README.md",
                span: "src/history/message.rs",
            },
        ],
    },
    AcceptanceCase {
        id: "cancelled-request-completed",
        p14_case: Some(3),
        prompt: "Cancelled request lại chuyển COMPLETED.",
        primary_capability: "agent",
        supporting_capabilities: &[],
        navigation_files: &[
            "agent/wind-agent/README.md",
            "agent/wind-agent/src/cancellation/durable.rs",
            "agent/wind-agent/src/cancellation/registry.rs",
            "agent/wind-agent/src/domain/turn_state.rs",
            "agent/wind-agent/tests/turn_state_machine.rs",
        ],
        primary_files: &[
            "agent/wind-agent/src/cancellation/durable.rs",
            "agent/wind-agent/src/domain/turn_state.rs",
            "agent/wind-agent/tests/turn_state_machine.rs",
        ],
        forbidden_prefixes: &[
            "infrastructure/adapters/",
            "infrastructure/platform/",
            "runtime/wind-runtime/",
            "services/router/",
            "agent/session/wind-session/",
        ],
        routes: &[
            RouteExpectation {
                doc: "agent/wind-agent/README.md",
                span: "src/cancellation/durable.rs",
            },
            RouteExpectation {
                doc: "agent/wind-agent/README.md",
                span: "src/domain/turn_state.rs",
            },
        ],
    },
    AcceptanceCase {
        id: "code-intelligence-index",
        p14_case: None,
        prompt: "Sửa L1/L2 index hoặc symbol extraction.",
        primary_capability: "features/coding",
        supporting_capabilities: &["infrastructure/adapters"],
        navigation_files: &[
            "features/coding/README.md",
            "features/coding/wind-code-intelligence/src/domain/records.rs",
            "features/coding/wind-code-intelligence/src/snapshot/mod.rs",
            "features/coding/wind-code-intelligence/src/query/mod.rs",
            "infrastructure/adapters/wind-adapters/src/intelligence/parser/rust.rs",
            "infrastructure/adapters/wind-adapters/src/intelligence/index/mod.rs",
        ],
        primary_files: &[
            "features/coding/wind-code-intelligence/src/domain/records.rs",
            "features/coding/wind-code-intelligence/src/snapshot/mod.rs",
            "infrastructure/adapters/wind-adapters/src/intelligence/parser/rust.rs",
            "infrastructure/adapters/wind-adapters/src/intelligence/index/mod.rs",
        ],
        forbidden_prefixes: &["infrastructure/platform/", "runtime/wind-runtime/"],
        routes: &[
            RouteExpectation {
                doc: "features/coding/README.md",
                span: "features/coding/wind-code-intelligence/src/domain/records.rs",
            },
            RouteExpectation {
                doc: "features/coding/README.md",
                span: "infrastructure/adapters/wind-adapters/src/intelligence/parser/rust.rs",
            },
        ],
    },
];

#[test]
fn capability_docs_expose_routing_table() {
    let root = workspace_root();
    let mut failures = Vec::new();

    for capability in CAPABILITY_DOCS {
        let readme = root.join(capability).join("README.md");
        let architecture = root.join(capability).join("ARCHITECTURE.md");
        if !readme.is_file() {
            failures.push(format!("{capability}/README.md is missing"));
            continue;
        }
        if !architecture.is_file() {
            failures.push(format!("{capability}/ARCHITECTURE.md is missing"));
        }
        let text = fs::read_to_string(&readme)
            .unwrap_or_else(|error| panic!("read {}: {error}", readme.display()));
        if !text.contains("## IF YOU NEED TO CHANGE") {
            failures.push(format!("{capability}/README.md has no routing section"));
            continue;
        }
        if routing_rows(&text, "## IF YOU NEED TO CHANGE").is_empty() {
            failures.push(format!("{capability}/README.md routing table is empty"));
        }
    }

    assert!(
        failures.is_empty(),
        "capability navigation docs incomplete:\n{}",
        failures.join("\n")
    );
}

#[test]
fn routing_targets_resolve() {
    let root = workspace_root();
    let mut failures = Vec::new();
    let mut checked = 0usize;

    for doc in ROUTING_DOCS {
        let doc_path = root.join(doc);
        let text = fs::read_to_string(&doc_path)
            .unwrap_or_else(|error| panic!("read {}: {error}", doc_path.display()));
        let base = crate_dir(
            doc_path
                .parent()
                .unwrap_or_else(|| panic!("{doc} has no parent")),
        );
        for row in routing_rows(&text, routing_heading(doc)) {
            let mut extra_bases = Vec::new();
            for span in row {
                if span.contains('*') || !is_path_like(&span) {
                    continue;
                }
                if resolve_span(&root, &base, &span, &mut extra_bases).is_some() {
                    checked += 1;
                } else {
                    failures.push(format!("{doc}: `{span}` does not resolve"));
                }
            }
        }
    }

    println!("[P14] routing targets resolved: {checked}");
    assert!(
        failures.is_empty(),
        "routing targets that do not resolve:\n{}",
        failures.join("\n")
    );
    assert!(
        checked >= MIN_ROUTING_TARGETS,
        "parsed only {checked} routing targets (expected >= {MIN_ROUTING_TARGETS})"
    );
}

#[test]
fn acceptance_cases_fit_navigation_budget() {
    let root = workspace_root();
    let p14_cases: BTreeSet<u8> = ACCEPTANCE_CASES
        .iter()
        .filter_map(|case| case.p14_case)
        .collect();
    assert_eq!(
        p14_cases,
        BTreeSet::from([1, 2, 3, 4]),
        "P14 test cases 1-4 must be part of the acceptance manifest"
    );

    let mut failures = Vec::new();
    for case in ACCEPTANCE_CASES {
        if case.supporting_capabilities.len() > MAX_SUPPORTING_CAPABILITIES {
            failures.push(format!(
                "{}: {} supporting capabilities (max {MAX_SUPPORTING_CAPABILITIES})",
                case.id,
                case.supporting_capabilities.len()
            ));
        }
        if case.primary_files.len() > MAX_PRIMARY_FILES {
            failures.push(format!(
                "{}: {} primary files (max {MAX_PRIMARY_FILES})",
                case.id,
                case.primary_files.len()
            ));
        }
        for file in case.primary_files {
            if !case.navigation_files.contains(file) {
                failures.push(format!(
                    "{}: primary file {file} is not in the navigation set",
                    case.id
                ));
            }
        }

        let mut context_loc = 0usize;
        let mut per_file: Vec<(&str, usize)> = Vec::new();
        let mut capabilities: BTreeSet<&str> = BTreeSet::new();
        let mut areas: BTreeSet<&str> = BTreeSet::new();
        for file in case.navigation_files {
            let path = root.join(file);
            if !path.is_file() {
                failures.push(format!("{}: missing navigation file {file}", case.id));
                continue;
            }
            let loc = count_lines(&path);
            context_loc += loc;
            per_file.push((file, loc));
            capabilities.insert(capability_of(file));
            areas.insert(file.split('/').next().expect("file path has a segment"));
            for forbidden in case.forbidden_prefixes {
                if file.starts_with(forbidden) {
                    failures.push(format!(
                        "{}: {file} is inside forbidden area {forbidden}",
                        case.id
                    ));
                }
            }
        }

        let allowed: BTreeSet<&str> = std::iter::once(case.primary_capability)
            .chain(case.supporting_capabilities.iter().copied())
            .collect();
        if !capabilities.is_subset(&allowed) {
            failures.push(format!(
                "{}: navigation set reaches undeclared capabilities {:?}",
                case.id,
                capabilities.difference(&allowed).collect::<Vec<_>>()
            ));
        }
        if areas.len() > MAX_TOP_LEVEL_AREAS {
            failures.push(format!(
                "{}: {} top-level areas (max {MAX_TOP_LEVEL_AREAS}): {:?}",
                case.id,
                areas.len(),
                areas
            ));
        }
        if context_loc > MAX_CONTEXT_LOC {
            // Name the files that consumed the budget. "context is N LOC" alone
            // sends the reader hunting through the navigation set; the split is
            // what says whether the case needs a smaller set or the set needs
            // splitting in the source tree.
            per_file.sort_by_key(|entry| std::cmp::Reverse(entry.1));
            let breakdown = per_file
                .iter()
                .map(|(file, loc)| format!("{loc:>6}  {file}"))
                .collect::<Vec<_>>()
                .join("\n");
            println!(
                "[P14] {} context breakdown (LOC desc):\n{breakdown}",
                case.id
            );
            failures.push(format!(
                "{}: context is {context_loc} LOC (max {MAX_CONTEXT_LOC})\n{breakdown}",
                case.id
            ));
        }

        println!(
            "[P14] {} {}: \"{}\" primary={} supporting={} areas={} files={} loc={}",
            case.p14_case
                .map(|number| format!("case {number}"))
                .unwrap_or_else(|| "contract".to_string()),
            case.id,
            case.prompt,
            case.primary_capability,
            case.supporting_capabilities.len(),
            areas.len(),
            case.navigation_files.len(),
            context_loc
        );
    }

    assert!(
        failures.is_empty(),
        "AI navigation budget violations:\n{}",
        failures.join("\n")
    );
}

#[test]
fn acceptance_cases_route_from_capability_readme() {
    let root = workspace_root();
    let mut failures = Vec::new();

    for case in ACCEPTANCE_CASES {
        for route in case.routes {
            let doc_path = root.join(route.doc);
            let text = fs::read_to_string(&doc_path)
                .unwrap_or_else(|error| panic!("read {}: {error}", doc_path.display()));
            let rows = routing_rows(&text, routing_heading(route.doc));
            let spans: Vec<&str> = rows.iter().flatten().map(String::as_str).collect();
            if !spans.contains(&route.span) {
                failures.push(format!(
                    "{}: {} is not in {}",
                    case.id, route.span, route.doc
                ));
                continue;
            }
            let base = crate_dir(doc_path.parent().expect("doc has a parent"));
            let mut extra_bases = Vec::new();
            if resolve_span(&root, &base, route.span, &mut extra_bases).is_none() {
                failures.push(format!(
                    "{}: {} routes to an unresolved path",
                    case.id, route.doc
                ));
            }
        }
    }

    assert!(
        failures.is_empty(),
        "acceptance cases not reachable from their capability README:\n{}",
        failures.join("\n")
    );
}

#[test]
fn agent_completion_case_never_needs_infrastructure() {
    let root = workspace_root();
    let case = ACCEPTANCE_CASES
        .iter()
        .find(|case| case.id == "agent-no-terminate")
        .expect("P14 case 1 is declared");
    let infrastructure = [
        "infrastructure/adapters/",
        "infrastructure/platform/",
        "runtime/wind-runtime/",
        "services/router/",
    ];
    for file in case.navigation_files {
        for forbidden in infrastructure {
            assert!(
                !file.starts_with(forbidden),
                "agent completion fix must not read {file}"
            );
        }
    }

    let manifest = root.join("agent/wind-agent/Cargo.toml");
    let text = fs::read_to_string(&manifest)
        .unwrap_or_else(|error| panic!("read {}: {error}", manifest.display()));
    for forbidden in [
        "wind-adapters",
        "wind-platform",
        "wind-runtime",
        "rusqlite",
        "reqwest",
    ] {
        assert!(
            !text.contains(forbidden),
            "wind-agent must not depend on {forbidden}"
        );
    }
}

/// Markdown table rows of the routing section: one `Vec` of backticked spans
/// per row, second column only. The heading match is a prefix so
/// `## IF YOU NEED TO CHANGE` and `## 2. Routing table` both work.
fn routing_rows(text: &str, heading: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut in_table = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with(heading) {
            in_table = true;
            continue;
        }
        if in_table && trimmed.starts_with("## ") {
            break;
        }
        if !in_table || !trimmed.starts_with('|') {
            continue;
        }
        let cells: Vec<&str> = trimmed.trim_matches('|').split('|').collect();
        if cells.len() < 2 {
            continue;
        }
        let row = cells[0].trim();
        if row == "IF YOU NEED TO CHANGE" || row.chars().all(|c| c == '-' || c == ':' || c == ' ') {
            continue;
        }
        rows.push(backticked(cells[1]));
    }
    rows
}

fn backticked(text: &str) -> Vec<String> {
    text.split('`')
        .skip(1)
        .step_by(2)
        .map(|span| span.trim().to_string())
        .collect()
}

/// Only spans that plausibly name a path are validated; prose and command
/// examples inside table cells are ignored.
fn is_path_like(span: &str) -> bool {
    if span.contains(' ') || span.starts_with("http") || span.starts_with('$') {
        return false;
    }
    const PREFIXES: &[&str] = &[
        "src/",
        "tests/",
        "core/",
        "agent/",
        "services/",
        "infrastructure/",
        "runtime/",
        "integrations/",
        "features/",
        "evaluation/",
        "apps/",
    ];
    PREFIXES.iter().any(|prefix| span.starts_with(prefix))
        || span.ends_with(".rs")
        || span.ends_with(".toml")
}

/// The heading that opens a document's routing table.
fn routing_heading(doc: &str) -> &'static str {
    if doc.ends_with("ai-navigation.md") {
        "## 2."
    } else {
        "## IF YOU NEED TO CHANGE"
    }
}

/// The crate a README routes relative to: the doc directory itself when it
/// owns a `Cargo.toml`, else its single crate subdirectory (`kernel` ->
/// `core/kernel/wind-kernel`).
fn crate_dir(doc_dir: &Path) -> PathBuf {
    if doc_dir.join("Cargo.toml").is_file() {
        return doc_dir.to_path_buf();
    }
    let candidates: Vec<PathBuf> = fs::read_dir(doc_dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir() && path.join("Cargo.toml").is_file())
        .collect();
    match candidates.as_slice() {
        [only] => only.clone(),
        _ => doc_dir.to_path_buf(),
    }
}

/// Resolve one routing span. A span may offer `{a,b}` alternatives and a
/// `<placeholder>` segment; both must resolve. Candidate bases are the doc's
/// crate, the repository root, and any path/crate discovered earlier in the
/// same row, which covers chained relative targets like
/// `infrastructure/adapters/wind-adapters/src/persistence/session/` + `src/.../store.rs`.
fn resolve_span(
    root: &Path,
    base: &Path,
    span: &str,
    extra_bases: &mut Vec<PathBuf>,
) -> Option<PathBuf> {
    let mut resolved = None;
    for expanded in expand_braces(span) {
        let relative = expanded.trim_end_matches('/');
        if let Some(placeholder) = relative.find('<') {
            let prefix = relative[..placeholder].trim_end_matches('/');
            let candidate = if prefix.is_empty() {
                root.to_path_buf()
            } else {
                root.join(prefix)
            };
            if !candidate.exists() {
                return None;
            }
            resolved = Some(candidate);
            continue;
        }
        let mut bases = vec![base.to_path_buf(), root.to_path_buf()];
        bases.extend(extra_bases.iter().cloned());
        let hit = bases
            .iter()
            .map(|candidate| candidate.join(relative))
            .find(|candidate| candidate.exists())?;
        if hit.is_dir() {
            extra_bases.push(hit.clone());
        }
        for ancestor in hit.ancestors() {
            let ancestor = ancestor.to_path_buf();
            if ancestor.join("Cargo.toml").is_file() && !extra_bases.contains(&ancestor) {
                extra_bases.push(ancestor);
            }
        }
        resolved = Some(hit);
    }
    resolved
}

fn expand_braces(span: &str) -> Vec<String> {
    let Some(open) = span.find('{') else {
        return vec![span.to_string()];
    };
    let Some(close) = span[open..].find('}').map(|offset| open + offset) else {
        return vec![span.to_string()];
    };
    let mut expanded = Vec::new();
    for alternative in span[open + 1..close].split(',') {
        let candidate = format!("{}{}{}", &span[..open], alternative, &span[close + 1..]);
        expanded.extend(expand_braces(&candidate));
    }
    expanded
}

fn capability_of(file: &str) -> &'static str {
    CAPABILITIES
        .iter()
        .copied()
        .find(|capability| file.starts_with(&format!("{capability}/")))
        .unwrap_or_else(|| panic!("{file} is outside every known capability root"))
}
