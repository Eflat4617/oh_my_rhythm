//! Payloads of the plan commands (PHASE2-PLAN B4b, SERVER-SPEC §3.7): a plan
//! and its schedule candidates, the edit preview, an approved version and
//! its blocks, the block list. Explanations and violations travel as codes
//! with their parameters for the screen to word in Korean; the core's English
//! lines (for logs and old readers) are not sent.
use std::collections::BTreeMap;

use ohmydate_app::approvals::{ApprovedVersion, BlockEdit, EditPreview};
use ohmydate_app::blocks::BlockListQuery;
use ohmydate_app::plans::{PlanCreate, PlanView};
use ohmydate_app::Page;
use ohmydate_domain::{
    CodeParam, CodedItem, DomainError, Id, PlanBlock, PlanCandidate, PlanMetrics, PlanPolicy,
    PlanScope, PlanViolation, ScheduleBlock,
};
use serde::{Deserialize, Serialize};

use super::Issues;

/// The most blocks an edit may hold (the contract's `maxItems`).
pub const MAX_EDITED_BLOCKS: usize = 5_000;

/// A plan id given as a command argument.
pub fn plan_id(text: &str) -> Result<Id, DomainError> {
    Id::parse(text).ok_or_else(|| DomainError::invalid("plan_id", "expected a UUIDv7 id"))
}

/// A candidate id given as a command argument.
pub fn candidate_id(text: &str) -> Result<Id, DomainError> {
    Id::parse(text).ok_or_else(|| DomainError::invalid("candidate_id", "expected a UUIDv7 id"))
}

/// A schedule block id given as a command argument.
pub fn block_id(text: &str) -> Result<Id, DomainError> {
    Id::parse(text).ok_or_else(|| DomainError::invalid("id", "expected a UUIDv7 id"))
}

/// What a plan schedules: a goal's tasks (`goal_id`) or tasks named one by
/// one (`task_ids`, 1–100), exactly one of the two.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerPlanScope {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_ids: Option<Vec<String>>,
}

impl From<&PlanScope> for PlannerPlanScope {
    fn from(scope: &PlanScope) -> Self {
        match scope {
            PlanScope::Goal(id) => Self {
                goal_id: Some(id.to_string()),
                task_ids: None,
            },
            PlanScope::Tasks(ids) => Self {
                goal_id: None,
                task_ids: Some(ids.iter().map(Id::to_string).collect()),
            },
        }
    }
}

/// `[start, end)`, RFC 3339 instants in whole minutes, at most 366 days.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerHorizon {
    pub start: String,
    pub end: String,
}

/// `planner_create_plan` argument `plan` (the contract's `PlanCreate`).
/// Without `policies` the plan asks for all three.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerPlanCreate {
    pub scope: PlannerPlanScope,
    pub horizon: PlannerHorizon,
    #[serde(default)]
    pub policies: Option<Vec<String>>,
}

impl PlannerPlanCreate {
    pub fn to_domain(&self) -> Result<PlanCreate, DomainError> {
        let mut issues = Issues::default();
        let scope = match (&self.scope.goal_id, &self.scope.task_ids) {
            (Some(goal), None) => issues.id("/scope/goal_id", goal).map(PlanScope::Goal),
            (None, Some(ids)) => {
                let parsed: Vec<Option<Id>> = ids
                    .iter()
                    .enumerate()
                    .map(|(index, text)| issues.id(&format!("/scope/task_ids/{index}"), text))
                    .collect();
                parsed
                    .into_iter()
                    .collect::<Option<Vec<Id>>>()
                    .map(PlanScope::Tasks)
            }
            _ => {
                issues.push("/scope", "scope must name a goal or task ids, not both");
                None
            }
        };
        let policies = self.policies.as_ref().map(|names| {
            names
                .iter()
                .enumerate()
                .filter_map(|(index, name)| {
                    let policy = PlanPolicy::parse(name);
                    if policy.is_none() {
                        issues.push(
                            format!("/policies/{index}"),
                            "policy must be front_loaded, balanced or focus_blocked",
                        );
                    }
                    policy
                })
                .collect()
        });
        let create = scope.map(|scope| PlanCreate {
            scope,
            horizon_start: self.horizon.start.clone(),
            horizon_end: self.horizon.end.clone(),
            policies,
        });
        match create {
            Some(create) => issues.finish(create),
            // The scope did not parse, so there is an issue to report.
            None => Err(issues.finish(()).unwrap_err()),
        }
    }
}

/// A block of work: in a candidate, or in an edit of one (`task_id` a task
/// of the plan, instants in whole minutes inside its horizon).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerPlanBlock {
    pub task_id: String,
    pub start_at: String,
    pub end_at: String,
}

impl From<&PlanBlock> for PlannerPlanBlock {
    fn from(block: &PlanBlock) -> Self {
        Self {
            task_id: block.task_id.to_string(),
            start_at: block.start_at.to_rfc3339(),
            end_at: block.end_at.to_rfc3339(),
        }
    }
}

