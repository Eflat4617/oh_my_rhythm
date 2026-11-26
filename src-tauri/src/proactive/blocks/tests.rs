//! Block reminders through a fake sender (PHASE2-PLAN §2.9, R10): the
//! ten-minute window, quiet hours, the shared rate limit, the latch, what has
//! to be on, which blocks qualify, the click token and the text, with the
//! seat line of 열람실 × 집중 (DECISIONS D41) and proof that a reminder asks
//! the seat server nothing. The OS handoff itself is not exercised.
use super::*;
use crate::extensions;
use crate::planner::commands::{complete_session, pause_session, resume_session, start_session};
use crate::planner::model::{PlannerBlock, PlannerSessionStart, PlannerTask};
use crate::planner::{plan_tests::enabled, session_tests::approved};
use crate::storage::planner::{PlannerPorts, TestClock};
use crate::storage::proactive::{ProactiveSettings, MAX_DELIVERY_ATTEMPTS};
use crate::storage::Store;
use crate::studium::controller::tests::{clock, map, summary, Fake as SeatServer, Reply, COMMON};
use crate::studium::model::{RoomState, SeatData};
use crate::studium::rooms;
use ohmydate_app::tasks;
use ohmydate_domain::{Clock, Id};
use std::sync::{Arc, MutexGuard};

const MINUTE_MS: i64 = 60_000;

pub(super) struct Fake {
    pub(super) authorization: &'static str,
    pub(super) full: bool,
    pub(super) shown: Vec<Shown>,
}
impl Default for Fake {
    fn default() -> Self {
        Self {
            authorization: "authorized",
            full: false,
            shown: Vec::new(),
        }
    }
}
#[derive(Debug)]
pub(super) struct Shown {
    pub(super) block_id: String,
    pub(super) title: String,
    pub(super) body: String,
    pub(super) token: String,
}

/// An approved plan (weekdays 09:00–18:00 in Seoul, its first block on Monday
/// 2026-11-16) with notifications and block reminders on.
struct Fixture {
    directory: tempfile::TempDir,
    store: SharedStore,
    clock: Arc<TestClock>,
    blocks: Vec<PlannerBlock>,
    tasks: Vec<PlannerTask>,
    /// Seat checks' memory, as the scheduler hands it to the pass.
    studium: Arc<Studium>,
}
impl Fixture {
    fn new() -> Self {
        let (directory, store, clock) = enabled();
        let (version, tasks) = approved(&store);
        store.set_enabled(extensions::PROACTIVE, true).unwrap();
        let fixture = Self {
            directory,
            store: Arc::new(Mutex::new(store)),
            clock,
            blocks: version.blocks,
            tasks,
            studium: Studium::new(),
        };
        fixture.settings(|settings| {
            settings.notifications_enabled = true;
            settings.quiet_hours.enabled = false;
            settings.block_reminders = true;
        });
        fixture
    }
    fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap()
    }
    fn settings(&self, change: impl FnOnce(&mut ProactiveSettings)) {
        let store = self.store();
        let mut settings = store.proactive_settings().unwrap();
        change(&mut settings);
        store.proactive_save_settings(&settings).unwrap();
    }
    fn id(&self, block: usize) -> String {
        self.blocks[block].id.clone()
    }
    fn start_ms(&self, block: usize) -> i64 {
        Instant::parse_rfc3339(&self.blocks[block].start_at)
            .unwrap()
            .epoch_ms()
    }
    /// Sets the planner clock `minutes` before the block's start.
    fn before(&self, block: usize, minutes: i64) {
        let at = self.start_ms(block) - minutes * MINUTE_MS;
        self.clock.advance_ms(at - self.clock.now().epoch_ms());
    }
    /// One pass; the blocks it showed.
    async fn pass(&self, fake: &mut Fake) -> Vec<String> {
        let before = fake.shown.len();
        let (_stop, stop) = watch::channel(false);
        pass(&self.store, &self.studium, Sender::Fake(fake), &stop)
            .await
            .unwrap();
        fake.shown[before..]
            .iter()
            .map(|shown| shown.block_id.clone())
            .collect()
    }
    /// A second connection to the store's file, for what Store does not expose.
    fn raw(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.directory.path().join("rhythm.sqlite3")).unwrap()
    }
    fn count(&self, table: &str) -> i64 {
        self.raw()
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
    }
    /// Quiet hours around this machine's current minute, or none.
    fn quiet(&self, on: bool) {
        let minutes = self.store().proactive_local_minutes().unwrap();
        let (start, end) = (
            (minutes + 24 * 60 - 1) % (24 * 60),
            (minutes + 2) % (24 * 60),
        );
        self.settings(|settings| {
            settings.quiet_hours.enabled = on;
            settings.quiet_hours.start = format!("{:02}:{:02}", start / 60, start % 60);
            settings.quiet_hours.end = format!("{:02}:{:02}", end / 60, end % 60);
        });
    }
    /// Uses up the shared three-per-ten-minutes window with seat alerts.
    fn fill_rate(&self) {
        for _ in 0..MAX_DELIVERY_ATTEMPTS {
            self.raw()
                .execute(
                    "INSERT INTO studium_alert_attempts(attempted_at) VALUES(strftime('%Y-%m-%dT%H:%M:%fZ','now'))",
                    [],
                )
                .unwrap();
        }
    }
    /// Turns 열람실 on (room 5 shown, the default) with preferred seats 12 and
    /// 14, and "집중과 함께 쓰기" as given.
    fn seats(&self, focus: bool) {
        let store = self.store();
        store.set_enabled(extensions::STUDIUM, true).unwrap();
        store.studium_save_favorites("5", &[14, 12]).unwrap();
        store.studium_save_focus(focus).unwrap();
    }
    /// A seat check the user started (the 지금 확인 path) against a scripted
    /// seat server, waited until it finished.
    async fn check(&self, server: &SeatServer) {
        crate::studium::commands::start_with_transport(
            &self.studium,
            &Arc::new(crate::operation_gate::AdmissionGate::default()),
            &std::sync::atomic::AtomicBool::new(false),
            &self.store,
            server.clone(),
        )
        .await
        .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(15), self.studium.wait())
            .await
            .expect("the seat check did not finish");
    }
    /// Empties the shared rate window, which runs on the real clock.
    fn clear_rate(&self) {
        self.raw()
            .execute_batch(
                "DELETE FROM studium_alert_attempts; DELETE FROM calendar_reminder_attempts;",
            )
            .unwrap();
    }
}

