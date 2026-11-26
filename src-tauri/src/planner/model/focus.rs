//! Payloads of the day and focus commands (PHASE2-PLAN B5, SERVER-SPEC
//! §3.9–3.10): the day of every plan in force (DECISIONS D33) with its slack
//! and risk, focus sessions and the learning sample a review leaves. Risk reasons travel as codes with
//! their values for the screen to word in Korean, as the plan payloads do.
use ohmydate_app::today::{RiskReason, Today, TodayBlock, TodayPlan};
use ohmydate_app::{tasks, AppError, Unit};
use ohmydate_domain::{
    DomainError, EstimationFeedback, Id, ReasonChip, ReviewOutcome, SessionReview, WorkSession,
};
use serde::{Deserialize, Serialize};

use super::{Issues, PlannerBlock};

/// What the desktop app calls itself when it starts a session (PHASE2-PLAN
/// §2.10); the exit pause stops only sessions it started.
pub const DESKTOP_CLIENT: &str = "desktop";

/// A work session id given as a command argument.
pub fn work_session_id(text: &str) -> Result<Id, DomainError> {
    Id::parse(text).ok_or_else(|| DomainError::invalid("id", "expected a UUIDv7 id"))
}

fn task_title(unit: &Unit<'_>, id: &Id) -> Result<Option<String>, AppError> {
    Ok(tasks::get(unit, id)?.map(|task| task.title))
}

/// A plan in force and its version (the plan's own, not a version row's
/// id): what a shrink or reschedule of its blocks takes as
/// `expected_version`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerTodayPlan {
    pub id: String,
    pub version: u32,
}

impl From<&TodayPlan> for PlannerTodayPlan {
    fn from(plan: &TodayPlan) -> Self {
        Self {
            id: plan.id.to_string(),
            version: plan.version.get(),
        }
    }
}

/// One block of the day: the approved block, its task's title (`None` when
/// the task was deleted) and the plan it belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerTodayBlock {
    #[serde(flatten)]
    pub block: PlannerBlock,
    pub title: Option<String>,
    pub plan: PlannerTodayPlan,
}

impl From<&TodayBlock> for PlannerTodayBlock {
    fn from(day: &TodayBlock) -> Self {
        Self {
            block: PlannerBlock::from(&day.block),
            title: day.title.clone(),
            plan: PlannerTodayPlan::from(&day.plan),
        }
    }
}

/// Why the day is at risk (the contract's reason tokens, split into their
/// parts): an overdue task with its title (`None` once deleted), the
/// smallest slack below zero, or the minutes still planned for the day past
/// the daily focus limit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum PlannerRiskReason {
    TaskOverdue {
        task_id: String,
        title: Option<String>,
    },
    NegativeSlack {
        minutes: i64,
    },
    DailyFocusCapExceeded {
        minutes: i64,
    },
}

/// `level` `low`, `medium` or `high`; at most 20 reasons, the overdue
/// tasks first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerTodayRisk {
    pub level: &'static str,
    pub reasons: Vec<PlannerRiskReason>,
}

/// `planner_today`: the first blocks not over of one local day of every
/// plan in force, how many it finished and has left, the slack of the dues
/// ahead and the risk over all of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerToday {
    pub date: String,
    /// The zone `date` and the blocks' days are read in: the plans' when
    /// they share one, the owner's when their zones differ, the hours'
    /// without a plan.
    pub time_zone: String,
    /// At most three, by start, whatever their plan: the day's blocks that
    /// are not over, planned and not ended or under a focus session
    /// (DECISIONS D36).
    pub blocks: Vec<PlannerTodayBlock>,
    /// The day's blocks finished (`done`), whatever their time.
    pub done_count: u32,
    /// The day's blocks not over beyond those in `blocks`.
    pub more_count: u32,
    /// Whole minutes, signed: below zero a due is at risk; 0 when no open
    /// task is due within seven days.
    pub slack_min: i64,
    pub risk: PlannerTodayRisk,
    /// Every plan in force with its version, by id; empty without one.
    pub plans: Vec<PlannerTodayPlan>,
}

impl PlannerToday {
    /// The day as the command returns it, overdue tasks' titles read on
    /// `unit`'s connection.
    pub fn read(unit: &Unit<'_>, today: &Today) -> Result<Self, AppError> {
        let reasons = today
            .risk
            .reasons
            .iter()
            .map(|reason| {
                Ok(match reason {
                    RiskReason::TaskOverdue(task_id) => PlannerRiskReason::TaskOverdue {
                        task_id: task_id.to_string(),
                        title: task_title(unit, task_id)?,
                    },
                    RiskReason::NegativeSlack(minutes) => {
                        PlannerRiskReason::NegativeSlack { minutes: *minutes }
                    }
                    RiskReason::DailyFocusCapExceeded(minutes) => {
                        PlannerRiskReason::DailyFocusCapExceeded { minutes: *minutes }
                    }
                })
            })
            .collect::<Result<_, AppError>>()?;
        Ok(Self {
            date: today.date.to_string(),
            time_zone: today.time_zone.clone(),
            blocks: today.blocks.iter().map(PlannerTodayBlock::from).collect(),
            done_count: u32::try_from(today.done_count).unwrap_or(u32::MAX),
            more_count: u32::try_from(today.more_count).unwrap_or(u32::MAX),
            slack_min: today.slack_min,
            risk: PlannerTodayRisk {
                level: today.risk.level.as_str(),
                reasons,
            },
            plans: today.plans.iter().map(PlannerTodayPlan::from).collect(),
        })
    }
}

