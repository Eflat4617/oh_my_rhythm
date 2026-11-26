//! iCalendar (`.ics`) export of the calendar (#191) for third-party calendar
//! apps: every todo not done yet (every open planner task with a due) and the
//! open eClass deadlines the calendar shows; while the `planner` extension is
//! on, also the appointments and the approved blocks ahead (DECISIONS D6).
//! Notice dates are left out; they are found by heuristics and can be
//! wrong. The file goes where the user chose and leaves Rhythm's control.
#[cfg(feature = "app")]
use crate::{archive::sync::with_store as locked, AppState};
use crate::{
    extensions,
    planner::error::PlannerError,
    storage::{calendar::CalendarTodo, cybercampus::CybercampusTask, Store},
};
use chrono::{DateTime, Duration, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use ohmydate_app::commitments::{self, WindowQuery};
use ohmydate_app::{tasks as planner_tasks, AppError, Unit};
use ohmydate_domain::{BlockStatus, Instant, TaskStatus};
use serde::Serialize;
use std::{collections::HashMap, fmt::Write as _};

/// UIDs stay the same across exports, so a calendar that re-imports the file
/// can update its events instead of adding copies. A todo's UID carries its
/// task id, which schema 44 gave every todo once.
const UID_DOMAIN: &str = "io.github.eflat4617.ohmyrhythm";

/// How far ahead the planner's part reaches: the longest window an
/// appointment expands over (SERVER-SPEC §5.17).
const PLANNER_WINDOW_MS: i64 = 366 * 24 * 60 * 60_000;
/// Most appointment occurrences and blocks one file holds together; the
/// earliest are kept.
const MAX_PLANNER_EVENTS: usize = 2_000;
/// Appointments read per page. A page may expand to 2,000 occurrences at
/// most; one appointment a page makes that the appointment's own limit.
const COMMITMENTS_PER_PAGE: u32 = 1;
/// Blocks read per page (the most a block list page may hold).
const BLOCKS_PER_PAGE: u32 = 500;

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct CalendarExport {
    pub todos: usize,
    pub deadlines: usize,
    /// Appointment occurrences; 0 while the `planner` extension is off.
    pub commitments: usize,
    /// Approved blocks; 0 while the `planner` extension is off.
    pub blocks: usize,
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn calendar_export(
    state: tauri::State<'_, AppState>,
    destination: String,
) -> Result<CalendarExport, String> {
    let _lease = state.operation_gate.shared().await?;
    if destination.is_empty() {
        return Err("내보낼 파일 위치를 선택해 주세요.".into());
    }
    let (todos, tasks, planner) = locked(&state.store, |s| {
        let tasks = if s.cybercampus_deadlines_shown()? {
            s.cybercampus_tasks()?
        } else {
            Vec::new()
        };
        let planner = planner_events(s, s.planner_now())?;
        Ok((s.calendar_open_todos()?, tasks, planner))
    })?;
    let (text, summary) = ics(
        &todos,
        &tasks,
        planner.as_deref().unwrap_or_default(),
        Utc::now(),
    );
    if summary.todos + summary.deadlines + summary.commitments + summary.blocks == 0 {
        return Err(match planner {
            Some(_) => "내보낼 할 일, 마감, 약속이나 블록이 없습니다.",
            None => "내보낼 할 일이나 마감이 없습니다.",
        }
        .into());
    }
    tokio::fs::write(&destination, text)
        .await
        .map_err(|_| "캘린더 파일을 저장하지 못했습니다. 저장 위치와 권한을 확인해 주세요.")?;
    Ok(summary)
}

/// What an appointment occurrence or an approved block becomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PlannerKind {
    Commitment,
    Block,
}

/// An appointment occurrence or an approved block, as the file writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PlannerEvent {
    start_ms: i64,
    /// Appointments come before blocks that start at the same time.
    kind: PlannerKind,
    /// The UID before `@`.
    uid: String,
    end_ms: i64,
    title: String,
}

/// An instant in the UTC form of RFC 5545 (`20261116T140000Z`).
fn utc(epoch_ms: i64) -> Option<String> {
    DateTime::<Utc>::from_timestamp_millis(epoch_ms)
        .map(|at| at.format("%Y%m%dT%H%M%SZ").to_string())
}