#[tokio::test]
async fn a_block_is_announced_once_from_ten_minutes_before_its_start() {
    let fixture = Fixture::new();
    let mut fake = Fake::default();
    fixture.before(0, 11);
    assert!(fixture.pass(&mut fake).await.is_empty(), "too early");
    fixture.before(0, 10);
    assert_eq!(fixture.pass(&mut fake).await, [fixture.id(0)]);
    let task = fixture
        .tasks
        .iter()
        .find(|task| task.id == fixture.blocks[0].task_id)
        .unwrap();
    let shown = &fake.shown[0];
    assert_eq!(shown.title, "곧 시작하는 블록");
    assert!(
        shown.body.starts_with(&format!("{}\n", task.title)),
        "{}",
        shown.body
    );
    assert_eq!(fixture.count("planner_block_reminders"), 1);
    assert_eq!(fixture.count("calendar_reminder_attempts"), 1);
    assert_eq!(
        fixture
            .store()
            .proactive_recent_delivery_attempts(600)
            .unwrap(),
        1,
        "shares the rate window"
    );
    // Latched for the rest of the window, and nothing once it starts.
    fixture.before(0, 1);
    assert!(fixture.pass(&mut fake).await.is_empty());
    fixture.before(0, 0);
    assert!(fixture.pass(&mut fake).await.is_empty());
    assert_eq!(fixture.count("calendar_reminder_attempts"), 1);
}

#[tokio::test]
async fn quiet_hours_hold_a_block_back_until_it_starts() {
    let fixture = Fixture::new();
    let mut fake = Fake::default();
    fixture.quiet(true);
    fixture.before(0, 10);
    assert!(fixture.pass(&mut fake).await.is_empty());
    assert_eq!(fixture.count("planner_block_reminders"), 0);
    assert_eq!(fixture.count("calendar_reminder_attempts"), 0);
    fixture.quiet(false);
    fixture.before(0, 4);
    assert_eq!(
        fixture.pass(&mut fake).await,
        [fixture.id(0)],
        "held back, not dropped"
    );

    // Held back until the next block starts, it is dropped.
    fixture.quiet(true);
    fixture.before(1, 1);
    assert!(fixture.pass(&mut fake).await.is_empty());
    fixture.quiet(false);
    fixture.before(1, 0);
    assert!(fixture.pass(&mut fake).await.is_empty(), "never sent late");
    assert_eq!(fixture.count("planner_block_reminders"), 1);
}