/// Edited blocks as the core reads them; `prefix` is `/blocks` or
/// `/edited_blocks`, under which faults are reported.
pub fn block_edits(
    blocks: &[PlannerPlanBlock],
    prefix: &str,
) -> Result<Vec<BlockEdit>, DomainError> {
    let mut issues = Issues::default();
    if blocks.len() > MAX_EDITED_BLOCKS {
        issues.push(prefix, "at most 5000 blocks");
        return issues.finish(Vec::new());
    }
    let edits = blocks
        .iter()
        .enumerate()
        .filter_map(|(index, block)| {
            issues
                .id(&format!("{prefix}/{index}/task_id"), &block.task_id)
                .map(|task_id| BlockEdit {
                    task_id,
                    start_at: block.start_at.clone(),
                    end_at: block.end_at.clone(),
                })
        })
        .collect();
    issues.finish(edits)
}

/// A parameter of a coded line: a number or an opaque token (an id, an
/// instant, a date, a code), never user text.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum PlannerCodeParam {
    Number(f64),
    Text(String),
}

fn params(params: &[(String, CodeParam)]) -> BTreeMap<String, PlannerCodeParam> {
    params
        .iter()
        .map(|(name, value)| {
            let value = match value {
                CodeParam::Number(number) => PlannerCodeParam::Number(*number),
                CodeParam::Text(text) => PlannerCodeParam::Text(text.clone()),
            };
            (name.clone(), value)
        })
        .collect()
}

/// One explanation line or diversity-note sentence (`policy_summary`,
/// `unplaced_minutes`, `diversity_dropped`, …) and its parameters.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerCodedItem {
    pub code: String,
    pub params: BTreeMap<String, PlannerCodeParam>,
}

impl From<&CodedItem> for PlannerCodedItem {
    fn from(item: &CodedItem) -> Self {
        Self {
            code: item.code.clone(),
            params: params(&item.params),
        }
    }
}

/// The scheduler's measures of a candidate, as it gave them: `min_slack_min`
/// is signed and may have a fraction.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct PlannerPlanMetrics {
    pub total_focus_min: f64,
    pub min_slack_min: f64,
    pub max_daily_load_min: f64,
    pub avg_daily_load_min: f64,
    pub context_switches: f64,
    pub changed_blocks: f64,
    pub deficit_min: f64,
    pub capacity_deficit_min: f64,
    pub p90_coverage_ratio: f64,
}

impl From<&PlanMetrics> for PlannerPlanMetrics {
    fn from(metrics: &PlanMetrics) -> Self {
        Self {
            total_focus_min: metrics.total_focus_min,
            min_slack_min: metrics.min_slack_min,
            max_daily_load_min: metrics.max_daily_load_min,
            avg_daily_load_min: metrics.avg_daily_load_min,
            context_switches: metrics.context_switches,
            changed_blocks: metrics.changed_blocks,
            deficit_min: metrics.deficit_min,
            capacity_deficit_min: metrics.capacity_deficit_min,
            p90_coverage_ratio: metrics.p90_coverage_ratio,
        }
    }
}

/// One schedule proposal of a plan, for one policy.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerPlanCandidate {
    pub id: String,
    pub policy: &'static str,
    /// Movable blocks only, by start: locked and past blocks are not repeated.
    pub blocks: Vec<PlannerPlanBlock>,
    pub metrics: PlannerPlanMetrics,
    pub feasible: bool,
    /// Minutes the candidate could not place.
    pub deficit_min: f64,
    /// Minutes no schedule could place, found before generating.
    pub capacity_deficit_min: f64,
    pub explanation_items: Vec<PlannerCodedItem>,
    /// Only on the first candidate of a plan.
    pub diversity_note_items: Vec<PlannerCodedItem>,
    pub generator_version: String,
    pub input_hash: String,
}

impl From<&PlanCandidate> for PlannerPlanCandidate {
    fn from(candidate: &PlanCandidate) -> Self {
        Self {
            id: candidate.id.to_string(),
            policy: candidate.policy.as_str(),
            blocks: candidate
                .blocks
                .iter()
                .map(PlannerPlanBlock::from)
                .collect(),
            metrics: PlannerPlanMetrics::from(&candidate.metrics),
            feasible: candidate.feasible,
            deficit_min: candidate.metrics.deficit_min,
            capacity_deficit_min: candidate.metrics.capacity_deficit_min,
            explanation_items: candidate
                .explanation_items
                .iter()
                .map(PlannerCodedItem::from)
                .collect(),
            diversity_note_items: candidate
                .diversity_note_items
                .iter()
                .map(PlannerCodedItem::from)
                .collect(),
            generator_version: candidate.generator_version.clone(),
            input_hash: candidate.input_hash.clone(),
        }
    }
}

/// A plan and its candidates (the contract's `Plan` without `ownerId`).
/// `version` is what `planner_regenerate_plan` and
/// `planner_preview_candidate` expect; `availability_version` the hours the
/// candidates were made for.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerPlan {
    pub id: String,
    pub scope: PlannerPlanScope,
    pub status: &'static str,
    pub current_version_id: Option<String>,
    pub availability_version: u32,
    pub horizon: PlannerHorizon,
    pub time_zone: String,
    pub candidates: Vec<PlannerPlanCandidate>,
    pub version: u32,
    pub created_at: String,
    pub updated_at: String,
}

