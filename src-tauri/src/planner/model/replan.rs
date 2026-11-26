//! Payloads of the replan commands (PHASE3-PLAN B12, SERVER-SPEC §3.13,
//! §6.7), 다시 맞추기 on the screen: a user's request for a new schedule of
//! one plan's future blocks, the proposals it and detection make with their
//! candidate and "before" side, and a proposal's rejection. Its approval
//! returns the plan's new version (`PlannerPlanVersion`). Blocks and task
//! slacks carry their task's title for the screen to name them; the
//! candidate's English explanation lines are not sent, only their codes.
use std::collections::BTreeMap;

use ohmydate_app::replan::{ReplanListQuery, ReplanRequest};
use ohmydate_app::{tasks, AppError, Page, Unit};
use ohmydate_domain::{
    DomainError, Id, ReplanBefore, ReplanCandidate, ReplanProposal, ReplanProposalState,
    ReplanReason, ReplanTrigger,
};
use serde::{Deserialize, Serialize};

use super::{Issues, PlannerCodedItem, PlannerPlanMetrics};

/// A replan proposal id given as a command argument.
pub fn replan_proposal_id(text: &str) -> Result<Id, DomainError> {
    Id::parse(text).ok_or_else(|| DomainError::invalid("id", "expected a UUIDv7 id"))
}

/// `planner_request_replan_proposal` argument `request` (the contract's
/// `ReplanRequest`): the plan, the reason that names the proposal for
/// suppression (`user_request` when absent) and 1 to 500 open tasks of the
/// plan it may move (every open task of the plan when absent).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerReplanRequest {
    pub plan_id: String,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub affected_task_ids: Option<Vec<String>>,
}

impl PlannerReplanRequest {
    pub fn to_domain(&self) -> Result<ReplanRequest, DomainError> {
        let mut issues = Issues::default();
        let plan_id = issues.id("/plan_id", &self.plan_id);
        let reason = self.reason.as_deref().and_then(|text| {
            let reason = ReplanReason::parse(text);
            if reason.is_none() {
                issues.push(
                    "/reason",
                    "reason must be deadline_slack_negative, commitment_overlap, \
                     early_completion_capacity, dependency_change or user_request",
                );
            }
            reason
        });
        let affected_task_ids = self.affected_task_ids.as_ref().map(|ids| {
            ids.iter()
                .enumerate()
                .filter_map(|(index, text)| issues.id(&format!("/affected_task_ids/{index}"), text))
                .collect()
        });
        match plan_id {
            Some(plan_id) => issues.finish(ReplanRequest {
                plan_id,
                reason,
                affected_task_ids,
            }),
            // The plan id did not parse, so there is an issue to report.
            None => Err(issues.finish(()).unwrap_err()),
        }
    }
}

/// `planner_list_replan_proposals` argument `query`: proposals newest first,
/// of one `state` or of any; `limit` 1 to 100 (20 by default), `cursor` the
/// previous page's `next_cursor`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerReplanQuery {
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<u32>,
}

impl PlannerReplanQuery {
    pub fn to_domain(&self) -> Result<ReplanListQuery, DomainError> {
        let mut issues = Issues::default();
        let state = self.state.as_deref().and_then(|text| {
            let state = ReplanProposalState::parse(text);
            if state.is_none() {
                issues.push(
                    "/state",
                    "state must be pending, approved, rejected, expired or superseded",
                );
            }
            state
        });
        issues.finish(ReplanListQuery {
            state,
            cursor: self.cursor.clone(),
            limit: self.limit,
        })
    }
}

/// Task titles read once per command: `None` for a task that was deleted.
#[derive(Default)]
struct Titles(BTreeMap<Id, Option<String>>);

impl Titles {
    fn of(&mut self, unit: &Unit<'_>, id: &Id) -> Result<Option<String>, AppError> {
        if let Some(title) = self.0.get(id) {
            return Ok(title.clone());
        }
        let title = tasks::get(unit, id)?.map(|task| task.title);
        self.0.insert(id.clone(), title.clone());
        Ok(title)
    }
}

