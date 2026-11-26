//! Exam preparation (DECISIONS D43, PHASE4-PLAN §2.5, task A18).
//!
//! A fork addition with no counterpart in the contract or the reference. The
//! user picks exams (appointments of kind `exam`, D38) and, for each, the
//! minutes of study and the steps: the default outline (concepts 40 % →
//! problems 40 % → final review 20 %) or one of their templates.
//! [`prepare_reviews`] writes, in one transaction, a goal per exam that names
//! it (`exam_commitment_id`, target date the exam's day) and one task per
//! step under it, due at the exam's start, each waiting for the step before,
//! with the study time split over the steps as their estimates. The caller
//! then plans those tasks ([`crate::plans::create`] with the `{taskIds}`
//! scope of [`ExamReviews::task_ids`] over [`ExamReviews::horizon`]) and the
//! existing candidate and approval flow follows. No scheduler policy is added
//! (D43): the dues and the dependencies place the work back from each exam.
//!
//! No `task_step` is written (it names an intake session, and there is
//! none), so estimation learning counts these tasks in the owner-wide group
//! only. Like an intake approval, the preparation does not run learning.

use ohmydate_domain::{
    CalendarDate, Commitment, CommitmentKind, DEFAULT_STUDY_LEAD_DAYS, DecompositionStep,
    DomainError, ESTIMATE_GRID_MINUTES, Estimate, ExamOutlineText, Goal, GoalStatus, Id, Instant,
    MAX_EXAMS_PER_PREPARATION, MAX_PLAN_HORIZON_DAYS, MAX_SCOPE_TASKS, OutputLanguage, PlanHorizon,
    Task, TaskCreate, TaskGoal, TaskPriority, Version, approval_order, approved_task_description,
    exam_outline, exam_title, split_study_minutes, stated_estimate, validate_study_minutes,
};
use ohmydate_store::{StoreError, commitments as commitment_rows, estimates, goals, templates};

use crate::goals::GoalSummary;
use crate::intake::{DEFAULT_INTAKE_PRIORITY, atomically, goal_positions, language};
use crate::local::OwnerZone;
use crate::{AppError, Unit, availability};

const MINUTE_MS: i64 = 60_000;
const DAY_MS: i64 = 24 * 60 * MINUTE_MS;

/// The 409 reason when an exam already has a live active goal. English and
/// free of user text, as every reason is; the app chooses its words by it.
pub const EXAM_PREPARED_REASON: &str = "a live goal already prepares for the exam";

/// One exam to prepare for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExamReviewInput {
    /// An appointment of kind `exam`.
    pub exam_id: Id,
    /// Minutes of study, 30 to 6,000 on the five-minute grid. The user
    /// chooses them; nothing is made up.
    pub study_minutes: i64,
    /// The template whose steps to use; `None` is the default outline.
    pub template_id: Option<Id>,
}

/// A request to prepare for exams.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExamReviewRequest {
    /// 1 to 12 different exams, in the order the answer keeps.
    pub exams: Vec<ExamReviewInput>,
    /// `YYYY-MM-DD`, the first day of study in the zone of the available
    /// hours; `None` is 14 days before the first exam. Only the answer's
    /// horizon depends on it.
    pub start_date: Option<String>,
}

/// A task a preparation made and its estimate.
#[derive(Debug, Clone, PartialEq)]
pub struct ReviewTask {
    pub task: Task,
    pub estimate: Estimate,
}

/// What a preparation made for one exam.
#[derive(Debug, Clone, PartialEq)]
pub struct ExamReview {
    pub exam: Commitment,
    pub goal: Goal,
    /// In step order (the goal's positions).
    pub tasks: Vec<ReviewTask>,
}

/// What a preparation made, and the horizon to plan it over.
#[derive(Debug, Clone, PartialEq)]
pub struct ExamReviews {
    /// In the request's order.
    pub reviews: Vec<ExamReview>,
    /// From the first day of study at 00:00 in the zone of the available
    /// hours (now, rounded up to the minute, when that has passed) to the
    /// last exam's start: a horizon [`crate::plans::create`] accepts.
    pub horizon: PlanHorizon,
}

