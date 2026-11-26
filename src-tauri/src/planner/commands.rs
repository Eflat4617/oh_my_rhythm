//! The `planner_*` commands (PHASE2-PLAN §2.3): one per operation of the
//! planner's contract, named `planner_<verb>_<object>`. Each awaits the
//! operation gate, then takes the store lock once and runs core use-cases on
//! the store's connection (`Store::planner_read`/`planner_write`); nothing is
//! awaited while the lock is held. The version a request expects comes as an
//! argument where HTTP has `If-Match`; calls inside the app use no
//! idempotency records (double submits are stopped by the UI and versions).
//! Writes are refused while the `planner` extension is off, checked under the
//! same lock as the write; reads always work (the data layer is not the
//! extension, DECISIONS D17).
use std::sync::Mutex;

use ohmydate_app::ai_runs::Caller;
use ohmydate_app::estimation::{self, TaskEstimateInput};
use ohmydate_app::exams;
use ohmydate_app::goals::{self, GoalPageQuery};
use ohmydate_app::intake::IntakeProgress;
use ohmydate_app::local::OwnerZone;
use ohmydate_app::notes;
use ohmydate_app::projects::ProjectPatch;
use ohmydate_app::replan;
use ohmydate_app::sessions::{self, SessionListQuery, SessionStart};
use ohmydate_app::{
    approvals, availability, blocks, intake, plans, tasks, today, today_proposals, AppError, Unit,
    MAX_PAGE_LIMIT,
};
use ohmydate_app::{commitments, conflicts, projects, semester, templates, PageQuery};
use ohmydate_domain::{Id, IntakeAnswer, SessionState, TypeConfirmation, Version, WorkSession};

use super::error::PlannerError;
use super::model::PlannerTemplateSave;
use super::model::{
    block_edits, block_id, candidate_id, expected_version, local_date, plan_id, session_id,
    task_id, PlannerAvailability, PlannerAvailabilityPut, PlannerBlock, PlannerBlockPage,
    PlannerBlockQuery, PlannerDraftPatch, PlannerEditPreview, PlannerGoalPage, PlannerGoalQuery,
    PlannerIntakeApproval, PlannerIntakeDraft, PlannerIntakeSession, PlannerIntakeStart,
    PlannerPlan, PlannerPlanBlock, PlannerPlanCreate, PlannerPlanVersion, PlannerTask,
    PlannerTaskCreate, PlannerTaskPage, PlannerTaskPatch, PlannerTaskQuery, PlannerToday,
};
use super::model::{
    commitment_id, commitment_ids as model_commitment_ids, project_id, PlannerBlockConflict,
    PlannerCommitment, PlannerCommitmentCreate, PlannerCommitmentPage, PlannerCommitmentPatch,
    PlannerCommitmentQuery, PlannerProject, PlannerProjectCreate, PlannerProjectPage,
    PlannerProjectPatch, PlannerProjectQuery,
};
use super::model::{
    feedback_id, PlannerEstimationFeedbackPatch, PlannerEstimationItem, PlannerEstimationProfile,
    PlannerEstimationReset, PlannerTaskEstimateInput,
};
use super::model::{
    note_id, note_link_id, PlannerNote, PlannerNoteAiUsagePage, PlannerNoteAiUsageQuery,
    PlannerNoteCreate, PlannerNoteLinkTarget, PlannerNotePage, PlannerNotePatch, PlannerNoteQuery,
};
use super::model::{proposal_id, PlannerTodayProposal, PlannerTodayReschedule, PlannerTodayShrink};
use super::model::{
    replan_proposal_id, template_id, PlannerReplanProposal, PlannerReplanProposalPage,
    PlannerReplanQuery, PlannerReplanRequest, PlannerTemplate, PlannerTemplatePage,
    PlannerTemplateQuery,
};
use super::model::{
    term_id, timetable_rows, PlannerSemesterSettings, PlannerTerm, PlannerTermCreate,
    PlannerTermPatch, PlannerTimetable, PlannerTimetableRowInput,
};
use super::model::{
    work_session_id, PlannerEstimationFeedback, PlannerSessionReview, PlannerSessionStart,
    PlannerWorkSession,
};
use super::model::{PlannerExamReviewRequest, PlannerExamReviews};
// What only the commands take or give.
#[cfg(any(test, feature = "app"))]
use super::model::PlannerIntakeAnswer;
#[cfg(feature = "app")]
use super::model::{
    PlannerCaptureInput, PlannerCommitmentCapture, PlannerNoticeReading, PlannerTaskCapture,
    PlannerTermOverview, PlannerTypeConfirmation,
};
use crate::operation_gate::AdmissionGate;
#[cfg(feature = "app")]
use crate::AppState;
use crate::{extensions, storage::Store, Core};

/// What every window hears once a focus session's change has committed
/// (PHASE4-PLAN §2.3): the session as the command left it. The main window's
/// focus row and the mini window follow it without polling. Sent after a
/// start, pause, resume, completion and the pause at quitting; a review does
/// not change the session and is not announced.
pub(crate) const SESSION_CHANGED: &str = "planner://session-changed";

/// Runs a session command under Store and, once its transaction has committed
/// and Store is released, hands what it returned to `changed`. A refused or
/// failed command announces nothing.
pub(crate) fn announced<T>(
    store: &Mutex<Store>,
    work: impl FnOnce(&Store) -> Result<T, PlannerError>,
    changed: impl FnOnce(&T),
) -> Result<T, PlannerError> {
    let value = {
        let store = store
            .lock()
            .map_err(|_| PlannerError::internal("로컬 저장소에 접근할 수 없습니다."))?;
        work(&store)?
    };
    changed(&value);
    Ok(value)
}

/// Tells every window about a committed session change.
#[cfg(feature = "app")]
pub(crate) fn announce_session(app: &tauri::AppHandle, session: &PlannerWorkSession) {
    use tauri::Emitter;
    if let Err(error) = app.emit(SESSION_CHANGED, session) {
        eprintln!("Planner: 집중 변경을 알리지 못했습니다: {error}");
    }
}

fn with_store<T>(
    state: &Core,
    work: impl FnOnce(&Store) -> Result<T, PlannerError>,
) -> Result<T, PlannerError> {
    let store = state
        .store
        .lock()
        .map_err(|_| PlannerError::internal("로컬 저장소에 접근할 수 없습니다."))?;
    work(&store)
}

async fn admitted(state: &Core) -> Result<crate::operation_gate::AdmissionLease, PlannerError> {
    state
        .operation_gate
        .shared()
        .await
        .map_err(PlannerError::internal)
}

fn writable(store: &Store) -> Result<(), PlannerError> {
    if store
        .enabled(extensions::PLANNER)
        .map_err(PlannerError::storage)?
    {
        Ok(())
    } else {
        Err(PlannerError::disabled())
    }
}

/// Term, timetable and 학기 settings writes need the `semester` extension
/// as well as `planner` (DECISIONS D38): it shows their screens and lets
/// them write. The appointment commands need only `planner`, so a class or
/// an exam can still be changed or deleted among the appointments while
/// `semester` is off; reads always work.
fn semester_writable(store: &Store) -> Result<(), PlannerError> {
    writable(store)?;
    if store
        .enabled(extensions::SEMESTER)
        .map_err(PlannerError::storage)?
    {
        Ok(())
    } else {
        Err(PlannerError::semester_disabled())
    }
}

pub(crate) fn list_tasks(
    store: &Store,
    query: &PlannerTaskQuery,
) -> Result<PlannerTaskPage, PlannerError> {
    let (filter, page) = query.to_domain()?;
    Ok(store.planner_read(|unit| {
        let listed = tasks::list(unit, &filter, &page)?;
        PlannerTaskPage::read(unit, &listed, &OwnerZone::of_owner(unit)?)
    })?)
}

/// Open tasks (not done), by due; with `due_through` only those due on that
/// local day or before it, overdue ones included.
pub(crate) fn list_open_tasks(
    store: &Store,
    due_through: Option<&str>,
) -> Result<Vec<PlannerTask>, PlannerError> {
    let due_through = due_through
        .map(|text| local_date("due_through", text))
        .transpose()?;
    Ok(store.planner_read(|unit| {
        let zone = OwnerZone::of_owner(unit)?;
        tasks::list_open(unit, due_through)?
            .iter()
            .map(|task| PlannerTask::read(unit, task, &zone))
            .collect()
    })?)
}

pub(crate) fn create_task(
    store: &Store,
    input: &PlannerTaskCreate,
) -> Result<PlannerTask, PlannerError> {
    writable(store)?;
    let input = input.to_domain()?;
    Ok(store.planner_write(|unit| {
        let task = tasks::create(unit, &input)?;
        PlannerTask::read(unit, &task, &OwnerZone::of_owner(unit)?)
    })?)
}

pub(crate) fn update_task(
    store: &Store,
    id: &str,
    patch: &PlannerTaskPatch,
    expected: u32,
) -> Result<PlannerTask, PlannerError> {
    writable(store)?;
    let (id, patch, expected) = (
        task_id(id)?,
        patch.to_domain()?,
        expected_version(expected)?,
    );
    Ok(store.planner_write(|unit| {
        let task = tasks::update(unit, &id, &patch, expected)?;
        PlannerTask::read(unit, &task, &OwnerZone::of_owner(unit)?)
    })?)
}

pub(crate) fn complete_task(
    store: &Store,
    id: &str,
    expected: u32,
) -> Result<PlannerTask, PlannerError> {
    writable(store)?;
    let (id, expected) = (task_id(id)?, expected_version(expected)?);
    Ok(store.planner_write(|unit| {
        let task = tasks::complete(unit, &id, expected)?;
        PlannerTask::read(unit, &task, &OwnerZone::of_owner(unit)?)
    })?)
}

pub(crate) fn delete_task(store: &Store, id: &str, expected: u32) -> Result<(), PlannerError> {
    writable(store)?;
    let (id, expected) = (task_id(id)?, expected_version(expected)?);
    store.planner_write(|unit| tasks::delete(unit, &id, expected))?;
    Ok(())
}

