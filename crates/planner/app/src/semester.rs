//! Terms and their timetables (DECISIONS D38, PHASE4-PLAN §2.2, task A17).
//!
//! A fork addition with no counterpart in the contract or the reference. A
//! term (학기) is a run of days, both ends included; live terms do not
//! overlap. A class is an appointment of kind `class` that names its term.
//! A row of the term's timetable is a class with a weekly rule,
//! `FREQ=WEEKLY;BYDAY=<days>;UNTIL=<the term's last day>`, whose first
//! occurrence is the first of its days on or after the term's first day, at
//! the row's wall-clock time in the appointment's zone (the zone of the
//! available hours when the row was made, and kept after). `UNTIL` in its
//! date form ends the rule with the term's last day on that wall clock, so a
//! clock change inside the term moves no class.
//!
//! Only this module writes the time and the rule of a timetable class: the
//! timetable ([`put_timetable`]) and the term's dates ([`update_term`]). The
//! appointment use-cases may rename a class or change its place and course
//! key, and make single (make-up) classes and exams, but never give a class
//! a rule. Exceptions for single days (no class on a holiday) do not exist
//! (DECISIONS D40): that time stays blocked.
//!
//! A write that changes appointments moves the availability version once, in
//! the same transaction ([`availability::bump`]).

use ohmydate_domain::{
    CalendarDate, Commitment, CommitmentKind, CommitmentSource, DomainError, Id, Instant,
    LocalTime, Term, ValidationIssue, Version, normalize_term_title, validate_commitment_location,
    validate_commitment_title, validate_course_key, validate_term_dates,
};
use ohmydate_recurrence::{MAX_LOOKBACK_MS, Rule};
use ohmydate_store::{StoreError, commitments as rows, terms as term_rows};

use crate::local::OwnerZone;
use crate::{AppError, Unit, availability};

/// Most rows one timetable has.
pub const MAX_TIMETABLE_ROWS: usize = 60;

const MINUTE_MS: i64 = 60_000;

const WEEKDAY_CODES: [&str; 7] = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];

/// A new term. Dates are `YYYY-MM-DD`, checked by the core.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TermCreate {
    pub title: String,
    pub start_date: String,
    pub end_date: String,
}

/// A change of a term: an absent field keeps its value.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TermPatch {
    pub title: Option<String>,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
}

/// One row of a timetable as a request writes it: a course on some weekdays
/// at one wall-clock time. A row with `id` changes that class and names its
/// version; a row without makes a class.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimetableRowInput {
    pub id: Option<Id>,
    pub version: Option<Version>,
    /// The course's name: the title of the appointment.
    pub title: String,
    /// ISO weekdays, 1 (Monday) to 7 (Sunday), each once.
    pub weekdays: Vec<u8>,
    /// `HH:MM`, before `end`.
    pub start: String,
    /// `HH:MM`, up to `24:00`.
    pub end: String,
    pub location: Option<String>,
    /// The Cybercampus course key the row was made from.
    pub course_key: Option<String>,
}

/// A row of a timetable: the class, and the weekdays and wall-clock times
/// its rule and first occurrence say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimetableRow {
    pub commitment: Commitment,
    /// ISO weekdays, ascending.
    pub weekdays: Vec<u8>,
    pub start: LocalTime,
    pub end: LocalTime,
}

/// A term and the rows of its timetable, in the order they were made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Timetable {
    pub term: Term,
    pub rows: Vec<TimetableRow>,
}

/// The weekdays and wall-clock times of a class.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ClassTime {
    weekdays: Vec<u8>,
    start: LocalTime,
    end: LocalTime,
}

fn invalid(path: &str, message: &str) -> AppError {
    DomainError::invalid(path, message).into()
}

fn stale(expected: Version, actual: Version) -> AppError {
    DomainError::VersionConflict {
        expected,
        actual: Some(actual),
    }
    .into()
}

fn date(path: &str, text: &str) -> Result<CalendarDate, AppError> {
    CalendarDate::parse(text)
        .ok_or_else(|| invalid(path, "date must be a calendar date YYYY-MM-DD"))
}

fn live(unit: &Unit<'_>, id: &Id) -> Result<Term, AppError> {
    term_rows::get(unit.connection, id)?.ok_or_else(|| DomainError::not_found("term", id).into())
}

/// The zone of the available hours: a new class repeats on its wall clock,
/// as the appointments a capture drafts do.
fn hours_zone(unit: &Unit<'_>) -> Result<(String, OwnerZone), AppError> {
    let name = availability::get(unit)?.time_zone;
    let zone = OwnerZone::named(&name).ok_or(StoreError::Corrupt {
        table: "availability_state",
        column: "time_zone",
    })?;
    Ok((name, zone))
}

/// A term lies within ten years of now on either side: its classes then
/// start no further back than a new appointment may (and reads stay cheap),
/// and their last day has an instant.
fn check_window(
    zone: &OwnerZone,
    start: CalendarDate,
    end: CalendarDate,
    now: Instant,
) -> Result<(), AppError> {
    let first = zone
        .start_of(start)
        .filter(|first| now.epoch_ms() - first.epoch_ms() <= MAX_LOOKBACK_MS);
    if first.is_none() {
        return Err(invalid(
            "/startDate",
            "term starts more than ten years before now",
        ));
    }
    let last = zone
        .end_of(end)
        .filter(|last| last.epoch_ms() - now.epoch_ms() <= MAX_LOOKBACK_MS);
    if last.is_none() {
        return Err(invalid(
            "/endDate",
            "term ends more than ten years after now",
        ));
    }
    Ok(())
}

fn check_no_overlap(
    unit: &Unit<'_>,
    start: CalendarDate,
    end: CalendarDate,
    except: Option<&Id>,
) -> Result<(), AppError> {
    if term_rows::overlapping(unit.connection, start, end, except)?.is_empty() {
        Ok(())
    } else {
        Err(invalid("/startDate", "term overlaps another term"))
    }
}

/// The first occurrence and the rule of a timetable class in a term:
/// `None` when the zone skips the class's start on its first day (a clock
/// change), which would move every later occurrence too.
fn series(
    first_day: CalendarDate,
    last_day: CalendarDate,
    time: &ClassTime,
    time_zone: &str,
) -> Option<(Instant, Instant, String)> {
    let zone = OwnerZone::named(time_zone)?;
    // A term lasts at least a week, so every weekday falls inside it.
    let first = (0..7)
        .filter_map(|offset| first_day.checked_add_days(offset))
        .find(|day| time.weekdays.contains(&day.weekday()))?;
    let start_at = zone.instant_of(first, time.start)?;
    if zone.wall_clock_of(start_at)? != (first, time.start) {
        return None;
    }
    let minutes = i64::from(time.end.minutes()) - i64::from(time.start.minutes());
    let end_at = start_at.checked_add_ms(minutes * MINUTE_MS)?;
    let days = time
        .weekdays
        .iter()
        .map(|day| {
            usize::from(*day)
                .checked_sub(1)
                .and_then(|index| WEEKDAY_CODES.get(index))
                .copied()
        })
        .collect::<Option<Vec<&str>>>()?;
    let rule = format!(
        "FREQ=WEEKLY;BYDAY={};UNTIL={:04}{:02}{:02}",
        days.join(","),
        last_day.year(),
        last_day.month(),
        last_day.day()
    );
    Some((start_at, end_at, rule))
}

fn local_time(minutes: i64) -> Option<LocalTime> {
    if !(0..=24 * 60).contains(&minutes) {
        return None;
    }
    LocalTime::parse(&format!("{:02}:{:02}", minutes / 60, minutes % 60))
}

/// The row a stored timetable class is: its weekdays from the rule, its
/// times from the first occurrence on the appointment's wall clock.
fn row_of(commitment: Commitment) -> Result<TimetableRow, AppError> {
    let corrupt = |column: &'static str| {
        AppError::from(StoreError::Corrupt {
            table: "commitment_event",
            column,
        })
    };
    let zone = OwnerZone::named(&commitment.time_zone).ok_or_else(|| corrupt("time_zone"))?;
    let (day, start) = zone
        .wall_clock_of(commitment.start_at)
        .ok_or_else(|| corrupt("start_at"))?;
    let rule = commitment
        .rrule
        .as_deref()
        .and_then(|text| Rule::parse(text).ok())
        .ok_or_else(|| corrupt("rrule"))?;
    let mut weekdays: Vec<u8> = rule
        .by_day
        .iter()
        .filter_map(|weekday| u8::try_from(*weekday).ok())
        .collect();
    if weekdays.is_empty() {
        weekdays.push(day.weekday());
    }
    weekdays.sort_unstable();
    weekdays.dedup();
    let length = (commitment.end_at.epoch_ms() - commitment.start_at.epoch_ms()) / MINUTE_MS;
    let end = local_time(i64::from(start.minutes()) + length).ok_or_else(|| corrupt("end_at"))?;
    Ok(TimetableRow {
        commitment,
        weekdays,
        start,
        end,
    })
}

