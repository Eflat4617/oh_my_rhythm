//! Android's scheduled notifications on the host: the plan (quiet hours, the
//! shared limit, moved blocks, the cap, determinism) and a reconcile pass
//! against a fake OS over a real store (latches, cancels, what has to be on).
//! The OS itself is not exercised.
use super::*;
use crate::extensions;
use crate::planner::{plan_tests::enabled, session_tests::approved};
use crate::storage::{calendar::TodoInput, planner::TestClock};
use chrono::FixedOffset;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
/// 2026-11-16 00:00 in Seoul.
const MIDNIGHT: i64 = 1_794_754_800_000;

fn seoul() -> FixedOffset {
    FixedOffset::east_opt(9 * 3600).unwrap()
}
fn quiet(on: bool, start: &str, end: &str) -> QuietHours {
    QuietHours {
        enabled: on,
        start: start.into(),
        end: end.into(),
    }
}
fn none() -> QuietHours {
    quiet(false, "23:00", "07:00")
}
fn block(target: &str, at: i64) -> Candidate {
    Candidate {
        kind: Kind::Block,
        target: target.into(),
        at,
        until: at + 10 * MINUTE,
        title: "곧 시작하는 블록".into(),
        body: format!("{target}\n오전 9:00–오전 10:30"),
        latch: Latch::Block {
            start_at: Instant::from_epoch_ms(at + 10 * MINUTE).unwrap(),
        },
    }
}
fn todo(target: &str, at: i64, until: i64) -> Candidate {
    Candidate {
        kind: Kind::Todo,
        target: target.into(),
        at,
        until,
        title: "할 일 알림".into(),
        body: format!("{target}\n11월 16일"),
        latch: Latch::Todo {
            due_at: Instant::from_epoch_ms(until).unwrap(),
            due_all_day: false,
            minutes: (until - at) / MINUTE,
        },
    }
}
fn moments(planned: &[Planned]) -> Vec<(String, i64)> {
    planned
        .iter()
        .map(|p| (p.candidate.target.clone(), p.at))
        .collect()
}

#[test]
fn each_reminder_is_planned_at_its_moment_soonest_first() {
    let now = MIDNIGHT + 8 * HOUR;
    let planned = plan(
        &[
            todo("보고서", now + 2 * HOUR, now + 3 * HOUR),
            block("b1", now + HOUR),
        ],
        &none(),
        &seoul(),
        now,
    );
    assert_eq!(
        moments(&planned),
        [("b1".into(), now + HOUR), ("보고서".into(), now + 2 * HOUR)]
    );
    assert!(planned.iter().all(|p| p.id > 0));
}

#[test]
fn quiet_hours_move_a_reminder_to_their_end_or_drop_it() {
    let quiet = quiet(true, "23:00", "07:00");
    let now = MIDNIGHT + 20 * HOUR;
    let night = MIDNIGHT + 23 * HOUR + 30 * MINUTE + 15_000;
    let morning = MIDNIGHT + 31 * HOUR; // 07:00 the next day
    let planned = plan(
        &[
            // Still helps at 07:00: shown then.
            todo("아침까지", night, morning + HOUR),
            // Its block starts before quiet hours end: dropped, never late.
            block("새벽 블록", night),
            // The end is exclusive: 07:00 itself is not quiet.
            todo("일곱 시", morning, morning + HOUR),
        ],
        &quiet,
        &seoul(),
        now,
    );
    assert_eq!(
        moments(&planned),
        [("아침까지".into(), morning), ("일곱 시".into(), morning)]
    );
    // Quiet hours off: everything at its own moment.
    assert_eq!(
        plan(&[block("새벽 블록", night)], &none(), &seoul(), now).len(),
        1
    );
}

#[test]
fn the_shared_limit_allows_three_in_any_ten_minutes() {
    let now = MIDNIGHT + 8 * HOUR;
    let at = now + HOUR;
    let candidates = (1..=5)
        .map(|n| todo(&format!("t{n}"), at, at + HOUR))
        .chain([todo("곧 마감", at, at + 5 * MINUTE)])
        .collect::<Vec<_>>();
    let planned = plan(&candidates, &none(), &seoul(), now);
    let times = planned.iter().map(|p| p.at).collect::<Vec<_>>();
    // Three at the moment; the rest wait ten minutes, and the one whose
    // todo is due before then is dropped.
    assert_eq!(times, [at, at, at, at + 10 * MINUTE, at + 10 * MINUTE]);
    assert!(!planned.iter().any(|p| p.candidate.target == "곧 마감"));
    for (index, moment) in times.iter().enumerate() {
        let window = times[..=index]
            .iter()
            .filter(|&&other| other > moment - 10 * MINUTE)
            .count();
        assert!(window <= 3, "{times:?}");
    }
}

