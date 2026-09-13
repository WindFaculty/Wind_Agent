//! Instruction precedence scope.

use std::fmt;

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