pub(crate) fn get_availability(store: &Store) -> Result<PlannerAvailability, PlannerError> {
    Ok(store.planner_read(|unit| Ok(PlannerAvailability::from(&availability::get(unit)?)))?)
}

pub(crate) fn put_availability(
    store: &Store,
    input: &PlannerAvailabilityPut,
    expected: u32,
) -> Result<PlannerAvailability, PlannerError> {
    writable(store)?;
    let expected = expected_version(expected)?;
    // As in the core, a stale version is reported before a malformed body:
    // the caller's picture of the hours is old, and that comes first.
    Ok(store.planner_write(|unit| {
        let current = availability::version(unit)?;
        if current != expected {
            return Err(ohmydate_domain::DomainError::AvailabilityChanged {
                expected,
                actual: current,
            }
            .into());
        }
        let hours = availability::put(unit, &input.to_domain()?, expected)?;
        Ok(PlannerAvailability::from(&hours))
    })?)
}

/// Every folder, archived ones included, oldest first.
pub(crate) fn list_projects(
    store: &Store,
    query: &PlannerProjectQuery,
) -> Result<PlannerProjectPage, PlannerError> {
    let query = PageQuery::from(query);
    Ok(store.planner_read(|unit| Ok(PlannerProjectPage::from(&projects::list(unit, &query)?)))?)
}

pub(crate) fn create_project(
    store: &Store,
    input: &PlannerProjectCreate,
) -> Result<PlannerProject, PlannerError> {
    writable(store)?;
    Ok(store
        .planner_write(|unit| Ok(PlannerProject::from(&projects::create(unit, &input.title)?)))?)
}

pub(crate) fn update_project(
    store: &Store,
    id: &str,
    patch: &PlannerProjectPatch,
    expected: u32,
) -> Result<PlannerProject, PlannerError> {
    writable(store)?;
    let (id, patch, expected) = (
        project_id(id)?,
        ProjectPatch::from(patch),
        expected_version(expected)?,
    );
    Ok(store.planner_write(|unit| {
        Ok(PlannerProject::from(&projects::update(
            unit, &id, &patch, expected,
        )?))
    })?)
}

pub(crate) fn list_commitments(
    store: &Store,
    query: &PlannerCommitmentQuery,
) -> Result<PlannerCommitmentPage, PlannerError> {
    let query = commitments::WindowQuery::from(query);
    Ok(store.planner_read(|unit| {
        Ok(PlannerCommitmentPage::from(&commitments::list(
            unit, &query,
        )?))
    })?)
}

/// The plans in force whose blocks ahead lie over the appointments
/// `commitment_ids` (every appointment when `None`), DECISIONS D47. A read:
/// it works while the extension is off.
pub(crate) fn list_block_conflicts(
    store: &Store,
    commitment_ids: Option<&[String]>,
) -> Result<Vec<PlannerBlockConflict>, PlannerError> {
    let ids = commitment_ids.map(model_commitment_ids).transpose()?;
    Ok(store.planner_read(|unit| {
        Ok(conflicts::over_appointments(unit, ids.as_deref())?
            .iter()
            .map(PlannerBlockConflict::from)
            .collect())
    })?)
}

pub(crate) fn create_commitment(
    store: &Store,
    input: &PlannerCommitmentCreate,
) -> Result<PlannerCommitment, PlannerError> {
    writable(store)?;
    let input = input.to_domain()?;
    Ok(store
        .planner_write(|unit| Ok(PlannerCommitment::from(&commitments::create(unit, &input)?)))?)
}

pub(crate) fn update_commitment(
    store: &Store,
    id: &str,
    patch: &PlannerCommitmentPatch,
    expected: u32,
) -> Result<PlannerCommitment, PlannerError> {
    writable(store)?;
    let (id, patch, expected) = (
        commitment_id(id)?,
        patch.to_domain()?,
        expected_version(expected)?,
    );
    Ok(store.planner_write(|unit| {
        Ok(PlannerCommitment::from(&commitments::update(
            unit, &id, &patch, expected,
        )?))
    })?)
}

pub(crate) fn delete_commitment(
    store: &Store,
    id: &str,
    expected: u32,
) -> Result<(), PlannerError> {
    writable(store)?;
    let (id, expected) = (commitment_id(id)?, expected_version(expected)?);
    store.planner_write(|unit| commitments::delete(unit, &id, expected))?;
    Ok(())
}

/// Every live term, by first day.
pub(crate) fn list_terms(store: &Store) -> Result<Vec<PlannerTerm>, PlannerError> {
    Ok(store.planner_read(|unit| {
        Ok(semester::terms(unit)?
            .iter()
            .map(PlannerTerm::from)
            .collect())
    })?)
}

pub(crate) fn create_term(
    store: &Store,
    input: &PlannerTermCreate,
) -> Result<PlannerTerm, PlannerError> {
    semester_writable(store)?;
    let input = semester::TermCreate::from(input);
    Ok(store.planner_write(|unit| Ok(PlannerTerm::from(&semester::create_term(unit, &input)?)))?)
}

/// New days rewrite every class of the timetable, each a new version.
pub(crate) fn update_term(
    store: &Store,
    id: &str,
    patch: &PlannerTermPatch,
    expected: u32,
) -> Result<PlannerTerm, PlannerError> {
    semester_writable(store)?;
    let (id, patch, expected) = (
        term_id("id", id)?,
        semester::TermPatch::from(patch),
        expected_version(expected)?,
    );
    Ok(store.planner_write(|unit| {
        Ok(PlannerTerm::from(&semester::update_term(
            unit, &id, &patch, expected,
        )?))
    })?)
}

/// Deletes the term with its classes and exams.
pub(crate) fn delete_term(store: &Store, id: &str, expected: u32) -> Result<(), PlannerError> {
    semester_writable(store)?;
    let (id, expected) = (term_id("id", id)?, expected_version(expected)?);
    store.planner_write(|unit| semester::delete_term(unit, &id, expected))?;
    Ok(())
}

pub(crate) fn get_timetable(store: &Store, id: &str) -> Result<PlannerTimetable, PlannerError> {
    let id = term_id("term_id", id)?;
    Ok(store.planner_read(|unit| Ok(PlannerTimetable::from(&semester::timetable(unit, &id)?)))?)
}

/// `expected` is the term's version; the answer carries its next one.
pub(crate) fn put_timetable(
    store: &Store,
    id: &str,
    rows: &[PlannerTimetableRowInput],
    expected: u32,
) -> Result<PlannerTimetable, PlannerError> {
    semester_writable(store)?;
    let (id, rows, expected) = (
        term_id("term_id", id)?,
        timetable_rows(rows)?,
        expected_version(expected)?,
    );
    store
        .planner_write(|unit| {
            Ok(PlannerTimetable::from(&semester::put_timetable(
                unit, &id, &rows, expected,
            )?))
        })
        .map_err(PlannerError::timetable)
}

/// The term's classes (timetable rows and make-up classes) and exams.
pub(crate) fn list_term_commitments(
    store: &Store,
    id: &str,
) -> Result<Vec<PlannerCommitment>, PlannerError> {
    let id = term_id("term_id", id)?;
    Ok(store.planner_read(|unit| {
        Ok(semester::term_commitments(unit, &id)?
            .iter()
            .map(PlannerCommitment::from)
            .collect())
    })?)
}

pub(crate) fn semester_settings(store: &Store) -> Result<PlannerSemesterSettings, PlannerError> {
    store
        .semester_settings()
        .map(PlannerSemesterSettings::from)
        .map_err(PlannerError::storage)
}

pub(crate) fn save_semester_settings(
    store: &Store,
    settings: PlannerSemesterSettings,
) -> Result<PlannerSemesterSettings, PlannerError> {
    semester_writable(store)?;
    store
        .semester_save_settings(&settings.into())
        .map_err(PlannerError::storage)?;
    semester_settings(store)
}

/// 시험 준비 (DECISIONS D43): writes need `planner`, `semester` and the
/// 시험 준비 switch, checked under the same lock as the write.
pub(crate) fn prepare_exam_reviews(
    store: &Store,
    request: &PlannerExamReviewRequest,
) -> Result<PlannerExamReviews, PlannerError> {
    semester_writable(store)?;
    if !store
        .semester_settings()
        .map_err(PlannerError::storage)?
        .exam_prep
    {
        return Err(PlannerError::exam_prep_disabled());
    }
    let request = request.to_domain()?;
    store
        .planner_write(|unit| {
            let made = exams::prepare_reviews(unit, &request)?;
            PlannerExamReviews::read(unit, &made)
        })
        .map_err(PlannerError::exam_reviews)
}

/// Live notes, newest change first, or the matches of `q` best first.
pub(crate) fn list_notes(
    store: &Store,
    query: &PlannerNoteQuery,
) -> Result<PlannerNotePage, PlannerError> {
    let query = query.to_domain()?;
    Ok(store.planner_read(|unit| PlannerNotePage::read(unit, &notes::list(unit, &query)?))?)
}

pub(crate) fn get_note(store: &Store, id: &str) -> Result<PlannerNote, PlannerError> {
    let id = note_id(id)?;
    Ok(store.planner_read(|unit| PlannerNote::read(unit, &notes::get(unit, &id)?))?)
}

pub(crate) fn create_note(
    store: &Store,
    input: &PlannerNoteCreate,
) -> Result<PlannerNote, PlannerError> {
    writable(store)?;
    let input = input.to_domain()?;
    Ok(store.planner_write(|unit| PlannerNote::read(unit, &notes::create(unit, &input)?))?)
}

pub(crate) fn update_note(
    store: &Store,
    id: &str,
    patch: &PlannerNotePatch,
    expected: u32,
) -> Result<PlannerNote, PlannerError> {
    writable(store)?;
    let (id, patch, expected) = (
        note_id(id)?,
        patch.to_domain()?,
        expected_version(expected)?,
    );
    Ok(store.planner_write(|unit| {
        PlannerNote::read(unit, &notes::update(unit, &id, &patch, expected)?)
    })?)
}