#[tokio::test]
async fn the_shared_rate_limit_holds_a_block_back_until_it_starts() {
    let fixture = Fixture::new();
    let mut fake = Fake::default();
    fixture.fill_rate();
    fixture.before(0, 10);
    assert!(fixture.pass(&mut fake).await.is_empty());
    assert_eq!(fixture.count("planner_block_reminders"), 0);
    assert_eq!(fixture.count("planner_block_reminder_tokens"), 0);
    fixture.clear_rate();
    fixture.before(0, 6);
    assert_eq!(fixture.pass(&mut fake).await, [fixture.id(0)]);

    fixture.fill_rate();
    fixture.before(1, 10);
    assert!(fixture.pass(&mut fake).await.is_empty());
    fixture.before(1, 0);
    fixture.clear_rate();
    assert!(fixture.pass(&mut fake).await.is_empty(), "never sent late");
    assert_eq!(fixture.count("planner_block_reminders"), 1);
}

#[tokio::test]
async fn block_reminders_need_the_planner_notifications_the_choice_and_permission() {
    let fixture = Fixture::new();
    let mut fake = Fake::default();
    fixture.before(0, 10);
    for extension in [extensions::PLANNER, extensions::PROACTIVE] {
        fixture.store().set_enabled(extension, false).unwrap();
        assert!(fixture.pass(&mut fake).await.is_empty(), "{extension} off");
        fixture.store().set_enabled(extension, true).unwrap();
    }
    fixture.settings(|settings| settings.notifications_enabled = false);
    assert!(
        fixture.pass(&mut fake).await.is_empty(),
        "notifications off"
    );
    fixture.settings(|settings| {
        settings.notifications_enabled = true;
        settings.block_reminders = false;
    });
    assert!(fixture.pass(&mut fake).await.is_empty(), "choice off");
    fixture.settings(|settings| settings.block_reminders = true);
    fake.authorization = "denied";
    assert!(fixture.pass(&mut fake).await.is_empty(), "OS denied");
    fake.authorization = "authorized";
    fake.full = true;
    assert!(
        fixture.pass(&mut fake).await.is_empty(),
        "no room to follow it"
    );
    fake.full = false;
    let (_stop, stopping) = watch::channel(true);
    pass(
        &fixture.store,
        &fixture.studium,
        Sender::Fake(&mut fake),
        &stopping,
    )
    .await
    .unwrap();
    assert!(fake.shown.is_empty(), "stopping");
    assert_eq!(
        fixture.count("planner_block_reminders"),
        0,
        "nothing latched"
    );
    assert_eq!(fixture.pass(&mut fake).await, [fixture.id(0)]);
}

#[tokio::test]
async fn only_a_planned_block_of_an_open_task_nobody_works_on_is_announced() {
    let fixture = Fixture::new();
    let mut fake = Fake::default();
    fixture.before(0, 10);
    let block = &fixture.blocks[0];
    let session = start_session(
        &fixture.store(),
        &PlannerSessionStart {
            task_id: block.task_id.clone(),
            block_id: Some(block.id.clone()),
        },
    )
    .unwrap();
    assert!(fixture.pass(&mut fake).await.is_empty(), "being worked on");
    let session = pause_session(&fixture.store(), &session.id, session.version).unwrap();
    assert!(fixture.pass(&mut fake).await.is_empty(), "paused on it");
    let session = resume_session(&fixture.store(), &session.id, session.version).unwrap();
    complete_session(&fixture.store(), &session.id, session.version).unwrap();
    assert!(fixture.pass(&mut fake).await.is_empty(), "done early");

    // A later block of a task already done.
    let next = 1;
    let task = Id::parse(&fixture.blocks[next].task_id).unwrap();
    fixture
        .store()
        .planner_write(|unit| {
            let current = tasks::get(unit, &task)?.unwrap();
            tasks::complete(unit, &task, current.version)
        })
        .unwrap();
    fixture.before(next, 10);
    assert!(fixture.pass(&mut fake).await.is_empty(), "task done");

    // A block of another open task still goes out.
    let other = (next + 1..fixture.blocks.len())
        .find(|&index| fixture.blocks[index].task_id != fixture.blocks[next].task_id)
        .expect("a block of another task");
    fixture.before(other, 10);
    assert_eq!(fixture.pass(&mut fake).await, [fixture.id(other)]);
}

