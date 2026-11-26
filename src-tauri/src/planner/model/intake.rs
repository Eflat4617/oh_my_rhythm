//! Payloads of the intake commands (PHASE2-PLAN §2.8, PHASE3-PLAN B15): the
//! "계획 세우기" interview, with or without the AI 도우미, the goals it plans
//! for and the template catalog, mirrored by `src/lib/types.ts`. Shapes
//! follow the contract's `IntakeSession`, `DecompositionDraft`,
//! `TaskTemplate` and `GoalPage` in snake_case. The nine interview fields are
//! named by their `PlannerIntakeInput` keys (`due_at` for the contract's
//! `dueAt`), in questions and answers too.
use ohmydate_app::goals::{GoalPage, GoalPageQuery, GoalSummary};
use ohmydate_app::intake::{DraftView, IntakeApproval, IntakeSessionCreate, IntakeSessionView};
use ohmydate_app::local::OwnerZone;
use ohmydate_app::templates::TemplateListQuery;
use ohmydate_app::{AppError, Page, Unit};
use ohmydate_domain::{
    AnswerAction, CalendarDate, CurrentProgress, DecompositionDraft, DecompositionEvidence,
    DecompositionStep, DetectedType, DomainError, DraftPatch, Id, IntakeAnswer, IntakeAnswerRecord,
    IntakeAssumption, IntakeField, IntakeInput, IntakeSession, IntakeValue, PlannedQuestion,
    StepEstimate, StepKind, TaskTemplate, TypeConfirmation,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{present, Issues, PlannerTask, PlannerTaskOrigin};

/// The payload name of an interview field: its key in [`PlannerIntakeInput`].
pub fn field_name(field: IntakeField) -> &'static str {
    match field {
        IntakeField::Deliverable => "deliverable",
        IntakeField::DueAt => "due_at",
        IntakeField::EstimatedScope => "estimated_scope",
        IntakeField::CurrentProgress => "current_progress",
        IntakeField::AvailabilityConfirmed => "availability_confirmed",
        IntakeField::Prerequisites => "prerequisites",
        IntakeField::Priority => "priority",
        IntakeField::MaxFocusMinutes => "max_focus_minutes",
        IntakeField::ReviewNeeded => "review_needed",
    }
}

fn parse_field(name: &str) -> Option<IntakeField> {
    IntakeField::ALL
        .into_iter()
        .find(|field| field_name(*field) == name)
}

/// An answer value read from JSON: text, a number, a boolean, a list of text
/// or null. `None` for anything else (an object, a list of other items).
fn intake_value(value: &Value) -> Option<IntakeValue> {
    Some(match value {
        Value::String(text) => IntakeValue::Text(text.clone()),
        Value::Number(number) => IntakeValue::Number(number.as_f64()?),
        Value::Bool(flag) => IntakeValue::Bool(*flag),
        Value::Array(items) => IntakeValue::List(
            items
                .iter()
                .map(|item| item.as_str().map(str::to_owned))
                .collect::<Option<_>>()?,
        ),
        Value::Null => IntakeValue::Null,
        Value::Object(_) => return None,
    })
}

/// Whole numbers go out as integers (`3`, not `3.0`).
fn number(value: f64) -> Value {
    const SAFE: f64 = 9_007_199_254_740_991.0;
    if value.fract() == 0.0 && value.abs() <= SAFE {
        // Whole and within ±2^53, so the conversion is exact.
        Value::from(value as i64)
    } else {
        serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
    }
}

fn value_json(value: &IntakeValue) -> Value {
    match value {
        IntakeValue::Text(text) => Value::String(text.clone()),
        IntakeValue::Number(value) => number(*value),
        IntakeValue::Bool(flag) => Value::Bool(*flag),
        IntakeValue::List(items) => Value::from(items.clone()),
        IntakeValue::Null => Value::Null,
    }
}

