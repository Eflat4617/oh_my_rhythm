//! A public notice read into the planning intake (PHASE4-PLAN §2.6;
//! DECISIONS D9 and D44): when the person presses "계획 세우기" on a notice
//! and the AI 도우미 is ready, the notice's title and body are read into a
//! summary, requirements, deliverables and a deadline that prefill the
//! intake. The fork's own use-case: oh_my_date has no counterpart.
//!
//! The model never counts dates. Rhythm's deterministic extraction (its
//! `notice_dates`) brings the dates found in the notice; they are offered as
//! the candidates `d1` to `d40` and the model names one or none. An id that
//! was not offered is refused, and a deadline that has passed is left out:
//! either way the intake's due stays empty for the person to fill.
//!
//! A read takes three steps, as a capture does ([`crate::capture`]), so the
//! store lock is never held over the network:
//!
//! 1. [`prepare`], in a write transaction: checks the request, masks the title
//!    and the body, then fences them (the body cut to 16 KiB once masked,
//!    [`MAX_BODY_BYTES`]), numbers the candidates and writes the pending
//!    `agent_run` (`purpose` `notice_requirements`).
//! 2. The caller runs [`ohmydate_llm::run_structured`] outside the lock with
//!    [`PreparedNotice::request`], the run registry's signal and a bound of
//!    [`PreparedNotice::total_timeout_ms`] (100 s by default).
//! 3. [`finish`], in a write transaction that commits whatever the outcome:
//!    completes the run and turns the answer into [`NoticeRequirements`], or
//!    maps the failure to 503 `llm_unavailable` or `budget_exceeded`.
//!
//! Nothing but the run is written: the prefilled [`IntakeInput`] goes to the
//! ordinary intake. Only public notices are read (D44); the caller keeps
//! Cybercampus course notices on the deterministic path. The title, the body
//! and the answer are never logged or kept; the run keeps only the counts of
//! masked values.

#[cfg(test)]
mod tests;

use std::fmt;

use ohmydate_domain::{
    CalendarDate, DomainError, Id, Instant, IntakeInput, LocalTime, MAX_INTAKE_TITLE_LENGTH,
    ProblemCode, ensure_no_nul, is_blank_js, resolve_output_language, trim_js,
    truncate_code_points, truncate_utf16,
};
use ohmydate_llm::{
    LlmError, PromptLimitOverrides, RedactionReport, StructuredRequest, StructuredResult,
    check_redact_input_size, redact_into, redacted_block,
};
use ohmydate_store::StoreError;
use serde_json::{Value, json};

use crate::ai_runs::{self, CallFailure, Caller, RunStart};
use crate::capture::{CaptureFailure, LocalNow, TaskDue, local_now};
use crate::local::OwnerZone;
use crate::{AppError, Unit, settings};

/// The prompt id; also the run's `purpose`.
pub const PROMPT_ID: &str = "notice_requirements";
/// The prompt version.
pub const PROMPT_VERSION: &str = "v1";
/// The schema the answer must match.
pub const SCHEMA_ID: &str = "llm.notice_requirements.v1";
/// The input's `configVersion`.
pub const CONFIG_VERSION: &str = "notice-requirements@1";
/// The fence of the notice's title.
pub const TITLE_BLOCK_ID: &str = "notice-title";
/// The fence of the notice's body.
pub const BODY_BLOCK_ID: &str = "notice-body";
/// The most bytes of masked body the model reads (the fence's content,
/// [`ohmydate_llm::TRUNCATION_MARKER`] included).
pub const MAX_BODY_BYTES: usize = 16 * 1024;
/// The most bytes of masked title the model reads.
pub const MAX_TITLE_BYTES: usize = 1024;
/// How many dates the model chooses from: `d1` to `d40`.
pub const MAX_CANDIDATES: usize = 40;
/// The most dates one request may bring.
pub const MAX_REQUEST_DATES: usize = 1_000;
/// The characters of a date's label the model reads, once masked.
pub const MAX_LABEL_LENGTH: usize = 60;
/// The zone of every notice date: Rhythm reads them as Seoul wall clock.
pub const NOTICE_TIME_ZONE: &str = "Asia/Seoul";

