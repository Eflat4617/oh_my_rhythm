//! Todos the user makes on the calendar. Since schema 44 they are the
//! planner's tasks (DECISIONS D4, PHASE2-PLAN §2.7): the calendar shows every
//! live task with a due on the local day of that due, in the owner's time
//! zone, and its commands keep the `CalendarTodo` shape they had, with the
//! task's UUIDv7 as the id. A todo without a time is a task due all day. A
//! todo made from a notice keeps the notice's `(source_id, external_id)` as
//! the task's origin, shown as `document_id` only while the notice is outside
//! 휴지통. An optional reminder (#189) is sent through the native notification
//! path while Rhythm is open; see [`Store::calendar_due_reminders`].
use super::{planner::PlannerPorts, proactive, trash::NOT_TRASHED, Store};
use ohmydate_app::local::OwnerZone;
use ohmydate_app::{projects, settings, tasks, AppError, Unit};
use ohmydate_domain::{
    CalendarDate, DomainError, Id, Instant, LocalTime, ReminderMinutes, Task, TaskCreate,
    TaskOrigin, TaskOriginKind, TaskPatch, TaskPriority, TaskStatus, Version,
    MAX_DESCRIPTION_LENGTH, MAX_TITLE_LENGTH,
};
use ohmydate_store::StoreError;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const MAX_TITLE: usize = 200;
const MAX_MEMO: usize = 2000;
const MAX_TODOS: i64 = 5000;
/// A month grid shows at most six weeks.
const MAX_RANGE_DAYS: i64 = 62;
/// Minutes before a timed todo's time; an untimed todo counts from 09:00 of its
/// day and offers only the same morning or the morning before.
const TIMED_REMINDERS: [i64; 5] = [0, 10, 30, 60, 1440];
const UNTIMED_REMINDERS: [i64; 2] = [0, 1440];
const UNTIMED_REMINDER_TIME: &str = "09:00";
const MAX_REMINDER_TOKENS: i64 = 64;
const MAX_DUE_REMINDERS: usize = 50;
/// The title a moved todo gets when nothing of its own is left.
const UNTITLED: &str = "제목 없음";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CalendarTodo {
    /// The task's UUIDv7.
    pub id: String,
    pub title: String,
    pub day: String,
    pub time: Option<String>,
    pub memo: String,
    pub done: bool,
    pub document_id: Option<i64>,
    pub reminder_minutes: Option<i64>,
}
#[derive(Clone, Debug, Default, Deserialize)]
pub struct TodoInput {
    pub title: String,
    pub day: String,
    pub time: Option<String>,
    #[serde(default)]
    pub memo: String,
    /// Read only when the todo is created; editing keeps the link it has.
    #[serde(default)]
    pub document_id: Option<i64>,
    #[serde(default)]
    pub reminder_minutes: Option<i64>,
}
/// A reminder whose moment has come for a todo still ahead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DueReminder {
    pub todo_id: String,
    pub title: String,
    pub day: String,
    pub time: Option<String>,
    pub minutes: i64,
}

/// Days since 1970-01-01 of a valid `YYYY-MM-DD`, or `None`.
pub(super) fn day_number(value: &str) -> Option<i64> {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let digits = |range: std::ops::Range<usize>| -> Option<i64> {
        let part = &value[range];
        part.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| part.parse().ok())?
    };
    let (year, month, day) = (digits(0..4)?, digits(5..7)?, digits(8..10)?);
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let length = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    if year < 1970 || !(1..=length).contains(&day) {
        return None;
    }
    // Howard Hinnant's days_from_civil.
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146097 + doe - 719468)
}
fn valid_time(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 5
        && bytes[2] == b':'
        && value[..2].parse::<u8>().is_ok_and(|hour| hour < 24)
        && value[3..].parse::<u8>().is_ok_and(|minute| minute < 60)
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 2 || b.is_ascii_digit())
}
fn validated(input: &TodoInput) -> Result<(String, Option<&str>, String), String> {
    let title = input.title.trim();
    if title.is_empty() || title.chars().count() > MAX_TITLE {
        return Err(format!(
            "할 일 제목은 1자에서 {MAX_TITLE}자 사이로 입력해 주세요."
        ));
    }
    if day_number(&input.day).is_none() {
        return Err("할 일 날짜를 확인해 주세요.".into());
    }
    let time = input.time.as_deref().filter(|time| !time.is_empty());
    if time.is_some_and(|time| !valid_time(time)) {
        return Err("할 일 시간을 확인해 주세요.".into());
    }
    let memo = input.memo.trim();
    if memo.chars().count() > MAX_MEMO {
        return Err(format!("메모는 {MAX_MEMO}자 이하로 입력해 주세요."));
    }
    let allowed: &[i64] = if time.is_some() {
        &TIMED_REMINDERS
    } else {
        &UNTIMED_REMINDERS
    };
    if input
        .reminder_minutes
        .is_some_and(|minutes| !allowed.contains(&minutes))
    {
        return Err("할 일 알림 시점을 확인해 주세요.".into());
    }
    Ok((title.to_owned(), time, memo.to_owned()))
}

/// The Korean message of a planner failure, as the calendar commands report it.
fn message(error: AppError) -> String {
    crate::planner::error::PlannerError::from(error).message
}
fn sql(error: rusqlite::Error) -> AppError {
    StoreError::from(error).into()
}
fn not_found(id: &Id) -> AppError {
    DomainError::not_found("task", id).into()
}