pub(crate) fn delete_note(store: &Store, id: &str, expected: u32) -> Result<(), PlannerError> {
    writable(store)?;
    let (id, expected) = (note_id(id)?, expected_version(expected)?);
    store.planner_write(|unit| notes::delete(unit, &id, expected))?;
    Ok(())
}

pub(crate) fn add_note_link(
    store: &Store,
    id: &str,
    link: &PlannerNoteLinkTarget,
    expected: u32,
) -> Result<PlannerNote, PlannerError> {
    writable(store)?;
    let (id, target, expected) = (note_id(id)?, link.to_domain()?, expected_version(expected)?);
    Ok(store.planner_write(|unit| {
        PlannerNote::read(unit, &notes::add_link(unit, &id, &target, expected)?)
    })?)
}

pub(crate) fn remove_note_link(
    store: &Store,
    id: &str,
    link_id: &str,
    expected: u32,
) -> Result<PlannerNote, PlannerError> {
    writable(store)?;
    let (id, link_id, expected) = (
        note_id(id)?,
        note_link_id(link_id)?,
        expected_version(expected)?,
    );
    Ok(store.planner_write(|unit| {
        PlannerNote::read(unit, &notes::remove_link(unit, &id, &link_id, expected)?)
    })?)
}

pub(crate) fn list_note_ai_usage(
    store: &Store,
    id: &str,
    query: &PlannerNoteAiUsageQuery,
) -> Result<PlannerNoteAiUsagePage, PlannerError> {
    let (id, query) = (note_id(id)?, PageQuery::from(query));
    Ok(store.planner_read(|unit| {
        Ok(PlannerNoteAiUsagePage::from(&notes::list_ai_usage(
            unit, &id, &query,
        )?))
    })?)
}

/// `expected` is the task's version; the task itself does not change.
pub(crate) fn promote_task_description(
    store: &Store,
    id: &str,
    expected: u32,
) -> Result<PlannerNote, PlannerError> {
    writable(store)?;
    let (id, expected) = (task_id(id)?, expected_version(expected)?);
    Ok(store.planner_write(|unit| {
        PlannerNote::read(unit, &notes::promote_task_description(unit, &id, expected)?)
    })?)
}

/// Saves the approved plan of a goal as a template (the fork's, DECISIONS
/// D30): the steps and base times of its live tasks, named `name` or the
/// goal's title. A refused outline is worded for the goal.
pub(crate) fn save_template(
    store: &Store,
    request: &PlannerTemplateSave,
) -> Result<super::model::PlannerTemplate, PlannerError> {
    writable(store)?;
    let request = request.to_domain()?;
    store
        .planner_write(|unit| {
            Ok(super::model::PlannerTemplate::from(
                &ohmydate_app::templates::save_from_goal(unit, &request)?,
            ))
        })
        .map_err(PlannerError::template_save)
}

/// `expected` is the template's version; learning moves it when it writes
/// the template's statistics.
pub(crate) fn rename_template(
    store: &Store,
    id: &str,
    name: &str,
    expected: u32,
) -> Result<super::model::PlannerTemplate, PlannerError> {
    writable(store)?;
    let (id, expected) = (super::model::template_id(id)?, expected_version(expected)?);
    Ok(store.planner_write(|unit| {
        Ok(super::model::PlannerTemplate::from(
            &ohmydate_app::templates::rename(unit, &id, name, expected)?,
        ))
    })?)
}

/// The tasks planned with the template and their learning stay.
pub(crate) fn delete_template(store: &Store, id: &str, expected: u32) -> Result<(), PlannerError> {
    writable(store)?;
    let (id, expected) = (super::model::template_id(id)?, expected_version(expected)?);
    Ok(store.planner_write(|unit| ohmydate_app::templates::delete(unit, &id, expected))?)
}

/// "내 패턴": what learning knows, with the numbers behind it.
pub(crate) fn get_estimation_profile(
    store: &Store,
) -> Result<PlannerEstimationProfile, PlannerError> {
    Ok(store
        .planner_read(|unit| PlannerEstimationProfile::read(unit, &estimation::profile(unit)?))?)
}

/// `expected` is the sample's version; the answer is the sample after
/// learning recomputed.
pub(crate) fn update_estimation_feedback(
    store: &Store,
    id: &str,
    patch: &PlannerEstimationFeedbackPatch,
    expected: u32,
) -> Result<PlannerEstimationItem, PlannerError> {
    writable(store)?;
    let (id, expected) = (feedback_id(id)?, expected_version(expected)?);
    Ok(store.planner_write(|unit| {
        let item = estimation::set_excluded(unit, &id, patch.excluded, expected)?;
        PlannerEstimationItem::read(unit, &item)
    })?)
}

pub(crate) fn reset_estimation(
    store: &Store,
    reset: &PlannerEstimationReset,
) -> Result<PlannerEstimationProfile, PlannerError> {
    writable(store)?;
    let reset = reset.to_domain()?;
    Ok(store.planner_write(|unit| {
        PlannerEstimationProfile::read(unit, &estimation::reset(unit, &reset)?)
    })?)
}

/// `expected` is the task's version; the task's own fields do not change.
/// Returns the task with its new estimate.
pub(crate) fn set_task_estimate(
    store: &Store,
    id: &str,
    estimate: &PlannerTaskEstimateInput,
    expected: u32,
) -> Result<PlannerTask, PlannerError> {
    writable(store)?;
    let (id, expected) = (task_id(id)?, expected_version(expected)?);
    Ok(store.planner_write(|unit| {
        estimation::set_task_estimate(unit, &id, &TaskEstimateInput::from(estimate), expected)?;
        let task = tasks::get(unit, &id)?
            .ok_or_else(|| ohmydate_domain::DomainError::not_found("task", &id))?;
        PlannerTask::read(unit, &task, &OwnerZone::of_owner(unit)?)
    })?)
}

/// This device's name in the planner's rows of one device: a focus
/// session's `client_id`, an AI run's `device_id`. `desktop`
/// ([`DESKTOP_CLIENT`](super::model::DESKTOP_CLIENT)) until
/// device sync gives it an id (PHASE5-PLAN §2.5, `device_sync::device_name`).
pub(super) fn this_device(unit: &Unit<'_>) -> Result<String, AppError> {
    crate::device_sync::device_name(unit.connection)
        .map_err(|error| AppError::from(ohmydate_store::StoreError::from(error)))
}

/// Who makes an AI call: the AI 도우미's host (`provider`), from this device
/// (`device`, [`this_device`]). None without a provider.
pub(super) fn caller<'a>(provider: Option<&'a str>, device: &'a str) -> Option<Caller<'a>> {
    provider.map(|provider| Caller { provider, device })
}

