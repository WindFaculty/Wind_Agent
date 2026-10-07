//! Desktop V1 command modules.
//!
//! Ownership (`docs/desktop/OWNERSHIP.md` section 5): one module per feature.
//! The registry itself lives once in `src/main.rs`; a feature branch edits only
//! its own module.
//!
//! ## V1 command convention
//!
//! Every V1 command takes zero arguments or exactly one argument named
//! `query`. The Rust side deserializes it into a struct with
//! `#[serde(rename_all = "camelCase")]` — Tauri renames top-level arguments to
//! camelCase on the way in, but serde does not rename nested fields, so the
//! attribute is required for every query struct. Responses stay snake_case
//! (serde default), which matches `src/bindings.ts`.
//!
//! Foundation registered every V1 command as a stub that returns a clear
//! "not implemented" error. A backend branch replaces the stubs in its module
//! with real implementations and deletes the matching mock handlers in
//! `apps/desktop-app/src/features/<feature>/mocks/`.

pub mod agent;
pub mod app;
pub mod assets;
pub mod film;
pub mod local_decision;
pub mod mission;
pub mod onboarding;
pub mod projects;
pub mod recording;
pub mod router;
pub mod settings;

// Re-export so `main.rs` can write one glob import and keep the registry list
// bare command names (the `ui_contract` extractor parses that list; qualified
// paths would not parse).
pub use agent::*;
pub use app::*;
pub use assets::*;
pub use film::*;
pub use local_decision::*;
pub use mission::*;
pub use onboarding::*;
pub use projects::*;
pub use recording::*;
pub use router::*;
pub use settings::*;

use std::sync::Mutex;

use wind_desktop_app::{AppCore, AppError};

pub struct AppState {
    pub core: Mutex<AppCore>,
}

impl AppState {
    pub fn with<T>(
        &self,
        f: impl FnOnce(&mut AppCore) -> Result<T, AppError>,
    ) -> Result<T, String> {
        let mut guard = self
            .core
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f(&mut guard).map_err(|error| error.to_string())
    }
}

/// The one honest placeholder: a V1 command whose backend branch has not
/// landed yet. The renderer never sees this in mock mode; in real mode it is a
/// truthful "this is not wired yet" instead of empty data that could be
/// mistaken for a working feature.
pub(crate) fn not_implemented(command: &str) -> String {
    format!(
        "`{command}` is not implemented yet. It is owned by a Desktop V1 backend branch; \
         see docs/desktop/OWNERSHIP.md for the module map."
    )
}
