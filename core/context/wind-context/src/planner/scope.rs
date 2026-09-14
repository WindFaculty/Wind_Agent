//! P18.1 task scope: how far a change is expected to reach.
//!
//! ```text
//! S0 symbol        one symbol
//! S1 file          one file
//! S2 component     one subsystem/module inside a capability
//! S3 subsystem     multiple subsystems/capabilities
//! S4 cross-system  the whole workspace
//! ```
//!
//! Scope is derived from the plan targets, never from a model score.

use std::fmt;

/// Reach of one task (P18.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum ScopeLevel {
    /// S0: one symbol.
    #[default]
    Symbol,
    /// S1: one file.
    File,
    /// S2: one component (a module directory inside a capability).
    Component,
    /// S3: one or two subsystems (capabilities).
    Subsystem,
    /// S4: cross-system.
    CrossSystem,
}

impl ScopeLevel {
    pub const ALL: [Self; 5] = [
        Self::Symbol,
        Self::File,
        Self::Component,
        Self::Subsystem,
        Self::CrossSystem,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Symbol => "S0",
            Self::File => "S1",
            Self::Component => "S2",
            Self::Subsystem => "S3",
            Self::CrossSystem => "S4",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|scope| scope.as_str() == value)
    }

    /// Retrieval depth (hops) the scope justifies.
    pub const fn depth(self) -> u32 {
        match self {
            Self::Symbol | Self::File => 1,
            Self::Component => 2,
            Self::Subsystem => 3,
            Self::CrossSystem => 4,
        }
    }
}

impl fmt::Display for ScopeLevel {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// The reach of the resolved targets. `symbols` counts distinct target
/// symbols, `files` distinct target files, `components` distinct module
/// directories and `areas` distinct capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScopeSignals {
    pub symbols: usize,
    pub files: usize,
    pub components: usize,
    pub areas: usize,
}

/// P18.1: classify the scope from target reach. Deterministic and monotone:
/// a wider signal set can only widen the scope.
pub fn classify_scope(signals: ScopeSignals) -> ScopeLevel {
    let ScopeSignals {
        symbols,
        files,
        components,
        areas,
    } = signals;
    if areas >= 3 {
        return ScopeLevel::CrossSystem;
    }
    if areas == 2 {
        return ScopeLevel::Subsystem;
    }
    if files > 4 || components >= 3 {
        return ScopeLevel::Subsystem;
    }
    if files > 1 || components == 2 {
        return ScopeLevel::Component;
    }
    if symbols > 0 && files <= 1 {
        return ScopeLevel::Symbol;
    }
    ScopeLevel::File
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_roundtrip() {
        for scope in ScopeLevel::ALL {
            assert_eq!(ScopeLevel::parse(scope.as_str()), Some(scope));
        }
        assert_eq!(ScopeLevel::parse("S5"), None);
    }

    #[test]
    fn scope_grows_with_reach() {
        assert_eq!(classify_scope(ScopeSignals::default()), ScopeLevel::File);
        assert_eq!(
            classify_scope(ScopeSignals {
                symbols: 1,
                files: 1,
                ..ScopeSignals::default()
            }),
            ScopeLevel::Symbol
        );
        assert_eq!(
            classify_scope(ScopeSignals {
                files: 2,
                components: 1,
                ..ScopeSignals::default()
            }),
            ScopeLevel::Component
        );
        assert_eq!(
            classify_scope(ScopeSignals {
                files: 3,
                components: 2,
                areas: 1,
                ..ScopeSignals::default()
            }),
            ScopeLevel::Component
        );
        assert_eq!(
            classify_scope(ScopeSignals {
                files: 5,
                components: 2,
                areas: 1,
                ..ScopeSignals::default()
            }),
            ScopeLevel::Subsystem
        );
        assert_eq!(
            classify_scope(ScopeSignals {
                files: 2,
                areas: 2,
                ..ScopeSignals::default()
            }),
            ScopeLevel::Subsystem
        );
        assert_eq!(
            classify_scope(ScopeSignals {
                areas: 3,
                ..ScopeSignals::default()
            }),
            ScopeLevel::CrossSystem
        );
    }
}