/// Who makes the decomposition call an interview's step may prepare.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StepAi<'a> {
    /// Nobody: an interview reaching its draft gets the manual one.
    Manual,
    /// This device, with its own AI 도우미's provider (its host).
    Here(&'a str),
    /// Another place, with the provider it names (the server AI's host, or
    /// `chatgpt`): the call is handed over as an AI job for that executor
    /// in the step's transaction (PHASE8-PLAN §2.5, B36, B37).
    Job(&'a str, crate::storage::ai_jobs::Executor),
}

/// An interview's step in one write transaction: `work` runs with the
/// caller `ai` names; a call for the server is handed over as an AI job
/// (`assistant::jobs::hand_over`) under a run named after it.
fn step(
    store: &Store,
    ai: StepAi<'_>,
    work: impl FnOnce(&Unit<'_>, Option<Caller<'_>>) -> Result<IntakeProgress, AppError>,
) -> Result<IntakeProgress, PlannerError> {
    writable(store)?;
    Ok(store.planner_write(|unit| match ai {
        StepAi::Manual => work(unit, None),
        StepAi::Here(provider) => {
            let device = this_device(unit)?;
            work(unit, caller(Some(provider), &device))
        }
        StepAi::Job(provider, executor) => {
            let job = unit.ids.next_id().to_string();
            let marker = crate::assistant::jobs::marker(&job);
            let progress = work(unit, caller(Some(provider), &marker))?;
            crate::assistant::jobs::hand_over(unit, &job, executor, progress)
        }
    })?)
}

/// Starts an interview: an AI session with `provider` (the AI 도우미's host
/// when it can be used now), else a manual one recording `llm_unavailable`.
pub(crate) fn start_intake_ai(
    store: &Store,
    request: &PlannerIntakeStart,
    provider: Option<&str>,
) -> Result<PlannerIntakeSession, PlannerError> {
    writable(store)?;
    let request = request.to_domain()?;
    Ok(store.planner_write(|unit| {
        Ok(PlannerIntakeSession::from(&intake::create_session_ai(
            unit, &request, provider,
        )?))
    })?)
}

/// [`start_intake_ai`] without the AI 도우미: the manual interview.
#[cfg(test)]
pub(crate) fn start_intake(
    store: &Store,
    request: &PlannerIntakeStart,
) -> Result<PlannerIntakeSession, PlannerError> {
    start_intake_ai(store, request, None)
}

pub(crate) fn get_intake(store: &Store, id: &str) -> Result<PlannerIntakeSession, PlannerError> {
    let id = session_id(id)?;
    Ok(store
        .planner_read(|unit| Ok(PlannerIntakeSession::from(&intake::get_session(unit, &id)?)))?)
}

/// Records answers; a session that reaches `decomposition` gets its manual
/// draft, or with `provider` and an AI session its AI call prepared (the
/// progress's `decomposition`, to run with `planner::intake_ai`).
pub(crate) fn answer_intake_ai(
    store: &Store,
    id: &Id,
    answers: &[IntakeAnswer],
    expected: Version,
    ai: StepAi<'_>,
) -> Result<IntakeProgress, PlannerError> {
    step(store, ai, |unit, caller| {
        intake::answer_questions_ai(unit, id, answers, expected, caller)
    })
}

/// [`answer_intake_ai`] without the AI 도우미: the manual interview.
#[cfg(test)]
pub(crate) fn answer_intake(
    store: &Store,
    id: &str,
    answers: &[PlannerIntakeAnswer],
    expected: u32,
) -> Result<PlannerIntakeSession, PlannerError> {
    writable(store)?;
    let (id, answers, expected) = (
        session_id(id)?,
        super::model::answers_to_domain(answers)?,
        expected_version(expected)?,
    );
    answer_intake_ai(store, &id, &answers, expected, StepAi::Manual)
        .map(|progress| PlannerIntakeSession::from(&progress.view))
}

/// Confirms the proposed template or turns it down; a session that reaches
/// `decomposition` gets its draft as [`answer_intake_ai`] does.
pub(crate) fn confirm_intake_type(
    store: &Store,
    id: &Id,
    confirmation: &TypeConfirmation,
    expected: Version,
    ai: StepAi<'_>,
) -> Result<IntakeProgress, PlannerError> {
    step(store, ai, |unit, caller| {
        intake::confirm_type_ai(unit, id, confirmation, expected, caller)
    })
}

pub(crate) fn pause_intake(
    store: &Store,
    id: &str,
    expected: u32,
) -> Result<PlannerIntakeSession, PlannerError> {
    writable(store)?;
    let (id, expected) = (session_id(id)?, expected_version(expected)?);
    Ok(store.planner_write(|unit| {
        Ok(PlannerIntakeSession::from(&intake::pause_session(
            unit, &id, expected,
        )?))
    })?)
}

/// Resumes a paused interview, or runs an interrupted AI decomposition
/// again when `run_in_flight` (the AI 도우미's runs) is false: its AI call
/// prepared with `provider`, else the manual draft.
pub(crate) fn resume_intake(
    store: &Store,
    id: &Id,
    expected: Version,
    run_in_flight: bool,
    ai: StepAi<'_>,
) -> Result<IntakeProgress, PlannerError> {
    step(store, ai, |unit, caller| {
        intake::resume_session_ai(unit, id, expected, run_in_flight, caller)
    })
}

/// Continues without AI; `run_cancelled` says a call of the session ended
/// because the person stopped it (`ai_cancelled`). A call handed to the
/// account's server stops with it, in the same transaction (B36), and
/// counts as stopped.
pub(crate) fn manual_intake(
    store: &Store,
    id: &str,
    expected: u32,
    run_cancelled: bool,
) -> Result<PlannerIntakeSession, PlannerError> {
    writable(store)?;
    let (id, expected) = (session_id(id)?, expected_version(expected)?);
    Ok(store.planner_write(|unit| {
        let handed = crate::assistant::jobs::stop_for_session(unit, &id)?;
        Ok(PlannerIntakeSession::from(&intake::enter_manual_mode(
            unit,
            &id,
            expected,
            run_cancelled || handed,
        )?))
    })?)
}

pub(crate) fn list_templates(
    store: &Store,
    query: &PlannerTemplateQuery,
) -> Result<PlannerTemplatePage, PlannerError> {
    let query = ohmydate_app::templates::TemplateListQuery::from(query);
    Ok(
        store
            .planner_read(|unit| Ok(PlannerTemplatePage::from(&templates::list(unit, &query)?)))?,
    )
}

pub(crate) fn get_template(store: &Store, id: &str) -> Result<PlannerTemplate, PlannerError> {
    let id = template_id(id)?;
    Ok(store.planner_read(|unit| Ok(PlannerTemplate::from(&templates::get(unit, &id)?)))?)
}

pub(crate) fn cancel_intake(
    store: &Store,
    id: &str,
    expected: u32,
) -> Result<PlannerIntakeSession, PlannerError> {
    writable(store)?;
    let (id, expected) = (session_id(id)?, expected_version(expected)?);
    Ok(store.planner_write(|unit| {
        // A call handed to the account's server stops with the interview.
        crate::assistant::jobs::stop_for_session(unit, &id)?;
        Ok(PlannerIntakeSession::from(&intake::cancel_session(
            unit, &id, expected,
        )?))
    })?)
}

pub(crate) fn get_draft(store: &Store, id: &str) -> Result<PlannerIntakeDraft, PlannerError> {
    let id = session_id(id)?;
    Ok(store.planner_read(|unit| Ok(PlannerIntakeDraft::from(&intake::get_draft(unit, &id)?)))?)
}

pub(crate) fn update_draft(
    store: &Store,
    id: &str,
    patch: &PlannerDraftPatch,
    expected: u32,
) -> Result<PlannerIntakeDraft, PlannerError> {
    writable(store)?;
    let (id, patch, expected) = (
        session_id(id)?,
        patch.to_domain()?,
        expected_version(expected)?,
    );
    Ok(store.planner_write(|unit| {
        Ok(PlannerIntakeDraft::from(&intake::update_draft(
            unit, &id, &patch, expected,
        )?))
    })?)
}

pub(crate) fn approve_draft(
    store: &Store,
    id: &str,
    expected: u32,
) -> Result<PlannerIntakeApproval, PlannerError> {
    writable(store)?;
    let (id, expected) = (session_id(id)?, expected_version(expected)?);
    Ok(store.planner_write(|unit| {
        let approval = intake::approve_draft(unit, &id, expected)?;
        PlannerIntakeApproval::read(unit, &approval, &OwnerZone::of_owner(unit)?)
    })?)
}

pub(crate) fn list_goals(
    store: &Store,
    query: &PlannerGoalQuery,
) -> Result<PlannerGoalPage, PlannerError> {
    let query = GoalPageQuery::from(query);
    Ok(store.planner_read(|unit| Ok(PlannerGoalPage::from(&goals::list(unit, &query)?)))?)
}

pub(crate) fn create_plan(
    store: &Store,
    request: &PlannerPlanCreate,
) -> Result<PlannerPlan, PlannerError> {
    writable(store)?;
    let request = request.to_domain()?;
    Ok(store.planner_write(|unit| Ok(PlannerPlan::from(&plans::create(unit, &request)?)))?)
}

pub(crate) fn get_plan(store: &Store, id: &str) -> Result<PlannerPlan, PlannerError> {
    let id = plan_id(id)?;
    Ok(store.planner_read(|unit| Ok(PlannerPlan::from(&plans::get(unit, &id)?)))?)
}

pub(crate) fn regenerate_plan(
    store: &Store,
    id: &str,
    expected: u32,
) -> Result<PlannerPlan, PlannerError> {
    writable(store)?;
    let (id, expected) = (plan_id(id)?, expected_version(expected)?);
    Ok(store
        .planner_write(|unit| Ok(PlannerPlan::from(&plans::regenerate(unit, &id, expected)?)))?)
}

/// Writes nothing, so it runs while the extension is off too.
pub(crate) fn preview_candidate(
    store: &Store,
    plan: &str,
    candidate: &str,
    blocks: &[PlannerPlanBlock],
    expected: u32,
) -> Result<PlannerEditPreview, PlannerError> {
    let (plan, candidate, edits, expected) = (
        plan_id(plan)?,
        candidate_id(candidate)?,
        block_edits(blocks, "/blocks")?,
        expected_version(expected)?,
    );
    Ok(store.planner_read(|unit| {
        Ok(PlannerEditPreview::from(&approvals::preview_edit(
            unit, &plan, &candidate, &edits, expected,
        )?))
    })?)
}

/// The approval's idempotency key is a new UUIDv7 each time (PHASE2-PLAN
/// §2.3): a double submit is stopped by the screen and the plan version, not
/// replayed.
pub(crate) fn approve_candidate(
    store: &Store,
    plan: &str,
    candidate: &str,
    edited: Option<&[PlannerPlanBlock]>,
    availability_version: u32,
) -> Result<PlannerPlanVersion, PlannerError> {
    writable(store)?;
    let (plan, candidate, edits, availability) = (
        plan_id(plan)?,
        candidate_id(candidate)?,
        edited
            .map(|blocks| block_edits(blocks, "/edited_blocks"))
            .transpose()?,
        expected_version(availability_version)?,
    );
    Ok(store.planner_write(|unit| {
        let key = unit.ids.next_id().to_string();
        Ok(PlannerPlanVersion::from(&approvals::approve(
            unit,
            &plan,
            &candidate,
            edits.as_deref(),
            availability,
            &key,
        )?))
    })?)
}

pub(crate) fn list_blocks(
    store: &Store,
    query: &PlannerBlockQuery,
) -> Result<PlannerBlockPage, PlannerError> {
    let query = blocks::BlockListQuery::from(query);
    Ok(store.planner_read(|unit| Ok(PlannerBlockPage::from(&blocks::list(unit, &query)?)))?)
}

pub(crate) fn set_block_lock(
    store: &Store,
    id: &str,
    locked: bool,
    expected: u32,
) -> Result<PlannerBlock, PlannerError> {
    writable(store)?;
    let (id, expected) = (block_id(id)?, expected_version(expected)?);
    Ok(store.planner_write(|unit| {
        Ok(PlannerBlock::from(&blocks::set_lock(
            unit, &id, locked, expected,
        )?))
    })?)
}

/// The local day `date` names, or else today in the zone the day is read in
/// (`today::current_date`).
fn day_of(unit: &Unit<'_>, date: Option<&str>) -> Result<String, AppError> {
    match date {
        Some(date) => Ok(date.to_owned()),
        None => Ok(today::current_date(unit)?.to_string()),
    }
}

pub(crate) fn get_today(store: &Store, date: Option<&str>) -> Result<PlannerToday, PlannerError> {
    Ok(store.planner_read(|unit| {
        let date = day_of(unit, date)?;
        PlannerToday::read(unit, &today::get(unit, &date)?)
    })?)
}

/// `expected` is the version of the block's plan (its day line's
/// `plan.version`). Only the proposal is written.
pub(crate) fn shrink_today(
    store: &Store,
    shrink: &PlannerTodayShrink,
    expected: u32,
) -> Result<PlannerTodayProposal, PlannerError> {
    writable(store)?;
    let (shrink, expected) = (shrink.to_domain()?, expected_version(expected)?);
    store
        .planner_write(|unit| {
            let proposal = today_proposals::shrink(unit, &shrink, expected)?;
            PlannerTodayProposal::read(unit, &proposal)
        })
        .map_err(PlannerError::today_proposal)
}

/// `expected` is the version of the blocks' one plan (their day lines'
/// `plan.version`). Only the proposal is written.
pub(crate) fn reschedule_today(
    store: &Store,
    reschedule: &PlannerTodayReschedule,
    expected: u32,
) -> Result<PlannerTodayProposal, PlannerError> {
    writable(store)?;
    let (reschedule, expected) = (reschedule.to_domain()?, expected_version(expected)?);
    store
        .planner_write(|unit| {
            let proposal = today_proposals::reschedule(unit, &reschedule, expected)?;
            PlannerTodayProposal::read(unit, &proposal)
        })
        .map_err(PlannerError::today_proposal)
}

/// `availability_version` is the proposal's. The idempotency key is a new
/// UUIDv7 each time, as for a candidate's approval: a second approval of the
/// same proposal is refused, not replayed.
pub(crate) fn approve_today_proposal(
    store: &Store,
    id: &str,
    availability_version: u32,
) -> Result<PlannerPlanVersion, PlannerError> {
    writable(store)?;
    let (id, availability) = (proposal_id(id)?, expected_version(availability_version)?);
    store
        .planner_write(|unit| {
            let key = unit.ids.next_id().to_string();
            Ok(PlannerPlanVersion::from(&today_proposals::approve(
                unit,
                &id,
                availability,
                &key,
            )?))
        })
        .map_err(PlannerError::today_proposal)
}

/// `requestReplanProposal` (다시 맞추기 요청): a new schedule of the plan's
/// future blocks, stored as a pending proposal for a day; no block changes.
/// A pending proposal of the plan with the same reason is superseded.
/// Refused while the reason's rejection or the day's two proposals hold it
/// back (`replan_suppressed` with `retry_after_sec`).
pub(crate) fn request_replan_proposal(
    store: &Store,
    request: &PlannerReplanRequest,
) -> Result<PlannerReplanProposal, PlannerError> {
    writable(store)?;
    let request = request.to_domain()?;
    store
        .planner_write(|unit| {
            let proposal = replan::request(unit, &request)?;
            PlannerReplanProposal::read(unit, &proposal)
        })
        .map_err(PlannerError::replan)
}

/// `listReplanProposals`: newest first. The core expires stale proposals
/// first, so it runs in a write transaction, but it is a read: it works
/// while the extension is off.
pub(crate) fn list_replan_proposals(
    store: &Store,
    query: &PlannerReplanQuery,
) -> Result<PlannerReplanProposalPage, PlannerError> {
    let query = query.to_domain()?;
    Ok(store.planner_write(|unit| {
        let page = replan::list(unit, &query)?;
        PlannerReplanProposalPage::read(unit, &page)
    })?)
}

/// `getReplanProposal`: a read in a write transaction, as the list.
pub(crate) fn get_replan_proposal(
    store: &Store,
    id: &str,
) -> Result<PlannerReplanProposal, PlannerError> {
    let id = replan_proposal_id(id)?;
    Ok(store.planner_write(|unit| {
        let proposal = replan::get(unit, &id)?;
        PlannerReplanProposal::read(unit, &proposal)
    })?)
}

/// `rejectReplanProposal`: `expected` is the proposal's version. The
/// optional reason is the person's own text: it is stored and never
/// returned. The plan's proposals with the same reason are held back for a
/// day.
pub(crate) fn reject_replan_proposal(
    store: &Store,
    id: &str,
    reason: Option<&str>,
    expected: u32,
) -> Result<PlannerReplanProposal, PlannerError> {
    writable(store)?;
    let (id, expected) = (replan_proposal_id(id)?, expected_version(expected)?);
    store
        .planner_write(|unit| {
            let proposal = replan::reject(unit, &id, reason, expected)?;
            PlannerReplanProposal::read(unit, &proposal)
        })
        .map_err(PlannerError::replan)
}

/// `approveReplanProposal`: `availability_version` is the proposal's. The
/// idempotency key is a new UUIDv7 each time, as for a candidate's
/// approval: a second approval of the same proposal is refused, not
/// replayed.
pub(crate) fn approve_replan_proposal(
    store: &Store,
    id: &str,
    edited: Option<&[PlannerPlanBlock]>,
    availability_version: u32,
) -> Result<PlannerPlanVersion, PlannerError> {
    writable(store)?;
    let (id, edits, availability) = (
        replan_proposal_id(id)?,
        edited
            .map(|blocks| block_edits(blocks, "/edited_blocks"))
            .transpose()
            .map_err(PlannerError::replan)?,
        expected_version(availability_version)?,
    );
    store
        .planner_write(|unit| {
            let key = unit.ids.next_id().to_string();
            Ok(PlannerPlanVersion::from(&replan::approve(
                unit,
                &id,
                edits.as_deref(),
                availability,
                &key,
            )?))
        })
        .map_err(PlannerError::replan)
}

/// Starts a session now, as this app (PHASE2-PLAN §2.10).
pub(crate) fn start_session(
    store: &Store,
    start: &PlannerSessionStart,
) -> Result<PlannerWorkSession, PlannerError> {
    writable(store)?;
    let (task_id, block_id) = start.ids()?;
    Ok(store.planner_write(|unit| {
        let session = sessions::create(
            unit,
            &SessionStart {
                task_id,
                block_id,
                client_started_at: unit.clock.now().to_rfc3339(),
                client_id: this_device(unit)?,
            },
        )?;
        PlannerWorkSession::read(unit, &session)
    })?)
}

/// A session event (pause, resume, complete) as it happens: the client time
/// the core clamps is the app's own clock.
type SessionEvent = fn(&Unit<'_>, &Id, &str, Version) -> Result<WorkSession, AppError>;

fn session_event(
    store: &Store,
    id: &str,
    expected: u32,
    event: SessionEvent,
) -> Result<PlannerWorkSession, PlannerError> {
    writable(store)?;
    let (id, expected) = (work_session_id(id)?, expected_version(expected)?);
    Ok(store.planner_write(|unit| {
        let session = event(unit, &id, &unit.clock.now().to_rfc3339(), expected)?;
        PlannerWorkSession::read(unit, &session)
    })?)
}

pub(crate) fn pause_session(
    store: &Store,
    id: &str,
    expected: u32,
) -> Result<PlannerWorkSession, PlannerError> {
    session_event(store, id, expected, sessions::pause)
}

pub(crate) fn resume_session(
    store: &Store,
    id: &str,
    expected: u32,
) -> Result<PlannerWorkSession, PlannerError> {
    session_event(store, id, expected, sessions::resume)
}

pub(crate) fn complete_session(
    store: &Store,
    id: &str,
    expected: u32,
) -> Result<PlannerWorkSession, PlannerError> {
    session_event(store, id, expected, sessions::complete)
}

pub(crate) fn review_session(
    store: &Store,
    id: &str,
    review: &PlannerSessionReview,
    expected: u32,
) -> Result<PlannerEstimationFeedback, PlannerError> {
    writable(store)?;
    let (id, review, expected) = (
        work_session_id(id)?,
        review.to_domain()?,
        expected_version(expected)?,
    );
    Ok(store.planner_write(|unit| {
        Ok(PlannerEstimationFeedback::from(&sessions::review(
            unit, &id, &review, expected,
        )?))
    })?)
}

/// The paused session changed last, if any.
fn latest_paused(unit: &Unit<'_>) -> Result<Option<WorkSession>, AppError> {
    let mut query = SessionListQuery {
        state: Some(SessionState::Paused),
        cursor: None,
        limit: Some(MAX_PAGE_LIMIT),
    };
    let mut latest: Option<WorkSession> = None;
    loop {
        let page = sessions::list(unit, &query)?;
        for session in page.items {
            let later = latest.as_ref().is_none_or(|known| {
                (session.updated_at, &session.id) > (known.updated_at, &known.id)
            });
            if later {
                latest = Some(session);
            }
        }
        match page.next_cursor {
            Some(cursor) => query.cursor = Some(cursor),
            None => return Ok(latest),
        }
    }
}

/// The session the focus row shows: the active one, or else the paused one
/// changed last (the one quitting paused comes back after a restart).
pub(crate) fn active_session(store: &Store) -> Result<Option<PlannerWorkSession>, PlannerError> {
    Ok(store.planner_read(|unit| {
        let current = match sessions::active(unit)? {
            Some(session) => Some(session),
            None => latest_paused(unit)?,
        };
        current
            .map(|session| PlannerWorkSession::read(unit, &session))
            .transpose()
    })?)
}

/// Stops the focus clock as the app quits (PHASE2-PLAN §2.10, R8): the
/// active session, when this app started it, is paused at the planner
/// clock's now, so the time Rhythm is closed does not count as focus. It
/// runs whether or not the extension is on, like the data it keeps true.
pub(crate) fn pause_on_exit(store: &Store) -> Result<Option<PlannerWorkSession>, PlannerError> {
    Ok(store.planner_write(|unit| {
        let Some(session) = sessions::active(unit)? else {
            return Ok(None);
        };
        if session.client_id != this_device(unit)? {
            return Ok(None);
        }
        let now = unit.clock.now().to_rfc3339();
        let paused = sessions::pause(unit, &session.id, &now, session.version)?;
        PlannerWorkSession::read(unit, &paused).map(Some)
    })?)
}

/// `RunEvent::Exit`: [`pause_on_exit`], unless maintenance has closed the
/// gate (a staged restore or an update owns the data until the process
/// ends). A session it paused goes to `changed` once committed. A failure
/// is logged by its code and the exit goes on.
pub(crate) fn pause_focus_at_exit(
    gate: &AdmissionGate,
    store: &Mutex<Store>,
    changed: impl FnOnce(&PlannerWorkSession),
) {
    if gate.ensure_open().is_err() {
        return;
    }
    let paused = announced(store, pause_on_exit, |paused| {
        if let Some(session) = paused {
            changed(session);
        }
    });
    if let Err(error) = paused {
        eprintln!(
            "Planner: 종료할 때 집중을 멈추지 못했습니다 ({})",
            error.code
        );
    }
}

/// `listTasks`: live tasks oldest first, a page at a time (20 by default, at
/// most 100), optionally of one folder or status.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_list_tasks(
    state: tauri::State<'_, AppState>,
    query: Option<PlannerTaskQuery>,
) -> Result<PlannerTaskPage, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        list_tasks(store, &query.unwrap_or_default())
    })
}

