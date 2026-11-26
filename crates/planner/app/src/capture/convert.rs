//! A capture's answer as drafts (SERVER-SPEC §7.14: `taskDraftsFromOutput`
//! of `task-parse/task-parse-service.ts` and `draftsFromOutput` of
//! `commitment-parse/commitment-parse-service.ts`). Pure: the model's local
//! dates and times become instants in the zone of the read, and every item is
//! checked after the schema.
//!
//! The fork's difference (DECISIONS D31, PHASE3-PLAN §2.4): a task with a
//! date and no time is due all day on that date. The reference made it due
//! at 23:59 that day and said so (`due_time_defaulted`) because its tasks had
//! no all-day due; the fork's do (D4).

use std::collections::BTreeSet;

use ohmydate_domain::{CalendarDate, Instant, LocalTime, trim_js, utf16_len};
use serde_json::Value;

use super::calendar::Weekday;
use crate::commitments::check_create_bounds;
use crate::local::OwnerZone;

/// Longest leftover a capture returns (characters, "…" included).
pub const MAX_LEFTOVER_LENGTH: usize = 3_000;
/// Longest draft title (characters).
pub const MAX_DRAFT_TITLE_LENGTH: usize = 200;

const LEFTOVER_SEPARATOR: &str = " / ";
/// How far back a deadline or a start may lie.
const PAST_TOLERANCE_MS: i64 = 24 * 60 * 60 * 1_000;
/// An appointment with no end lasts this long.
const DEFAULT_DURATION_MS: i64 = 60 * 60 * 1_000;
/// How far ahead a deadline or a start may lie, in years.
const YEARS_AHEAD: i16 = 2;

/// Where and when a capture reads: the zone its local values are in and the
/// instant of the read.
#[derive(Debug, Clone)]
pub struct DraftContext {
    zone: OwnerZone,
    time_zone: String,
    now: Instant,
}

impl DraftContext {
    /// `None` for a zone the tz database lacks.
    #[must_use]
    pub fn new(time_zone: &str, now: Instant) -> Option<Self> {
        Some(Self {
            zone: OwnerZone::named(time_zone)?,
            time_zone: time_zone.to_owned(),
            now,
        })
    }

    /// The IANA name of the zone.
    #[must_use]
    pub fn time_zone(&self) -> &str {
        &self.time_zone
    }

    /// The zone.
    #[must_use]
    pub fn zone(&self) -> &OwnerZone {
        &self.zone
    }

    /// The instant of the read.
    #[must_use]
    pub fn now(&self) -> Instant {
        self.now
    }

    fn today(&self) -> Option<CalendarDate> {
        self.zone.date_of(self.now)
    }

    /// "At most two years ahead": the same local wall clock two years on.
    fn latest(&self) -> Option<Instant> {
        self.zone.years_after(self.now, YEARS_AHEAD)
    }

    fn earliest(&self) -> Option<Instant> {
        self.now.checked_add_ms(-PAST_TOLERANCE_MS)
    }

    fn instant_of(&self, date: CalendarDate, time: LocalTime) -> Option<Instant> {
        self.zone.instant_of(date, time)
    }
}

// ── The model's answers (schema-valid before they get here) ──────────────

/// One item of `llm.task_parse.v1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskParseItem {
    /// The to-do in the person's words, without the deadline phrase.
    pub title: String,
    /// The local deadline date `YYYY-MM-DD`, or none.
    pub due_date: Option<String>,
    /// The local deadline time `HH:mm`, or none.
    pub due_time: Option<String>,
    /// No day was written, or only a vague one.
    pub date_was_guessed: bool,
    /// A bare hour from 7 to 11 was read as morning.
    pub meridiem_was_guessed: bool,
}

/// An answer of `task_parse@v1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskParseOutput {
    pub items: Vec<TaskParseItem>,
    /// What the model did not read as a to-do.
    pub leftover: String,
}

/// One item of `llm.commitment_parse.v1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitmentParseItem {
    pub title: String,
    /// The local start date `YYYY-MM-DD`.
    pub date: String,
    /// The local start time `HH:mm`, or none.
    pub start_time: Option<String>,
    /// The local end time `HH:mm`, or none.
    pub end_time: Option<String>,
    /// The local end date when it is not the start's.
    pub end_date: Option<String>,
    /// The weekdays it repeats on.
    pub weekly_days: Option<Vec<Weekday>>,
    /// The last date it repeats on.
    pub until_date: Option<String>,
    pub date_was_guessed: bool,
    pub meridiem_was_guessed: bool,
}

/// An answer of `commitment_parse@v1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitmentParseOutput {
    pub items: Vec<CommitmentParseItem>,
    /// What the model did not read as an appointment.
    pub leftover: String,
}