/// What made a proposal: `kind` (`deadline_risk`, `commitment_conflict`,
/// `early_completion` from detection, `user_request` from a request), the
/// `reason` it is suppressed by, when, and the tasks it may move (in id
/// order).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerReplanTrigger {
    pub kind: &'static str,
    pub reason: &'static str,
    pub detected_at: String,
    pub affected_task_ids: Vec<String>,
}

impl From<&ReplanTrigger> for PlannerReplanTrigger {
    fn from(trigger: &ReplanTrigger) -> Self {
        Self {
            kind: trigger.kind.as_str(),
            reason: trigger.reason.as_str(),
            detected_at: trigger.detected_at.to_rfc3339(),
            affected_task_ids: trigger
                .affected_task_ids
                .iter()
                .map(Id::to_string)
                .collect(),
        }
    }
}

/// A block the candidate places: its task with the title (`None` once the
/// task was deleted) and its times.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerReplanBlock {
    pub task_id: String,
    pub title: Option<String>,
    pub start_at: String,
    pub end_at: String,
}

/// The schedule a proposal offers: the plan's future unlocked blocks as the
/// scheduler would place them now (locked blocks are kept and not repeated),
/// its measures, the blocks it changes against the change `bound`, the
/// `flags` (`infeasible`, `bound_exceeded`, `scope_extended`,
/// `capacity_deficit`: they inform, none stops an approval) and the
/// explanation as codes.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerReplanCandidate {
    pub blocks: Vec<PlannerReplanBlock>,
    pub metrics: PlannerPlanMetrics,
    pub changed_blocks: u32,
    pub bound: u32,
    pub flags: Vec<&'static str>,
    pub explanation_items: Vec<PlannerCodedItem>,
}

impl PlannerReplanCandidate {
    fn read(
        unit: &Unit<'_>,
        candidate: &ReplanCandidate,
        titles: &mut Titles,
    ) -> Result<Self, AppError> {
        Ok(Self {
            blocks: candidate
                .blocks
                .iter()
                .map(|block| {
                    Ok(PlannerReplanBlock {
                        task_id: block.task_id.to_string(),
                        title: titles.of(unit, &block.task_id)?,
                        start_at: block.start_at.to_rfc3339(),
                        end_at: block.end_at.to_rfc3339(),
                    })
                })
                .collect::<Result<_, AppError>>()?,
            metrics: PlannerPlanMetrics::from(&candidate.metrics),
            changed_blocks: candidate.changed_blocks,
            bound: candidate.bound,
            flags: candidate.flags.iter().map(|flag| flag.as_str()).collect(),
            explanation_items: candidate
                .explanation_items
                .iter()
                .map(PlannerCodedItem::from)
                .collect(),
        })
    }
}

/// A block of the before side: a block of the plan an approval replaces
/// (unlocked) or keeps (locked), as it was when the proposal was made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerReplanBeforeBlock {
    pub id: String,
    pub plan_version_id: String,
    pub task_id: String,
    pub title: Option<String>,
    pub start_at: String,
    pub end_at: String,
    pub locked: bool,
    pub status: &'static str,
    pub version: u32,
}

/// One task's slack before the change, in minutes (signed, may have a
/// fraction).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerReplanTaskSlack {
    pub task_id: String,
    pub title: Option<String>,
    pub due_at: String,
    pub slack_min: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerReplanBeforeMetrics {
    pub total_focus_min: f64,
    pub min_slack_min: f64,
    pub task_slack: Vec<PlannerReplanTaskSlack>,
}

/// The "before" of a proposal: every block of the plan from the moment it
/// was made that is neither done nor superseded, over the whole horizon, by
/// start, with its measures.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerReplanBefore {
    pub captured_at: String,
    pub blocks: Vec<PlannerReplanBeforeBlock>,
    pub metrics: PlannerReplanBeforeMetrics,
}

