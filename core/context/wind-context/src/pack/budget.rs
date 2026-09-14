//! P19.2 budget split: every context line has an owner, and no line can eat
//! another line's share.
//!
//! ```text
//! instructions + task + architecture + relations + source
//!     + working set + history + safety reserve
//! ```
//!
//! The pack owns the five middle lines; history is capped separately, so old
//! history can never consume the source budget. Percentages are fixed and the
//! arithmetic is integer and deterministic.

use super::PackSectionKind;

/// The fixed context budget split (P19.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackBudget {
    pub instructions: u64,
    pub task: u64,
    pub architecture: u64,
    pub relations: u64,
    pub source: u64,
    pub working_set: u64,
    pub history: u64,
    pub safety_reserve: u64,
}

impl PackBudget {
    /// Split an available input budget by the fixed P19.2 shares:
    /// instructions 10, task 3, architecture 10, relations 10, source 30,
    /// working set 7, history 10, safety reserve 20.
    pub fn for_available(available: u64) -> Self {
        let share = |percent: u64| available.saturating_mul(percent) / 100;
        Self {
            instructions: share(10),
            task: share(3),
            architecture: share(10),
            relations: share(10),
            source: share(30),
            working_set: share(7),
            history: share(10),
            safety_reserve: share(20),
        }
    }

    /// Ceiling for one section.
    pub const fn section_cap(&self, kind: PackSectionKind) -> u64 {
        match kind {
            PackSectionKind::Task => self.task,
            PackSectionKind::Architecture | PackSectionKind::Flow | PackSectionKind::Invariants => {
                self.architecture
            }
            PackSectionKind::Primary | PackSectionKind::Symbols | PackSectionKind::Evidence => {
                self.source
            }
            PackSectionKind::Dependencies => self.relations,
            PackSectionKind::ChangedState
            | PackSectionKind::FailedVerification
            | PackSectionKind::OpenQuestions
            | PackSectionKind::Hypotheses => self.working_set,
        }
    }

    /// Total ceiling the pack may consume.
    pub const fn pack_cap(&self) -> u64 {
        self.task
            .saturating_add(self.architecture)
            .saturating_add(self.relations)
            .saturating_add(self.source)
            .saturating_add(self.working_set)
    }

    /// History ceiling: history may never grow into the source share.
    pub const fn history_cap(&self) -> u64 {
        self.history
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares_are_fixed_and_add_up() {
        let budget = PackBudget::for_available(1_000);
        assert_eq!(budget.instructions, 100);
        assert_eq!(budget.task, 30);
        assert_eq!(budget.architecture, 100);
        assert_eq!(budget.relations, 100);
        assert_eq!(budget.source, 300);
        assert_eq!(budget.working_set, 70);
        assert_eq!(budget.history, 100);
        assert_eq!(budget.safety_reserve, 200);
        assert_eq!(budget.pack_cap(), 600);
    }

    #[test]
    fn sections_map_to_their_owning_share() {
        let budget = PackBudget::for_available(1_000);
        assert_eq!(budget.section_cap(PackSectionKind::Task), budget.task);
        assert_eq!(
            budget.section_cap(PackSectionKind::Invariants),
            budget.architecture
        );
        assert_eq!(budget.section_cap(PackSectionKind::Evidence), budget.source);
        assert_eq!(
            budget.section_cap(PackSectionKind::Dependencies),
            budget.relations
        );
        assert_eq!(
            budget.section_cap(PackSectionKind::FailedVerification),
            budget.working_set
        );
    }
}
