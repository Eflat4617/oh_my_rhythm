//! Payloads of the appointment commands (PHASE3-PLAN B8, SERVER-SPEC §3.8,
//! §5.16–5.17): the contract's commitments, time promised elsewhere that a
//! plan leaves free, once or on a recurrence rule repeated on the wall clock
//! of the appointment's zone. Every write moves the availability version.
//!
//! The fork's fields (DECISIONS D38) make an appointment a class or an exam:
//! its `kind`, the term it belongs to, the Cybercampus course key and the
//! place. A class with a rule is a row of its term's timetable, written only
//! through `planner_put_timetable` and the term's dates.
use ohmydate_app::commitments::{
    CommitmentCreate, CommitmentPage, CommitmentPatch, Listed, WindowQuery,
};
use ohmydate_app::conflicts::PlanConflict;
use ohmydate_app::Occurrence;
use ohmydate_domain::{Commitment, CommitmentKind, CommitmentSource, DomainError, Id, Instant};
use serde::{Deserialize, Serialize};

use super::{present, Issues, PlannerPlanScope};

/// What the core says of a source a request may not name; a name that is no
/// source at all gets the same answer.
const NOT_A_SOURCE: &str = "source must be manual, caldav or vikunja";

/// An appointment id given as a command argument.
pub fn commitment_id(text: &str) -> Result<Id, DomainError> {
    Id::parse(text).ok_or_else(|| DomainError::invalid("id", "expected a UUIDv7 id"))
}

fn kind(issues: &mut Issues, text: Option<&str>) -> Option<CommitmentKind> {
    let text = text?;
    let kind = CommitmentKind::parse(text);
    if kind.is_none() {
        issues.push("/kind", "kind must be appointment, class or exam");
    }
    kind
}

fn term(issues: &mut Issues, text: Option<&str>) -> Option<Id> {
    issues.id("/term_id", text?)
}

fn source(issues: &mut Issues, text: Option<&str>) -> Option<CommitmentSource> {
    let text = text?;
    let source = CommitmentSource::parse(text);
    if source.is_none() {
        issues.push("/source", NOT_A_SOURCE);
    }
    source
}

/// An appointment: its first (or only) occurrence `start_at`–`end_at`, the
/// IANA zone whose wall clock `rrule` repeats on, and `source` (`manual`,
/// `caldav`, `vikunja`, or `google` for one imported from Google
/// Calendar, which can be neither changed nor deleted here). `kind` is
/// `appointment`, `class` (always with `term_id`) or `exam`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerCommitment {
    pub id: String,
    pub title: String,
    pub start_at: String,
    pub end_at: String,
    pub time_zone: String,
    pub rrule: Option<String>,
    pub source: &'static str,
    pub kind: &'static str,
    pub term_id: Option<String>,
    pub course_key: Option<String>,
    pub location: Option<String>,
    pub version: u32,
    pub created_at: String,
    pub updated_at: String,
}

impl From<&Commitment> for PlannerCommitment {
    fn from(commitment: &Commitment) -> Self {
        Self {
            id: commitment.id.to_string(),
            title: commitment.title.clone(),
            start_at: commitment.start_at.to_rfc3339(),
            end_at: commitment.end_at.to_rfc3339(),
            time_zone: commitment.time_zone.clone(),
            rrule: commitment.rrule.clone(),
            source: commitment.source.as_str(),
            kind: commitment.kind.as_str(),
            term_id: commitment.term_id.as_ref().map(Id::to_string),
            course_key: commitment.course_key.clone(),
            location: commitment.location.clone(),
            version: commitment.version.get(),
            created_at: commitment.created_at.to_rfc3339(),
            updated_at: commitment.updated_at.to_rfc3339(),
        }
    }
}

/// One occurrence inside the listed window, `[start_at, end_at)`, printed
/// like every other instant of the planner payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerOccurrence {
    pub start_at: String,
    pub end_at: String,
}

fn rfc3339(epoch_ms: i64, fallback: impl FnOnce() -> String) -> String {
    Instant::from_epoch_ms(epoch_ms).map_or_else(fallback, |at| at.to_rfc3339())
}

impl From<&Occurrence> for PlannerOccurrence {
    fn from(occurrence: &Occurrence) -> Self {
        Self {
            start_at: rfc3339(occurrence.start_ms, || occurrence.start_at()),
            end_at: rfc3339(occurrence.end_ms, || occurrence.end_at()),
        }
    }
}

/// A listed appointment with its occurrences inside the window: one with a
/// rule is always listed, possibly with none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerListedCommitment {
    #[serde(flatten)]
    pub commitment: PlannerCommitment,
    pub occurrences: Vec<PlannerOccurrence>,
}

impl From<&Listed> for PlannerListedCommitment {
    fn from(listed: &Listed) -> Self {
        Self {
            commitment: PlannerCommitment::from(&listed.commitment),
            occurrences: listed
                .occurrences
                .iter()
                .map(PlannerOccurrence::from)
                .collect(),
        }
    }
}

/// One page of `planner_list_commitments`, in id order; `next_cursor` is
/// null on the last.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerCommitmentPage {
    pub items: Vec<PlannerListedCommitment>,
    pub next_cursor: Option<String>,
}