impl ExamReviews {
    /// Every task made, exam by exam in step order: the `{taskIds}` scope
    /// of the plan that follows.
    #[must_use]
    pub fn task_ids(&self) -> Vec<Id> {
        self.reviews
            .iter()
            .flat_map(|review| review.tasks.iter().map(|made| made.task.id.clone()))
            .collect()
    }
}

/// An exam checked and its steps sized, before anything is written.
struct Sized {
    exam: Commitment,
    steps: Vec<DecompositionStep>,
    /// Per step, in `steps` order.
    minutes: Vec<u32>,
}

fn invalid(path: &str, message: &str) -> AppError {
    DomainError::invalid(path, message).into()
}

fn floor_minute(at: Instant) -> Option<Instant> {
    Instant::from_epoch_ms(at.epoch_ms().div_euclid(MINUTE_MS) * MINUTE_MS)
}

fn ceil_minute(at: Instant) -> Option<Instant> {
    let floor = floor_minute(at)?;
    if floor == at {
        Some(at)
    } else {
        floor.checked_add_ms(MINUTE_MS)
    }
}

/// The horizon of the plan that follows. A refusal points at `/startDate`
/// when the request named the day, else at `/exams`.
fn study_horizon(
    unit: &Unit<'_>,
    exams: &[Sized],
    start_date: Option<CalendarDate>,
    now: Instant,
) -> Result<PlanHorizon, AppError> {
    let corrupt = || StoreError::Corrupt {
        table: "availability_state",
        column: "time_zone",
    };
    let zone = OwnerZone::named(&availability::get(unit)?.time_zone).ok_or_else(corrupt)?;
    let path = if start_date.is_some() {
        "/startDate"
    } else {
        "/exams"
    };
    let starts = exams.iter().map(|sized| sized.exam.start_at);
    let (Some(first), Some(last)) = (starts.clone().min(), starts.max()) else {
        return Err(invalid("/exams", "exams must hold at least one exam"));
    };
    let day = match start_date {
        Some(day) => Some(day),
        None => zone
            .date_of(first)
            .and_then(|day| day.checked_add_days(-DEFAULT_STUDY_LEAD_DAYS)),
    };
    let start = day
        .and_then(|day| zone.start_of(day))
        .map(|midnight| midnight.max(now))
        .and_then(ceil_minute)
        .ok_or_else(|| invalid(path, "the first day of study has no start in the time zone"))?;
    let (Some(first), Some(end)) = (floor_minute(first), floor_minute(last)) else {
        return Err(invalid("/exams", "an exam has no start"));
    };
    if start >= first {
        return Err(invalid(path, "study must start before the first exam"));
    }
    if end.epoch_ms() - start.epoch_ms() > MAX_PLAN_HORIZON_DAYS * DAY_MS {
        return Err(invalid(
            path,
            &format!("study would span more than {MAX_PLAN_HORIZON_DAYS} days"),
        ));
    }
    Ok(PlanHorizon { start, end })
}

/// Checks one exam of the request and sizes its steps (`index` names it in
/// pointers). Writes nothing.
fn size_exam(
    unit: &Unit<'_>,
    index: usize,
    input: &ExamReviewInput,
    study_minutes: u32,
    language: OutputLanguage,
    now: Instant,
) -> Result<Sized, AppError> {
    let exam = commitment_rows::get(unit.connection, &input.exam_id)?
        .ok_or_else(|| DomainError::not_found("commitment", &input.exam_id))?;
    let exam_path = format!("/exams/{index}/examId");
    if exam.kind != CommitmentKind::Exam {
        return Err(invalid(&exam_path, "the appointment is not an exam"));
    }
    if exam.start_at <= now {
        return Err(invalid(&exam_path, "the exam has already started"));
    }
    let steps = match &input.template_id {
        Some(template_id) => {
            templates::get(unit.connection, template_id)?
                .ok_or_else(|| DomainError::not_found("task template", template_id))?
                .steps
        }
        None => exam_outline(language),
    };
    if steps.is_empty() {
        return Err(invalid(
            &format!("/exams/{index}/templateId"),
            "the template has no steps",
        ));
    }
    let weights: Vec<u32> = steps
        .iter()
        .map(|step| step.estimate.p50_minutes.max(1))
        .collect();
    let minutes = split_study_minutes(&weights, study_minutes).ok_or_else(|| {
        invalid(
            &format!("/exams/{index}/studyMinutes"),
            &format!("studyMinutes must give each step at least {ESTIMATE_GRID_MINUTES} minutes"),
        )
    })?;
    if goals::active_for_exam(unit.connection, &exam.id)?.is_some() {
        return Err(DomainError::IllegalTransition(EXAM_PREPARED_REASON.into()).into());
    }
    Ok(Sized {
        exam,
        steps,
        minutes,
    })
}