/// Open tasks for the 할 일 page and the "오늘까지 할 일" count: every live task
/// not done, ordered by due day (all-day first within a day) and time, those
/// without a due last. `due_through` (`YYYY-MM-DD`, the owner's zone) keeps
/// only those due on that day or before it, overdue ones included. Not a
/// contract operation (`tasks::list_open` is the fork's).
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_list_open_tasks(
    state: tauri::State<'_, AppState>,
    due_through: Option<String>,
) -> Result<Vec<PlannerTask>, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        list_open_tasks(store, due_through.as_deref())
    })
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_create_task(
    state: tauri::State<'_, AppState>,
    task: PlannerTaskCreate,
) -> Result<PlannerTask, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| create_task(store, &task))
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_update_task(
    state: tauri::State<'_, AppState>,
    id: String,
    patch: PlannerTaskPatch,
    expected_version: u32,
) -> Result<PlannerTask, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        update_task(store, &id, &patch, expected_version)
    })
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_complete_task(
    state: tauri::State<'_, AppState>,
    id: String,
    expected_version: u32,
) -> Result<PlannerTask, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| complete_task(store, &id, expected_version))
}

/// Soft-deletes the task; tasks that waited for it stop waiting.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_delete_task(
    state: tauri::State<'_, AppState>,
    id: String,
    expected_version: u32,
) -> Result<(), PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| delete_task(store, &id, expected_version))
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_get_availability(
    state: tauri::State<'_, AppState>,
) -> Result<PlannerAvailability, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, get_availability)
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_put_availability(
    state: tauri::State<'_, AppState>,
    availability: PlannerAvailabilityPut,
    expected_version: u32,
) -> Result<PlannerAvailability, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        put_availability(store, &availability, expected_version)
    })
}

