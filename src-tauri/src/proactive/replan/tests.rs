//! 다시 맞추기 detection and alerts through a fake sender (PHASE3-PLAN B13,
//! DECISIONS D5, D27): what turns detection on and its five-minute cadence,
//! one alert per detected proposal, quiet hours and the shared rate limit
//! holding an alert back until the proposal expires, which proposals
//! qualify, what has to be on, the click token and the text, and how long a
//! pass over a hundred tasks takes (PHASE3-PLAN R9). The OS handoff itself is
//! not exercised.
use super::*;
use crate::extensions;
use crate::planner::commands::{
    approve_candidate, approve_replan_proposal, create_commitment, create_plan,
    list_replan_proposals, reject_replan_proposal, request_replan_proposal,
};
use crate::planner::model::{
    PlannerCommitmentCreate, PlannerPlanCreate, PlannerReplanProposal, PlannerReplanQuery,
    PlannerReplanRequest, PlannerTask,
};
use crate::planner::plan_tests::{enabled, from, planned_goal, weekdays, NOW};
use crate::planner::session_tests::approved;
use crate::storage::planner::{PlannerPorts, TestClock};
use crate::storage::proactive::{ProactiveSettings, MAX_DELIVERY_ATTEMPTS};
use crate::storage::Store;
use ohmydate_domain::Instant;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::sync::{Arc, MutexGuard};

const MINUTE_MS: i64 = 60_000;
const DAY_MS: i64 = 24 * 60 * MINUTE_MS;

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
    pub(super) proposal_id: String,
    pub(super) title: String,
    pub(super) body: String,
    pub(super) token: String,
}

/// An appointment over the first work block of [`approved`]'s plan (Monday
/// 2026-11-16, 09:40–11:10 in Seoul), so detection finds a conflict.
fn appointment(store: &Store, start_at: &str, end_at: &str) {
    create_commitment(
        store,
        &from::<PlannerCommitmentCreate>(json!({
            "title": "치과",
            "start_at": start_at,
            "end_at": end_at,
            "time_zone": "Asia/Seoul"
        })),
    )
    .unwrap();
}