#[test]
fn reminders_shown_in_the_last_ten_minutes_still_count() {
    let now = MIDNIGHT + 8 * HOUR;
    let shown = now - 5 * MINUTE;
    let candidates = [
        todo("a", shown, now + HOUR),
        todo("b", shown, now + HOUR),
        todo("c", shown, now + HOUR),
        todo("d", now + MINUTE, now + HOUR),
    ];
    // The three past ones are not planned, but d waits for the window.
    assert_eq!(
        moments(&plan(&candidates, &none(), &seoul(), now)),
        [("d".into(), shown + 10 * MINUTE)]
    );
    // A pass after the first three left keeps d where it was.
    let later = shown + 9 * MINUTE;
    assert_eq!(
        moments(&plan(&candidates, &none(), &seoul(), later)),
        [("d".into(), shown + 10 * MINUTE)]
    );
}

#[test]
fn a_moved_block_is_cancelled_and_scheduled_again() {
    let now = MIDNIGHT + 8 * HOUR;
    let before = plan(&[block("b1", now + HOUR)], &none(), &seoul(), now);
    let after = plan(&[block("b1", now + 2 * HOUR)], &none(), &seoul(), now);
    assert_ne!(before[0].id, after[0].id);
    let pending = before.iter().map(|p| p.id).collect::<Vec<_>>();
    let changes = changes(&pending, &after);
    assert_eq!(changes.cancel, pending);
    assert_eq!(changes.add, after);
    // Unchanged: nothing to do.
    assert_eq!(changes_of(&before, &before), Changes::default());
    // A renamed todo gets another id too.
    let mut renamed = todo("보고서", now + HOUR, now + 2 * HOUR);
    let original = plan(&[renamed.clone()], &none(), &seoul(), now)[0].id;
    renamed.body = "보고서 최종\n11월 16일".into();
    assert_ne!(plan(&[renamed], &none(), &seoul(), now)[0].id, original);
}
fn changes_of(pending: &[Planned], planned: &[Planned]) -> Changes {
    changes(&pending.iter().map(|p| p.id).collect::<Vec<_>>(), planned)
}

#[test]
fn at_most_sixty_four_soonest_within_a_week() {
    let now = MIDNIGHT;
    let mut candidates = (0..100)
        .map(|n| {
            todo(
                &format!("t{n:03}"),
                now + (n + 1) * HOUR,
                now + (n + 2) * HOUR,
            )
        })
        .collect::<Vec<_>>();
    candidates.push(todo(
        "다음 주",
        now + HORIZON_MS + MINUTE,
        now + HORIZON_MS + HOUR,
    ));
    let planned = plan(&candidates, &none(), &seoul(), now);
    assert_eq!(planned.len(), MAX_SCHEDULED);
    assert_eq!(planned[0].candidate.target, "t000");
    assert_eq!(planned[63].candidate.target, "t063");
    // Past the week: not planned even with room.
    assert!(plan(&candidates[100..], &none(), &seoul(), now).is_empty());
    // Past moments are never planned.
    assert!(plan(
        &[todo("지남", now - MINUTE, now + HOUR)],
        &none(),
        &seoul(),
        now
    )
    .is_empty());
}

#[test]
fn the_plan_and_its_ids_do_not_depend_on_input_order() {
    let now = MIDNIGHT + 8 * HOUR;
    let at = now + HOUR;
    let mut candidates = (0..12)
        .map(|n| {
            if n % 2 == 0 {
                block(&format!("b{n}"), at + (n % 3) * MINUTE)
            } else {
                todo(&format!("t{n}"), at, at + 2 * HOUR)
            }
        })
        .collect::<Vec<_>>();
    let quiet = quiet(true, "09:05", "09:20");
    let first = plan(&candidates, &quiet, &seoul(), now);
    candidates.reverse();
    let second = plan(&candidates, &quiet, &seoul(), now);
    candidates.rotate_left(5);
    let third = plan(&candidates, &quiet, &seoul(), now);
    assert_eq!(first, second);
    assert_eq!(first, third);
    let ids = first.iter().map(|p| p.id).collect::<HashSet<_>>();
    assert_eq!(ids.len(), first.len());
}

#[test]
fn the_plugin_permission_reads_as_the_app_authorization() {
    assert_eq!(authorization("granted"), "authorized");
    assert_eq!(authorization("denied"), "denied");
    assert_eq!(authorization("prompt"), "not_determined");
    assert_eq!(authorization("prompt-with-rationale"), "not_determined");
    assert_eq!(authorization(""), "unavailable");
}

