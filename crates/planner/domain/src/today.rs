//! Today proposals: a change to the future blocks of one plan in force that
//! the user asked for on the Today view, kept until it is approved
//! (SERVER-SPEC §6.2; reference: `TodayProposalRecord` in
//! `services/api/src/application/today-service.ts` and the contract's
//! `TodayProposal` schema).
//!
//! Making a proposal changes no block. Approving it writes a new plan
//! version from its candidate blocks, after checking that nothing it was
//! made from has changed.

use crate::{CalendarDate, Id, Instant, PlanBlock, Version};

/// How long a proposal can be approved after it was made (`PROPOSAL_TTL_MS`).
pub const TODAY_PROPOSAL_TTL_MS: i64 = 24 * 60 * 60 * 1000;
/// Most blocks one reschedule may move (the contract's `maxItems`).
pub const MAX_RESCHEDULE_BLOCKS: usize = 50;
/// Longest a shrunk block may be asked to last, in minutes (the contract's
/// `targetMin` maximum).
pub const MAX_SHRINK_TARGET_MIN: i64 = 100_000;

/// What a proposal changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TodayProposalKind {
    /// One block ends earlier; its start stays.
    Shrink,
    /// Blocks move to later free time, each keeping its length.
    Reschedule,
}

impl TodayProposalKind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            TodayProposalKind::Shrink => "shrink",
            TodayProposalKind::Reschedule => "reschedule",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "shrink" => Some(TodayProposalKind::Shrink),
            "reschedule" => Some(TodayProposalKind::Reschedule),
            _ => None,
        }
    }
}

/// Where a proposal stands. Nothing writes `Expired` (the reference never
/// does either): a proposal past its `expires_at` stays `Pending` and its
/// approval is refused by the time alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TodayProposalState {
    Pending,
    Approved,
    Expired,
}

impl TodayProposalState {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            TodayProposalState::Pending => "pending",
            TodayProposalState::Approved => "approved",
            TodayProposalState::Expired => "expired",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "pending" => Some(TodayProposalState::Pending),
            "approved" => Some(TodayProposalState::Approved),
            "expired" => Some(TodayProposalState::Expired),
            _ => None,
        }
    }
}

/// One block a proposal changes, as the user is shown it
/// (`TodayProposalBlock`): the block in force and its new time.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProposedBlock {
    pub block_id: Id,
    pub task_id: Id,
    pub start_at: Instant,
    pub end_at: Instant,
}

/// A stored Today proposal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TodayProposal {
    pub id: Id,
    /// The plan whose blocks the proposal changes, in force when it was
    /// made.
    pub plan_id: Id,
    pub kind: TodayProposalKind,
    /// The day the caller was looking at; recorded, never computed with.
    pub date: CalendarDate,
    /// The plan's time zone.
    pub time_zone: String,
    /// The blocks it changes, by their original start.
    pub blocks: Vec<ProposedBlock>,
    /// Every block the approval writes: the plan's future unlocked blocks
    /// with the changed ones replaced, by start. Locked blocks are not
    /// repeated; an approval leaves them as they are.
    pub candidate_blocks: Vec<PlanBlock>,
    /// The plan's current version when the proposal was made.
    pub base_plan_version_id: Id,
    /// The plan's own version (its revision) then.
    pub base_plan_version: Version,
    /// The availability version the proposal was checked against: the
    /// current one when it was made (the reference records the plan's,
    /// SERVER-SPEC §9.6).
    pub availability_version: Version,
    pub state: TodayProposalState,
    /// The plan version its approval made; set exactly when approved.
    pub approved_version_id: Option<Id>,
    /// [`TODAY_PROPOSAL_TTL_MS`] after it was made.
    pub expires_at: Instant,
    pub version: Version,
    pub created_at: Instant,
    pub updated_at: Instant,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_and_states_read_back_their_wire_names() {
        for kind in [TodayProposalKind::Shrink, TodayProposalKind::Reschedule] {
            assert_eq!(TodayProposalKind::parse(kind.as_str()), Some(kind));
        }
        for state in [
            TodayProposalState::Pending,
            TodayProposalState::Approved,
            TodayProposalState::Expired,
        ] {
            assert_eq!(TodayProposalState::parse(state.as_str()), Some(state));
        }
        for unknown in ["", "Shrink", "move", "rejected"] {
            assert_eq!(TodayProposalKind::parse(unknown), None, "{unknown}");
            assert_eq!(TodayProposalState::parse(unknown), None, "{unknown}");
        }
    }
}
