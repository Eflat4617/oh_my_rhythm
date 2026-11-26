//! Payloads of exam preparation (DECISIONS D43, PHASE4-PLAN §2.5, task B17):
//! the exams to prepare for, what the core made for each (`ohmydate_app::
//! exams`, A18) and the plan request that schedules it. A fork addition with
//! no counterpart in the contract.
use ohmydate_app::exams::{ExamReviewInput, ExamReviewRequest, ExamReviews};
use ohmydate_app::goals::GoalSummary;
use ohmydate_app::local::OwnerZone;
use ohmydate_app::{AppError, Unit};
use ohmydate_domain::{DomainError, Id, PlanScope};
use serde::{Deserialize, Serialize};

use super::{
    Issues, PlannerCommitment, PlannerGoal, PlannerHorizon, PlannerPlanScope, PlannerTask,
};

/// One exam of `planner_prepare_exam_reviews`: an appointment of kind
/// `exam` that has not started, the minutes of study (30 to 6,000 on the
/// five-minute grid, the user's choice) and the template whose steps to use
/// (`null` for the default outline: 개념 정리 → 문제 풀이 → 최종 복습).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerExamReviewInput {
    pub exam_id: String,
    pub study_minutes: i64,
    #[serde(default)]
    pub template_id: Option<String>,
}

/// `planner_prepare_exam_reviews` argument `request`: 1 to 12 different
/// exams and the first day of study (`YYYY-MM-DD` in the zone of the
/// available hours; `null` is 14 days before the first exam).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerExamReviewRequest {
    pub exams: Vec<PlannerExamReviewInput>,
    #[serde(default)]
    pub start_date: Option<String>,
}

impl PlannerExamReviewRequest {
    /// The request as the core reads it. An id that is no id is refused
    /// under its exam (`/exams/<i>/exam_id`, `/exams/<i>/template_id`);
    /// the core checks the rest.
    pub fn to_domain(&self) -> Result<ExamReviewRequest, DomainError> {
        let mut issues = Issues::default();
        let exams: Vec<Option<ExamReviewInput>> = self
            .exams
            .iter()
            .enumerate()
            .map(|(index, exam)| {
                let exam_id = issues.id(&format!("/exams/{index}/exam_id"), &exam.exam_id);
                let template_id = match exam.template_id.as_deref() {
                    Some(text) => issues
                        .id(&format!("/exams/{index}/template_id"), text)
                        .map(Some),
                    None => Some(None),
                };
                Some(ExamReviewInput {
                    exam_id: exam_id?,
                    study_minutes: exam.study_minutes,
                    template_id: template_id?,
                })
            })
            .collect();
        let exams = issues.finish(exams)?;
        Ok(ExamReviewRequest {
            exams: exams.into_iter().flatten().collect(),
            start_date: self.start_date.clone(),
        })
    }
}

/// What a preparation made for one exam: the goal that names it
/// (`exam_commitment_id`) and its tasks in step order, each with the
/// estimate its share of the study time gave.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerExamReview {
    pub exam: PlannerCommitment,
    pub goal: PlannerGoal,
    pub tasks: Vec<PlannerTask>,
}

/// `planner_create_plan`'s `plan` for what a preparation made: every task
/// (`scope.task_ids`, exam by exam in step order) over the horizon from
/// the first day of study (or now) to the last exam's start. Passed as it
/// is, the plan asks for all three policies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerExamPlan {
    pub scope: PlannerPlanScope,
    pub horizon: PlannerHorizon,
}

/// `planner_prepare_exam_reviews`: the exams' goals and tasks, in the
/// request's order, and the plan request that schedules them.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerExamReviews {
    pub reviews: Vec<PlannerExamReview>,
    pub plan: PlannerExamPlan,
}

impl PlannerExamReviews {
    /// The answer, its tasks read on `unit`'s connection as every command
    /// returns them.
    pub fn read(unit: &Unit<'_>, made: &ExamReviews) -> Result<Self, AppError> {
        let zone = OwnerZone::of_owner(unit)?;
        let reviews = made
            .reviews
            .iter()
            .map(|review| {
                let summary = GoalSummary {
                    goal: review.goal.clone(),
                    task_ids: review
                        .tasks
                        .iter()
                        .map(|made| made.task.id.clone())
                        .collect(),
                };
                Ok(PlannerExamReview {
                    exam: PlannerCommitment::from(&review.exam),
                    goal: PlannerGoal::from(&summary),
                    tasks: review
                        .tasks
                        .iter()
                        .map(|made| PlannerTask::read(unit, &made.task, &zone))
                        .collect::<Result<_, AppError>>()?,
                })
            })
            .collect::<Result<_, AppError>>()?;
        let task_ids: Vec<Id> = made.task_ids();
        Ok(Self {
            reviews,
            plan: PlannerExamPlan {
                scope: PlannerPlanScope::from(&PlanScope::Tasks(task_ids)),
                horizon: PlannerHorizon {
                    start: made.horizon.start.to_rfc3339(),
                    end: made.horizon.end.to_rfc3339(),
                },
            },
        })
    }
}