/// What Rhythm's extraction says a date is (a lexical guess).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NoticeDateKind {
    /// A due date: 마감, 기한, an application or submission end.
    Deadline,
    /// The first day of a range that ends in a deadline.
    Start,
    /// Any other date: an event, an announcement, an activity period.
    Date,
}

impl NoticeDateKind {
    /// `deadline`, `start` or `date`, as Rhythm stores it and the model reads it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            NoticeDateKind::Deadline => "deadline",
            NoticeDateKind::Start => "start",
            NoticeDateKind::Date => "date",
        }
    }

    /// The kind of a stored name; `None` for anything else.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        [Self::Deadline, Self::Start, Self::Date]
            .into_iter()
            .find(|kind| kind.as_str() == value)
    }

    /// Which dates stay when a notice has more than [`MAX_CANDIDATES`]:
    /// deadlines first, then other dates (a period may be the submission
    /// one), then starts (never a deadline).
    const fn rank(self) -> u8 {
        match self {
            NoticeDateKind::Deadline => 0,
            NoticeDateKind::Date => 1,
            NoticeDateKind::Start => 2,
        }
    }
}

/// A date Rhythm found in the notice (a `notice_dates` row), as text.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NoticeDate {
    /// `YYYY-MM-DD`, Seoul.
    pub date: String,
    /// `HH:MM`, Seoul.
    pub time: Option<String>,
    /// The last day of a period, not before `date`.
    pub end_date: Option<String>,
    /// The end time of a period; only with `end_date`.
    pub end_time: Option<String>,
    /// `deadline`, `start` or `date`.
    pub kind: String,
    /// The words written before the date (masked and cut before they are
    /// sent).
    pub label: String,
}

/// A notice to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoticeRequest<'a> {
    /// The notice's title: not blank, no NUL. It becomes the intake's title
    /// (cut to 200 UTF-16 units).
    pub title: &'a str,
    /// The notice's current body as text: not blank, at most what masking
    /// takes (1 MiB).
    pub body: &'a str,
    /// The dates Rhythm found in it, in the notice's order: at most
    /// [`MAX_REQUEST_DATES`].
    pub dates: &'a [NoticeDate],
}

/// A date offered to the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateCandidate {
    /// `d1` to `d40`, numbered in the notice's order.
    number: usize,
    /// Its place in the request's dates.
    pub index: usize,
    pub date: CalendarDate,
    pub time: Option<LocalTime>,
    pub end_date: Option<CalendarDate>,
    pub end_time: Option<LocalTime>,
    pub kind: NoticeDateKind,
}

impl DateCandidate {
    /// `d<n>`, the id the model names.
    #[must_use]
    pub fn id(&self) -> String {
        format!("d{}", self.number)
    }

    /// When the candidate is due as a deadline: the end of a period, else
    /// the date; at its time in Seoul, or all day on the date when it has
    /// none or `24:00` (as the screen's own notice plan, `noticePlan` in
    /// `src/lib/planner.ts`). `None` outside the instants the planner
    /// stores.
    #[must_use]
    pub fn due(&self, seoul: &OwnerZone) -> Option<TaskDue> {
        let (date, time) = match self.end_date {
            Some(end) => (end, self.end_time),
            None => (self.date, self.time),
        };
        match time.filter(|time| !time.is_end_of_day()) {
            Some(time) => seoul.instant_of(date, time).map(TaskDue::At),
            None => Some(TaskDue::AllDay(date)),
        }
    }
}

/// Why a read has nothing to offer.
#[derive(Debug)]
pub enum NoticeError {
    /// 503 `llm_unavailable`: the person fills in the plan by hand (Rhythm's
    /// deterministic prefill), or tries again.
    Unavailable { failure: CaptureFailure },
    /// 503 `budget_exceeded`: the owner's AI budget is used up.
    BudgetExceeded,
    /// The request was refused (422), or the data file failed.
    App(AppError),
}