/// What the user says about the work (the contract's `IntakeInput` and the
/// fork's `due_date`). Only `title` is required; a reply has every field,
/// null when unknown. The due is `due_at` (a moment) or `due_date` (a whole
/// day in the owner's zone), not both.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerIntakeInput {
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub deliverable: Option<String>,
    #[serde(default)]
    pub due_at: Option<String>,
    #[serde(default)]
    pub due_date: Option<String>,
    /// `small`, `medium` or `large`.
    #[serde(default)]
    pub estimated_scope: Option<String>,
    /// A fraction from 0 to 1, or the user's words (at most 100 characters).
    #[serde(default)]
    pub current_progress: Option<Value>,
    #[serde(default)]
    pub availability_confirmed: Option<bool>,
    /// Text, a number, a boolean or a list of text.
    #[serde(default)]
    pub prerequisites: Option<Value>,
    /// 1 (highest) to 4.
    #[serde(default)]
    pub priority: Option<i64>,
    /// 5 to 1,440.
    #[serde(default)]
    pub max_focus_minutes: Option<i64>,
    #[serde(default)]
    pub review_needed: Option<bool>,
}

impl PlannerIntakeInput {
    /// The core's input. Interview fields go through `IntakeInput::set`, which
    /// checks them against the contract's schema; the title, description,
    /// deliverable and due day are checked by the use-case.
    fn to_domain(&self, issues: &mut Issues) -> IntakeInput {
        let mut input = IntakeInput {
            title: self.title.clone(),
            description: self.description.clone(),
            deliverable: self.deliverable.clone(),
            ..IntakeInput::default()
        };
        let fields = [
            (IntakeField::DueAt, self.due_at.clone().map(Value::String)),
            (
                IntakeField::EstimatedScope,
                self.estimated_scope.clone().map(Value::String),
            ),
            (IntakeField::CurrentProgress, self.current_progress.clone()),
            (
                IntakeField::AvailabilityConfirmed,
                self.availability_confirmed.map(Value::Bool),
            ),
            (IntakeField::Prerequisites, self.prerequisites.clone()),
            (IntakeField::Priority, self.priority.map(Value::from)),
            (
                IntakeField::MaxFocusMinutes,
                self.max_focus_minutes.map(Value::from),
            ),
            (
                IntakeField::ReviewNeeded,
                self.review_needed.map(Value::Bool),
            ),
        ];
        for (field, value) in fields {
            let Some(value) = value else { continue };
            let fits = intake_value(&value).is_some_and(|value| input.set(field, &value).is_ok());
            if !fits {
                issues.push(
                    format!("/input/{}", field_name(field)),
                    &format!("invalid value for {}", field.as_str()),
                );
            }
        }
        if let Some(text) = &self.due_date {
            match CalendarDate::parse(text) {
                Some(date) => input.due_date = Some(date),
                None => issues.push("/input/due_date", "dueDate must be a calendar date"),
            }
        }
        input
    }
}

impl From<&IntakeInput> for PlannerIntakeInput {
    fn from(input: &IntakeInput) -> Self {
        Self {
            title: input.title.clone(),
            description: input.description.clone(),
            deliverable: input.deliverable.clone(),
            due_at: input.due_at.map(|at| at.to_rfc3339()),
            due_date: input.due_date.map(|date| date.to_string()),
            estimated_scope: input.estimated_scope.map(|scope| scope.as_str().to_owned()),
            current_progress: input
                .current_progress
                .as_ref()
                .map(|progress| match progress {
                    CurrentProgress::Fraction(fraction) => number(*fraction),
                    CurrentProgress::Text(text) => Value::String(text.clone()),
                }),
            availability_confirmed: input.availability_confirmed,
            prerequisites: input.prerequisites.as_ref().map(value_json),
            priority: input.priority.map(|priority| i64::from(priority.get())),
            max_focus_minutes: input.max_focus_minutes.map(i64::from),
            review_needed: input.review_needed,
        }
    }
}

/// `planner_start_intake` argument `intake`. Without `goal_id` a goal named
/// after the title is created; `origin` goes onto every approved task.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerIntakeStart {
    pub input: PlannerIntakeInput,
    #[serde(default)]
    pub goal_id: Option<String>,
    #[serde(default)]
    pub origin: Option<PlannerTaskOrigin>,
}

