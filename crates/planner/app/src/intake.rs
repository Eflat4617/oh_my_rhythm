//! Planning intake use-cases (PHASE2-PLAN §2.8, PHASE3-PLAN §2.3; reference:
//! `services/api/src/application/intake/intake-service.ts`, SERVER-SPEC
//! §3.6 and §7.9–7.12).
//!
//! An intake turns "I have to do X by Y" into a goal and estimated tasks:
//! create a session (its goal is made from the title unless one is named),
//! confirm or reject a similar template, answer up to two rounds of
//! questions, edit the decomposition draft, then approve it. Detection is
//! deterministic ([`crate::detection`]). A session started with a provider
//! (the `_ai` use-cases) has its draft written by the AI when it reaches
//! `decomposition` ([`crate::decomposition`]: the use-case prepares the call,
//! the caller makes it outside the lock and finishes it); without one, or
//! once manual, the draft is the fixed prep → work → review outline. The
//! steps that can prepare that call take its [`Caller`]: the provider and
//! the device whose run it is (PHASE5-PLAN §2.5). The use-cases without
//! `_ai` are the reference's with no provider configured.
//!
//! Differences from the reference, all deliberate:
//! - One transaction per call, so there is no approval ledger, lock or
//!   succession wait: an approval writes its tasks, dependencies, estimates
//!   and goal links, or nothing ([`approve_draft`]). Tasks name their goal
//!   (`Task::goal`) instead of the ledger rows the reference reads goals from.
//! - A new session is stored once, at version 1 (the reference stores it,
//!   then records the detection result as version 2).
//! - Questions, assumed defaults, the manual draft and the descriptions of
//!   approved tasks follow the owner's locale (Korean for Rhythm); the
//!   reference writes questions and descriptions in English.
//! - An input may carry an all-day due (`IntakeInput::due_date`) and a
//!   session an origin; approval gives both to every task it creates.
//! - Manual mode out of type detection writes the session once (the
//!   reference writes it twice, version + 2), and a manual draft made there
//!   keeps the answers' assumptions (the reference passes no answers).
//! - Resume and manual mode take what the app's run registry knows: resume
//!   retries an interrupted decomposition only when no run is in flight, and
//!   manual mode records `ai_cancelled` only when it cancelled a run.

use ohmydate_domain::{
    AnswerAction, Classification, DecompositionDraft, DecompositionIssue, DecompositionStep,
    DetectedType, DomainError, DraftPatch, Estimate, EstimateSource, Goal, GoalStatus, Id,
    IllegalIntakeTransition, Instant, IntakeAnswer, IntakeAnswerRecord, IntakeAssumption,
    IntakeErrorInfo, IntakeEvent, IntakeField, IntakeInput, IntakeSession, IntakeState,
    IntakeValue, MAX_QUESTION_ROUNDS, MAX_QUESTIONS_PER_ROUND, OutputLanguage, PlannedQuestion,
    QuestionPlan, QuestionPlanInput, SessionWindow, Task, TaskCreate, TaskGoal, TaskOrigin,
    TaskPriority, TaskStep, TypeConfirmation, ValidationIssue, Version, approval_order,
    approved_task_description, check_draft_shape, cold_start_estimate, edited_estimate_keys,
    manual_draft, plan_questions, step_number, template_draft, transition, truncate_utf16,
    validate_decomposition, validate_intake_input, validate_task_origin,
};
use ohmydate_store::agents::{self, AgentRun, DraftProposal, ProposalDecision, ProposalIssue};
use ohmydate_store::{StoreError, estimates, goals, intake, task_steps, templates};

use crate::ai_runs::Caller;
use crate::decomposition::{self, PreparedDecomposition};
use crate::{AppError, Unit};

/// Longest question text kept with an answer.
const MAX_QUESTION_TEXT_LENGTH: usize = 300;
/// The priority of approved tasks when the input names none.
pub(crate) const DEFAULT_INTAKE_PRIORITY: i64 = 3;
/// The shortest session window an approval gives a task with a focus limit.
const MIN_SESSION_MINUTES: u16 = 15;

/// What starts a session.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct IntakeSessionCreate {
    pub input: IntakeInput,
    /// An existing live goal to plan for; without one, a goal named after the
    /// input's title is created.
    pub goal_id: Option<Id>,
    /// What the work came from; every approved task keeps it.
    pub origin: Option<TaskOrigin>,
}

/// A session as the screens show it (the contract's `IntakeSession`).
#[derive(Debug, Clone, PartialEq)]
pub struct IntakeSessionView {
    pub session: IntakeSession,
    /// This round's questions; only while the session is in `clarification`.
    /// Each offers [`PlannedQuestion::CHOICES`].
    pub questions: Vec<PlannedQuestion>,
    /// What is assumed so far; only while the session is in `clarification`.
    pub assumptions: Vec<IntakeAssumption>,
    pub answers: Vec<IntakeAnswerRecord>,
    /// The current draft, from `decomposition` on.
    pub draft: Option<DecompositionDraft>,
}

/// A draft and the session version that guards its next edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftView {
    pub draft: DecompositionDraft,
    pub version: Version,
}

/// What a use-case that can reach the decomposition returns: the session
/// and, when the AI is to write its draft, the call to make outside the store
/// lock and finish with [`decomposition::finish`]. Until then the session
/// waits in `decomposition` without a draft.
#[derive(Debug, Clone)]
pub struct IntakeProgress {
    pub view: IntakeSessionView,
    pub decomposition: Option<PreparedDecomposition>,
}

/// What an approval made.
#[derive(Debug, Clone, PartialEq)]
pub struct IntakeApproval {
    pub session: IntakeSessionView,
    /// The created tasks, in creation order (each after its dependencies).
    pub tasks: Vec<Task>,
}

pub(crate) fn language(unit: &Unit<'_>) -> Result<OutputLanguage, AppError> {
    Ok(OutputLanguage::from_locale(
        &crate::settings::owner(unit)?.locale,
    ))
}

pub(crate) fn require_session(unit: &Unit<'_>, id: &Id) -> Result<IntakeSession, AppError> {
    intake::get_session(unit.connection, id)?
        .ok_or_else(|| DomainError::not_found("intake session", id).into())
}

fn require_version(session: &IntakeSession, expected: Version) -> Result<(), AppError> {
    if session.version == expected {
        Ok(())
    } else {
        Err(DomainError::VersionConflict {
            expected,
            actual: Some(session.version),
        }
        .into())
    }
}

fn require_state(
    session: &IntakeSession,
    state: IntakeState,
    event: &'static str,
) -> Result<(), AppError> {
    if session.state == state {
        Ok(())
    } else {
        Err(DomainError::from(IllegalIntakeTransition {
            from: session.state,
            event,
        })
        .into())
    }
}

fn require_draft(unit: &Unit<'_>, session_id: &Id) -> Result<DraftProposal, AppError> {
    agents::latest_draft(unit.connection, session_id)?.ok_or_else(|| {
        DomainError::NotFound {
            resource: "decomposition draft",
            id: Some(session_id.clone()),
        }
        .into()
    })
}

/// Required fields neither the input nor an answer resolves. A `skip` or
/// `idk` resolves its field (as an assumption).
fn required_missing(input: &IntakeInput, answers: &[IntakeAnswer]) -> Vec<IntakeField> {
    IntakeField::REQUIRED
        .into_iter()
        .filter(|field| {
            !input.is_known(*field)
                && !answers.iter().any(|answer| {
                    answer.field == *field
                        && (answer.action != AnswerAction::Answer
                            || answer.value.as_ref().is_some_and(IntakeValue::is_provided))
                })
        })
        .collect()
}

fn plan(
    session: &IntakeSession,
    answers: &[IntakeAnswer],
    language: OutputLanguage,
) -> Result<QuestionPlan, AppError> {
    let known = session.input.known_fields();
    let asked: Vec<IntakeField> = answers.iter().map(|answer| answer.field).collect();
    Ok(plan_questions(&QuestionPlanInput {
        known: &known,
        previous_answers: answers,
        asked_fields: &asked,
        round: session.round,
        max_per_round: MAX_QUESTIONS_PER_ROUND,
        language,
        ..QuestionPlanInput::default()
    })?)
}

pub(crate) fn view(
    unit: &Unit<'_>,
    session: IntakeSession,
    language: OutputLanguage,
) -> Result<IntakeSessionView, AppError> {
    let answers = intake::list_answers(unit.connection, &session.id)?;
    let (questions, assumptions) = if session.state == IntakeState::Clarification {
        let answered: Vec<IntakeAnswer> =
            answers.iter().map(|record| record.answer.clone()).collect();
        let plan = plan(&session, &answered, language)?;
        (plan.questions, plan.assumptions)
    } else {
        (Vec::new(), Vec::new())
    };
    let draft = if session.state.shows_draft() {
        agents::latest_draft(unit.connection, &session.id)?.map(|proposal| proposal.draft)
    } else {
        None
    };
    Ok(IntakeSessionView {
        session,
        questions,
        assumptions,
        answers,
        draft,
    })
}

pub(crate) fn proposal_issues(issues: &[DecompositionIssue]) -> Vec<ProposalIssue> {
    issues
        .iter()
        .map(|issue| ProposalIssue {
            code: issue.code.as_str().to_owned(),
            message: issue.message.clone(),
        })
        .collect()
}

/// Writes the manual draft of a session that reached `decomposition`, with
/// the deterministic run behind it. A session not yet manual becomes manual.
/// The draft is the confirmed template's steps when the session has a
/// template still live with steps (the fork's, DECISIONS D30), else the fixed
/// prep → work → review outline.
pub(crate) fn save_manual_draft(
    unit: &Unit<'_>,
    session: &mut IntakeSession,
    answers: &[IntakeAnswer],
    language: OutputLanguage,
) -> Result<(), AppError> {
    let plan = plan(session, answers, language)?;
    let lines = plan
        .assumptions
        .iter()
        .map(|assumption| assumption.draft_line(language))
        .collect();
    let template = match &session.template_id {
        Some(template_id) => templates::get(unit.connection, template_id)?,
        None => None,
    };
    let draft = match &template {
        Some(template) if !template.steps.is_empty() => template_draft(template, lines),
        _ => manual_draft(&session.input, lines, language),
    };
    let validation = validate_decomposition(&draft);
    let now = unit.clock.now();
    let run = AgentRun::manual_decomposition(unit.ids.next_id(), now);
    agents::insert_run(unit.connection, &run)?;
    agents::insert_draft(
        unit.connection,
        &DraftProposal {
            id: unit.ids.next_id(),
            run_id: run.id,
            session_id: session.id.clone(),
            issues: proposal_issues(&validation.issues),
            hallucinated_refs: validation.hallucinated_refs.clone(),
            edited_estimate_keys: Vec::new(),
            schema_ok: true,
            policy_ok: !validation.split_requested,
            constraint_ok: validation.issues.is_empty(),
            draft: validation.draft,
            decision: ProposalDecision::Pending,
            version: Version::INITIAL,
            created_at: now,
            updated_at: now,
        },
    )?;
    if !session.manual {
        session.manual = true;
        session.version = session.version.next();
        session.updated_at = now;
        intake::update_session(unit.connection, session)?;
    }
    Ok(())
}

