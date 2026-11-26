//! Goals and estimates: what an approved intake leaves behind for planning.

use crate::{CalendarDate, Id, Instant, StepKind, Version};

/// Lifecycle of a goal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GoalStatus {
    Active,
    Completed,
    Archived,
}

impl GoalStatus {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            GoalStatus::Active => "active",
            GoalStatus::Completed => "completed",
            GoalStatus::Archived => "archived",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "active" => Some(GoalStatus::Active),
            "completed" => Some(GoalStatus::Completed),
            "archived" => Some(GoalStatus::Archived),
            _ => None,
        }
    }
}

/// What a plan is for. An intake makes one, named after its title, unless it
/// is given an existing goal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Goal {
    pub id: Id,
    pub title: String,
    pub target_date: Option<CalendarDate>,
    pub status: GoalStatus,
    /// The exam (an appointment of kind `exam`) the goal prepares for: set
    /// only by an exam preparation (fork field, PHASE4-PLAN §2.5).
    pub exam_commitment_id: Option<Id>,
    pub version: Version,
    pub created_at: Instant,
    pub updated_at: Instant,
    pub deleted_at: Option<Instant>,
}

/// The goal a task belongs to and its place in the goal's list: an approval
/// numbers its tasks by step after the goal's earlier tasks. It replaces the
/// reference's approval ledger (`intake_approval_step`, blueprint §6.5).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TaskGoal {
    pub goal_id: Id,
    pub position: u32,
}

/// What an approval knows of a task it made (`task_step`): its intake
/// session and step, the step's kind and the template the user confirmed.
/// Estimation learning groups samples by it (PHASE3-PLAN §2.6); it replaces
/// the reference's approval ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskStep {
    pub task_id: Id,
    pub session_id: Id,
    pub step_key: String,
    pub kind: StepKind,
    pub template_id: Option<Id>,
    pub version: Version,
    pub created_at: Instant,
    pub updated_at: Instant,
}

/// How an estimate was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EstimateMethod {
    Prior,
    Template,
    /// The user's own numbers (an edited draft estimate, later the history).
    Personal,
    Llm,
}

impl EstimateMethod {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            EstimateMethod::Prior => "prior",
            EstimateMethod::Template => "template",
            EstimateMethod::Personal => "personal",
            EstimateMethod::Llm => "llm",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "prior" => Some(EstimateMethod::Prior),
            "template" => Some(EstimateMethod::Template),
            "personal" => Some(EstimateMethod::Personal),
            "llm" => Some(EstimateMethod::Llm),
            _ => None,
        }
    }
}

/// A task's duration estimate. One per task is current; older ones are
/// history.
#[derive(Debug, Clone, PartialEq)]
pub struct Estimate {
    pub id: Id,
    pub task_id: Id,
    pub p50_minutes: u32,
    pub p90_minutes: u32,
    pub method: EstimateMethod,
    /// 0 to 1.
    pub confidence: f64,
    pub is_current: bool,
    /// A base estimate: one an approval or the user made, which learning
    /// corrects. Learning's own rows are not bases; it always starts again
    /// from the task's latest base (PHASE3-PLAN §2.6).
    pub is_base: bool,
    pub version: Version,
    pub created_at: Instant,
    pub updated_at: Instant,
}

/// The scheduler's grid: every estimate is a multiple of five minutes.
pub const ESTIMATE_GRID_MINUTES: u32 = 5;
/// Largest estimate kept, in minutes.
pub const MAX_ESTIMATE_MINUTES: u32 = 100_000;

/// Rounds up to the grid (`roundUpToGrid` in `packages/domain/src/estimation.ts`):
/// at least one grid step, at most [`MAX_ESTIMATE_MINUTES`].
#[must_use]
pub fn round_up_to_grid(minutes: u32) -> u32 {
    if minutes <= ESTIMATE_GRID_MINUTES {
        return ESTIMATE_GRID_MINUTES;
    }
    minutes
        .div_ceil(ESTIMATE_GRID_MINUTES)
        .saturating_mul(ESTIMATE_GRID_MINUTES)
        .min(MAX_ESTIMATE_MINUTES)
}

/// Where a first estimate comes from (`coldStartEstimate`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EstimateSource {
    /// The user changed the draft's estimate, or stated the task's estimate:
    /// `personal`, confidence 0.5.
    User,
    /// A template or the manual draft: `template`, confidence 0.6.
    Template,
    /// An AI draft's estimate the user kept: inflated by
    /// [`crate::LLM_COLD_START_FACTOR`], `llm`, confidence 0.3.
    Llm,
}

/// An estimate's numbers on the grid, with P90 never below P50: a first
/// estimate, or what learning makes of one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColdStartEstimate {
    pub p50_minutes: u32,
    pub p90_minutes: u32,
    pub method: EstimateMethod,
    pub confidence: f64,
}

#[must_use]
pub fn cold_start_estimate(
    p50_minutes: u32,
    p90_minutes: u32,
    source: EstimateSource,
) -> ColdStartEstimate {
    let factor = match source {
        EstimateSource::Llm => crate::LLM_COLD_START_FACTOR,
        EstimateSource::User | EstimateSource::Template => 1.0,
    };
    let (p50, p90) = crate::grid_interval(
        f64::from(p50_minutes) * factor,
        f64::from(p90_minutes) * factor,
    );
    let (method, confidence) = match source {
        EstimateSource::User => (EstimateMethod::Personal, 0.5),
        EstimateSource::Template => (EstimateMethod::Template, 0.6),
        EstimateSource::Llm => (EstimateMethod::Llm, crate::LLM_COLD_START_MAX_CONFIDENCE),
    };
    ColdStartEstimate {
        p50_minutes: p50,
        p90_minutes: p90,
        method,
        confidence,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for status in [
            GoalStatus::Active,
            GoalStatus::Completed,
            GoalStatus::Archived,
        ] {
            assert_eq!(GoalStatus::parse(status.as_str()), Some(status));
        }
        for method in [
            EstimateMethod::Prior,
            EstimateMethod::Template,
            EstimateMethod::Personal,
            EstimateMethod::Llm,
        ] {
            assert_eq!(EstimateMethod::parse(method.as_str()), Some(method));
        }
        assert_eq!(GoalStatus::parse("deleted"), None);
        assert_eq!(EstimateMethod::parse("guess"), None);
    }

    #[test]
    fn estimates_land_on_the_five_minute_grid() {
        for (minutes, grid) in [
            (0, 5),
            (1, 5),
            (5, 5),
            (6, 10),
            (30, 30),
            (31, 35),
            (299, 300),
        ] {
            assert_eq!(round_up_to_grid(minutes), grid, "{minutes}");
        }
        assert_eq!(round_up_to_grid(u32::MAX), MAX_ESTIMATE_MINUTES);
    }

    #[test]
    fn cold_start_methods_and_confidence_follow_the_source() {
        let template = cold_start_estimate(31, 58, EstimateSource::Template);
        assert_eq!(
            (template.p50_minutes, template.p90_minutes, template.method),
            (35, 60, EstimateMethod::Template)
        );
        assert!((template.confidence - 0.6).abs() < f64::EPSILON);
        let user = cold_start_estimate(42, 40, EstimateSource::User);
        assert_eq!(
            (user.p50_minutes, user.p90_minutes, user.method),
            (45, 45, EstimateMethod::Personal),
            "P90 is lifted to P50"
        );
        assert!((user.confidence - 0.5).abs() < f64::EPSILON);
    }
}