/// `listProjects`: every folder, archived ones included, oldest first (the
/// Inbox leads the first page), 20 a page by default and at most 100.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_list_projects(
    state: tauri::State<'_, AppState>,
    query: Option<PlannerProjectQuery>,
) -> Result<PlannerProjectPage, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        list_projects(store, &query.unwrap_or_default())
    })
}

/// `createProject`: a normal folder.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_create_project(
    state: tauri::State<'_, AppState>,
    project: PlannerProjectCreate,
) -> Result<PlannerProject, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| create_project(store, &project))
}

/// `updateProject`: rename, archive or bring back a folder. The Inbox is
/// never archived, an archived folder is renamed only while it is brought
/// back, and archiving leaves its tasks as they are.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_update_project(
    state: tauri::State<'_, AppState>,
    id: String,
    patch: PlannerProjectPatch,
    expected_version: u32,
) -> Result<PlannerProject, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        update_project(store, &id, &patch, expected_version)
    })
}

/// `listCommitments`: the appointments of `[from, to)` with their
/// occurrences there; one with a rule is always listed.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_list_commitments(
    state: tauri::State<'_, AppState>,
    query: PlannerCommitmentQuery,
) -> Result<PlannerCommitmentPage, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| list_commitments(store, &query))
}

/// `createCommitment`: the availability version moves with it.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_create_commitment(
    state: tauri::State<'_, AppState>,
    commitment: PlannerCommitmentCreate,
) -> Result<PlannerCommitment, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| create_commitment(store, &commitment))
}

/// `updateCommitment`: every occurrence changes; the availability version
/// moves with it.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_update_commitment(
    state: tauri::State<'_, AppState>,
    id: String,
    patch: PlannerCommitmentPatch,
    expected_version: u32,
) -> Result<PlannerCommitment, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        update_commitment(store, &id, &patch, expected_version)
    })
}

/// `deleteCommitment`: soft-deletes the appointment; the availability
/// version moves with it.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_delete_commitment(
    state: tauri::State<'_, AppState>,
    id: String,
    expected_version: u32,
) -> Result<(), PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        delete_commitment(store, &id, expected_version)
    })
}

/// The plans in force whose blocks that have not started lie over the
/// appointments `commitment_ids` (all of them when absent; at most 500), so
/// a saved appointment or timetable can offer each plan's 다시 맞추기
/// (DECISIONS D47). Not a contract operation. Works while the extension is
/// off.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_list_block_conflicts(
    state: tauri::State<'_, AppState>,
    commitment_ids: Option<Vec<String>>,
) -> Result<Vec<PlannerBlockConflict>, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        list_block_conflicts(store, commitment_ids.as_deref())
    })
}

/// Every live term (학기), by first day. Not a contract operation, as every
/// term command (DECISIONS D38).
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_list_terms(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<PlannerTerm>, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, list_terms)
}

/// A term of 7 to 200 days that shares no day with a live term.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_create_term(
    state: tauri::State<'_, AppState>,
    term: PlannerTermCreate,
) -> Result<PlannerTerm, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| create_term(store, &term))
}

/// Renames a term or moves its days; new days move every class of its
/// timetable (each a new version) and the availability version.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_update_term(
    state: tauri::State<'_, AppState>,
    id: String,
    patch: PlannerTermPatch,
    expected_version: u32,
) -> Result<PlannerTerm, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        update_term(store, &id, &patch, expected_version)
    })
}

/// Deletes a term and every class and exam of it.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_delete_term(
    state: tauri::State<'_, AppState>,
    id: String,
    expected_version: u32,
) -> Result<(), PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| delete_term(store, &id, expected_version))
}

/// A term with its timetable: its weekly classes, in the order they were
/// made.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_get_timetable(
    state: tauri::State<'_, AppState>,
    term_id: String,
) -> Result<PlannerTimetable, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| get_timetable(store, &term_id))
}

/// Replaces a term's timetable in one go (`expectedVersion` is the term's):
/// rows with an id change their class, rows without one make a class, and
/// classes no row names are deleted. Nothing is written on a refusal.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_put_timetable(
    state: tauri::State<'_, AppState>,
    term_id: String,
    rows: Vec<PlannerTimetableRowInput>,
    expected_version: u32,
) -> Result<PlannerTimetable, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        put_timetable(store, &term_id, &rows, expected_version)
    })
}

/// Every live class and exam of a term: the timetable's rows, make-up
/// classes and exams, in the order they were made.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_list_term_commitments(
    state: tauri::State<'_, AppState>,
    term_id: String,
) -> Result<Vec<PlannerCommitment>, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| list_term_commitments(store, &term_id))
}

/// The switches of 설정 › 학기.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_get_semester_settings(
    state: tauri::State<'_, AppState>,
) -> Result<PlannerSemesterSettings, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, semester_settings)
}

/// Saves every switch of 설정 › 학기 at once.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_save_semester_settings(
    state: tauri::State<'_, AppState>,
    settings: PlannerSemesterSettings,
) -> Result<PlannerSemesterSettings, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| save_semester_settings(store, settings))
}

/// 시험 준비 (DECISIONS D43): for each exam (1 to 12, not started), in one
/// transaction, a goal that names it and one task per step of the default
/// outline or the chosen template, due at the exam's start, each waiting
/// for the step before, with the study minutes split over them as their
/// estimates. The answer's `plan` is `planner_create_plan`'s `plan` for
/// those tasks; an exam a live goal already prepares for is
/// `illegal_transition`. Needs `planner`, `semester` and the 시험 준비
/// switch.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_prepare_exam_reviews(
    state: tauri::State<'_, AppState>,
    request: PlannerExamReviewRequest,
) -> Result<PlannerExamReviews, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| prepare_exam_reviews(store, &request))
}

/// The 학기 보기 (DECISIONS D42): the load of each week of the term `termId`
/// names, or of the live term today falls in, or of the 16 weeks from this
/// one, with the open Cybercampus assignments, the notice deadlines the
/// calendar shows and the academic calendar's events counted into them,
/// read in one transaction. Works while the extensions are off.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_term_overview(
    state: tauri::State<'_, AppState>,
    term_id: Option<String>,
) -> Result<PlannerTermOverview, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        super::overview::term_overview(store, term_id.as_deref())
    })
}

/// `listDocuments`: live notes, the most recently changed first; with `q`
/// (1 to 200 characters) those with every term in the title or the body,
/// best match first (terms of one or two characters match anywhere, like
/// notice search); with `target_kind` and `target_id` those linked to that
/// goal, folder or task.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_list_notes(
    state: tauri::State<'_, AppState>,
    query: Option<PlannerNoteQuery>,
) -> Result<PlannerNotePage, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        list_notes(store, &query.unwrap_or_default())
    })
}

/// `getDocument`: a live note with its live links.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_get_note(
    state: tauri::State<'_, AppState>,
    id: String,
) -> Result<PlannerNote, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| get_note(store, &id))
}

/// `createDocument`: a manual note with up to 50 links, at version 1.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_create_note(
    state: tauri::State<'_, AppState>,
    note: PlannerNoteCreate,
) -> Result<PlannerNote, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| create_note(store, &note))
}

/// `updateDocument`: the fields present change and the version moves.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_update_note(
    state: tauri::State<'_, AppState>,
    id: String,
    patch: PlannerNotePatch,
    expected_version: u32,
) -> Result<PlannerNote, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        update_note(store, &id, &patch, expected_version)
    })
}

/// `deleteDocument`: soft-deletes the note; it leaves every listing and AI
/// context and does not go to 휴지통.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_delete_note(
    state: tauri::State<'_, AppState>,
    id: String,
    expected_version: u32,
) -> Result<(), PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| delete_note(store, &id, expected_version))
}

/// `addDocumentLink`: links the note to a goal, folder or task; the note's
/// version moves.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_add_note_link(
    state: tauri::State<'_, AppState>,
    id: String,
    link: PlannerNoteLinkTarget,
    expected_version: u32,
) -> Result<PlannerNote, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        add_note_link(store, &id, &link, expected_version)
    })
}

