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
//!
//! The five shares are *shares*, not per-section slices: several section kinds
//! draw on the same one. [`PackBudget::reserved_share`] (60% of `available`)
//! is what the split reserves; [`PackBudget::pack_cap`] is what the selector
//! can actually admit (414% of `available` on the fixed split). Both are
//! reported, so neither can be mistaken for the other.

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
    ///
    /// The ceiling is a *share*, not a per-section slice: several kinds draw on
    /// the same share, so `Primary` and `Symbols` both draw on `source`,
    /// `Architecture`/`Flow`/`Invariants` on `architecture`, and the five
    /// working-set kinds on `working_set`. `select_candidates` resets its
    /// running total per section, so those kinds really can each spend the
    /// whole share — see [`Self::pack_cap`] for what that adds up to.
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
            PackSectionKind::ActiveFiles
            | PackSectionKind::ChangedState
            | PackSectionKind::FailedVerification
            | PackSectionKind::OpenQuestions
            | PackSectionKind::Hypotheses => self.working_set,
        }
    }

    /// The shares the pack reserves out of the whole available budget.
    ///
    /// This is the number the P19.2 split is written down for: 60% of
    /// `available` (`3 + 10 + 10 + 30 + 7`), the remaining 40% belonging to
    /// instructions, history and the safety reserve. It is *not* what the pack
    /// can consume — see [`Self::pack_cap`].
    pub const fn reserved_share(&self) -> u64 {
        self.task
            .saturating_add(self.architecture)
            .saturating_add(self.relations)
            .saturating_add(self.source)
            .saturating_add(self.working_set)
    }

    /// The real total ceiling the pack may consume.
    ///
    /// This is what the name always claimed. Summing only the five shares
    /// ([`Self::reserved_share`]) understates it, because each share is spent
    /// once per section kind that draws on it, and because a section's
    /// mandatory lines are admitted up to [`Self::mandatory_cap`]. With the
    /// fixed split the twelve renderable kinds admit 3x138% = 414% of
    /// `available` between them; the previous implementation of this function
    /// reported 60%, which no code path enforced.
    ///
    /// It is a ceiling, not a forecast: `select_candidates` spends each
    /// section's budget against its own candidates, so a real pack normally
    /// lands far below it. The number exists so the budget can be reasoned
    /// about honestly, and so it cannot drift from
    /// [`Self::section_ceiling`] unnoticed.
    pub const fn pack_cap(&self) -> u64 {
        let mut total = 0u64;
        let mut index = 0;
        while index < PackSectionKind::ALL.len() {
            total = total.saturating_add(self.section_ceiling(PackSectionKind::ALL[index]));
            index += 1;
        }
        total
    }

    /// The real ceiling for one section: its own share, or the mandatory
    /// allowance when that is the larger of the two.
    pub const fn section_ceiling(&self, kind: PackSectionKind) -> u64 {
        let share = self.section_cap(kind);
        let mandatory = self.mandatory_cap(kind);
        if share > mandatory {
            share
        } else {
            mandatory
        }
    }

    /// History ceiling: history may never grow into the source share.
    pub const fn history_cap(&self) -> u64 {
        self.history
    }

    /// Ceiling for the mandatory entries of one section.
    ///
    /// Mandatory lines — what changed, what failed verification, what is still
    /// open — are the strongest signal the pack carries, so they are never
    /// fully starved. They are not unbounded either: the allowance is three
    /// times the section's own share. Note that this is *per section kind*, so
    /// it is not a promise that mandatory lines stay small next to the rest of
    /// the pack — the five working-set kinds can each admit 3x7% = 21% of
    /// `available` that way. What keeps the total honest is
    /// [`Self::pack_cap`], and what keeps a turn from silently overrunning is
    /// the whole-budget check in `build_context`. `select_candidates` still
    /// admits the first mandatory line of a section when even that does not
    /// fit, so a starved pack always states what changed.
    pub const fn mandatory_cap(&self, kind: PackSectionKind) -> u64 {
        self.section_cap(kind).saturating_mul(MANDATORY_ALLOWANCE)
    }
}

/// How many times its own share a section's mandatory lines may use.
const MANDATORY_ALLOWANCE: u64 = 3;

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
        assert_eq!(budget.reserved_share(), 600);
        assert_eq!(
            budget.pack_cap(),
            3 * 1_380,
            "the real ceiling is three times the per-kind sum, not 60% of available"
        );
    }

    /// `pack_cap` used to report `reserved_share` (60% of `available`) while
    /// the selector could admit far more. The two numbers must never collapse
    /// back into one: the aliasing is the reason the old figure lied.
    #[test]
    fn the_reported_ceiling_is_not_the_reserved_share() {
        let budget = PackBudget::for_available(1_000);
        let aliased: u64 = PackSectionKind::ALL
            .iter()
            .map(|kind| budget.section_cap(*kind))
            .sum();
        assert_eq!(
            aliased, 1_380,
            "the twelve renderable kinds draw 138% between them on their own"
        );
        assert_eq!(budget.pack_cap(), 3 * aliased);
        assert!(
            budget.pack_cap() > budget.reserved_share() * 2,
            "pack_cap {} must not read as a {}-token promise",
            budget.pack_cap(),
            budget.reserved_share()
        );
    }

    #[test]
    fn a_section_ceiling_is_the_larger_of_its_share_and_its_mandatory_allowance() {
        let budget = PackBudget::for_available(1_000);
        for kind in PackSectionKind::ALL {
            assert_eq!(
                budget.section_ceiling(kind),
                budget.mandatory_cap(kind).max(budget.section_cap(kind))
            );
        }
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

    #[test]
    fn the_mandatory_allowance_is_bounded_and_scales_with_the_section() {
        let budget = PackBudget::for_available(2_000);
        assert_eq!(
            budget.mandatory_cap(PackSectionKind::ChangedState),
            budget.working_set * 3
        );
        assert_eq!(
            budget.mandatory_cap(PackSectionKind::Primary),
            budget.source * 3
        );
        assert_eq!(
            PackBudget::for_available(0).mandatory_cap(PackSectionKind::Task),
            0,
            "the allowance never invents budget of its own"
        );
    }
}