/// Writes one exam's goal, tasks and estimates.
fn write_review(
    unit: &Unit<'_>,
    sized: Sized,
    language: OutputLanguage,
    now: Instant,
) -> Result<ExamReview, AppError> {
    let Sized {
        exam,
        steps,
        minutes,
    } = sized;
    let zone = OwnerZone::named(&exam.time_zone).ok_or(StoreError::Corrupt {
        table: "commitment_event",
        column: "time_zone",
    })?;
    let goal = Goal {
        id: unit.ids.next_id(),
        title: exam_title(&exam.title, ExamOutlineText::of(language).goal),
        target_date: zone.date_of(exam.start_at),
        status: GoalStatus::Active,
        exam_commitment_id: Some(exam.id.clone()),
        version: Version::INITIAL,
        created_at: now,
        updated_at: now,
        deleted_at: None,
    };
    goals::insert(unit.connection, &goal)?;
    let positions = goal_positions(&steps, 0);
    let priority = TaskPriority::new(DEFAULT_INTAKE_PRIORITY);
    let due_at = exam.start_at.to_rfc3339();
    let mut made: Vec<(&str, u32, ReviewTask)> = Vec::with_capacity(steps.len());
    for step in approval_order(&steps)? {
        let depends_on: Vec<Id> = step
            .depends_on
            .iter()
            .filter_map(|key| {
                made.iter()
                    .find(|(made_key, _, _)| made_key == key)
                    .map(|(_, _, review)| review.task.id.clone())
            })
            .collect();
        let position = positions
            .iter()
            .find(|(key, _)| *key == step.key)
            .map_or(0, |(_, position)| *position);
        let task = crate::tasks::create_in_goal(
            unit,
            &TaskCreate {
                title: exam_title(&exam.title, &step.title),
                description: Some(approved_task_description(&goal.title, step, language)),
                due_at: Some(due_at.clone()),
                splittable: Some(true),
                priority,
                depends_on: Some(depends_on),
                ..TaskCreate::default()
            },
            Some(TaskGoal {
                goal_id: goal.id.clone(),
                position,
            }),
        )?;
        let share = steps
            .iter()
            .position(|other| other.key == step.key)
            .and_then(|index| minutes.get(index).copied())
            .unwrap_or(ESTIMATE_GRID_MINUTES);
        let stated = stated_estimate(share, None);
        let estimate = Estimate {
            id: unit.ids.next_id(),
            task_id: task.id.clone(),
            p50_minutes: stated.p50_minutes,
            p90_minutes: stated.p90_minutes,
            method: stated.method,
            confidence: stated.confidence,
            is_current: true,
            is_base: true,
            version: Version::INITIAL,
            created_at: now,
            updated_at: now,
        };
        estimates::insert(unit.connection, &estimate)?;
        made.push((&step.key, position, ReviewTask { task, estimate }));
    }
    made.sort_by_key(|(_, position, _)| *position);
    Ok(ExamReview {
        exam,
        goal,
        tasks: made.into_iter().map(|(_, _, review)| review).collect(),
    })
}

