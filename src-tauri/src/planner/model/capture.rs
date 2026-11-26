//! Payloads of 말로 적기 (PHASE3-PLAN §2.4 and B14, SERVER-SPEC §3.17):
//! the note to read and the drafts it was read into. Nothing here is stored:
//! the screen adds the drafts the person keeps with `planner_create_task`
//! and `planner_create_commitment`.
use ohmydate_app::capture::{CommitmentCapture, CommitmentDraft, TaskCapture, TaskDraft, TaskDue};
use ohmydate_domain::DomainError;
use serde::{Deserialize, Serialize};

/// Longest request id (`crypto.randomUUID()` makes 36 characters).
const MAX_REQUEST_ID_LENGTH: usize = 64;

/// `parseTasks`, `parseCommitments`: a note of 1 to 500 characters, not
/// only spaces, and the IANA zone its dates and times are in. Without
/// `time_zone`, the owner's zone for tasks and the zone of the available
/// hours for appointments.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerCaptureInput {
    pub text: String,
    #[serde(default)]
    pub time_zone: Option<String>,
}

/// The screen's name for one read, which `planner_cancel_parse` stops: 1 to
/// 64 ASCII letters, digits, `-` or `_`.
pub fn capture_request_id(text: &str) -> Result<&str, DomainError> {
    let valid = !text.is_empty()
        && text.len() <= MAX_REQUEST_ID_LENGTH
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
    if valid {
        Ok(text)
    } else {
        Err(DomainError::invalid(
            "request_id",
            "expected 1 to 64 ASCII letters, digits, - or _",
        ))
    }
}

/// A task the person may add. A due is a moment (`due_at`, a time was
/// read) or a whole local day (`due_date`, only a date was read; DECISIONS
/// D31), never both; neither without a due. They are `planner_create_task`'s
/// fields of the same names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerTaskDraft {
    /// 1 to 200 characters.
    pub title: String,
    pub due_at: Option<String>,
    pub due_date: Option<String>,
    /// In this order, each at most once: `date_assumed`, `meridiem_assumed`,
    /// `due_dropped`.
    pub notes: Vec<&'static str>,
}

impl From<&TaskDraft> for PlannerTaskDraft {
    fn from(draft: &TaskDraft) -> Self {
        let (due_at, due_date) = match draft.due {
            Some(TaskDue::At(at)) => (Some(at.to_rfc3339()), None),
            Some(TaskDue::AllDay(date)) => (None, Some(date.to_string())),
            None => (None, None),
        };
        Self {
            title: draft.title.clone(),
            due_at,
            due_date,
            notes: draft.notes.iter().map(|note| note.as_str()).collect(),
        }
    }
}

/// What `planner_parse_tasks` offers: at most ten drafts in the note's
/// order, and what was not read as a to-do (at most 3,000 characters, empty
/// when everything was).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerTaskCapture {
    pub drafts: Vec<PlannerTaskDraft>,
    pub leftover: String,
}

impl From<&TaskCapture> for PlannerTaskCapture {
    fn from(capture: &TaskCapture) -> Self {
        Self {
            drafts: capture.drafts.iter().map(PlannerTaskDraft::from).collect(),
            leftover: capture.leftover.clone(),
        }
    }
}

/// An appointment the person may add, in `planner_create_commitment`'s
/// fields: `start_at` and `end_at` both or neither (the note gave no time:
/// the screen asks for one before adding).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerCommitmentDraft {
    pub title: String,
    /// The zone of the read; the appointment repeats on its wall clock.
    pub time_zone: String,
    /// The local start date (`YYYY-MM-DD`; for a weekly one, the first
    /// listed weekday).
    pub date: String,
    /// `FREQ=WEEKLY;BYDAY=…[;UNTIL=YYYYMMDD]`.
    pub rrule: Option<String>,
    pub start_at: Option<String>,
    pub end_at: Option<String>,
    /// In this order, each at most once: `duration_defaulted`,
    /// `repeats_weekly`, `date_assumed`, `meridiem_assumed`.
    pub notes: Vec<&'static str>,
}

impl From<&CommitmentDraft> for PlannerCommitmentDraft {
    fn from(draft: &CommitmentDraft) -> Self {
        Self {
            title: draft.title.clone(),
            time_zone: draft.time_zone.clone(),
            date: draft.date.to_string(),
            rrule: draft.rrule.clone(),
            start_at: draft.times.map(|times| times.start_at.to_rfc3339()),
            end_at: draft.times.map(|times| times.end_at.to_rfc3339()),
            notes: draft.notes.iter().map(|note| note.as_str()).collect(),
        }
    }
}

/// What `planner_parse_commitments` offers: at most ten drafts in the
/// note's order, and what was not read as an appointment together with the
/// items that could not be offered (at most 3,000 characters).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerCommitmentCapture {
    pub drafts: Vec<PlannerCommitmentDraft>,
    pub leftover: String,
}

impl From<&CommitmentCapture> for PlannerCommitmentCapture {
    fn from(capture: &CommitmentCapture) -> Self {
        Self {
            drafts: capture
                .drafts
                .iter()
                .map(PlannerCommitmentDraft::from)
                .collect(),
            leftover: capture.leftover.clone(),
        }
    }
}
