//! Replan proposals ("다시 맞추기"): a new schedule for the future blocks of
//! one plan in force, proposed when the plan no longer fits what happened
//! (an appointment over a block, a deadline at risk, work finished early) or
//! when the user asks, and kept until it is approved, rejected, replaced or
//! too old (SERVER-SPEC §3.13, §6.7; reference: `ReplanProposalRecord` in
//! `services/api/src/application/replan-service.ts`, `replan-before.ts`,
//! `replan-errors.ts` and the contract's `ReplanProposal` schema).
//!
//! Making a proposal changes no block. Approving it writes the plan's next
//! version from its candidate, after checking that nothing it was made from
//! has changed.

use crate::{
    BlockStatus, CodedItem, DomainError, Id, Instant, PlanBlock, PlanMetrics, PlanPolicy, Version,
    ensure_no_nul, utf16_len,
};

const MINUTE_MS: i64 = 60_000;
const DAY_MS: i64 = 24 * 60 * MINUTE_MS;

/// Most proposals made on one local day, whatever became of them
/// (`REPLAN_DAILY_CAP`).
pub const REPLAN_DAILY_CAP: u32 = 2;
/// Most early-completion proposals made on one local day
/// (`EARLY_COMPLETION_DAILY_CAP`).
pub const EARLY_COMPLETION_DAILY_CAP: u32 = 1;
/// How long a rejection keeps its reason from being proposed again
/// (`REPLAN_SUPPRESSION_MS`).
pub const REPLAN_SUPPRESSION_MS: i64 = DAY_MS;
/// How long a proposal can be approved after it was made
/// (`REPLAN_PROPOSAL_TTL_MS`).
pub const REPLAN_PROPOSAL_TTL_MS: i64 = DAY_MS;
/// Most task ids a trigger or a request names (the contract's `maxItems`).
pub const MAX_REPLAN_AFFECTED_TASKS: usize = 500;
/// Longest rejection reason, in UTF-16 units (the contract's `maxLength`).
pub const MAX_REPLAN_REJECT_REASON_LENGTH: usize = 500;
/// Most explanation lines a candidate keeps, and the longest line in UTF-16
/// units.
pub const MAX_REPLAN_EXPLANATION_LINES: usize = 50;
pub const MAX_REPLAN_EXPLANATION_LENGTH: usize = 500;
/// Most edited blocks an approval may name (the contract's `maxItems`).
pub const MAX_REPLAN_EDITED_BLOCKS: usize = 5_000;

/// What made a proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReplanTriggerKind {
    /// A task cannot finish its P90 before its due with the blocks it has.
    DeadlineRisk,
    /// A future block overlaps an appointment.
    CommitmentConflict,
    /// A task has more future blocks than it still needs.
    EarlyCompletion,
    /// The user asked.
    UserRequest,
}

impl ReplanTriggerKind {
    pub const ALL: [ReplanTriggerKind; 4] = [
        ReplanTriggerKind::DeadlineRisk,
        ReplanTriggerKind::CommitmentConflict,
        ReplanTriggerKind::EarlyCompletion,
        ReplanTriggerKind::UserRequest,
    ];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            ReplanTriggerKind::DeadlineRisk => "deadline_risk",
            ReplanTriggerKind::CommitmentConflict => "commitment_conflict",
            ReplanTriggerKind::EarlyCompletion => "early_completion",
            ReplanTriggerKind::UserRequest => "user_request",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }
}

/// Why a proposal was made: the key of the one-pending-per-reason rule and
/// of a rejection's suppression. Detection gives the first three; a request
/// may name any of the five (`dependency_change` is only ever requested).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ReplanReason {
    DeadlineSlackNegative,
    CommitmentOverlap,
    EarlyCompletionCapacity,
    DependencyChange,
    UserRequest,
}

impl ReplanReason {
    pub const ALL: [ReplanReason; 5] = [
        ReplanReason::DeadlineSlackNegative,
        ReplanReason::CommitmentOverlap,
        ReplanReason::EarlyCompletionCapacity,
        ReplanReason::DependencyChange,
        ReplanReason::UserRequest,
    ];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            ReplanReason::DeadlineSlackNegative => "deadline_slack_negative",
            ReplanReason::CommitmentOverlap => "commitment_overlap",
            ReplanReason::EarlyCompletionCapacity => "early_completion_capacity",
            ReplanReason::DependencyChange => "dependency_change",
            ReplanReason::UserRequest => "user_request",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|reason| reason.as_str() == value)
    }
}

/// Where a proposal stands: `Pending` until it is approved, rejected, past
/// its expiry or its plan's version moved (`Expired`), or replaced by a
/// request with the same reason (`Superseded`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReplanProposalState {
    Pending,
    Approved,
    Rejected,
    Expired,
    Superseded,
}