/// The owner's time zone, where a due becomes a day and a wall-clock time.
struct Local {
    zone: OwnerZone,
    tz: jiff::tz::TimeZone,
}
impl Local {
    fn of(unit: &Unit<'_>) -> Result<Self, AppError> {
        let name = settings::owner(unit)?.time_zone;
        match (OwnerZone::named(&name), jiff::tz::TimeZone::get(&name)) {
            (Some(zone), Ok(tz)) => Ok(Self { zone, tz }),
            _ => Err(StoreError::Corrupt {
                table: "owner",
                column: "time_zone",
            }
            .into()),
        }
    }
    /// `HH:MM` of an instant in the owner's zone.
    fn time_of(&self, at: Instant) -> Option<String> {
        let zoned = jiff::Timestamp::from_millisecond(at.epoch_ms())
            .ok()?
            .to_zoned(self.tz.clone());
        Some(format!("{:02}:{:02}", zoned.hour(), zoned.minute()))
    }
    /// The day and the time (none for an all-day due) a task is due at.
    fn when(&self, task: &Task) -> Option<(String, Option<String>)> {
        let day = self.zone.due_date(task)?.to_string();
        if task.due_all_day {
            return Some((day, None));
        }
        Some((day, self.time_of(task.due_at?)))
    }
    /// The stored due of a day and an optional wall-clock time: a moment, or
    /// a whole day (the start of the next one). `None` outside the instants
    /// the planner stores.
    fn due(&self, day: CalendarDate, time: Option<LocalTime>) -> Option<(Instant, bool)> {
        match time {
            Some(time) => Some((self.zone.instant_of(day, time)?, false)),
            None => Some((self.zone.end_of(day)?, true)),
        }
    }
}

/// The notice a todo or task was made from, while it is outside 휴지통 (the
/// `document_id` of calendar todos and planner tasks).
pub(crate) fn linked_document(
    connection: &Connection,
    origin: Option<&TaskOrigin>,
) -> Result<Option<i64>, AppError> {
    let Some(origin) = origin.filter(|origin| origin.kind == TaskOriginKind::Notice) else {
        return Ok(None);
    };
    let [source, external] = origin.reference.as_slice() else {
        return Ok(None);
    };
    connection
        .query_row(
            &format!(
                "SELECT d.id FROM documents d WHERE d.source_id=?1 AND d.external_id=?2 AND {NOT_TRASHED}"
            ),
            [source, external],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql)
}
/// The todo a task shows as, or `None` for a task without a due.
fn todo(
    connection: &Connection,
    local: &Local,
    task: &Task,
) -> Result<Option<CalendarTodo>, AppError> {
    let Some((day, time)) = local.when(task) else {
        return Ok(None);
    };
    Ok(Some(CalendarTodo {
        id: task.id.to_string(),
        title: task.title.clone(),
        day,
        time,
        memo: task.description.clone().unwrap_or_default(),
        done: task.status == TaskStatus::Done,
        document_id: linked_document(connection, task.origin.as_ref())?,
        reminder_minutes: task
            .reminder_minutes
            .map(|minutes| i64::from(minutes.get())),
    }))
}
fn todos(
    connection: &Connection,
    local: &Local,
    listed: &[Task],
) -> Result<Vec<CalendarTodo>, AppError> {
    listed
        .iter()
        .filter_map(|task| todo(connection, local, task).transpose())
        .collect()
}
/// The task's due as the core takes it: a moment or a whole day.
fn due_fields(
    local: &Local,
    day: &str,
    time: Option<&str>,
) -> Result<(Option<String>, Option<String>), AppError> {
    let date = CalendarDate::parse(day)
        .ok_or_else(|| DomainError::invalid("dueDate", "dueDate must be a calendar date"))?;
    match time.and_then(LocalTime::parse) {
        Some(time) => {
            let (at, _) = local.due(date, Some(time)).ok_or_else(|| {
                DomainError::invalid("dueAt", "dueAt is outside the supported range")
            })?;
            Ok((Some(at.to_rfc3339()), None))
        }
        None => Ok((None, Some(day.to_owned()))),
    }
}
fn todo_id(id: &str) -> Result<Id, String> {
    Id::parse(id).ok_or_else(|| NOT_FOUND.into())
}

/// How long after its time a timed todo's 제시간 reminder (0 minutes) may still
/// go out. Its moment is the todo's own time, so without it the window would be
/// empty and the scheduler, which looks every 15 seconds, could never send it.
const ON_TIME_GRACE_MS: i64 = 60_000;

