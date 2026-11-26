//! 과부하 주 알림 through a fake sender (PHASE4-PLAN B21, DECISIONS D5, D42):
//! the day's check from 09:00 in the owner's zone and once a day, across
//! launches too; the earliest overloaded week not announced yet, this week
//! included, and nothing for a tight one; quiet hours and the shared rate
//! limit holding the alert back to a later wake; what has to be on; the click
//! token; a day whose weeks cannot be read; and the text. The OS handoff
//! itself is not exercised.
use super::*;
use crate::extensions;
use crate::planner::commands::{create_commitment, create_task, set_task_estimate};
use crate::planner::model::{PlannerCommitmentCreate, PlannerTaskCreate, PlannerTaskEstimateInput};
use crate::planner::plan_tests::{from, weekdays};
use crate::storage::planner::{temp_planner_store, PlannerPorts, TestClock};
use crate::storage::proactive::{ProactiveSettings, MAX_DELIVERY_ATTEMPTS, OVERLOAD_WEEKS};
use crate::storage::Store;
use ohmydate_app::overview::{self, LoadLevel, OverviewWeek};
use ohmydate_domain::CalendarDate;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::sync::{Arc, MutexGuard};

const MINUTE_MS: i64 = 60_000;
const HOUR_MS: i64 = 60 * MINUTE_MS;
const DAY_MS: i64 = 24 * HOUR_MS;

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
    pub(super) week_start: String,
    pub(super) title: String,
    pub(super) body: String,
    pub(super) token: String,
}

