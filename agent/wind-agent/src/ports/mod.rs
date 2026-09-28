//! Ports the agent capability consumes from the composition root.
//!
//! The agent owns the turn state authority and completion semantics; the
//! composition root supplies persistence, model transport, context assembly,
//! tool dispatch, event publication and verification transport through these
//! interfaces. Nothing here mentions a concrete database, provider or OS API.
//!
//! ## The contract is split in two — this is the thing to know first
//!
//! There is **no single object** that holds all ten ports. Reading
//! [`crate::facade::AgentRuntime`] alone will make you conclude you have seen
//! the whole contract, and you have not. Five live on the facade, five live on
//! [`crate::execution::execution_loop::CodingLoop`], and wiring one agent means
//! touching both:
//!
//! | Held by | Ports | Wired at |
//! |---|---|---|
//! | [`AgentRuntime`](crate::facade::AgentRuntime) | `turn_repository`, `session_reader`, `event_publisher`, `model_port`, `context_port` | `composition/providers.rs` |
//! | [`CodingLoop`](crate::execution::execution_loop::CodingLoop) | `tool_port`, `verifier_port`, `verification_targets`, `working_set_store`, `mutation_gate` | `composition/tooling.rs` |
//!
//! Of the five on the loop, four are **optional** and default to "not
//! configured" (`verifier`, `verification_targets`, `mutation_gate`,
//! `working_set_store`) — see `CodingLoop::new` and the `with_*` builders. A
//! missing one is not a compile error, it is a silently weaker loop, so a new
//! mandatory port should be given a builder that does not take an `Option`.
//!
//! ## Dependency direction
//!
//! `ports/` is an **inner** layer: it imports `domain/`, `events` and external
//! capability vocabularies, and it never imports `execution/`, `facade`,
//! `verification/`, `recovery/` or `cancelled`-style outer layers. The real
//! arrows point *inwards* — `execution/` and `facade` import `ports`, never the
//! reverse. `ARCHITECTURE.md` draws this diagram with the arrow the other way;
//! the code is the authority.
//!
//! ## Inventory
//!
//! Every module below is re-exported from the crate root. The list is checked
//! against the directory by `inventory_lists_every_module`, so adding a port
//! without documenting it here fails the test run.
//!
//! | Module | Question it answers | Owner |
//! |---|---|---|
//! | `turn_repository` | What is durably true about a turn? | composition root |
//! | `session_reader` | May this session start a turn? | session capability |
//! | `model_port` | How does one request reach a provider? | composition root |
//! | `context_port` | What does the model actually see? | composition root |
//! | `event_publisher` | How does a committed event leave the agent? | composition root |
//! | `tool_port` | How does a tool call leave the agent? | composition root |
//! | `verifier_port` | What did the deterministic checks say? | this crate / tests |
//! | `verification_targets` | Which deterministic checks should run? | composition root |
//! | `working_set_store` | What was the working set before the crash? | composition root |
//! | `mutation_gate` | May this edit dispatch at all? | composition root |

pub mod context_port;
pub mod event_publisher;
pub mod model_port;
pub mod mutation_gate;
pub mod session_reader;
pub mod tool_port;
pub mod turn_repository;
pub mod verification_targets;
pub mod verifier_port;
pub mod working_set_store;

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::{Path, PathBuf};

    /// Every module that `src/ports/` exposes, named the way the inventory
    /// table above must name it (directory modules count as one entry).
    fn declared_modules() -> BTreeSet<String> {
        [
            "context_port",
            "event_publisher",
            "model_port",
            "mutation_gate",
            "session_reader",
            "tool_port",
            "turn_repository",
            "verification_targets",
            "verifier_port",
            "working_set_store",
        ]
        .into_iter()
        .map(str::to_string)
        .collect()
    }

    /// Modules named in the inventory table, parsed back out of this file's
    /// own doc comment so the table cannot drift from the code silently.
    ///
    /// Deliberately unfiltered: a row naming a module that does not exist must
    /// be reported, so this returns whatever the first column claims, not
    /// whatever happens to be declared.
    fn documented_modules() -> BTreeSet<String> {
        include_str!("mod.rs")
            .lines()
            .filter_map(|line| {
                let rest = line.trim().strip_prefix("//! | `")?;
                let name = rest.split('`').next()?;
                Some(name.to_string())
            })
            .collect()
    }

    /// Module names for everything directly under `src/ports/`: the stem of a
    /// `.rs` file, or the directory name of a directory module. `mod.rs` itself
    /// is the map, not a module it lists.
    fn modules_on_disk(root: &Path) -> BTreeSet<String> {
        let mut found = BTreeSet::new();
        let Ok(entries) = fs::read_dir(root) else {
            return found;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if path.join("mod.rs").is_file() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    found.insert(name);
                }
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
                continue;
            };
            if stem != "mod" && path.extension().is_some_and(|ext| ext == "rs") {
                found.insert(stem.to_string());
            }
        }
        found
    }

    fn ports_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src")
            .join("ports")
    }

    /// Adding a port module without adding a row to the inventory is exactly
    /// how `ARCHITECTURE.md` came to list 7 of 10 ports while `mod.rs` had 10.
    #[test]
    fn inventory_lists_every_module() {
        let on_disk = modules_on_disk(&ports_dir());
        let declared = declared_modules();
        let documented = documented_modules();

        let undocumented: Vec<_> = declared.difference(&documented).collect();
        assert!(
            undocumented.is_empty(),
            "ports declared but missing a row in the inventory table in src/ports/mod.rs: {undocumented:?}"
        );

        let undeclared: Vec<_> = on_disk.difference(&declared).collect();
        assert!(
            undeclared.is_empty(),
            "modules present in src/ports/ but not declared with `pub mod` in src/ports/mod.rs: {undeclared:?}"
        );

        let missing: Vec<_> = declared.difference(&on_disk).collect();
        assert!(
            missing.is_empty(),
            "modules declared in src/ports/mod.rs but absent from src/ports/: {missing:?}"
        );

        let phantom: Vec<_> = documented.difference(&declared).collect();
        assert!(
            phantom.is_empty(),
            "inventory rows in src/ports/mod.rs naming a module that is not declared: {phantom:?}"
        );
    }

    /// Every module must be reachable from the crate root, because that is the
    /// path composition roots and tests actually import.
    #[test]
    fn every_port_module_is_re_exported_at_the_crate_root() {
        let lib = include_str!("../lib.rs");
        for module in declared_modules() {
            assert!(
                lib.contains(&format!("ports::{module}::")),
                "no `pub use ports::{module}::` in src/lib.rs — the module is unreachable by name"
            );
        }
    }
}