/// When the reminder is due and until when it still helps: a timed todo's own
/// time (a minute after it for 제시간, [`ON_TIME_GRACE_MS`]), or the end of an
/// untimed todo's day (09:00 of it is the anchor). A reminder missed while
/// Rhythm was closed is still sent late within that window, never after it.
fn reminder_window(local: &Local, task: &Task) -> Option<(Instant, Instant)> {
    let due_at = task.due_at?;
    let minutes = i64::from(task.reminder_minutes?.get());
    let anchor = if task.due_all_day {
        local.zone.instant_of(
            local.zone.due_date(task)?,
            LocalTime::parse(UNTIMED_REMINDER_TIME)?,
        )?
    } else {
        due_at
    };
    let until = if !task.due_all_day && minutes == 0 {
        due_at.checked_add_ms(ON_TIME_GRACE_MS)?
    } else {
        due_at
    };
    Some((anchor.checked_add_ms(-minutes * 60_000)?, until))
}
/// Whether this device already handed this due's reminder to the OS.
fn latched(connection: &Connection, task: &Task) -> Result<bool, AppError> {
    let (Some(due_at), Some(minutes)) = (task.due_at, task.reminder_minutes) else {
        return Ok(false);
    };
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM task_reminder_state WHERE task_id=?1 AND due_at=?2
               AND due_all_day=?3 AND reminder_minutes=?4)",
            params![
                task.id.as_str(),
                due_at.epoch_ms(),
                task.due_all_day,
                minutes.get()
            ],
            |row| row.get(0),
        )
        .map_err(sql)
}
fn due_reminder(
    connection: &Connection,
    local: &Local,
    task: &Task,
    now: Instant,
) -> Result<Option<DueReminder>, AppError> {
    if task.status == TaskStatus::Done || task.deleted_at.is_some() {
        return Ok(None);
    }
    let (Some((from, until)), Some(minutes), Some((day, time))) = (
        reminder_window(local, task),
        task.reminder_minutes,
        local.when(task),
    ) else {
        return Ok(None);
    };
    if !(from <= now && now < until) || latched(connection, task)? {
        return Ok(None);
    }
    Ok(Some(DueReminder {
        todo_id: task.id.to_string(),
        title: task.title.clone(),
        day,
        time,
        minutes: i64::from(minutes.get()),
    }))
}
/// The task and its reminder, when that reminder may go out at `now`.
fn reservable(
    unit: &Unit<'_>,
    id: &Id,
    now: Instant,
) -> Result<Option<(Task, DueReminder)>, AppError> {
    let local = Local::of(unit)?;
    let Some(task) = tasks::get(unit, id)? else {
        return Ok(None);
    };
    Ok(due_reminder(unit.connection, &local, &task, now)?.map(|reminder| (task, reminder)))
}
/// The local day a live task is due on.
fn due_day(unit: &Unit<'_>, id: &Id) -> Result<Option<String>, AppError> {
    let local = Local::of(unit)?;
    Ok(tasks::get(unit, id)?
        .and_then(|task| local.when(&task))
        .map(|(day, _)| day))
}
fn valid_token(token: &str) -> bool {
    token.len() == 64
        && token
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}
fn digest(token: &str) -> String {
    format!("{:x}", Sha256::digest(token.as_bytes()))
}
const NOT_FOUND: &str = "할 일을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.";

/// Text a todo held as a task field takes it: without NUL, trimmed and at
/// most `max` UTF-16 units, the planner's measure.
fn fit(text: &str, max: usize) -> String {
    let text: String = text
        .chars()
        .filter(|character| *character != '\0')
        .collect();
    let mut units = 0;
    let mut fitted = String::new();
    for character in text.trim().chars() {
        units += character.len_utf16();
        if units > max {
            break;
        }
        fitted.push(character);
    }
    fitted.trim_end().to_owned()
}
/// One `calendar_todos` row as schema 43 left it.
struct OldTodo {
    id: i64,
    title: String,
    day: String,
    time: Option<String>,
    memo: String,
    done: bool,
    reminder_minutes: Option<i64>,
    created_at: String,
    updated_at: String,
    notice: Option<(String, String)>,
}
impl OldTodo {
    fn task(self, local: &Local, id: Id, inbox: Id, now: Instant) -> Task {
        let date = CalendarDate::parse(&self.day);
        let time = self.time.as_deref().and_then(LocalTime::parse);
        // A day the planner cannot store keeps the todo, without a due.
        let (due_at, due_all_day) = date
            .and_then(|date| local.due(date, time))
            .map_or((None, false), |(at, all_day)| (Some(at), all_day));
        // Schema 35 let an untimed row hold 10, 30 or 60 minutes (before
        // 09:00), which the app itself never wrote; a whole-day due allows 0
        // and 1440 only, so those become the same morning, 0.
        let reminder_minutes = due_at
            .and(self.reminder_minutes)
            .and_then(ReminderMinutes::new)
            .and_then(|minutes| {
                if !due_all_day || minutes.fits_all_day() {
                    Some(minutes)
                } else {
                    ReminderMinutes::new(0)
                }
            });
        let title = fit(&self.title, MAX_TITLE_LENGTH);
        let description = fit(&self.memo, MAX_DESCRIPTION_LENGTH);
        let instant = |text: &str| Instant::parse_rfc3339(text).unwrap_or(now);
        Task {
            id,
            project_id: inbox,
            title: if title.is_empty() {
                UNTITLED.into()
            } else {
                title
            },
            description: (!description.is_empty()).then_some(description),
            status: if self.done {
                TaskStatus::Done
            } else {
                TaskStatus::Todo
            },
            due_at,
            due_all_day,
            reminder_minutes,
            origin: self.notice.map(|(source, external)| TaskOrigin {
                kind: TaskOriginKind::Notice,
                reference: vec![source, external],
            }),
            goal: None,
            splittable: false,
            session: None,
            priority: TaskPriority::DEFAULT,
            depends_on: Vec::new(),
            version: Version::INITIAL,
            created_at: instant(&self.created_at),
            updated_at: instant(&self.updated_at),
            deleted_at: None,
        }
    }
}

