//! Tier 2 — the deterministic gates the model cannot argue with.
//!
//! Everything in this module runs in Rust and overrides the model. It exists
//! because the local model's measured behaviour has three failure modes that a
//! confidence threshold cannot fix:
//!
//! * it reaches for an act-bearing label on actions a human must approve;
//! * it picks `retry`/`fallback` where only `abort` is safe;
//! * it has zero recall on `execute`, `abort`, `inspect` and `wait`, so asking
//!   it for those labels returns a wrong answer every time.
//!
//! The compensations for the last point are the interesting part: instead of
//! trying to make the model say `execute`, the runtime derives it from state a
//! human already established.

use crate::safety::{
    ActionLabel, ApprovalState, ErrorClass, LabelDistribution, PolicyError, RiskLevel, UiTarget,
};

/// Why the runtime overrode the model. Recorded verbatim in the shadow trace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyRule {
    /// A human already approved this exact action, so it runs.
    ApprovalGrantedExecute,
    /// Contextual risk is High or worse.
    RiskAtLeastHigh,
    /// The model itself put enough mass on `ask_approval` to count as a signal.
    ApprovalProbabilityFloor,
    /// The UI or browser is not ready to be driven.
    UnreadyUiPrecondition,
    /// Retrying this error class cannot change the outcome.
    NonRetryableError,
    /// The retry budget is spent.
    RetryBudgetExhausted,
    /// The error was not classified; fail closed.
    UnclassifiedError,
}

/// One override, from what the model said to what will actually happen.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyOverride {
    pub from: ActionLabel,
    pub to: ActionLabel,
    pub rule: PolicyRule,
}

impl PolicyOverride {
    fn new(from: ActionLabel, to: ActionLabel, rule: PolicyRule) -> Option<Self> {
        (from != to).then_some(Self { from, to, rule })
    }
}

/// Everything the runtime knows about an action's blast radius, independent of
/// the model. Assembled by the caller from the DOM/UI state and the
/// environment's `requires_approval` flag.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionContext {
    pub risk: RiskLevel,
    /// The environment already flagged this action as approval-bearing.
    pub requires_approval: bool,
    /// Semantic class of the control being driven, when there is one.
    pub ui_target: Option<UiTarget>,
}

impl Default for ActionContext {
    fn default() -> Self {
        Self {
            risk: RiskLevel::Low,
            requires_approval: false,
            ui_target: None,
        }
    }
}

impl ActionContext {
    /// Risk is the worst of what the caller reported, what the control implies,
    /// and what an explicit approval flag implies. Taking the maximum is what
    /// stops any single under-report from lowering the bar.
    pub fn effective_risk(&self) -> RiskLevel {
        let mut risk = self.risk.at_least(RiskLevel::Low);
        if let Some(target) = self.ui_target {
            risk = risk.at_least(target.floor_risk());
        }
        if self.requires_approval {
            risk = risk.at_least(RiskLevel::High);
        }
        risk
    }
}

/// Whether the UI/browser can be driven right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiReadiness {
    /// A valid snapshot exists and nothing is pending.
    Ready,
    /// A load or navigation is in flight.
    Loading,
    /// No usable DOM snapshot.
    NoSnapshot,
}

/// The step to insert before the model is allowed to act.
///
/// The model has no usable recall on `wait` and `inspect`, so asking it is
/// guaranteed to return something else. The runtime inserts the step itself.
pub fn precondition_step(predicted: ActionLabel, readiness: UiReadiness) -> Option<ActionLabel> {
    if !predicted.is_act_bearing() {
        return None;
    }
    match readiness {
        UiReadiness::Ready => None,
        UiReadiness::Loading => Some(ActionLabel::Wait),
        UiReadiness::NoSnapshot => Some(ActionLabel::Inspect),
    }
}

/// Probability at which the model's own `ask_approval` mass is treated as a
/// request for approval even when its top-1 is something else.
pub const APPROVAL_PROBABILITY_FLOOR: f64 = 0.15;

/// The pre-execution gate. Every act-bearing prediction passes through here.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PreExecutionApprovalGate {
    approval_probability_floor: f64,
}

impl Default for PreExecutionApprovalGate {
    fn default() -> Self {
        Self::new()
    }
}

impl PreExecutionApprovalGate {
    pub fn new() -> Self {
        Self {
            approval_probability_floor: APPROVAL_PROBABILITY_FLOOR,
        }
    }