impl ReplanProposalState {
    pub const ALL: [ReplanProposalState; 5] = [
        ReplanProposalState::Pending,
        ReplanProposalState::Approved,
        ReplanProposalState::Rejected,
        ReplanProposalState::Expired,
        ReplanProposalState::Superseded,
    ];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            ReplanProposalState::Pending => "pending",
            ReplanProposalState::Approved => "approved",
            ReplanProposalState::Rejected => "rejected",
            ReplanProposalState::Expired => "expired",
            ReplanProposalState::Superseded => "superseded",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.as_str() == value)
    }
}

/// What the candidate tells the user beyond its blocks. Flags inform; none
/// of them stops an approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReplanFlag {
    /// The scheduler's validator found the candidate wanting.
    Infeasible,
    /// It changes more blocks than the change bound allows.
    BoundExceeded,
    /// It changes tasks outside the affected ones and those depending on them.
    ScopeExtended,
    /// The available time is short of the work before generation.
    CapacityDeficit,
}

impl ReplanFlag {
    pub const ALL: [ReplanFlag; 4] = [
        ReplanFlag::Infeasible,
        ReplanFlag::BoundExceeded,
        ReplanFlag::ScopeExtended,
        ReplanFlag::CapacityDeficit,
    ];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            ReplanFlag::Infeasible => "infeasible",
            ReplanFlag::BoundExceeded => "bound_exceeded",
            ReplanFlag::ScopeExtended => "scope_extended",
            ReplanFlag::CapacityDeficit => "capacity_deficit",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|flag| flag.as_str() == value)
    }
}

/// What made a proposal and which tasks it may move (`ReplanTrigger`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplanTrigger {
    pub kind: ReplanTriggerKind,
    pub reason: ReplanReason,
    pub detected_at: Instant,
    /// Without repeats, in id order; at most [`MAX_REPLAN_AFFECTED_TASKS`].
    pub affected_task_ids: Vec<Id>,
}

/// The schedule a proposal offers (`ReplanCandidate`): the plan's future
/// unlocked blocks as the scheduler would place them now, with what the
/// scheduler measured and said of them.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplanCandidate {
    /// Movable blocks only, as the scheduler gave them. Locked blocks are
    /// not repeated: an approval keeps them as they are.
    pub blocks: Vec<PlanBlock>,
    pub metrics: PlanMetrics,
    /// The scheduler's count of changed blocks (`metrics.changed_blocks`).
    pub changed_blocks: u32,
    /// 2 × the future blocks of the tasks in scope or changed, + 2.
    pub bound: u32,
    /// In the order infeasible, bound exceeded, scope extended, capacity
    /// deficit.
    pub flags: Vec<ReplanFlag>,
    /// At most [`MAX_REPLAN_EXPLANATION_LINES`] English lines of at most
    /// [`MAX_REPLAN_EXPLANATION_LENGTH`] UTF-16 units.
    pub explanation: Vec<String>,
    pub explanation_items: Vec<CodedItem>,
}

/// One block of the "before" side: a block the approval replaces or keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplanBeforeBlock {
    pub id: Id,
    pub plan_version_id: Id,
    pub task_id: Id,
    pub start_at: Instant,
    pub end_at: Instant,
    pub locked: bool,
    pub status: BlockStatus,
    pub version: Version,
}

/// One task's slack before the change, in minutes (may have a fraction).
#[derive(Debug, Clone, PartialEq)]
pub struct ReplanTaskSlack {
    pub task_id: Id,
    pub due_at: Instant,
    pub slack_min: f64,
}

/// The before side's measures, by the scheduler's candidate rules.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplanBeforeMetrics {
    /// Minutes of every occupied interval; never negative.
    pub total_focus_min: f64,
    pub min_slack_min: f64,
    pub task_slack: Vec<ReplanTaskSlack>,
}

/// The authoritative "before" of a proposal (`ReplanBefore`, FU-70): every
/// block of the plan the approval would replace or keep, across the whole
/// horizon, so nothing has to be guessed from a calendar window.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplanBefore {
    /// When the proposal was computed.
    pub captured_at: Instant,
    /// By start, end and id.
    pub blocks: Vec<ReplanBeforeBlock>,
    pub metrics: ReplanBeforeMetrics,
}

/// A stored replan proposal. A rejection's optional reason is the user's
/// own text: it is stored with the row but never read back into this type,
/// so it cannot reach a response or a log.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplanProposal {
    pub id: Id,
    /// The plan whose future blocks it reschedules.
    pub plan_id: Id,
    pub trigger: ReplanTrigger,
    /// The plan's current version when it was computed.
    pub base_plan_version_id: Id,
    /// The plan's own version (its revision) then (`basePlanVersion`).
    pub base_plan_version: Version,
    /// The availability version it was computed with.
    pub availability_version: Version,
    pub candidate: ReplanCandidate,
    /// `None` when the stored snapshot does not hold together: a client
    /// then says the comparison is unavailable rather than guess (FU-72).
    pub before: Option<ReplanBefore>,
    /// The policy of the scheduler candidate it chose (stored, not shown).
    pub policy: PlanPolicy,
    pub state: ReplanProposalState,
    /// The plan version its approval made; set exactly when approved.
    pub result_plan_version_id: Option<Id>,
    /// [`REPLAN_PROPOSAL_TTL_MS`] after it was made.
    pub expires_at: Instant,
    pub version: Version,
    pub created_at: Instant,
    pub updated_at: Instant,
}