impl PlannerIntakeStart {
    pub fn to_domain(&self) -> Result<IntakeSessionCreate, DomainError> {
        let mut issues = Issues::default();
        let input = self.input.to_domain(&mut issues);
        let goal_id = self
            .goal_id
            .as_deref()
            .and_then(|text| issues.id("/goal_id", text));
        let origin = self
            .origin
            .as_ref()
            .and_then(|origin| issues.origin(origin));
        issues.finish(IntakeSessionCreate {
            input,
            goal_id,
            origin,
        })
    }
}

/// One answer of `planner_answer_intake`: `answer` with a `value` (null is
/// a value), or `skip`/`idk` without one.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerIntakeAnswer {
    /// The question's `field`.
    pub question_key: String,
    pub action: String,
    #[serde(default, deserialize_with = "present")]
    pub value: Option<Option<Value>>,
}

/// The core's answers; fields, actions and values the core cannot read are
/// issues at `/answers/<i>/…`. The core checks the count and each value.
pub fn answers_to_domain(
    answers: &[PlannerIntakeAnswer],
) -> Result<Vec<IntakeAnswer>, DomainError> {
    let mut issues = Issues::default();
    let mut parsed = Vec::with_capacity(answers.len());
    for (index, answer) in answers.iter().enumerate() {
        let field = parse_field(&answer.question_key);
        if field.is_none() {
            issues.push(
                format!("/answers/{index}/question_key"),
                "questionKey must name an intake field",
            );
        }
        let action = AnswerAction::parse(&answer.action);
        if action.is_none() {
            issues.push(
                format!("/answers/{index}/action"),
                "action must be answer, skip or idk",
            );
        }
        let value = match &answer.value {
            None => Some(None),
            Some(value) => {
                let value = intake_value(value.as_ref().unwrap_or(&Value::Null));
                if value.is_none() {
                    let name = field.map_or("", IntakeField::as_str);
                    issues.push(
                        format!("/answers/{index}/value"),
                        &format!("invalid value for {name}"),
                    );
                }
                value.map(Some)
            }
        };
        if let (Some(field), Some(action), Some(value)) = (field, action, value) {
            parsed.push(IntakeAnswer {
                field,
                action,
                value,
            });
        }
    }
    issues.finish(parsed)
}

/// A question of this round. Every question offers the same `choices`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerIntakeQuestion {
    pub field: &'static str,
    /// Korean, ready to show.
    pub prompt: &'static str,
    pub required: bool,
    pub choices: [&'static str; 3],
}

impl From<&PlannedQuestion> for PlannerIntakeQuestion {
    fn from(question: &PlannedQuestion) -> Self {
        Self {
            field: field_name(question.field),
            prompt: question.prompt,
            required: question.required,
            choices: PlannedQuestion::CHOICES.map(AnswerAction::as_str),
        }
    }
}

/// A value the plan assumes because its question was skipped (`skip`),
/// not known (`idk`) or left unanswered (`unanswered`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerIntakeAssumption {
    pub field: &'static str,
    pub reason: &'static str,
    /// Korean, ready to show.
    pub value: &'static str,
}

impl From<&IntakeAssumption> for PlannerIntakeAssumption {
    fn from(assumption: &IntakeAssumption) -> Self {
        Self {
            field: field_name(assumption.field),
            reason: assumption.reason.as_str(),
            value: assumption.value,
        }
    }
}

/// An answer given, as the session lists it; `value` is null for `skip`
/// and `idk`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerIntakeAnswerRecord {
    pub question_key: &'static str,
    pub action: &'static str,
    pub value: Option<Value>,
    /// The question as it was shown.
    pub question_text: String,
    pub skipped: bool,
}

impl From<&IntakeAnswerRecord> for PlannerIntakeAnswerRecord {
    fn from(record: &IntakeAnswerRecord) -> Self {
        Self {
            question_key: field_name(record.answer.field),
            action: record.answer.action.as_str(),
            value: record.answer.value.as_ref().map(value_json),
            question_text: record.question_text.clone(),
            skipped: record.skipped,
        }
    }
}