impl NoticeError {
    /// The problem code.
    #[must_use]
    pub fn code(&self) -> ProblemCode {
        match self {
            NoticeError::Unavailable { .. } => ProblemCode::LlmUnavailable,
            NoticeError::BudgetExceeded => ProblemCode::BudgetExceeded,
            NoticeError::App(AppError::Domain(error)) => error.code(),
            NoticeError::App(AppError::IdempotencyInProgress) => ProblemCode::IdempotencyInProgress,
            NoticeError::App(AppError::Store(_)) => ProblemCode::InternalError,
        }
    }
}

impl fmt::Display for NoticeError {
    /// Never notice text.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NoticeError::Unavailable { failure } => formatter.write_str(match failure {
                CaptureFailure::NoProvider => {
                    "no LLM provider is configured; fill in the plan manually"
                }
                CaptureFailure::Cancelled => "the read was cancelled before the answer arrived",
                CaptureFailure::TimedOut => {
                    "the AI did not answer in time; fill in the plan manually"
                }
                CaptureFailure::Failed => {
                    "the AI could not read the notice; fill in the plan manually"
                }
            }),
            NoticeError::BudgetExceeded => {
                formatter.write_str("the AI budget is used up; fill in the plan manually")
            }
            NoticeError::App(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for NoticeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            NoticeError::App(error) => Some(error),
            NoticeError::Unavailable { .. } | NoticeError::BudgetExceeded => None,
        }
    }
}

impl From<AppError> for NoticeError {
    fn from(error: AppError) -> Self {
        NoticeError::App(error)
    }
}

impl From<DomainError> for NoticeError {
    fn from(error: DomainError) -> Self {
        NoticeError::App(error.into())
    }
}

impl From<StoreError> for NoticeError {
    fn from(error: StoreError) -> Self {
        NoticeError::App(error.into())
    }
}

fn invalid(path: &str, message: &str) -> NoticeError {
    DomainError::invalid(path, message).into()
}

/// A request's date, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CheckedDate<'a> {
    date: CalendarDate,
    time: Option<LocalTime>,
    end_date: Option<CalendarDate>,
    end_time: Option<LocalTime>,
    kind: NoticeDateKind,
    label: &'a str,
}

fn check_dates(dates: &[NoticeDate]) -> Result<Vec<CheckedDate<'_>>, NoticeError> {
    if dates.len() > MAX_REQUEST_DATES {
        return Err(invalid("/dates", "dates must hold at most 1000 items"));
    }
    dates
        .iter()
        .enumerate()
        .map(|(index, found)| {
            let path = |field: &str| format!("/dates/{index}/{field}");
            let date = CalendarDate::parse(&found.date)
                .ok_or_else(|| invalid(&path("date"), "date must be a YYYY-MM-DD date"))?;
            let time = |field: &str, value: Option<&String>| {
                value
                    .map(|text| {
                        LocalTime::parse(text)
                            .ok_or_else(|| invalid(&path(field), "time must be HH:MM"))
                    })
                    .transpose()
            };
            let end_date = found
                .end_date
                .as_deref()
                .map(|text| {
                    CalendarDate::parse(text)
                        .filter(|end| *end >= date)
                        .ok_or_else(|| {
                            invalid(
                                &path("endDate"),
                                "endDate must be a YYYY-MM-DD date not before date",
                            )
                        })
                })
                .transpose()?;
            if found.end_time.is_some() && end_date.is_none() {
                return Err(invalid(&path("endTime"), "endTime needs an endDate"));
            }
            let kind = NoticeDateKind::parse(&found.kind).ok_or_else(|| {
                invalid(&path("kind"), "kind must be one of deadline, start, date")
            })?;
            check_redact_input_size(&found.label)
                .map_err(|_| invalid(&path("label"), "label is too long to read"))?;
            Ok(CheckedDate {
                date,
                time: time("time", found.time.as_ref())?,
                end_date,
                end_time: time("endTime", found.end_time.as_ref())?,
                kind,
                label: &found.label,
            })
        })
        .collect()
}

