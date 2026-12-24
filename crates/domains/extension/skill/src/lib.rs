//! Agent Skills as files: reading `SKILL.md`, finding skills in a workspace, the
//! profile and the program itself, and the catalog a model gets to see.

mod bundled;
mod catalog;
mod discovery;
mod format;
mod read;

pub use bundled::*;
pub use catalog::*;
pub use discovery::*;
pub use format::*;
pub use read::SkillFiles;
