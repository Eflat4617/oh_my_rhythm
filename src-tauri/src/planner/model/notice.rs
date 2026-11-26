//! Payloads of 공지 요건 읽기 (PHASE4-PLAN §2.6 and B18; DECISIONS D9, D44):
//! what the AI 도우미 read in a public notice, ready to open 계획 세우기 with.
//! Nothing here is stored: `intake` is `planner_start_intake`'s argument,
//! the lists are for the screen to show.
use ohmydate_app::notice_intake::{NoticeDeadline, NoticeRequirements};
use serde::{Deserialize, Serialize};

use super::{PlannerIntakeInput, PlannerTaskOrigin};
use crate::storage::notice_dates::NoticeDate;
use crate::storage::notice_reading::NoticeText;

/// `planner_start_intake` argument `intake`, prefilled from the notice.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerNoticeIntake {
    /// The notice's title (cut to 200 UTF-16 units); the summary and one
    /// `- ` line per requirement as the description; the deliverables as
    /// the deliverable; the due of a picked deadline (`due_at` with a time,
    /// else `due_date`, Seoul wall clock). The other fields are null.
    pub input: PlannerIntakeInput,
    /// The notice (`notice`, `[source_id, external_id]`): every task the
    /// plan approves links back to it.
    pub origin: PlannerTaskOrigin,
}

/// What became of the deadline the AI 도우미 chose among the notice's dates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerNoticeDeadline {
    /// `picked`: the intake is due then. `none`: it found no submission
    /// deadline among the dates (or the notice has none). `refused`: it
    /// named a date the notice does not have. `past`: the date it chose has
    /// passed. Only `picked` fills the due.
    pub state: &'static str,
    /// The notice date it chose (`picked`, `past`), as `notice_dates`
    /// lists it.
    pub date: Option<NoticeDate>,
}

/// `planner_read_notice`: the AI 도우미's reading of a public notice.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerNoticeReading {
    pub intake: PlannerNoticeIntake,
    /// At most 300 characters.
    pub summary: String,
    /// At most eight, each at most 200 characters.
    pub requirements: Vec<String>,
    /// At most six, each at most 150 characters.
    pub deliverables: Vec<String>,
    /// At most three, each at most 200 characters.
    pub notes: Vec<String>,
    pub deadline: PlannerNoticeDeadline,
    /// Only the beginning of the text was read (over 16 KiB once masked).
    pub truncated: bool,
    /// The notice was not opened since its last revision: only the feed's
    /// excerpt was read (its dates come from the whole notice).
    pub excerpt_only: bool,
}

impl PlannerNoticeReading {
    pub(crate) fn new(notice: &NoticeText, read: &NoticeRequirements) -> Self {
        let date = |index: usize| notice.dates.get(index).cloned();
        let deadline = match &read.deadline {
            NoticeDeadline::Picked { candidate, .. } => PlannerNoticeDeadline {
                state: "picked",
                date: date(candidate.index),
            },
            NoticeDeadline::Past { candidate } => PlannerNoticeDeadline {
                state: "past",
                date: date(candidate.index),
            },
            NoticeDeadline::None => PlannerNoticeDeadline {
                state: "none",
                date: None,
            },
            NoticeDeadline::Refused { .. } => PlannerNoticeDeadline {
                state: "refused",
                date: None,
            },
        };
        Self {
            intake: PlannerNoticeIntake {
                input: PlannerIntakeInput::from(&read.input),
                origin: PlannerTaskOrigin {
                    kind: "notice".into(),
                    reference: vec![notice.source_id.clone(), notice.external_id.clone()],
                },
            },
            summary: read.summary.clone(),
            requirements: read.requirements.clone(),
            deliverables: read.deliverables.clone(),
            notes: read.notes.clone(),
            deadline,
            truncated: read.truncated,
            excerpt_only: notice.excerpt_only,
        }
    }
}

/// What the account's server sends back of a notice it read for a device
/// (PHASE8-PLAN §2.5, B36): the reading without the notice's own parts
/// (its key, its dates as this device lists them, whether only an excerpt
/// was read), which the device adds from its copy of the notice.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ServerReading {
    pub input: PlannerIntakeInput,
    pub summary: String,
    pub requirements: Vec<String>,
    pub deliverables: Vec<String>,
    pub notes: Vec<String>,
    /// `picked`, `past`, `none` or `refused`, as [`PlannerNoticeDeadline`].
    pub deadline: String,
    /// The notice date it chose (`picked`, `past`), by its place among the
    /// dates the device sent.
    pub date_index: Option<usize>,
    pub truncated: bool,
}

impl ServerReading {
    pub(crate) fn of(read: &NoticeRequirements, cut: bool) -> Self {
        let (deadline, date_index) = match &read.deadline {
            NoticeDeadline::Picked { candidate, .. } => ("picked", Some(candidate.index)),
            NoticeDeadline::Past { candidate } => ("past", Some(candidate.index)),
            NoticeDeadline::None => ("none", None),
            NoticeDeadline::Refused { .. } => ("refused", None),
        };
        Self {
            input: PlannerIntakeInput::from(&read.input),
            summary: read.summary.clone(),
            requirements: read.requirements.clone(),
            deliverables: read.deliverables.clone(),
            notes: read.notes.clone(),
            deadline: deadline.to_owned(),
            date_index,
            truncated: read.truncated || cut,
        }
    }
}

impl PlannerNoticeReading {
    /// The reading the server sent, completed with this device's notice.
    pub(crate) fn from_server(notice: &NoticeText, read: &ServerReading) -> Self {
        let date = read
            .date_index
            .and_then(|index| notice.dates.get(index).cloned());
        let state = match read.deadline.as_str() {
            "picked" => "picked",
            "past" => "past",
            "refused" => "refused",
            _ => "none",
        };
        Self {
            intake: PlannerNoticeIntake {
                input: read.input.clone(),
                origin: PlannerTaskOrigin {
                    kind: "notice".into(),
                    reference: vec![notice.source_id.clone(), notice.external_id.clone()],
                },
            },
            summary: read.summary.clone(),
            requirements: read.requirements.clone(),
            deliverables: read.deliverables.clone(),
            notes: read.notes.clone(),
            deadline: PlannerNoticeDeadline {
                state,
                date: date.filter(|_| matches!(state, "picked" | "past")),
            },
            truncated: read.truncated,
            excerpt_only: notice.excerpt_only,
        }
    }
}