/// The dates offered to the model: all of them when there are at most
/// [`MAX_CANDIDATES`], else the first by kind (deadlines, other dates, starts)
/// and then by place; numbered `d1`… in the notice's order.
fn candidates_of(dates: &[CheckedDate<'_>]) -> Vec<DateCandidate> {
    let mut kept: Vec<usize> = (0..dates.len()).collect();
    kept.sort_by_key(|index| (dates[*index].kind.rank(), *index));
    kept.truncate(MAX_CANDIDATES);
    kept.sort_unstable();
    kept.into_iter()
        .enumerate()
        .map(|(offset, index)| {
            let found = &dates[index];
            DateCandidate {
                number: offset + 1,
                index,
                date: found.date,
                time: found.time,
                end_date: found.end_date,
                end_time: found.end_time,
                kind: found.kind,
            }
        })
        .collect()
}

/// A label as the model reads it: masked, on one line, cut to
/// [`MAX_LABEL_LENGTH`] characters, with `<` escaped as in a fence (it is
/// notice text outside the fences).
fn label_for_model(label: &str, report: &mut RedactionReport) -> String {
    let masked = redact_into(label, report);
    let line = masked.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_code_points(&line, MAX_LABEL_LENGTH).replace('<', "&lt;")
}

fn optional<T: ToString>(value: Option<T>) -> Value {
    value.map_or(Value::Null, |value| Value::String(value.to_string()))
}

/// The structured input of a read: the title and the body masked and fenced
/// (the body cut to [`MAX_BODY_BYTES`] after masking, `bodyTruncated` saying
/// so), the candidates with masked labels, today in Seoul and the owner's
/// output language. Adds what was masked to `report`; returns the input and
/// whether the body was cut.
fn build_input(
    title: &str,
    body: &str,
    dates: &[CheckedDate<'_>],
    candidates: &[DateCandidate],
    today: &LocalNow,
    output_language: &str,
    report: &mut RedactionReport,
) -> Result<(Value, bool), NoticeError> {
    let title_block = redacted_block(TITLE_BLOCK_ID, title, Some(MAX_TITLE_BYTES), report)
        .map_err(|_| invalid("/title", "title cannot be fenced"))?;
    let body_block = redacted_block(BODY_BLOCK_ID, body, Some(MAX_BODY_BYTES), report)
        .map_err(|_| invalid("/body", "body cannot be fenced"))?;
    let candidates: Vec<Value> = candidates
        .iter()
        .map(|candidate| {
            json!({
                "id": candidate.id(),
                "date": candidate.date.to_string(),
                "time": optional(candidate.time),
                "endDate": optional(candidate.end_date),
                "endTime": optional(candidate.end_time),
                "kind": candidate.kind.as_str(),
                "label": label_for_model(dates[candidate.index].label, report),
            })
        })
        .collect();
    let input = json!({
        "configVersion": CONFIG_VERSION,
        "outputLanguage": output_language,
        "today": { "date": today.date.to_string(), "weekday": today.weekday.code() },
        "candidates": candidates,
        "title": title_block.block,
        "body": body_block.block,
        "bodyTruncated": body_block.truncated,
    });
    Ok((input, body_block.truncated))
}

fn seoul() -> Result<OwnerZone, NoticeError> {
    OwnerZone::named(NOTICE_TIME_ZONE).ok_or_else(|| {
        invalid(
            "/timeZone",
            "Asia/Seoul is missing from the time zone database",
        )
    })
}

/// A read whose run is pending: what the call sends and what the finish
/// needs. Its `Debug` output leaves the input and the title out.
#[derive(Clone)]
pub struct PreparedNotice {
    run_id: Id,
    owner_id: Id,
    provider: String,
    input: Value,
    title: String,
    candidates: Vec<DateCandidate>,
    truncated: bool,
}

impl PreparedNotice {
    /// The pending run; the ledger rows of every attempt link to it.
    #[must_use]
    pub fn run_id(&self) -> &Id {
        &self.run_id
    }

    /// The structured input: the masked, fenced notice and the candidates.
    #[must_use]
    pub fn input(&self) -> &Value {
        &self.input
    }

    /// The dates offered, in the notice's order.
    #[must_use]
    pub fn candidates(&self) -> &[DateCandidate] {
        &self.candidates
    }

    /// Whether only the beginning of the body is read: it was over
    /// [`MAX_BODY_BYTES`] once masked.
    #[must_use]
    pub fn truncated(&self) -> bool {
        self.truncated
    }

    /// The structured call: the owner's consent and budget apply, the run is
    /// the session and the ledger's link.
    #[must_use]
    pub fn request(&self) -> StructuredRequest<'_> {
        StructuredRequest {
            owner_id: Some(self.owner_id.as_str()),
            session_key: Some(self.run_id.as_str()),
            agent_run_id: Some(self.run_id.as_str()),
            ..StructuredRequest::new(PROMPT_ID, PROMPT_VERSION, SCHEMA_ID, &self.input)
        }
    }

    /// The bound of the whole call (one attempt, the repair and slack):
    /// [`ai_runs::call_timeout_ms`], 100 s with the default limits.
    #[must_use]
    pub fn total_timeout_ms(&self, limits: Option<&PromptLimitOverrides>) -> u64 {
        ai_runs::call_timeout_ms(PROMPT_ID, limits)
    }
}

impl fmt::Debug for PreparedNotice {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PreparedNotice")
            .field("run_id", &self.run_id)
            .field("provider", &self.provider)
            .field("input", &"<omitted>")
            .field("candidates", &self.candidates.len())
            .field("truncated", &self.truncated)
            .finish_non_exhaustive()
    }
}