/// The planner's part of the file while its extension is on (`None` while
/// it is off): the occurrences of the appointments and the approved blocks
/// that end after `now` and start within 366 days of it, the earliest
/// 2,000 by start (PHASE3-PLAN §2.9).
fn planner_events(store: &Store, now: Instant) -> Result<Option<Vec<PlannerEvent>>, String> {
    if !store.enabled(extensions::PLANNER)? {
        return Ok(None);
    }
    store
        .planner_read(|unit| planner_events_in(unit, now))
        .map(Some)
        .map_err(|error| {
            let error = PlannerError::from(error);
            if error.code == "validation_failed" {
                "약속의 반복을 펼치지 못했습니다. 약속의 반복 규칙을 확인해 주세요.".into()
            } else {
                error.message
            }
        })
}

fn planner_events_in(unit: &Unit<'_>, now: Instant) -> Result<Vec<PlannerEvent>, AppError> {
    // An appointment window is in whole minutes; what ended in the minute
    // before `now` is filtered out below.
    let from_ms = now.epoch_ms() - now.epoch_ms().rem_euclid(60_000);
    let (Some(from), Some(to)) = (
        Instant::from_epoch_ms(from_ms),
        Instant::from_epoch_ms(from_ms + PLANNER_WINDOW_MS),
    ) else {
        return Ok(Vec::new());
    };
    let ahead = |end_ms: i64| end_ms > now.epoch_ms();
    let mut events = Vec::new();

    // Occurrences in UTC, never RRULEs: a rule would repeat on the importing
    // calendar's idea of the wall clock, which drifts across clock changes.
    let mut query = WindowQuery {
        from: from.to_rfc3339(),
        to: to.to_rfc3339(),
        cursor: None,
        limit: Some(COMMITMENTS_PER_PAGE),
    };
    loop {
        let page = commitments::list(unit, &query)?;
        for listed in &page.items {
            let commitment = &listed.commitment;
            for occurrence in listed.occurrences.iter().filter(|o| ahead(o.end_ms)) {
                // An appointment that happens once keeps one UID across
                // edits; each occurrence of a rule has its own.
                let uid = if commitment.rrule.is_some() {
                    let Some(start) = utc(occurrence.start_ms) else {
                        continue;
                    };
                    format!("commitment-{}-{start}", commitment.id)
                } else {
                    format!("commitment-{}", commitment.id)
                };
                events.push(PlannerEvent {
                    start_ms: occurrence.start_ms,
                    kind: PlannerKind::Commitment,
                    uid,
                    end_ms: occurrence.end_ms,
                    title: commitment.title.clone(),
                });
            }
        }
        match page.next_cursor {
            Some(cursor) => query.cursor = Some(cursor.to_string()),
            None => break,
        }
    }

    // Blocks still to work: planned, of a task neither done nor deleted.
    let mut titles: HashMap<String, Option<String>> = HashMap::new();
    let mut after = None;
    loop {
        let page = ohmydate_store::blocks::list_window(
            unit.connection,
            from,
            to,
            after.as_ref().map(|(start, id)| (*start, id)),
            BLOCKS_PER_PAGE,
        )?;
        for block in &page {
            if block.status != BlockStatus::Planned || !ahead(block.end_at.epoch_ms()) {
                continue;
            }
            let title = match titles.get(block.task_id.as_str()) {
                Some(title) => title.clone(),
                None => {
                    let title = planner_tasks::get(unit, &block.task_id)?
                        .filter(|task| task.status != TaskStatus::Done)
                        .map(|task| task.title);
                    titles.insert(block.task_id.to_string(), title.clone());
                    title
                }
            };
            let Some(title) = title else { continue };
            events.push(PlannerEvent {
                start_ms: block.start_at.epoch_ms(),
                kind: PlannerKind::Block,
                uid: format!("block-{}", block.id),
                end_ms: block.end_at.epoch_ms(),
                title,
            });
        }
        match page.last() {
            Some(last) if page.len() == BLOCKS_PER_PAGE as usize => {
                after = Some((last.start_at, last.id.clone()));
            }
            _ => break,
        }
    }

    events.sort_by(|a, b| (a.start_ms, a.kind, &a.uid).cmp(&(b.start_ms, b.kind, &b.uid)));
    events.truncate(MAX_PLANNER_EVENTS);
    Ok(events)
}