impl From<&PlanView> for PlannerPlan {
    fn from(view: &PlanView) -> Self {
        let plan = &view.plan;
        Self {
            id: plan.id.to_string(),
            scope: PlannerPlanScope::from(&plan.scope),
            status: plan.status.as_str(),
            current_version_id: plan.current_version_id.as_ref().map(Id::to_string),
            availability_version: plan.availability_version.get(),
            horizon: PlannerHorizon {
                start: plan.horizon.start.to_rfc3339(),
                end: plan.horizon.end.to_rfc3339(),
            },
            time_zone: plan.time_zone.clone(),
            candidates: view
                .candidates
                .iter()
                .map(PlannerPlanCandidate::from)
                .collect(),
            version: plan.version.get(),
            created_at: plan.created_at.to_rfc3339(),
            updated_at: plan.updated_at.to_rfc3339(),
        }
    }
}

/// A broken rule of a schedule: `code` `H1`–`H8`, `message_code`
/// (`h1_tasks_overlap`, `h7_deficit`, …) and its parameters.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerViolation {
    pub code: String,
    pub task_id: Option<String>,
    pub message_code: String,
    pub params: BTreeMap<String, PlannerCodeParam>,
}

impl From<&PlanViolation> for PlannerViolation {
    fn from(violation: &PlanViolation) -> Self {
        Self {
            code: violation.code.clone(),
            task_id: violation.task_id.as_ref().map(Id::to_string),
            message_code: violation.message_code.clone(),
            params: params(&violation.params),
        }
    }
}

/// `planner_preview_candidate`: what the validator says of edited blocks.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerEditPreview {
    /// True when there are no violations.
    pub feasible: bool,
    pub violations: Vec<PlannerViolation>,
    /// The candidate's own shortfall; an edit does not recompute it.
    pub deficit_min: u32,
}

impl From<&EditPreview> for PlannerEditPreview {
    fn from(preview: &EditPreview) -> Self {
        Self {
            feasible: preview.feasible,
            violations: preview
                .violations
                .iter()
                .map(PlannerViolation::from)
                .collect(),
            deficit_min: preview.deficit_min,
        }
    }
}

/// An approved block (the contract's `ScheduleBlock`). `version` is what
/// `planner_set_block_lock` expects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerBlock {
    pub id: String,
    pub plan_version_id: String,
    pub task_id: String,
    pub start_at: String,
    pub end_at: String,
    pub locked: bool,
    pub status: &'static str,
    pub version: u32,
}

impl From<&ScheduleBlock> for PlannerBlock {
    fn from(block: &ScheduleBlock) -> Self {
        Self {
            id: block.id.to_string(),
            plan_version_id: block.plan_version_id.to_string(),
            task_id: block.task_id.to_string(),
            start_at: block.start_at.to_rfc3339(),
            end_at: block.end_at.to_rfc3339(),
            locked: block.locked,
            status: block.status.as_str(),
            version: block.version.get(),
        }
    }
}

/// `planner_approve_candidate`: the plan's new version and the blocks it
/// wrote, by start. Locked blocks it kept stay in their own version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerPlanVersion {
    pub id: String,
    pub plan_id: String,
    /// 1 for a plan's first approval, then one more each time.
    pub seq: u32,
    pub candidate_id: Option<String>,
    pub created_by: &'static str,
    pub availability_version: u32,
    pub version: u32,
    pub created_at: String,
    pub blocks: Vec<PlannerBlock>,
}

impl From<&ApprovedVersion> for PlannerPlanVersion {
    fn from(approved: &ApprovedVersion) -> Self {
        let version = &approved.version;
        Self {
            id: version.id.to_string(),
            plan_id: version.plan_id.to_string(),
            seq: version.seq,
            candidate_id: version.candidate_id.as_ref().map(Id::to_string),
            created_by: version.created_by.as_str(),
            availability_version: version.availability_version.get(),
            version: version.version.get(),
            created_at: version.created_at.to_rfc3339(),
            blocks: approved.blocks.iter().map(PlannerBlock::from).collect(),
        }
    }
}

/// `planner_list_blocks` argument `query`: blocks in force overlapping
/// `[from, to)` (at most 366 days), 100 a page by default, at most 500.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerBlockQuery {
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<u32>,
}

impl From<&PlannerBlockQuery> for BlockListQuery {
    fn from(query: &PlannerBlockQuery) -> Self {
        Self {
            from: query.from.clone(),
            to: query.to.clone(),
            cursor: query.cursor.clone(),
            limit: query.limit,
        }
    }
}

/// One page of `planner_list_blocks`; `next_cursor` is null on the last.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerBlockPage {
    pub items: Vec<PlannerBlock>,
    pub next_cursor: Option<String>,
}

impl From<&Page<ScheduleBlock>> for PlannerBlockPage {
    fn from(page: &Page<ScheduleBlock>) -> Self {
        Self {
            items: page.items.iter().map(PlannerBlock::from).collect(),
            next_cursor: page.next_cursor.clone(),
        }
    }
}
