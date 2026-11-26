//! Payloads of the term commands (DECISIONS D38, PHASE4-PLAN §2.2, task B16):
//! terms (학기), each a run of days with both ends included, and their
//! timetables, whose rows are weekly classes. A fork addition with no
//! counterpart in the contract; the rules are the core's
//! (`ohmydate_app::semester`). Dates are `YYYY-MM-DD`, wall-clock times
//! `HH:MM` (an end may be `24:00`), weekdays ISO 1 (Monday) to 7 (Sunday).
use ohmydate_app::semester::{TermCreate, TermPatch, Timetable, TimetableRow, TimetableRowInput};
use ohmydate_domain::{DomainError, Id, Term, Version};
use serde::{Deserialize, Serialize};

use super::{Issues, PlannerCommitment};
use crate::storage::semester::SemesterSettings;

/// A term id given as a command argument (`id`, or `term_id` where the
/// command names it so).
pub fn term_id(path: &str, text: &str) -> Result<Id, DomainError> {
    Id::parse(text).ok_or_else(|| DomainError::invalid(path, "expected a UUIDv7 id"))
}

/// A term: `start_date` to `end_date`, both included. Live terms do not
/// overlap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerTerm {
    pub id: String,
    pub title: String,
    pub start_date: String,
    pub end_date: String,
    pub version: u32,
    pub created_at: String,
    pub updated_at: String,
}

impl From<&Term> for PlannerTerm {
    fn from(term: &Term) -> Self {
        Self {
            id: term.id.to_string(),
            title: term.title.clone(),
            start_date: term.start_date.to_string(),
            end_date: term.end_date.to_string(),
            version: term.version.get(),
            created_at: term.created_at.to_rfc3339(),
            updated_at: term.updated_at.to_rfc3339(),
        }
    }
}

/// `planner_create_term`: a title of 1 to 40 characters after trimming,
/// 7 to 200 days within ten years of now, sharing no day with a live term.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerTermCreate {
    pub title: String,
    pub start_date: String,
    pub end_date: String,
}

impl From<&PlannerTermCreate> for TermCreate {
    fn from(input: &PlannerTermCreate) -> Self {
        Self {
            title: input.title.clone(),
            start_date: input.start_date.clone(),
            end_date: input.end_date.clone(),
        }
    }
}

/// `planner_update_term`: only the fields present change. New days move
/// every class of the timetable with them.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerTermPatch {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub start_date: Option<String>,
    #[serde(default)]
    pub end_date: Option<String>,
}

impl From<&PlannerTermPatch> for TermPatch {
    fn from(patch: &PlannerTermPatch) -> Self {
        Self {
            title: patch.title.clone(),
            start_date: patch.start_date.clone(),
            end_date: patch.end_date.clone(),
        }
    }
}

/// A row of a timetable: the class (an appointment of kind `class` with a
/// weekly rule ending with the term) and the weekdays and wall-clock times
/// its rule and first occurrence say, on the wall clock of its `time_zone`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerTimetableRow {
    #[serde(flatten)]
    pub commitment: PlannerCommitment,
    /// ISO weekdays, ascending.
    pub weekdays: Vec<u8>,
    pub start: String,
    pub end: String,
}

impl From<&TimetableRow> for PlannerTimetableRow {
    fn from(row: &TimetableRow) -> Self {
        Self {
            commitment: PlannerCommitment::from(&row.commitment),
            weekdays: row.weekdays.clone(),
            start: row.start.to_string(),
            end: row.end.to_string(),
        }
    }
}

/// A term and its timetable's rows, in the order they were made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerTimetable {
    pub term: PlannerTerm,
    pub rows: Vec<PlannerTimetableRow>,
}

impl From<&Timetable> for PlannerTimetable {
    fn from(timetable: &Timetable) -> Self {
        Self {
            term: PlannerTerm::from(&timetable.term),
            rows: timetable
                .rows
                .iter()
                .map(PlannerTimetableRow::from)
                .collect(),
        }
    }
}

/// One row of `planner_put_timetable`: with `id` and that class's
/// `version` it changes the class, without both it makes one. `location`
/// is 1 to 60 characters (not blank) or null, `course_key` the Cybercampus
/// course the row was made from or null.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerTimetableRowInput {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub version: Option<u32>,
    pub title: String,
    pub weekdays: Vec<i64>,
    pub start: String,
    pub end: String,
    #[serde(default)]
    pub location: Option<String>,
    #[serde(default)]
    pub course_key: Option<String>,
}

/// The rows of `planner_put_timetable` as the core reads them. An id or a
/// version that is no id or version is refused under its row
/// (`/rows/<i>/id`, `/rows/<i>/version`); a weekday outside 1–7 reaches the
/// core as one it refuses (`/rows/<i>/weekdays`).
pub fn timetable_rows(
    rows: &[PlannerTimetableRowInput],
) -> Result<Vec<TimetableRowInput>, DomainError> {
    let mut issues = Issues::default();
    let rows = rows
        .iter()
        .enumerate()
        .map(|(index, row)| TimetableRowInput {
            id: row
                .id
                .as_deref()
                .and_then(|text| issues.id(&format!("/rows/{index}/id"), text)),
            version: row.version.and_then(|value| {
                let version = Version::new(value);
                if version.is_none() {
                    issues.push(format!("/rows/{index}/version"), "versions start at 1");
                }
                version
            }),
            title: row.title.clone(),
            weekdays: row
                .weekdays
                .iter()
                .map(|day| u8::try_from(*day).unwrap_or(0))
                .collect(),
            start: row.start.clone(),
            end: row.end.clone(),
            location: row.location.clone(),
            course_key: row.course_key.clone(),
        })
        .collect();
    issues.finish(rows)
}

/// The switches of 설정 › 학기 (migration 049): "캘린더에 학기 보기",
/// "시험 준비" and "과부하 주 알림".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerSemesterSettings {
    pub calendar_view: bool,
    pub exam_prep: bool,
    pub overload_alerts: bool,
}

impl From<SemesterSettings> for PlannerSemesterSettings {
    fn from(settings: SemesterSettings) -> Self {
        Self {
            calendar_view: settings.calendar_view,
            exam_prep: settings.exam_prep,
            overload_alerts: settings.overload_alerts,
        }
    }
}

impl From<PlannerSemesterSettings> for SemesterSettings {
    fn from(settings: PlannerSemesterSettings) -> Self {
        Self {
            calendar_view: settings.calendar_view,
            exam_prep: settings.exam_prep,
            overload_alerts: settings.overload_alerts,
        }
    }
}