fn kst() -> FixedOffset {
    FixedOffset::east_opt(9 * 3600).expect("valid offset")
}
fn date(value: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()
}
/// An eClass time: `YYYY-MM-DD` (the whole day) or `YYYY-MM-DDTHH:MM`, in Korea.
enum Due {
    Day(NaiveDate),
    At(DateTime<Utc>),
}
fn due(value: &str) -> Option<Due> {
    if value.len() == 10 {
        return date(value).map(Due::Day);
    }
    let local = NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M").ok()?;
    Some(Due::At(
        kst().from_local_datetime(&local).single()?.to_utc(),
    ))
}
/// The last moment a deadline still counts: a dated-only deadline lasts the day.
pub(crate) fn last_moment(value: &str) -> Option<DateTime<Utc>> {
    Some(match due(value)? {
        Due::Day(day) => kst()
            .from_local_datetime(&day.and_hms_opt(23, 59, 59)?)
            .single()?
            .to_utc(),
        Due::At(at) => at,
    })
}
/// The calendar's rule for an open deadline: unsubmitted, with a due time, and
/// that time (or its late window) not yet past.
pub(crate) fn open(task: &CybercampusTask, now: DateTime<Utc>) -> bool {
    let Some(due_at) = &task.due_at else {
        return false;
    };
    task.submitted_at.is_none()
        && last_moment(task.late_due_at.as_ref().unwrap_or(due_at)).is_some_and(|end| end >= now)
}

/// RFC 5545 TEXT escaping.
fn text(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '\\' => escaped.push_str("\\\\"),
            ';' => escaped.push_str("\\;"),
            ',' => escaped.push_str("\\,"),
            '\n' => escaped.push_str("\\n"),
            '\r' => {}
            other => escaped.push(other),
        }
    }
    escaped
}
/// Appends one content line, folded at 75 octets without splitting a UTF-8
/// character, with CRLF endings.
fn line(out: &mut String, content: &str) {
    let mut width = 0;
    for character in content.chars() {
        let size = character.len_utf8();
        if width + size > 75 {
            out.push_str("\r\n ");
            width = 1;
        }
        out.push(character);
        width += size;
    }
    out.push_str("\r\n");
}
fn day_value(day: NaiveDate) -> String {
    day.format("%Y%m%d").to_string()
}
fn all_day(out: &mut String, day: NaiveDate) {
    line(out, &format!("DTSTART;VALUE=DATE:{}", day_value(day)));
    line(
        out,
        &format!("DTEND;VALUE=DATE:{}", day_value(day + Duration::days(1))),
    );
}