/// The approved plan of [`approved`] with an appointment over its first work
/// block, the 알림·백그라운드 extension, notifications, detection and alerts
/// on. The clock stands at Friday 2026-11-13, 21:00 in Seoul. Detection finds
/// the conflict and, with the work pushed back, a deadline risk (it measures
/// with P90): two proposals, the day's cap.
struct Fixture {
    directory: tempfile::TempDir,
    store: SharedStore,
    clock: Arc<TestClock>,
    plan_id: String,
    tasks: Vec<PlannerTask>,
}
impl Fixture {
    fn new() -> Self {
        let (directory, store, clock) = enabled();
        let (version, tasks) = approved(&store);
        store.set_enabled(extensions::PROACTIVE, true).unwrap();
        appointment(
            &store,
            "2026-11-16T00:40:00.000Z",
            "2026-11-16T02:10:00.000Z",
        );
        let fixture = Self {
            directory,
            store: Arc::new(Mutex::new(store)),
            clock,
            plan_id: version.plan_id,
            tasks,
        };
        fixture.settings(|settings| {
            settings.notifications_enabled = true;
            settings.quiet_hours.enabled = false;
            settings.replan_detection = true;
            settings.replan_alerts = true;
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
    /// The pending proposals, newest first (listing expires the stale ones).
    fn pending(&self) -> Vec<PlannerReplanProposal> {
        list_replan_proposals(
            &self.store(),
            &from::<PlannerReplanQuery>(json!({ "state": "pending" })),
        )
        .unwrap()
        .items
    }
    /// A detection pass now; the proposals pending after it, oldest first:
    /// the conflict, then the deadline risk.
    fn detect(&self) -> Vec<PlannerReplanProposal> {
        assert!(Detection::default()
            .wake(&self.store, std::time::Instant::now())
            .unwrap());
        let mut pending = self.pending();
        pending.reverse();
        let kinds: Vec<&str> = pending
            .iter()
            .map(|proposal| proposal.trigger.kind)
            .collect();
        assert_eq!(kinds, ["commitment_conflict", "deadline_risk"]);
        pending
    }
    /// What the alert of `proposal` says.
    fn body(&self, proposal: &PlannerReplanProposal) -> String {
        let why = match proposal.trigger.kind {
            "commitment_conflict" => "약속과 겹치는 블록이 있습니다.",
            "deadline_risk" => "마감까지 시간이 빠듯한 할 일이 있습니다.",
            kind => unreachable!("{kind}"),
        };
        let titles: Vec<&str> = proposal
            .trigger
            .affected_task_ids
            .iter()
            .map(|id| {
                self.tasks
                    .iter()
                    .find(|task| &task.id == id)
                    .unwrap()
                    .title
                    .as_str()
            })
            .collect();
        match titles.as_slice() {
            [only] => format!("{why}\n{only}"),
            [first, rest @ ..] => format!("{why}\n{first} 외 {}개", rest.len()),
            [] => unreachable!("a proposal names the tasks it affects"),
        }
    }
    /// One pass; the proposals it showed.
    async fn pass(&self, fake: &mut Fake) -> Vec<String> {
        let before = fake.shown.len();
        let (_stop, stop) = watch::channel(false);
        pass(&self.store, Sender::Fake(fake), &stop).await.unwrap();
        fake.shown[before..]
            .iter()
            .map(|shown| shown.proposal_id.clone())
            .collect()
    }
    fn ids(proposals: &[PlannerReplanProposal]) -> Vec<String> {
        proposals
            .iter()
            .map(|proposal| proposal.id.clone())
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
    /// A click token for `proposal` written straight into the table, as a
    /// reservation would; the token itself.
    fn plant(&self, proposal: &str, seed: u32) -> String {
        let token = format!("{seed:064x}");
        self.raw()
            .execute(
                "INSERT INTO planner_replan_alert_tokens(token_hash,proposal_id,expires_at,created_at)
                 VALUES(?1,?2,strftime('%Y-%m-%dT%H:%M:%fZ','now','+30 minutes'),strftime('%Y-%m-%dT%H:%M:%fZ','now'))",
                rusqlite::params![format!("{:x}", Sha256::digest(token.as_bytes())), proposal],
            )
            .unwrap();
        token
    }
    fn state_of(&self, proposal: &str) -> String {
        self.raw()
            .query_row(
                "SELECT state FROM replan_proposal WHERE id=?1",
                [proposal],
                |row| row.get(0),
            )
            .unwrap()
    }
}

#[test]
fn detection_runs_once_chosen_and_then_every_five_minutes() {
    let fixture = Fixture::new();
    let mut detection = Detection::default();
    let start = std::time::Instant::now();
    let mut wake = |after: Duration| detection.wake(&fixture.store, start + after).unwrap();
    let second = Duration::from_secs(1);

    fixture.settings(|settings| settings.replan_detection = false);
    assert!(!wake(Duration::ZERO), "off until chosen");
    assert_eq!(fixture.store().planner_detect_replans().unwrap(), None);
    assert!(fixture.pending().is_empty(), "nothing written while off");

    fixture.settings(|settings| settings.replan_detection = true);
    assert!(wake(Duration::ZERO), "the first wake once chosen");
    assert_eq!(fixture.pending().len(), 2);
    assert!(!wake(DETECTION_INTERVAL - second));
    assert!(wake(DETECTION_INTERVAL), "five minutes later");
    assert_eq!(
        fixture.pending().len(),
        2,
        "a pending proposal of the plan and reason is kept, not doubled"
    );
    assert!(!wake(DETECTION_INTERVAL * 2 - second));

    // Detection notifies nobody, so the 알림·백그라운드 extension and
    // notifications do not matter.
    fixture
        .store()
        .set_enabled(extensions::PROACTIVE, false)
        .unwrap();
    assert!(wake(DETECTION_INTERVAL * 2));
    fixture
        .store()
        .set_enabled(extensions::PROACTIVE, true)
        .unwrap();

    // The planner off stops it; on again, the next wake runs a pass.
    fixture
        .store()
        .set_enabled(extensions::PLANNER, false)
        .unwrap();
    assert!(!wake(DETECTION_INTERVAL * 3));
    fixture
        .store()
        .set_enabled(extensions::PLANNER, true)
        .unwrap();
    assert!(wake(DETECTION_INTERVAL * 3 + second * 15));

    // So does the choice.
    fixture.settings(|settings| settings.replan_detection = false);
    assert!(!wake(DETECTION_INTERVAL * 4 + second * 15));
    fixture.settings(|settings| settings.replan_detection = true);
    assert!(wake(DETECTION_INTERVAL * 4 + second * 30));
}

#[tokio::test]
async fn a_detected_proposal_is_announced_once() {
    let fixture = Fixture::new();
    let mut fake = Fake::default();
    assert!(
        fixture.pass(&mut fake).await.is_empty(),
        "nothing detected yet"
    );
    let proposals = fixture.detect();
    assert_eq!(
        fixture.pass(&mut fake).await,
        Fixture::ids(&proposals),
        "oldest first"
    );
    for (shown, proposal) in fake.shown.iter().zip(&proposals) {
        assert_eq!(shown.title, "다시 맞추기 제안");
        assert_eq!(shown.body, fixture.body(proposal));
    }
    assert_eq!(fixture.count("planner_replan_alerts"), 2);
    assert_eq!(fixture.count("calendar_reminder_attempts"), 2);
    assert_eq!(
        fixture
            .store()
            .proactive_recent_delivery_attempts(600)
            .unwrap(),
        2,
        "shares the rate window"
    );

    // Latched: neither a later pass nor a later detection sends them again.
    fixture.advance(30 * MINUTE_MS);
    assert!(fixture.pass(&mut fake).await.is_empty());
    assert_eq!(Fixture::ids(&fixture.detect()), Fixture::ids(&proposals));
    assert!(fixture.pass(&mut fake).await.is_empty());
    assert_eq!(fixture.count("calendar_reminder_attempts"), 2);
}

#[tokio::test]
async fn quiet_hours_hold_a_proposal_back_until_it_expires() {
    let fixture = Fixture::new();
    let mut fake = Fake::default();
    fixture.quiet(true);
    let proposals = fixture.detect();
    assert!(fixture.pass(&mut fake).await.is_empty());
    assert_eq!(fixture.count("planner_replan_alerts"), 0);
    assert_eq!(fixture.count("calendar_reminder_attempts"), 0);
    fixture.quiet(false);
    fixture.advance(DAY_MS - MINUTE_MS);
    assert_eq!(
        fixture.pass(&mut fake).await,
        Fixture::ids(&proposals),
        "held back, not dropped"
    );

    // Held back until it expires, it is dropped.
    let fixture = Fixture::new();
    fixture.quiet(true);
    fixture.detect();
    assert!(fixture.pass(&mut fake).await.is_empty());
    fixture.quiet(false);
    fixture.advance(DAY_MS);
    assert!(
        fixture.pass(&mut fake).await.is_empty(),
        "never after it expires"
    );
    assert_eq!(fixture.count("planner_replan_alerts"), 0);
}

#[tokio::test]
async fn the_shared_rate_limit_holds_a_proposal_back_until_it_expires() {
    let fixture = Fixture::new();
    let mut fake = Fake::default();
    fixture.fill_rate();
    let proposals = fixture.detect();
    assert!(fixture.pass(&mut fake).await.is_empty());
    assert_eq!(fixture.count("planner_replan_alerts"), 0);
    assert_eq!(fixture.count("planner_replan_alert_tokens"), 0);
    fixture.clear_rate();
    fixture.advance(60 * MINUTE_MS);
    assert_eq!(fixture.pass(&mut fake).await, Fixture::ids(&proposals));

    let fixture = Fixture::new();
    fixture.fill_rate();
    fixture.detect();
    assert!(fixture.pass(&mut fake).await.is_empty());
    fixture.advance(DAY_MS);
    fixture.clear_rate();
    assert!(
        fixture.pass(&mut fake).await.is_empty(),
        "never after it expires"
    );
    assert_eq!(fixture.count("planner_replan_alerts"), 0);
}

#[tokio::test]
async fn only_a_pending_detected_proposal_of_a_plan_unchanged_is_announced() {
    // A user's own request is not announced; the detected one beside it is.
    let fixture = Fixture::new();
    let mut fake = Fake::default();
    let asked = request_replan_proposal(
        &fixture.store(),
        &from::<PlannerReplanRequest>(
            json!({ "plan_id": fixture.plan_id, "reason": "dependency_change" }),
        ),
    )
    .unwrap();
    assert!(fixture.pass(&mut fake).await.is_empty(), "requested");
    assert!(Detection::default()
        .wake(&fixture.store, std::time::Instant::now())
        .unwrap());
    // The request counts toward the day's two, so detection adds one.
    let detected: Vec<String> = fixture
        .pending()
        .into_iter()
        .map(|proposal| proposal.id)
        .filter(|id| *id != asked.id)
        .collect();
    assert_eq!(detected.len(), 1);
    assert_eq!(fixture.pass(&mut fake).await, detected);

    // A rejected one is not.
    let fixture = Fixture::new();
    let proposals = fixture.detect();
    let rejected = &proposals[0];
    reject_replan_proposal(&fixture.store(), &rejected.id, None, rejected.version).unwrap();
    assert_eq!(
        fixture.pass(&mut fake).await,
        [proposals[1].id.clone()],
        "rejected"
    );

    // Nor one whose plan moved to another version since, though nothing has
    // expired it yet. Past midnight in Seoul the day's cap allows a request.
    let fixture = Fixture::new();
    let proposals = fixture.detect();
    fixture.advance(3 * 60 * MINUTE_MS + MINUTE_MS);
    let asked = request_replan_proposal(
        &fixture.store(),
        &from::<PlannerReplanRequest>(json!({ "plan_id": fixture.plan_id })),
    )
    .unwrap();
    approve_replan_proposal(
        &fixture.store(),
        &asked.id,
        None,
        asked.availability_version,
    )
    .unwrap();
    for proposal in &proposals {
        assert_eq!(fixture.state_of(&proposal.id), "pending");
    }
    assert!(fixture.pass(&mut fake).await.is_empty(), "plan moved on");
    assert_eq!(fixture.count("planner_replan_alerts"), 0);
}

#[tokio::test]
async fn alerts_need_the_planner_notifications_the_choice_and_permission() {
    let fixture = Fixture::new();
    let mut fake = Fake::default();
    let proposals = fixture.detect();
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
        settings.replan_alerts = false;
    });
    assert!(fixture.pass(&mut fake).await.is_empty(), "choice off");
    fixture.settings(|settings| settings.replan_alerts = true);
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
    pass(&fixture.store, Sender::Fake(&mut fake), &stopping)
        .await
        .unwrap();
    assert!(fake.shown.is_empty(), "stopping");
    assert_eq!(fixture.count("planner_replan_alerts"), 0, "nothing latched");

    // Detection need not be on: what it found while on still goes out.
    fixture.settings(|settings| settings.replan_detection = false);
    assert_eq!(fixture.pass(&mut fake).await, Fixture::ids(&proposals));
}

#[tokio::test]
async fn a_click_token_opens_the_proposal_once_while_the_planner_is_on() {
    let fixture = Fixture::new();
    let mut fake = Fake::default();
    let proposal = fixture.detect().remove(0);
    fixture.pass(&mut fake).await;
    let token = fake.shown[0].token.clone();
    {
        let store = fixture.store();
        assert_eq!(
            store.planner_replan_alert_consume(&token).unwrap(),
            Some(proposal.id.clone())
        );
        assert_eq!(
            store.planner_replan_alert_consume(&token).unwrap(),
            None,
            "one use"
        );
        assert_eq!(store.planner_replan_alert_consume("zz").unwrap(), None);
        let token = fixture.plant(&proposal.id, 1);
        assert_eq!(
            store.planner_replan_alert_consume(&token).unwrap(),
            Some(proposal.id.clone()),
            "a planted token works"
        );
    }

    // Turning the planner or proactive extension off forgets the tokens.
    for (seed, extension) in [(2, extensions::PLANNER), (3, extensions::PROACTIVE)] {
        let token = fixture.plant(&proposal.id, seed);
        let store = fixture.store();
        store.set_enabled(extension, false).unwrap();
        store.set_enabled(extension, true).unwrap();
        assert_eq!(
            store.planner_replan_alert_consume(&token).unwrap(),
            None,
            "{extension}"
        );
    }
    // With notifications off a click goes nowhere.
    let token = fixture.plant(&proposal.id, 4);
    fixture.settings(|settings| settings.notifications_enabled = false);
    assert_eq!(
        fixture
            .store()
            .planner_replan_alert_consume(&token)
            .unwrap(),
        None
    );
    fixture.settings(|settings| settings.notifications_enabled = true);

    // So does the next launch.
    let token = fixture.plant(&proposal.id, 5);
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
            .planner_replan_alert_consume(&token)
            .unwrap(),
        None
    );
}

#[test]
fn text_says_why_and_names_the_tasks() {
    let alert = |kind, titles: &[&str]| DueReplanAlert {
        proposal_id: "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55".into(),
        kind,
        titles: titles.iter().map(ToString::to_string).collect(),
        expires_at: Instant::from_epoch_ms(0).unwrap(),
    };
    assert_eq!(
        text(&alert(
            ReplanTriggerKind::CommitmentConflict,
            &["보고서 쓰기"]
        )),
        (
            "다시 맞추기 제안".into(),
            "약속과 겹치는 블록이 있습니다.\n보고서 쓰기".into()
        )
    );
    assert_eq!(
        text(&alert(
            ReplanTriggerKind::DeadlineRisk,
            &["자료 조사", "초안", "검토"]
        ))
        .1,
        "마감까지 시간이 빠듯한 할 일이 있습니다.\n자료 조사 외 2개"
    );
    assert_eq!(
        text(&alert(ReplanTriggerKind::EarlyCompletion, &[])).1,
        "예상보다 빨리 끝나 가는 할 일이 있습니다."
    );
}

/// PHASE3-PLAN R9: a detection pass runs the scheduler inside the store's
/// write transaction, holding Store. This times passes over a plan of 100
/// tasks over 90 days: with nothing to find, with an appointment over its
/// first block, and four days on with every block until then missed. The
/// numbers are printed, not asserted (`--nocapture` shows them).
#[test]
fn detection_over_a_hundred_tasks_is_timed() {
    let (_directory, store, clock) = enabled();
    weekdays(&store);
    let mut ids = Vec::new();
    for index in 0..34_u32 {
        // Dues spread over the horizon, from 3 to 88 days ahead.
        let day = 3 + index * 85 / 33;
        let due = Instant::from_epoch_ms(1_794_571_200_000 + i64::from(day) * DAY_MS)
            .unwrap()
            .to_rfc3339();
        let (_goal, tasks) = planned_goal(&store, &format!("과제 {index}"), &due);
        ids.extend(tasks.into_iter().map(|task| task.id));
    }
    ids.truncate(100);
    let plan = create_plan(
        &store,
        &from::<PlannerPlanCreate>(json!({
            "scope": { "task_ids": ids },
            "horizon": { "start": NOW, "end": "2027-02-11T12:00:00.000Z" }
        })),
    )
    .unwrap();
    let version = approve_candidate(
        &store,
        &plan.id,
        &plan.candidates[0].id,
        None,
        plan.availability_version,
    )
    .unwrap();
    let first = &version.blocks[0];
    let mut settings = store.proactive_settings().unwrap();
    settings.replan_detection = true;
    store.proactive_save_settings(&settings).unwrap();
    let store: SharedStore = Arc::new(Mutex::new(store));
    let pending = || {
        list_replan_proposals(
            &store.lock().unwrap(),
            &from::<PlannerReplanQuery>(json!({ "state": "pending" })),
        )
        .unwrap()
        .items
        .len()
    };
    let timed = || {
        let started = std::time::Instant::now();
        assert!(Detection::default()
            .wake(&store, std::time::Instant::now())
            .unwrap());
        started.elapsed()
    };

    let quiet = timed();
    let quiet_made = pending();
    appointment(&store.lock().unwrap(), &first.start_at, &first.end_at);
    let conflict = timed();
    let conflict_made = pending();
    clock.advance_ms(4 * DAY_MS);
    let missed = timed();
    let missed_made = pending();
    eprintln!(
        "detection over 100 tasks and {} blocks: nothing to find {quiet:?} ({quiet_made} pending), \
         an appointment over the first block {conflict:?} ({conflict_made} pending), \
         four days of missed blocks {missed:?} ({missed_made} pending)",
        version.blocks.len()
    );
    assert_eq!(quiet_made, 0);
    assert!(conflict_made >= 1, "the appointment is found");
}