/// The draft of a session that just reached `decomposition` (the reference's
/// `#generateDraft` up to the call): with a caller and a session that is not
/// manual, the AI call is prepared (the caller's device's pending run,
/// nothing else written); otherwise the manual draft is written and the
/// session becomes manual.
fn draft_or_prepare(
    unit: &Unit<'_>,
    session: &mut IntakeSession,
    answers: &[IntakeAnswer],
    language: OutputLanguage,
    caller: Option<Caller<'_>>,
) -> Result<Option<PreparedDecomposition>, AppError> {
    match caller {
        Some(caller) if !session.manual => Ok(Some(decomposition::prepare(unit, session, caller)?)),
        _ => {
            save_manual_draft(unit, session, answers, language)?;
            Ok(None)
        }
    }
}

/// Starts an interview (`createIntakeSession`) with no provider: the session
/// is manual and records `llm_unavailable`. See [`create_session_ai`].
///
/// # Errors
///
/// As [`create_session_ai`].
pub fn create_session(
    unit: &Unit<'_>,
    request: &IntakeSessionCreate,
) -> Result<IntakeSessionView, AppError> {
    create_session_ai(unit, request, None)
}

/// Starts an interview (`createIntakeSession`). With a `provider` (the id
/// consent names, the base URL's host; none when the assistant is off or has
/// no key) the session is an AI one: not manual, no error, and its draft is
/// the AI's when it reaches `decomposition`. Without one it is manual and
/// records `llm_unavailable`. Detection is deterministic either way and calls
/// no AI (DECISIONS D32): a `new` intake waits in `clarification` for the
/// first round of answers, a `similar` one in `type_detection` for
/// [`confirm_type_ai`].
///
/// # Errors
///
/// `validation_failed` for an input outside the contract (`/input/…`), an
/// invalid origin (`origin.ref`) or a goal that does not exist (`/goalId`).
/// Nothing is written then.
pub fn create_session_ai(
    unit: &Unit<'_>,
    request: &IntakeSessionCreate,
    provider: Option<&str>,
) -> Result<IntakeSessionView, AppError> {
    validate_intake_input(&request.input)?;
    if let Some(origin) = &request.origin {
        validate_task_origin(origin)?;
    }
    let language = language(unit)?;
    let now = unit.clock.now();
    let goal_id = match &request.goal_id {
        Some(goal_id) => match goals::get(unit.connection, goal_id)? {
            Some(goal) if goal.deleted_at.is_none() => goal.id,
            _ => return Err(DomainError::invalid("/goalId", "goal not found").into()),
        },
        None => {
            let goal = Goal {
                id: unit.ids.next_id(),
                title: request.input.title.clone(),
                target_date: None,
                status: GoalStatus::Active,
                exam_commitment_id: None,
                version: Version::INITIAL,
                created_at: now,
                updated_at: now,
                deleted_at: None,
            };
            goals::insert(unit.connection, &goal)?;
            goal.id
        }
    };
    let accepted = transition(IntakeState::Created, &IntakeEvent::InputAccepted)?;
    let missing = required_missing(&request.input, &[]);
    let detected = crate::detection::detect(unit, &request.input.title, missing.clone())?;
    // A similar type waits in type detection for the user's confirmation.
    let state = if detected.classification == Classification::New {
        transition(
            accepted.state,
            &IntakeEvent::TypeDetected {
                classification: Classification::New,
                missing_required: missing,
                similar_confirmed: None,
            },
        )?
        .state
    } else {
        accepted.state
    };
    let session = IntakeSession {
        id: unit.ids.next_id(),
        goal_id,
        state,
        input: request.input.clone(),
        origin: request.origin.clone(),
        detected_type: Some(detected),
        template_id: None,
        round: 1,
        manual: provider.is_none(),
        error: provider.is_none().then(IntakeErrorInfo::llm_unavailable),
        version: Version::INITIAL,
        created_at: now,
        updated_at: now,
    };
    intake::insert_session(unit.connection, &session)?;
    view(unit, session, language)
}

/// A session with its questions, answers and draft (`getIntakeSession`).
///
/// # Errors
///
/// `not_found` for an unknown session.
pub fn get_session(unit: &Unit<'_>, id: &Id) -> Result<IntakeSessionView, AppError> {
    let session = require_session(unit, id)?;
    view(unit, session, language(unit)?)
}

/// Records answers with no provider (`answerIntakeQuestions`): a session that
/// reaches `decomposition` gets the manual draft. See [`answer_questions_ai`].
///
/// # Errors
///
/// As [`answer_questions_ai`].
pub fn answer_questions(
    unit: &Unit<'_>,
    id: &Id,
    answers: &[IntakeAnswer],
    expected: Version,
) -> Result<IntakeSessionView, AppError> {
    answer_questions_ai(unit, id, answers, expected, None).map(|progress| progress.view)
}

/// Records one to five answers (`answerIntakeQuestions`). Each `answer`
/// sets its field of the input; `skip` and `idk` carry no value and become
/// assumptions. When no required field is left open, or the second round
/// is over, the session moves to `decomposition` and in the same
/// transaction gets its manual draft, or, with a `caller` (the provider and
/// this device) and a session that is not manual, its AI call prepared (the
/// result's `decomposition`); otherwise the next round starts.
///
/// # Errors
///
/// `validation_failed` for zero or more than five answers (`/answers`) or
/// a value that does not fit its field (`/answers/<i>/value`),
/// `not_found`, `version_conflict`, and `illegal_transition` outside
/// `clarification`. A failed call writes nothing.
pub fn answer_questions_ai(
    unit: &Unit<'_>,
    id: &Id,
    answers: &[IntakeAnswer],
    expected: Version,
    caller: Option<Caller<'_>>,
) -> Result<IntakeProgress, AppError> {
    if answers.is_empty() || answers.len() > MAX_QUESTIONS_PER_ROUND {
        return Err(DomainError::invalid(
            "/answers",
            &format!("answers must have 1 to {MAX_QUESTIONS_PER_ROUND} items"),
        )
        .into());
    }
    let session = require_session(unit, id)?;
    require_version(&session, expected)?;
    require_state(&session, IntakeState::Clarification, "user_answered")?;
    let language = language(unit)?;

    let mut input = session.input.clone();
    let mut accepted: Vec<IntakeAnswer> = Vec::with_capacity(answers.len());
    let mut issues = Vec::new();
    for (index, answer) in answers.iter().enumerate() {
        let valid = match (answer.action, &answer.value) {
            (AnswerAction::Answer, Some(value)) => input.set(answer.field, value).is_ok(),
            (AnswerAction::Skip | AnswerAction::Idk, None) => true,
            _ => false,
        };
        if valid {
            accepted.push(answer.clone());
        } else {
            issues.push(ValidationIssue::new(
                format!("/answers/{index}/value"),
                format!("invalid value for {}", answer.field.as_str()),
            ));
        }
    }
    if !issues.is_empty() {
        return Err(DomainError::ValidationFailed(issues).into());
    }
    validate_intake_input(&input)?;

    let mut previous: Vec<IntakeAnswer> = intake::list_answers(unit.connection, id)?
        .into_iter()
        .map(|record| record.answer)
        .collect();
    previous.extend(accepted.iter().cloned());
    let now = unit.clock.now();
    let mut next = IntakeSession {
        input,
        version: session.version.next(),
        updated_at: now,
        ..session
    };
    let plan = plan(&next, &previous, language)?;
    if required_missing(&next.input, &previous).is_empty() || plan.exhausted {
        next.state = transition(next.state, &IntakeEvent::ProceedWithDefaults)?.state;
    } else {
        // The machine has no clarification → clarification event: a partial
        // round stays in the state and moves to the next round.
        next.round = (next.round + 1).min(MAX_QUESTION_ROUNDS);
    }

    let records: Vec<IntakeAnswerRecord> = accepted
        .into_iter()
        .map(|answer| IntakeAnswerRecord {
            id: unit.ids.next_id(),
            session_id: next.id.clone(),
            question_text: truncate_utf16(answer.field.prompt(language), MAX_QUESTION_TEXT_LENGTH),
            skipped: answer.action != AnswerAction::Answer,
            answer,
            version: Version::INITIAL,
            created_at: now,
            updated_at: now,
        })
        .collect();
    // The answers, the session and its draft (or its pending run) are written
    // together or not at all.
    let decomposition = atomically(unit, || {
        intake::insert_answers(unit.connection, &records)?;
        intake::update_session(unit.connection, &next)?;
        if next.state == IntakeState::Decomposition {
            return draft_or_prepare(unit, &mut next, &previous, language, caller);
        }
        Ok(None)
    })?;
    Ok(IntakeProgress {
        view: view(unit, next, language)?,
        decomposition,
    })
}

/// The session's current draft and the session version (`getIntakeDraft`).
///
/// # Errors
///
/// `not_found` for an unknown session or one without a draft yet.
pub fn get_draft(unit: &Unit<'_>, id: &Id) -> Result<DraftView, AppError> {
    let session = require_session(unit, id)?;
    let proposal = require_draft(unit, id)?;
    Ok(DraftView {
        draft: proposal.draft,
        version: session.version,
    })
}

/// Edits the draft (`updateIntakeDraft`): each part the patch carries
/// replaces the draft's. The result must pass the domain rules; unknown
/// dependencies are dropped. Steps whose estimate changed are remembered so
/// approval records them as the user's own (`personal`). A grounded draft
/// keeps its evidence, each item with the step keys the draft still has. The
/// issues and removed references are the edit's own.
///
/// # Errors
///
/// `validation_failed` for a patch outside the contract's shape
/// (`/steps/<i>/…`) or a draft that breaks a blocking rule (the step key, or
/// `/steps`), `not_found`, `version_conflict`, and `illegal_transition`
/// outside `decomposition`.
pub fn update_draft(
    unit: &Unit<'_>,
    id: &Id,
    patch: &DraftPatch,
    expected: Version,
) -> Result<DraftView, AppError> {
    check_draft_shape(patch)?;
    let session = require_session(unit, id)?;
    require_version(&session, expected)?;
    require_state(&session, IntakeState::Decomposition, "draft_edited")?;
    let stored = require_draft(unit, id)?;

    let candidate = DecompositionDraft {
        steps: patch
            .steps
            .clone()
            .unwrap_or_else(|| stored.draft.steps.clone()),
        assumptions: patch
            .assumptions
            .clone()
            .unwrap_or_else(|| stored.draft.assumptions.clone()),
        questions_remaining: patch
            .questions_remaining
            .clone()
            .unwrap_or_else(|| stored.draft.questions_remaining.clone()),
        // Kept, with the step keys the edited steps still have.
        evidence: stored.draft.evidence.clone(),
    };
    let validation = validate_decomposition(&candidate);
    let blocking = validation.blocking_issues();
    if !blocking.is_empty() {
        return Err(DomainError::ValidationFailed(blocking).into());
    }
    let now = unit.clock.now();
    let edited = edited_estimate_keys(
        &stored.draft.steps,
        &validation.draft.steps,
        &stored.edited_estimate_keys,
    );
    let draft = validation.draft;
    agents::update_draft(
        unit.connection,
        &DraftProposal {
            draft: draft.clone(),
            issues: proposal_issues(&validation.issues),
            hallucinated_refs: validation.hallucinated_refs.clone(),
            edited_estimate_keys: edited,
            schema_ok: true,
            policy_ok: !validation.split_requested,
            constraint_ok: validation.issues.is_empty(),
            version: stored.version.next(),
            updated_at: now,
            ..stored
        },
    )?;
    let next = IntakeSession {
        version: session.version.next(),
        updated_at: now,
        ..session
    };
    intake::update_session(unit.connection, &next)?;
    Ok(DraftView {
        draft,
        version: next.version,
    })
}