fn text_of(value: &Value, key: &str) -> Option<String> {
    value.get(key)?.as_str().map(str::to_owned)
}

/// `Some(None)` for `null`, `None` for a missing key or another type.
fn optional_text_of(value: &Value, key: &str) -> Option<Option<String>> {
    match value.get(key)? {
        Value::Null => Some(None),
        Value::String(text) => Some(Some(text.clone())),
        _ => None,
    }
}

fn flag_of(value: &Value, key: &str) -> Option<bool> {
    value.get(key)?.as_bool()
}

fn items_of(value: &Value) -> Option<&Vec<Value>> {
    value.get("items")?.as_array()
}

impl TaskParseOutput {
    /// Reads an answer that passed `llm.task_parse.v1`; `None` for anything
    /// else.
    #[must_use]
    pub fn from_value(value: &Value) -> Option<Self> {
        let items = items_of(value)?
            .iter()
            .map(|item| {
                Some(TaskParseItem {
                    title: text_of(item, "title")?,
                    due_date: optional_text_of(item, "dueDate")?,
                    due_time: optional_text_of(item, "dueTime")?,
                    date_was_guessed: flag_of(item, "dateWasGuessed")?,
                    meridiem_was_guessed: flag_of(item, "meridiemWasGuessed")?,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            items,
            leftover: text_of(value, "leftover")?,
        })
    }
}

impl CommitmentParseOutput {
    /// Reads an answer that passed `llm.commitment_parse.v1`; `None` for
    /// anything else.
    #[must_use]
    pub fn from_value(value: &Value) -> Option<Self> {
        let items = items_of(value)?
            .iter()
            .map(|item| {
                let weekly_days = match item.get("weeklyDays")? {
                    Value::Null => None,
                    Value::Array(days) => Some(
                        days.iter()
                            .map(|day| Weekday::parse(day.as_str()?))
                            .collect::<Option<Vec<_>>>()?,
                    ),
                    _ => return None,
                };
                Some(CommitmentParseItem {
                    title: text_of(item, "title")?,
                    date: text_of(item, "date")?,
                    start_time: optional_text_of(item, "startTime")?,
                    end_time: optional_text_of(item, "endTime")?,
                    end_date: optional_text_of(item, "endDate")?,
                    weekly_days,
                    until_date: optional_text_of(item, "untilDate")?,
                    date_was_guessed: flag_of(item, "dateWasGuessed")?,
                    meridiem_was_guessed: flag_of(item, "meridiemWasGuessed")?,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            items,
            leftover: text_of(value, "leftover")?,
        })
    }
}

// ── Drafts ────────────────────────────────────────────────────────────────

/// When a task draft is due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskDue {
    /// At this instant (a time was read).
    At(Instant),
    /// All day on this date (only a date was read; D31). An all-day due is
    /// a date of the owner's zone when the task is made.
    AllDay(CalendarDate),
}

/// What a task draft says about how it was read, in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TaskDraftNote {
    /// No day was written, or only a vague one.
    DateAssumed,
    /// A bare hour from 7 to 11 was read as morning.
    MeridiemAssumed,
    /// The deadline was not a real date or time, or lay more than a day back
    /// or more than two years ahead, so the draft has none.
    DueDropped,
}

impl TaskDraftNote {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            TaskDraftNote::DateAssumed => "date_assumed",
            TaskDraftNote::MeridiemAssumed => "meridiem_assumed",
            TaskDraftNote::DueDropped => "due_dropped",
        }
    }
}

/// A task the person may add.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskDraft {
    /// 1 to 200 characters.
    pub title: String,
    pub due: Option<TaskDue>,
    pub notes: Vec<TaskDraftNote>,
}

/// What a task capture offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskCapture {
    /// At most ten, in the order of the note.
    pub drafts: Vec<TaskDraft>,
    /// What was not read as a to-do; at most 3,000 characters, empty when
    /// everything was.
    pub leftover: String,
}

/// What an appointment draft says about how it was read, in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CommitmentDraftNote {
    /// No end was written: it lasts an hour.
    DurationDefaulted,
    /// It repeats every week (`rrule`).
    RepeatsWeekly,
    /// No day was written, or only a vague one.
    DateAssumed,
    /// A bare hour from 7 to 11 was read as morning.
    MeridiemAssumed,
}

impl CommitmentDraftNote {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            CommitmentDraftNote::DurationDefaulted => "duration_defaulted",
            CommitmentDraftNote::RepeatsWeekly => "repeats_weekly",
            CommitmentDraftNote::DateAssumed => "date_assumed",
            CommitmentDraftNote::MeridiemAssumed => "meridiem_assumed",
        }
    }
}

/// The start and end of an appointment draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DraftTimes {
    pub start_at: Instant,
    pub end_at: Instant,
}

