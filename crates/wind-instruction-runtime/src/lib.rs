//! Minimal instruction runtime (G03-06).
//!
//! Owns the instruction ordering invariant:
//!
//! ```text
//! Product/System -> Workspace -> Session -> Task/Turn -> Conversation -> Input
//! ```
//!
//! Only runtime-owned, trusted sources may be pushed here. File, tool, model,
//! memory or external content is untrusted data and must go through the
//! conversation/history channel, never through [`InstructionSet`].

use std::fmt;
use thiserror::Error;

/// Instruction precedence scope, ordered from broadest to narrowest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum InstructionScope {
    Product,
    Workspace,
    Session,
    TaskTurn,
}

impl InstructionScope {
    pub const fn rank(self) -> u8 {
        match self {
            InstructionScope::Product => 0,
            InstructionScope::Workspace => 1,
            InstructionScope::Session => 2,
            InstructionScope::TaskTurn => 3,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            InstructionScope::Product => "product",
            InstructionScope::Workspace => "workspace",
            InstructionScope::Session => "session",
            InstructionScope::TaskTurn => "task_turn",
        }
    }
}

impl fmt::Display for InstructionScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One trusted instruction block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstructionSource {
    pub scope: InstructionScope,
    pub text: String,
    pub source_ref: Option<String>,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum InstructionError {
    #[error("instruction text for {scope} must be non-empty")]
    EmptyText { scope: InstructionScope },
    #[error("instruction order violation: cannot add {found} after {previous}")]
    OrderViolation {
        previous: InstructionScope,
        found: InstructionScope,
    },
}

/// Ordered, append-only instruction blocks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstructionSet {
    sources: Vec<InstructionSource>,
}

impl InstructionSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// Append an instruction. Scopes must be pushed in non-decreasing
    /// precedence order; a narrower scope can never be followed by a broader
    /// one, which keeps precedence deterministic and auditable.
    pub fn push(
        &mut self,
        scope: InstructionScope,
        text: impl Into<String>,
        source_ref: Option<String>,
    ) -> Result<(), InstructionError> {
        let text = text.into();
        if text.trim().is_empty() {
            return Err(InstructionError::EmptyText { scope });
        }
        if let Some(previous) = self.sources.last() {
            if scope.rank() < previous.scope.rank() {
                return Err(InstructionError::OrderViolation {
                    previous: previous.scope,
                    found: scope,
                });
            }
        }
        self.sources.push(InstructionSource {
            scope,
            text,
            source_ref,
        });
        Ok(())
    }

    pub fn sources(&self) -> &[InstructionSource] {
        &self.sources
    }

    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }

    pub fn len(&self) -> usize {
        self.sources.len()
    }

    /// Render the system instruction block in precedence order.
    pub fn system_prompt(&self) -> String {
        self.sources
            .iter()
            .map(|source| source.text.trim().to_string())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    /// An empty instruction set still produces a safe baseline product rule.
    pub fn with_product_default(product_text: impl Into<String>) -> Self {
        let mut set = Self::new();
        set.push(InstructionScope::Product, product_text, None)
            .expect("non-empty product instruction");
        set
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_scope_ordering() {
        let mut set = InstructionSet::new();
        set.push(InstructionScope::Product, "product", None)
            .unwrap();
        set.push(InstructionScope::Workspace, "workspace", None)
            .unwrap();
        set.push(InstructionScope::TaskTurn, "turn", None).unwrap();
        assert!(set.push(InstructionScope::Product, "late", None).is_err());
    }

    #[test]
    fn rejects_empty_instructions() {
        let mut set = InstructionSet::new();
        assert!(set.push(InstructionScope::Product, "   ", None).is_err());
    }

    #[test]
    fn renders_in_precedence_order() {
        let mut set = InstructionSet::new();
        set.push(InstructionScope::Product, "P", None).unwrap();
        set.push(InstructionScope::Session, "S", None).unwrap();
        assert_eq!(set.system_prompt(), "P\n\nS");
    }
}