/// Runs `work` inside a savepoint: when it fails, everything it wrote is
/// undone, whatever the caller then does with the transaction.
pub(crate) fn atomically<T>(
    unit: &Unit<'_>,
    work: impl FnOnce() -> Result<T, AppError>,
) -> Result<T, AppError> {
    unit.connection
        .execute_batch("SAVEPOINT planner_intake")
        .map_err(StoreError::from)?;
    match work() {
        Ok(value) => {
            unit.connection
                .execute_batch("RELEASE planner_intake")
                .map_err(StoreError::from)?;
            Ok(value)
        }
        Err(error) => {
            unit.connection
                .execute_batch("ROLLBACK TO planner_intake; RELEASE planner_intake")
                .map_err(StoreError::from)?;
            Err(error)
        }
    }
}

/// The place of each step in the goal's task list: by step number, after
/// the goal's earlier tasks.
pub(crate) fn goal_positions(steps: &[DecompositionStep], first: u32) -> Vec<(String, u32)> {
    let mut by_number: Vec<&DecompositionStep> = steps.iter().collect();
    by_number.sort_by_key(|step| step_number(&step.key));
    by_number
        .into_iter()
        .zip(first..)
        .map(|(step, position)| (step.key.clone(), position))
        .collect()
}

/// Approves the draft (`approveIntakeDraft`, SERVER-SPEC §7.12): one task per
/// step in the Inbox, created after the steps it depends on, with the
/// step's title, a description naming the goal, the input's priority (3
/// when none), due and focus limit, the session's origin, the goal link,
/// and one current estimate on the five-minute grid, which is the task's base
/// for estimation learning: `personal` 0.5 for a step whose estimate the user
/// edited, `template` 0.6 for a manual session or one with a confirmed
/// template, else (an AI draft) `llm`, the AI's numbers × 1.3 with
/// confidence 0.3 (§7.12-4). Each task's `task_step` (session,
/// step key and kind, confirmed template) is learning's context. The
/// session moves to `feasibility_check` and the draft is marked approved.
///
/// All of it is one savepoint: a failure leaves no task, estimate or change
/// behind.
///
/// # Errors
///
/// `not_found`, `version_conflict`, `illegal_transition` outside
/// `decomposition` (so a second approval is refused), and
/// `validation_failed` when the stored draft breaks a blocking rule.
pub fn approve_draft(
    unit: &Unit<'_>,
    id: &Id,
    expected: Version,
) -> Result<IntakeApproval, AppError> {
    let session = require_session(unit, id)?;
    require_version(&session, expected)?;
    require_state(&session, IntakeState::Decomposition, "draft_approved")?;
    let stored = require_draft(unit, id)?;
    let validation = validate_decomposition(&stored.draft);
    let blocking = validation.blocking_issues();
    if !blocking.is_empty() {
        return Err(DomainError::ValidationFailed(blocking).into());
    }
    let ordered = approval_order(&validation.draft.steps)?;
    let language = language(unit)?;

    let (next, created) = atomically(unit, || {
        let now = unit.clock.now();
        let positions = goal_positions(
            &validation.draft.steps,
            goals::next_task_position(unit.connection, &session.goal_id)?,
        );
        let priority = session
            .input
            .priority
            .or_else(|| TaskPriority::new(DEFAULT_INTAKE_PRIORITY));
        let window = session
            .input
            .max_focus_minutes
            .map(|max_minutes| SessionWindow {
                min_minutes: max_minutes.min(MIN_SESSION_MINUTES),
                max_minutes,
            });
        // The draft's own method; a step the user re-estimated is theirs.
        let generated = if session.manual || session.template_id.is_some() {
            EstimateSource::Template
        } else {
            EstimateSource::Llm
        };
        let mut made: Vec<(&str, Task)> = Vec::with_capacity(ordered.len());
        for step in &ordered {
            let depends_on: Vec<Id> = step
                .depends_on
                .iter()
                .filter_map(|key| {
                    made.iter()
                        .find(|(made_key, _)| made_key == key)
                        .map(|(_, task)| task.id.clone())
                })
                .collect();
            let position = positions
                .iter()
                .find(|(key, _)| *key == step.key)
                .map_or(0, |(_, position)| *position);
            let task = crate::tasks::create_in_goal(
                unit,
                &TaskCreate {
                    title: step.title.clone(),
                    description: Some(approved_task_description(
                        &session.input.title,
                        step,
                        language,
                    )),
                    due_at: session.input.due_at.map(Instant::to_rfc3339),
                    due_date: session.input.due_date.map(|date| date.to_string()),
                    origin: session.origin.clone(),
                    splittable: Some(step.splittable),
                    session: window,
                    priority,
                    depends_on: Some(depends_on),
                    ..TaskCreate::default()
                },
                Some(TaskGoal {
                    goal_id: session.goal_id.clone(),
                    position,
                }),
            )?;
            let source = if stored.edited_estimate_keys.contains(&step.key) {
                EstimateSource::User
            } else {
                generated
            };
            let estimate =
                cold_start_estimate(step.estimate.p50_minutes, step.estimate.p90_minutes, source);
            estimates::insert(
                unit.connection,
                &Estimate {
                    id: unit.ids.next_id(),
                    task_id: task.id.clone(),
                    p50_minutes: estimate.p50_minutes,
                    p90_minutes: estimate.p90_minutes,
                    method: estimate.method,
                    confidence: estimate.confidence,
                    is_current: true,
                    is_base: true,
                    version: Version::INITIAL,
                    created_at: now,
                    updated_at: now,
                },
            )?;
            task_steps::insert(
                unit.connection,
                &TaskStep {
                    task_id: task.id.clone(),
                    session_id: session.id.clone(),
                    step_key: step.key.clone(),
                    kind: step.kind,
                    template_id: session.template_id.clone(),
                    version: Version::INITIAL,
                    created_at: now,
                    updated_at: now,
                },
            )?;
            made.push((&step.key, task));
        }
        let next = IntakeSession {
            state: transition(session.state, &IntakeEvent::DraftApproved)?.state,
            version: session.version.next(),
            updated_at: now,
            ..session.clone()
        };
        intake::update_session(unit.connection, &next)?;
        agents::update_draft(
            unit.connection,
            &DraftProposal {
                decision: ProposalDecision::Approved,
                version: stored.version.next(),
                updated_at: now,
                ..stored.clone()
            },
        )?;
        Ok((
            next,
            made.into_iter().map(|(_, task)| task).collect::<Vec<_>>(),
        ))
    })?;
    Ok(IntakeApproval {
        session: view(unit, next, language)?,
        tasks: created,
    })
}

/// Cancels a session that has not ended (`cancelIntakeSession`). After an
/// approval the tasks it created stay.
///
/// # Errors
///
/// `not_found`, `version_conflict`, and `illegal_transition` for a session
/// already cancelled or failed.
pub fn cancel_session(
    unit: &Unit<'_>,
    id: &Id,
    expected: Version,
) -> Result<IntakeSessionView, AppError> {
    let session = require_session(unit, id)?;
    require_version(&session, expected)?;
    let cancelled = transition(session.state, &IntakeEvent::UserCancelled)?;
    let next = IntakeSession {
        state: cancelled.state,
        version: session.version.next(),
        updated_at: unit.clock.now(),
        ..session
    };
    intake::update_session(unit.connection, &next)?;
    view(unit, next, language(unit)?)
}

pub(crate) fn answers_of(unit: &Unit<'_>, id: &Id) -> Result<Vec<IntakeAnswer>, AppError> {
    Ok(intake::list_answers(unit.connection, id)?
        .into_iter()
        .map(|record| record.answer)
        .collect())
}

/// Confirms or rejects the proposed template with no provider
/// (`confirmIntakeType`). See [`confirm_type_ai`].
///
/// # Errors
///
/// As [`confirm_type_ai`].
pub fn confirm_type(
    unit: &Unit<'_>,
    id: &Id,
    confirmation: &TypeConfirmation,
    expected: Version,
) -> Result<IntakeSessionView, AppError> {
    confirm_type_ai(unit, id, confirmation, expected, None).map(|progress| progress.view)
}

/// Confirms or rejects the template detection proposed
/// (`confirmIntakeType`). `Similar` records the named template: the session
/// moves to `decomposition` with its draft (manual, or with a `caller`
/// its AI call prepared, the template sent along) when no required field is
/// open, else to `clarification`. `NotSimilar` counts a rejection on the
/// proposed template's fingerprints, makes the type `new` (reason
/// `user_rejected_similarity`) and moves to `clarification`.
///
/// # Errors
///
/// `not_found` for an unknown session or (`Similar`) template,
/// `version_conflict`, and `illegal_transition` outside `type_detection`.
/// A failed call writes nothing.
pub fn confirm_type_ai(
    unit: &Unit<'_>,
    id: &Id,
    confirmation: &TypeConfirmation,
    expected: Version,
    caller: Option<Caller<'_>>,
) -> Result<IntakeProgress, AppError> {
    let session = require_session(unit, id)?;
    require_version(&session, expected)?;
    require_state(&session, IntakeState::TypeDetection, "type_confirmation")?;
    let language = language(unit)?;
    let answers = answers_of(unit, id)?;
    let missing = required_missing(&session.input, &answers);
    let now = unit.clock.now();
    // A rejection counts against the template detection proposed.
    let proposed = match confirmation {
        TypeConfirmation::NotSimilar => session
            .detected_type
            .as_ref()
            .and_then(|detected| detected.template_id.clone()),
        TypeConfirmation::Similar { .. } => None,
    };
    let mut next = match confirmation {
        TypeConfirmation::Similar { template_id } => {
            let template = templates::get(unit.connection, template_id)?
                .ok_or_else(|| DomainError::not_found("task template", template_id))?;
            let confirmed = transition(
                session.state,
                &IntakeEvent::TypeDetected {
                    classification: Classification::Similar,
                    missing_required: missing,
                    similar_confirmed: Some(true),
                },
            )?;
            IntakeSession {
                state: confirmed.state,
                template_id: Some(template.id),
                version: session.version.next(),
                updated_at: now,
                ..session
            }
        }
        TypeConfirmation::NotSimilar => {
            let rejected = transition(
                session.state,
                &IntakeEvent::TypeDetected {
                    classification: Classification::Similar,
                    missing_required: missing.clone(),
                    similar_confirmed: Some(false),
                },
            )?;
            let previous = session.detected_type.clone().unwrap_or(DetectedType {
                reasons: Vec::new(),
                ..DetectedType::new_type(Vec::new())
            });
            IntakeSession {
                state: rejected.state,
                detected_type: Some(previous.rejected(missing)),
                template_id: None,
                version: session.version.next(),
                updated_at: now,
                ..session
            }
        }
    };
    let decomposition = atomically(unit, || {
        if let Some(template_id) = &proposed {
            templates::add_false_positive(unit.connection, template_id, now)?;
        }
        intake::update_session(unit.connection, &next)?;
        if next.state == IntakeState::Decomposition {
            return draft_or_prepare(unit, &mut next, &answers, language, caller);
        }
        Ok(None)
    })?;
    Ok(IntakeProgress {
        view: view(unit, next, language)?,
        decomposition,
    })
}

/// Pauses the interview to come back later (`pauseIntakeSession`):
/// `clarification` → `needs_input`.
///
/// # Errors
///
/// `not_found`, `version_conflict`, and `illegal_transition` outside
/// `clarification`.
pub fn pause_session(
    unit: &Unit<'_>,
    id: &Id,
    expected: Version,
) -> Result<IntakeSessionView, AppError> {
    let session = require_session(unit, id)?;
    require_version(&session, expected)?;
    require_state(
        &session,
        IntakeState::Clarification,
        "user_requested_more_time",
    )?;
    let next = IntakeSession {
        state: transition(session.state, &IntakeEvent::UserRequestedMoreTime)?.state,
        version: session.version.next(),
        updated_at: unit.clock.now(),
        ..session
    };
    intake::update_session(unit.connection, &next)?;
    view(unit, next, language(unit)?)
}