/// What type detection concluded: `new` (confidence 1 without templates),
/// or `similar` with the template it proposes, which the session waits in
/// `type_detection` for the person to confirm or turn down.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerDetectedType {
    pub classification: &'static str,
    /// The proposed template of a `similar` result (`planner_get_template`).
    pub template_id: Option<String>,
    pub confidence: f64,
    /// Required fields neither the input nor an answer gave.
    pub missing_required: Vec<&'static str>,
}

impl From<&DetectedType> for PlannerDetectedType {
    fn from(detected: &DetectedType) -> Self {
        Self {
            classification: detected.classification.as_str(),
            template_id: detected.template_id.as_ref().map(Id::to_string),
            confidence: detected.confidence,
            missing_required: detected
                .missing_required
                .iter()
                .map(|field| field_name(*field))
                .collect(),
        }
    }
}

/// Why an AI step did not run or finish: `llm_unavailable` (the AI 도우미
/// could not be used when the session started, so it is manual),
/// `ai_interrupted` (a restart, backup, restore or update cut the call off:
/// `planner_resume_intake` runs it again) or `ai_cancelled` (직접 쓰기 stopped
/// it). A code only: the core's message is a diagnostic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerIntakeError {
    pub code: String,
}

/// A step's estimate in minutes: P50 5–2,400, P90 5–4,800 and not below P50.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerStepEstimate {
    pub p50_minutes: u32,
    pub p90_minutes: u32,
}

/// One step of a draft; approval makes it a task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerDraftStep {
    /// `s` and one or two digits, unique in the draft.
    pub key: String,
    pub title: String,
    pub deliverable: String,
    pub done_criteria: String,
    /// `prep`, `work`, `review` or `buffer`.
    pub kind: String,
    pub estimate: PlannerStepEstimate,
    /// Keys of the steps that come first.
    pub depends_on: Vec<String>,
    pub splittable: bool,
}

impl From<&DecompositionStep> for PlannerDraftStep {
    fn from(step: &DecompositionStep) -> Self {
        Self {
            key: step.key.clone(),
            title: step.title.clone(),
            deliverable: step.deliverable.clone(),
            done_criteria: step.done_criteria.clone(),
            kind: step.kind.as_str().into(),
            estimate: PlannerStepEstimate {
                p50_minutes: step.estimate.p50_minutes,
                p90_minutes: step.estimate.p90_minutes,
            },
            depends_on: step.depends_on.clone(),
            splittable: step.splittable,
        }
    }
}

/// One planning decision a note supports (the contract's
/// `DecompositionEvidence`, whose source is always a note). The model cited
/// a section the call sent; anything else was removed before the draft was
/// saved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerDraftEvidence {
    /// `fact` (the note says it) or `inference` (drawn from it).
    pub kind: &'static str,
    /// At most 200 characters, links replaced by "[link removed]".
    pub statement: String,
    /// The note cited (`planner_get_note`).
    pub note_id: String,
    /// The cited section's hash: 16 lower-case hex digits.
    pub section_hash: String,
    /// The cited section's number in the note as it was sent, from 0
    /// (Markdown paragraphs, and headings without one, in order); null for a
    /// draft written before the fork recorded it.
    pub section_index: Option<u32>,
    /// The nearest heading above that section as it was sent (redacted, at
    /// most 100 characters); null under no heading or when unknown.
    pub section_heading: Option<String>,
    /// The draft steps it supports, possibly none.
    pub step_keys: Vec<String>,
    /// When the note last changed before it was sent; a note changed since
    /// may no longer say this.
    pub note_updated_at: String,
}

impl From<&DecompositionEvidence> for PlannerDraftEvidence {
    fn from(evidence: &DecompositionEvidence) -> Self {
        Self {
            kind: evidence.kind.as_str(),
            statement: evidence.statement.clone(),
            note_id: evidence.document_id.to_string(),
            section_hash: evidence.section_hash.clone(),
            section_index: evidence.section.as_ref().map(|section| section.index),
            section_heading: evidence
                .section
                .as_ref()
                .and_then(|section| section.heading.clone()),
            step_keys: evidence.step_keys.clone(),
            note_updated_at: evidence.updated_at.to_rfc3339(),
        }
    }
}