#[tokio::test]
async fn a_click_token_opens_today_once_while_the_planner_is_on() {
    let fixture = Fixture::new();
    let mut fake = Fake::default();
    fixture.before(0, 10);
    fixture.pass(&mut fake).await;
    let token = fake.shown[0].token.clone();
    {
        let store = fixture.store();
        assert_eq!(
            store.planner_block_reminder_consume(&token).unwrap(),
            Some(fixture.id(0))
        );
        assert_eq!(
            store.planner_block_reminder_consume(&token).unwrap(),
            None,
            "one use"
        );
        assert_eq!(store.planner_block_reminder_consume("zz").unwrap(), None);
    }

    // Turning the planner or proactive extension off forgets the tokens.
    for (block, extension) in [(1, extensions::PLANNER), (2, extensions::PROACTIVE)] {
        fixture.clear_rate();
        fixture.before(block, 10);
        assert_eq!(fixture.pass(&mut fake).await, [fixture.id(block)]);
        let token = fake.shown.last().unwrap().token.clone();
        let store = fixture.store();
        store.set_enabled(extension, false).unwrap();
        store.set_enabled(extension, true).unwrap();
        assert_eq!(
            store.planner_block_reminder_consume(&token).unwrap(),
            None,
            "{extension}"
        );
    }

    // So does the next launch.
    fixture.clear_rate();
    fixture.before(3, 10);
    assert_eq!(fixture.pass(&mut fake).await, [fixture.id(3)]);
    let token = fake.shown.last().unwrap().token.clone();
    drop(
        Store::open_with_ports(
            &fixture.directory.path().join("rhythm.sqlite3"),
            PlannerPorts::pinned("Asia/Seoul").0,
        )
        .unwrap(),
    );
    assert_eq!(
        fixture
            .store()
            .planner_block_reminder_consume(&token)
            .unwrap(),
        None
    );
}

#[test]
fn text_shows_the_task_and_its_times_in_the_clock_format() {
    let at = |text: &str| Instant::parse_rfc3339(text).unwrap();
    let reminder = DueBlockReminder {
        block_id: "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55".into(),
        title: "보고서 쓰기".into(),
        start_at: at("2026-11-16T00:00:00Z"),
        end_at: at("2026-11-16T04:30:00Z"),
    };
    let seoul = chrono::FixedOffset::east_opt(9 * 3600).unwrap();
    assert_eq!(
        text_in(&reminder, "12h", None, &seoul),
        (
            "곧 시작하는 블록".into(),
            "보고서 쓰기\n오전 9:00–오후 1:30".into()
        )
    );
    assert_eq!(
        text_in(&reminder, "24h", None, &seoul).1,
        "보고서 쓰기\n09:00–13:30"
    );
    assert_eq!(
        text_in(
            &reminder,
            "24h",
            Some("로욜라 인벤툼 II · 빈 3석 · 08:52 기준"),
            &seoul
        )
        .1,
        "보고서 쓰기\n09:00–13:30\n로욜라 인벤툼 II · 빈 3석 · 08:52 기준",
        "the seat line comes last"
    );
    assert_eq!(
        text_in(&reminder, "24h", None, &chrono::Utc).1,
        "보고서 쓰기\n00:00–04:30"
    );
}

/// The seat line of a shown reminder, if it has one (its third line).
fn seat_line(shown: &Shown) -> Option<&str> {
    shown.body.lines().nth(2)
}

/// Room 5's state as a check `checked_ago` seconds ago would have left it,
/// on the real clock that stamps seat observations.
fn observed(status: &str, open: Option<Vec<u32>>, checked_ago: i64) -> RoomState {
    let now = chrono::Utc::now().timestamp();
    let stamp = |at: i64| {
        chrono::DateTime::from_timestamp(at, 0)
            .unwrap()
            .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    };
    let room = rooms::get("5").unwrap();
    let remaining = open.as_ref().map_or(7, |open| open.len() as u32);
    RoomState {
        room_id: "5".into(),
        status: status.into(),
        result: matches!(status, "ready" | "count_only").then(|| SeatData {
            total: room.capacity,
            used: room.capacity - remaining,
            remaining,
            source_time: stamp(now - checked_ago - 2),
            seat_numbers: open,
            source_url: room.url(),
            layout: None,
            layout_error: None,
        }),
        error: (status == "failed").then(|| "열람실 현황 행을 찾지 못했습니다.".into()),
        checked_at: Some(stamp(now - checked_ago)),
    }
}