/// The OS's pending list.
struct FakeOs {
    authorization: Mutex<&'static str>,
    held: Mutex<BTreeMap<i32, Planned>>,
    reads: Mutex<usize>,
}
impl Default for FakeOs {
    fn default() -> Self {
        Self {
            authorization: Mutex::new("authorized"),
            held: Mutex::default(),
            reads: Mutex::default(),
        }
    }
}
impl FakeOs {
    fn held(&self) -> Vec<(Kind, String, i64)> {
        self.held
            .lock()
            .unwrap()
            .values()
            .map(|p| (p.candidate.kind, p.candidate.target.clone(), p.at))
            .collect()
    }
}
impl Os for FakeOs {
    async fn authorization(&self) -> String {
        (*self.authorization.lock().unwrap()).into()
    }
    async fn pending(&self) -> Result<Vec<i32>, String> {
        *self.reads.lock().unwrap() += 1;
        Ok(self.held.lock().unwrap().keys().copied().collect())
    }
    async fn cancel(&self, ids: &[i32]) -> Result<(), String> {
        let mut held = self.held.lock().unwrap();
        for id in ids {
            held.remove(id);
        }
        Ok(())
    }
    async fn schedule(&self, planned: &[Planned]) -> Result<(), String> {
        let mut held = self.held.lock().unwrap();
        for p in planned {
            held.insert(p.id, p.clone());
        }
        Ok(())
    }
}

/// An approved plan (weekdays in Seoul, its first block on Monday
/// 2026-11-16) with notifications, block reminders and the calendar on.
struct Fixture {
    directory: tempfile::TempDir,
    store: SharedStore,
    clock: Arc<TestClock>,
    first: String,
    os: FakeOs,
    memory: tokio::sync::Mutex<Memory>,
}
impl Fixture {
    fn new() -> Self {
        let (directory, store, clock) = enabled();
        let (version, _) = approved(&store);
        store.set_enabled(extensions::PROACTIVE, true).unwrap();
        store.set_enabled(extensions::CALENDAR, true).unwrap();
        let mut settings = store.proactive_settings().unwrap();
        settings.notifications_enabled = true;
        settings.quiet_hours.enabled = false;
        settings.block_reminders = true;
        store.proactive_save_settings(&settings).unwrap();
        let mut blocks = version.blocks;
        blocks.sort_by(|a, b| a.start_at.cmp(&b.start_at));
        Self {
            directory,
            store: Arc::new(std::sync::Mutex::new(store)),
            clock,
            first: blocks[0].id.clone(),
            os: FakeOs::default(),
            memory: tokio::sync::Mutex::default(),
        }
    }
    async fn pass(&self, force: bool) -> usize {
        reconcile(&self.store, &self.os, &self.memory, &seoul(), force)
            .await
            .unwrap()
    }
    fn start_ms(&self, block: &str) -> i64 {
        self.raw()
            .query_row(
                "SELECT start_at FROM schedule_block WHERE id=?1",
                [block],
                |row| row.get(0),
            )
            .unwrap()
    }
    fn raw(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.directory.path().join("rhythm.sqlite3")).unwrap()
    }
    fn settings(&self, change: impl FnOnce(&mut crate::storage::proactive::ProactiveSettings)) {
        let store = self.store.lock().unwrap();
        let mut settings = store.proactive_settings().unwrap();
        change(&mut settings);
        store.proactive_save_settings(&settings).unwrap();
    }
    /// Sets the planner clock to `at`.
    fn at(&self, at: i64) {
        self.clock
            .advance_ms(at - self.store.lock().unwrap().planner_now().epoch_ms());
    }
}

#[tokio::test]
async fn a_pass_hands_the_week_to_the_os_and_latches_it() {
    let fixture = Fixture::new();
    let start = fixture.start_ms(&fixture.first);
    fixture.at(start - HOUR);
    let held = fixture.pass(false).await;
    assert!(held >= 1);
    assert!(fixture
        .os
        .held()
        .contains(&(Kind::Block, fixture.first.clone(), start - 10 * MINUTE)));
    assert!(fixture
        .os
        .held()
        .iter()
        .all(|(_, _, at)| *at <= start - HOUR + HORIZON_MS));
    // Once due, the loop's pass leaves the block to the OS: it never comes twice.
    fixture.at(start - 5 * MINUTE);
    let store = fixture.store.lock().unwrap();
    assert!(store
        .planner_due_block_reminders(store.planner_now())
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn a_block_made_inside_its_lead_is_left_to_the_loop() {
    let fixture = Fixture::new();
    let start = fixture.start_ms(&fixture.first);
    // The reminder's moment has passed when the OS first could hold it.
    fixture.at(start - 5 * MINUTE);
    fixture.pass(false).await;
    assert!(!fixture
        .os
        .held()
        .iter()
        .any(|(_, target, _)| *target == fixture.first));
    let store = fixture.store.lock().unwrap();
    let due = store
        .planner_due_block_reminders(store.planner_now())
        .unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].block_id, fixture.first);
}