/// A decomposition draft: the steps, the assumptions it lists, the questions
/// it leaves open, and the evidence of an AI draft grounded on the goal's
/// notes (`None` for any other draft; an edit keeps the evidence of the
/// steps that remain).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerDraft {
    pub steps: Vec<PlannerDraftStep>,
    pub assumptions: Vec<String>,
    pub questions_remaining: Vec<String>,
    pub evidence: Option<Vec<PlannerDraftEvidence>>,
}

impl From<&DecompositionDraft> for PlannerDraft {
    fn from(draft: &DecompositionDraft) -> Self {
        Self {
            steps: draft.steps.iter().map(PlannerDraftStep::from).collect(),
            assumptions: draft.assumptions.clone(),
            questions_remaining: draft.questions_remaining.clone(),
            evidence: draft
                .evidence
                .as_ref()
                .map(|evidence| evidence.iter().map(PlannerDraftEvidence::from).collect()),
        }
    }
}

/// `planner_get_draft` and `planner_update_draft`: the draft and the
/// session version its next edit or the approval names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerIntakeDraft {
    #[serde(flatten)]
    pub draft: PlannerDraft,
    pub version: u32,
}

impl From<&DraftView> for PlannerIntakeDraft {
    fn from(view: &DraftView) -> Self {
        Self {
            draft: PlannerDraft::from(&view.draft),
            version: view.version.get(),
        }
    }
}

/// `planner_update_draft` argument `patch`: each part present replaces the
/// draft's.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerDraftPatch {
    #[serde(default)]
    pub steps: Option<Vec<PlannerDraftStep>>,
    #[serde(default)]
    pub assumptions: Option<Vec<String>>,
    #[serde(default)]
    pub questions_remaining: Option<Vec<String>>,
}

impl PlannerDraftPatch {
    pub fn to_domain(&self) -> Result<DraftPatch, DomainError> {
        let mut issues = Issues::default();
        let steps = self.steps.as_ref().map(|steps| {
            steps
                .iter()
                .enumerate()
                .filter_map(|(index, step)| {
                    let kind = StepKind::parse(&step.kind);
                    if kind.is_none() {
                        issues.push(
                            format!("/steps/{index}/kind"),
                            "kind must be prep, work, review or buffer",
                        );
                    }
                    Some(DecompositionStep {
                        key: step.key.clone(),
                        title: step.title.clone(),
                        deliverable: step.deliverable.clone(),
                        done_criteria: step.done_criteria.clone(),
                        kind: kind?,
                        estimate: StepEstimate {
                            p50_minutes: step.estimate.p50_minutes,
                            p90_minutes: step.estimate.p90_minutes,
                        },
                        depends_on: step.depends_on.clone(),
                        splittable: step.splittable,
                    })
                })
                .collect()
        });
        issues.finish(DraftPatch {
            steps,
            assumptions: self.assumptions.clone(),
            questions_remaining: self.questions_remaining.clone(),
        })
    }
}

/// An intake session (the contract's `IntakeSession`). `questions` and
/// `assumptions` are this round's, only in `clarification`; `draft` is
/// there from `decomposition` on. A session is `manual` when its draft is
/// written without AI: the AI 도우미 could not be used when it started, the
/// person chose 직접 쓰기, or the AI call failed.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerIntakeSession {
    pub id: String,
    pub goal_id: String,
    pub state: &'static str,
    pub input: PlannerIntakeInput,
    pub origin: Option<PlannerTaskOrigin>,
    pub detected_type: Option<PlannerDetectedType>,
    /// The template the person confirmed as similar.
    pub template_id: Option<String>,
    /// The interview round, 1 or 2.
    pub round: u32,
    pub manual: bool,
    pub error: Option<PlannerIntakeError>,
    /// The "AI 대기" shape (SERVER-SPEC §7.15): an AI decomposition without
    /// its draft and without an error. The command that started the call is
    /// still waiting for it; a screen that lost that command reads the
    /// session again every few seconds.
    pub ai_waiting: bool,
    pub questions: Vec<PlannerIntakeQuestion>,
    pub assumptions: Vec<PlannerIntakeAssumption>,
    pub answers: Vec<PlannerIntakeAnswerRecord>,
    pub draft: Option<PlannerDraft>,
    pub version: u32,
    pub created_at: String,
    pub updated_at: String,
}