#[tokio::test]
async fn a_fresh_seat_check_rides_on_the_reminder_and_the_reminder_asks_the_seat_server_nothing() {
    let fixture = Fixture::new();
    let mut fake = Fake::default();
    fixture.seats(false);
    let time = clock(0);
    let detail = SeatServer::new(vec![
        (COMMON, Reply::Html(summary(&time))),
        (
            "/SEAT/roomview5.asp?room_no=5",
            Reply::Html(map("5", &[14, 40], &time)),
        ),
    ]);
    fixture.check(&detail).await;
    let asked = detail.requests();
    assert_eq!(asked.len(), 3, "robots, the common page and room 5");

    // Off until the user turns "집중과 함께 쓰기" on.
    fixture.before(0, 10);
    assert_eq!(fixture.pass(&mut fake).await, [fixture.id(0)]);
    assert_eq!(seat_line(&fake.shown[0]), None);

    fixture.store().studium_save_focus(true).unwrap();
    fixture.clear_rate();
    fixture.before(1, 10);
    assert_eq!(fixture.pass(&mut fake).await, [fixture.id(1)]);
    let line = seat_line(&fake.shown[1]).expect("a fresh detail");
    assert!(
        line.starts_with("로욜라 인벤툼 II · 선호 좌석 12·14번 중 1석 빔 · 오")
            && line.ends_with(" 기준"),
        "{line}"
    );

    // A detail that failed leaves the common page's count, and never the
    // preferred seats.
    let count = SeatServer::new(vec![
        (COMMON, Reply::Html(summary(&clock(0)))),
        (
            "/SEAT/roomview5.asp?room_no=5",
            Reply::Error("synthetic timeout".to_owned().into()),
        ),
    ]);
    fixture.check(&count).await;
    assert_eq!(count.requests().len(), 3);
    fixture.clear_rate();
    fixture.before(2, 10);
    assert_eq!(fixture.pass(&mut fake).await, [fixture.id(2)]);
    let line = seat_line(&fake.shown[2]).expect("a fresh count");
    assert!(
        line.starts_with("로욜라 인벤툼 II · 빈 2석 · ") && line.ends_with(" 기준"),
        "{line}"
    );

    // The passes added no request and started no check: only the two the
    // user started ever reached the seat server.
    assert_eq!(detail.requests(), asked);
    assert_eq!(count.requests().len(), 3);
    assert_eq!(fixture.studium.started(), 2);
}

#[tokio::test]
async fn a_stale_failed_or_switched_off_observation_leaves_the_seat_line_out() {
    let fixture = Fixture::new();
    let mut fake = Fake::default();
    fixture.seats(true);
    let cases = [
        ("stale", observed("ready", Some(vec![14]), 11 * 60), None),
        ("failed", observed("failed", None, 30), None),
        (
            "열람실 off",
            observed("ready", Some(vec![14]), 30),
            Some(extensions::STUDIUM),
        ),
    ];
    for (block, (case, state, off)) in cases.into_iter().enumerate() {
        fixture.studium.set_observation(state);
        if let Some(extension) = off {
            fixture.store().set_enabled(extension, false).unwrap();
        }
        fixture.clear_rate();
        fixture.before(block, 10);
        assert_eq!(fixture.pass(&mut fake).await, [fixture.id(block)], "{case}");
        assert_eq!(seat_line(&fake.shown[block]), None, "{case}");
        if let Some(extension) = off {
            fixture.store().set_enabled(extension, true).unwrap();
        }
    }
    // The same observation, fresh and with everything on, does ride along.
    fixture.clear_rate();
    fixture.before(3, 10);
    assert_eq!(fixture.pass(&mut fake).await, [fixture.id(3)]);
    let line = seat_line(&fake.shown[3]).expect("fresh");
    assert!(
        line.starts_with("로욜라 인벤툼 II · 선호 좌석 12·14번 중 1석 빔 · "),
        "{line}"
    );
    assert_eq!(fixture.studium.started(), 0, "no seat check was started");
}
