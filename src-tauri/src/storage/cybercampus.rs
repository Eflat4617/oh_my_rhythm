//! Courses and deadlines of the Cybercampus connector. Notices are ordinary
//! archive documents; these rows mirror what eClass currently shows. Every
//! successful sync brings them in line with it, writing only the rows that
//! changed: both tables are device sync records (docs/SYNC.md "Rhythm's
//! records"), so a sync that finds nothing new leaves nothing to push
//! (DECISIONS D69).
use super::Store;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CourseInput {
    pub key: String,
    pub name: String,
    pub meeting: Option<CourseMeeting>,
}
/// A course's weekly meeting as its eClass course card states it (schema 52):
/// what the 학기 timetable can start a row with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CourseMeeting {
    /// ISO weekdays (1 Monday … 7 Sunday), ascending and distinct.
    pub weekdays: Vec<u8>,
    /// `HH:MM` in Korean wall-clock time, the start before the end.
    pub start: String,
    pub end: String,
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskInput {
    pub category: String,
    pub item_id: String,
    pub label: String,
    pub title: String,
    pub week: Option<u32>,
    pub opens_at: Option<String>,
    pub due_at: Option<String>,
    pub late_due_at: Option<String>,
    pub status: Option<String>,
    pub submitted_at: Option<String>,
    pub pending: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CybercampusTask {
    pub course_key: String,
    pub course_name: String,
    pub category: String,
    pub item_id: String,
    pub label: String,
    pub title: String,
    pub week: Option<u32>,
    pub opens_at: Option<String>,
    pub due_at: Option<String>,
    pub late_due_at: Option<String>,
    pub status: Option<String>,
    pub submitted_at: Option<String>,
    pub pending: bool,
    pub updated_at: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CybercampusCourse {
    pub course_key: String,
    pub name: String,
    pub year: i32,
    pub term: String,
    /// `None` when the card stated no time or one in another form.
    pub meeting: Option<CourseMeeting>,
}

fn short(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max
}
fn optional(value: &Option<String>) -> bool {
    value.as_ref().is_none_or(|value| value.len() <= 64)
}
fn wall_clock(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 5
        && bytes[2] == b':'
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| index == 2 || byte.is_ascii_digit())
        && (bytes[0] - b'0') * 10 + (bytes[1] - b'0') < 24
        && bytes[3] < b'6'
}
fn meeting_valid(meeting: &CourseMeeting) -> bool {
    !meeting.weekdays.is_empty()
        && meeting.weekdays.iter().all(|day| (1..=7).contains(day))
        && meeting.weekdays.windows(2).all(|pair| pair[0] < pair[1])
        && wall_clock(&meeting.start)
        && wall_clock(&meeting.end)
        && meeting.start < meeting.end
}
/// The stored meeting: all three columns or none (the schema's CHECK).
fn stored_meeting(
    weekdays: Option<String>,
    start: Option<String>,
    end: Option<String>,
) -> Option<CourseMeeting> {
    Some(CourseMeeting {
        weekdays: weekdays?.bytes().map(|digit| digit - b'0').collect(),
        start: start?,
        end: end?,
    })
}
fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

impl Store {
    /// Makes `courses` the course list of the synced term. Courses that are no
    /// longer listed lose their deadlines; their archived notices stay. A
    /// course whose name, term and meeting are as stored is not written, so
    /// its `synced_at` is when a sync last changed it.
    pub(crate) fn cybercampus_set_courses(
        &self,
        year: i32,
        term: &str,
        courses: &[CourseInput],
    ) -> Result<(), String> {
        if courses.len() > 64
            || !identifier(term)
            || courses.iter().any(|course| {
                !identifier(&course.key)
                    || !short(&course.name, 512)
                    || course.meeting.as_ref().is_some_and(|m| !meeting_valid(m))
            })
        {
            return Err("사이버캠퍼스 강좌 목록을 확인해 주세요.".into());
        }
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        let keys: Vec<&str> = courses.iter().map(|course| course.key.as_str()).collect();
        let stale: Vec<String> = {
            let mut statement = transaction
                .prepare("SELECT course_key FROM cybercampus_courses")
                .map_err(|e| e.to_string())?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            rows.into_iter()
                .filter(|key| !keys.contains(&key.as_str()))
                .collect()
        };
        for key in stale {
            transaction
                .execute("DELETE FROM cybercampus_tasks WHERE course_key=?1", [&key])
                .map_err(|e| e.to_string())?;
            transaction
                .execute(
                    "DELETE FROM cybercampus_courses WHERE course_key=?1",
                    [&key],
                )
                .map_err(|e| e.to_string())?;
        }
        for course in courses {
            let meeting = course.meeting.as_ref();
            transaction
                .execute(
                    "INSERT INTO cybercampus_courses(course_key,name,year,term,weekdays,start_local,end_local)
                     VALUES(?1,?2,?3,?4,?5,?6,?7)
                     ON CONFLICT(course_key) DO UPDATE SET name=excluded.name,year=excluded.year,
                       term=excluded.term,weekdays=excluded.weekdays,start_local=excluded.start_local,
                       end_local=excluded.end_local,synced_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
                     WHERE cybercampus_courses.name IS NOT excluded.name
                       OR cybercampus_courses.year IS NOT excluded.year
                       OR cybercampus_courses.term IS NOT excluded.term
                       OR cybercampus_courses.weekdays IS NOT excluded.weekdays
                       OR cybercampus_courses.start_local IS NOT excluded.start_local
                       OR cybercampus_courses.end_local IS NOT excluded.end_local",
                    params![
                        course.key,
                        course.name.trim(),
                        year,
                        term,
                        meeting.map(|m| m
                            .weekdays
                            .iter()
                            .map(|day| char::from(b'0' + day))
                            .collect::<String>()),
                        meeting.map(|m| m.start.as_str()),
                        meeting.map(|m| m.end.as_str()),
                    ],
                )
                .map_err(|e| e.to_string())?;
        }
        transaction.commit().map_err(|e| e.to_string())
    }
    pub(crate) fn cybercampus_courses(&self) -> Result<Vec<CybercampusCourse>, String> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT course_key,name,year,term,weekdays,start_local,end_local
                 FROM cybercampus_courses ORDER BY name,course_key",
            )
            .map_err(|e| e.to_string())?;
        let rows = statement
            .query_map([], |row| {
                Ok(CybercampusCourse {
                    course_key: row.get(0)?,
                    name: row.get(1)?,
                    year: row.get(2)?,
                    term: row.get(3)?,
                    meeting: stored_meeting(row.get(4)?, row.get(5)?, row.get(6)?),
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string());
        rows
    }
    /// Makes one course's deadlines the current eClass state: items no
    /// longer listed go, new ones come, and an item is rewritten (with a new
    /// `updated_at`) only when something about it changed. An item listed
    /// twice is the later listing, as it always was.
    pub(crate) fn cybercampus_replace_tasks(
        &self,
        course_key: &str,
        tasks: &[TaskInput],
    ) -> Result<(), String> {
        if tasks.len() > 512
            || tasks.iter().any(|task| {
                !identifier(&task.category)
                    || !identifier(&task.item_id)
                    || task.label.len() > 64
                    || !short(&task.title, 2048)
                    || task.week.is_some_and(|week| week > 60)
                    || ![
                        &task.opens_at,
                        &task.due_at,
                        &task.late_due_at,
                        &task.status,
                        &task.submitted_at,
                    ]
                    .into_iter()
                    .all(optional)
            })
        {
            return Err("사이버캠퍼스 과제 정보를 확인해 주세요.".into());
        }
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        let known: Option<i64> = transaction
            .query_row(
                "SELECT 1 FROM cybercampus_courses WHERE course_key=?1",
                [course_key],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        if known.is_none() {
            return Err("등록되지 않은 사이버캠퍼스 강좌입니다.".into());
        }
        // The later listing of an item wins, in the place of its first.
        let mut listed: Vec<&TaskInput> = Vec::with_capacity(tasks.len());
        let mut places: HashMap<(&str, &str), usize> = HashMap::with_capacity(tasks.len());
        for task in tasks {
            match places.entry((task.category.as_str(), task.item_id.as_str())) {
                std::collections::hash_map::Entry::Occupied(place) => listed[*place.get()] = task,
                std::collections::hash_map::Entry::Vacant(place) => {
                    place.insert(listed.len());
                    listed.push(task);
                }
            }
        }
        let stored: Vec<(String, String)> = {
            let mut statement = transaction
                .prepare("SELECT category,item_id FROM cybercampus_tasks WHERE course_key=?1")
                .map_err(|e| e.to_string())?;
            let rows = statement
                .query_map([course_key], |row| Ok((row.get(0)?, row.get(1)?)))
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            rows
        };
        let mut remove = transaction
            .prepare(
                "DELETE FROM cybercampus_tasks WHERE course_key=?1 AND category=?2 AND item_id=?3",
            )
            .map_err(|e| e.to_string())?;
        for (category, item_id) in stored {
            if !places.contains_key(&(category.as_str(), item_id.as_str())) {
                remove
                    .execute(params![course_key, category, item_id])
                    .map_err(|e| e.to_string())?;
            }
        }
        let mut write = transaction
            .prepare(
                "INSERT INTO cybercampus_tasks(course_key,category,item_id,label,title,week,
                       opens_at,due_at,late_due_at,status,submitted_at,pending)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)
                     ON CONFLICT(course_key,category,item_id) DO UPDATE SET label=excluded.label,
                       title=excluded.title,week=excluded.week,opens_at=excluded.opens_at,
                       due_at=excluded.due_at,late_due_at=excluded.late_due_at,status=excluded.status,
                       submitted_at=excluded.submitted_at,pending=excluded.pending,
                       updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
                     WHERE cybercampus_tasks.label IS NOT excluded.label
                       OR cybercampus_tasks.title IS NOT excluded.title
                       OR cybercampus_tasks.week IS NOT excluded.week
                       OR cybercampus_tasks.opens_at IS NOT excluded.opens_at
                       OR cybercampus_tasks.due_at IS NOT excluded.due_at
                       OR cybercampus_tasks.late_due_at IS NOT excluded.late_due_at
                       OR cybercampus_tasks.status IS NOT excluded.status
                       OR cybercampus_tasks.submitted_at IS NOT excluded.submitted_at
                       OR cybercampus_tasks.pending IS NOT excluded.pending",
            )
            .map_err(|e| e.to_string())?;
        for task in listed {
            write
                .execute(params![
                    course_key,
                    task.category,
                    task.item_id,
                    task.label,
                    task.title.trim(),
                    task.week,
                    task.opens_at,
                    task.due_at,
                    task.late_due_at,
                    task.status,
                    task.submitted_at,
                    task.pending
                ])
                .map_err(|e| e.to_string())?;
        }
        drop((remove, write));
        transaction.commit().map_err(|e| e.to_string())
    }
    /// Stored rows of one course, so a sync can skip pages it already read.
    pub(crate) fn cybercampus_stored_tasks(
        &self,
        course_key: &str,
    ) -> Result<HashMap<(String, String), TaskInput>, String> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT category,item_id,label,title,week,opens_at,due_at,late_due_at,status,submitted_at,pending
                 FROM cybercampus_tasks WHERE course_key=?1",
            )
            .map_err(|e| e.to_string())?;
        let rows = statement
            .query_map([course_key], |row| {
                Ok(TaskInput {
                    category: row.get(0)?,
                    item_id: row.get(1)?,
                    label: row.get(2)?,
                    title: row.get(3)?,
                    week: row.get(4)?,
                    opens_at: row.get(5)?,
                    due_at: row.get(6)?,
                    late_due_at: row.get(7)?,
                    status: row.get(8)?,
                    submitted_at: row.get(9)?,
                    pending: row.get(10)?,
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        Ok(rows
            .into_iter()
            .map(|task| ((task.category.clone(), task.item_id.clone()), task))
            .collect())
    }
    /// The newest archived notice of a course with exactly this title, outside
    /// 휴지통: where a notification of it leads (`archive::cybercampus::reads`).
    pub(crate) fn cybercampus_notice_named(
        &self,
        course_key: &str,
        title: &str,
    ) -> Result<Option<i64>, String> {
        let prefix = format!("{course_key}-");
        self.connection
            .query_row(
                &format!(
                    "SELECT d.id FROM documents d
                     WHERE d.source_id=?1 AND substr(d.external_id,1,?2)=?3 AND d.title=?4
                       AND {}
                     ORDER BY d.published_at DESC, d.id DESC LIMIT 1",
                    super::trash::NOT_TRASHED
                ),
                params![
                    crate::archive::cybercampus::SOURCE_ID,
                    prefix.chars().count() as i64,
                    prefix,
                    title
                ],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())
    }
    /// The downloaded file of an archived course notice (outside 휴지통)
    /// whose SHA-256 is `sha256`: its path below the data folder and its
    /// type. What a server's core answers `GET /v1/files/<sha256>` with
    /// (`headless`); a file of any other source is none.
    #[cfg_attr(
        not(feature = "headless"),
        allow(dead_code, reason = "only a server's core serves files")
    )]
    pub(crate) fn cybercampus_file(
        &self,
        sha256: &str,
    ) -> Result<Option<(String, Option<String>)>, String> {
        self.connection
            .query_row(
                &format!(
                    "SELECT r.local_path, r.mime FROM resources r JOIN documents d ON d.id=r.document_id
                     WHERE d.source_id=?1 AND r.sha256=?2 AND r.status='downloaded'
                       AND r.local_path IS NOT NULL AND {}
                     ORDER BY r.id LIMIT 1",
                    super::trash::NOT_TRASHED
                ),
                params![crate::archive::cybercampus::SOURCE_ID, sha256],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|e| e.to_string())
    }
    /// Whether the calendar shows eClass deadlines: stored tasks outlive the
    /// subscription, so the connector must be on and subscribed, as in the UI.
    pub(crate) fn cybercampus_deadlines_shown(&self) -> Result<bool, String> {
        if !self.enabled(crate::extensions::CYBERCAMPUS)? {
            return Ok(false);
        }
        self.connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sources WHERE family='cybercampus' AND subscribed)",
                [],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())
    }
    /// Unfinished items with a deadline first (soonest first), then the rest.
    pub(crate) fn cybercampus_tasks(&self) -> Result<Vec<CybercampusTask>, String> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT t.course_key,c.name,t.category,t.item_id,t.label,t.title,t.week,t.opens_at,
                   t.due_at,t.late_due_at,t.status,t.submitted_at,t.pending,t.updated_at
                 FROM cybercampus_tasks t JOIN cybercampus_courses c ON c.course_key=t.course_key
                 ORDER BY t.due_at IS NULL, t.due_at, c.name, t.title
                 LIMIT 1000",
            )
            .map_err(|e| e.to_string())?;
        let rows = statement
            .query_map([], |row| {
                Ok(CybercampusTask {
                    course_key: row.get(0)?,
                    course_name: row.get(1)?,
                    category: row.get(2)?,
                    item_id: row.get(3)?,
                    label: row.get(4)?,
                    title: row.get(5)?,
                    week: row.get(6)?,
                    opens_at: row.get(7)?,
                    due_at: row.get(8)?,
                    late_due_at: row.get(9)?,
                    status: row.get(10)?,
                    submitted_at: row.get(11)?,
                    pending: row.get(12)?,
                    updated_at: row.get(13)?,
                })
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string());
        rows
    }
}