impl From<&IntakeSessionView> for PlannerIntakeSession {
    fn from(view: &IntakeSessionView) -> Self {
        let IntakeSession {
            id,
            goal_id,
            state,
            input,
            origin,
            detected_type,
            template_id,
            round,
            manual,
            error,
            version,
            created_at,
            updated_at,
        } = &view.session;
        Self {
            id: id.to_string(),
            goal_id: goal_id.to_string(),
            state: state.as_str(),
            input: PlannerIntakeInput::from(input),
            origin: origin.as_ref().map(|origin| PlannerTaskOrigin {
                kind: origin.kind.as_str().into(),
                reference: origin.reference.clone(),
            }),
            detected_type: detected_type.as_ref().map(PlannerDetectedType::from),
            template_id: template_id.as_ref().map(Id::to_string),
            round: *round,
            manual: *manual,
            error: error.as_ref().map(|error| PlannerIntakeError {
                code: error.code.clone(),
            }),
            ai_waiting: view.session.looks_in_flight(view.draft.is_some()),
            questions: view
                .questions
                .iter()
                .map(PlannerIntakeQuestion::from)
                .collect(),
            assumptions: view
                .assumptions
                .iter()
                .map(PlannerIntakeAssumption::from)
                .collect(),
            answers: view
                .answers
                .iter()
                .map(PlannerIntakeAnswerRecord::from)
                .collect(),
            draft: view.draft.as_ref().map(PlannerDraft::from),
            version: version.get(),
            created_at: created_at.to_rfc3339(),
            updated_at: updated_at.to_rfc3339(),
        }
    }
}

/// `planner_approve_draft`: the session (now `feasibility_check`) and the
/// tasks the approval created, each after the steps it depends on.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerIntakeApproval {
    pub session: PlannerIntakeSession,
    pub tasks: Vec<PlannerTask>,
}

impl PlannerIntakeApproval {
    pub fn read(
        unit: &Unit<'_>,
        approval: &IntakeApproval,
        zone: &OwnerZone,
    ) -> Result<Self, AppError> {
        Ok(Self {
            session: PlannerIntakeSession::from(&approval.session),
            tasks: approval
                .tasks
                .iter()
                .map(|task| PlannerTask::read(unit, task, zone))
                .collect::<Result<_, _>>()?,
        })
    }
}

/// A goal and the tasks its approvals created (the contract's `GoalSummary`).
/// `exam_commitment_id` is the exam a 시험 준비 made it for (DECISIONS D43),
/// `null` for any other goal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerGoal {
    pub id: String,
    pub title: String,
    /// `active`, `completed` or `archived`.
    pub status: &'static str,
    pub exam_commitment_id: Option<String>,
    pub created_at: String,
    /// In step order, earlier approvals first. Ids of tasks deleted since
    /// stay; a goal whose intake is not approved (or was cancelled) has none.
    pub task_ids: Vec<String>,
}

impl From<&GoalSummary> for PlannerGoal {
    fn from(summary: &GoalSummary) -> Self {
        Self {
            id: summary.goal.id.to_string(),
            title: summary.goal.title.clone(),
            status: summary.goal.status.as_str(),
            exam_commitment_id: summary.goal.exam_commitment_id.as_ref().map(Id::to_string),
            created_at: summary.goal.created_at.to_rfc3339(),
            task_ids: summary.task_ids.iter().map(Id::to_string).collect(),
        }
    }
}

/// One page of `planner_list_goals`, newest first; `next_cursor` is null on
/// the last.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerGoalPage {
    pub items: Vec<PlannerGoal>,
    pub next_cursor: Option<String>,
}

impl From<&GoalPage> for PlannerGoalPage {
    fn from(page: &GoalPage) -> Self {
        Self {
            items: page.items.iter().map(PlannerGoal::from).collect(),
            next_cursor: page.next_cursor.clone(),
        }
    }
}