/// The `.ics` text for the todos, the open deadlines among `tasks` and the
/// planner's appointment occurrences and blocks.
fn ics(
    todos: &[CalendarTodo],
    tasks: &[CybercampusTask],
    planner: &[PlannerEvent],
    now: DateTime<Utc>,
) -> (String, CalendarExport) {
    let stamp = now.format("%Y%m%dT%H%M%SZ").to_string();
    let mut out = String::new();
    line(&mut out, "BEGIN:VCALENDAR");
    line(&mut out, "VERSION:2.0");
    line(
        &mut out,
        &format!("PRODID:-//Rhythm//Rhythm {}//KO", env!("CARGO_PKG_VERSION")),
    );
    line(&mut out, "CALSCALE:GREGORIAN");
    line(&mut out, "METHOD:PUBLISH");
    line(&mut out, "X-WR-CALNAME:Rhythm");
    let mut summary = CalendarExport {
        todos: 0,
        deadlines: 0,
        commitments: 0,
        blocks: 0,
    };
    for todo in todos.iter().filter(|todo| !todo.done) {
        // Stored values are validated on write; anything else is skipped rather than guessed.
        let Some(day) = date(&todo.day) else { continue };
        let time = match &todo.time {
            Some(time) => match NaiveTime::parse_from_str(time, "%H:%M") {
                Ok(time) => Some(time),
                Err(_) => continue,
            },
            None => None,
        };
        line(&mut out, "BEGIN:VEVENT");
        line(&mut out, &format!("UID:todo-{}@{UID_DOMAIN}", todo.id));
        line(&mut out, &format!("DTSTAMP:{stamp}"));
        match time {
            // Todos keep the local wall-clock time, so the event is floating:
            // the importing calendar shows it at the same clock time.
            Some(time) => line(
                &mut out,
                &format!("DTSTART:{}", day.and_time(time).format("%Y%m%dT%H%M%S")),
            ),
            None => all_day(&mut out, day),
        }
        line(&mut out, &format!("SUMMARY:{}", text(&todo.title)));
        if !todo.memo.is_empty() {
            line(&mut out, &format!("DESCRIPTION:{}", text(&todo.memo)));
        }
        line(&mut out, "END:VEVENT");
        summary.todos += 1;
    }
    for task in tasks.iter().filter(|task| open(task, now)) {
        let Some(when) = task.due_at.as_deref().and_then(due) else {
            continue;
        };
        line(&mut out, "BEGIN:VEVENT");
        line(
            &mut out,
            &format!(
                "UID:eclass-{}-{}-{}@{UID_DOMAIN}",
                text(&task.course_key),
                text(&task.category),
                text(&task.item_id)
            ),
        );
        line(&mut out, &format!("DTSTAMP:{stamp}"));
        match when {
            Due::Day(day) => all_day(&mut out, day),
            Due::At(at) => line(
                &mut out,
                &format!("DTSTART:{}", at.format("%Y%m%dT%H%M%SZ")),
            ),
        }
        line(
            &mut out,
            &format!("SUMMARY:{}", text(&format!("{} 마감", task.title))),
        );
        let mut description = format!("{} · {}", task.course_name, task.label);
        if let Some(late) = &task.late_due_at {
            let _ = write!(description, "\n지각 제출 마감: {}", late.replace('T', " "));
        }
        line(&mut out, &format!("DESCRIPTION:{}", text(&description)));
        line(&mut out, "END:VEVENT");
        summary.deadlines += 1;
    }
    for event in planner {
        let (Some(start), Some(end)) = (utc(event.start_ms), utc(event.end_ms)) else {
            continue;
        };
        line(&mut out, "BEGIN:VEVENT");
        line(&mut out, &format!("UID:{}@{UID_DOMAIN}", event.uid));
        line(&mut out, &format!("DTSTAMP:{stamp}"));
        line(&mut out, &format!("DTSTART:{start}"));
        line(&mut out, &format!("DTEND:{end}"));
        line(&mut out, &format!("SUMMARY:{}", text(&event.title)));
        match event.kind {
            PlannerKind::Commitment => summary.commitments += 1,
            PlannerKind::Block => {
                line(&mut out, "DESCRIPTION:계획한 작업 시간");
                summary.blocks += 1;
            }
        }
        line(&mut out, "END:VEVENT");
    }
    line(&mut out, "END:VCALENDAR");
    (out, summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planner::commands::{
        complete_session, complete_task, create_commitment, delete_commitment, delete_task,
        list_open_tasks, start_session,
    };
    use crate::planner::model::PlannerCommitment;
    use crate::planner::plan_tests::enabled;
    use crate::planner::session_tests::approved;
    use serde_json::{json, Value};

    fn todo(id: &str, day: &str, time: Option<&str>, title: &str) -> CalendarTodo {
        CalendarTodo {
            id: id.into(),
            title: title.into(),
            day: day.into(),
            time: time.map(Into::into),
            memo: String::new(),
            done: false,
            document_id: None,
            reminder_minutes: None,
        }
    }
    fn task(item: &str, due_at: Option<&str>) -> CybercampusTask {
        CybercampusTask {
            course_key: "A1".into(),
            course_name: "자료구조실습".into(),
            category: "report".into(),
            item_id: item.into(),
            label: "과제".into(),
            title: format!("실습 과제 {item}"),
            week: None,
            opens_at: None,
            due_at: due_at.map(Into::into),
            late_due_at: None,
            status: None,
            submitted_at: None,
            pending: false,
            updated_at: "2026-10-20T00:00:00Z".into(),
        }
    }
    // Task ids (UUIDv7) as the calendar now gives them.
    const THREE: &str = "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c03";
    const SEVEN: &str = "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c07";
    const NINE: &str = "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c09";
    fn now() -> DateTime<Utc> {
        "2026-11-16T03:04:05Z".parse().unwrap()
    }
    /// Unfolded content lines, as a reader sees them.
    fn lines(text: &str) -> Vec<String> {
        assert!(text.ends_with("\r\n"));
        text.replace("\r\n ", "")
            .trim_end_matches("\r\n")
            .split("\r\n")
            .map(Into::into)
            .collect()
    }

    #[test]
    fn todos_become_all_day_or_floating_events() {
        let mut memo = todo(SEVEN, "2026-11-10", Some("09:30"), "보고서 제출");
        memo.memo = "학과 사무실, 3층; 서류\n두 장".into();
        let mut done = todo(NINE, "2026-11-11", None, "끝낸 일");
        done.done = true;
        let (text, summary) = ics(
            &[todo(THREE, "2026-12-31", None, "장학금 서류"), memo, done],
            &[],
            &[],
            now(),
        );
        assert_eq!(
            summary,
            CalendarExport {
                todos: 2,
                deadlines: 0,
                commitments: 0,
                blocks: 0
            }
        );
        assert_eq!(
            lines(&text),
            [
                "BEGIN:VCALENDAR",
                "VERSION:2.0",
                &format!("PRODID:-//Rhythm//Rhythm {}//KO", env!("CARGO_PKG_VERSION")),
                "CALSCALE:GREGORIAN",
                "METHOD:PUBLISH",
                "X-WR-CALNAME:Rhythm",
                "BEGIN:VEVENT",
                &format!("UID:todo-{THREE}@io.github.eflat4617.ohmyrhythm"),
                "DTSTAMP:20261116T030405Z",
                "DTSTART;VALUE=DATE:20261231",
                "DTEND;VALUE=DATE:20270101",
                "SUMMARY:장학금 서류",
                "END:VEVENT",
                "BEGIN:VEVENT",
                &format!("UID:todo-{SEVEN}@io.github.eflat4617.ohmyrhythm"),
                "DTSTAMP:20261116T030405Z",
                "DTSTART:20261110T093000",
                "SUMMARY:보고서 제출",
                "DESCRIPTION:학과 사무실\\, 3층\\; 서류\\n두 장",
                "END:VEVENT",
                "END:VCALENDAR",
            ]
        );
    }

    #[test]
    fn only_open_deadlines_are_exported_in_utc() {
        let mut late = task("2", Some("2026-11-15T23:59"));
        late.late_due_at = Some("2026-11-17T12:00".into());
        let mut submitted = task("3", Some("2026-11-20T23:59"));
        submitted.submitted_at = Some("2026-11-14T10:00".into());
        let tasks = [
            task("1", Some("2026-11-20T09:00")),
            late,
            submitted,
            task("4", Some("2026-11-15T23:59")),
            task("5", None),
            // A dated-only deadline lasts its whole day in Korea (until 14:59:59 UTC).
            task("6", Some("2026-11-16")),
            task("7", Some("2026-11-15")),
        ];
        let (text, summary) = ics(&[], &tasks, &[], now());
        assert_eq!(
            summary,
            CalendarExport {
                todos: 0,
                deadlines: 3,
                commitments: 0,
                blocks: 0
            }
        );
        let lines = lines(&text);
        let uids: Vec<_> = lines
            .iter()
            .map(String::as_str)
            .filter(|l| l.starts_with("UID:"))
            .collect();
        assert_eq!(
            uids,
            [
                "UID:eclass-A1-report-1@io.github.eflat4617.ohmyrhythm",
                "UID:eclass-A1-report-2@io.github.eflat4617.ohmyrhythm",
                "UID:eclass-A1-report-6@io.github.eflat4617.ohmyrhythm",
            ]
        );
        for expected in [
            "DTSTART:20261120T000000Z",
            "SUMMARY:실습 과제 1 마감",
            "DESCRIPTION:자료구조실습 · 과제",
            "DTSTART:20261115T145900Z",
            "DESCRIPTION:자료구조실습 · 과제\\n지각 제출 마감: 2026-11-17 12:00",
            "DTSTART;VALUE=DATE:20261116",
            "DTEND;VALUE=DATE:20261117",
        ] {
            assert!(lines.iter().any(|l| l == expected), "{expected}");
        }
        let end_of_day: DateTime<Utc> = "2026-11-16T15:00:00Z".parse().unwrap();
        assert!(!open(&task("6", Some("2026-11-16")), end_of_day));
    }

    fn appointment(store: &Store, value: Value) -> PlannerCommitment {
        create_commitment(store, &serde_json::from_value(value).unwrap()).unwrap()
    }
    /// The planner's part at the planner clock's now (2026-11-13T12:00Z at first).
    fn planner_part(store: &Store) -> Vec<PlannerEvent> {
        planner_events(store, store.planner_now()).unwrap().unwrap()
    }
    fn starts(events: &[PlannerEvent], title: &str) -> Vec<String> {
        events
            .iter()
            .filter(|event| event.title == title)
            .map(|event| utc(event.start_ms).unwrap())
            .collect()
    }

    #[test]
    fn the_planner_part_waits_for_its_extension() {
        let (_directory, store, _clock) = enabled();
        appointment(
            &store,
            json!({ "title": "치과", "start_at": "2026-11-14T01:00:00Z", "end_at": "2026-11-14T02:00:00Z", "time_zone": "Asia/Seoul" }),
        );
        store.set_enabled("planner", false).unwrap();
        assert_eq!(planner_events(&store, store.planner_now()).unwrap(), None);
        store.set_enabled("planner", true).unwrap();
        assert_eq!(starts(&planner_part(&store), "치과"), ["20261114T010000Z"]);
    }

    #[test]
    fn classes_and_exams_are_exported_like_any_appointment() {
        use crate::planner::commands::{create_term, put_timetable};
        let (_directory, store, _clock) = enabled();
        store.set_enabled("semester", true).unwrap();
        let term = create_term(
            &store,
            &serde_json::from_value(json!({ "title": "겨울 계절학기", "start_date": "2026-11-16", "end_date": "2026-12-20" }))
                .unwrap(),
        )
        .unwrap();
        let timetable = put_timetable(
            &store,
            &term.id,
            &serde_json::from_value::<Vec<_>>(json!([{
                "title": "자료구조", "weekdays": [1, 3], "start": "10:30", "end": "11:45",
                "location": "AS관 501", "course_key": "A1B2"
            }]))
            .unwrap(),
            term.version,
        )
        .unwrap();
        let exam = appointment(
            &store,
            json!({
                "title": "자료구조 기말고사", "start_at": "2026-12-15T10:00:00+09:00",
                "end_at": "2026-12-15T12:00:00+09:00", "time_zone": "Asia/Seoul",
                "kind": "exam", "term_id": term.id, "location": "AS관 501"
            }),
        );
        let events = planner_part(&store);
        // Every Monday and Wednesday class until the term's last day, one
        // event per occurrence, as any weekly appointment.
        let class = starts(&events, "자료구조");
        assert_eq!(class.len(), 10);
        assert_eq!(
            (
                class.first().unwrap().as_str(),
                class.last().unwrap().as_str()
            ),
            ("20261116T013000Z", "20261216T013000Z")
        );
        let class_id = &timetable.rows[0].commitment.id;
        assert!(events
            .iter()
            .filter(|event| event.title == "자료구조")
            .all(|event| event.kind == PlannerKind::Commitment
                && event.uid.starts_with(&format!("commitment-{class_id}-"))));
        assert_eq!(starts(&events, "자료구조 기말고사"), ["20261215T010000Z"]);
        assert!(events
            .iter()
            .any(|event| event.uid == format!("commitment-{}", exam.id)));
    }

    #[test]
    fn appointments_become_utc_occurrences_that_keep_their_wall_clock() {
        let (_directory, store, _clock) = enabled();
        // Mondays 09:00–10:00 in New York, from before the clocks went back.
        let weekly = appointment(
            &store,
            json!({
                "title": "Weekly sync", "start_at": "2026-10-26T13:00:00Z",
                "end_at": "2026-10-26T14:00:00Z", "time_zone": "America/New_York",
                "rrule": "FREQ=WEEKLY;BYDAY=MO"
            }),
        );
        let once = appointment(
            &store,
            json!({ "title": "치과, 2층", "start_at": "2026-11-14T01:00:00Z", "end_at": "2026-11-14T02:00:00Z", "time_zone": "Asia/Seoul" }),
        );
        // Over before now, and deleted: neither is written.
        appointment(
            &store,
            json!({ "title": "지난 약속", "start_at": "2026-11-13T10:00:00Z", "end_at": "2026-11-13T11:00:00Z", "time_zone": "Asia/Seoul" }),
        );
        let gone = appointment(
            &store,
            json!({ "title": "취소한 약속", "start_at": "2026-11-20T01:00:00Z", "end_at": "2026-11-20T02:00:00Z", "time_zone": "Asia/Seoul" }),
        );
        delete_commitment(&store, &gone.id, gone.version).unwrap();

        let events = planner_part(&store);
        assert!(events
            .iter()
            .all(|event| event.kind == PlannerKind::Commitment));
        assert_eq!(starts(&events, "치과, 2층"), ["20261114T010000Z"]);
        assert!(
            starts(&events, "지난 약속").is_empty() && starts(&events, "취소한 약속").is_empty()
        );
        // 52 Mondays from 16 November 2026 to 8 November 2027; the 15th is
        // more than 366 days ahead. 09:00 in New York is 14:00 UTC in winter
        // and 13:00 UTC from 14 March to 7 November 2027.
        let mondays = starts(&events, "Weekly sync");
        assert_eq!(mondays.len(), 52);
        assert_eq!(
            [
                mondays[0].as_str(),
                &mondays[16],
                &mondays[17],
                &mondays[50],
                &mondays[51]
            ],
            [
                "20261116T140000Z",
                "20270308T140000Z",
                "20270315T130000Z",
                "20271101T130000Z",
                "20271108T140000Z"
            ]
        );

        let (text, summary) = ics(&[], &[], &events, now());
        assert_eq!(
            summary,
            CalendarExport {
                todos: 0,
                deadlines: 0,
                commitments: 53,
                blocks: 0
            }
        );
        assert!(!text.contains("RRULE"));
        let lines = lines(&text);
        let at = |uid: &str| lines.iter().position(|line| line == uid).unwrap();
        // One that happens once keeps one UID; each occurrence of a rule has its own.
        let first = at(&format!(
            "UID:commitment-{}@io.github.eflat4617.ohmyrhythm",
            once.id
        ));
        assert_eq!(
            lines[first - 1..first + 6],
            [
                "BEGIN:VEVENT",
                &format!("UID:commitment-{}@io.github.eflat4617.ohmyrhythm", once.id),
                "DTSTAMP:20261116T030405Z",
                "DTSTART:20261114T010000Z",
                "DTEND:20261114T020000Z",
                "SUMMARY:치과\\, 2층",
                "END:VEVENT",
            ]
        );
        let second = at(&format!(
            "UID:commitment-{}-20261116T140000Z@io.github.eflat4617.ohmyrhythm",
            weekly.id
        ));
        assert_eq!(second, first + 7, "by start");
        assert_eq!(
            lines[second + 2..second + 5],
            [
                "DTSTART:20261116T140000Z",
                "DTEND:20261116T150000Z",
                "SUMMARY:Weekly sync"
            ]
        );
    }

    #[test]
    fn the_planner_part_keeps_the_earliest_two_thousand() {
        let (_directory, store, _clock) = enabled();
        // Six daily appointments have 6 × 366 occurrences ahead.
        for hour in 0..6 {
            appointment(
                &store,
                json!({
                    "title": format!("매일 {hour}"), "start_at": format!("2026-11-14T0{hour}:00:00Z"),
                    "end_at": format!("2026-11-14T0{hour}:30:00Z"), "time_zone": "Asia/Seoul",
                    "rrule": "FREQ=DAILY"
                }),
            );
        }
        let events = planner_part(&store);
        assert_eq!(events.len(), 2_000);
        assert!(events
            .windows(2)
            .all(|pair| pair[0].start_ms <= pair[1].start_ms));
        // 333 whole days, then the first two of the next.
        assert_eq!(utc(events[0].start_ms).unwrap(), "20261114T000000Z");
        assert_eq!(utc(events[1_999].start_ms).unwrap(), "20271013T010000Z");
        assert_eq!(starts(&events, "매일 0").len(), 334);
        assert_eq!(starts(&events, "매일 5").len(), 333);
        let (_, summary) = ics(&[], &[], &events, now());
        assert_eq!((summary.commitments, summary.blocks), (2_000, 0));
    }

    #[test]
    fn blocks_ahead_are_written_while_their_task_is_open() {
        let (_directory, store, clock) = enabled();
        let (version, _) = approved(&store);
        let open = |id: &str| {
            list_open_tasks(&store, None)
                .unwrap()
                .into_iter()
                .find(|task| task.id == id)
                .unwrap()
        };
        let blocks = |store: &Store| -> Vec<(String, String, String)> {
            planner_part(store)
                .into_iter()
                .filter(|event| event.kind == PlannerKind::Block)
                .map(|event| (event.uid, event.title, utc(event.start_ms).unwrap()))
                .collect()
        };
        let row = |index: usize| {
            let block = &version.blocks[index];
            let start = DateTime::parse_from_rfc3339(&block.start_at).unwrap();
            (
                format!("block-{}", block.id),
                open(&block.task_id).title,
                utc(start.timestamp_millis()).unwrap(),
            )
        };
        // Preparation, the work in two blocks, review (Monday 16 November).
        assert_eq!(version.blocks.len(), 4);
        let every: Vec<_> = (0..4).map(row).collect();
        assert_eq!(blocks(&store), every);

        let (text, summary) = ics(&[], &[], &planner_part(&store), now());
        assert_eq!((summary.commitments, summary.blocks), (0, 4));
        let lines = lines(&text);
        let at = lines
            .iter()
            .position(|line| *line == format!("UID:{}@io.github.eflat4617.ohmyrhythm", every[0].0))
            .unwrap();
        let prep_end = DateTime::parse_from_rfc3339(&version.blocks[0].end_at).unwrap();
        assert_eq!(
            lines[at + 2..at + 7],
            [
                format!("DTSTART:{}", every[0].2).as_str(),
                &format!("DTEND:{}", utc(prep_end.timestamp_millis()).unwrap()),
                &format!("SUMMARY:{}", every[0].1),
                "DESCRIPTION:계획한 작업 시간",
                "END:VEVENT",
            ]
        );

        // A block focused to the end is done; a deleted task's block is not work.
        let prep = &version.blocks[0];
        let session = start_session(
            &store,
            &serde_json::from_value(json!({ "task_id": prep.task_id, "block_id": prep.id }))
                .unwrap(),
        )
        .unwrap();
        complete_session(&store, &session.id, session.version).unwrap();
        let review = open(&version.blocks[3].task_id);
        delete_task(&store, &review.id, review.version).unwrap();
        assert_eq!(blocks(&store), every[1..3]);

        // A block that has ended is behind; a done task's blocks are not work.
        let first_end = DateTime::parse_from_rfc3339(&version.blocks[1].end_at).unwrap();
        clock.advance_ms(first_end.timestamp_millis() - store.planner_now().epoch_ms());
        assert_eq!(blocks(&store), every[2..3]);
        let work = open(&version.blocks[2].task_id);
        complete_task(&store, &work.id, work.version).unwrap();
        assert!(blocks(&store).is_empty());
    }

    #[test]
    fn long_lines_fold_at_75_octets_on_character_boundaries() {
        let title = "가".repeat(60);
        let (text, _) = ics(&[todo(THREE, "2026-11-10", None, &title)], &[], &[], now());
        for physical in text.split("\r\n") {
            assert!(physical.len() <= 75, "{physical:?}");
        }
        assert!(lines(&text).contains(&format!("SUMMARY:{title}")));
    }
}