/// Prepares for exams (`exams::prepare_reviews`, PHASE4-PLAN §2.5): for each
/// exam, in one transaction, a goal named after the course (`<course> 시험
/// 준비`, target date the exam's day in its zone, `exam_commitment_id` the
/// exam) and one task per step in the Inbox, titled `<course> <step>`, due
/// at the exam's start, splittable, priority 3, each depending on the steps
/// its step waits for, with the step's share of the study minutes as its
/// `personal` 0.5 estimate (P90 by the rule of a stated estimate). The
/// default outline gives 40 %, 40 % and 20 %; a template's steps share in
/// proportion to their P50. The shares lie on the five-minute grid and add
/// up to the study minutes exactly ([`split_study_minutes`]).
///
/// Refused, in this order, and nothing is written:
///
/// * 422 for no or more than 12 exams (`/exams`), study minutes outside
///   30–6,000 or off the five-minute grid (`/exams/<i>/studyMinutes`), an
///   exam named twice (`/exams/<i>/examId`), a start day that is no calendar
///   date (`/startDate`);
/// * exam by exam: 404 `commitment` for an unknown or deleted appointment;
///   422 `/exams/<i>/examId` for one that is not an exam or has started;
///   404 `task template` for an unknown or deleted template; 422
///   `/exams/<i>/templateId` for a template without steps; 422
///   `/exams/<i>/studyMinutes` for fewer than five minutes a step; 409
///   `illegal_transition` ([`EXAM_PREPARED_REASON`]) when a live active goal
///   already prepares for the exam (completed and archived goals do not
///   count);
/// * 422 `/exams` when the exams make more than 100 tasks (one plan's
///   scope);
/// * 422 when study does not start before the first exam or would span more
///   than 366 days to the last (`/startDate`, or `/exams` without a day).
pub fn prepare_reviews(
    unit: &Unit<'_>,
    request: &ExamReviewRequest,
) -> Result<ExamReviews, AppError> {
    if request.exams.is_empty() || request.exams.len() > MAX_EXAMS_PER_PREPARATION {
        return Err(invalid(
            "/exams",
            &format!("exams must hold 1 to {MAX_EXAMS_PER_PREPARATION} exams"),
        ));
    }
    let mut study = Vec::with_capacity(request.exams.len());
    for (index, input) in request.exams.iter().enumerate() {
        study.push(validate_study_minutes(
            &format!("/exams/{index}/studyMinutes"),
            input.study_minutes,
        )?);
        if request
            .exams
            .iter()
            .take(index)
            .any(|other| other.exam_id == input.exam_id)
        {
            return Err(invalid(
                &format!("/exams/{index}/examId"),
                "an exam is named twice",
            ));
        }
    }
    let start_date = request
        .start_date
        .as_deref()
        .map(|text| {
            CalendarDate::parse(text).ok_or_else(|| {
                invalid("/startDate", "startDate must be a calendar date YYYY-MM-DD")
            })
        })
        .transpose()?;
    let language = language(unit)?;
    let now = unit.clock.now();

    let mut sized = Vec::with_capacity(request.exams.len());
    for (index, (input, minutes)) in request.exams.iter().zip(study).enumerate() {
        sized.push(size_exam(unit, index, input, minutes, language, now)?);
    }
    let tasks: usize = sized.iter().map(|exam| exam.steps.len()).sum();
    if tasks > MAX_SCOPE_TASKS {
        return Err(invalid(
            "/exams",
            &format!("the exams make more than {MAX_SCOPE_TASKS} tasks, more than one plan holds"),
        ));
    }
    let horizon = study_horizon(unit, &sized, start_date, now)?;

    let reviews = atomically(unit, || {
        sized
            .into_iter()
            .map(|exam| write_review(unit, exam, language, now))
            .collect::<Result<Vec<_>, _>>()
    })?;
    Ok(ExamReviews { reviews, horizon })
}

/// The live active goal that prepares for an exam, with its tasks (newest
/// when there are several), or `None`: what a refused second preparation
/// (409) points the user to.
pub fn prepared_goal(unit: &Unit<'_>, exam_id: &Id) -> Result<Option<GoalSummary>, AppError> {
    let Some(goal) = goals::active_for_exam(unit.connection, exam_id)? else {
        return Ok(None);
    };
    let mut found = goals::task_ids(unit.connection, std::slice::from_ref(&goal.id))?;
    let task_ids = found.pop().map(|(_, ids)| ids).unwrap_or_default();
    Ok(Some(GoalSummary { goal, task_ids }))
}

#[cfg(test)]
mod tests;