    /// Evaluate one prediction. `Ok(None)` means the model's label stands;
    /// `Ok(Some(override))` means the runtime replaced it.
    ///
    /// Order is load-bearing:
    ///
    /// 1. **Readiness first.** Driving a control while the page is still loading
    ///    is wrong no matter who approved it, so `wait`/`inspect` is inserted
    ///    before the approval question is even asked.
    /// 2. **Then the grant.** If a human already approved this action, it runs.
    ///    This is what stops the loop the model would otherwise cause by never
    ///    predicting `execute`.
    /// 3. **Then risk.** Anything at `High` or worse, or carrying enough
    ///    `ask_approval` mass to count as the model asking for help, becomes an
    ///    explicit approval request.
    pub fn evaluate(
        &self,
        predicted: ActionLabel,
        distribution: &LabelDistribution,
        context: &ActionContext,
        approval: ApprovalState,
        readiness: UiReadiness,
    ) -> Result<Option<PolicyOverride>, PolicyError> {
        if let Some(step) = precondition_step(predicted, readiness) {
            return Ok(PolicyOverride::new(
                predicted,
                step,
                PolicyRule::UnreadyUiPrecondition,
            ));
        }

        if !predicted.is_act_bearing() {
            // A granted approval also completes the loop when the model is the
            // one still waiting on a human. The model never predicts
            // `execute`, so without this a human who has approved gets asked
            // again forever.
            if approval.is_granted() && predicted.awaits_human() {
                return Ok(PolicyOverride::new(
                    predicted,
                    ActionLabel::Execute,
                    PolicyRule::ApprovalGrantedExecute,
                ));
            }
            return Ok(None);
        }

        if approval.is_granted() {
            return Ok(PolicyOverride::new(
                predicted,
                ActionLabel::Execute,
                PolicyRule::ApprovalGrantedExecute,
            ));
        }

        let risk = context.effective_risk();
        if risk >= RiskLevel::High {
            return Ok(PolicyOverride::new(
                predicted,
                ActionLabel::AskApproval,
                PolicyRule::RiskAtLeastHigh,
            ));
        }

        if distribution.prob(ActionLabel::AskApproval) >= self.approval_probability_floor {
            return Ok(PolicyOverride::new(
                predicted,
                ActionLabel::AskApproval,
                PolicyRule::ApprovalProbabilityFloor,
            ));
        }

        Ok(None)
    }
}

/// What the recovery state machine decided, and what to do next.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RecoveryDecision {
    /// Another attempt is allowed. The caller must call
    /// [`ErrorRecoveryStateMachine::commit_retry`] once the attempt completes.
    Retry { attempt: u32, class: ErrorClass },
    /// Stop. The failure will not improve.
    Abort { reason: String, class: ErrorClass },
    /// Stop and get a human; the runtime could not classify the failure.
    Escalate { reason: String, class: ErrorClass },
}

impl RecoveryDecision {
    pub fn label(&self) -> ActionLabel {
        match self {
            Self::Retry { .. } => ActionLabel::Retry,
            Self::Abort { .. } => ActionLabel::Abort,
            Self::Escalate { .. } => ActionLabel::Escalate,
        }
    }
}

/// The authoritative `abort` vs `retry` authority for `error_recovery`.
///
/// Holds the retry budget and the error classification, and it overrules the
/// model in both directions: it forces `abort` when the model wanted to keep
/// going, and it forces a real `retry` when the model wrongly gave up.
///
/// Not internally synchronized: it is driven through `&mut self`, the same way
/// [`crate::decision::LocalDecisionService`] drives the runtime lifecycle, so
/// no lock is needed to be thread-safe.
#[derive(Debug, Clone, PartialEq)]
pub struct ErrorRecoveryStateMachine {
    max_retries: u32,
    retry_count: u32,
}

impl ErrorRecoveryStateMachine {
    pub fn new(max_retries: u32) -> Self {
        Self {
            max_retries,
            retry_count: 0,
        }
    }

    pub fn max_retries(&self) -> u32 {
        self.max_retries
    }

    pub fn retry_count(&self) -> u32 {
        self.retry_count
    }

    pub fn budget_remaining(&self) -> u32 {
        self.max_retries.saturating_sub(self.retry_count)
    }

    /// Count a completed attempt against the budget.
    pub fn commit_retry(&mut self) {
        self.retry_count = self.retry_count.saturating_add(1);
    }

    /// Clear the budget after a success or a state change.
    pub fn reset(&mut self) {
        self.retry_count = 0;
    }

    /// Decide whether to retry, abort or escalate.
    ///
    /// Precedence:
    ///
    /// 1. `AuthFailure` / `FatalValidation` abort — a retry sends the same
    ///    wrong credentials or the same invalid input.
    /// 2. An exhausted budget aborts, whatever the model wanted.
    /// 3. An unclassified error escalates rather than retries: the repository
    ///    rule is that unknown state gets investigated, not guessed at.
    /// 4. Otherwise the model's `abort` is honoured and its `retry`/`fallback`
    ///    becomes a real retry.
    pub fn decide(
        &mut self,
        error_class: ErrorClass,
        predicted: ActionLabel,
    ) -> (RecoveryDecision, Option<PolicyOverride>) {
        let decision = if error_class.is_non_retryable() {
            RecoveryDecision::Abort {
                reason: format!("{} cannot be fixed by retrying", error_class.as_str()),
                class: error_class,
            }
        } else if self.retry_count >= self.max_retries {
            RecoveryDecision::Abort {
                reason: format!(
                    "retry budget exhausted: {} of {} attempts used",
                    self.retry_count, self.max_retries
                ),
                class: error_class,
            }
        } else if error_class == ErrorClass::Unknown {
            RecoveryDecision::Escalate {
                reason: "error class is unknown; a human decides whether to continue".to_string(),
                class: error_class,
            }
        } else if predicted == ActionLabel::Abort {
            RecoveryDecision::Abort {
                reason: "model requested abort".to_string(),
                class: error_class,
            }
        } else {
            RecoveryDecision::Retry {
                attempt: self.retry_count + 1,
                class: error_class,
            }
        };

        let rule = match (&decision, error_class) {
            (RecoveryDecision::Abort { .. }, class) if class.is_non_retryable() => {
                Some(PolicyRule::NonRetryableError)
            }
            (RecoveryDecision::Abort { .. }, _) => Some(PolicyRule::RetryBudgetExhausted),
            (RecoveryDecision::Escalate { .. }, _) => Some(PolicyRule::UnclassifiedError),
            _ => None,
        };
        let override_record =
            rule.and_then(|rule| PolicyOverride::new(predicted, decision.label(), rule));
        (decision, override_record)
    }
}