/// An appointment the person may add.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitmentDraft {
    pub title: String,
    /// The zone of the read; the appointment repeats on its wall clock.
    pub time_zone: String,
    /// The local start date (the first listed weekday for a weekly one).
    pub date: CalendarDate,
    /// `FREQ=WEEKLY;BYDAY=…[;UNTIL=YYYYMMDD]`.
    pub rrule: Option<String>,
    /// None when the note gave no time: the person picks one before adding.
    pub times: Option<DraftTimes>,
    pub notes: Vec<CommitmentDraftNote>,
}

/// What an appointment capture offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitmentCapture {
    /// At most ten, in the order of the note.
    pub drafts: Vec<CommitmentDraft>,
    /// What was not read as an appointment, and the items that could not be
    /// offered; at most 3,000 characters.
    pub leftover: String,
}

// ── Conversion ────────────────────────────────────────────────────────────

/// `text` cut to `max` characters, the cut marked with "…".
pub(crate) fn truncate_text(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut cut: String = text.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

fn leftover(parts: &[String]) -> String {
    truncate_text(&parts.join(LEFTOVER_SEPARATOR), MAX_LEFTOVER_LENGTH)
}

fn model_leftover(text: &str) -> Vec<String> {
    let trimmed = trim_js(text);
    if trimmed.is_empty() {
        Vec::new()
    } else {
        vec![trimmed.to_owned()]
    }
}

/// A model's `HH:mm`: 00:00 to 23:59 (24:00 is no start of anything).
fn parse_time(text: &str) -> Option<LocalTime> {
    LocalTime::parse(text).filter(|time| !time.is_end_of_day())
}

/// The deadline of a task item with a date; `None` when it cannot be kept.
fn due_of(
    item: &TaskParseItem,
    date_text: &str,
    context: &DraftContext,
) -> Option<(TaskDue, BTreeSet<TaskDraftNote>)> {
    let date = CalendarDate::parse(date_text)?;
    let time = match &item.due_time {
        Some(text) => Some(parse_time(text)?),
        None => None,
    };
    let mut notes = BTreeSet::new();
    if item.date_was_guessed {
        notes.insert(TaskDraftNote::DateAssumed);
    }
    if time.is_some() && item.meridiem_was_guessed {
        notes.insert(TaskDraftNote::MeridiemAssumed);
    }
    let latest = context.latest();
    // A date-only deadline on the last day is still accepted.
    if let Some(last_day) = latest.and_then(|latest| context.zone.date_of(latest))
        && date > last_day
    {
        return None;
    }
    let due = match time {
        Some(time) => {
            let due = context.instant_of(date, time)?;
            if latest.is_some_and(|latest| due > latest)
                || context.earliest().is_some_and(|earliest| due < earliest)
            {
                return None;
            }
            TaskDue::At(due)
        }
        // D31: from yesterday on, as an appointment's date (the reference's
        // 23:59 that day against now − 24 h agrees, but in the last minute
        // of a day).
        None => {
            if date < context.today()?.checked_add_days(-1)? {
                return None;
            }
            TaskDue::AllDay(date)
        }
    };
    Some((due, notes))
}

fn task_draft(item: &TaskParseItem, context: &DraftContext) -> Option<TaskDraft> {
    let title = trim_js(&item.title);
    if title.is_empty() {
        return None;
    }
    let title = truncate_text(title, MAX_DRAFT_TITLE_LENGTH);
    let Some(date_text) = &item.due_date else {
        // A time without a day breaks the prompt's rule: keep the task, say
        // the deadline was dropped.
        let notes = if item.due_time.is_some() {
            vec![TaskDraftNote::DueDropped]
        } else {
            Vec::new()
        };
        return Some(TaskDraft {
            title,
            due: None,
            notes,
        });
    };
    Some(match due_of(item, date_text, context) {
        Some((due, notes)) => TaskDraft {
            title,
            due: Some(due),
            notes: notes.into_iter().collect(),
        },
        None => TaskDraft {
            title,
            due: None,
            notes: vec![TaskDraftNote::DueDropped],
        },
    })
}

/// Task drafts from a `task_parse@v1` answer. Every to-do with a title
/// stays a draft, in order: a deadline that cannot be kept is removed
/// (`due_dropped`). An item with a blank title only adds its date and time to
/// the leftover.
#[must_use]
pub fn task_drafts(output: &TaskParseOutput, context: &DraftContext) -> TaskCapture {
    let mut drafts = Vec::new();
    let mut parts = model_leftover(&output.leftover);
    for item in &output.items {
        if let Some(draft) = task_draft(item, context) {
            drafts.push(draft);
            continue;
        }
        let when: Vec<&str> = [item.due_date.as_deref(), item.due_time.as_deref()]
            .into_iter()
            .flatten()
            .collect();
        if !when.is_empty() {
            parts.push(format!("({})", when.join(" ")));
        }
    }
    TaskCapture {
        drafts,
        leftover: leftover(&parts),
    }
}

/// An item as the leftover shows it: its title and the model's date and
/// time, no instant.
fn dropped_text(item: &CommitmentParseItem) -> String {
    let when: Vec<&str> = [Some(item.date.as_str()), item.start_time.as_deref()]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect();
    let title = trim_js(&item.title);
    if when.is_empty() {
        title.to_owned()
    } else if title.is_empty() {
        format!("({})", when.join(" "))
    } else {
        format!("{title} ({})", when.join(" "))
    }
}

fn compact(date: CalendarDate) -> String {
    date.to_string().replace('-', "")
}

fn commitment_draft(item: &CommitmentParseItem, context: &DraftContext) -> Option<CommitmentDraft> {
    let title = trim_js(&item.title);
    // JavaScript's length, as the reference counts here.
    if title.is_empty() || utf16_len(title) > MAX_DRAFT_TITLE_LENGTH {
        return None;
    }
    let today = context.today()?;
    let latest = context.latest();
    let mut notes = Vec::new();
    let mut date = CalendarDate::parse(&item.date)?;
    let mut rrule = None;
    if let Some(days) = item.weekly_days.as_ref().filter(|days| !days.is_empty()) {
        let days: BTreeSet<Weekday> = days.iter().copied().collect();
        // The first occurrence is the start: forward to the first listed day.
        for _ in 0..7 {
            if days.contains(&Weekday::of(date)) {
                break;
            }
            date = date.checked_add_days(1)?;
        }
        let codes: Vec<&str> = days.iter().map(|day| day.code()).collect();
        let mut rule = format!("FREQ=WEEKLY;BYDAY={}", codes.join(","));
        if let Some(until_text) = &item.until_date {
            let until = CalendarDate::parse(until_text)?;
            if until < date {
                return None;
            }
            rule.push_str(";UNTIL=");
            rule.push_str(&compact(until));
        }
        rrule = Some(rule);
        notes.push(CommitmentDraftNote::RepeatsWeekly);
    }
    if item.date_was_guessed {
        notes.push(CommitmentDraftNote::DateAssumed);
    }
    if date < today.checked_add_days(-1)? {
        return None;
    }
    if let Some(last_day) = latest.and_then(|latest| context.zone.date_of(latest))
        && date > last_day
    {
        return None;
    }
    let draft = |times, notes| CommitmentDraft {
        title: title.to_owned(),
        time_zone: context.time_zone.clone(),
        date,
        rrule: rrule.clone(),
        times,
        notes,
    };
    let Some(start_text) = &item.start_time else {
        // No time in the note: the person picks one before adding it.
        return Some(draft(None, notes));
    };
    let start_at = context.instant_of(date, parse_time(start_text)?)?;
    let end_at = match &item.end_time {
        None => {
            notes.insert(0, CommitmentDraftNote::DurationDefaulted);
            start_at.checked_add_ms(DEFAULT_DURATION_MS)?
        }
        Some(end_text) => {
            let end_date = match &item.end_date {
                Some(text) => CalendarDate::parse(text)?,
                None => date,
            };
            context.instant_of(end_date, parse_time(end_text)?)?
        }
    };
    if item.meridiem_was_guessed {
        notes.push(CommitmentDraftNote::MeridiemAssumed);
    }
    if end_at <= start_at
        || context
            .earliest()
            .is_some_and(|earliest| start_at < earliest)
        || latest.is_some_and(|latest| start_at > latest)
    {
        return None;
    }
    // The bounds the create call holds it to.
    check_create_bounds(start_at, end_at, rrule.as_deref(), context.now).ok()?;
    Some(draft(Some(DraftTimes { start_at, end_at }), notes))
}

/// Appointment drafts from a `commitment_parse@v1` answer, in order. An
/// item that cannot be offered (not a real date or time, an end not after
/// the start, a start more than a day back or more than two years ahead, a
/// repeat that ends before it starts, a rule or interval the create call
/// refuses, a blank title) goes to the leftover as "title (date time)".
#[must_use]
pub fn commitment_drafts(
    output: &CommitmentParseOutput,
    context: &DraftContext,
) -> CommitmentCapture {
    let mut drafts = Vec::new();
    let mut parts = model_leftover(&output.leftover);
    for item in &output.items {
        match commitment_draft(item, context) {
            Some(draft) => drafts.push(draft),
            None => {
                let text = dropped_text(item);
                if !text.is_empty() {
                    parts.push(text);
                }
            }
        }
    }
    CommitmentCapture {
        drafts,
        leftover: leftover(&parts),
    }
}