/// Resumes a session with no provider (`resumeIntakeSession`). See
/// [`resume_session_ai`].
///
/// # Errors
///
/// As [`resume_session_ai`].
pub fn resume_session(
    unit: &Unit<'_>,
    id: &Id,
    expected: Version,
    run_in_flight: bool,
) -> Result<IntakeSessionView, AppError> {
    resume_session_ai(unit, id, expected, run_in_flight, None).map(|progress| progress.view)
}

/// Resumes a session (`resumeIntakeSession`): a paused one goes back to
/// `clarification`. An AI decomposition a restart interrupted
/// (`ai_interrupted`, no draft, not manual) is run again instead ("다시
/// 시도", one new charge), when `run_in_flight` (from the app's run registry)
/// is false: the error is cleared (version + 1) and, with a `caller`, the
/// AI call prepared; with none the manual draft is written, the session
/// becoming manual (the reference with no provider, version + 2).
///
/// # Errors
///
/// `not_found`, `version_conflict`, and `illegal_transition` for any other
/// session. A failed call writes nothing.
pub fn resume_session_ai(
    unit: &Unit<'_>,
    id: &Id,
    expected: Version,
    run_in_flight: bool,
    caller: Option<Caller<'_>>,
) -> Result<IntakeProgress, AppError> {
    let session = require_session(unit, id)?;
    require_version(&session, expected)?;
    let language = language(unit)?;
    let has_draft = agents::latest_draft(unit.connection, id)?.is_some();
    if !run_in_flight && session.is_interrupted_decomposition(has_draft) {
        let answers = answers_of(unit, id)?;
        let mut next = IntakeSession {
            error: None,
            version: session.version.next(),
            updated_at: unit.clock.now(),
            ..session
        };
        let decomposition = atomically(unit, || {
            intake::update_session(unit.connection, &next)?;
            draft_or_prepare(unit, &mut next, &answers, language, caller)
        })?;
        return Ok(IntakeProgress {
            view: view(unit, next, language)?,
            decomposition,
        });
    }
    require_state(&session, IntakeState::NeedsInput, "user_answered")?;
    let next = IntakeSession {
        state: transition(session.state, &IntakeEvent::UserAnswered)?.state,
        version: session.version.next(),
        updated_at: unit.clock.now(),
        ..session
    };
    intake::update_session(unit.connection, &next)?;
    Ok(IntakeProgress {
        view: view(unit, next, language)?,
        decomposition: None,
    })
}