fn time_of(row: &TimetableRow) -> ClassTime {
    ClassTime {
        weekdays: row.weekdays.clone(),
        start: row.start,
        end: row.end,
    }
}

/// Moves the pointers of a refusal under `/rows/<index>`.
fn at_row(index: usize, error: DomainError) -> AppError {
    match error {
        DomainError::ValidationFailed(issues) => DomainError::ValidationFailed(
            issues
                .into_iter()
                .map(|issue| {
                    ValidationIssue::new(format!("/rows/{index}{}", issue.path), issue.message)
                })
                .collect(),
        )
        .into(),
        other => other.into(),
    }
}

/// Checks one row on its own (422 under `/rows/<index>/…`).
fn parse_row(index: usize, row: &TimetableRowInput) -> Result<ClassTime, AppError> {
    let path = |field: &str| format!("/rows/{index}/{field}");
    match (&row.id, row.version) {
        (Some(_), None) => {
            return Err(invalid(
                &path("version"),
                "a row with an id names its version",
            ));
        }
        (None, Some(_)) => return Err(invalid(&path("version"), "a new row has no version")),
        _ => {}
    }
    validate_commitment_title(&row.title).map_err(|error| at_row(index, error))?;
    let mut weekdays = row.weekdays.clone();
    weekdays.sort_unstable();
    weekdays.dedup();
    if weekdays.is_empty()
        || weekdays.len() != row.weekdays.len()
        || weekdays.iter().any(|day| !(1..=7).contains(day))
    {
        return Err(invalid(
            &path("weekdays"),
            "weekdays must be different days from 1 (Monday) to 7 (Sunday)",
        ));
    }
    let start = LocalTime::parse(&row.start)
        .filter(|start| !start.is_end_of_day())
        .ok_or_else(|| invalid(&path("start"), "start must be a time HH:MM"))?;
    let end = LocalTime::parse(&row.end)
        .ok_or_else(|| invalid(&path("end"), "end must be a time HH:MM"))?;
    if end <= start {
        return Err(invalid(&path("end"), "end must be after start"));
    }
    if let Some(location) = &row.location {
        validate_commitment_location(location).map_err(|error| at_row(index, error))?;
    }
    if let Some(key) = &row.course_key {
        validate_course_key(key).map_err(|error| at_row(index, error))?;
    }
    Ok(ClassTime {
        weekdays,
        start,
        end,
    })
}

/// Every live term, by first day.
pub fn terms(unit: &Unit<'_>) -> Result<Vec<Term>, AppError> {
    Ok(term_rows::list(unit.connection)?)
}

/// A live term (404 `term`).
pub fn term(unit: &Unit<'_>, id: &Id) -> Result<Term, AppError> {
    live(unit, id)
}

/// Creates a term.
///
/// Refused with 422: a title that is blank or longer than 40 characters
/// after trimming (`/title`), a date that is no calendar date
/// (`/startDate`, `/endDate`), a term shorter than 7 or longer than 200 days
/// (`/endDate`), one that starts more than ten years before now or ends more
/// than ten years after (`/startDate`, `/endDate`), and one that shares a day
/// with a live term (`/startDate`).
pub fn create_term(unit: &Unit<'_>, input: &TermCreate) -> Result<Term, AppError> {
    let title = normalize_term_title(&input.title)?;
    let start_date = date("/startDate", &input.start_date)?;
    let end_date = date("/endDate", &input.end_date)?;
    validate_term_dates(start_date, end_date)?;
    let now = unit.clock.now();
    check_window(&hours_zone(unit)?.1, start_date, end_date, now)?;
    check_no_overlap(unit, start_date, end_date, None)?;
    let term = Term {
        id: unit.ids.next_id(),
        title,
        start_date,
        end_date,
        version: Version::INITIAL,
        created_at: now,
        updated_at: now,
    };
    term_rows::insert(unit.connection, &term)?;
    Ok(term)
}

/// Changes a term when `expected` is its version: the fields' own shape
/// (422), no such term (404), a stale version (412), then the days after
/// merging (422, as [`create_term`]; the term does not overlap itself).
///
/// When the days change, every class of the timetable is rewritten in the
/// same transaction: its first occurrence moves to the first of its days on
/// or after the new first day, its rule ends with the new last day, and each
/// class that changed is a new version; the availability version moves once.
/// A class's time its zone skips on the new first day refuses the change
/// (422 `/startDate`). Make-up classes and exams keep their dates. Every
/// accepted patch is a new version of the term.
pub fn update_term(
    unit: &Unit<'_>,
    id: &Id,
    patch: &TermPatch,
    expected: Version,
) -> Result<Term, AppError> {
    let title = patch
        .title
        .as_deref()
        .map(normalize_term_title)
        .transpose()?;
    let start = patch
        .start_date
        .as_deref()
        .map(|text| date("/startDate", text))
        .transpose()?;
    let end = patch
        .end_date
        .as_deref()
        .map(|text| date("/endDate", text))
        .transpose()?;
    let current = live(unit, id)?;
    if current.version != expected {
        return Err(stale(expected, current.version));
    }
    let start_date = start.unwrap_or(current.start_date);
    let end_date = end.unwrap_or(current.end_date);
    validate_term_dates(start_date, end_date)?;
    let now = unit.clock.now();

    let mut rewritten = Vec::new();
    if start_date != current.start_date || end_date != current.end_date {
        check_window(&hours_zone(unit)?.1, start_date, end_date, now)?;
        check_no_overlap(unit, start_date, end_date, Some(id))?;
        for class in rows::of_term(unit.connection, id)? {
            if !class.is_timetable_class() {
                continue;
            }
            let row = row_of(class)?;
            let (start_at, end_at, rule) = series(
                start_date,
                end_date,
                &time_of(&row),
                &row.commitment.time_zone,
            )
            .ok_or_else(|| {
                invalid(
                    "/startDate",
                    "a class time does not exist on its first day in its time zone",
                )
            })?;
            let next = Commitment {
                start_at,
                end_at,
                rrule: Some(rule),
                ..row.commitment.clone()
            };
            if next != row.commitment {
                rewritten.push(Commitment {
                    version: row.commitment.version.next(),
                    updated_at: now,
                    ..next
                });
            }
        }
    }

    let updated = Term {
        title: title.unwrap_or(current.title),
        start_date,
        end_date,
        version: expected.next(),
        updated_at: now,
        ..current
    };
    term_rows::update(unit.connection, &updated)?;
    for class in &rewritten {
        rows::update(unit.connection, class)?;
    }
    if !rewritten.is_empty() {
        availability::bump(unit)?;
    }
    Ok(updated)
}

/// Deletes a term when `expected` is its version (404, then 412), and with it
/// every class and exam of the term, each as its next version. The
/// availability version moves when one was deleted.
pub fn delete_term(unit: &Unit<'_>, id: &Id, expected: Version) -> Result<(), AppError> {
    let current = live(unit, id)?;
    if current.version != expected {
        return Err(stale(expected, current.version));
    }
    let now = unit.clock.now();
    let owned = rows::of_term(unit.connection, id)?;
    for commitment in &owned {
        rows::soft_delete(unit.connection, commitment, now)?;
    }
    term_rows::soft_delete(unit.connection, &current, now)?;
    if !owned.is_empty() {
        availability::bump(unit)?;
    }
    Ok(())
}

/// A live term's timetable (404 `term`): its classes with a rule, in the
/// order they were made.
pub fn timetable(unit: &Unit<'_>, term_id: &Id) -> Result<Timetable, AppError> {
    let term = live(unit, term_id)?;
    let rows = rows::of_term(unit.connection, term_id)?
        .into_iter()
        .filter(Commitment::is_timetable_class)
        .map(row_of)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Timetable { term, rows })
}