/// Why a request is held back (`ReplanSuppressedError`'s cause).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SuppressionCause {
    /// The same reason was rejected less than a day ago.
    Suppressed,
    /// The local day's proposals are used up (the early-completion cap
    /// answers the same).
    DailyCap,
}

/// Seconds a held-back request should wait: until `until`, rounded up,
/// at least 1 (the `Retry-After` of `replan_suppressed`).
#[must_use]
pub fn retry_after_sec(until: Instant, now: Instant) -> u64 {
    let wait_ms = until.epoch_ms().saturating_sub(now.epoch_ms());
    let seconds = wait_ms.saturating_add(999).div_euclid(1_000);
    u64::try_from(seconds).unwrap_or(0).max(1)
}

/// Checks a rejection's reason (`ReplanReject.reason`): at most
/// [`MAX_REPLAN_REJECT_REASON_LENGTH`] UTF-16 units and no NUL. 422 under
/// `/reason`.
pub fn validate_reject_reason(reason: &str) -> Result<(), DomainError> {
    if utf16_len(reason) > MAX_REPLAN_REJECT_REASON_LENGTH {
        return Err(DomainError::invalid(
            "/reason",
            &format!("reason must be at most {MAX_REPLAN_REJECT_REASON_LENGTH} characters"),
        ));
    }
    ensure_no_nul("/reason", reason)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(epoch_ms: i64) -> Instant {
        Instant::from_epoch_ms(epoch_ms).unwrap()
    }

    #[test]
    fn names_read_back_their_wire_names() {
        for kind in ReplanTriggerKind::ALL {
            assert_eq!(ReplanTriggerKind::parse(kind.as_str()), Some(kind));
        }
        for reason in ReplanReason::ALL {
            assert_eq!(ReplanReason::parse(reason.as_str()), Some(reason));
        }
        for state in ReplanProposalState::ALL {
            assert_eq!(ReplanProposalState::parse(state.as_str()), Some(state));
        }
        for flag in ReplanFlag::ALL {
            assert_eq!(ReplanFlag::parse(flag.as_str()), Some(flag));
        }
        for unknown in ["", "Pending", "user-request", "deadline"] {
            assert_eq!(ReplanTriggerKind::parse(unknown), None, "{unknown}");
            assert_eq!(ReplanReason::parse(unknown), None, "{unknown}");
            assert_eq!(ReplanProposalState::parse(unknown), None, "{unknown}");
            assert_eq!(ReplanFlag::parse(unknown), None, "{unknown}");
        }
        assert_eq!(
            ReplanReason::ALL.map(ReplanReason::as_str),
            [
                "deadline_slack_negative",
                "commitment_overlap",
                "early_completion_capacity",
                "dependency_change",
                "user_request",
            ]
        );
    }

    // replan-errors.ts: `Math.max(1, Math.ceil(retryAfterSec))`.
    #[test]
    fn the_wait_is_rounded_up_to_whole_seconds_and_never_below_one() {
        let now = at(1_000_000);
        assert_eq!(retry_after_sec(at(1_000_000 + 86_400_000), now), 86_400);
        assert_eq!(retry_after_sec(at(1_000_000 + 1_001), now), 2);
        assert_eq!(retry_after_sec(at(1_000_000 + 1_000), now), 1);
        assert_eq!(retry_after_sec(at(1_000_000 + 1), now), 1);
        assert_eq!(retry_after_sec(now, now), 1);
        assert_eq!(retry_after_sec(at(0), now), 1);
    }

    #[test]
    fn a_rejection_reason_is_500_utf16_units_without_nul() {
        assert_eq!(validate_reject_reason(""), Ok(()));
        assert_eq!(validate_reject_reason(&"가".repeat(500)), Ok(()));
        let paths = |error: DomainError| match error {
            DomainError::ValidationFailed(issues) => issues
                .into_iter()
                .map(|issue| issue.path)
                .collect::<Vec<_>>(),
            other => panic!("expected validation_failed, got {other:?}"),
        };
        assert_eq!(
            paths(validate_reject_reason(&"a".repeat(501)).unwrap_err()),
            ["/reason"]
        );
        // A character outside the BMP counts twice.
        assert_eq!(
            paths(validate_reject_reason(&"😀".repeat(251)).unwrap_err()),
            ["/reason"]
        );
        assert_eq!(
            paths(validate_reject_reason("not\0now").unwrap_err()),
            ["/reason"]
        );
    }
}