/// `planner_list_goals` argument `query`: 50 goals a page by default, at
/// most 100.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerGoalQuery {
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<u32>,
}

impl From<&PlannerGoalQuery> for GoalPageQuery {
    fn from(query: &PlannerGoalQuery) -> Self {
        Self {
            cursor: query.cursor.clone(),
            limit: query.limit,
        }
    }
}

/// A template id given as a command argument.
pub fn template_id(text: &str) -> Result<Id, DomainError> {
    Id::parse(text).ok_or_else(|| DomainError::invalid("id", "expected a UUIDv7 id"))
}

/// `planner_confirm_intake_type` argument `confirmation`: `{ similar: true,
/// template_id }` plans the work like that template, `{ similar: false }`
/// turns the proposed one down.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerTypeConfirmation {
    pub similar: bool,
    #[serde(default)]
    pub template_id: Option<String>,
}

impl PlannerTypeConfirmation {
    pub fn to_domain(&self) -> Result<TypeConfirmation, DomainError> {
        match (self.similar, self.template_id.as_deref()) {
            (true, Some(text)) => Id::parse(text)
                .map(|template_id| TypeConfirmation::Similar { template_id })
                .ok_or_else(|| DomainError::invalid("/template_id", "expected a UUIDv7 id")),
            (true, None) => Err(DomainError::invalid(
                "/template_id",
                "a similar type names its template",
            )),
            (false, None) => Ok(TypeConfirmation::NotSimilar),
            (false, Some(_)) => Err(DomainError::invalid(
                "/template_id",
                "a type that is not similar names no template",
            )),
        }
    }
}

/// How a template's estimates fared, each part when known: how many tasks
/// it measured and the mean and P90 ratios of actual to estimated time.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct PlannerTemplateStats {
    pub sample_count: Option<u32>,
    pub mean_ratio: Option<f64>,
    pub p90_ratio: Option<f64>,
}

/// A template of the catalog (the contract's `TaskTemplate`): a reusable
/// outline of steps shaped as draft steps. `source` is `user` or `system`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerTemplate {
    pub id: String,
    pub name: String,
    pub steps: Vec<PlannerDraftStep>,
    pub stats: PlannerTemplateStats,
    pub source: &'static str,
    /// 0 to 1.
    pub confidence: f64,
    pub version: u32,
    pub created_at: String,
    pub updated_at: String,
}

impl From<&TaskTemplate> for PlannerTemplate {
    fn from(template: &TaskTemplate) -> Self {
        Self {
            id: template.id.to_string(),
            name: template.name.clone(),
            steps: template.steps.iter().map(PlannerDraftStep::from).collect(),
            stats: PlannerTemplateStats {
                sample_count: template.stats.sample_count,
                mean_ratio: template.stats.mean_ratio,
                p90_ratio: template.stats.p90_ratio,
            },
            source: template.source.as_str(),
            confidence: template.confidence,
            version: template.version.get(),
            created_at: template.created_at.to_rfc3339(),
            updated_at: template.updated_at.to_rfc3339(),
        }
    }
}

/// One page of `planner_list_templates`, by name, then id; `next_cursor` is
/// null on the last.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerTemplatePage {
    pub items: Vec<PlannerTemplate>,
    pub next_cursor: Option<String>,
}

impl From<&Page<TaskTemplate>> for PlannerTemplatePage {
    fn from(page: &Page<TaskTemplate>) -> Self {
        Self {
            items: page.items.iter().map(PlannerTemplate::from).collect(),
            next_cursor: page.next_cursor.clone(),
        }
    }
}

/// `planner_list_templates` argument `query`: `query` (at most 200
/// characters) is text the name must contain, case folded; 20 templates a
/// page by default, a limit cut to 1–100.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerTemplateQuery {
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<u32>,
}

impl From<&PlannerTemplateQuery> for TemplateListQuery {
    fn from(query: &PlannerTemplateQuery) -> Self {
        Self {
            query: query.query.clone(),
            cursor: query.cursor.clone(),
            limit: query.limit,
        }
    }
}
