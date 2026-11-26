//! How device sync scales (task B29; PHASE5-PLAN R2). These are
//! measurements, not checks of behaviour, so they are ignored; run them on
//! request, one at a time, with nothing heavy beside them:
//!
//! ~~~sh
//! cargo test --locked -p rhythm scale_ -- --ignored --nocapture --test-threads=1
//! ~~~
//!
//! * `scale_first_push_of_a_large_profile`: a profile of
//!   `DEVICE_SYNC_SCALE_RECORDS` records (default 50 000: notice states,
//!   tasks, appointments, notes and focus sessions, copied in SQL from rows
//!   the use-cases wrote) turns sync on and pushes its first
//!   batch (in parts once it is over the server's request limit, DECISIONS
//!   D67); another device previews and merges it. It reports the batch's
//!   bytes against the server's limits, the time of each step and the
//!   process's peak memory (Linux).
//! * `scale_cybercampus_import_with_sync_on`: Cybercampus's import path
//!   (the course list, each course's deadlines, its notices) with sync off
//!   and on, and what an unchanged import leaves to push.
//!
//! Times are of the debug test build (`cargo test`), so slower than the app.
use std::sync::Arc;
use std::time::{Duration, Instant};

use rusqlite::{params_from_iter, Connection};
use serde_json::json;

use super::Sim;
use crate::device_sync::records::rhythm_tests::{article, catalog};
use crate::device_sync::records::tests::{in_transaction, with_connection};
use crate::planner::commands::{
    complete_session, create_commitment, create_note, create_task, start_session,
};
use crate::planner::model::{
    PlannerCommitmentCreate, PlannerNoteCreate, PlannerSessionStart, PlannerTaskCreate,
};
use crate::planner::plan_tests::from;
use crate::storage::cybercampus::{CourseInput, TaskInput};
use crate::storage::device_sync::SyncState;
use crate::storage::Store;

fn setting<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

fn seconds(duration: Duration) -> String {
    format!("{:.2} s", duration.as_secs_f64())
}

fn mib(bytes: usize) -> String {
    format!("{:.2} MiB", bytes as f64 / f64::from(1 << 20))
}

/// The process's peak resident memory so far, where the system tells it.
fn peak_memory() -> String {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status
                .lines()
                .find_map(|line| line.strip_prefix("VmHWM:"))
                .map(|value| value.trim().to_owned())
        })
        .unwrap_or_else(|| "unknown".to_owned())
}

/// A UUIDv7-shaped id of its own for copy `n`.
fn uuid(n: usize) -> String {
    format!("01990000-0000-7000-8000-{n:012x}")
}