/// Checks a notice and starts its read: the pending run and the input to
/// send.
///
/// In order: 422 `/title` for a blank title or one holding NUL; 422 `/body`
/// for a blank body or one too long to mask (over 1 MiB); 422 `/dates` for
/// more than [`MAX_REQUEST_DATES`] dates, `/dates/<i>/<field>` for one that is
/// not a date, a time, a period or a kind; then, with `caller` absent, 503
/// `llm_unavailable` (`NoProvider`) without a run. `caller` names the
/// provider consent names (the base URL's host) and this device, whose run
/// it is; the caller passes none when the assistant is off, has no key, or
/// the notice-reading switch is off.
///
/// # Errors
///
/// As above, and storage failures.
pub fn prepare(
    unit: &Unit<'_>,
    request: &NoticeRequest<'_>,
    caller: Option<Caller<'_>>,
) -> Result<PreparedNotice, NoticeError> {
    if is_blank_js(request.title) {
        return Err(invalid("/title", "title must not be empty"));
    }
    ensure_no_nul("/title", request.title)?;
    check_redact_input_size(request.title)
        .map_err(|_| invalid("/title", "title is too long to read"))?;
    if is_blank_js(request.body) {
        return Err(invalid("/body", "body must not be empty"));
    }
    check_redact_input_size(request.body)
        .map_err(|_| invalid("/body", "body is too long to read"))?;
    let dates = check_dates(request.dates)?;
    let Some(caller) = caller else {
        return Err(NoticeError::Unavailable {
            failure: CaptureFailure::NoProvider,
        });
    };
    let owner = settings::owner(unit)?;
    let today = local_now(&seoul()?, unit.clock.now())
        .ok_or_else(|| invalid("/timeZone", "now has no local date in Seoul"))?;
    let title = trim_js(request.title);
    let candidates = candidates_of(&dates);
    let mut report = RedactionReport::new();
    let (input, truncated) = build_input(
        title,
        trim_js(request.body),
        &dates,
        &candidates,
        &today,
        &resolve_output_language(&owner.locale),
        &mut report,
    )?;
    let run = ai_runs::start(
        unit,
        &RunStart {
            purpose: PROMPT_ID.to_owned(),
            prompt_id_version: format!("{PROMPT_ID}@{PROMPT_VERSION}"),
            provider: caller.provider.to_owned(),
            redaction_report: ai_runs::report_counts(&report),
            device: caller.device.to_owned(),
            intake_session_id: None,
        },
    )?;
    Ok(PreparedNotice {
        run_id: run.id,
        owner_id: owner.id,
        provider: caller.provider.to_owned(),
        input,
        title: truncate_utf16(title, MAX_INTAKE_TITLE_LENGTH),
        candidates,
        truncated,
    })
}

