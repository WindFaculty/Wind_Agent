//! Deterministic test fixtures shared by G02-G05 suites (G01-08).
//!
//! Enabled through the `fixtures` feature so production builds never link test
//! doubles. Fixtures never require provider credentials, network access, a
//! database server or Python.

pub mod clock;
pub mod ids;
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

use std::path::PathBuf;

/// Repository root resolved from this crate's manifest directory.
pub fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("crates/wind-contracts has a parent parent")
        .to_path_buf()
}

/// `fixtures/` directory at the repository root.
pub fn fixtures_root() -> PathBuf {
    repo_root().join("fixtures")
}