/// `removeDocumentLink`: removes one live link; the note's version moves.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_remove_note_link(
    state: tauri::State<'_, AppState>,
    id: String,
    link_id: String,
    expected_version: u32,
) -> Result<PlannerNote, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        remove_note_link(store, &id, &link_id, expected_version)
    })
}

/// `listDocumentAiUsage`: the AI calls a live note was sent to, newest
/// first, by hashes and size only.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_list_note_ai_usage(
    state: tauri::State<'_, AppState>,
    id: String,
    query: Option<PlannerNoteAiUsageQuery>,
) -> Result<PlannerNoteAiUsagePage, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        list_note_ai_usage(store, &id, &query.unwrap_or_default())
    })
}

/// `promoteTaskDescription`: copies the task's description, as it is, into
/// a new note linked to the task, once while that note lives.
/// `expected_version` is the task's; the task does not change.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_promote_task_description(
    state: tauri::State<'_, AppState>,
    id: String,
    expected_version: u32,
) -> Result<PlannerNote, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        promote_task_description(store, &id, expected_version)
    })
}

/// Saves the approved plan of a goal as a template (the fork's, DECISIONS
/// D30): one step per live task of the goal, with its title, kind, order,
/// dependencies, splitting and base time. The next 계획 세우기 whose title is
/// like the name proposes it, and confirming it drafts these steps.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_save_template(
    state: tauri::State<'_, AppState>,
    template: PlannerTemplateSave,
) -> Result<super::model::PlannerTemplate, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| save_template(store, &template))
}

/// Renames a template (the fork's, DECISIONS D30); detection follows the
/// new name.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_rename_template(
    state: tauri::State<'_, AppState>,
    id: String,
    name: String,
    expected_version: u32,
) -> Result<super::model::PlannerTemplate, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        rename_template(store, &id, &name, expected_version)
    })
}

/// Deletes a template (the fork's, DECISIONS D30): no longer proposed or
/// listed; the tasks planned with it and their learning stay.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_delete_template(
    state: tauri::State<'_, AppState>,
    id: String,
    expected_version: u32,
) -> Result<(), PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        delete_template(store, &id, expected_version)
    })
}

/// `getEstimationProfile`: "내 패턴", the samples that count, the template
/// and step-kind groups with their ratios, and every sample newest first
/// with its task's title.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_get_estimation_profile(
    state: tauri::State<'_, AppState>,
) -> Result<PlannerEstimationProfile, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, get_estimation_profile)
}

/// `patchEstimationFeedback`: leaves one sample out of learning or takes it
/// back; learning recomputes every open task's estimate in the same
/// transaction.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_update_estimation_feedback(
    state: tauri::State<'_, AppState>,
    id: String,
    patch: PlannerEstimationFeedbackPatch,
    expected_version: u32,
) -> Result<PlannerEstimationItem, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        update_estimation_feedback(store, &id, &patch, expected_version)
    })
}

/// `resetEstimation`: forgets the samples of one template's tasks or all of
/// them, so open tasks go back to their base estimates.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_reset_estimation(
    state: tauri::State<'_, AppState>,
    reset: PlannerEstimationReset,
) -> Result<PlannerEstimationProfile, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| reset_estimation(store, &reset))
}

/// The fork's `setTaskEstimate` (DECISIONS D28): the user's own estimate of
/// one task, its new base, which learning then corrects.
/// `expected_version` is the task's; the task's version stays.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_set_task_estimate(
    state: tauri::State<'_, AppState>,
    id: String,
    estimate: PlannerTaskEstimateInput,
    expected_version: u32,
) -> Result<PlannerTask, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        set_task_estimate(store, &id, &estimate, expected_version)
    })
}

/// `createIntakeSession`: starts a 계획 세우기 interview, an AI one when the
/// AI 도우미 can be used now, else manual. Nothing is sent: a `new` intake
/// waits in `clarification` for the first round of answers, a `similar` one
/// in `type_detection` for `planner_confirm_intake_type`. Without `goal_id`
/// it creates a goal named after the title.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_start_intake(
    state: tauri::State<'_, AppState>,
    intake: PlannerIntakeStart,
) -> Result<PlannerIntakeSession, PlannerError> {
    let _lease = admitted(&state).await?;
    super::intake_ai::start(&state.assistant, &state.store, &intake)
}

/// `getIntakeSession`. A session that waits for an AI call no command runs
/// any more is marked `ai_interrupted` first.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_get_intake(
    state: tauri::State<'_, AppState>,
    id: String,
) -> Result<PlannerIntakeSession, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        super::intake_ai::read(state.assistant.runs(), store, &id)
    })
}

/// `answerIntakeQuestions`: one to five answers. When no required field is
/// left open, or after the second round, the session moves to
/// `decomposition`: a manual session gets its manual draft, an AI session
/// waits here while the AI 도우미 writes it (about 250 s at most).
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_answer_intake(
    state: tauri::State<'_, AppState>,
    id: String,
    answers: Vec<PlannerIntakeAnswer>,
    expected_version: u32,
) -> Result<PlannerIntakeSession, PlannerError> {
    let _lease = admitted(&state).await?;
    super::intake_ai::answer(
        &state.assistant,
        &state.store,
        &id,
        &answers,
        expected_version,
    )
    .await
}

/// `cancelIntakeSession`: stops the session's AI call first. Tasks an
/// earlier approval created stay.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_cancel_intake(
    state: tauri::State<'_, AppState>,
    id: String,
    expected_version: u32,
) -> Result<PlannerIntakeSession, PlannerError> {
    let _lease = admitted(&state).await?;
    super::intake_ai::cancel(state.assistant.runs(), &state.store, &id, expected_version).await
}

/// `confirmIntakeType`: plans the work like the proposed template or turns
/// it down. A session that reaches `decomposition` gets its draft as
/// `planner_answer_intake` does.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_confirm_intake_type(
    state: tauri::State<'_, AppState>,
    id: String,
    confirmation: PlannerTypeConfirmation,
    expected_version: u32,
) -> Result<PlannerIntakeSession, PlannerError> {
    let _lease = admitted(&state).await?;
    super::intake_ai::confirm(
        &state.assistant,
        &state.store,
        &id,
        &confirmation,
        expected_version,
    )
    .await
}

/// `pauseIntakeSession`: `clarification` → `needs_input`.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_pause_intake(
    state: tauri::State<'_, AppState>,
    id: String,
    expected_version: u32,
) -> Result<PlannerIntakeSession, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| pause_intake(store, &id, expected_version))
}

/// `resumeIntakeSession`: a paused interview goes back to `clarification`;
/// an AI decomposition with `ai_interrupted` runs again (다시 시도, a new
/// charge) and waits as `planner_answer_intake` does.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_resume_intake(
    state: tauri::State<'_, AppState>,
    id: String,
    expected_version: u32,
) -> Result<PlannerIntakeSession, PlannerError> {
    let _lease = admitted(&state).await?;
    super::intake_ai::resume(&state.assistant, &state.store, &id, expected_version).await
}

/// `enterManualIntakeMode` (직접 쓰기): stops the session's AI call, waiting up
/// to five seconds for it to end, and continues without AI.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_manual_intake(
    state: tauri::State<'_, AppState>,
    id: String,
    expected_version: u32,
) -> Result<PlannerIntakeSession, PlannerError> {
    let _lease = admitted(&state).await?;
    super::intake_ai::manual(state.assistant.runs(), &state.store, &id, expected_version).await
}

/// `listTaskTemplates`: the catalog by name, the templates saved from goals
/// (`planner_save_template`, DECISIONS D30).
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_list_templates(
    state: tauri::State<'_, AppState>,
    query: Option<PlannerTemplateQuery>,
) -> Result<PlannerTemplatePage, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        list_templates(store, &query.unwrap_or_default())
    })
}

/// `getTaskTemplate`.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_get_template(
    state: tauri::State<'_, AppState>,
    id: String,
) -> Result<PlannerTemplate, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| get_template(store, &id))
}

/// `getIntakeDraft`: `not_found` until the session has a draft.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_get_draft(
    state: tauri::State<'_, AppState>,
    id: String,
) -> Result<PlannerIntakeDraft, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| get_draft(store, &id))
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_update_draft(
    state: tauri::State<'_, AppState>,
    id: String,
    patch: PlannerDraftPatch,
    expected_version: u32,
) -> Result<PlannerIntakeDraft, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        update_draft(store, &id, &patch, expected_version)
    })
}

/// `approveIntakeDraft`: one task per step in the Inbox, with its estimate
/// and the goal link, in one transaction.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_approve_draft(
    state: tauri::State<'_, AppState>,
    id: String,
    expected_version: u32,
) -> Result<PlannerIntakeApproval, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| approve_draft(store, &id, expected_version))
}

/// `listGoals`: live goals newest first, each with its tasks in step order.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_list_goals(
    state: tauri::State<'_, AppState>,
    query: Option<PlannerGoalQuery>,
) -> Result<PlannerGoalPage, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        list_goals(store, &query.unwrap_or_default())
    })
}

/// `createPlan`: up to three schedule candidates for a goal's or the named
/// tasks over `horizon`, kept as a draft plan. Every task to plan needs an
/// estimate (계획 세우기 approval gives one), and without available hours
/// the candidates place nothing.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_create_plan(
    state: tauri::State<'_, AppState>,
    plan: PlannerPlanCreate,
) -> Result<PlannerPlan, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| create_plan(store, &plan))
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_get_plan(
    state: tauri::State<'_, AppState>,
    id: String,
) -> Result<PlannerPlan, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| get_plan(store, &id))
}

/// `regeneratePlan`: the candidates again from the current tasks, hours and
/// appointments, over the plan's own scope and horizon; the old candidates
/// are gone.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_regenerate_plan(
    state: tauri::State<'_, AppState>,
    id: String,
    expected_version: u32,
) -> Result<PlannerPlan, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        regenerate_plan(store, &id, expected_version)
    })
}

