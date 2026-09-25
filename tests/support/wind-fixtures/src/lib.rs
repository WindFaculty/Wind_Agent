//! Deterministic test fixtures shared by the G01-G05 suites (G01-08), moved
//! here from `wind-contracts` at P11.
//!
//! Fixtures never require provider credentials, network access, a database
//! server or Python. Replace production dependencies with these doubles in
//! tests only; production code never depends on this crate.

pub mod clock;
pub mod ids;
pub mod legacy;
pub mod provider;
pub mod tool;
pub mod worker;
pub mod workspace;

pub use clock::FakeClock;
pub use ids::DeterministicIds;
pub use provider::{ProviderScenario, ProviderStep, ScriptedModelGateway};
pub use tool::{FakeToolExecutor, ToolBehavior};
pub use worker::{WorkerBehavior, WorkerFixture};
pub use workspace::TempWorkspace;

use std::fs;
use std::path::PathBuf;

/// Repository root resolved by walking up to the workspace manifest.
///
/// Ancestor-walking instead of a fixed parent count, so relocating this crate
/// under `tests/` does not silently resolve the wrong directory.
pub fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .find(|dir| {
            fs::read_to_string(dir.join("Cargo.toml"))
                .map(|text| text.contains("[workspace]"))
                .unwrap_or(false)
        })
        .expect("crate lives inside the workspace")
        .to_path_buf()
}

/// `fixtures/` directory at the repository root.
pub fn fixtures_root() -> PathBuf {
    repo_root().join("fixtures")
}