impl From<&CommitmentPage> for PlannerCommitmentPage {
    fn from(page: &CommitmentPage) -> Self {
        Self {
            items: page
                .items
                .iter()
                .map(PlannerListedCommitment::from)
                .collect(),
            next_cursor: page.next_cursor.as_ref().map(Id::to_string),
        }
    }
}

/// `listCommitments`: the window `[from, to)` (whole minutes, at most 366
/// days), 20 a page by default and at most 100. The occurrences of one page
/// may be 2,000 at most.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerCommitmentQuery {
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<u32>,
}

impl From<&PlannerCommitmentQuery> for WindowQuery {
    fn from(query: &PlannerCommitmentQuery) -> Self {
        Self {
            from: query.from.clone(),
            to: query.to.clone(),
            cursor: query.cursor.clone(),
            limit: query.limit,
        }
    }
}

/// `createCommitment`. `rrule` is the bounded RFC 5545 subset (5–500
/// characters, `COUNT` at most 1,000); without `source` it is `manual`, and
/// `google` is refused. Without `kind` it is an appointment; a class names
/// its term and has no rule here (a make-up class), an exam has no rule.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerCommitmentCreate {
    pub title: String,
    pub start_at: String,
    pub end_at: String,
    pub time_zone: String,
    #[serde(default)]
    pub rrule: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub term_id: Option<String>,
    #[serde(default)]
    pub course_key: Option<String>,
    #[serde(default)]
    pub location: Option<String>,
}

impl PlannerCommitmentCreate {
    pub fn to_domain(&self) -> Result<CommitmentCreate, DomainError> {
        let mut issues = Issues::default();
        let source = source(&mut issues, self.source.as_deref());
        let kind = kind(&mut issues, self.kind.as_deref());
        let term_id = term(&mut issues, self.term_id.as_deref());
        issues.finish(CommitmentCreate {
            title: self.title.clone(),
            start_at: self.start_at.clone(),
            end_at: self.end_at.clone(),
            time_zone: self.time_zone.clone(),
            rrule: self.rrule.clone(),
            source,
            kind,
            term_id,
            course_key: self.course_key.clone(),
            location: self.location.clone(),
        })
    }
}

/// `updateCommitment`: only the fields present change; `rrule: null` ends
/// the repetition, and `null` clears `term_id`, `course_key` or `location`.
/// A change applies to every occurrence. A timetable class keeps its times,
/// rule, kind and term here.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerCommitmentPatch {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub start_at: Option<String>,
    #[serde(default)]
    pub end_at: Option<String>,
    #[serde(default)]
    pub time_zone: Option<String>,
    #[serde(default, deserialize_with = "present")]
    pub rrule: Option<Option<String>>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default, deserialize_with = "present")]
    pub term_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    pub course_key: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    pub location: Option<Option<String>>,
}

impl PlannerCommitmentPatch {
    pub fn to_domain(&self) -> Result<CommitmentPatch, DomainError> {
        let mut issues = Issues::default();
        let source = source(&mut issues, self.source.as_deref());
        let kind = kind(&mut issues, self.kind.as_deref());
        let term_id = self
            .term_id
            .as_ref()
            .map(|id| term(&mut issues, id.as_deref()));
        issues.finish(CommitmentPatch {
            title: self.title.clone(),
            start_at: self.start_at.clone(),
            end_at: self.end_at.clone(),
            time_zone: self.time_zone.clone(),
            rrule: self.rrule.clone(),
            source,
            kind,
            term_id,
            course_key: self.course_key.clone(),
            location: self.location.clone(),
        })
    }
}

/// `planner_list_block_conflicts` argument `commitment_ids`: the appointments
/// to compare, each a UUIDv7 id. An unreadable one is refused under
/// `/commitment_ids/<index>`.
pub fn commitment_ids(texts: &[String]) -> Result<Vec<Id>, DomainError> {
    let mut issues = Issues::default();
    let ids: Vec<Option<Id>> = texts
        .iter()
        .enumerate()
        .map(|(index, text)| issues.id(&format!("/commitment_ids/{index}"), text))
        .collect();
    issues.finish(ids.into_iter().flatten().collect())
}

/// A plan in force whose blocks ahead lie over appointments (DECISIONS D47):
/// the plan (`plan_version` is what a 다시 맞추기 request is made over), how
/// the screen names it (its goal's title, or the title of the first task it
/// names), how many of its blocks that have not started and are not done
/// lie over an appointment, when the first of them starts, and the open
/// tasks they are of (a request's `affected_task_ids`; empty when none is
/// still the plan's).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerBlockConflict {
    pub plan_id: String,
    pub plan_version: u32,
    pub scope: PlannerPlanScope,
    pub goal_title: Option<String>,
    pub task_title: Option<String>,
    pub block_count: u32,
    pub first_start_at: String,
    pub task_ids: Vec<String>,
}

impl From<&PlanConflict> for PlannerBlockConflict {
    fn from(conflict: &PlanConflict) -> Self {
        Self {
            plan_id: conflict.plan_id.to_string(),
            plan_version: conflict.plan_version.get(),
            scope: PlannerPlanScope::from(&conflict.scope),
            goal_title: conflict.goal_title.clone(),
            task_title: conflict.task_title.clone(),
            block_count: conflict.block_count,
            first_start_at: conflict.first_start_at.to_rfc3339(),
            task_ids: conflict.task_ids.iter().map(Id::to_string).collect(),
        }
    }
}