#[tokio::test]
async fn a_moved_block_and_a_new_todo_change_what_the_os_holds() {
    let fixture = Fixture::new();
    let start = fixture.start_ms(&fixture.first);
    fixture.at(start - HOUR);
    fixture.pass(false).await;
    let reads = *fixture.os.reads.lock().unwrap();
    // Unchanged: no call into the OS.
    fixture.pass(false).await;
    assert_eq!(*fixture.os.reads.lock().unwrap(), reads);
    // The block moves an hour later.
    fixture
        .raw()
        .execute(
            "UPDATE schedule_block SET start_at=start_at+3600000, end_at=end_at+3600000 WHERE id=?1",
            [&fixture.first],
        )
        .unwrap();
    fixture.pass(false).await;
    let held = fixture.os.held();
    assert!(held.contains(&(
        Kind::Block,
        fixture.first.clone(),
        start + HOUR - 10 * MINUTE
    )));
    assert!(!held.contains(&(Kind::Block, fixture.first.clone(), start - 10 * MINUTE)));
    // A todo with a reminder thirty minutes before its time.
    let id = fixture
        .store
        .lock()
        .unwrap()
        .calendar_create_todo(&TodoInput {
            title: "서류 제출".into(),
            day: "2026-11-17".into(),
            time: Some("15:00".into()),
            reminder_minutes: Some(30),
            ..TodoInput::default()
        })
        .unwrap()
        .id;
    fixture.pass(false).await;
    let due = MIDNIGHT + 24 * HOUR + 15 * HOUR;
    assert!(fixture
        .os
        .held()
        .contains(&(Kind::Todo, id.clone(), due - 30 * MINUTE)));
    let latched: i64 = fixture
        .raw()
        .query_row(
            "SELECT COUNT(*) FROM task_reminder_state WHERE task_id=?1 AND due_at=?2 AND reminder_minutes=30",
            rusqlite::params![id, due],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(latched, 1);
}

#[tokio::test]
async fn turning_reminders_or_the_permission_off_cancels_what_waits() {
    let fixture = Fixture::new();
    let start = fixture.start_ms(&fixture.first);
    fixture.at(start - HOUR);
    fixture.pass(false).await;
    assert!(!fixture.os.held().is_empty());
    fixture.settings(|settings| settings.block_reminders = false);
    assert_eq!(fixture.pass(false).await, 0);
    assert!(fixture.os.held().is_empty());
    fixture.settings(|settings| settings.block_reminders = true);
    fixture.pass(false).await;
    assert!(!fixture.os.held().is_empty());
    *fixture.os.authorization.lock().unwrap() = "denied";
    assert_eq!(fixture.pass(false).await, 0);
    assert!(fixture.os.held().is_empty());
    *fixture.os.authorization.lock().unwrap() = "authorized";
    fixture.pass(false).await;
    fixture.settings(|settings| settings.notifications_enabled = false);
    assert_eq!(fixture.pass(false).await, 0);
    assert!(fixture.os.held().is_empty());
}

#[tokio::test]
async fn a_forced_pass_restores_what_the_os_lost() {
    let fixture = Fixture::new();
    let start = fixture.start_ms(&fixture.first);
    fixture.at(start - HOUR);
    fixture.pass(false).await;
    let before = fixture.os.held();
    fixture.os.held.lock().unwrap().clear();
    // The plan did not change, so only a forced pass looks again.
    fixture.pass(false).await;
    assert!(fixture.os.held().is_empty());
    fixture.pass(true).await;
    assert_eq!(fixture.os.held(), before);
}

#[tokio::test]
async fn a_tapped_reminder_names_its_target_while_it_may_open() {
    let fixture = Fixture::new();
    let todo = {
        let store = fixture.store.lock().unwrap();
        store
            .calendar_create_todo(&TodoInput {
                title: "서류 제출".into(),
                day: "2026-11-17".into(),
                time: Some("15:00".into()),
                reminder_minutes: Some(30),
                ..TodoInput::default()
            })
            .unwrap()
            .id
    };
    let store = fixture.store.lock().unwrap();
    assert_eq!(
        store.planner_block_reminder_target(&fixture.first).unwrap(),
        Some(fixture.first.clone())
    );
    assert_eq!(
        store.calendar_reminder_day(&todo).unwrap(),
        Some("2026-11-17".into())
    );
    // Not an id: nothing opens.
    assert_eq!(store.planner_block_reminder_target("block").unwrap(), None);
    assert_eq!(store.calendar_reminder_day("todo").unwrap(), None);
    // With the planner or the calendar off, the tap only opens the app.
    store.set_enabled(extensions::PLANNER, false).unwrap();
    store.set_enabled(extensions::CALENDAR, false).unwrap();
    assert_eq!(
        store.planner_block_reminder_target(&fixture.first).unwrap(),
        None
    );
    assert_eq!(store.calendar_reminder_day(&todo).unwrap(), None);
}