impl PlannerReplanBefore {
    fn read(unit: &Unit<'_>, before: &ReplanBefore, titles: &mut Titles) -> Result<Self, AppError> {
        Ok(Self {
            captured_at: before.captured_at.to_rfc3339(),
            blocks: before
                .blocks
                .iter()
                .map(|block| {
                    Ok(PlannerReplanBeforeBlock {
                        id: block.id.to_string(),
                        plan_version_id: block.plan_version_id.to_string(),
                        task_id: block.task_id.to_string(),
                        title: titles.of(unit, &block.task_id)?,
                        start_at: block.start_at.to_rfc3339(),
                        end_at: block.end_at.to_rfc3339(),
                        locked: block.locked,
                        status: block.status.as_str(),
                        version: block.version.get(),
                    })
                })
                .collect::<Result<_, AppError>>()?,
            metrics: PlannerReplanBeforeMetrics {
                total_focus_min: before.metrics.total_focus_min,
                min_slack_min: before.metrics.min_slack_min,
                task_slack: before
                    .metrics
                    .task_slack
                    .iter()
                    .map(|slack| {
                        Ok(PlannerReplanTaskSlack {
                            task_id: slack.task_id.to_string(),
                            title: titles.of(unit, &slack.task_id)?,
                            due_at: slack.due_at.to_rfc3339(),
                            slack_min: slack.slack_min,
                        })
                    })
                    .collect::<Result<_, AppError>>()?,
            },
        })
    }
}

/// A replan proposal (the contract's `ReplanProposal`, its tasks with their
/// titles): the plan whose future blocks it reschedules, `state` (`pending`
/// until approved, rejected, expired a day after it was made or when its
/// plan's version moved, or superseded by a request with the same reason),
/// its trigger, the plan version and revision it was made from, the
/// availability version `planner_approve_replan_proposal` expects, the
/// candidate, the before side (`None` when the stored snapshot does not
/// hold together: the screen then does not guess the difference) and when
/// it expires. `version` is what `planner_reject_replan_proposal` expects.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerReplanProposal {
    pub id: String,
    pub plan_id: String,
    pub state: &'static str,
    pub trigger: PlannerReplanTrigger,
    pub base_plan_version_id: String,
    pub base_plan_version: u32,
    pub availability_version: u32,
    pub candidate: PlannerReplanCandidate,
    pub before: Option<PlannerReplanBefore>,
    pub expires_at: String,
    pub version: u32,
    pub created_at: String,
}

impl PlannerReplanProposal {
    /// The proposal as the commands return it, its tasks' titles read on
    /// `unit`'s connection.
    pub fn read(unit: &Unit<'_>, proposal: &ReplanProposal) -> Result<Self, AppError> {
        Self::read_with(unit, proposal, &mut Titles::default())
    }

    fn read_with(
        unit: &Unit<'_>,
        proposal: &ReplanProposal,
        titles: &mut Titles,
    ) -> Result<Self, AppError> {
        Ok(Self {
            id: proposal.id.to_string(),
            plan_id: proposal.plan_id.to_string(),
            state: proposal.state.as_str(),
            trigger: PlannerReplanTrigger::from(&proposal.trigger),
            base_plan_version_id: proposal.base_plan_version_id.to_string(),
            base_plan_version: proposal.base_plan_version.get(),
            availability_version: proposal.availability_version.get(),
            candidate: PlannerReplanCandidate::read(unit, &proposal.candidate, titles)?,
            before: proposal
                .before
                .as_ref()
                .map(|before| PlannerReplanBefore::read(unit, before, titles))
                .transpose()?,
            expires_at: proposal.expires_at.to_rfc3339(),
            version: proposal.version.get(),
            created_at: proposal.created_at.to_rfc3339(),
        })
    }
}

/// One page of `planner_list_replan_proposals`, newest first;
/// `next_cursor` is null on the last.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerReplanProposalPage {
    pub items: Vec<PlannerReplanProposal>,
    pub next_cursor: Option<String>,
}

impl PlannerReplanProposalPage {
    /// The page as the command returns it, each task's title read once.
    pub fn read(unit: &Unit<'_>, page: &Page<ReplanProposal>) -> Result<Self, AppError> {
        let mut titles = Titles::default();
        Ok(Self {
            items: page
                .items
                .iter()
                .map(|proposal| PlannerReplanProposal::read_with(unit, proposal, &mut titles))
                .collect::<Result<_, _>>()?,
            next_cursor: page.next_cursor.clone(),
        })
    }
}
