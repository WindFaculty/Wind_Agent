//! P19.3 durable working-set port.
//!
//! The coding loop asks the composition root to load the working set of a
//! suspended turn and to store it after every change. Persistence itself is
//! infrastructure: this crate owns only the contract and the task-scoped view
//! types.

use crate::ports::context_port::ContextWorkingSet;
use wind_kernel::{RuntimeError, TurnId};

/// Store and reload the working set of one turn (P19.3).
///
/// A working set is task/session scoped, so the turn id is the key. Loading a
/// turn with no stored working set returns `Ok(None)`; a load failure is
/// reported, never swallowed by the caller silently.
pub trait WorkingSetStore: Send + Sync {
    fn load(&self, turn_id: &TurnId) -> Result<Option<ContextWorkingSet>, RuntimeError>;
    fn save(&self, turn_id: &TurnId, working_set: &ContextWorkingSet) -> Result<(), RuntimeError>;
}