/// Copies row `template` (by `key`) of `table` `count` times: each copy takes
/// `fresh(i)` for the columns `varied` names (`key` among them unless the
/// table numbers its rows itself); the rest stays the template's.
fn copies(
    connection: &Connection,
    table: &str,
    key: &str,
    template: &rusqlite::types::Value,
    count: usize,
    varied: &[&str],
    fresh: impl Fn(usize) -> Vec<rusqlite::types::Value>,
) -> Vec<i64> {
    let columns: Vec<String> = {
        let mut statement = connection
            .prepare("SELECT name FROM pragma_table_info(?1)")
            .unwrap();
        let names = statement
            .query_map([table], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        names
    };
    // A table that numbers its rows itself gets no key from the template.
    let columns: Vec<&String> = columns
        .iter()
        .filter(|column| varied.contains(&column.as_str()) || column.as_str() != key)
        .collect();
    let select: Vec<String> = columns
        .iter()
        .map(
            |column| match varied.iter().position(|name| *name == column.as_str()) {
                Some(index) => format!("?{}", index + 1),
                None => format!("\"{column}\""),
            },
        )
        .collect();
    let sql = format!(
        "INSERT INTO \"{table}\"({}) SELECT {} FROM \"{table}\" WHERE \"{key}\"=?{}",
        columns
            .iter()
            .map(|column| format!("\"{column}\""))
            .collect::<Vec<_>>()
            .join(","),
        select.join(","),
        varied.len() + 1
    );
    let mut statement = connection.prepare(&sql).unwrap();
    let mut rows = Vec::with_capacity(count);
    for index in 0..count {
        let mut values = fresh(index);
        values.push(template.clone());
        statement.execute(params_from_iter(values)).unwrap();
        rows.push(connection.last_insert_rowid());
    }
    rows
}

fn text(value: impl Into<String>) -> rusqlite::types::Value {
    rusqlite::types::Value::Text(value.into())
}

/// How many records of each kind `fill` makes of `records` in all.
struct Mix {
    notice_states: usize,
    tasks: usize,
    appointments: usize,
    notes: usize,
    sessions: usize,
}

impl Mix {
    fn of(records: usize) -> Self {
        let part = |percent: usize| records * percent / 100;
        let (notice_states, tasks, appointments, notes) = (part(35), part(30), part(12), part(8));
        Self {
            notice_states,
            tasks,
            appointments,
            notes,
            sessions: records - notice_states - tasks - appointments - notes,
        }
    }
}

/// Fills a profile with sync off: templates through the use-cases, then
/// copies of them in one transaction.
fn fill(store: &Store, mix: &Mix) {
    catalog(store);
    let description = "자료구조 과제 3: 이진 탐색 트리의 삽입·삭제를 구현하고 시간 복잡도를 보고서로 정리한다. 제출은 사이버캠퍼스.";
    let task = create_task(
        store,
        &from::<PlannerTaskCreate>(json!({
            "title": "자료구조 과제 3 제출",
            "description": description,
            "due_at": "2026-12-01T14:59:00.000Z"
        })),
    )
    .unwrap();
    let body: String = "- 이진 탐색 트리 삽입·삭제 정리, 회전 예시와 그림 두 장\n".repeat(16);
    let note = create_note(
        store,
        &from::<PlannerNoteCreate>(json!({ "title": "자료구조 정리", "body_md": body })),
    )
    .unwrap();
    let appointment = create_commitment(
        store,
        &from::<PlannerCommitmentCreate>(json!({
            "title": "동아리 정기 모임",
            "start_at": "2026-11-18T10:00:00.000Z",
            "end_at": "2026-11-18T11:00:00.000Z",
            "time_zone": "Asia/Seoul"
        })),
    )
    .unwrap();
    let session = start_session(
        store,
        &from::<PlannerSessionStart>(json!({ "task_id": task.id })),
    )
    .unwrap();
    complete_session(store, &session.id, session.version).unwrap();
    let notice = store
        .upsert_article(
            "one",
            &article("template", "2026학년도 2학기 국가장학금 2차 신청 안내"),
            false,
        )
        .unwrap()
        .0;
    store.set_document_state(notice, Some(true), None).unwrap();

    in_transaction(store, |connection| {
        let mut next = 0;
        let mut ids = |count: usize| -> Vec<String> {
            let made = (next..next + count).map(uuid).collect();
            next += count;
            made
        };
        let task_ids = ids(mix.tasks);
        copies(
            connection,
            "task",
            "id",
            &text(task.id.clone()),
            mix.tasks,
            &["id", "title"],
            |i| vec![text(task_ids[i].clone()), text(format!("과제 {i} 제출"))],
        );
        let note_ids = ids(mix.notes);
        copies(
            connection,
            "context_document",
            "id",
            &text(note.id.clone()),
            mix.notes,
            &["id"],
            |i| vec![text(note_ids[i].clone())],
        );
        let appointment_ids = ids(mix.appointments);
        copies(
            connection,
            "commitment_event",
            "id",
            &text(appointment.id.clone()),
            mix.appointments,
            &["id"],
            |i| vec![text(appointment_ids[i].clone())],
        );
        let session_ids = ids(mix.sessions);
        copies(
            connection,
            "work_session",
            "id",
            &text(session.id.clone()),
            mix.sessions,
            &["id"],
            |i| vec![text(session_ids[i].clone())],
        );
        let documents = copies(
            connection,
            "documents",
            "id",
            &rusqlite::types::Value::Integer(notice),
            mix.notice_states,
            &["external_id", "canonical_url"],
            |i| {
                vec![
                    text(format!("n{i}")),
                    text(format!("https://www.sogang.ac.kr/ko/detail/n{i}")),
                ]
            },
        );
        copies(
            connection,
            "document_state",
            "document_id",
            &rusqlite::types::Value::Integer(notice),
            mix.notice_states,
            &["document_id"],
            |i| vec![rusqlite::types::Value::Integer(documents[i])],
        );
    });
}

#[test]
#[ignore = "a measurement: cargo test -p rhythm scale_ -- --ignored --nocapture"]
fn scale_first_push_of_a_large_profile() {
    let records: usize = setting("DEVICE_SYNC_SCALE_RECORDS", 50_000);
    runtime().block_on(async {
        let sim = Sim::new();
        let device = sim.paired("노트북").await;
        let started = Instant::now();
        device.with(|store| fill(store, &Mix::of(records)));
        let filled = started.elapsed();
        let held = device.projection().len();
        let by_kind = {
            let mut counts = std::collections::BTreeMap::<String, (usize, usize)>::new();
            for ((kind, _), body) in device.projection() {
                let entry = counts.entry(kind).or_default();
                entry.0 += 1;
                entry.1 += body.as_str().len();
            }
            counts
        };
        eprintln!("profile: {held} records, filled in {}", seconds(filled));
        for (kind, (count, bytes)) in &by_kind {
            if *count > 10 {
                eprintln!("  {kind}: {count} records, {} bytes of body each", bytes / count);
            }
        }

        // 합치기 on an empty server: sync on (triggers, every record marked),
        // then the first round pushes them all in one batch.
        let started = Instant::now();
        device.with(|store| {
            store
                .device_sync_change_state(SyncState::Off, SyncState::On)
                .unwrap()
                .unwrap();
        });
        let on = started.elapsed();
        let marks = device.marks().len();
        let started = Instant::now();
        let first = device.round().await;
        let round = started.elapsed();
        let sizes = device.link.sizes.lock().unwrap().clone();
        let sent = |route: &str| -> Vec<usize> {
            sizes
                .iter()
                .filter(|(sent, ..)| sent == route)
                .map(|(_, bytes, _)| *bytes)
                .collect()
        };
        let (whole, parts) = (sent("/v1/batches"), sent("/v1/batches/parts"));
        let batch = whole
            .iter()
            .copied()
            .max()
            .unwrap_or_default()
            .max(parts.iter().sum());
        let limit = rhythm_device_sync::wire::MAX_REQUEST_BYTES;
        let total = rhythm_device_sync::wire::MAX_BATCH_BYTES;
        eprintln!(
            "sync on: {} ({marks} marks); first round: {} -> {:?}; peak memory {}",
            seconds(on),
            seconds(round),
            first.as_ref().map(|outcome| outcome.pushed),
            peak_memory()
        );
        eprintln!(
            "first batch: {} ({} bytes, {:.0} bytes a record) against one request's limit {} ({:.0}% of it) and a batch's {} in parts; {} records would fit in one request",
            mib(batch),
            batch,
            batch as f64 / marks.max(1) as f64,
            mib(limit),
            batch as f64 * 100.0 / limit as f64,
            mib(total),
            limit * marks.max(1) / batch.max(1)
        );
        if !parts.is_empty() {
            eprintln!(
                "  sent in {} parts of at most {}, then {} commit(s)",
                parts.len(),
                mib(parts.iter().copied().max().unwrap_or_default()),
                sent("/v1/batches/commit").len()
            );
        }
        if first.is_err() {
            eprintln!("the first push failed: {first:?}");
            return;
        }

        // A round with nothing to do, on the same device.
        let started = Instant::now();
        device.synced().await;
        eprintln!("a round with nothing to do: {}", seconds(started.elapsed()));
        let started = Instant::now();
        let digest = device.with(|store| {
            store
                .device_sync_read(crate::device_sync::records::local_digest)
                .unwrap()
        });
        eprintln!("local digest of {} records: {}", digest.1, seconds(started.elapsed()));

        // Another device with a little of its own: preview, then 합치기.
        let other = Arc::new(sim.paired("데스크톱").await);
        other.with(|store| {
            create_task(store, &from::<PlannerTaskCreate>(json!({ "title": "데스크톱의 일" }))).unwrap();
        });
        let started = Instant::now();
        let preview = other.preview().await.unwrap();
        let previewed = started.elapsed();
        let started = Instant::now();
        let merged = other.merge().await.unwrap();
        let merge = started.elapsed();
        let pulled = other
            .link
            .sizes
            .lock()
            .unwrap()
            .iter()
            .filter(|(route, ..)| route == "/v1/changes")
            .map(|(_, _, answer)| *answer)
            .max()
            .unwrap_or_default();
        eprintln!(
            "another device: preview {} ({} on the server only), 합치기 {} (pulled {} records, {}; pushed {})",
            seconds(previewed),
            preview.server_only,
            seconds(merge),
            merged.pulled,
            mib(pulled),
            merged.pushed
        );
        let local = with_connection(&other.store.lock().unwrap(), |connection| {
            connection
                .query_row("SELECT page_count*page_size FROM pragma_page_count(), pragma_page_size()", [], |row| {
                    row.get::<_, i64>(0)
                })
                .unwrap()
        });
        eprintln!("the other device's database: {}", mib(usize::try_from(local).unwrap()));
        let status = sim.status(&other).await;
        assert_eq!(other.digest(), status.digest, "the other device holds the server's records");
        // The first device takes what the other pushed of its own.
        device.synced().await;
        let status = sim.status(&other).await;
        assert_eq!(device.digest(), status.digest, "so does the first");
        eprintln!(
            "digests equal: {} records on the server; peak memory {}",
            status.records,
            peak_memory()
        );
    });
}

/// One course's deadlines as an import lists them; `changed` retitles the
/// first.
fn deadlines(course: usize, tasks: usize, changed: bool) -> Vec<TaskInput> {
    (0..tasks)
        .map(|task| TaskInput {
            category: "assignment".into(),
            item_id: format!("{course}_{task}"),
            label: "과제".into(),
            title: if changed && task == 0 {
                "과제 0 (수정)".into()
            } else {
                format!("과제 {task}")
            },
            due_at: Some("2026-12-01T14:59:00Z".into()),
            ..TaskInput::default()
        })
        .collect()
}

/// Cybercampus's write path for one import: the course list, each course's
/// deadlines, then its notices.
fn import(store: &Store, courses: usize, tasks: usize, notices: usize, round: usize) {
    let list: Vec<CourseInput> = (0..courses)
        .map(|course| CourseInput {
            key: format!("course_{course}"),
            name: format!("강좌 {course}"),
            meeting: None,
        })
        .collect();
    store.cybercampus_set_courses(2026, "fall", &list).unwrap();
    for course in 0..courses {
        store
            .cybercampus_replace_tasks(
                &format!("course_{course}"),
                &deadlines(course, tasks, false),
            )
            .unwrap();
    }
    for notice in 0..notices {
        store
            .upsert_article(
                "one",
                &article(
                    &format!("c{round}_{notice}"),
                    &format!("강의 공지 {notice}"),
                ),
                false,
            )
            .unwrap();
    }
}

#[test]
#[ignore = "a measurement: cargo test -p rhythm scale_ -- --ignored --nocapture"]
fn scale_cybercampus_import_with_sync_on() {
    let courses: usize = setting("DEVICE_SYNC_SCALE_COURSES", 8);
    let tasks: usize = setting("DEVICE_SYNC_SCALE_COURSE_TASKS", 60);
    let notices: usize = setting("DEVICE_SYNC_SCALE_NOTICES", 500);
    runtime().block_on(async {
        let sim = Sim::new();
        // Sync off: the same import twice (new rows, then unchanged ones).
        let off = sim.paired("꺼진 기기").await;
        off.with(catalog);
        let started = Instant::now();
        off.with(|store| import(store, courses, tasks, notices, 0));
        let off_first = started.elapsed();
        let started = Instant::now();
        off.with(|store| import(store, courses, tasks, 0, 1));
        let off_again = started.elapsed();

        // Sync on: the same, then what the unchanged import leaves to push.
        let on = sim.first("켜진 기기").await;
        on.with(catalog);
        on.synced().await;
        let started = Instant::now();
        on.with(|store| import(store, courses, tasks, notices, 0));
        let on_first = started.elapsed();
        let marked = on.marks().len();
        let pushed_first = on.synced().await.pushed;
        // The bytes of the batches sent since `from` requests.
        let sent = |from: usize| -> usize {
            on.link.sizes.lock().unwrap()[from..]
                .iter()
                .filter(|(route, ..)| route == "/v1/batches")
                .map(|(_, sent, _)| *sent)
                .sum()
        };
        let started = Instant::now();
        on.with(|store| import(store, courses, tasks, 0, 1));
        let on_again = started.elapsed();
        let marked_again = on.marks().len();
        let requests = on.link.sizes.lock().unwrap().len();
        let started = Instant::now();
        let pushed_again = on.synced().await.pushed;
        let round_again = started.elapsed();
        let batch = sent(requests);
        // One deadline changed on eClass (DECISIONS D69): that one alone.
        let started = Instant::now();
        on.with(|store| {
            import(store, courses, tasks, 0, 2);
            store
                .cybercampus_replace_tasks("course_0", &deadlines(0, tasks, true))
                .unwrap();
        });
        let on_changed = started.elapsed();
        let marked_changed = on.marks().len();
        let requests = on.link.sizes.lock().unwrap().len();
        let pushed_changed = on.synced().await.pushed;
        let batch_changed = sent(requests);
        eprintln!("Cybercampus import of {courses} courses x {tasks} deadlines and {notices} notices:");
        eprintln!(
            "  sync off: first {}, unchanged deadlines {}",
            seconds(off_first),
            seconds(off_again)
        );
        eprintln!(
            "  sync on: first {} ({marked} marks, {pushed_first} records pushed), unchanged deadlines {} ({marked_again} marks; the next round {} pushed {pushed_again} records, {})",
            seconds(on_first),
            seconds(on_again),
            seconds(round_again),
            mib(batch)
        );
        eprintln!(
            "  sync on, one deadline changed: {} ({marked_changed} marks; the next round pushed {pushed_changed} records, {})",
            seconds(on_changed),
            mib(batch_changed)
        );
    });
}
