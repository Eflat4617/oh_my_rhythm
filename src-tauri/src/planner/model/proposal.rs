//! Payloads of the today proposal commands (PHASE2-PLAN B7, SERVER-SPEC
//! §6.2): shorten one block of a plan in force or move some of one plan's
//! later, as a proposal that changes nothing until it is approved.
use ohmydate_app::today_proposals::{TodayReschedule, TodayShrink};
use ohmydate_app::{tasks, AppError, Unit};
use ohmydate_domain::{DomainError, Id, TodayProposal};
use serde::{Deserialize, Serialize};

use super::Issues;

/// What the core says of a block id that names no block of a plan in force;
/// a malformed id names none either.
const NOT_A_PLAN_BLOCK: &str = "blockId must name an active-plan block";

/// A today proposal id given as a command argument.
pub fn proposal_id(text: &str) -> Result<Id, DomainError> {
    Id::parse(text).ok_or_else(|| DomainError::invalid("id", "expected a UUIDv7 id"))
}

/// `planner_shrink_today` argument `shrink`: the block to shorten and its
/// new length in minutes from the same start (1 to its current length).
/// `date` is the day the screen shows (`planner_today`'s `date`); it is
/// recorded, not computed with.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerTodayShrink {
    pub date: String,
    pub block_id: String,
    pub target_min: i64,
}

impl PlannerTodayShrink {
    pub fn to_domain(&self) -> Result<TodayShrink, DomainError> {
        let mut issues = Issues::default();
        let block_id = Id::parse(&self.block_id);
        if block_id.is_none() {
            issues.push("/block_id", NOT_A_PLAN_BLOCK);
        }
        // Without an issue the block id parsed.
        issues
            .finish(block_id.map(|block_id| TodayShrink {
                date: self.date.clone(),
                block_id,
                target_min: self.target_min,
            }))?
            .ok_or_else(|| DomainError::invalid("/block_id", NOT_A_PLAN_BLOCK))
    }
}

/// `planner_reschedule_today` argument `reschedule`: 1 to 50 blocks to move
/// later, each keeping its length; with `to_date` (a local day inside the
/// plan's horizon) the search for room starts at that day, which is not a
/// limit. `date` is recorded, as for a shrink.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerTodayReschedule {
    pub date: String,
    pub block_ids: Vec<String>,
    #[serde(default)]
    pub to_date: Option<String>,
}

impl PlannerTodayReschedule {
    pub fn to_domain(&self) -> Result<TodayReschedule, DomainError> {
        let mut issues = Issues::default();
        let mut block_ids = Vec::with_capacity(self.block_ids.len());
        for (index, text) in self.block_ids.iter().enumerate() {
            match Id::parse(text) {
                Some(id) => block_ids.push(id),
                None => issues.push(format!("/block_ids/{index}"), NOT_A_PLAN_BLOCK),
            }
        }
        issues.finish(TodayReschedule {
            date: self.date.clone(),
            block_ids,
            to_date: self.to_date.clone(),
        })
    }
}

/// One changed block of a proposal: the block it replaces, its task with the
/// title (`None` once the task was deleted) and its new times.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerProposedBlock {
    pub block_id: String,
    pub task_id: String,
    pub title: Option<String>,
    pub start_at: String,
    pub end_at: String,
}

/// A pending proposal (the contract's `TodayProposal`, the changed blocks
/// with their titles): the plan whose blocks it changes, `kind` `shrink` or
/// `reschedule`, the changed blocks in their original start order, the plan
/// version it was made from, the availability version
/// `planner_approve_today_proposal` expects, and when it expires (a day after
/// it was made). Its own `version` is always 1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerTodayProposal {
    pub id: String,
    pub plan_id: String,
    pub kind: &'static str,
    pub date: String,
    pub time_zone: String,
    pub base_plan_version_id: String,
    pub availability_version: u32,
    pub blocks: Vec<PlannerProposedBlock>,
    pub expires_at: String,
    pub version: u32,
    pub created_at: String,
}

impl PlannerTodayProposal {
    /// The proposal as the commands return it, its tasks' titles read on
    /// `unit`'s connection.
    pub fn read(unit: &Unit<'_>, proposal: &TodayProposal) -> Result<Self, AppError> {
        let blocks = proposal
            .blocks
            .iter()
            .map(|block| {
                Ok(PlannerProposedBlock {
                    block_id: block.block_id.to_string(),
                    task_id: block.task_id.to_string(),
                    title: tasks::get(unit, &block.task_id)?.map(|task| task.title),
                    start_at: block.start_at.to_rfc3339(),
                    end_at: block.end_at.to_rfc3339(),
                })
            })
            .collect::<Result<_, AppError>>()?;
        Ok(Self {
            id: proposal.id.to_string(),
            plan_id: proposal.plan_id.to_string(),
            kind: proposal.kind.as_str(),
            date: proposal.date.to_string(),
            time_zone: proposal.time_zone.clone(),
            base_plan_version_id: proposal.base_plan_version_id.to_string(),
            availability_version: proposal.availability_version.get(),
            blocks,
            expires_at: proposal.expires_at.to_rfc3339(),
            version: proposal.version.get(),
            created_at: proposal.created_at.to_rfc3339(),
        })
    }
}