/// The model's answer (`llm.notice_requirements.v1`), every text trimmed and
/// blank items left out.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NoticeOutput {
    pub summary: String,
    pub requirements: Vec<String>,
    pub deliverables: Vec<String>,
    /// The candidate id named as the deadline (`deadlineCandidate`).
    pub deadline: Option<String>,
    pub notes: Vec<String>,
}

impl NoticeOutput {
    /// Reads a validated answer; `None` for another shape.
    #[must_use]
    pub fn from_value(value: &Value) -> Option<Self> {
        let texts = |key: &str| -> Option<Vec<String>> {
            value
                .get(key)?
                .as_array()?
                .iter()
                .map(|item| item.as_str().map(|text| trim_js(text).to_owned()))
                .filter(|item| item.as_deref().is_none_or(|text| !text.is_empty()))
                .collect()
        };
        let deadline = match value.get("deadlineCandidate")? {
            Value::Null => None,
            Value::String(id) => Some(id.clone()),
            _ => return None,
        };
        Some(Self {
            summary: trim_js(value.get("summary")?.as_str()?).to_owned(),
            requirements: texts("requirements")?,
            deliverables: texts("deliverables")?,
            deadline,
            notes: texts("notes")?,
        })
    }
}

/// What became of the deadline the model named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoticeDeadline {
    /// A candidate that is still ahead: the intake is due then.
    Picked {
        candidate: DateCandidate,
        due: TaskDue,
    },
    /// The model found no submission deadline among the candidates (or none
    /// was offered).
    None,
    /// The model named an id that was not offered: refused, the due stays
    /// empty.
    Refused { id: String },
    /// The candidate's moment has passed (a timed one at or before now, a
    /// day before today in Seoul): the due stays empty.
    Past { candidate: DateCandidate },
}

/// What a read offers.
#[derive(Debug, Clone, PartialEq)]
pub struct NoticeRequirements {
    /// The intake's input, prefilled: the notice's title; the summary and
    /// the requirements (one `- ` line each) as the description; the
    /// deliverables (one, or one `- ` line each) as the deliverable; the due
    /// of a [`NoticeDeadline::Picked`] (`due_at` with a time, else `due_date`).
    pub input: IntakeInput,
    pub summary: String,
    pub requirements: Vec<String>,
    pub deliverables: Vec<String>,
    pub notes: Vec<String>,
    pub deadline: NoticeDeadline,
    /// Only the beginning of the body was read.
    pub truncated: bool,
}