/// The 계획, 학기 and 알림·백그라운드 extensions, notifications and the
/// "과부하 주 알림" choice on, quiet hours off, weekdays 09:00–18:00 in Seoul
/// with at most 240 minutes of focus a day (1,200 a week). The clock stands
/// at Friday 2026-11-13, 21:00 in Seoul: this week (from 9 November) has no
/// time left, the next (from 16 November) is the first with any.
struct Fixture {
    directory: tempfile::TempDir,
    store: SharedStore,
    clock: Arc<TestClock>,
}
impl Fixture {
    fn new() -> Self {
        let (directory, store, clock) = temp_planner_store();
        for extension in [
            extensions::PLANNER,
            extensions::SEMESTER,
            extensions::PROACTIVE,
        ] {
            store.set_enabled(extension, true).unwrap();
        }
        weekdays(&store);
        let fixture = Self {
            directory,
            store: Arc::new(Mutex::new(store)),
            clock,
        };
        fixture.settings(|settings| {
            settings.notifications_enabled = true;
            settings.quiet_hours.enabled = false;
        });
        fixture.choice(true);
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
    /// "과부하 주 알림" in 설정 › 학기.
    fn choice(&self, on: bool) {
        let store = self.store();
        let mut settings = store.semester_settings().unwrap();
        settings.overload_alerts = on;
        store.semester_save_settings(&settings).unwrap();
    }
    /// An open task due at `due_at` with a P50 of `minutes`.
    fn task(&self, title: &str, due_at: &str, minutes: i64) {
        let store = self.store();
        let made = create_task(
            &store,
            &from::<PlannerTaskCreate>(json!({ "title": title, "due_at": due_at })),
        )
        .unwrap();
        set_task_estimate(
            &store,
            &made.id,
            &from::<PlannerTaskEstimateInput>(json!({ "p50_minutes": minutes })),
            made.version,
        )
        .unwrap();
    }
    /// The core's loads of the four weeks a check reads now.
    fn weeks(&self) -> Vec<OverviewWeek> {
        let store = self.store();
        let today = store.planner_now().epoch_ms();
        // Seoul has no clock change: its day starts at 15:00Z.
        let day = CalendarDate::parse("1970-01-01")
            .unwrap()
            .checked_add_days((today + 9 * HOUR_MS).div_euclid(DAY_MS))
            .unwrap();
        store
            .planner_read(|unit| overview::weeks(unit, &day.to_string(), OVERLOAD_WEEKS))
            .unwrap()
            .weeks
    }
    fn levels(&self) -> Vec<LoadLevel> {
        self.weeks().iter().map(|week| week.level).collect()
    }
    /// One pass under the account's switch, as a desktop of a Rhythm 계정
    /// runs it; the weeks it showed.
    async fn pass_on_account(&self, fake: &mut Fake) -> Vec<String> {
        let before = fake.shown.len();
        let (_stop, stop) = watch::channel(false);
        pass(
            &self.store,
            Sender::Fake(fake),
            &stop,
            OverloadChoice::Account,
        )
        .await
        .unwrap();
        fake.shown[before..]
            .iter()
            .map(|shown| shown.week_start.clone())
            .collect()
    }
    /// The account's 과부하 주 switch (`server_settings`, 서버가 확인합니다).
    fn account_choice(&self, on: bool) {
        let store = self.store();
        let mut settings = store.server_settings().unwrap();
        settings.overload_check = on;
        store.server_save_settings(&settings).unwrap();
    }
    /// One pass; the weeks it showed.
    async fn pass(&self, fake: &mut Fake) -> Vec<String> {
        let before = fake.shown.len();
        let (_stop, stop) = watch::channel(false);
        pass(
            &self.store,
            Sender::Fake(fake),
            &stop,
            OverloadChoice::Device,
        )
        .await
        .unwrap();
        fake.shown[before..]
            .iter()
            .map(|shown| shown.week_start.clone())
            .collect()
    }
    fn advance(&self, ms: i64) {
        self.clock.advance_ms(ms);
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
    /// The last day whose check is done.
    fn checked_on(&self) -> Option<String> {
        self.raw()
            .query_row(
                "SELECT checked_on FROM planner_overload_check WHERE id=1",
                [],
                |row| row.get(0),
            )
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
    /// Empties the shared rate window, which runs on the real clock.
    fn clear_rate(&self) {
        self.raw()
            .execute_batch(
                "DELETE FROM studium_alert_attempts; DELETE FROM calendar_reminder_attempts;",
            )
            .unwrap();
    }
    /// A click token for `week` written straight into the table, as a
    /// reservation would; the token itself.
    fn plant(&self, week: &str, seed: u32) -> String {
        let token = format!("{seed:064x}");
        self.raw()
            .execute(
                "INSERT INTO planner_overload_alert_tokens(token_hash,week_start,expires_at,created_at)
                 VALUES(?1,?2,strftime('%Y-%m-%dT%H:%M:%fZ','now','+30 minutes'),strftime('%Y-%m-%dT%H:%M:%fZ','now'))",
                rusqlite::params![format!("{:x}", Sha256::digest(token.as_bytes())), week],
            )
            .unwrap();
        token
    }
}

/// 30 hours due next Friday, against the 20 hours that week has.
fn overloaded_next_week(fixture: &Fixture) {
    fixture.task("기말 보고서", "2026-11-20T09:00:00.000Z", 1_800);
    let weeks = fixture.weeks();
    assert_eq!(
        (weeks[1].start.to_string(), weeks[1].available_min),
        ("2026-11-16".to_owned(), 1_200)
    );
    assert_eq!(
        fixture.levels(),
        [
            LoadLevel::Clear,
            LoadLevel::Overloaded,
            LoadLevel::Clear,
            LoadLevel::Clear
        ]
    );
}

#[tokio::test]
async fn the_earliest_overloaded_week_goes_out_at_the_first_wake_from_nine_once_a_day() {
    let fixture = Fixture::new();
    let mut fake = Fake::default();
    overloaded_next_week(&fixture);
    assert_eq!(fixture.pass(&mut fake).await, ["2026-11-16"]);
    assert_eq!(fake.shown[0].title, "과부하 예상 주");
    assert_eq!(
        fake.shown[0].body,
        "다음 주(11월 16일–11월 22일)는 할 일이 쓸 수 있는 시간을 넘습니다.\n\
         할 일 30시간 · 쓸 수 있는 시간 20시간"
    );
    assert_eq!(fixture.count("planner_overload_alerts"), 1);
    assert_eq!(fixture.count("planner_overload_alert_tokens"), 1);
    assert_eq!(fixture.count("calendar_reminder_attempts"), 1);
    assert_eq!(
        fixture
            .store()
            .proactive_recent_delivery_attempts(600)
            .unwrap(),
        1,
        "shares the rate window"
    );
    assert_eq!(fixture.checked_on().as_deref(), Some("2026-11-13"));

    // Once a day: a week overloaded later that day waits for the next one,
    // also after a relaunch.
    fixture.task("발표 준비", "2026-11-27T09:00:00.000Z", 1_800);
    assert!(fixture.pass(&mut fake).await.is_empty(), "the day is done");
    let relaunched: SharedStore = Arc::new(Mutex::new(
        Store::open_with_ports(
            &fixture.directory.path().join("rhythm.sqlite3"),
            PlannerPorts::pinned("Asia/Seoul").0,
        )
        .unwrap(),
    ));
    let (_stop, stop) = watch::channel(false);
    pass(
        &relaunched,
        Sender::Fake(&mut fake),
        &stop,
        OverloadChoice::Device,
    )
    .await
    .unwrap();
    assert_eq!(fake.shown.len(), 1, "nor after a relaunch");
    drop(relaunched);

    // Saturday 08:59 in Seoul is a new day, before nine.
    fixture.advance(12 * HOUR_MS - MINUTE_MS);
    assert!(fixture.pass(&mut fake).await.is_empty(), "before nine");
    assert_eq!(fixture.checked_on().as_deref(), Some("2026-11-13"));
    // At 09:00 the next week is still overloaded but announced; the week
    // after it is new.
    fixture.advance(MINUTE_MS);
    assert_eq!(fixture.pass(&mut fake).await, ["2026-11-23"]);
    assert_eq!(
        fake.shown[1].body,
        "2주 뒤(11월 23일–11월 29일)는 할 일이 쓸 수 있는 시간을 넘습니다.\n\
         할 일 30시간 · 쓸 수 있는 시간 20시간"
    );
    assert!(fixture.pass(&mut fake).await.is_empty());
    assert_eq!(fixture.checked_on().as_deref(), Some("2026-11-14"));

    // Sunday: both weeks are latched, so the day is done with nothing sent.
    fixture.advance(DAY_MS);
    assert!(fixture.pass(&mut fake).await.is_empty());
    assert_eq!(fixture.checked_on().as_deref(), Some("2026-11-15"));
    // Monday: the first of them is this week now, overloaded and latched.
    fixture.advance(DAY_MS);
    assert_eq!(fixture.levels()[..2], [LoadLevel::Overloaded; 2]);
    assert!(fixture.pass(&mut fake).await.is_empty());
    assert_eq!(fixture.count("planner_overload_alerts"), 2);
    assert_eq!(fixture.count("calendar_reminder_attempts"), 2);
}

#[tokio::test]
async fn only_an_overloaded_week_goes_out_and_this_week_counts() {
    let fixture = Fixture::new();
    let mut fake = Fake::default();
    // 18 of next week's 20 hours: tight, not overloaded.
    fixture.task("기말 보고서", "2026-11-20T09:00:00.000Z", 1_080);
    assert_eq!(fixture.levels()[1], LoadLevel::Tight);
    assert!(fixture.pass(&mut fake).await.is_empty());
    assert_eq!(fixture.count("planner_overload_alerts"), 0);
    assert_eq!(
        fixture.checked_on().as_deref(),
        Some("2026-11-13"),
        "nothing to announce: the day is done"
    );

    // Saturday 09:00: an hour past its due counts this week, which has no
    // time left.
    fixture.advance(12 * HOUR_MS);
    fixture.task("실험 정리", "2026-11-12T09:00:00.000Z", 60);
    assert_eq!(
        fixture.levels()[..2],
        [LoadLevel::Overloaded, LoadLevel::Tight]
    );
    assert_eq!(fixture.pass(&mut fake).await, ["2026-11-09"]);
    assert_eq!(
        fake.shown[0].body,
        "이번 주(11월 9일–11월 15일)는 할 일이 쓸 수 있는 시간을 넘습니다.\n\
         할 일 1시간 · 쓸 수 있는 시간 없음"
    );
}

#[tokio::test]
async fn quiet_hours_and_the_shared_rate_limit_hold_the_alert_back_to_a_later_wake() {
    let fixture = Fixture::new();
    let mut fake = Fake::default();
    overloaded_next_week(&fixture);
    fixture.quiet(true);
    assert!(fixture.pass(&mut fake).await.is_empty());
    assert_eq!(fixture.count("planner_overload_alerts"), 0);
    assert_eq!(fixture.count("calendar_reminder_attempts"), 0);
    assert_eq!(fixture.checked_on(), None, "the day is not done");
    fixture.quiet(false);
    assert_eq!(fixture.pass(&mut fake).await, ["2026-11-16"], "held back");

    let fixture = Fixture::new();
    overloaded_next_week(&fixture);
    fixture.fill_rate();
    assert!(fixture.pass(&mut fake).await.is_empty());
    assert_eq!(fixture.count("planner_overload_alerts"), 0);
    assert_eq!(fixture.count("planner_overload_alert_tokens"), 0);
    assert_eq!(fixture.checked_on(), None);
    fixture.clear_rate();
    fixture.advance(30 * MINUTE_MS);
    assert_eq!(fixture.pass(&mut fake).await, ["2026-11-16"]);

    // Held back through a day, it goes out the next.
    let fixture = Fixture::new();
    overloaded_next_week(&fixture);
    fixture.quiet(true);
    assert!(fixture.pass(&mut fake).await.is_empty());
    fixture.advance(12 * HOUR_MS);
    fixture.quiet(false);
    assert_eq!(fixture.pass(&mut fake).await, ["2026-11-16"]);
    assert_eq!(fixture.checked_on().as_deref(), Some("2026-11-14"));
}

#[tokio::test]
async fn nothing_is_checked_or_sent_while_anything_it_needs_is_off() {
    // Nothing overloaded: a check would make the day done, so a day still
    // open shows that none ran.
    let fixture = Fixture::new();
    let mut fake = Fake::default();
    for extension in [
        extensions::PLANNER,
        extensions::SEMESTER,
        extensions::PROACTIVE,
    ] {
        fixture.store().set_enabled(extension, false).unwrap();
        assert!(fixture.pass(&mut fake).await.is_empty(), "{extension} off");
        fixture.store().set_enabled(extension, true).unwrap();
    }
    fixture.settings(|settings| settings.notifications_enabled = false);
    assert!(
        fixture.pass(&mut fake).await.is_empty(),
        "notifications off"
    );
    fixture.settings(|settings| settings.notifications_enabled = true);
    fixture.choice(false);
    assert!(fixture.pass(&mut fake).await.is_empty(), "choice off");
    assert_eq!(fixture.checked_on(), None, "no check ran");
    fixture.choice(true);
    assert!(fixture.pass(&mut fake).await.is_empty());
    assert_eq!(fixture.checked_on().as_deref(), Some("2026-11-13"));

    // An overloaded week the sender cannot take is not reserved.
    let fixture = Fixture::new();
    overloaded_next_week(&fixture);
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
        Sender::Fake(&mut fake),
        &stopping,
        OverloadChoice::Device,
    )
    .await
    .unwrap();
    assert!(fake.shown.is_empty(), "stopping");
    assert_eq!(
        fixture.count("planner_overload_alerts"),
        0,
        "nothing latched"
    );
    assert_eq!(fixture.checked_on(), None);
    assert_eq!(fixture.pass(&mut fake).await, ["2026-11-16"]);
}

#[tokio::test]
async fn a_day_whose_weeks_cannot_be_read_fails_once() {
    let fixture = Fixture::new();
    let mut fake = Fake::default();
    overloaded_next_week(&fixture);
    let made = create_commitment(
        &fixture.store(),
        &from::<PlannerCommitmentCreate>(json!({
            "title": "세미나",
            "start_at": "2026-11-16T01:00:00.000Z",
            "end_at": "2026-11-16T02:00:00.000Z",
            "rrule": "FREQ=WEEKLY;COUNT=4",
            "time_zone": "Asia/Seoul"
        })),
    )
    .unwrap();
    // A rule no build of the planner writes, as a newer one might.
    fixture
        .raw()
        .execute(
            "UPDATE commitment_event SET rrule='FREQ=SECONDLY' WHERE id=?1",
            [&made.id],
        )
        .unwrap();
    let (_stop, stop) = watch::channel(false);
    assert!(pass(
        &fixture.store,
        Sender::Fake(&mut fake),
        &stop,
        OverloadChoice::Device
    )
    .await
    .is_err());
    assert_eq!(fixture.checked_on().as_deref(), Some("2026-11-13"));
    assert!(
        fixture.pass(&mut fake).await.is_empty(),
        "not again that day"
    );
    assert!(fake.shown.is_empty());
}

#[tokio::test]
async fn a_click_token_opens_the_week_once_while_the_planner_and_semester_are_on() {
    let fixture = Fixture::new();
    let mut fake = Fake::default();
    overloaded_next_week(&fixture);
    fixture.pass(&mut fake).await;
    let token = fake.shown[0].token.clone();
    {
        let store = fixture.store();
        assert_eq!(
            store.planner_overload_alert_consume(&token).unwrap(),
            Some("2026-11-16".into())
        );
        assert_eq!(
            store.planner_overload_alert_consume(&token).unwrap(),
            None,
            "one use"
        );
        assert_eq!(store.planner_overload_alert_consume("zz").unwrap(), None);
        let token = fixture.plant("2026-11-16", 1);
        assert_eq!(
            store.planner_overload_alert_consume(&token).unwrap(),
            Some("2026-11-16".into()),
            "a planted token works"
        );
    }

    // Turning the planner, 학기 or proactive extension off forgets the tokens.
    for (seed, extension) in [
        (2, extensions::PLANNER),
        (3, extensions::SEMESTER),
        (4, extensions::PROACTIVE),
    ] {
        let token = fixture.plant("2026-11-16", seed);
        let store = fixture.store();
        store.set_enabled(extension, false).unwrap();
        store.set_enabled(extension, true).unwrap();
        assert_eq!(
            store.planner_overload_alert_consume(&token).unwrap(),
            None,
            "{extension}"
        );
    }
    // Other extensions keep them.
    let token = fixture.plant("2026-11-16", 5);
    {
        let store = fixture.store();
        store.set_enabled(extensions::CALENDAR, false).unwrap();
        assert_eq!(
            store.planner_overload_alert_consume(&token).unwrap(),
            Some("2026-11-16".into())
        );
    }
    // With notifications off a click goes nowhere.
    let token = fixture.plant("2026-11-16", 6);
    fixture.settings(|settings| settings.notifications_enabled = false);
    assert_eq!(
        fixture
            .store()
            .planner_overload_alert_consume(&token)
            .unwrap(),
        None
    );
    fixture.settings(|settings| settings.notifications_enabled = true);

    // So does the next launch.
    let token = fixture.plant("2026-11-16", 7);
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
            .planner_overload_alert_consume(&token)
            .unwrap(),
        None
    );
}

#[test]
fn text_names_the_week_and_its_time() {
    let alert = |weeks_ahead, start: &str, end: &str, owed_min, available_min| DueOverloadAlert {
        day: CalendarDate::parse("2026-11-13").unwrap(),
        week_start: CalendarDate::parse(start).unwrap(),
        week_end: CalendarDate::parse(end).unwrap(),
        weeks_ahead,
        level: LoadLevel::Overloaded,
        owed_min,
        available_min,
    };
    assert_eq!(
        text(&alert(0, "2026-11-09", "2026-11-15", 90, 0)),
        (
            "과부하 예상 주".into(),
            "이번 주(11월 9일–11월 15일)는 할 일이 쓸 수 있는 시간을 넘습니다.\n\
             할 일 1시간 30분 · 쓸 수 있는 시간 없음"
                .into()
        )
    );
    assert_eq!(
        text(&alert(1, "2026-11-30", "2026-12-06", 1_800, 1_200)).1,
        "다음 주(11월 30일–12월 6일)는 할 일이 쓸 수 있는 시간을 넘습니다.\n\
         할 일 30시간 · 쓸 수 있는 시간 20시간"
    );
    assert_eq!(
        text(&alert(3, "2026-12-28", "2027-01-03", 45, 40)).1,
        "3주 뒤(12월 28일–1월 3일)는 할 일이 쓸 수 있는 시간을 넘습니다.\n\
         할 일 45분 · 쓸 수 있는 시간 40분"
    );
}

/// F2a: a desktop of a Rhythm 계정, which takes no server push, checks under
/// the account's switch (`server_settings.overload_check`, 서버가 확인합니다)
/// rather than this device's, so the week the account's server pushes to the
/// phones reaches it too, from the plans that sync, through this device's
/// notifications, quiet hours and latch.
#[tokio::test]
async fn a_rhythm_accounts_desktop_checks_under_the_accounts_switch() {
    let fixture = Fixture::new();
    let mut fake = Fake::default();
    overloaded_next_week(&fixture);
    // The account's switch off: nothing, whatever this device's says.
    assert!(fixture.pass_on_account(&mut fake).await.is_empty());
    assert_eq!(fixture.checked_on(), None, "nothing was read");
    // On, with this device's own off: the week goes out once.
    fixture.choice(false);
    fixture.account_choice(true);
    assert_eq!(fixture.pass_on_account(&mut fake).await, ["2026-11-16"]);
    assert_eq!(fake.shown[0].title, "과부하 예상 주");
    assert!(fixture.pass_on_account(&mut fake).await.is_empty(), "once");
    // This device's notifications stay this device's.
    fixture.advance(DAY_MS);
    fixture.task("발표 준비", "2026-11-27T09:00:00.000Z", 1_800);
    fixture.settings(|settings| settings.notifications_enabled = false);
    assert!(fixture.pass_on_account(&mut fake).await.is_empty());
}