/// `planner_start_session` argument `session`: the task to focus on and,
/// optionally, one of its approved blocks (completing the session marks it
/// done). The start time and the client name are the app's own.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerSessionStart {
    pub task_id: String,
    #[serde(default)]
    pub block_id: Option<String>,
}

impl PlannerSessionStart {
    /// The ids as the core reads them.
    pub fn ids(&self) -> Result<(Id, Option<Id>), DomainError> {
        let mut issues = Issues::default();
        let task_id = issues.id("/task_id", &self.task_id);
        let block_id = self
            .block_id
            .as_deref()
            .and_then(|text| issues.id("/block_id", text));
        // Without an issue the task id parsed.
        issues
            .finish(task_id.map(|task_id| (task_id, block_id)))?
            .ok_or_else(|| DomainError::invalid("/task_id", "expected a UUIDv7 id"))
    }
}

/// A focus session (the contract's `WorkSession`) and its task's title,
/// `None` once the task was deleted. The seconds are counted up to the
/// session's last event: while it is `active`, the focus so far is
/// `focused_sec` plus the time since `started_at` + `focused_sec` +
/// `paused_sec`. `this_device` says whether this device started it: its
/// `client_id` is this device's name (`desktop`, or its sync id once device
/// sync gave it one, `device_sync::device_name`). Another device's session
/// arrives through device sync; the exit pause leaves it to that device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerWorkSession {
    pub id: String,
    pub task_id: String,
    pub task_title: Option<String>,
    pub block_id: Option<String>,
    pub state: &'static str,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub focused_sec: i64,
    pub paused_sec: i64,
    pub client_id: String,
    pub this_device: bool,
    pub version: u32,
    pub created_at: String,
    pub updated_at: String,
}

impl PlannerWorkSession {
    pub fn read(unit: &Unit<'_>, session: &WorkSession) -> Result<Self, AppError> {
        Ok(Self {
            id: session.id.to_string(),
            task_id: session.task_id.to_string(),
            task_title: task_title(unit, &session.task_id)?,
            block_id: session.block_id.as_ref().map(Id::to_string),
            state: session.state.as_str(),
            started_at: session.started_at.to_rfc3339(),
            ended_at: session.ended_at.map(|at| at.to_rfc3339()),
            focused_sec: session.focused_sec,
            paused_sec: session.paused_sec,
            client_id: session.client_id.clone(),
            this_device: session.client_id
                == crate::device_sync::device_name(unit.connection)
                    .map_err(|error| AppError::from(ohmydate_store::StoreError::from(error)))?,
            version: session.version.get(),
            created_at: session.created_at.to_rfc3339(),
            updated_at: session.updated_at.to_rfc3339(),
        })
    }
}

/// `planner_review_session` argument `review`: `outcome` `done`,
/// `partial` or `blocked`; up to ten distinct reason chips; a private
/// note of at most 2,000 characters.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerSessionReview {
    pub outcome: String,
    #[serde(default)]
    pub reason_chips: Vec<String>,
    #[serde(default)]
    pub note: Option<String>,
}

impl PlannerSessionReview {
    pub fn to_domain(&self) -> Result<SessionReview, DomainError> {
        let mut issues = Issues::default();
        let outcome = ReviewOutcome::parse(&self.outcome);
        if outcome.is_none() {
            issues.push("/outcome", "outcome must be done, partial or blocked");
        }
        let mut reason_chips = Vec::with_capacity(self.reason_chips.len());
        for (index, text) in self.reason_chips.iter().enumerate() {
            match ReasonChip::parse(text) {
                Some(chip) => reason_chips.push(chip),
                None => issues.push(format!("/reason_chips/{index}"), "unknown reason chip"),
            }
        }
        // Without an issue the outcome parsed.
        issues
            .finish(outcome.map(|outcome| SessionReview {
                outcome,
                reason_chips,
                note: self.note.clone(),
            }))?
            .ok_or_else(|| {
                DomainError::invalid("/outcome", "outcome must be done, partial or blocked")
            })
    }
}

/// `planner_review_session`: the learning sample the review left (the
/// contract's `EstimationFeedback`). `estimated_p50` is the task's latest
/// base estimate in minutes (0 without one), `actual_focus_min` the focus of
/// all its completed sessions; `quality` after learning recomputed: `ok`, or
/// `outlier` when either is 0 or the sample is far from its group's others.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerEstimationFeedback {
    pub task_id: String,
    pub estimated_p50: i64,
    pub actual_focus_min: i64,
    pub quality: &'static str,
}

impl From<&EstimationFeedback> for PlannerEstimationFeedback {
    fn from(sample: &EstimationFeedback) -> Self {
        Self {
            task_id: sample.task_id.to_string(),
            estimated_p50: sample.estimated_p50,
            actual_focus_min: sample.actual_focus_min,
            quality: sample.quality.as_str(),
        }
    }
}