/// Every live class and exam of a live term (404 `term`), timetable rows,
/// make-up classes and exams alike, in the order they were made.
pub fn term_commitments(unit: &Unit<'_>, term_id: &Id) -> Result<Vec<Commitment>, AppError> {
    live(unit, term_id)?;
    Ok(rows::of_term(unit.connection, term_id)?)
}

enum Write {
    Insert(Commitment),
    Update(Commitment),
    Delete(Commitment),
}

/// Replaces a term's timetable in one go when `expected` is the term's
/// version: a row with an id changes that class (when it named the class's
/// version), a row without one makes a class, and a class of the timetable
/// no row names is deleted.
///
/// The answers, in order: the rows on their own (422 under
/// `/rows/<index>/…`; more than 60 rows under `/rows`, an id named twice
/// under `/rows/<index>/id`); no such term (404 `term`); a stale term version
/// (412); an id that is not a class of this timetable (404 `commitment`) or
/// names a stale version (412); a class time its zone skips on its first day
/// (422 `/rows/<index>/start`). All of that is decided before anything is
/// written, and nothing is written on a refusal.
///
/// A new class repeats in the zone of the available hours; a changed one
/// keeps its zone. A row that changes nothing keeps its class's version.
/// Every accepted request is a new version of the term; the availability
/// version moves once when a class changed. The answer is the timetable as
/// it is now.
pub fn put_timetable(
    unit: &Unit<'_>,
    term_id: &Id,
    rows_in: &[TimetableRowInput],
    expected: Version,
) -> Result<Timetable, AppError> {
    if rows_in.len() > MAX_TIMETABLE_ROWS {
        return Err(invalid("/rows", "a timetable has at most 60 rows"));
    }
    let mut times = Vec::with_capacity(rows_in.len());
    for (index, row) in rows_in.iter().enumerate() {
        times.push(parse_row(index, row)?);
        if let Some(id) = &row.id
            && rows_in
                .iter()
                .take(index)
                .any(|other| other.id.as_ref() == Some(id))
        {
            return Err(invalid(
                &format!("/rows/{index}/id"),
                "a row is named twice",
            ));
        }
    }
    let term = live(unit, term_id)?;
    if term.version != expected {
        return Err(stale(expected, term.version));
    }
    let stored: Vec<Commitment> = rows::of_term(unit.connection, term_id)?
        .into_iter()
        .filter(Commitment::is_timetable_class)
        .collect();
    let mut named: Vec<Option<&Commitment>> = Vec::with_capacity(rows_in.len());
    for row in rows_in {
        let current = match (&row.id, row.version) {
            (Some(id), Some(version)) => {
                let current = stored
                    .iter()
                    .find(|class| &class.id == id)
                    .ok_or_else(|| DomainError::not_found("commitment", id))?;
                if current.version != version {
                    return Err(stale(version, current.version));
                }
                Some(current)
            }
            _ => None,
        };
        named.push(current);
    }

    let now = unit.clock.now();
    let (hours_zone, _) = hours_zone(unit)?;
    let mut writes = Vec::new();
    for (index, ((row, time), current)) in rows_in.iter().zip(&times).zip(&named).enumerate() {
        let time_zone = current.map_or(hours_zone.as_str(), |class| class.time_zone.as_str());
        let (start_at, end_at, rule) = series(term.start_date, term.end_date, time, time_zone)
            .ok_or_else(|| {
                invalid(
                    &format!("/rows/{index}/start"),
                    "the class time does not exist on its first day in its time zone",
                )
            })?;
        match current {
            Some(current) => {
                let next = Commitment {
                    title: row.title.clone(),
                    start_at,
                    end_at,
                    rrule: Some(rule),
                    course_key: row.course_key.clone(),
                    location: row.location.clone(),
                    ..(*current).clone()
                };
                if next != **current {
                    writes.push(Write::Update(Commitment {
                        version: current.version.next(),
                        updated_at: now,
                        ..next
                    }));
                }
            }
            None => writes.push(Write::Insert(Commitment {
                id: unit.ids.next_id(),
                title: row.title.clone(),
                start_at,
                end_at,
                time_zone: time_zone.to_owned(),
                rrule: Some(rule),
                source: CommitmentSource::Manual,
                external: None,
                kind: CommitmentKind::Class,
                term_id: Some(term.id.clone()),
                course_key: row.course_key.clone(),
                location: row.location.clone(),
                version: Version::INITIAL,
                created_at: now,
                updated_at: now,
            })),
        }
    }
    for class in &stored {
        if !rows_in.iter().any(|row| row.id.as_ref() == Some(&class.id)) {
            writes.push(Write::Delete(class.clone()));
        }
    }

    for write in &writes {
        match write {
            Write::Insert(class) => rows::insert(unit.connection, class)?,
            Write::Update(class) => rows::update(unit.connection, class)?,
            Write::Delete(class) => rows::soft_delete(unit.connection, class, now)?,
        }
    }
    term_rows::update(
        unit.connection,
        &Term {
            version: term.version.next(),
            updated_at: now,
            ..term.clone()
        },
    )?;
    if !writes.is_empty() {
        availability::bump(unit)?;
    }
    timetable(unit, term_id)
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::ProblemCode;

    use super::*;
    use crate::commitments::{self, CommitmentCreate, CommitmentPatch, WindowQuery};
    use crate::plans::tests::{
        HORIZON, Seed, count, create_plan, domain, new_app, overlaps, paths, put_hours, read, run,
        seed_task,
    };
    use crate::testing::{TestApp, id};

    fn v(value: u32) -> Version {
        Version::new(value).unwrap()
    }

    fn at(text: &str) -> Instant {
        Instant::parse_rfc3339(text).unwrap()
    }

    fn time(text: &str) -> LocalTime {
        LocalTime::parse(text).unwrap()
    }

    fn input(title: &str, start: &str, end: &str) -> TermCreate {
        TermCreate {
            title: title.into(),
            start_date: start.into(),
            end_date: end.into(),
        }
    }

    fn make_term(test: &TestApp, start: &str, end: &str) -> Term {
        run(test, |unit| create_term(unit, &input("학기", start, end))).unwrap()
    }

    fn row(title: &str, weekdays: &[u8], start: &str, end: &str) -> TimetableRowInput {
        TimetableRowInput {
            id: None,
            version: None,
            title: title.into(),
            weekdays: weekdays.to_vec(),
            start: start.into(),
            end: end.into(),
            location: None,
            course_key: None,
        }
    }

    /// A stored row sent back unchanged.
    fn keep(row: &TimetableRow) -> TimetableRowInput {
        TimetableRowInput {
            id: Some(row.commitment.id.clone()),
            version: Some(row.commitment.version),
            title: row.commitment.title.clone(),
            weekdays: row.weekdays.clone(),
            start: row.start.to_string(),
            end: row.end.to_string(),
            location: row.commitment.location.clone(),
            course_key: row.commitment.course_key.clone(),
        }
    }

    fn put(
        test: &TestApp,
        term: &Term,
        rows: &[TimetableRowInput],
        expected: u32,
    ) -> Result<Timetable, AppError> {
        run(test, |unit| {
            put_timetable(unit, &term.id, rows, v(expected))
        })
    }

    fn table(test: &TestApp, term: &Term) -> Timetable {
        read(test, |unit| timetable(unit, &term.id))
    }

    fn availability_version(test: &TestApp) -> u32 {
        read(test, availability::version).get()
    }

    fn code<T: std::fmt::Debug>(result: Result<T, AppError>) -> ProblemCode {
        domain(&result.unwrap_err()).code()
    }

    /// The starts of an appointment's occurrences in `[from, to)`.
    fn starts(test: &TestApp, id: &Id, from: &str, to: &str) -> Vec<Instant> {
        let page = read(test, |unit| {
            commitments::list(
                unit,
                &WindowQuery {
                    from: from.into(),
                    to: to.into(),
                    cursor: None,
                    limit: Some(100),
                },
            )
        });
        page.items
            .into_iter()
            .find(|item| &item.commitment.id == id)
            .map(|item| {
                item.occurrences
                    .iter()
                    .map(|occurrence| Instant::from_epoch_ms(occurrence.start_ms).unwrap())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn single(kind: CommitmentKind, term: Option<&Id>) -> CommitmentCreate {
        CommitmentCreate {
            title: "보강".into(),
            start_at: "2026-10-10T01:00:00Z".into(),
            end_at: "2026-10-10T02:30:00Z".into(),
            time_zone: "Asia/Seoul".into(),
            rrule: None,
            source: None,
            kind: Some(kind),
            term_id: term.cloned(),
            course_key: None,
            location: None,
        }
    }

    fn live_commitments(test: &TestApp) -> i64 {
        test.app
            .store()
            .read(|connection| {
                connection.query_row(
                    "SELECT count(*) FROM commitment_event WHERE deleted_at IS NULL",
                    [],
                    |row| row.get(0),
                )
            })
            .unwrap()
    }

    // ------------------------------------------------------------ terms

    #[test]
    fn terms_are_made_listed_renamed_and_deleted() {
        let test = TestApp::new();
        let fall = run(&test, |unit| {
            create_term(unit, &input("  2026년 2학기 ", "2026-09-01", "2026-12-18"))
        })
        .unwrap();
        assert_eq!(fall.title, "2026년 2학기", "trimmed");
        assert_eq!(fall.version, v(1));
        assert_eq!(fall.days(), 109);
        let spring = run(&test, |unit| {
            create_term(unit, &input("2027년 1학기", "2027-03-02", "2027-06-18"))
        })
        .unwrap();
        assert_eq!(read(&test, terms), vec![fall.clone(), spring.clone()]);
        assert_eq!(read(&test, |unit| term(unit, &spring.id)), spring);

        let patch = TermPatch {
            title: Some("가을 학기".into()),
            ..TermPatch::default()
        };
        let renamed = run(&test, |unit| update_term(unit, &fall.id, &patch, v(1))).unwrap();
        assert_eq!(
            renamed,
            Term {
                title: "가을 학기".into(),
                version: v(2),
                updated_at: renamed.updated_at,
                ..fall.clone()
            }
        );
        assert!(renamed.updated_at > fall.updated_at);
        // An empty patch is a new version too.
        let touched = run(&test, |unit| {
            update_term(unit, &fall.id, &TermPatch::default(), v(2))
        })
        .unwrap();
        assert_eq!(touched.version, v(3));

        run(&test, |unit| delete_term(unit, &fall.id, v(3))).unwrap();
        assert_eq!(read(&test, terms), vec![spring]);
        let gone = test.app.read(|unit| term(unit, &fall.id)).unwrap_err();
        assert!(
            matches!(
                domain(&gone),
                DomainError::NotFound {
                    resource: "term",
                    ..
                }
            ),
            "{gone:?}"
        );
        assert_eq!(
            code(run(&test, |unit| delete_term(unit, &fall.id, v(4)))),
            ProblemCode::NotFound
        );
        assert_eq!(
            code(run(&test, |unit| update_term(
                unit,
                &fall.id,
                &TermPatch::default(),
                v(4)
            ))),
            ProblemCode::NotFound
        );
        // Terms without classes never moved the availability version.
        assert_eq!(availability_version(&test), 1);
    }

    #[test]
    fn a_term_is_checked_field_by_field_and_before_it_is_looked_up() {
        let test = TestApp::new();
        let long = "가".repeat(41);
        for (refused, path) in [
            (input(" ", "2026-09-01", "2026-12-18"), "/title"),
            (input(&long, "2026-09-01", "2026-12-18"), "/title"),
            (input("t", "2026-9-01", "2026-12-18"), "/startDate"),
            (input("t", "2026-02-30", "2026-06-18"), "/startDate"),
            (input("t", "2026-09-01", "2026-12-32"), "/endDate"),
            // Six days, 201 days, backwards.
            (input("t", "2026-09-01", "2026-09-06"), "/endDate"),
            (input("t", "2026-09-01", "2027-03-20"), "/endDate"),
            (input("t", "2026-12-18", "2026-09-01"), "/endDate"),
            // More than ten years from now (2026-11-13) on either side.
            (input("t", "2016-01-04", "2016-03-04"), "/startDate"),
            (input("t", "2036-12-01", "2036-12-24"), "/endDate"),
        ] {
            let error = run(&test, |unit| create_term(unit, &refused)).unwrap_err();
            assert_eq!(paths(&error), [path], "{refused:?}");
        }
        assert!(read(&test, terms).is_empty());

        // A patch is judged on its own before the term is looked up.
        let missing = id(0xee);
        for (patch, path) in [
            (
                TermPatch {
                    title: Some(String::new()),
                    ..TermPatch::default()
                },
                "/title",
            ),
            (
                TermPatch {
                    start_date: Some("x".into()),
                    ..TermPatch::default()
                },
                "/startDate",
            ),
            (
                TermPatch {
                    end_date: Some("2026-13-01".into()),
                    ..TermPatch::default()
                },
                "/endDate",
            ),
        ] {
            let error = run(&test, |unit| update_term(unit, &missing, &patch, v(1))).unwrap_err();
            assert_eq!(paths(&error), [path]);
        }
        // Then missing, then stale, then the merged days.
        let fall = make_term(&test, "2026-09-01", "2026-12-18");
        let short = TermPatch {
            end_date: Some("2026-09-03".into()),
            ..TermPatch::default()
        };
        assert_eq!(
            code(run(&test, |unit| update_term(unit, &missing, &short, v(1)))),
            ProblemCode::NotFound
        );
        assert_eq!(
            code(run(&test, |unit| update_term(unit, &fall.id, &short, v(2)))),
            ProblemCode::VersionConflict
        );
        let error = run(&test, |unit| update_term(unit, &fall.id, &short, v(1))).unwrap_err();
        assert_eq!(paths(&error), ["/endDate"]);
        assert_eq!(
            code(run(&test, |unit| delete_term(unit, &fall.id, v(2)))),
            ProblemCode::VersionConflict
        );
        assert_eq!(read(&test, |unit| term(unit, &fall.id)), fall);
    }

    #[test]
    fn terms_share_no_day_until_one_is_deleted() {
        let test = TestApp::new();
        let fall = make_term(&test, "2026-09-01", "2026-12-18");
        // Its last day, its first day, inside it, around it.
        for (start, end) in [
            ("2026-12-18", "2027-02-20"),
            ("2026-06-01", "2026-09-01"),
            ("2026-10-01", "2026-10-31"),
            ("2026-08-01", "2027-01-31"),
        ] {
            let error = run(&test, |unit| create_term(unit, &input("t", start, end))).unwrap_err();
            assert_eq!(paths(&error), ["/startDate"], "{start}..{end}");
            assert!(
                matches!(domain(&error), DomainError::ValidationFailed(issues)
                    if issues[0].message == "term overlaps another term")
            );
        }
        // The next day is free.
        let winter = make_term(&test, "2026-12-19", "2027-02-20");
        // A change into another term is refused; the term's own days are not
        // another term.
        let into_fall = TermPatch {
            start_date: Some("2026-12-18".into()),
            ..TermPatch::default()
        };
        let error = run(&test, |unit| {
            update_term(unit, &winter.id, &into_fall, v(1))
        })
        .unwrap_err();
        assert_eq!(paths(&error), ["/startDate"]);
        let shorter = TermPatch {
            end_date: Some("2027-02-13".into()),
            ..TermPatch::default()
        };
        run(&test, |unit| update_term(unit, &winter.id, &shorter, v(1))).unwrap();
        // A deleted term frees its days.
        run(&test, |unit| delete_term(unit, &fall.id, v(1))).unwrap();
        make_term(&test, "2026-10-01", "2026-12-18");
        assert_eq!(read(&test, terms).len(), 2);
    }

    // ------------------------------------------------------------ timetable

    #[test]
    fn a_row_repeats_weekly_from_its_first_day_in_the_term_to_the_last_in_seoul() {
        let test = TestApp::new();
        // Tuesday 1 September to Friday 18 December.
        let fall = make_term(&test, "2026-09-01", "2026-12-18");
        let written = put(
            &test,
            &fall,
            &[
                TimetableRowInput {
                    location: Some("K관 301호".into()),
                    course_key: Some("A202631099990101".into()),
                    ..row("자료구조", &[3, 1], "09:00", "10:15")
                },
                row("확률과통계", &[5], "23:00", "23:50"),
            ],
            1,
        )
        .unwrap();
        assert_eq!(written.term.version, v(2));
        assert_eq!(written, table(&test, &fall));
        let [lecture, late] = written.rows.as_slice() else {
            panic!("two rows: {written:?}");
        };
        // The term starts on a Tuesday: the first Monday or Wednesday is the
        // 2nd, 09:00 in Seoul.
        let class = &lecture.commitment;
        assert_eq!(class.start_at, at("2026-09-02T00:00:00Z"));
        assert_eq!(class.end_at, at("2026-09-02T01:15:00Z"));
        assert_eq!(
            class.rrule.as_deref(),
            Some("FREQ=WEEKLY;BYDAY=MO,WE;UNTIL=20261218")
        );
        assert_eq!(class.time_zone, "Asia/Seoul", "the zone of the hours");
        assert_eq!(class.kind, CommitmentKind::Class);
        assert_eq!(class.term_id.as_ref(), Some(&fall.id));
        assert_eq!(class.source, CommitmentSource::Manual);
        assert_eq!(class.location.as_deref(), Some("K관 301호"));
        assert_eq!(class.course_key.as_deref(), Some("A202631099990101"));
        assert_eq!(class.version, v(1));
        assert_eq!(
            (lecture.weekdays.as_slice(), lecture.start, lecture.end),
            (&[1, 3][..], time("09:00"), time("10:15"))
        );
        let lectures = starts(
            &test,
            &class.id,
            "2026-08-31T00:00:00Z",
            "2027-01-31T00:00:00Z",
        );
        assert_eq!(lectures.len(), 31, "15 Mondays and 16 Wednesdays");
        assert_eq!(lectures.first(), Some(&at("2026-09-02T00:00:00Z")));
        assert_eq!(lectures[1], at("2026-09-07T00:00:00Z"));
        assert_eq!(lectures.last(), Some(&at("2026-12-16T00:00:00Z")));
        // A Friday class at 23:00 happens on the term's last day too: the
        // rule ends with that day on the class's own wall clock.
        let fridays = starts(
            &test,
            &late.commitment.id,
            "2026-08-31T00:00:00Z",
            "2027-01-31T00:00:00Z",
        );
        assert_eq!(fridays.first(), Some(&at("2026-09-04T14:00:00Z")));
        assert_eq!(fridays.last(), Some(&at("2026-12-18T14:00:00Z")));
        assert_eq!(fridays.len(), 16);
        assert_eq!(availability_version(&test), 2, "one move for the timetable");
    }

    #[test]
    fn a_clock_change_inside_the_term_keeps_the_wall_clock_and_the_last_day_in_new_york() {
        let test = TestApp::new();
        put_hours(&test, "America/New_York");
        // Tuesday 1 September to Thursday 17 December 2026; the clocks go
        // back on 1 November.
        let fall = make_term(&test, "2026-09-01", "2026-12-17");
        let written = put(
            &test,
            &fall,
            &[row("Algorithms", &[2, 4], "09:00", "10:15")],
            1,
        )
        .unwrap();
        let class = &written.rows[0].commitment;
        assert_eq!(class.time_zone, "America/New_York");
        assert_eq!(class.start_at, at("2026-09-01T13:00:00Z"));
        assert_eq!(
            class.rrule.as_deref(),
            Some("FREQ=WEEKLY;BYDAY=TU,TH;UNTIL=20261217")
        );
        let fall_starts = starts(
            &test,
            &class.id,
            "2026-08-31T00:00:00Z",
            "2027-01-31T00:00:00Z",
        );
        assert_eq!(fall_starts.len(), 32);
        assert!(fall_starts.contains(&at("2026-10-29T13:00:00Z")), "EDT");
        assert!(fall_starts.contains(&at("2026-11-03T14:00:00Z")), "EST");
        assert_eq!(fall_starts.last(), Some(&at("2026-12-17T14:00:00Z")));
        // The row reads back as it was written, though its last occurrence is
        // on the other side of the change.
        let read_back = &table(&test, &fall).rows[0];
        assert_eq!(
            (
                read_back.weekdays.as_slice(),
                read_back.start,
                read_back.end
            ),
            (&[2, 4][..], time("09:00"), time("10:15"))
        );

        // Monday 25 January to Monday 10 May 2027; the clocks go forward on
        // 14 March.
        let spring = make_term(&test, "2027-01-25", "2027-05-10");
        let written = put(&test, &spring, &[row("Seminar", &[1], "18:00", "19:15")], 1).unwrap();
        let class = &written.rows[0].commitment;
        let spring_starts = starts(
            &test,
            &class.id,
            "2027-01-01T00:00:00Z",
            "2027-06-30T00:00:00Z",
        );
        assert_eq!(spring_starts.len(), 16);
        assert_eq!(spring_starts.first(), Some(&at("2027-01-25T23:00:00Z")));
        assert!(spring_starts.contains(&at("2027-03-08T23:00:00Z")), "EST");
        assert!(spring_starts.contains(&at("2027-03-15T22:00:00Z")), "EDT");
        assert_eq!(spring_starts.last(), Some(&at("2027-05-10T22:00:00Z")));
        assert_eq!(
            class.end_at.epoch_ms() - class.start_at.epoch_ms(),
            75 * 60_000
        );
    }

    #[test]
    fn a_class_time_its_zone_skips_on_the_first_day_is_refused() {
        let test = TestApp::new();
        put_hours(&test, "America/New_York");
        // Sunday 14 March 2027: 02:00 → 03:00 in New York.
        let spring = make_term(&test, "2027-03-14", "2027-04-30");
        let error = put(
            &test,
            &spring,
            &[
                row("Brunch club", &[6], "10:00", "11:00"),
                row("Night lab", &[7], "02:30", "03:30"),
            ],
            1,
        )
        .unwrap_err();
        assert_eq!(paths(&error), ["/rows/1/start"]);
        assert!(table(&test, &spring).rows.is_empty());
        assert_eq!(read(&test, |unit| term(unit, &spring.id)).version, v(1));
        // An hour later exists.
        put(
            &test,
            &spring,
            &[row("Night lab", &[7], "03:30", "04:30")],
            1,
        )
        .unwrap();
    }

    #[test]
    fn a_timetable_changes_makes_and_deletes_rows_in_one_go() {
        let test = TestApp::new();
        let fall = make_term(&test, "2026-09-01", "2026-12-18");
        let first = put(
            &test,
            &fall,
            &[
                TimetableRowInput {
                    location: Some("K관 301호".into()),
                    ..row("A", &[1, 3], "09:00", "10:15")
                },
                row("B", &[2], "13:00", "14:15"),
                row("D", &[5], "10:00", "11:00"),
            ],
            1,
        )
        .unwrap();
        let after_first = availability_version(&test);
        let [a, b, d] = first.rows.as_slice() else {
            panic!("three rows");
        };
        let second = put(
            &test,
            &fall,
            &[
                keep(a),
                TimetableRowInput {
                    start: "13:30".into(),
                    end: "14:45".into(),
                    ..keep(b)
                },
                row("C", &[4], "15:00", "16:15"),
            ],
            2,
        )
        .unwrap();
        assert_eq!(second.term.version, v(3));
        let [a2, b2, c2] = second.rows.as_slice() else {
            panic!("three rows: {second:?}");
        };
        assert_eq!(a2, a, "an unchanged row keeps its version and time");
        assert_eq!(b2.commitment.version, v(2));
        assert_eq!(b2.commitment.start_at, at("2026-09-01T04:30:00Z"));
        assert_eq!((b2.start, b2.end), (time("13:30"), time("14:45")));
        assert_eq!(b2.commitment.created_at, b.commitment.created_at);
        assert_eq!(c2.commitment.title, "C");
        assert_eq!(c2.commitment.start_at, at("2026-09-03T06:00:00Z"));
        // D is gone, from the term and from every read.
        let owned = read(&test, |unit| term_commitments(unit, &fall.id));
        assert!(owned.iter().all(|class| class.id != d.commitment.id));
        assert!(
            starts(
                &test,
                &d.commitment.id,
                "2026-08-31T00:00:00Z",
                "2027-01-31T00:00:00Z"
            )
            .is_empty()
        );
        assert_eq!(availability_version(&test), after_first + 1);

        // Sending it all back unchanged is a new term version and nothing
        // else.
        let rows: Vec<TimetableRowInput> = second.rows.iter().map(keep).collect();
        let third = put(&test, &fall, &rows, 3).unwrap();
        assert_eq!(third.term.version, v(4));
        assert_eq!(third.rows, second.rows);
        assert_eq!(availability_version(&test), after_first + 1);

        // An empty timetable deletes every row.
        let emptied = put(&test, &fall, &[], 4).unwrap();
        assert!(emptied.rows.is_empty());
        assert_eq!(availability_version(&test), after_first + 2);
    }

    #[test]
    fn a_refused_timetable_writes_nothing() {
        let test = TestApp::new();
        let fall = make_term(&test, "2026-09-01", "2026-12-18");
        let other = make_term(&test, "2027-03-02", "2027-06-18");
        let first = put(
            &test,
            &fall,
            &[
                row("A", &[1], "09:00", "10:15"),
                row("B", &[2], "13:00", "14:15"),
            ],
            1,
        )
        .unwrap();
        let elsewhere = put(&test, &other, &[row("E", &[3], "09:00", "10:00")], 1).unwrap();
        let makeup = run(&test, |unit| {
            commitments::create(unit, &single(CommitmentKind::Class, Some(&fall.id)))
        })
        .unwrap();
        let (a, b) = (&first.rows[0], &first.rows[1]);
        let availability_before = availability_version(&test);
        let rows_before = count(&test, "commitment_event");

        let change_a = TimetableRowInput {
            start: "10:00".into(),
            end: "11:15".into(),
            ..keep(a)
        };
        let new_row = row("C", &[4], "15:00", "16:15");
        let named = |id: &Id| TimetableRowInput {
            id: Some(id.clone()),
            version: Some(v(1)),
            ..row("X", &[5], "09:00", "10:00")
        };
        let attempts: [(Vec<TimetableRowInput>, u32, ProblemCode); 6] = [
            // A stale row after a change and a new row.
            (
                vec![
                    change_a.clone(),
                    new_row.clone(),
                    TimetableRowInput {
                        version: Some(v(7)),
                        ..keep(b)
                    },
                ],
                2,
                ProblemCode::VersionConflict,
            ),
            // An id that is no row of this timetable: missing, another term's
            // class, a make-up class of this term.
            (
                vec![change_a.clone(), new_row.clone(), named(&id(0xee))],
                2,
                ProblemCode::NotFound,
            ),
            (
                vec![
                    change_a.clone(),
                    new_row.clone(),
                    named(&elsewhere.rows[0].commitment.id),
                ],
                2,
                ProblemCode::NotFound,
            ),
            (
                vec![change_a.clone(), new_row.clone(), named(&makeup.id)],
                2,
                ProblemCode::NotFound,
            ),
            // A row refused on its own, last.
            (
                vec![
                    change_a.clone(),
                    new_row.clone(),
                    TimetableRowInput {
                        weekdays: Vec::new(),
                        ..row("Y", &[1], "09:00", "10:00")
                    },
                ],
                2,
                ProblemCode::ValidationFailed,
            ),
            // A stale term.
            (vec![change_a, new_row], 1, ProblemCode::VersionConflict),
        ];
        for (rows, expected, problem) in attempts {
            assert_eq!(
                code(put(&test, &fall, &rows, expected)),
                problem,
                "{rows:?}"
            );
        }
        assert_eq!(table(&test, &fall), first);
        assert_eq!(availability_version(&test), availability_before);
        assert_eq!(count(&test, "commitment_event"), rows_before);
        assert_eq!(
            read(&test, |unit| term_commitments(unit, &fall.id)).len(),
            3,
            "two rows and the make-up class"
        );
        // A term that is not there.
        let missing = Term {
            id: id(0xee),
            ..fall.clone()
        };
        assert_eq!(code(put(&test, &missing, &[], 1)), ProblemCode::NotFound);
    }

    #[test]
    fn rows_are_checked_under_their_pointer_before_the_term_is_read() {
        let test = TestApp::new();
        let fall = make_term(&test, "2026-09-01", "2026-12-18");
        let ok = row("자료구조", &[1], "09:00", "10:15");
        let with = |change: &dyn Fn(&mut TimetableRowInput)| {
            let mut bad = ok.clone();
            change(&mut bad);
            bad
        };
        for (bad, field) in [
            (with(&|row| row.title = String::new()), "title"),
            (with(&|row| row.title = "x".repeat(201)), "title"),
            (with(&|row| row.weekdays = Vec::new()), "weekdays"),
            (with(&|row| row.weekdays = vec![0]), "weekdays"),
            (with(&|row| row.weekdays = vec![8]), "weekdays"),
            (with(&|row| row.weekdays = vec![2, 2]), "weekdays"),
            (with(&|row| row.start = "9:00".into()), "start"),
            (
                with(&|row| {
                    row.start = "24:00".into();
                    row.end = "24:00".into();
                }),
                "start",
            ),
            (with(&|row| row.end = "25:00".into()), "end"),
            (with(&|row| row.end = "09:00".into()), "end"),
            (with(&|row| row.end = "08:00".into()), "end"),
            (with(&|row| row.location = Some(" ".into())), "location"),
            (
                with(&|row| row.location = Some("가".repeat(61))),
                "location",
            ),
            (
                with(&|row| row.course_key = Some("A 1".into())),
                "courseKey",
            ),
            (with(&|row| row.id = Some(id(0xee))), "version"),
            (with(&|row| row.version = Some(v(1))), "version"),
        ] {
            let path = format!("/rows/1/{field}");
            // For a missing term too: the rows come first.
            for term_id in [&fall.id, &id(0xee)] {
                let error = run(&test, |unit| {
                    put_timetable(unit, term_id, &[ok.clone(), bad.clone()], v(1))
                })
                .unwrap_err();
                assert_eq!(paths(&error), [path.as_str()], "{bad:?}");
            }
        }
        let first = put(&test, &fall, std::slice::from_ref(&ok), 1).unwrap();
        // An id named twice.
        let twice = [keep(&first.rows[0]), keep(&first.rows[0])];
        assert_eq!(
            paths(&put(&test, &fall, &twice, 2).unwrap_err()),
            ["/rows/1/id"]
        );
        // Sixty rows at most.
        let many = vec![row("x", &[1], "09:00", "10:00"); MAX_TIMETABLE_ROWS + 1];
        assert_eq!(paths(&put(&test, &fall, &many, 2).unwrap_err()), ["/rows"]);
        let most = vec![row("x", &[1], "09:00", "10:00"); MAX_TIMETABLE_ROWS];
        assert_eq!(put(&test, &fall, &most, 2).unwrap().rows.len(), 60);
        // A class may run until midnight.
        let late = put(&test, &fall, &[row("Late", &[6], "22:00", "24:00")], 3).unwrap();
        let class = &late.rows[0];
        assert_eq!(class.end, LocalTime::END_OF_DAY);
        assert_eq!(
            class.commitment.end_at.epoch_ms() - class.commitment.start_at.epoch_ms(),
            120 * 60_000
        );
    }

    #[test]
    fn new_term_days_move_each_class_to_its_first_day_and_last_day() {
        let test = TestApp::new();
        let fall = make_term(&test, "2026-09-01", "2026-12-18");
        let written = put(
            &test,
            &fall,
            &[
                row("A", &[1, 3], "09:00", "10:15"),
                row("B", &[5], "15:00", "16:00"),
            ],
            1,
        )
        .unwrap();
        let makeup = run(&test, |unit| {
            commitments::create(unit, &single(CommitmentKind::Class, Some(&fall.id)))
        })
        .unwrap();
        let exam = run(&test, |unit| {
            commitments::create(unit, &single(CommitmentKind::Exam, Some(&fall.id)))
        })
        .unwrap();
        let before = availability_version(&test);

        // A new title moves no class.
        let rename = TermPatch {
            title: Some("가을".into()),
            ..TermPatch::default()
        };
        run(&test, |unit| update_term(unit, &fall.id, &rename, v(2))).unwrap();
        assert_eq!(table(&test, &fall).rows, written.rows);
        assert_eq!(availability_version(&test), before);

        // Monday 7 September to Wednesday 16 December.
        let days = TermPatch {
            start_date: Some("2026-09-07".into()),
            end_date: Some("2026-12-16".into()),
            ..TermPatch::default()
        };
        let moved = run(&test, |unit| update_term(unit, &fall.id, &days, v(3))).unwrap();
        assert_eq!(moved.version, v(4));
        let rows = table(&test, &fall).rows;
        let [a, b] = rows.as_slice() else {
            panic!("two rows");
        };
        assert_eq!(a.commitment.start_at, at("2026-09-07T00:00:00Z"));
        assert_eq!(a.commitment.end_at, at("2026-09-07T01:15:00Z"));
        assert_eq!(
            a.commitment.rrule.as_deref(),
            Some("FREQ=WEEKLY;BYDAY=MO,WE;UNTIL=20261216")
        );
        assert_eq!(b.commitment.start_at, at("2026-09-11T06:00:00Z"));
        assert_eq!(
            b.commitment.rrule.as_deref(),
            Some("FREQ=WEEKLY;BYDAY=FR;UNTIL=20261216")
        );
        for (now, then) in [(a, &written.rows[0]), (b, &written.rows[1])] {
            assert_eq!(now.commitment.version, v(2));
            assert_eq!(
                (&now.weekdays, now.start, now.end),
                (&then.weekdays, then.start, then.end)
            );
            assert_eq!(now.commitment.title, then.commitment.title);
        }
        let fridays = starts(
            &test,
            &b.commitment.id,
            "2026-08-31T00:00:00Z",
            "2027-01-31T00:00:00Z",
        );
        assert_eq!(fridays.first(), Some(&at("2026-09-11T06:00:00Z")));
        assert_eq!(fridays.last(), Some(&at("2026-12-11T06:00:00Z")));
        assert_eq!(availability_version(&test), before + 1, "once for the term");
        // The make-up class and the exam keep their day.
        let owned = read(&test, |unit| term_commitments(unit, &fall.id));
        assert!(owned.contains(&makeup));
        assert!(owned.contains(&exam));

        // A new last day alone keeps every first occurrence.
        let end_only = TermPatch {
            end_date: Some("2026-12-18".into()),
            ..TermPatch::default()
        };
        run(&test, |unit| update_term(unit, &fall.id, &end_only, v(4))).unwrap();
        let rows = table(&test, &fall).rows;
        assert_eq!(rows[0].commitment.start_at, a.commitment.start_at);
        assert_eq!(
            rows[0].commitment.rrule.as_deref(),
            Some("FREQ=WEEKLY;BYDAY=MO,WE;UNTIL=20261218")
        );
        assert_eq!(rows[0].commitment.version, v(3));
    }

    #[test]
    fn a_term_change_its_classes_cannot_follow_writes_nothing() {
        let test = TestApp::new();
        put_hours(&test, "America/New_York");
        let spring = make_term(&test, "2027-03-01", "2027-05-31");
        let written = put(
            &test,
            &spring,
            &[row("Night lab", &[7], "02:30", "03:30")],
            1,
        )
        .unwrap();
        let before = availability_version(&test);
        // From Sunday 14 March the class's first day has no 02:30.
        let days = TermPatch {
            start_date: Some("2027-03-14".into()),
            ..TermPatch::default()
        };
        let error = run(&test, |unit| update_term(unit, &spring.id, &days, v(2))).unwrap_err();
        assert_eq!(paths(&error), ["/startDate"]);
        assert_eq!(table(&test, &spring), written);
        assert_eq!(availability_version(&test), before);
    }

    #[test]
    fn deleting_a_term_deletes_its_classes_and_exams_and_nothing_else() {
        let test = TestApp::new();
        let fall = make_term(&test, "2026-09-01", "2026-12-18");
        put(
            &test,
            &fall,
            &[
                row("A", &[1], "09:00", "10:15"),
                row("B", &[2], "09:00", "10:15"),
            ],
            1,
        )
        .unwrap();
        for input in [
            single(CommitmentKind::Class, Some(&fall.id)),
            single(CommitmentKind::Exam, Some(&fall.id)),
            single(CommitmentKind::Exam, None),
            single(CommitmentKind::Appointment, None),
        ] {
            run(&test, |unit| commitments::create(unit, &input)).unwrap();
        }
        assert_eq!(live_commitments(&test), 6);
        let before = availability_version(&test);
        run(&test, |unit| delete_term(unit, &fall.id, v(2))).unwrap();
        assert_eq!(
            live_commitments(&test),
            2,
            "the loose exam and the appointment"
        );
        assert_eq!(availability_version(&test), before + 1);
        assert_eq!(
            code(test.app.read(|unit| term_commitments(unit, &fall.id))),
            ProblemCode::NotFound
        );
        assert_eq!(
            code(test.app.read(|unit| timetable(unit, &fall.id))),
            ProblemCode::NotFound
        );
        // A term without classes moves no availability version.
        let empty = make_term(&test, "2027-03-02", "2027-06-18");
        run(&test, |unit| delete_term(unit, &empty.id, v(1))).unwrap();
        assert_eq!(availability_version(&test), before + 1);
    }

    // ------------------------------------------------------------ appointment use-cases

    #[test]
    fn the_appointment_use_cases_make_single_classes_and_exams() {
        let test = TestApp::new();
        let fall = make_term(&test, "2026-09-01", "2026-12-18");
        let weekly = |kind| CommitmentCreate {
            rrule: Some("FREQ=WEEKLY;BYDAY=MO".into()),
            ..single(kind, Some(&fall.id))
        };
        for (refused, path) in [
            (single(CommitmentKind::Class, None), "/termId"),
            (weekly(CommitmentKind::Class), "/rrule"),
            (weekly(CommitmentKind::Exam), "/rrule"),
            (
                single(CommitmentKind::Appointment, Some(&fall.id)),
                "/termId",
            ),
            (
                CommitmentCreate {
                    course_key: Some("A2026".into()),
                    ..single(CommitmentKind::Appointment, None)
                },
                "/courseKey",
            ),
            (
                CommitmentCreate {
                    location: Some(" ".into()),
                    ..single(CommitmentKind::Exam, None)
                },
                "/location",
            ),
            (
                CommitmentCreate {
                    course_key: Some("A 2026".into()),
                    ..single(CommitmentKind::Exam, None)
                },
                "/courseKey",
            ),
        ] {
            let error = run(&test, |unit| commitments::create(unit, &refused)).unwrap_err();
            assert_eq!(paths(&error), [path], "{refused:?}");
        }
        let missing = run(&test, |unit| {
            commitments::create(unit, &single(CommitmentKind::Class, Some(&id(0xee))))
        })
        .unwrap_err();
        assert!(matches!(
            domain(&missing),
            DomainError::NotFound {
                resource: "term",
                ..
            }
        ));
        assert_eq!(availability_version(&test), 1, "nothing was written");

        let makeup = run(&test, |unit| {
            commitments::create(
                unit,
                &CommitmentCreate {
                    course_key: Some("A202631099990101".into()),
                    location: Some("K관 301호".into()),
                    ..single(CommitmentKind::Class, Some(&fall.id))
                },
            )
        })
        .unwrap();
        assert_eq!(makeup.kind, CommitmentKind::Class);
        assert_eq!(makeup.term_id.as_ref(), Some(&fall.id));
        assert_eq!(makeup.course_key.as_deref(), Some("A202631099990101"));
        assert_eq!(makeup.location.as_deref(), Some("K관 301호"));
        assert!(!makeup.is_timetable_class());
        // Not a row of the timetable, but the term's.
        assert!(table(&test, &fall).rows.is_empty());
        assert_eq!(
            read(&test, |unit| term_commitments(unit, &fall.id)),
            std::slice::from_ref(&makeup)
        );
        let loose_exam = run(&test, |unit| {
            commitments::create(unit, &single(CommitmentKind::Exam, None))
        })
        .unwrap();
        assert_eq!(loose_exam.term_id, None);
        let placed = run(&test, |unit| {
            commitments::create(
                unit,
                &CommitmentCreate {
                    location: Some("치과".into()),
                    ..single(CommitmentKind::Appointment, None)
                },
            )
        })
        .unwrap();
        assert_eq!(placed.kind, CommitmentKind::Appointment);
        // Without a kind it is an appointment, as before.
        let plain = run(&test, |unit| {
            commitments::create(
                unit,
                &CommitmentCreate {
                    kind: None,
                    ..single(CommitmentKind::Class, None)
                },
            )
        })
        .unwrap();
        assert_eq!(plain.kind, CommitmentKind::Appointment);

        // A single class becomes an appointment only without its term and
        // course key.
        let to_appointment = CommitmentPatch {
            kind: Some(CommitmentKind::Appointment),
            ..CommitmentPatch::default()
        };
        let error = run(&test, |unit| {
            commitments::update(unit, &makeup.id, &to_appointment, makeup.version)
        })
        .unwrap_err();
        assert_eq!(paths(&error), ["/termId"]);
        let cleared = run(&test, |unit| {
            commitments::update(
                unit,
                &makeup.id,
                &CommitmentPatch {
                    term_id: Some(None),
                    course_key: Some(None),
                    ..to_appointment.clone()
                },
                makeup.version,
            )
        })
        .unwrap();
        assert_eq!(
            (cleared.kind, cleared.term_id, cleared.course_key),
            (CommitmentKind::Appointment, None, None)
        );
        assert_eq!(cleared.location.as_deref(), Some("K관 301호"));
        // An appointment with a rule becomes neither a class nor an exam.
        let seminar = run(&test, |unit| {
            commitments::create(
                unit,
                &CommitmentCreate {
                    rrule: Some("FREQ=WEEKLY;BYDAY=TU".into()),
                    ..single(CommitmentKind::Appointment, None)
                },
            )
        })
        .unwrap();
        for patch in [
            CommitmentPatch {
                kind: Some(CommitmentKind::Class),
                term_id: Some(Some(fall.id.clone())),
                ..CommitmentPatch::default()
            },
            CommitmentPatch {
                kind: Some(CommitmentKind::Exam),
                ..CommitmentPatch::default()
            },
        ] {
            let error = run(&test, |unit| {
                commitments::update(unit, &seminar.id, &patch, seminar.version)
            })
            .unwrap_err();
            assert_eq!(paths(&error), ["/rrule"]);
        }
        // A term the patch names must be there.
        let to_missing = CommitmentPatch {
            kind: Some(CommitmentKind::Exam),
            term_id: Some(Some(id(0xee))),
            ..CommitmentPatch::default()
        };
        assert_eq!(
            code(run(&test, |unit| {
                commitments::update(unit, &placed.id, &to_missing, placed.version)
            })),
            ProblemCode::NotFound
        );
        let to_fall = CommitmentPatch {
            term_id: Some(Some(fall.id.clone())),
            ..to_missing
        };
        let exam = run(&test, |unit| {
            commitments::update(unit, &placed.id, &to_fall, placed.version)
        })
        .unwrap();
        assert_eq!(exam.kind, CommitmentKind::Exam);
        assert_eq!(exam.term_id.as_ref(), Some(&fall.id));
    }

    #[test]
    fn a_timetable_class_keeps_its_time_and_rule_against_the_appointment_use_cases() {
        let test = TestApp::new();
        let fall = make_term(&test, "2026-09-01", "2026-12-18");
        let written = put(&test, &fall, &[row("A", &[1, 3], "09:00", "10:15")], 1).unwrap();
        let class = written.rows[0].commitment.clone();
        for (patch, path) in [
            (
                CommitmentPatch {
                    start_at: Some("2026-09-02T00:30:00Z".into()),
                    ..CommitmentPatch::default()
                },
                "/startAt",
            ),
            (
                CommitmentPatch {
                    end_at: Some("2026-09-02T02:00:00Z".into()),
                    ..CommitmentPatch::default()
                },
                "/endAt",
            ),
            (
                CommitmentPatch {
                    time_zone: Some("Europe/Berlin".into()),
                    ..CommitmentPatch::default()
                },
                "/timeZone",
            ),
            (
                CommitmentPatch {
                    rrule: Some(None),
                    ..CommitmentPatch::default()
                },
                "/rrule",
            ),
            (
                CommitmentPatch {
                    rrule: Some(Some("FREQ=WEEKLY;BYDAY=MO".into())),
                    ..CommitmentPatch::default()
                },
                "/rrule",
            ),
            (
                CommitmentPatch {
                    kind: Some(CommitmentKind::Exam),
                    ..CommitmentPatch::default()
                },
                "/kind",
            ),
            (
                CommitmentPatch {
                    term_id: Some(None),
                    ..CommitmentPatch::default()
                },
                "/termId",
            ),
        ] {
            let error = run(&test, |unit| {
                commitments::update(unit, &class.id, &patch, class.version)
            })
            .unwrap_err();
            assert_eq!(paths(&error), [path], "{patch:?}");
            assert!(
                matches!(domain(&error), DomainError::ValidationFailed(issues)
                    if issues[0].message == "a timetable class changes through its term's timetable")
            );
        }
        assert_eq!(table(&test, &fall), written);
        let before = availability_version(&test);
        // Its title, place and course key may change, and naming what it
        // already has is no change of its time.
        let renamed = run(&test, |unit| {
            commitments::update(
                unit,
                &class.id,
                &CommitmentPatch {
                    title: Some("A (영강)".into()),
                    start_at: Some(class.start_at.to_rfc3339()),
                    kind: Some(CommitmentKind::Class),
                    term_id: Some(Some(fall.id.clone())),
                    location: Some(Some("J관 201호".into())),
                    course_key: Some(Some("A202631099990101".into())),
                    ..CommitmentPatch::default()
                },
                class.version,
            )
        })
        .unwrap();
        assert_eq!(renamed.version, v(2));
        assert_eq!(availability_version(&test), before + 1);
        let row = &table(&test, &fall).rows[0];
        assert_eq!(row.commitment, renamed);
        assert_eq!(
            (row.weekdays.as_slice(), row.start, row.end),
            (&[1, 3][..], time("09:00"), time("10:15"))
        );
        // The timetable sees the new version; deleting the class through the
        // appointment use-case removes the row.
        run(&test, |unit| commitments::delete(unit, &class.id, v(2))).unwrap();
        assert!(table(&test, &fall).rows.is_empty());
    }

    // ------------------------------------------------------------ planning

    /// The occurrences of every class in the plans' test horizon.
    fn class_times(test: &TestApp, rows: &[TimetableRow]) -> Vec<(Instant, Instant)> {
        let page = read(test, |unit| {
            commitments::list(
                unit,
                &WindowQuery {
                    from: HORIZON.0.into(),
                    to: HORIZON.1.into(),
                    cursor: None,
                    limit: Some(100),
                },
            )
        });
        page.items
            .iter()
            .filter(|item| {
                rows.iter()
                    .any(|row| row.commitment.id == item.commitment.id)
            })
            .flat_map(|item| {
                item.occurrences.iter().map(|occurrence| {
                    (
                        Instant::from_epoch_ms(occurrence.start_ms).unwrap(),
                        Instant::from_epoch_ms(occurrence.end_ms).unwrap(),
                    )
                })
            })
            .collect()
    }

    #[test]
    fn a_plan_leaves_the_timetable_free() {
        // The plans' test horizon is Wednesday 11 to Friday 13 November in
        // Seoul, every day open 09:00–18:00.
        let rows = [
            row("A", &[3, 4, 5], "09:00", "12:00"),
            row("B", &[3, 4, 5], "13:00", "16:00"),
        ];
        let with_classes = new_app();
        put_hours(&with_classes, "Asia/Seoul");
        let fall = make_term(&with_classes, "2026-09-01", "2026-12-18");
        let written = put(&with_classes, &fall, &rows, 1).unwrap();
        let classes = class_times(&with_classes, &written.rows);
        assert_eq!(classes.len(), 6, "two classes on three days");
        let task = seed_task(
            &with_classes,
            Seed {
                estimate: Some((120, 120)),
                ..Seed::default()
            },
        );
        let view = create_plan(&with_classes, &[&task]);
        assert!(!view.candidates.is_empty());
        for candidate in &view.candidates {
            assert!(!candidate.blocks.is_empty());
            for block in &candidate.blocks {
                for (start, end) in &classes {
                    assert!(
                        !overlaps(block, *start, *end),
                        "{block:?} overlaps a class {start}–{end}"
                    );
                }
            }
        }

        // Without the timetable the same request uses those hours.
        let without = new_app();
        put_hours(&without, "Asia/Seoul");
        let task = seed_task(
            &without,
            Seed {
                estimate: Some((120, 120)),
                ..Seed::default()
            },
        );
        let view = create_plan(&without, &[&task]);
        assert!(view.candidates.iter().any(|candidate| {
            candidate.blocks.iter().any(|block| {
                classes
                    .iter()
                    .any(|(start, end)| overlaps(block, *start, *end))
            })
        }));
    }
}