/// Continues a session without AI (`enterManualIntakeMode`): it becomes
/// manual, with `error = ai_cancelled` when `run_cancelled` (the app
/// cancelled a run of the session first) and no error otherwise. A session
/// waiting in type detection becomes `new` (reason `manual_mode`) and moves
/// to `clarification`; a decomposition without a draft gets the manual
/// draft. One write (version + 1).
///
/// # Errors
///
/// `not_found`, `version_conflict`, and `illegal_transition` for a
/// cancelled or failed session. A failed call writes nothing.
pub fn enter_manual_mode(
    unit: &Unit<'_>,
    id: &Id,
    expected: Version,
    run_cancelled: bool,
) -> Result<IntakeSessionView, AppError> {
    let session = require_session(unit, id)?;
    require_version(&session, expected)?;
    if session.state.is_terminal() {
        return Err(DomainError::from(IllegalIntakeTransition {
            from: session.state,
            event: "enter_manual_mode",
        })
        .into());
    }
    let language = language(unit)?;
    let mut next = IntakeSession {
        manual: true,
        error: run_cancelled.then(IntakeErrorInfo::ai_cancelled),
        version: session.version.next(),
        updated_at: unit.clock.now(),
        ..session
    };
    if next.state == IntakeState::TypeDetection {
        let missing = required_missing(&next.input, &[]);
        next.state = transition(
            next.state,
            &IntakeEvent::TypeDetected {
                classification: Classification::New,
                missing_required: missing.clone(),
                similar_confirmed: None,
            },
        )?
        .state;
        next.detected_type = Some(DetectedType::manual_mode(missing));
    }
    let needs_draft = next.state == IntakeState::Decomposition
        && agents::latest_draft(unit.connection, id)?.is_none();
    let answers = if needs_draft {
        answers_of(unit, id)?
    } else {
        Vec::new()
    };
    atomically(unit, || {
        intake::update_session(unit.connection, &next)?;
        if needs_draft {
            save_manual_draft(unit, &mut next, &answers, language)?;
        }
        Ok(())
    })?;
    view(unit, next, language)
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::Clock;
    use ohmydate_domain::{
        CalendarDate, CurrentProgress, DecompositionIssueCode, EstimateMethod, EstimatedScope,
        ProblemCode, StepEstimate, StepKind, TaskOriginKind, TaskStatus,
    };
    use ohmydate_store::StoreError;

    use super::*;
    use crate::goals::{self as goal_cases, GoalPageQuery};
    use crate::testing::{TestApp, id};

    fn run<T>(
        test: &TestApp,
        work: impl FnOnce(&Unit<'_>) -> Result<T, AppError>,
    ) -> Result<T, AppError> {
        test.clock.advance_ms(1);
        test.app.store().write(|transaction| {
            work(&Unit {
                connection: transaction,
                clock: test.clock.as_ref(),
                ids: test.ids(),
            })
        })
    }

    fn domain(error: &AppError) -> &DomainError {
        match error {
            AppError::Domain(error) => error,
            other => panic!("expected a domain error, got {other:?}"),
        }
    }

    fn code(error: &AppError) -> ProblemCode {
        domain(error).code()
    }

    fn paths(error: &AppError) -> Vec<String> {
        match domain(error) {
            DomainError::ValidationFailed(issues) => {
                issues.iter().map(|issue| issue.path.clone()).collect()
            }
            other => panic!("expected validation_failed, got {other:?}"),
        }
    }

    fn count(test: &TestApp, table: &str) -> i64 {
        test.app
            .store()
            .read(|connection| {
                connection.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
            })
            .unwrap()
    }

    fn text(value: &str) -> IntakeValue {
        IntakeValue::Text(value.to_owned())
    }

    fn answer(field: IntakeField, value: IntakeValue) -> IntakeAnswer {
        IntakeAnswer {
            field,
            action: AnswerAction::Answer,
            value: Some(value),
        }
    }

    fn without_value(field: IntakeField, action: AnswerAction) -> IntakeAnswer {
        IntakeAnswer {
            field,
            action,
            value: None,
        }
    }

    fn v(value: u32) -> Version {
        Version::new(value).unwrap()
    }

    /// An input that already answers every required field.
    fn ready_input(title: &str) -> IntakeInput {
        IntakeInput {
            deliverable: Some("제출할 초안".into()),
            due_at: Instant::parse_rfc3339("2026-11-20T14:59:00Z").ok(),
            estimated_scope: Some(EstimatedScope::Medium),
            current_progress: Some(CurrentProgress::Fraction(0.3)),
            availability_confirmed: Some(true),
            ..IntakeInput::titled(title)
        }
    }

    fn start_with(test: &TestApp, request: IntakeSessionCreate) -> IntakeSessionView {
        run(test, |unit| create_session(unit, &request)).unwrap()
    }

    fn start(test: &TestApp, input: IntakeInput) -> IntakeSessionView {
        start_with(
            test,
            IntakeSessionCreate {
                input,
                ..IntakeSessionCreate::default()
            },
        )
    }

    fn answer_all(
        test: &TestApp,
        session: &IntakeSession,
        answers: &[IntakeAnswer],
    ) -> Result<IntakeSessionView, AppError> {
        run(test, |unit| {
            answer_questions(unit, &session.id, answers, session.version)
        })
    }

    /// A session with its manual draft: a ready input and one answer.
    fn decomposing(test: &TestApp, input: IntakeInput) -> IntakeSessionView {
        let created = start(test, input);
        answer_all(
            test,
            &created.session,
            &[answer(IntakeField::ReviewNeeded, IntakeValue::Bool(true))],
        )
        .unwrap()
    }

    fn approve(test: &TestApp, session: &IntakeSession) -> Result<IntakeApproval, AppError> {
        run(test, |unit| {
            approve_draft(unit, &session.id, session.version)
        })
    }

    fn fields(view: &IntakeSessionView) -> Vec<IntakeField> {
        view.questions
            .iter()
            .map(|question| question.field)
            .collect()
    }

    #[test]
    fn a_new_session_makes_its_goal_and_asks_the_required_fields_first() {
        let test = TestApp::new();
        let view = start(&test, IntakeInput::titled("논문 초안"));
        let session = &view.session;
        assert_eq!(session.state, IntakeState::Clarification);
        assert_eq!(session.version, Version::INITIAL);
        assert_eq!(session.round, 1);
        assert!(session.manual);
        assert_eq!(session.error, Some(IntakeErrorInfo::llm_unavailable()));
        let detected = session.detected_type.clone().unwrap();
        assert_eq!(detected.classification, Classification::New);
        assert!((detected.confidence - 1.0).abs() < f64::EPSILON);
        assert_eq!(
            detected.reasons,
            ["no_similar_template", "config:intake-agent-config@1"]
        );
        assert_eq!(detected.missing_required, IntakeField::REQUIRED);
        assert_eq!(fields(&view), IntakeField::REQUIRED);
        assert!(view.questions.iter().all(|question| question.required));
        assert_eq!(view.questions[1].prompt, "마감은 언제인가요?");
        assert!(view.assumptions.is_empty() && view.answers.is_empty());
        assert_eq!(view.draft, None);

        let page = test
            .app
            .read(|unit| goal_cases::list(unit, &GoalPageQuery::default()))
            .unwrap();
        assert_eq!(page.items.len(), 1);
        let goal = &page.items[0].goal;
        assert_eq!(
            (goal.id.clone(), goal.title.as_str()),
            (session.goal_id.clone(), "논문 초안")
        );
        assert_eq!(goal.status, GoalStatus::Active);
        assert!(page.items[0].task_ids.is_empty());
        assert_eq!(
            test.app
                .read(|unit| get_session(unit, &session.id))
                .unwrap(),
            view
        );
    }

    #[test]
    fn an_existing_goal_is_reused_and_an_unknown_or_deleted_one_writes_nothing() {
        let test = TestApp::new();
        let first = start(&test, IntakeInput::titled("논문"));
        let goal_id = first.session.goal_id.clone();
        let second = start_with(
            &test,
            IntakeSessionCreate {
                input: IntakeInput::titled("논문 2장"),
                goal_id: Some(goal_id.clone()),
                origin: None,
            },
        );
        assert_eq!(second.session.goal_id, goal_id);
        assert_eq!(count(&test, "goal"), 1);

        test.app
            .store()
            .write(|transaction| -> Result<usize, StoreError> {
                Ok(transaction.execute(
                    "UPDATE goal SET deleted_at = 1 WHERE id = ?1",
                    [goal_id.as_str()],
                )?)
            })
            .unwrap();
        for goal in [id(0x99), goal_id] {
            let error = run(&test, |unit| {
                create_session(
                    unit,
                    &IntakeSessionCreate {
                        input: IntakeInput::titled("다른 일"),
                        goal_id: Some(goal.clone()),
                        origin: None,
                    },
                )
            })
            .unwrap_err();
            assert_eq!(paths(&error), ["/goalId"]);
        }
        assert_eq!(
            (count(&test, "goal"), count(&test, "intake_session")),
            (1, 2)
        );
    }

    #[test]
    fn an_invalid_input_or_origin_writes_nothing() {
        let test = TestApp::new();
        let blank = run(&test, |unit| {
            create_session(
                unit,
                &IntakeSessionCreate {
                    input: IntakeInput::titled(" \u{3000}"),
                    ..IntakeSessionCreate::default()
                },
            )
        })
        .unwrap_err();
        assert_eq!(paths(&blank), ["/input/title"]);
        let origin = run(&test, |unit| {
            create_session(
                unit,
                &IntakeSessionCreate {
                    input: IntakeInput::titled("과제"),
                    goal_id: None,
                    origin: Some(TaskOrigin {
                        kind: TaskOriginKind::Cybercampus,
                        reference: vec!["course".into()],
                    }),
                },
            )
        })
        .unwrap_err();
        assert_eq!(paths(&origin), ["origin.ref"]);
        assert_eq!(
            (count(&test, "goal"), count(&test, "intake_session")),
            (0, 0)
        );
    }

    #[test]
    fn unknown_sessions_are_not_found_by_every_use_case() {
        let test = TestApp::new();
        let missing = id(0x77);
        let errors = [
            test.app
                .read(|unit| get_session(unit, &missing))
                .unwrap_err(),
            test.app.read(|unit| get_draft(unit, &missing)).unwrap_err(),
            run(&test, |unit| {
                answer_questions(
                    unit,
                    &missing,
                    &[without_value(IntakeField::DueAt, AnswerAction::Skip)],
                    Version::INITIAL,
                )
            })
            .unwrap_err(),
            run(&test, |unit| {
                update_draft(unit, &missing, &DraftPatch::default(), Version::INITIAL)
            })
            .unwrap_err(),
            run(&test, |unit| {
                approve_draft(unit, &missing, Version::INITIAL)
            })
            .unwrap_err(),
            run(&test, |unit| {
                cancel_session(unit, &missing, Version::INITIAL)
            })
            .unwrap_err(),
        ];
        for error in &errors {
            assert_eq!(code(error), ProblemCode::NotFound, "{error:?}");
        }
    }

    #[test]
    fn a_partial_round_stays_in_clarification_and_moves_to_round_two() {
        let test = TestApp::new();
        let created = start(&test, IntakeInput::titled("Partial answers"));
        let after = answer_all(
            &test,
            &created.session,
            &[answer(IntakeField::Priority, IntakeValue::Number(2.0))],
        )
        .unwrap();
        assert_eq!(after.session.state, IntakeState::Clarification);
        assert_eq!(after.session.round, 2);
        assert_eq!(after.session.version, v(2));
        assert_eq!(after.session.input.priority, TaskPriority::new(2));
        assert_eq!(after.answers.len(), 1);
        assert!(!after.answers[0].skipped);
        assert_eq!(
            after.answers[0].question_text,
            IntakeField::Priority.prompt(OutputLanguage::Korean)
        );
        assert_eq!(
            fields(&after),
            IntakeField::REQUIRED,
            "the required fields are still asked"
        );
        assert_eq!(
            test.app
                .read(|unit| get_session(unit, &created.session.id))
                .unwrap(),
            after
        );
    }

    #[test]
    fn an_invalid_answer_is_refused_with_its_path_and_writes_nothing() {
        let test = TestApp::new();
        let created = start(&test, IntakeInput::titled("Invalid values"));
        let six = vec![without_value(IntakeField::DueAt, AnswerAction::Idk); 6];
        let cases: [(&[IntakeAnswer], &str); 6] = [
            (
                &[answer(IntakeField::EstimatedScope, text("gigantic"))],
                "/answers/0/value",
            ),
            (
                &[answer(IntakeField::DueAt, text("2026-13-99T00:00:00Z"))],
                "/answers/0/value",
            ),
            (
                &[
                    answer(IntakeField::Deliverable, text("ok")),
                    IntakeAnswer {
                        value: Some(text("not with skip")),
                        ..without_value(IntakeField::DueAt, AnswerAction::Skip)
                    },
                ],
                "/answers/1/value",
            ),
            (
                &[without_value(
                    IntakeField::Deliverable,
                    AnswerAction::Answer,
                )],
                "/answers/0/value",
            ),
            (&[], "/answers"),
            (&six, "/answers"),
        ];
        for (answers, path) in cases {
            let error = answer_all(&test, &created.session, answers).unwrap_err();
            assert_eq!(paths(&error), [path], "{answers:?}");
        }
        let unchanged = test
            .app
            .read(|unit| get_session(unit, &created.session.id))
            .unwrap();
        assert_eq!(unchanged, created);
        assert_eq!(count(&test, "intake_answer"), 0);

        let accepted = answer_all(
            &test,
            &created.session,
            &[answer(IntakeField::DueAt, text("2026-12-01T00:00:00.000Z"))],
        )
        .unwrap();
        assert_eq!(accepted.session.state, IntakeState::Clarification);
        assert_eq!(
            accepted
                .session
                .input
                .due_at
                .map(Instant::to_rfc3339)
                .as_deref(),
            Some("2026-12-01T00:00:00.000Z")
        );
        assert_eq!(
            accepted.answers[0].answer.value,
            Some(text("2026-12-01T00:00:00.000Z"))
        );
    }

    #[test]
    fn answering_the_last_required_field_writes_the_manual_draft_in_the_same_call() {
        let test = TestApp::new();
        let created = start(&test, ready_input("논문 초안"));
        assert_eq!(
            fields(&created),
            IntakeField::OPTIONAL,
            "a ready input is asked only the optional fields"
        );
        let view = answer_all(
            &test,
            &created.session,
            &[answer(IntakeField::Priority, IntakeValue::Number(2.0))],
        )
        .unwrap();
        assert_eq!(view.session.state, IntakeState::Decomposition);
        assert_eq!(
            view.session.version,
            v(2),
            "a manual draft does not bump the version"
        );
        assert!(view.questions.is_empty() && view.assumptions.is_empty());
        let draft = view.draft.clone().unwrap();
        let keys: Vec<&str> = draft.steps.iter().map(|step| step.key.as_str()).collect();
        assert_eq!(keys, ["s1", "s2", "s3"]);
        assert_eq!(draft.steps[1].title, "논문 초안");
        assert_eq!(draft.steps[1].deliverable, "제출할 초안");
        assert_eq!(draft.steps[1].depends_on, ["s1"]);
        assert!(draft.assumptions.is_empty());

        let proposal = test
            .app
            .read(|unit| Ok(agents::latest_draft(unit.connection, &view.session.id)?))
            .unwrap()
            .unwrap();
        assert_eq!(proposal.decision, ProposalDecision::Pending);
        assert!(proposal.schema_ok && proposal.policy_ok && proposal.constraint_ok);
        let run = test
            .app
            .read(|unit| Ok(agents::get_run(unit.connection, &proposal.run_id)?))
            .unwrap()
            .unwrap();
        assert_eq!(
            (run.purpose.as_str(), run.prompt_id_version.as_str()),
            ("decomposition_manual", "manual@1")
        );
        let fetched = test
            .app
            .read(|unit| get_draft(unit, &view.session.id))
            .unwrap();
        assert_eq!(
            fetched,
            DraftView {
                draft,
                version: v(2)
            }
        );
    }

    #[test]
    fn skipped_and_unknown_fields_become_assumptions_of_the_draft() {
        let test = TestApp::new();
        let created = start(&test, IntakeInput::titled("보고서"));
        let view = answer_all(
            &test,
            &created.session,
            &[
                answer(IntakeField::Deliverable, text("요약본")),
                without_value(IntakeField::DueAt, AnswerAction::Skip),
                without_value(IntakeField::EstimatedScope, AnswerAction::Idk),
                answer(IntakeField::CurrentProgress, IntakeValue::Number(0.0)),
                without_value(IntakeField::AvailabilityConfirmed, AnswerAction::Skip),
            ],
        )
        .unwrap();
        assert_eq!(view.session.state, IntakeState::Decomposition);
        let skipped: Vec<bool> = view.answers.iter().map(|record| record.skipped).collect();
        assert_eq!(skipped, [false, true, true, false, true]);
        assert_eq!(
            view.draft.unwrap().assumptions,
            [
                "마감: 마감 없음",
                "일의 크기: 넉넉한 추정(P90) 사용",
                "쓸 시간 확인: 확인 안 됨(승인 전에 직접 확인)"
            ]
        );
    }

    #[test]
    fn the_interview_ends_after_two_rounds_even_with_fields_open() {
        let test = TestApp::new();
        let created = start(&test, IntakeInput::titled("이사 준비"));
        let round_two = answer_all(
            &test,
            &created.session,
            &[answer(IntakeField::Priority, IntakeValue::Number(1.0))],
        )
        .unwrap();
        assert_eq!(round_two.session.round, 2);
        let done = answer_all(
            &test,
            &round_two.session,
            &[answer(
                IntakeField::MaxFocusMinutes,
                IntakeValue::Number(50.0),
            )],
        )
        .unwrap();
        assert_eq!(done.session.state, IntakeState::Decomposition);
        assert_eq!(done.session.round, 2);
        assert!(done.draft.is_some());
    }

    #[test]
    fn answers_are_refused_on_a_stale_version_and_outside_clarification() {
        let test = TestApp::new();
        let created = start(&test, ready_input("과제"));
        let stale = run(&test, |unit| {
            answer_questions(
                unit,
                &created.session.id,
                &[without_value(IntakeField::Priority, AnswerAction::Skip)],
                v(5),
            )
        })
        .unwrap_err();
        assert_eq!(
            domain(&stale),
            &DomainError::VersionConflict {
                expected: v(5),
                actual: Some(Version::INITIAL)
            }
        );
        let decomposing = answer_all(
            &test,
            &created.session,
            &[without_value(IntakeField::Priority, AnswerAction::Skip)],
        )
        .unwrap();
        let late = answer_all(
            &test,
            &decomposing.session,
            &[without_value(IntakeField::Priority, AnswerAction::Skip)],
        )
        .unwrap_err();
        assert_eq!(code(&late), ProblemCode::IllegalTransition);
        assert_eq!(
            late.to_string(),
            "cannot apply user_answered while the intake session is decomposition"
        );
    }

    #[test]
    fn a_draft_edit_is_validated_and_remembers_edited_estimates() {
        let test = TestApp::new();
        let view = decomposing(&test, ready_input("논문"));
        let session_id = view.session.id.clone();
        let draft = view.draft.unwrap();
        let edit = |patch: DraftPatch, version: Version| {
            run(&test, |unit| {
                update_draft(unit, &session_id, &patch, version)
            })
        };
        let steps_with = |change: &dyn Fn(&mut Vec<DecompositionStep>)| {
            let mut steps = draft.steps.clone();
            change(&mut steps);
            DraftPatch {
                steps: Some(steps),
                ..DraftPatch::default()
            }
        };

        let stale = edit(DraftPatch::default(), v(9)).unwrap_err();
        assert_eq!(code(&stale), ProblemCode::VersionConflict);
        let shape = edit(steps_with(&|steps| steps[0].title = String::new()), v(2)).unwrap_err();
        assert_eq!(paths(&shape), ["/steps/0/title"]);
        // Two steps, and the review step is gone with the third.
        let short = edit(steps_with(&|steps| steps.truncate(2)), v(2)).unwrap_err();
        assert_eq!(paths(&short), ["/steps", "/steps"]);
        let large = edit(
            steps_with(&|steps| {
                steps[1].estimate = StepEstimate {
                    p50_minutes: 300,
                    p90_minutes: 400,
                };
            }),
            v(2),
        )
        .unwrap_err();
        assert_eq!(paths(&large), ["s2"]);
        assert_eq!(
            test.app
                .read(|unit| get_draft(unit, &session_id))
                .unwrap()
                .version,
            v(2)
        );

        let edited = edit(
            DraftPatch {
                assumptions: Some(vec!["직접 고친 가정".into()]),
                ..steps_with(&|steps| {
                    steps[1].estimate = StepEstimate {
                        p50_minutes: 181,
                        p90_minutes: 299,
                    };
                })
            },
            v(2),
        )
        .unwrap();
        assert_eq!(edited.version, v(3));
        assert_eq!(edited.draft.assumptions, ["직접 고친 가정"]);
        assert_eq!(
            test.app.read(|unit| get_draft(unit, &session_id)).unwrap(),
            edited
        );
        let stored = |test: &TestApp| {
            test.app
                .read(|unit| Ok(agents::latest_draft(unit.connection, &session_id)?))
                .unwrap()
                .unwrap()
        };
        assert_eq!(stored(&test).edited_estimate_keys, ["s2"]);

        let dangling = edit(
            steps_with(&|steps| {
                steps[1].estimate = StepEstimate {
                    p50_minutes: 181,
                    p90_minutes: 299,
                };
                steps[2].depends_on = vec!["s2".into(), "s9".into()];
            }),
            v(3),
        )
        .unwrap();
        assert_eq!(dangling.draft.steps[2].depends_on, ["s2"]);
        let proposal = stored(&test);
        assert_eq!(
            proposal.edited_estimate_keys,
            ["s2"],
            "earlier edits are kept"
        );
        assert!(!proposal.constraint_ok);
        assert_eq!(
            proposal.issues[0].code,
            DecompositionIssueCode::HallucinatedRef.as_str()
        );

        let cancelled = run(&test, |unit| cancel_session(unit, &session_id, v(4))).unwrap();
        let late = edit(DraftPatch::default(), cancelled.session.version).unwrap_err();
        assert_eq!(code(&late), ProblemCode::IllegalTransition);
        let fresh = start(&test, IntakeInput::titled("초안 없음"));
        let none = test
            .app
            .read(|unit| get_draft(unit, &fresh.session.id))
            .unwrap_err();
        assert_eq!(code(&none), ProblemCode::NotFound);
    }

    #[test]
    fn approval_creates_estimated_tasks_in_step_order_under_the_goal() {
        let test = TestApp::new();
        let view = decomposing(
            &test,
            IntakeInput {
                max_focus_minutes: Some(50),
                ..ready_input("논문 초안")
            },
        );
        let session = view.session.clone();
        let mut steps = view.draft.unwrap().steps;
        steps[1].estimate = StepEstimate {
            p50_minutes: 181,
            p90_minutes: 299,
        };
        let edited = run(&test, |unit| {
            update_draft(
                unit,
                &session.id,
                &DraftPatch {
                    steps: Some(steps),
                    ..DraftPatch::default()
                },
                session.version,
            )
        })
        .unwrap();
        let session = IntakeSession {
            version: edited.version,
            ..session
        };
        let approval = approve(&test, &session).unwrap();

        assert_eq!(
            approval.session.session.state,
            IntakeState::FeasibilityCheck
        );
        assert_eq!(approval.session.session.version, session.version.next());
        assert!(approval.session.draft.is_some());
        let tasks = &approval.tasks;
        let titles: Vec<&str> = tasks.iter().map(|task| task.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "작업 환경과 자료 준비하기",
                "논문 초안",
                "완료 기준에 맞춰 검토하기"
            ]
        );
        let inbox = test.app.read(crate::projects::inbox).unwrap();
        for (position, task) in (0..).zip(tasks) {
            assert_eq!(task.project_id, inbox.id);
            assert_eq!(task.status, TaskStatus::Todo);
            assert_eq!(task.priority, TaskPriority::new(3).unwrap());
            assert_eq!(task.due_at, session.input.due_at);
            assert!(!task.due_all_day);
            assert_eq!(
                task.session,
                Some(SessionWindow {
                    min_minutes: 15,
                    max_minutes: 50
                })
            );
            assert_eq!(
                task.goal,
                Some(TaskGoal {
                    goal_id: session.goal_id.clone(),
                    position
                })
            );
            assert_eq!(task.origin, None);
        }
        assert_eq!(
            tasks.iter().map(|task| task.splittable).collect::<Vec<_>>(),
            [false, true, false]
        );
        assert!(tasks[0].depends_on.is_empty());
        assert_eq!(tasks[1].depends_on, [tasks[0].id.clone()]);
        assert_eq!(tasks[2].depends_on, [tasks[1].id.clone()]);
        assert_eq!(
            tasks[1].description.as_deref(),
            Some("목표: 논문 초안\n\n제출할 초안\n\n완료 기준: 결과물이 요구 사항에 맞는지 확인함")
        );

        let estimate = |task: &Task| {
            test.app
                .read(|unit| Ok(estimates::current(unit.connection, &task.id)?))
                .unwrap()
                .unwrap()
        };
        let summary: Vec<(u32, u32, EstimateMethod)> = tasks
            .iter()
            .map(|task| {
                let current = estimate(task);
                (current.p50_minutes, current.p90_minutes, current.method)
            })
            .collect();
        assert_eq!(
            summary,
            [
                (30, 60, EstimateMethod::Template),
                (185, 300, EstimateMethod::Personal),
                (30, 60, EstimateMethod::Template)
            ]
        );
        assert!((estimate(&tasks[0]).confidence - 0.6).abs() < 1e-9);
        assert!((estimate(&tasks[1]).confidence - 0.5).abs() < 1e-9);
        let proposal = test
            .app
            .read(|unit| Ok(agents::latest_draft(unit.connection, &session.id)?))
            .unwrap()
            .unwrap();
        assert_eq!(proposal.decision, ProposalDecision::Approved);

        let page = test
            .app
            .read(|unit| goal_cases::list(unit, &GoalPageQuery::default()))
            .unwrap();
        let ids: Vec<Id> = tasks.iter().map(|task| task.id.clone()).collect();
        assert_eq!(page.items[0].task_ids, ids);
        assert_eq!(
            test.app
                .read(|unit| goal_cases::task_ids(unit, &session.goal_id))
                .unwrap(),
            Some(ids)
        );

        let again = approve(&test, &approval.session.session).unwrap_err();
        assert_eq!(code(&again), ProblemCode::IllegalTransition);
        assert_eq!(count(&test, "task"), 3);
    }

    #[test]
    fn approval_gives_the_input_priority_an_all_day_due_and_the_origin_to_every_task() {
        let test = TestApp::new();
        let origin = TaskOrigin {
            kind: TaskOriginKind::Notice,
            reference: vec!["sogang-notice".into(), "42".into()],
        };
        let created = start_with(
            &test,
            IntakeSessionCreate {
                input: IntakeInput {
                    due_at: None,
                    due_date: CalendarDate::parse("2026-11-20"),
                    priority: TaskPriority::new(1),
                    ..ready_input("장학금 신청")
                },
                goal_id: None,
                origin: Some(origin.clone()),
            },
        );
        assert_eq!(created.session.origin, Some(origin.clone()));
        let view = answer_all(
            &test,
            &created.session,
            &[without_value(IntakeField::ReviewNeeded, AnswerAction::Skip)],
        )
        .unwrap();
        let approval = approve(&test, &view.session).unwrap();
        let zone = test.app.read(crate::local::OwnerZone::of_owner).unwrap();
        for task in &approval.tasks {
            assert!(task.due_all_day);
            assert_eq!(zone.due_date(task), CalendarDate::parse("2026-11-20"));
            assert_eq!(task.origin, Some(origin.clone()));
            assert_eq!(task.priority, TaskPriority::new(1).unwrap());
            assert_eq!(task.session, None);
        }
        let listed = test
            .app
            .read(|unit| crate::tasks::list_by_origin(unit, &origin))
            .unwrap();
        assert_eq!(listed.len(), 3);
    }

    #[test]
    fn a_failed_approval_writes_nothing_even_when_the_caller_commits() {
        let test = TestApp::new();
        let view = decomposing(&test, ready_input("논문"));
        let session = view.session.clone();
        let snapshot = |test: &TestApp| {
            (
                count(test, "task"),
                count(test, "task_dependency"),
                count(test, "estimate"),
                test.app
                    .read(|unit| get_session(unit, &session.id))
                    .unwrap(),
                test.app
                    .read(|unit| Ok(agents::latest_draft(unit.connection, &session.id)?))
                    .unwrap(),
            )
        };
        let before = snapshot(&test);

        // A storage failure after the tasks were written: the last estimate.
        test.app
            .store()
            .write(|transaction| -> Result<(), StoreError> {
                transaction.execute_batch(
                    "CREATE TEMP TRIGGER fail_third_estimate BEFORE INSERT ON estimate
                     WHEN (SELECT count(*) FROM estimate) = 2
                     BEGIN SELECT RAISE(ABORT, 'injected'); END;",
                )?;
                Ok(())
            })
            .unwrap();
        test.clock.advance_ms(1);
        let outcome = test
            .app
            .store()
            .write(|transaction| -> Result<_, StoreError> {
                let unit = Unit {
                    connection: transaction,
                    clock: test.clock.as_ref(),
                    ids: test.ids(),
                };
                // The caller ignores the failure and commits.
                Ok(approve_draft(&unit, &session.id, session.version))
            })
            .unwrap();
        assert!(matches!(outcome, Err(AppError::Store(_))), "{outcome:?}");
        assert_eq!(snapshot(&test), before);

        // A stored draft that breaks a blocking rule: 422 and nothing written.
        test.app
            .store()
            .write(|transaction| -> Result<(), StoreError> {
                Ok(transaction.execute_batch("DROP TRIGGER temp.fail_third_estimate")?)
            })
            .unwrap();
        let mut broken = test
            .app
            .read(|unit| Ok(agents::latest_draft(unit.connection, &session.id)?))
            .unwrap()
            .unwrap();
        broken.id = id(0xb0);
        broken.created_at = test.clock.now();
        broken.draft.steps[2].kind = StepKind::Work;
        test.app
            .store()
            .write(|transaction| agents::insert_draft(transaction, &broken))
            .unwrap();
        let refused = approve(&test, &session).unwrap_err();
        assert_eq!(code(&refused), ProblemCode::ValidationFailed);
        assert_eq!(paths(&refused), ["/steps"]);
        assert_eq!(count(&test, "task"), 0);
        assert_eq!(count(&test, "estimate"), 0);
    }

    #[test]
    fn cancel_ends_a_session_once_and_keeps_approved_tasks() {
        let test = TestApp::new();
        let created = start(&test, IntakeInput::titled("취소할 일"));
        let stale = run(&test, |unit| {
            cancel_session(unit, &created.session.id, v(3))
        })
        .unwrap_err();
        assert_eq!(code(&stale), ProblemCode::VersionConflict);
        let cancelled = run(&test, |unit| {
            cancel_session(unit, &created.session.id, created.session.version)
        })
        .unwrap();
        assert_eq!(cancelled.session.state, IntakeState::Cancelled);
        assert_eq!(cancelled.session.version, v(2));
        assert!(cancelled.questions.is_empty());
        let twice = run(&test, |unit| {
            cancel_session(unit, &created.session.id, cancelled.session.version)
        })
        .unwrap_err();
        assert_eq!(
            twice.to_string(),
            "cannot apply user_cancelled while the intake session is cancelled"
        );

        let approved = approve(&test, &decomposing(&test, ready_input("논문")).session).unwrap();
        let after = run(&test, |unit| {
            cancel_session(
                unit,
                &approved.session.session.id,
                approved.session.session.version,
            )
        })
        .unwrap();
        assert_eq!(after.session.state, IntakeState::Cancelled);
        for task in &approved.tasks {
            assert!(
                test.app
                    .read(|unit| crate::tasks::get(unit, &task.id))
                    .unwrap()
                    .is_some()
            );
        }
    }

    #[test]
    fn a_second_approval_for_the_same_goal_appends_its_tasks() {
        let test = TestApp::new();
        let first = approve(&test, &decomposing(&test, ready_input("논문")).session).unwrap();
        let goal_id = first.session.session.goal_id.clone();
        let created = start_with(
            &test,
            IntakeSessionCreate {
                input: ready_input("논문 고치기"),
                goal_id: Some(goal_id.clone()),
                origin: None,
            },
        );
        let view = answer_all(
            &test,
            &created.session,
            &[without_value(IntakeField::ReviewNeeded, AnswerAction::Idk)],
        )
        .unwrap();
        let second = approve(&test, &view.session).unwrap();
        let positions: Vec<u32> = second
            .tasks
            .iter()
            .map(|task| task.goal.clone().unwrap().position)
            .collect();
        assert_eq!(positions, [3, 4, 5]);
        let expected: Vec<Id> = first
            .tasks
            .iter()
            .chain(&second.tasks)
            .map(|task| task.id.clone())
            .collect();
        let page = test
            .app
            .read(|unit| goal_cases::list(unit, &GoalPageQuery::default()))
            .unwrap();
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].task_ids, expected);
        // A deleted task keeps its place in the goal.
        let gone = &first.tasks[2];
        run(&test, |unit| {
            crate::tasks::delete(unit, &gone.id, gone.version)
        })
        .unwrap();
        assert_eq!(
            test.app
                .read(|unit| goal_cases::task_ids(unit, &goal_id))
                .unwrap(),
            Some(expected)
        );
    }

    #[test]
    fn the_owner_locale_sets_the_language_of_the_fixed_text() {
        let test = TestApp::new();
        let owner = test.app.read(crate::settings::owner).unwrap();
        run(&test, |unit| {
            crate::settings::update(
                unit,
                &crate::settings::SettingsPatch {
                    locale: Some("en-US".into()),
                    ..crate::settings::SettingsPatch::default()
                },
                owner.version,
            )
        })
        .unwrap();
        let created = start(&test, IntakeInput::titled("Thesis"));
        assert_eq!(
            created.questions[0].prompt,
            "What exactly should be produced as the deliverable?"
        );
        let view = answer_all(
            &test,
            &created.session,
            &[
                answer(IntakeField::Deliverable, text("Draft")),
                without_value(IntakeField::DueAt, AnswerAction::Skip),
                answer(IntakeField::EstimatedScope, text("small")),
                answer(IntakeField::CurrentProgress, text("none")),
                answer(IntakeField::AvailabilityConfirmed, IntakeValue::Bool(true)),
            ],
        )
        .unwrap();
        let draft = view.draft.unwrap();
        assert_eq!(draft.steps[0].title, "Prepare the workspace and inputs");
        assert_eq!(draft.assumptions, ["dueAt=no deadline assumed"]);
        assert_eq!(view.answers[1].question_text, "When is it due?");
        let approval = approve(&test, &view.session).unwrap();
        assert!(
            approval.tasks[1]
                .description
                .as_deref()
                .unwrap()
                .starts_with("Goal: Thesis\n\nDraft\n\nDone when: ")
        );
    }

    #[test]
    fn error_messages_never_carry_the_users_text() {
        let test = TestApp::new();
        let secret = "SECRET-연구계획-7f3a";
        let created = start(&test, ready_input(secret));
        let mut errors = vec![
            answer_all(
                &test,
                &created.session,
                &[answer(IntakeField::EstimatedScope, text(secret))],
            )
            .unwrap_err(),
            answer_all(
                &test,
                &created.session,
                &[answer(IntakeField::DueAt, text(secret))],
            )
            .unwrap_err(),
        ];
        let view = answer_all(
            &test,
            &created.session,
            &[without_value(IntakeField::Priority, AnswerAction::Skip)],
        )
        .unwrap();
        let mut steps = view.draft.unwrap().steps;
        steps[1].estimate.p90_minutes = 10;
        steps[1].title = secret.into();
        steps[1].deliverable = secret.into();
        errors.push(
            run(&test, |unit| {
                update_draft(
                    unit,
                    &view.session.id,
                    &DraftPatch {
                        steps: Some(steps),
                        assumptions: Some(vec![format!("{secret}{}", "x".repeat(200))]),
                        ..DraftPatch::default()
                    },
                    view.session.version,
                )
            })
            .unwrap_err(),
        );
        errors.push(
            run(&test, |unit| {
                create_session(
                    unit,
                    &IntakeSessionCreate {
                        input: IntakeInput {
                            description: Some(format!("{secret}{}", "x".repeat(4_000))),
                            ..IntakeInput::titled(secret)
                        },
                        ..IntakeSessionCreate::default()
                    },
                )
            })
            .unwrap_err(),
        );
        for error in &errors {
            let mut texts = vec![error.to_string(), format!("{error:?}")];
            if let DomainError::ValidationFailed(issues) = domain(error) {
                texts.extend(
                    issues
                        .iter()
                        .map(|issue| format!("{} {}", issue.path, issue.message)),
                );
            }
            for text in texts {
                assert!(!text.contains(secret), "{text}");
            }
        }
    }

    // ---- templates, confirmation, pause, resume and manual mode (A9) --------

    fn seed_template(test: &TestApp, name: &str) -> Id {
        run(test, |unit| {
            let now = unit.clock.now();
            let step = |key: &str, title: &str, kind| DecompositionStep {
                key: key.into(),
                title: title.into(),
                deliverable: "Report".into(),
                done_criteria: "Done".into(),
                kind,
                estimate: StepEstimate {
                    p50_minutes: 30,
                    p90_minutes: 60,
                },
                depends_on: Vec::new(),
                splittable: false,
            };
            let template = ohmydate_domain::TaskTemplate {
                id: unit.ids.next_id(),
                name: name.into(),
                steps: vec![
                    step("s1", "Prepare", StepKind::Prep),
                    step("s2", "Write quarterly report", StepKind::Work),
                    step("s3", "Review", StepKind::Review),
                ],
                stats: ohmydate_domain::TemplateStats::default(),
                source: ohmydate_domain::TemplateSource::System,
                confidence: 0.8,
                version: Version::INITIAL,
                created_at: now,
                updated_at: now,
            };
            templates::insert(unit.connection, &template)?;
            Ok(template.id)
        })
        .unwrap()
    }

    fn seed_fingerprint(test: &TestApp, template_id: &Id) {
        run(test, |unit| {
            let now = unit.clock.now();
            templates::insert_fingerprint(
                unit.connection,
                &templates::Fingerprint {
                    id: unit.ids.next_id(),
                    template_id: template_id.clone(),
                    tags: Vec::new(),
                    keywords: Vec::new(),
                    false_positive_count: 0,
                    version: Version::INITIAL,
                    created_at: now,
                    updated_at: now,
                },
            )?;
            Ok(())
        })
        .unwrap();
    }

    fn false_positives(test: &TestApp, template_id: &Id) -> u64 {
        test.app
            .store()
            .read(templates::false_positive_counts)
            .unwrap()
            .into_iter()
            .find(|(id, _)| id == template_id)
            .map_or(0, |(_, count)| count)
    }

    fn confirm(
        test: &TestApp,
        session: &IntakeSession,
        confirmation: &TypeConfirmation,
    ) -> Result<IntakeSessionView, AppError> {
        run(test, |unit| {
            confirm_type(unit, &session.id, confirmation, session.version)
        })
    }

    /// Rewrites a stored session as an AI path would leave it.
    fn rewrite(test: &TestApp, id: &Id, change: impl FnOnce(&mut IntakeSession)) -> IntakeSession {
        run(test, |unit| {
            let mut session = intake::get_session(unit.connection, id)?.unwrap();
            change(&mut session);
            intake::update_session(unit.connection, &session)?;
            Ok(session)
        })
        .unwrap()
    }

    fn ai_decomposition(session: &mut IntakeSession) {
        session.state = IntakeState::Decomposition;
        session.manual = false;
        session.error = None;
    }

    #[test]
    fn a_similar_title_waits_for_confirmation_and_rejecting_it_clarifies_as_new() {
        // Scenario B of `intake.test.ts`, with no provider configured.
        let test = TestApp::new();
        let quarterly = seed_template(&test, "Quarterly report");
        seed_template(&test, "Conference talk");
        seed_template(&test, "Home renovation");
        let created = start(
            &test,
            IntakeInput {
                deliverable: Some("Quarterly report for Q3".into()),
                ..IntakeInput::titled("Quarterly report for Q3")
            },
        );
        let session = &created.session;
        assert_eq!(session.state, IntakeState::TypeDetection);
        assert_eq!(session.version, Version::INITIAL);
        assert!(session.manual);
        assert_eq!(session.error, Some(IntakeErrorInfo::llm_unavailable()));
        assert_eq!(session.template_id, None);
        let detected = session.detected_type.clone().unwrap();
        assert_eq!(detected.classification, Classification::Similar);
        assert_eq!(detected.template_id, Some(quarterly.clone()));
        assert!(
            created.questions.is_empty(),
            "no questions before the confirmation"
        );
        assert_eq!(count(&test, "task_type_fingerprint"), 0);
        seed_fingerprint(&test, &quarterly);

        let rejected = confirm(&test, session, &TypeConfirmation::NotSimilar).unwrap();
        let clarified = &rejected.session;
        assert_eq!(clarified.state, IntakeState::Clarification);
        assert_eq!(clarified.version, v(2));
        assert_eq!(clarified.template_id, None);
        let now_new = clarified.detected_type.clone().unwrap();
        assert_eq!(now_new.classification, Classification::New);
        assert_eq!(now_new.template_id, None);
        assert!((now_new.confidence - 1.0).abs() < f64::EPSILON);
        assert_eq!(
            now_new.reasons.last().map(String::as_str),
            Some("user_rejected_similarity")
        );
        assert_eq!(
            now_new.reasons[..now_new.reasons.len() - 1],
            detected.reasons[..]
        );
        assert!(!rejected.questions.is_empty());
        assert_eq!(false_positives(&test, &quarterly), 1);
        // The same title now scores lower, and two more rejections turn it new.
        for _ in 0..2 {
            let again = start(&test, IntakeInput::titled("Quarterly report for Q3"));
            if again.session.state == IntakeState::TypeDetection {
                confirm(&test, &again.session, &TypeConfirmation::NotSimilar).unwrap();
            }
        }
        let after = start(&test, IntakeInput::titled("Quarterly report for Q3"));
        assert_eq!(after.session.state, IntakeState::Clarification);
        assert_eq!(
            after.session.detected_type.unwrap().classification,
            Classification::New
        );
    }

    #[test]
    fn confirming_a_similar_template_records_it_and_drafts_when_nothing_is_open() {
        let test = TestApp::new();
        let quarterly = seed_template(&test, "Quarterly report");
        let ready = start(&test, ready_input("Quarterly report"));
        assert_eq!(ready.session.state, IntakeState::TypeDetection);
        let confirmed = confirm(
            &test,
            &ready.session,
            &TypeConfirmation::Similar {
                template_id: quarterly.clone(),
            },
        )
        .unwrap();
        assert_eq!(confirmed.session.state, IntakeState::Decomposition);
        assert_eq!(confirmed.session.template_id, Some(quarterly.clone()));
        assert_eq!(confirmed.session.version, v(2), "already manual: one write");
        assert!(confirmed.session.manual);
        // The fork drafts the template's own steps (DECISIONS D30); the
        // reference's manual draft is its fixed outline.
        let template = run(&test, |unit| crate::templates::get(unit, &quarterly)).unwrap();
        assert_eq!(
            confirmed.draft.as_ref().map(|draft| &draft.steps),
            Some(&template.steps)
        );
        // The detection result is kept as it was.
        assert_eq!(confirmed.session.detected_type, ready.session.detected_type);

        // With required fields open, the interview starts with the template.
        let open = start(&test, IntakeInput::titled("Quarterly report"));
        let clarifying = confirm(
            &test,
            &open.session,
            &TypeConfirmation::Similar {
                template_id: quarterly.clone(),
            },
        )
        .unwrap();
        assert_eq!(clarifying.session.state, IntakeState::Clarification);
        assert_eq!(clarifying.session.template_id, Some(quarterly));
        assert!(!clarifying.questions.is_empty());
        assert_eq!(clarifying.draft, None);
    }

    #[test]
    fn a_refused_type_confirmation_writes_nothing() {
        let test = TestApp::new();
        let quarterly = seed_template(&test, "Quarterly report");
        seed_fingerprint(&test, &quarterly);
        let waiting = start(&test, IntakeInput::titled("Quarterly report"));
        // An unknown template is 404 and nothing changes.
        let unknown = test.ids().next_id();
        let error = confirm(
            &test,
            &waiting.session,
            &TypeConfirmation::Similar {
                template_id: unknown,
            },
        )
        .unwrap_err();
        assert!(matches!(
            domain(&error),
            DomainError::NotFound {
                resource: "task template",
                ..
            }
        ));
        // A stale version is 412, before the template is counted.
        let stale = IntakeSession {
            version: v(9),
            ..waiting.session.clone()
        };
        let error = confirm(&test, &stale, &TypeConfirmation::NotSimilar).unwrap_err();
        assert_eq!(code(&error), ProblemCode::VersionConflict);
        assert_eq!(false_positives(&test, &quarterly), 0);
        let unchanged = run(&test, |unit| get_session(unit, &waiting.session.id)).unwrap();
        assert_eq!(unchanged.session, waiting.session);
        // Outside type detection it is an illegal transition.
        let clarifying = start(&test, IntakeInput::titled("전혀 다른 일"));
        assert_eq!(clarifying.session.state, IntakeState::Clarification);
        let error = confirm(&test, &clarifying.session, &TypeConfirmation::NotSimilar).unwrap_err();
        assert_eq!(code(&error), ProblemCode::IllegalTransition);
        assert_eq!(
            domain(&error).to_string(),
            "cannot apply type_confirmation while the intake session is clarification"
        );
        // Rejecting a template without fingerprints counts nothing anywhere.
        let other = seed_template(&test, "Quarterly report draft");
        let second = start(&test, IntakeInput::titled("Quarterly report draft"));
        assert_eq!(
            second
                .session
                .detected_type
                .as_ref()
                .and_then(|d| d.template_id.clone()),
            Some(other.clone())
        );
        confirm(&test, &second.session, &TypeConfirmation::NotSimilar).unwrap();
        assert_eq!(false_positives(&test, &other), 0);
        assert_eq!(count(&test, "task_type_fingerprint"), 1);
    }

    #[test]
    fn pause_and_resume_move_between_clarification_and_needs_input() {
        let test = TestApp::new();
        let created = start(&test, IntakeInput::titled("논문 초안"));
        let paused = run(&test, |unit| {
            pause_session(unit, &created.session.id, created.session.version)
        })
        .unwrap();
        assert_eq!(paused.session.state, IntakeState::NeedsInput);
        assert_eq!(paused.session.version, v(2));
        assert!(paused.questions.is_empty());
        let again = run(&test, |unit| {
            pause_session(unit, &created.session.id, paused.session.version)
        })
        .unwrap_err();
        assert_eq!(
            domain(&again).to_string(),
            "cannot apply user_requested_more_time while the intake session is needs_input"
        );
        let answered = answer_all(
            &test,
            &paused.session,
            &[answer(IntakeField::Deliverable, text("초안"))],
        )
        .unwrap_err();
        assert_eq!(code(&answered), ProblemCode::IllegalTransition);
        let stale = run(&test, |unit| {
            resume_session(unit, &created.session.id, created.session.version, false)
        })
        .unwrap_err();
        assert_eq!(code(&stale), ProblemCode::VersionConflict);

        let resumed = run(&test, |unit| {
            resume_session(unit, &created.session.id, paused.session.version, false)
        })
        .unwrap();
        assert_eq!(resumed.session.state, IntakeState::Clarification);
        assert_eq!(resumed.session.version, v(3));
        assert_eq!(fields(&resumed), fields(&created));
        let twice = run(&test, |unit| {
            resume_session(unit, &created.session.id, resumed.session.version, false)
        })
        .unwrap_err();
        assert_eq!(
            domain(&twice).to_string(),
            "cannot apply user_answered while the intake session is clarification"
        );
    }

    #[test]
    fn manual_mode_without_a_run_keeps_the_existing_flow() {
        // `missing LLM provider degrades to 201 llm_unavailable and manual
        // still works` and `POST :manual with nothing in flight`.
        let test = TestApp::new();
        let created = start(
            &test,
            IntakeInput {
                deliverable: Some("Offline plan".into()),
                ..IntakeInput::titled("Offline plan")
            },
        );
        assert!(created.session.manual);
        assert_eq!(
            created.session.error,
            Some(IntakeErrorInfo::llm_unavailable())
        );
        let manual = run(&test, |unit| {
            enter_manual_mode(unit, &created.session.id, created.session.version, false)
        })
        .unwrap();
        assert!(manual.session.manual);
        assert_eq!(manual.session.error, None);
        assert_eq!(manual.session.state, IntakeState::Clarification);
        assert_eq!(manual.session.version, v(2));
        let answered = answer_all(
            &test,
            &manual.session,
            &[
                answer(IntakeField::Deliverable, text("Offline plan")),
                without_value(IntakeField::DueAt, AnswerAction::Skip),
                without_value(IntakeField::EstimatedScope, AnswerAction::Idk),
                without_value(IntakeField::CurrentProgress, AnswerAction::Skip),
                without_value(IntakeField::AvailabilityConfirmed, AnswerAction::Skip),
            ],
        )
        .unwrap();
        assert_eq!(answered.session.state, IntakeState::Decomposition);
        assert!(answered.draft.as_ref().unwrap().steps.len() >= 3);
        // Resume only retries an interrupted decomposition.
        let resume = run(&test, |unit| {
            resume_session(unit, &created.session.id, answered.session.version, false)
        })
        .unwrap_err();
        assert_eq!(code(&resume), ProblemCode::IllegalTransition);
    }

    #[test]
    fn manual_mode_out_of_type_detection_classifies_as_new_in_one_write() {
        let test = TestApp::new();
        seed_template(&test, "Quarterly report");
        let waiting = start(&test, IntakeInput::titled("Quarterly report"));
        assert_eq!(waiting.session.state, IntakeState::TypeDetection);
        let manual = run(&test, |unit| {
            enter_manual_mode(unit, &waiting.session.id, waiting.session.version, true)
        })
        .unwrap();
        assert_eq!(manual.session.state, IntakeState::Clarification);
        assert_eq!(manual.session.version, v(2));
        assert_eq!(manual.session.error, Some(IntakeErrorInfo::ai_cancelled()));
        let detected = manual.session.detected_type.clone().unwrap();
        assert_eq!(
            detected,
            DetectedType::manual_mode(required_missing(&waiting.session.input, &[]))
        );
        assert!(!manual.questions.is_empty());
        // Ended sessions cannot switch.
        let cancelled = run(&test, |unit| {
            cancel_session(unit, &manual.session.id, manual.session.version)
        })
        .unwrap();
        let error = run(&test, |unit| {
            enter_manual_mode(unit, &manual.session.id, cancelled.session.version, false)
        })
        .unwrap_err();
        assert_eq!(
            domain(&error).to_string(),
            "cannot apply enter_manual_mode while the intake session is cancelled"
        );
    }

    #[test]
    fn manual_mode_drafts_a_decomposition_that_has_no_draft() {
        let test = TestApp::new();
        let created = start(&test, ready_input("AI가 쓰던 초안"));
        let waiting = rewrite(&test, &created.session.id, ai_decomposition);
        assert_eq!(count(&test, "agent_proposal"), 0);
        let manual = run(&test, |unit| {
            enter_manual_mode(unit, &waiting.id, waiting.version, false)
        })
        .unwrap();
        assert_eq!(manual.session.state, IntakeState::Decomposition);
        assert!(manual.session.manual);
        assert_eq!(manual.session.version, waiting.version.next());
        assert_eq!(
            manual.draft.as_ref().map(|draft| draft.steps.len()),
            Some(3)
        );
        assert_eq!(count(&test, "agent_proposal"), 1);
        // With a draft, manual mode writes no second one.
        run(&test, |unit| {
            enter_manual_mode(unit, &waiting.id, manual.session.version, false)
        })
        .unwrap();
        assert_eq!(count(&test, "agent_proposal"), 1);
    }

    #[test]
    fn resume_retries_an_interrupted_decomposition_with_the_manual_draft() {
        let test = TestApp::new();
        let created = start(&test, ready_input("재시작 전에 끊긴 분해"));
        rewrite(&test, &created.session.id, ai_decomposition);
        let swept = run(&test, |unit| {
            crate::ai_runs::sweep(unit, crate::App::DEVICE)
        })
        .unwrap();
        assert_eq!(swept.sessions, 1);
        let interrupted = run(&test, |unit| get_session(unit, &created.session.id))
            .unwrap()
            .session;
        assert_eq!(interrupted.error, Some(IntakeErrorInfo::ai_interrupted()));
        assert!(!interrupted.manual);

        // While a run is in flight it is not retried.
        let busy = run(&test, |unit| {
            resume_session(unit, &interrupted.id, interrupted.version, true)
        })
        .unwrap_err();
        assert_eq!(code(&busy), ProblemCode::IllegalTransition);
        assert_eq!(count(&test, "agent_proposal"), 0);

        let retried = run(&test, |unit| {
            resume_session(unit, &interrupted.id, interrupted.version, false)
        })
        .unwrap();
        assert_eq!(retried.session.state, IntakeState::Decomposition);
        assert_eq!(retried.session.error, None);
        assert!(retried.session.manual);
        assert_eq!(retried.session.version, interrupted.version.next().next());
        assert_eq!(
            retried.draft.as_ref().map(|draft| draft.steps.len()),
            Some(3)
        );
        let again = run(&test, |unit| {
            resume_session(unit, &interrupted.id, retried.session.version, false)
        })
        .unwrap_err();
        assert_eq!(code(&again), ProblemCode::IllegalTransition);

        // A manual session with the same error is not an interrupted AI run.
        let manual = start(&test, ready_input("수동으로 끊긴 것"));
        let stuck = rewrite(&test, &manual.session.id, |session| {
            ai_decomposition(session);
            session.manual = true;
            session.error = Some(IntakeErrorInfo::ai_interrupted());
        });
        let error = run(&test, |unit| {
            resume_session(unit, &stuck.id, stuck.version, false)
        })
        .unwrap_err();
        assert_eq!(code(&error), ProblemCode::IllegalTransition);
    }
}