/// `previewPlanCandidateEdit`: the violations edited blocks of a candidate
/// would have, without writing; `expected_version` is the plan's.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_preview_candidate(
    state: tauri::State<'_, AppState>,
    plan_id: String,
    candidate_id: String,
    blocks: Vec<PlannerPlanBlock>,
    expected_version: u32,
) -> Result<PlannerEditPreview, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        preview_candidate(store, &plan_id, &candidate_id, &blocks, expected_version)
    })
}

/// `approvePlanCandidate`: the candidate, or `edited_blocks` in its place,
/// becomes the plan's next version. `availability_version` is the hours'
/// version the plan was made for; another one fails with
/// `availability_changed` (regenerate, then choose again).
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_approve_candidate(
    state: tauri::State<'_, AppState>,
    plan_id: String,
    candidate_id: String,
    edited_blocks: Option<Vec<PlannerPlanBlock>>,
    availability_version: u32,
) -> Result<PlannerPlanVersion, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        approve_candidate(
            store,
            &plan_id,
            &candidate_id,
            edited_blocks.as_deref(),
            availability_version,
        )
    })
}

/// `listScheduleBlocks`: approved blocks in force overlapping `[from, to)`.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_list_blocks(
    state: tauri::State<'_, AppState>,
    query: PlannerBlockQuery,
) -> Result<PlannerBlockPage, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| list_blocks(store, &query))
}

/// `lockScheduleBlock` and `unlockScheduleBlock`: only a planned block of an
/// active plan that has not started; a block already so comes back as it is.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_set_block_lock(
    state: tauri::State<'_, AppState>,
    id: String,
    locked: bool,
    expected_version: u32,
) -> Result<PlannerBlock, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        set_block_lock(store, &id, locked, expected_version)
    })
}

/// `getToday`: the first three blocks of a local day of every plan in
/// force, each with its plan's id and version, the slack of the open tasks
/// due within seven days and the risk. Without `date` (`YYYY-MM-DD`) it is
/// today where the day is read; the answer names the day it read.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_today(
    state: tauri::State<'_, AppState>,
    date: Option<String>,
) -> Result<PlannerToday, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| get_today(store, date.as_deref()))
}

/// `shrinkToday`: proposes one block of a plan in force, not yet started
/// and not locked, `target_min` minutes long from the same start. Nothing
/// but the proposal is written; `expected_version` is the block's plan's.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_shrink_today(
    state: tauri::State<'_, AppState>,
    shrink: PlannerTodayShrink,
    expected_version: u32,
) -> Result<PlannerTodayProposal, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        shrink_today(store, &shrink, expected_version)
    })
}

/// `rescheduleToday`: proposes blocks of one plan in force, not yet started
/// and not locked, at the first later free time on the five-minute grid,
/// each keeping its length. Nothing but the proposal is written;
/// `expected_version` is the blocks' plan's.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_reschedule_today(
    state: tauri::State<'_, AppState>,
    reschedule: PlannerTodayReschedule,
    expected_version: u32,
) -> Result<PlannerTodayProposal, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        reschedule_today(store, &reschedule, expected_version)
    })
}

/// `approveTodayProposal`: the proposal's blocks become their plan's next
/// version, checked again against everything now in force. Refused
/// once approved, a day after it was made, or when the plan, its version or
/// the hours changed since (make the proposal again).
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_approve_today_proposal(
    state: tauri::State<'_, AppState>,
    id: String,
    availability_version: u32,
) -> Result<PlannerPlanVersion, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        approve_today_proposal(store, &id, availability_version)
    })
}

/// `listReplanProposals` (다시 맞추기 제안): newest first, optionally of one
/// state; stale proposals expire first. Works while the extension is off.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_list_replan_proposals(
    state: tauri::State<'_, AppState>,
    query: Option<PlannerReplanQuery>,
) -> Result<PlannerReplanProposalPage, PlannerError> {
    let _lease = admitted(&state).await?;
    let query = query.unwrap_or_default();
    with_store(&state, |store| list_replan_proposals(store, &query))
}

/// `getReplanProposal`: one proposal, after the stale ones expired.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_get_replan_proposal(
    state: tauri::State<'_, AppState>,
    id: String,
) -> Result<PlannerReplanProposal, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| get_replan_proposal(store, &id))
}

/// `requestReplanProposal` (다시 맞추기 요청): a pending proposal of a plan in
/// force that changes no block until it is approved.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_request_replan_proposal(
    state: tauri::State<'_, AppState>,
    request: PlannerReplanRequest,
) -> Result<PlannerReplanProposal, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| request_replan_proposal(store, &request))
}

/// `approveReplanProposal`: the proposal's blocks, or `edited_blocks`,
/// become the plan's next version (made by `replan`), checked again against
/// everything in force. Refused once it is no longer pending, a day after
/// it was made, or when the plan's version or the hours changed since.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_approve_replan_proposal(
    state: tauri::State<'_, AppState>,
    id: String,
    edited_blocks: Option<Vec<PlannerPlanBlock>>,
    availability_version: u32,
) -> Result<PlannerPlanVersion, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        approve_replan_proposal(store, &id, edited_blocks.as_deref(), availability_version)
    })
}

/// `rejectReplanProposal`: with the proposal's version and an optional
/// reason (at most 500 characters, stored and never shown again).
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_reject_replan_proposal(
    state: tauri::State<'_, AppState>,
    id: String,
    reason: Option<String>,
    expected_version: u32,
) -> Result<PlannerReplanProposal, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        reject_replan_proposal(store, &id, reason.as_deref(), expected_version)
    })
}

/// `createSession`: focus on a task now, optionally through one of its
/// blocks. One session is active at a time (`active_session_exists`).
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_start_session(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    session: PlannerSessionStart,
) -> Result<PlannerWorkSession, PlannerError> {
    let _lease = admitted(&state).await?;
    announced(
        &state.store,
        |store| start_session(store, &session),
        |session| announce_session(&app, session),
    )
}

/// `pauseSession`: the time since the session's last event counts as focus.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_pause_session(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    id: String,
    expected_version: u32,
) -> Result<PlannerWorkSession, PlannerError> {
    let _lease = admitted(&state).await?;
    announced(
        &state.store,
        |store| pause_session(store, &id, expected_version),
        |session| announce_session(&app, session),
    )
}

/// `resumeSession`: the time since the pause counts as paused.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_resume_session(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    id: String,
    expected_version: u32,
) -> Result<PlannerWorkSession, PlannerError> {
    let _lease = admitted(&state).await?;
    announced(
        &state.store,
        |store| resume_session(store, &id, expected_version),
        |session| announce_session(&app, session),
    )
}

/// `completeSession`: ends an active or paused session; its block, if it
/// still stands, becomes `done` in the same transaction.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_complete_session(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    id: String,
    expected_version: u32,
) -> Result<PlannerWorkSession, PlannerError> {
    let _lease = admitted(&state).await?;
    announced(
        &state.store,
        |store| complete_session(store, &id, expected_version),
        |session| announce_session(&app, session),
    )
}

/// `reviewSession`: once per completed session, with the version its
/// completion returned (a review does not move it).
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_review_session(
    state: tauri::State<'_, AppState>,
    id: String,
    review: PlannerSessionReview,
    expected_version: u32,
) -> Result<PlannerEstimationFeedback, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, |store| {
        review_session(store, &id, &review, expected_version)
    })
}

/// The session the focus row shows: the active one, else the paused one
/// changed last, else none. Not a contract operation.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_active_session(
    state: tauri::State<'_, AppState>,
) -> Result<Option<PlannerWorkSession>, PlannerError> {
    let _lease = admitted(&state).await?;
    with_store(&state, active_session)
}

/// `parseTasks` (말로 적기): the note read by the AI 도우미 into at most ten
/// task drafts and a leftover; nothing but the run is written. `request_id`
/// names the read for `planner_cancel_parse`. Without the AI 도우미 it is
/// 503 `llm_unavailable` and sends nothing.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_parse_tasks(
    state: tauri::State<'_, AppState>,
    capture: PlannerCaptureInput,
    request_id: String,
) -> Result<super::capture::Answer<PlannerTaskCapture>, PlannerError> {
    let _lease = admitted(&state).await?;
    super::capture::parse_tasks_routed(&state.assistant, &state.store, &capture, &request_id).await
}

/// `parseCommitments` (말로 적기): the note read into at most ten appointment
/// drafts and a leftover, as `planner_parse_tasks`.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_parse_commitments(
    state: tauri::State<'_, AppState>,
    capture: PlannerCaptureInput,
    request_id: String,
) -> Result<super::capture::Answer<PlannerCommitmentCapture>, PlannerError> {
    let _lease = admitted(&state).await?;
    super::capture::parse_commitments_routed(&state.assistant, &state.store, &capture, &request_id)
        .await
}

/// 공지 요건 읽기 (PHASE4-PLAN §2.6): the public notice `document_id` read
/// by the AI 도우미 into a prefilled 계획 세우기 (`intake`, for
/// `planner_start_intake`) with its requirements, deliverables and the
/// deadline it chose among the notice's dates; nothing but the run is
/// written. `request_id` names the read for `planner_cancel_parse`. A
/// Cybercampus course notice, one in 휴지통 or one without text is refused
/// before anything is sent; without the AI 도우미, or with 공지에서 요건 읽기
/// off, it is 503 `llm_unavailable` and sends nothing.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_read_notice(
    state: tauri::State<'_, AppState>,
    document_id: i64,
    request_id: String,
) -> Result<PlannerNoticeReading, PlannerError> {
    let _lease = admitted(&state).await?;
    super::notice::read_routed(&state.assistant, &state.store, document_id, &request_id).await
}

/// 취소 of 말로 적기 and of 공지 요건 읽기: stops the read named `request_id`
/// and waits up to five seconds for it to end. It touches no data, so it
/// needs no admission.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_cancel_parse(
    state: tauri::State<'_, AppState>,
    request_id: String,
) -> Result<(), PlannerError> {
    super::capture::cancel(&state.assistant, &request_id)
        .await
        .map(|_| ())
}