#[cfg(test)]
mod course_times_tests;
#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{
        UNDO_AI_JOBS, UNDO_ALERTS, UNDO_ASSISTANT, UNDO_AUTO_TRASH, UNDO_BLOCK_REMINDERS,
        UNDO_BODY_HASH, UNDO_CAFETERIA, UNDO_CAMPUS, UNDO_CLOCK, UNDO_DATES, UNDO_DEVICE_SYNC,
        UNDO_FAVORITES, UNDO_FEED, UNDO_FEED_SYNC, UNDO_GROUPS, UNDO_KNOWN_BOARDS,
        UNDO_MINI_GEOMETRY, UNDO_NOTICE_REQUIREMENTS, UNDO_OVERLOAD_ALERTS, UNDO_PREVIOUS_MANIFEST,
        UNDO_PROVIDER, UNDO_REASONING_EFFORT, UNDO_REMINDERS, UNDO_REPLAN_ALERTS, UNDO_SEMESTER,
        UNDO_SERVER_FEED, UNDO_SERVER_SETTINGS, UNDO_STUDIUM, UNDO_STUDIUM_FOCUS, UNDO_TODOS,
        UNDO_TODO_TASKS, UNDO_TRASH,
    };
    use rusqlite::Connection;

    fn task(item: &str, due: Option<&str>) -> TaskInput {
        TaskInput {
            category: "report".into(),
            item_id: item.into(),
            label: "과제".into(),
            title: format!("과제 {item}"),
            due_at: due.map(str::to_owned),
            ..TaskInput::default()
        }
    }
    fn course(key: &str, name: &str) -> CourseInput {
        CourseInput {
            key: key.into(),
            name: name.into(),
            meeting: None,
        }
    }

    #[test]
    fn schema_seventeen_upgrades_and_courses_replace_their_deadlines() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("db");
        {
            let mut connection = Connection::open(&path).unwrap();
            super::super::migrate(
                &mut connection,
                0,
                &super::super::planner::PlannerPorts::system(),
            )
            .unwrap();
            connection
                .execute_batch(
                    &format!("DROP TABLE cybercampus_tasks; DROP TABLE cybercampus_courses;
                     ALTER TABLE settings DROP COLUMN onboarding_completed;
                     {UNDO_SERVER_FEED}{UNDO_PROVIDER}{UNDO_AI_JOBS}{UNDO_GROUPS}{UNDO_SERVER_SETTINGS}{UNDO_REASONING_EFFORT}{UNDO_DEVICE_SYNC}{UNDO_CAFETERIA}{UNDO_OVERLOAD_ALERTS}{UNDO_CAMPUS}{UNDO_NOTICE_REQUIREMENTS}{UNDO_SEMESTER}{UNDO_STUDIUM_FOCUS}{UNDO_REPLAN_ALERTS}{UNDO_ASSISTANT}{UNDO_BLOCK_REMINDERS}{UNDO_TODO_TASKS}{UNDO_KNOWN_BOARDS}{UNDO_PREVIOUS_MANIFEST}{UNDO_BODY_HASH}{UNDO_FEED_SYNC}{UNDO_FEED}{UNDO_REMINDERS}{UNDO_DATES}{UNDO_TODOS}{UNDO_MINI_GEOMETRY}{UNDO_ALERTS}{UNDO_FAVORITES}{UNDO_STUDIUM}{UNDO_CLOCK}{UNDO_TRASH}{UNDO_AUTO_TRASH}
                     PRAGMA user_version=17;"),
                )
                .unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(
            store.info().unwrap().schema_version,
            super::super::SCHEMA_VERSION
        );
        store
            .cybercampus_set_courses(
                2026,
                "3",
                &[course("K1", "운영체제"), course("K2", "자료구조")],
            )
            .unwrap();
        store
            .cybercampus_replace_tasks(
                "K1",
                &[task("2", Some("2026-11-09T23:59")), task("1", None)],
            )
            .unwrap();
        store
            .cybercampus_replace_tasks("K2", &[task("3", Some("2026-11-01T10:00"))])
            .unwrap();
        let ids = |store: &Store| {
            store
                .cybercampus_tasks()
                .unwrap()
                .into_iter()
                .map(|t| t.item_id)
                .collect::<Vec<_>>()
        };
        // Soonest deadline first; undated items last.
        assert_eq!(ids(&store), ["3", "2", "1"]);
        // A sync replaces a course's rows with what eClass shows now.
        store
            .cybercampus_replace_tasks("K1", &[task("2", Some("2026-11-09T23:59"))])
            .unwrap();
        assert_eq!(ids(&store), ["3", "2"]);
        // A course that left the term list takes its deadlines with it.
        store
            .cybercampus_set_courses(2026, "3", &[course("K1", "운영체제")])
            .unwrap();
        assert_eq!(ids(&store), ["2"]);
        assert_eq!(store.cybercampus_courses().unwrap().len(), 1);
        drop(store);
        let reopened = Store::open(&path).unwrap();
        assert_eq!(ids(&reopened), ["2"]);
        assert_eq!(reopened.cybercampus_stored_tasks("K1").unwrap().len(), 1);
    }

    #[test]
    fn invalid_rows_are_rejected_without_partial_writes() {
        let (_directory, store) = crate::storage::temp_store();
        assert!(store
            .cybercampus_set_courses(2026, "3", &[course("K 1", "이름")])
            .is_err());
        assert!(store
            .cybercampus_replace_tasks("unknown", &[task("1", None)])
            .is_err());
        store
            .cybercampus_set_courses(2026, "3", &[course("K1", "운영체제")])
            .unwrap();
        store
            .cybercampus_replace_tasks("K1", &[task("1", None)])
            .unwrap();
        let mut bad = task("2", None);
        bad.title = String::new();
        assert!(store
            .cybercampus_replace_tasks("K1", &[task("3", None), bad])
            .is_err());
        assert_eq!(store.cybercampus_tasks().unwrap().len(), 1);
    }

    #[test]
    fn deadlines_show_only_while_the_connector_is_on_and_subscribed() {
        let (_directory, store) = crate::storage::temp_store();
        store.catalog(&crate::archive::definitions()).unwrap();
        assert!(!store.cybercampus_deadlines_shown().unwrap());
        store
            .set_enabled(crate::extensions::CYBERCAMPUS, true)
            .unwrap();
        store.subscribe("cybercampus", false).unwrap();
        assert!(!store.cybercampus_deadlines_shown().unwrap());
        store.subscribe("cybercampus", true).unwrap();
        assert!(store.cybercampus_deadlines_shown().unwrap());
        store
            .set_enabled(crate::extensions::CYBERCAMPUS, false)
            .unwrap();
        assert!(!store.cybercampus_deadlines_shown().unwrap());
    }
}