fn lines(items: &[String]) -> String {
    items
        .iter()
        .map(|item| format!("- {item}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn description_of(output: &NoticeOutput) -> Option<String> {
    let parts: Vec<String> = [output.summary.clone(), lines(&output.requirements)]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect();
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

fn deliverable_of(items: &[String]) -> Option<String> {
    match items {
        [] => None,
        [one] => Some(one.clone()),
        many => Some(lines(many)),
    }
}

fn is_past(due: TaskDue, now: Instant, today: CalendarDate) -> bool {
    match due {
        TaskDue::At(at) => at <= now,
        TaskDue::AllDay(date) => date < today,
    }
}

fn deadline_of(
    prepared: &PreparedNotice,
    named: Option<String>,
    now: Instant,
) -> Result<NoticeDeadline, NoticeError> {
    let Some(id) = named else {
        return Ok(NoticeDeadline::None);
    };
    let Some(candidate) = prepared
        .candidates
        .iter()
        .find(|candidate| candidate.id() == id)
    else {
        return Ok(NoticeDeadline::Refused { id });
    };
    let seoul = seoul()?;
    let (Some(due), Some(today)) = (candidate.due(&seoul), seoul.date_of(now)) else {
        return Ok(NoticeDeadline::Refused { id });
    };
    Ok(if is_past(due, now, today) {
        NoticeDeadline::Past {
            candidate: *candidate,
        }
    } else {
        NoticeDeadline::Picked {
            candidate: *candidate,
            due,
        }
    })
}

/// The prefilled intake and the lists of an answer.
fn requirements_of(
    prepared: &PreparedNotice,
    output: NoticeOutput,
    now: Instant,
) -> Result<NoticeRequirements, NoticeError> {
    let deadline = deadline_of(prepared, output.deadline.clone(), now)?;
    let (due_at, due_date) = match &deadline {
        NoticeDeadline::Picked {
            due: TaskDue::At(at),
            ..
        } => (Some(*at), None),
        NoticeDeadline::Picked {
            due: TaskDue::AllDay(date),
            ..
        } => (None, Some(*date)),
        NoticeDeadline::None | NoticeDeadline::Refused { .. } | NoticeDeadline::Past { .. } => {
            (None, None)
        }
    };
    let input = IntakeInput {
        description: description_of(&output),
        deliverable: deliverable_of(&output.deliverables),
        due_at,
        due_date,
        ..IntakeInput::titled(&prepared.title)
    };
    Ok(NoticeRequirements {
        input,
        summary: output.summary,
        requirements: output.requirements,
        deliverables: output.deliverables,
        notes: output.notes,
        deadline,
        truncated: prepared.truncated,
    })
}

/// Ends a read: completes its run and returns what it offers, or maps the
/// failure. `cancelled` is whether the caller's signal fired; an aborted call
/// is a cancelled one either way.
///
/// The run ends `succeeded` with the answer's model, provider, tokens and
/// latency; `cancelled`, `budget_exceeded` or `failed` with model `unknown`
/// and the tokens billed before the failure. Its cost is its ledger rows'
/// when it has any. A deadline is judged against the unit's clock now.
///
/// The run's completion is written whatever the outcome, so the transaction
/// must commit: the read's own failure is the inner `Err`, returned in an
/// `Ok`; only a storage failure is the outer one, which rolls back.
///
/// # Errors
///
/// Outer: storage failures. Inner: 503 `llm_unavailable` (`Cancelled`,
/// `TimedOut`, `Failed`) or `budget_exceeded`.
pub fn finish(
    unit: &Unit<'_>,
    prepared: &PreparedNotice,
    outcome: Result<StructuredResult, LlmError>,
    cancelled: bool,
) -> Result<Result<NoticeRequirements, NoticeError>, AppError> {
    match outcome {
        Ok(result) => {
            ai_runs::complete(
                unit,
                &prepared.run_id,
                &ai_runs::answered(&result, &prepared.provider),
            )?;
            let Some(output) = NoticeOutput::from_value(&result.output) else {
                return Ok(Err(NoticeError::Unavailable {
                    failure: CaptureFailure::Failed,
                }));
            };
            Ok(requirements_of(prepared, output, unit.clock.now()))
        }
        Err(error) => {
            let failure = match ai_runs::complete_failed(
                unit,
                &prepared.run_id,
                &prepared.provider,
                &error,
                cancelled,
            )? {
                CallFailure::BudgetExceeded => return Ok(Err(NoticeError::BudgetExceeded)),
                CallFailure::Cancelled => CaptureFailure::Cancelled,
                CallFailure::TimedOut => CaptureFailure::TimedOut,
                CallFailure::Failed => CaptureFailure::Failed,
            };
            Ok(Err(NoticeError::Unavailable { failure }))
        }
    }
}