/// Schema 44, before its script runs in the same transaction: copies every
/// calendar todo into the Inbox as a task, oldest first, each with a new
/// UUIDv7, and lists which task each todo became in
/// `temp.calendar_todo_tasks`, from which the script moves the reminder
/// latches. A link to a notice becomes the notice's natural key, kept while
/// the notice is in 휴지통 (the link shows again when it is restored, as
/// before), so this one join over `documents` deliberately reads trashed
/// rows.
pub(super) fn move_todos_to_tasks(
    connection: &Connection,
    ports: &PlannerPorts,
) -> Result<(), String> {
    let unit = Unit {
        connection,
        clock: ports.clock.as_ref(),
        ids: ports.ids.as_ref(),
    };
    let (local, inbox) = Local::of(&unit)
        .and_then(|local| Ok((local, projects::inbox(&unit)?.id)))
        .map_err(message)?;
    connection
        .execute_batch(
            "CREATE TEMP TABLE calendar_todo_tasks(todo_id INTEGER PRIMARY KEY, task_id TEXT NOT NULL)",
        )
        .map_err(|e| e.to_string())?;
    let rows = {
        let mut statement = connection
            .prepare(
                "SELECT t.id,t.title,t.day,t.time,t.memo,t.done,t.reminder_minutes,t.created_at,
                   t.updated_at,d.source_id,d.external_id
                 FROM calendar_todos t LEFT JOIN documents d ON d.id=t.document_id
                 ORDER BY t.created_at,t.id",
            )
            .map_err(|e| e.to_string())?;
        let rows = statement
            .query_map([], |row| {
                let source: Option<String> = row.get(9)?;
                let external: Option<String> = row.get(10)?;
                Ok(OldTodo {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    day: row.get(2)?,
                    time: row.get(3)?,
                    memo: row.get(4)?,
                    done: row.get(5)?,
                    reminder_minutes: row.get(6)?,
                    created_at: row.get(7)?,
                    updated_at: row.get(8)?,
                    notice: source.zip(external),
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string());
        rows?
    };
    let now = unit.clock.now();
    for row in rows {
        let todo_id = row.id;
        let task = row.task(&local, unit.ids.next_id(), inbox.clone(), now);
        ohmydate_store::tasks::insert(connection, &task).map_err(|e| e.to_string())?;
        connection
            .execute(
                "INSERT INTO temp.calendar_todo_tasks(todo_id,task_id) VALUES(?1,?2)",
                params![todo_id, task.id.as_str()],
            )
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

impl Store {
    /// With the 캘린더 extension off its todos are kept but cannot change.
    fn calendar_writable(&self) -> Result<(), String> {
        if self.enabled(crate::extensions::CALENDAR)? {
            Ok(())
        } else {
            Err("캘린더 확장 기능이 꺼져 있습니다.".into())
        }
    }
    /// Todos due on a local day `from` through `to`, untimed first within a
    /// day: every live task with a due, done ones included.
    pub fn calendar_todos(&self, from: &str, to: &str) -> Result<Vec<CalendarTodo>, String> {
        let span = day_number(from)
            .zip(day_number(to))
            .map(|(from, to)| to - from)
            .filter(|span| (0..=MAX_RANGE_DAYS).contains(span));
        let (Some(_), Some(from), Some(to)) =
            (span, CalendarDate::parse(from), CalendarDate::parse(to))
        else {
            return Err("달력 범위를 확인해 주세요.".into());
        };
        self.planner_read(|unit| {
            let local = Local::of(unit)?;
            todos(
                unit.connection,
                &local,
                &tasks::list_due_between(unit, from, to)?,
            )
        })
        .map_err(message)
    }
    /// Every todo not done yet, whatever its day, for the ICS export. Tasks
    /// without a due have no day and are left out.
    pub fn calendar_open_todos(&self) -> Result<Vec<CalendarTodo>, String> {
        self.planner_read(|unit| {
            let local = Local::of(unit)?;
            todos(unit.connection, &local, &tasks::list_open(unit, None)?)
        })
        .map_err(message)
    }
    /// The notice a new todo links to, by its natural key.
    fn notice_origin(&self, document: i64) -> Result<TaskOrigin, String> {
        let key: Option<(String, String)> = self
            .connection
            .query_row(
                &format!(
                    "SELECT d.source_id,d.external_id FROM documents d WHERE d.id=?1 AND {NOT_TRASHED}"
                ),
                [document],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        key.map(|(source, external)| TaskOrigin {
            kind: TaskOriginKind::Notice,
            reference: vec![source, external],
        })
        .ok_or_else(|| {
            "연결할 공지를 찾을 수 없습니다. 휴지통으로 옮겼거나 삭제했을 수 있습니다.".into()
        })
    }
    /// Creates a task in the Inbox, due on the todo's day (at its time, or
    /// all day).
    pub fn calendar_create_todo(&self, input: &TodoInput) -> Result<CalendarTodo, String> {
        self.calendar_writable()?;
        let (title, time, memo) = validated(input)?;
        let count: i64 = self
            .connection
            .query_row(
                "SELECT COUNT(*) FROM task WHERE deleted_at IS NULL",
                [],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        if count >= MAX_TODOS {
            return Err(format!(
                "할 일은 {MAX_TODOS}개까지 저장할 수 있습니다. 지난 할 일을 지워 주세요."
            ));
        }
        let origin = input
            .document_id
            .map(|document| self.notice_origin(document))
            .transpose()?;
        self.planner_write(|unit| {
            let local = Local::of(unit)?;
            let (due_at, due_date) = due_fields(&local, &input.day, time)?;
            let task = tasks::create(
                unit,
                &TaskCreate {
                    title,
                    description: (!memo.is_empty()).then_some(memo),
                    due_at,
                    due_date,
                    reminder_minutes: input.reminder_minutes,
                    origin,
                    ..TaskCreate::default()
                },
            )?;
            todo(unit.connection, &local, &task)?.ok_or_else(|| not_found(&task.id))
        })
        .map_err(message)
    }
    /// Rewrites the todo's title, memo, day, time and reminder; its link and
    /// what the planner added stay. Moving the todo or changing its reminder
    /// rearms the reminder (the latch names the due it was sent for).
    pub fn calendar_update_todo(
        &self,
        id: &str,
        input: &TodoInput,
    ) -> Result<CalendarTodo, String> {
        self.calendar_writable()?;
        let (title, time, memo) = validated(input)?;
        let id = todo_id(id)?;
        self.planner_write(|unit| {
            let local = Local::of(unit)?;
            let current = tasks::get(unit, &id)?.ok_or_else(|| not_found(&id))?;
            let (due_at, due_date) = due_fields(&local, &input.day, time)?;
            let task = tasks::update(
                unit,
                &id,
                &TaskPatch {
                    title: Some(title),
                    description: Some((!memo.is_empty()).then_some(memo)),
                    due_at: due_at.map(Some),
                    due_date: due_date.map(Some),
                    reminder_minutes: Some(input.reminder_minutes),
                    ..TaskPatch::default()
                },
                current.version,
            )?;
            todo(unit.connection, &local, &task)?.ok_or_else(|| not_found(&id))
        })
        .map_err(message)
    }
    pub fn calendar_set_todo_done(&self, id: &str, done: bool) -> Result<CalendarTodo, String> {
        self.calendar_writable()?;
        let id = todo_id(id)?;
        self.planner_write(|unit| {
            let local = Local::of(unit)?;
            let current = tasks::get(unit, &id)?.ok_or_else(|| not_found(&id))?;
            let task = match (done, current.status == TaskStatus::Done) {
                (true, _) => tasks::complete(unit, &id, current.version)?,
                (false, true) => tasks::update(
                    unit,
                    &id,
                    &TaskPatch {
                        status: Some(TaskStatus::Todo),
                        ..TaskPatch::default()
                    },
                    current.version,
                )?,
                (false, false) => current,
            };
            todo(unit.connection, &local, &task)?.ok_or_else(|| not_found(&id))
        })
        .map_err(message)
    }
    /// Reminders due at `now`, while the 캘린더 extension and notifications
    /// are on. A sent reminder stays latched until the todo moves.
    pub(crate) fn calendar_due_reminders(&self, now: Instant) -> Result<Vec<DueReminder>, String> {
        if !self.reminders_allowed()? {
            return Ok(Vec::new());
        }
        self.planner_read(|unit| {
            let local = Local::of(unit)?;
            // The earliest reminder is a day ahead, so only today and tomorrow can be due.
            let today = local.zone.date_of(now);
            let tomorrow = today
                .and_then(|today| local.zone.end_of(today))
                .and_then(|end| local.zone.date_of(end));
            let (Some(today), Some(tomorrow)) = (today, tomorrow) else {
                return Ok(Vec::new());
            };
            let mut listed = tasks::list_due_between(unit, today, tomorrow)?;
            // By day, timed todos before untimed ones, then time and creation.
            listed.sort_by_key(|task| (local.zone.due_date(task), task.due_all_day, task.due_at));
            let mut due = Vec::new();
            for task in &listed {
                if due.len() == MAX_DUE_REMINDERS {
                    break;
                }
                if let Some(reminder) = due_reminder(unit.connection, &local, task, now)? {
                    due.push(reminder);
                }
            }
            Ok(due)
        })
        .map_err(message)
    }
    fn reminders_allowed(&self) -> Result<bool, String> {
        Ok(self.enabled(crate::extensions::CALENDAR)?
            && self.proactive_effective_settings()?.notifications_enabled)
    }
    /// The final check before the OS handoff, under the same Store boundary:
    /// rechecks the todo, quiet hours and the shared rate limit, then records the
    /// attempt, the click token and the latch together. A reminder held back here
    /// stays due, so it goes out on a later pass while the todo is still ahead.
    pub(crate) fn calendar_reminder_reserve(
        &self,
        todo_id: &str,
        token: &str,
        now: Instant,
    ) -> Result<Option<DueReminder>, String> {
        if !valid_token(token) {
            return Err("알림 활성화 정보가 올바르지 않습니다.".into());
        }
        if !self.reminders_allowed()?
            || self
                .proactive_effective_settings()?
                .quiet_hours
                .contains(self.proactive_local_minutes()?)
        {
            return Ok(None);
        }
        let Some(id) = Id::parse(todo_id) else {
            return Ok(None);
        };
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        let unit = Unit {
            connection: &transaction,
            clock: self.planner.clock.as_ref(),
            ids: self.planner.ids.as_ref(),
        };
        let Some((task, reminder)) = reservable(&unit, &id, now).map_err(message)? else {
            return Ok(None);
        };
        let watermark = proactive::advance_delivery_clock(&transaction)?;
        transaction
            .execute(
                "DELETE FROM calendar_reminder_tokens WHERE expires_at<=?1",
                [&watermark],
            )
            .map_err(|e| e.to_string())?;
        let tokens: i64 = transaction
            .query_row("SELECT COUNT(*) FROM calendar_reminder_tokens", [], |row| {
                row.get(0)
            })
            .map_err(|e| e.to_string())?;
        if tokens >= MAX_REMINDER_TOKENS
            || proactive::delivery_attempt_count(&transaction, &watermark, 600)?
                >= i64::from(proactive::MAX_DELIVERY_ATTEMPTS)
        {
            transaction.commit().map_err(|e| e.to_string())?;
            return Ok(None);
        }
        transaction
            .execute(
                "INSERT INTO calendar_reminder_tokens(token_hash,task_id,expires_at,created_at)
                 VALUES(?1,?2,strftime('%Y-%m-%dT%H:%M:%fZ',?3,'+1800 seconds'),?3)",
                params![digest(token), id.as_str(), watermark],
            )
            .map_err(|e| e.to_string())?;
        transaction
            .execute(
                "INSERT INTO calendar_reminder_attempts(attempted_at) VALUES(?1)",
                [&watermark],
            )
            .map_err(|e| e.to_string())?;
        transaction
            .execute(
                "INSERT INTO task_reminder_state(task_id,due_at,due_all_day,reminder_minutes)
                 VALUES(?1,?2,?3,?4) ON CONFLICT(task_id) DO UPDATE SET due_at=excluded.due_at,
                   due_all_day=excluded.due_all_day,reminder_minutes=excluded.reminder_minutes",
                params![
                    id.as_str(),
                    task.due_at.map(Instant::epoch_ms),
                    task.due_all_day,
                    reminder.minutes
                ],
            )
            .map_err(|e| e.to_string())?;
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(Some(reminder))
    }
    /// A clicked reminder's one-use token: the todo's current day, or `None`
    /// when the token is unknown, expired or used, the todo is gone, or the
    /// calendar or notifications were turned off since.
    pub(crate) fn calendar_reminder_consume(&self, token: &str) -> Result<Option<String>, String> {
        if !valid_token(token) {
            return Ok(None);
        }
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        let watermark = proactive::advance_delivery_clock(&transaction)?;
        transaction
            .execute(
                "DELETE FROM calendar_reminder_tokens WHERE expires_at<=?1",
                [&watermark],
            )
            .map_err(|e| e.to_string())?;
        let task_id: Option<String> = transaction
            .query_row(
                "SELECT task_id FROM calendar_reminder_tokens WHERE token_hash=?1",
                [digest(token)],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        transaction
            .execute(
                "DELETE FROM calendar_reminder_tokens WHERE token_hash=?1",
                [digest(token)],
            )
            .map_err(|e| e.to_string())?;
        let unit = Unit {
            connection: &transaction,
            clock: self.planner.clock.as_ref(),
            ids: self.planner.ids.as_ref(),
        };
        let day = match task_id.as_deref().and_then(Id::parse) {
            Some(id) => due_day(&unit, &id).map_err(message)?,
            None => None,
        };
        let allowed = self.reminders_allowed()?;
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(day.filter(|_| allowed))
    }
    pub(crate) fn calendar_reminder_invalidate_tokens(&self) -> Result<(), String> {
        self.connection
            .execute("DELETE FROM calendar_reminder_tokens", [])
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    /// Deletes the task (the planner keeps a soft-deleted row) with its click
    /// tokens and latch. Deleting a todo that is already gone succeeds, so a
    /// repeated click is harmless.
    pub fn calendar_delete_todo(&self, id: &str) -> Result<(), String> {
        self.calendar_writable()?;
        let Some(id) = Id::parse(id) else {
            return Ok(());
        };
        self.planner_write(|unit| {
            if let Some(current) = tasks::get(unit, &id)? {
                tasks::delete(unit, &id, current.version)?;
            }
            for table in ["calendar_reminder_tokens", "task_reminder_state"] {
                unit.connection
                    .execute(
                        &format!("DELETE FROM {table} WHERE task_id=?1"),
                        [id.as_str()],
                    )
                    .map_err(sql)?;
            }
            Ok(())
        })
        .map_err(message)
    }
}

/// A todo reminder that Android hands to the OS ahead of time
/// (`proactive::android`, PHASE6-PLAN §2.4).
#[cfg(any(target_os = "android", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UpcomingReminder {
    pub reminder: DueReminder,
    /// The reminder's moment, and the due after which it no longer helps.
    pub at: Instant,
    pub until: Instant,
    /// The rest of what this device's latch records (`task_reminder_state`).
    pub due_all_day: bool,
}
/// Todo reminders over a week fit in this many rows.
#[cfg(any(target_os = "android", test))]
const MAX_UPCOMING_REMINDERS: usize = 512;
#[cfg(any(target_os = "android", test))]
const DAY_MS: i64 = 24 * 60 * 60_000;

#[cfg(any(target_os = "android", test))]
impl Store {
    /// Reminders of live todos whose moment is at most `until` and whose due is
    /// after `from`, whether or not this device latched them: the OS keeps
    /// what it was given, so the plan is the same on every pass. Empty while
    /// the calendar or notifications are off.
    pub(crate) fn calendar_upcoming_reminders(
        &self,
        from: Instant,
        until: Instant,
    ) -> Result<Vec<UpcomingReminder>, String> {
        if !self.reminders_allowed()? {
            return Ok(Vec::new());
        }
        self.planner_read(|unit| {
            let local = Local::of(unit)?;
            // A reminder comes at most a day before its due, so the dues lie
            // between a day before `from` and a day after `until`.
            let (Some(first), Some(last)) = (
                from.checked_add_ms(-DAY_MS)
                    .and_then(|at| local.zone.date_of(at)),
                until
                    .checked_add_ms(2 * DAY_MS)
                    .and_then(|at| local.zone.date_of(at)),
            ) else {
                return Ok(Vec::new());
            };
            let mut upcoming = Vec::new();
            for task in tasks::list_due_between(unit, first, last)? {
                if upcoming.len() == MAX_UPCOMING_REMINDERS {
                    break;
                }
                if task.status == TaskStatus::Done || task.deleted_at.is_some() {
                    continue;
                }
                let (Some((at, due)), Some(minutes), Some((day, time))) = (
                    reminder_window(&local, &task),
                    task.reminder_minutes,
                    local.when(&task),
                ) else {
                    continue;
                };
                if due <= from || at > until {
                    continue;
                }
                upcoming.push(UpcomingReminder {
                    reminder: DueReminder {
                        todo_id: task.id.to_string(),
                        title: task.title.clone(),
                        day,
                        time,
                        minutes: i64::from(minutes.get()),
                    },
                    at,
                    until: due,
                    due_all_day: task.due_all_day,
                });
            }
            Ok(upcoming)
        })
        .map_err(message)
    }
    /// Records that this device handed the reminder for this due to the OS, as
    /// a send does: the pass that sends due reminders
    /// (`calendar_due_reminders`) then leaves it to the OS, so it never comes
    /// twice. No attempt or token: the OS shows it later.
    pub(crate) fn calendar_reminder_latch(
        &self,
        todo_id: &str,
        due_at: Instant,
        due_all_day: bool,
        minutes: i64,
    ) -> Result<(), String> {
        let Some(id) = Id::parse(todo_id) else {
            return Ok(());
        };
        self.connection
            .execute(
                "INSERT INTO task_reminder_state(task_id,due_at,due_all_day,reminder_minutes)
                 VALUES(?1,?2,?3,?4) ON CONFLICT(task_id) DO UPDATE SET due_at=excluded.due_at,
                   due_all_day=excluded.due_all_day,reminder_minutes=excluded.reminder_minutes",
                params![id.as_str(), due_at.epoch_ms(), due_all_day, minutes],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    /// The current day of a todo whose Android reminder was tapped, for the
    /// calendar, while the todo lives and the calendar and notifications are
    /// on (the scheduled reminder carries no one-use token: it outlives the
    /// process, whose start clears tokens).
    pub(crate) fn calendar_reminder_day(&self, todo_id: &str) -> Result<Option<String>, String> {
        let Some(id) = Id::parse(todo_id) else {
            return Ok(None);
        };
        if !self.reminders_allowed()? {
            return Ok(None);
        }
        self.planner_read(|unit| due_day(unit, &id))
            .map_err(message)
    }
}

#[cfg(test)]
mod migration_tests;
#[cfg(test)]
mod reminder_tests;
#[cfg(test)]
mod tests {
    use super::*;

    /// A store whose planner owner lives in Seoul.
    fn open(path: &std::path::Path) -> Store {
        let store = Store::open_with_ports(path, PlannerPorts::pinned("Asia/Seoul").0).unwrap();
        store
            .set_enabled(crate::extensions::CALENDAR, true)
            .unwrap();
        store
    }
    fn input(title: &str, day: &str, time: Option<&str>) -> TodoInput {
        TodoInput {
            title: title.into(),
            day: day.into(),
            time: time.map(Into::into),
            memo: String::new(),
            document_id: None,
            reminder_minutes: None,
        }
    }

    #[test]
    fn todos_persist_in_day_order_and_survive_reopen() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("rhythm.db");
        {
            let store = open(&path);
            store
                .calendar_create_todo(&input("저녁 약속", "2026-11-10", Some("18:30")))
                .unwrap();
            let morning = store
                .calendar_create_todo(&input("  보고서 제출  ", "2026-11-10", Some("09:00")))
                .unwrap();
            assert_eq!(morning.title, "보고서 제출");
            store
                .calendar_create_todo(&input("하루 종일", "2026-11-10", None))
                .unwrap();
            store
                .calendar_create_todo(&input("다음 달", "2026-12-01", Some("")))
                .unwrap();
            store.calendar_set_todo_done(&morning.id, true).unwrap();
        }
        let store = Store::open(&path).unwrap();
        let todos = store.calendar_todos("2026-11-01", "2026-11-30").unwrap();
        assert_eq!(
            todos
                .iter()
                .map(|t| (t.title.as_str(), t.time.as_deref(), t.done))
                .collect::<Vec<_>>(),
            [
                ("하루 종일", None, false),
                ("보고서 제출", Some("09:00"), true),
                ("저녁 약속", Some("18:30"), false),
            ]
        );
        let december = store.calendar_todos("2026-12-01", "2026-12-01").unwrap();
        assert_eq!(december[0].time, None, "an empty time is stored as untimed");
    }

    #[test]
    fn open_todos_cover_every_day_and_leave_out_done_ones() {
        let directory = tempfile::tempdir().unwrap();
        let store = open(&directory.path().join("rhythm.db"));
        let later = store
            .calendar_create_todo(&input("내년", "2027-03-02", None))
            .unwrap();
        let done = store
            .calendar_create_todo(&input("끝남", "2026-11-10", None))
            .unwrap();
        store.calendar_set_todo_done(&done.id, true).unwrap();
        let past = store
            .calendar_create_todo(&input("지난 일", "2025-01-05", Some("08:00")))
            .unwrap();
        assert_eq!(store.calendar_open_todos().unwrap(), [past, later]);
    }

    #[test]
    fn update_and_delete_change_only_the_named_todo() {
        let directory = tempfile::tempdir().unwrap();
        let store = open(&directory.path().join("rhythm.db"));
        let first = store
            .calendar_create_todo(&input("첫째", "2026-11-10", None))
            .unwrap();
        let second = store
            .calendar_create_todo(&input("둘째", "2026-11-11", None))
            .unwrap();
        let moved = store
            .calendar_update_todo(
                &first.id,
                &TodoInput {
                    memo: "도서관".into(),
                    ..input("첫째 (수정)", "2026-11-12", Some("13:05"))
                },
            )
            .unwrap();
        assert_eq!(
            (
                moved.day.as_str(),
                moved.time.as_deref(),
                moved.memo.as_str()
            ),
            ("2026-11-12", Some("13:05"), "도서관")
        );
        store.calendar_delete_todo(&second.id).unwrap();
        store.calendar_delete_todo(&second.id).unwrap();
        assert_eq!(
            store.calendar_todos("2026-11-01", "2026-11-30").unwrap(),
            [moved]
        );
        assert!(store
            .calendar_update_todo(&second.id, &input("x", "2026-11-11", None))
            .is_err());
        assert!(store.calendar_set_todo_done(&second.id, true).is_err());
        assert!(
            store.calendar_set_todo_done("7", true).is_err(),
            "an id that is not a task's is not found"
        );
    }

    #[test]
    fn invalid_input_and_ranges_are_rejected() {
        let directory = tempfile::tempdir().unwrap();
        let store = open(&directory.path().join("rhythm.db"));
        for bad in [
            input("   ", "2026-11-10", None),
            input(&"가".repeat(MAX_TITLE + 1), "2026-11-10", None),
            input("x", "2026-02-29", None),
            input("x", "2026-13-01", None),
            input("x", "2026-1-01", None),
            input("x", "+026-11-10", None),
            input("x", "2026-11-10", Some("24:00")),
            input("x", "2026-11-10", Some("9:00")),
            input("x", "2026-11-10", Some("09:60")),
            TodoInput {
                memo: "a".repeat(MAX_MEMO + 1),
                ..input("x", "2026-11-10", None)
            },
        ] {
            assert!(store.calendar_create_todo(&bad).is_err(), "{bad:?}");
        }
        assert!(store
            .calendar_create_todo(&input(&"가".repeat(MAX_TITLE), "2028-02-29", Some("23:59")))
            .is_ok());
        assert!(store.calendar_todos("2026-11-30", "2026-11-01").is_err());
        assert!(store.calendar_todos("2026-11-01", "2027-01-03").is_err());
        assert!(store.calendar_todos("2026-11-01", "bad").is_err());
        assert!(store.calendar_todos("2026-10-26", "2026-12-06").is_ok());
    }

    #[test]
    fn disabled_extension_keeps_todos_read_only() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("rhythm.db");
        let store = Store::open_with_ports(&path, PlannerPorts::pinned("Asia/Seoul").0).unwrap();
        assert!(
            !store.enabled(crate::extensions::CALENDAR).unwrap(),
            "the calendar starts off"
        );
        assert!(store
            .calendar_create_todo(&input("x", "2026-11-10", None))
            .is_err());
        store
            .set_enabled(crate::extensions::CALENDAR, true)
            .unwrap();
        let kept = store
            .calendar_create_todo(&input("x", "2026-11-10", None))
            .unwrap();
        store
            .set_enabled(crate::extensions::CALENDAR, false)
            .unwrap();
        assert!(store.calendar_set_todo_done(&kept.id, true).is_err());
        assert!(store
            .calendar_update_todo(&kept.id, &input("y", "2026-11-10", None))
            .is_err());
        assert!(store.calendar_delete_todo(&kept.id).is_err());
        assert_eq!(
            store.calendar_todos("2026-11-10", "2026-11-10").unwrap(),
            [kept]
        );
    }

    #[test]
    fn day_numbers_count_real_days() {
        assert_eq!(day_number("1970-01-01"), Some(0));
        assert_eq!(day_number("2000-03-01"), Some(11017));
        assert_eq!(
            day_number("2027-01-01").unwrap() - day_number("2026-12-31").unwrap(),
            1
        );
    }
}
