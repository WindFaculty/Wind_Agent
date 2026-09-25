//! P15 optimization policy: duplicate suppression, loop detection, tool
//! economy and verification caching.
//!
//! P15 is the first phase allowed to change runtime behavior. The defaults are
//! the optimized policy; each knob exists so tests (and a future config file)
//! can disable one optimization without touching the loop.

/// Tunables for the P15 agent-loop optimizations.
#[derive(Debug, Clone)]
pub struct LoopPolicy {
    /// How many recent executed read-only calls stay candidates for duplicate
    /// suppression.
    pub duplicate_window: usize,
    /// Suppress re-execution of an identical read-only call whose result is
    /// still valid (no effectful action observed since it ran).
    pub duplicate_suppression: bool,
    /// How many recent model steps the loop detector keeps.
    pub loop_window: usize,
    /// How many times an identical step must repeat before it is a loop.
    pub loop_repeat_threshold: usize,
    /// How many times the loop detector nudges the model before failing the
    /// turn. `0` fails on the first detection.
    pub max_loop_nudges: u32,
    /// Track the task-scoped working set and feed it to the P19 Context Pack
    /// through the context port (replaces the P15 tool-economy digest).
    pub working_set: bool,
    /// Reuse a verification result while no effectful action happened since it
    /// ran. A passed result therefore completes without re-running checks.
    pub verification_cache: bool,
}

impl Default for LoopPolicy {
    fn default() -> Self {
        Self {
            duplicate_window: 12,
            duplicate_suppression: true,
            loop_window: 8,
            loop_repeat_threshold: 3,
            max_loop_nudges: 1,
            working_set: true,
            verification_cache: true,
        }
    }
}
