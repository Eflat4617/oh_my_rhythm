//! The property test of device sync (task B29; PHASE5-PLAN §2.11 "속성"):
//! random use-cases on three devices (tasks, dependencies, notes,
//! appointments, hours, a plan and its approval, focus sessions, notice
//! states, settings, an extension, interests, 내 값으로 되돌리기), rounds in
//! random order through a network that fails (a request lost, an answer
//! lost once or for good, a request sent twice, a change stream cut short,
//! another device's round first, a device offline), the clocks apart, and
//! the person's choices (a backup restored and its two choices, a server
//! restored to a backup, the third device's first enable or 서버 자료로
//! 시작, a device disconnected and paired again). After every step and at
//! the end the invariants of docs/SYNC.md:
//!
//! * I3: every batch the server takes is checked as it lands: the server's
//!   digest at that rev is the pushing device's committed state's, which
//!   keeps the foreign keys and the planner's rules (`Link::watch_pushes`);
//!   and every rev of every epoch was checked.
//! * I4: a ledger of every value field a use-case wrote on a device. Each
//!   must reach the server (some batch held it), stay in that device's
//!   conflict log, or its record be deleted, unless the person replaced the
//!   device's records (이 기기를 서버에 맞추기, 서버 자료로 시작, a restore).
//! * I5: no batch makes a deleted record live again but a restore's upload
//!   or the person making the same key anew (an interest added again), and
//!   what a person deleted is deleted on the server at the end: while sync
//!   watched, and while it was off for a record of the base the device kept
//!   of the server's epoch then (disconnected, or restored from a backup;
//!   DECISIONS D66), and any deletion time.
//! * I6: at the end every device runs two rounds without changes and holds
//!   the server's digest (`converge`).
//! * 합치기 미리 보기: a 합치기 step reads the preview first, and the entries
//!   it says the merge writes to the conflict log (in all and by record
//!   type) are the entries the merge then logs (lane Z found them apart:
//!   Z4, Z5).
//! * I7: a failed round leaves its device as it was, or its apply committed
//!   whole: then the device's books hold at its new cursor (DECISIONS D71).
//!   A round whose cursor stayed pulled nothing, and its apply changed
//!   nothing either: the planner's repair leaves this device's own state as
//!   it is (a revert it would take back is refused, a lost approval is
//!   numbered once).
//!
//! Every other seed (the odd ones) gives its devices small limits on a
//! push's requests (`Link::SMALL`): a batch over 2 KiB goes in parts and a
//! commit (DECISIONS D67), and every other round's faults on a push hit
//! the commit instead of the first request.
//!
//! The books of a device in `on` or `paused`: its shadow is the server's
//! records at its cursor (at cursor 0, a base it kept: the server's records
//! at that base's newest rev), and every record it has not marked is its
//! shadow's (so every change was marked, and every apply was whole). Rounds
//! of a device in any other state make no request (I1, I12), a disconnected
//! device's too.
//!
//! Each seed draws its steps up front; a failing list of steps is cut down
//! to the fewest that still fail before the test panics with them. The
//! environment can change the run: `DEVICE_SYNC_SIMULATION_SEEDS` (how many
//! seeds, default [`SEEDS`]), `DEVICE_SYNC_SIMULATION_STEPS` (steps per
//! seed, default [`STEPS`]), `DEVICE_SYNC_SIMULATION_SEED` (the first
//! seed).
use std::collections::{BTreeMap, BTreeSet};
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::Arc;

use rhythm_device_sync::{canonical, Body, Policy, State};
use serde_json::{json, Value};

use super::tests::rows_of;
use super::{converge, Device, Fault, Hook, Link, Logged, Sim};
use crate::device_sync::conflicts;
use crate::device_sync::records::kind;
use crate::device_sync::records::rhythm_tests::{article, catalog};
use crate::device_sync::round::RoundError;
use crate::extensions::STUDIUM;
use crate::planner::commands::{
    answer_intake, approve_candidate, approve_draft, complete_session, complete_task,
    create_commitment, create_note, create_plan, create_task, delete_commitment, delete_note,
    delete_task, get_availability, get_plan, pause_session, put_availability, resume_session,
    start_intake, start_session, update_commitment, update_note, update_task,
};
use crate::planner::model::{
    PlannerAvailabilityPut, PlannerCommitmentCreate, PlannerCommitmentPatch, PlannerIntakeAnswer,
    PlannerIntakeStart, PlannerNoteCreate, PlannerNotePatch, PlannerPlanCreate,
    PlannerSessionStart, PlannerTaskCreate, PlannerTaskPatch,
};
use crate::planner::plan_tests::from;
use crate::storage::device_sync::SyncState;
use crate::storage::personalization::PersonalInterestInput;
use crate::storage::planner::TestClock;
use crate::storage::Store;

/// Seeds the ordinary test run draws (PHASE5-PLAN §2.11 asks for 64; this
/// many keeps `cargo test` within seconds, the environment asks for more).
const SEEDS: u64 = 8;
/// Steps each seed draws.
const STEPS: usize = 40;
/// The first seed.
const FIRST_SEED: u64 = 0x05ee_db29;
/// The most runs a failing seed spends on cutting its steps down.
const SHRINK_RUNS: usize = 150;

const MINUTE_MS: i64 = 60_000;
const DAY_MS: i64 = 24 * 60 * MINUTE_MS;
const DEVICES: usize = 3;
const NAMES: [&str; DEVICES] = ["노트북", "데스크톱", "태블릿"];
const NOTICES: u8 = 5;
const INTERESTS: [&str; 3] = ["인공지능", "교환학생", "장학금"];

/// A deterministic source of steps (SplitMix64).
struct Draw(u64);

impl Draw {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(n).unwrap()).unwrap()
    }

    fn small(&mut self) -> u8 {
        u8::try_from(self.next() % 200).unwrap()
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

#[derive(Clone, Copy, Debug)]
enum TaskField {
    Title,
    Description,
    Priority,
}

#[derive(Clone, Copy, Debug)]
enum Focus {
    Pause,
    Resume,
    Complete,
}

#[derive(Clone, Copy, Debug)]
enum Notice {
    Read,
    Unread,
    Save,
    Unsave,
    Like,
    Dislike,
    NoFeedback,
    Trash,
    Restore,
    Purge,
}

/// How the network fails the next round of a device.
#[derive(Clone, Copy, Debug)]
enum Net {
    PullLost,
    PushLost,
    AnswerLost,
    AnswerLostForGood,
    PushTwice,
    PullTwice,
    StreamCut,
    /// Another device's round lands before this one's push.
    Overtaken(usize),
}

/// One step. Picks are indices into what the device holds when the step
/// runs (modulo its length), so a step keeps its meaning when steps before
/// it are cut.
#[derive(Clone, Copy, Debug)]
enum Op {
    NewTask {
        on: usize,
        value: u8,
    },
    EditTask {
        on: usize,
        pick: usize,
        field: TaskField,
        value: u8,
    },
    CompleteTask {
        on: usize,
        pick: usize,
    },
    DeleteTask {
        on: usize,
        pick: usize,
    },
    Depend {
        on: usize,
        pick: usize,
        value: u8,
    },
    NewNote {
        on: usize,
        value: u8,
    },
    EditNote {
        on: usize,
        pick: usize,
        value: u8,
    },
    DeleteNote {
        on: usize,
        pick: usize,
    },
    NewAppointment {
        on: usize,
        day: u8,
        value: u8,
    },
    MoveAppointment {
        on: usize,
        pick: usize,
        day: u8,
    },
    DeleteAppointment {
        on: usize,
        pick: usize,
    },
    Hours {
        on: usize,
        variant: u8,
    },
    Plan {
        on: usize,
        value: u8,
    },
    Approve {
        on: usize,
        pick: usize,
        candidate: usize,
    },
    StartFocus {
        on: usize,
        pick: usize,
    },
    FocusEvent {
        on: usize,
        pick: usize,
        event: Focus,
    },
    NoticeArrives {
        on: usize,
        notice: u8,
    },
    NoticeState {
        on: usize,
        pick: usize,
        action: Notice,
    },
    Theme {
        on: usize,
        value: u8,
    },
    ClockFormat {
        on: usize,
        value: u8,
    },
    Studium {
        on: usize,
        enabled: bool,
    },
    Interest {
        on: usize,
        name: usize,
        add: bool,
    },
    Revert {
        on: usize,
        pick: usize,
    },
    Round {
        on: usize,
        net: Option<Net>,
    },
    Offline {
        on: usize,
        offline: bool,
    },
    Advance {
        on: usize,
        minutes: u16,
    },
    Backup {
        on: usize,
    },
    Restore {
        on: usize,
        from: usize,
    },
    Choose {
        on: usize,
        upload: bool,
    },
    ServerBackup,
    ServerRestore,
    /// 이 기기 연결 끊기.
    Disconnect {
        on: usize,
    },
    /// A device with sync off (the third before its first enable, or one
    /// disconnected) pairs if it has to and turns sync on: 합치기, or 서버
    /// 자료로 시작.
    Join {
        on: usize,
        from_server: bool,
    },
}

impl Op {
    fn draw(draw: &mut Draw) -> Self {
        let on = draw.below(DEVICES);
        // Picks favour the oldest few records, which every device holds, so
        // devices meet on the same ones.
        let pick = if draw.chance(70) {
            draw.below(3)
        } else {
            draw.below(64)
        };
        let value = draw.small();
        let roll = draw.below(1000);
        match roll {
            0..60 => Op::NewTask { on, value },
            60..160 => Op::EditTask {
                on,
                pick,
                field: [
                    TaskField::Title,
                    TaskField::Description,
                    TaskField::Priority,
                ][draw.below(3)],
                value,
            },
            160..175 => Op::CompleteTask { on, pick },
            175..200 => Op::DeleteTask { on, pick },
            200..220 => Op::Depend { on, pick, value },
            220..240 => Op::NewNote { on, value },
            240..265 => Op::EditNote { on, pick, value },
            265..275 => Op::DeleteNote { on, pick },
            275..300 => Op::NewAppointment {
                on,
                day: value % 14,
                value,
            },
            300..320 => Op::MoveAppointment {
                on,
                pick,
                day: value % 14,
            },
            320..330 => Op::DeleteAppointment { on, pick },
            330..350 => Op::Hours {
                on,
                variant: value % 4,
            },
            350..375 => Op::Plan { on, value },
            375..420 => Op::Approve {
                on,
                pick,
                candidate: draw.below(3),
            },
            420..440 => Op::StartFocus { on, pick },
            440..470 => Op::FocusEvent {
                on,
                pick,
                event: [Focus::Pause, Focus::Resume, Focus::Complete][draw.below(3)],
            },
            470..500 => Op::NoticeArrives {
                on,
                notice: value % NOTICES,
            },
            500..560 => Op::NoticeState {
                on,
                pick,
                action: [
                    Notice::Read,
                    Notice::Unread,
                    Notice::Save,
                    Notice::Unsave,
                    Notice::Like,
                    Notice::Dislike,
                    Notice::NoFeedback,
                    Notice::Trash,
                    Notice::Restore,
                    Notice::Purge,
                ][draw.below(10)],
            },
            560..580 => Op::Theme {
                on,
                value: value % 3,
            },
            580..590 => Op::ClockFormat {
                on,
                value: value % 2,
            },
            590..600 => Op::Studium {
                on,
                enabled: draw.chance(50),
            },
            600..620 => Op::Interest {
                on,
                name: draw.below(INTERESTS.len()),
                add: draw.chance(60),
            },
            620..640 => Op::Revert { on, pick },
            640..890 => Op::Round {
                on,
                net: draw.chance(40).then(|| match draw.below(8) {
                    0 => Net::PullLost,
                    1 => Net::PushLost,
                    2 => Net::AnswerLost,
                    3 => Net::AnswerLostForGood,
                    4 => Net::PushTwice,
                    5 => Net::PullTwice,
                    6 => Net::StreamCut,
                    _ => Net::Overtaken((on + 1 + draw.below(DEVICES - 1)) % DEVICES),
                }),
            },
            890..910 => Op::Offline {
                on,
                offline: draw.chance(50),
            },
            910..925 => Op::Advance {
                on,
                minutes: u16::from(value) * 7,
            },
            925..945 => Op::Backup { on },
            945..960 => Op::Restore {
                on,
                from: draw.below(DEVICES),
            },
            960..985 => Op::Choose {
                on,
                upload: draw.chance(50),
            },
            985..991 => Op::ServerBackup,
            991..998 => Op::ServerRestore,
            _ => Op::Join {
                on: 2,
                from_server: draw.chance(25),
            },
        }
    }
}

/// What a seed runs: its steps, then the choice each device in `choose` makes
/// at the end (upload or match the server).
#[derive(Clone, Debug)]
struct Script {
    seed: u64,
    ops: Vec<Op>,
    upload_at_end: [bool; DEVICES],
    /// Pushes go in parts once over 2 KiB (`Link::SMALL`).
    parts: bool,
}

impl Script {
    fn draw(seed: u64, steps: usize) -> Self {
        let mut draw = Draw(seed);
        let mut ops: Vec<Op> = (0..steps).map(|_| Op::draw(&mut draw)).collect();
        // The third device joins once somewhere in the run (or at the end).
        let at = draw.below(steps + 1);
        ops.insert(
            at,
            Op::Join {
                on: 2,
                from_server: draw.chance(20),
            },
        );
        let upload_at_end = [draw.chance(50), draw.chance(50), draw.chance(50)];
        // Drawn after everything above, so a seed keeps the steps it drew
        // before devices could disconnect: in half the runs one device
        // leaves somewhere (이 기기 연결 끊기) and mostly pairs again later;
        // the end pairs the rest.
        if draw.chance(50) {
            let on = draw.below(DEVICES);
            let at = draw.below(ops.len() + 1);
            ops.insert(at, Op::Disconnect { on });
            if draw.chance(70) {
                let back = at + 1 + draw.below(ops.len() - at);
                ops.insert(
                    back,
                    Op::Join {
                        on,
                        from_server: draw.chance(20),
                    },
                );
            }
        }
        Script {
            seed,
            ops,
            upload_at_end,
            // Not drawn: a seed's steps stay what they were before parts.
            parts: seed % 2 == 1,
        }
    }
}

/// What the runs did, for the report.
#[derive(Clone, Debug, Default)]
struct Stats {
    /// Use-cases by step name: (ran, refused).
    by_step: BTreeMap<String, (usize, usize)>,
    steps: usize,
    used: usize,
    refused: usize,
    rounds: usize,
    failed_rounds: usize,
    faults: usize,
    pushes: usize,
    conflicts: usize,
    replans: usize,
    choices: usize,
    restores: usize,
    server_restores: usize,
    disconnects: usize,
    /// Batches sent in parts and committed (commit requests).
    commits: usize,
    /// Failed rounds whose apply had committed (DECISIONS D71).
    applied_then_failed: usize,
    /// 합치기 미리 보기s whose count of what goes to the conflict log was
    /// held against the merge after it, and the entries those merges logged.
    previews: usize,
    previewed_conflicts: usize,
}

impl Stats {
    fn add(&mut self, other: &Stats) {
        for (name, (used, refused)) in &other.by_step {
            let entry = self.by_step.entry(name.clone()).or_default();
            entry.0 += used;
            entry.1 += refused;
        }
        self.steps += other.steps;
        self.used += other.used;
        self.refused += other.refused;
        self.rounds += other.rounds;
        self.failed_rounds += other.failed_rounds;
        self.faults += other.faults;
        self.pushes += other.pushes;
        self.conflicts += other.conflicts;
        self.replans += other.replans;
        self.choices += other.choices;
        self.restores += other.restores;
        self.server_restores += other.server_restores;
        self.disconnects += other.disconnects;
        self.commits += other.commits;
        self.applied_then_failed += other.applied_then_failed;
        self.previews += other.previews;
        self.previewed_conflicts += other.previewed_conflicts;
    }
}

type Projection = BTreeMap<(String, String), Body>;
type Shadow = BTreeMap<(String, String), (bool, Option<String>)>;
type Key = (String, String);

/// A device's records and books before a step.
#[derive(Debug, PartialEq)]
struct Snapshot {
    projection: Projection,
    cursor: i64,
    shadow: Shadow,
    marks: BTreeSet<Key>,
}

/// The server's records in one epoch: what it began with and every batch
/// after, by rev.
#[derive(Default)]
struct Epoch {
    start: u64,
    initial: BTreeMap<Key, State>,
    batches: BTreeMap<u64, Vec<(usize, rhythm_device_sync::Record)>>,
    /// The head when the server was restored away from this epoch.
    end: Option<u64>,
}

impl Epoch {
    fn at(&self, rev: u64) -> BTreeMap<Key, State> {
        let mut records = self.initial.clone();
        for (_, batch) in self.batches.range(..=rev) {
            for (_, record) in batch {
                records.insert(
                    (
                        record.kind.as_str().to_owned(),
                        record.key.as_str().to_owned(),
                    ),
                    record.state.clone(),
                );
            }
        }
        records
    }
}

/// A device's I4 ledger entry: (type, key, field).
type Field = (String, String, String);

struct World {
    sim: Sim,
    devices: Vec<Arc<Device>>,
    clocks: [i64; DEVICES],
    scratch: tempfile::TempDir,
    backups: Vec<Option<PathBuf>>,
    server_backup: Option<(PathBuf, String, u64)>,
    epochs: BTreeMap<String, Epoch>,
    /// How many of each device's pushes were read.
    read: [usize; DEVICES],
    /// I4: what each device's person wrote and is not yet found.
    ledger: [BTreeMap<Field, Option<Value>>; DEVICES],
    /// Every entry each device's conflict log has held.
    logged: [BTreeSet<Logged>; DEVICES],
    /// Records a person deleted (I5): deleted on the server at the end.
    deletions: BTreeSet<(usize, Key)>,
    /// Records a person made anew on a device (absent, then present).
    made: BTreeSet<(usize, Key)>,
    /// Records the server holds deleted, by tombstone or `deleted_at`.
    tombstones: BTreeSet<Key>,
    soft_deleted: BTreeSet<Key>,
    /// Ever deleted on the server, in any epoch (I4's "its record was deleted").
    ever_deleted: BTreeSet<Key>,
    /// A device whose upload of a restore is still on its way (I5's exception).
    uploading: [bool; DEVICES],
    /// A token that reads the server's status whichever device is paired.
    observer: String,
    /// The server's epoch now.
    epoch: String,
    /// The devices push with small limits: batches over 2 KiB go in parts.
    parts: bool,
    trace: Vec<String>,
    stats: Stats,
}

fn version(value: &Value) -> u32 {
    u32::try_from(value["version"].as_u64().unwrap_or(1)).unwrap()
}

fn id(value: &Value) -> String {
    value["id"].as_str().unwrap_or_default().to_owned()
}

fn chosen(list: &[Value], pick: usize) -> Option<&Value> {
    (!list.is_empty()).then(|| &list[pick % list.len()])
}

fn live(device: &Device, kind: &str) -> Vec<Value> {
    rows_of(device, kind)
        .into_iter()
        .filter(|row| row["deleted_at"].is_null())
        .collect()
}

fn iso(ms: i64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms)
        .unwrap()
        .format("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

/// The notices of board `one` this device holds, by external id.
fn notices(device: &Device) -> Vec<i64> {
    device.with(notices_of)
}

fn notices_of(store: &Store) -> Vec<i64> {
    crate::device_sync::records::tests::with_connection(store, |connection| {
        let mut statement = connection
            .prepare("SELECT id FROM documents WHERE source_id='one' ORDER BY external_id")
            .unwrap();
        let ids = statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        ids
    })
}

fn hours(variant: u8) -> PlannerAvailabilityPut {
    let (start, end, days) = match variant {
        0 => ("09:00", "18:00", 1..=5),
        1 => ("10:00", "20:00", 1..=5),
        2 => ("09:00", "18:00", 1..=6),
        _ => ("13:00", "22:00", 0..=6),
    };
    let rules: Vec<Value> = days
        .map(|weekday| json!({ "weekday": weekday, "start_local": start, "end_local": end, "kind": "work" }))
        .collect();
    from(json!({
        "time_zone": "Asia/Seoul",
        "rules": rules,
        "exceptions": [],
        "prefs": {
            "max_daily_focus_min": 240, "break_after_min": 90, "break_min": 10,
            "day_start_local": "08:00", "day_end_local": "23:00", "risk_level": "p50"
        }
    }))
}

/// A 계획 세우기 through the commands, and a plan of its goal over the next
/// two weeks.
fn plan(store: &Store, now: i64, value: u8) -> Option<()> {
    let session = start_intake(
        store,
        &from::<PlannerIntakeStart>(json!({ "input": {
            "title": format!("목표 {value}"),
            "deliverable": "보고서",
            "due_at": iso(now + 10 * DAY_MS),
            "estimated_scope": "medium",
            "current_progress": "시작 전"
        } })),
    )
    .ok()?;
    let answers: Vec<PlannerIntakeAnswer> = from(json!([
        { "question_key": "availability_confirmed", "action": "answer", "value": true }
    ]));
    let session = answer_intake(store, &session.id, &answers, session.version).ok()?;
    let approval = approve_draft(store, &session.id, session.version).ok()?;
    create_plan(
        store,
        &from::<PlannerPlanCreate>(json!({
            "scope": { "goal_id": approval.session.goal_id },
            "horizon": { "start": iso(now), "end": iso(now + 14 * DAY_MS) }
        })),
    )
    .ok()?;
    Some(())
}

impl World {
    async fn new(parts: bool) -> Self {
        let sim = Sim::new();
        let a = sim.first(NAMES[0]).await;
        a.link.watch_pushes();
        let small = |device: &Device| {
            if parts {
                device.link.set_batch_limits(Link::SMALL);
            }
        };
        small(&a);
        // What both of the first two devices hold from the start: the
        // hours, a task, a note, an appointment, a plan of a goal (so both
        // can approve it apart), and two notices, one read.
        a.with(|store| {
            catalog(store);
            let version = get_availability(store).unwrap().version;
            put_availability(store, &hours(0), version).unwrap();
            create_task(
                store,
                &from::<PlannerTaskCreate>(json!({ "title": "처음 할 일" })),
            )
            .unwrap();
            create_note(
                store,
                &from::<PlannerNoteCreate>(json!({ "title": "처음 노트", "body_md": "- 하나" })),
            )
            .unwrap();
            create_commitment(
                store,
                &from::<PlannerCommitmentCreate>(json!({
                    "title": "처음 약속",
                    "start_at": iso(TestClock::START_MS + DAY_MS),
                    "end_at": iso(TestClock::START_MS + DAY_MS + 60 * MINUTE_MS),
                    "time_zone": "Asia/Seoul"
                })),
            )
            .unwrap();
            plan(store, TestClock::START_MS, 0).unwrap();
            for notice in 0..2 {
                store
                    .upsert_article(
                        "one",
                        &article(&format!("n{notice}"), &format!("공지 {notice}")),
                        false,
                    )
                    .unwrap();
            }
            let first = notices_of(store)[0];
            store.set_document_state(first, Some(true), None).unwrap();
        });
        a.synced().await;
        let b = sim.copy(&a, NAMES[1]).await;
        b.link.watch_pushes();
        small(&b);
        b.synced().await;
        let c = sim.paired(NAMES[2]).await;
        c.link.watch_pushes();
        small(&c);
        c.with(|store| {
            catalog(store);
            create_task(
                store,
                &from::<PlannerTaskCreate>(json!({ "title": "태블릿의 일" })),
            )
            .unwrap();
            store
                .upsert_article("one", &article("n0", "공지 0"), false)
                .unwrap();
        });
        let observer = sim.observer().await;
        let epoch = sim.status_by(&observer).await.epoch;
        let mut world = World {
            sim,
            devices: vec![Arc::new(a), Arc::new(b), Arc::new(c)],
            clocks: [TestClock::START_MS; DEVICES],
            scratch: tempfile::tempdir().unwrap(),
            backups: vec![None; DEVICES],
            server_backup: None,
            epochs: BTreeMap::new(),
            read: [0; DEVICES],
            ledger: Default::default(),
            logged: Default::default(),
            deletions: BTreeSet::new(),
            made: BTreeSet::new(),
            tombstones: BTreeSet::new(),
            soft_deleted: BTreeSet::new(),
            ever_deleted: BTreeSet::new(),
            uploading: [false; DEVICES],
            observer,
            epoch: epoch.clone(),
            parts,
            trace: Vec::new(),
            stats: Stats::default(),
        };
        world.epochs.insert(epoch, Epoch::default());
        world.follow().unwrap();
        // Something for the restores to go back to from the first step.
        world.step(Op::ServerBackup).await.unwrap();
        world.step(Op::Backup { on: 0 }).await.unwrap();
        world.stats = Stats::default();
        world
    }

    fn device(&self, on: usize) -> &Device {
        &self.devices[on]
    }

    /// The server's status, whichever device is paired.
    async fn status(&self) -> rhythm_device_sync::wire::Status {
        self.sim.status_by(&self.observer).await
    }

    /// The records a device with sync off holds a base of (DECISIONS D66):
    /// its shadow's live records when that is of the server's epoch now, so a
    /// merge reads one it no longer holds as its deletion.
    fn base(&self, on: usize) -> BTreeSet<Key> {
        let device = self.device(on);
        if device.state() != SyncState::Off {
            return BTreeSet::new();
        }
        let epoch: Option<String> = device.query(|connection| {
            connection
                .query_row("SELECT epoch FROM device_sync_config", [], |row| row.get(0))
                .unwrap()
        });
        if epoch.as_deref() != Some(self.epoch.as_str()) {
            return BTreeSet::new();
        }
        device
            .shadow()
            .into_iter()
            .filter(|(_, (deleted, _, _))| !deleted)
            .map(|(key, _)| key)
            .collect()
    }

    fn snapshot(&self, on: usize) -> Snapshot {
        let device = self.device(on);
        Snapshot {
            projection: device.projection(),
            cursor: device.cursor(),
            shadow: device
                .shadow()
                .into_iter()
                .map(|(key, (deleted, body, _))| (key, (deleted, body)))
                .collect(),
            marks: device.marks().into_iter().collect(),
        }
    }

    /// Reads the batches the server took since the last call: I3 for each,
    /// the server's history, and I5 as they land.
    fn follow(&mut self) -> Result<(), String> {
        let mut landed = Vec::new();
        for (on, device) in self.devices.iter().enumerate() {
            let pushes = device.link.pushes.lock().unwrap();
            for pushed in &pushes[self.read[on]..] {
                landed.push((on, pushed.clone()));
            }
            self.read[on] = pushes.len();
        }
        landed.sort_by(|a, b| (&a.1.epoch, a.1.rev).cmp(&(&b.1.epoch, b.1.rev)));
        for (on, pushed) in landed {
            pushed
                .matched
                .clone()
                .map_err(|reason| format!("I3 (from {}): {reason}", NAMES[on]))?;
            let epoch = self
                .epochs
                .get_mut(&pushed.epoch)
                .ok_or_else(|| format!("a batch under an unknown epoch {}", pushed.epoch))?;
            if epoch.batches.contains_key(&pushed.rev) {
                // The same batch again: its answer was lost (I9).
                continue;
            }
            self.stats.pushes += 1;
            for record in &pushed.records {
                let key = (
                    record.kind.as_str().to_owned(),
                    record.key.as_str().to_owned(),
                );
                match &record.state {
                    State::Deleted => {
                        self.tombstones.insert(key.clone());
                        self.ever_deleted.insert(key);
                    }
                    State::Live(body) => {
                        let fields = body.fields();
                        let deleted = fields.get("deleted_at").is_some_and(|at| !at.is_null());
                        let made = self.made.contains(&(on, key.clone()));
                        if self.tombstones.remove(&key) && !self.uploading[on] && !made {
                            return Err(format!(
                                "I5: {} brought {} {} back after its deletion",
                                NAMES[on], key.0, key.1
                            ));
                        }
                        if deleted {
                            self.soft_deleted.insert(key.clone());
                            self.ever_deleted.insert(key);
                        } else if self.soft_deleted.remove(&key) && !self.uploading[on] {
                            return Err(format!(
                                "I5: {} cleared deleted_at of {} {}",
                                NAMES[on], key.0, key.1
                            ));
                        }
                    }
                }
            }
            epoch.batches.insert(
                pushed.rev,
                pushed
                    .records
                    .into_iter()
                    .map(|record| (on, record))
                    .collect(),
            );
        }
        Ok(())
    }

    /// The books of every device in `on` or `paused`.
    fn books(&self) -> Result<(), String> {
        for on in 0..DEVICES {
            self.books_of(on)?;
        }
        Ok(())
    }

    fn books_of(&self, on: usize) -> Result<(), String> {
        let device = self.device(on);
        let state = device.state();
        if !matches!(state, SyncState::On | SyncState::Paused) {
            return Ok(());
        }
        let name = NAMES[on];
        let epoch: String = device.query(|connection| {
            connection
                .query_row("SELECT epoch FROM device_sync_config", [], |row| row.get(0))
                .unwrap()
        });
        let snapshot = self.snapshot(on);
        let mut cursor = u64::try_from(device.cursor()).unwrap();
        if cursor == 0 {
            // A first merge not applied yet: nothing of the server's, or a
            // base the device kept (DECISIONS D66), the server's records at
            // that base's newest rev.
            cursor = device
                .shadow()
                .values()
                .map(|(_, _, rev)| u64::try_from(*rev).unwrap())
                .max()
                .unwrap_or(0);
        }
        let server = if cursor == 0 {
            BTreeMap::new()
        } else {
            self.epochs
                .get(&epoch)
                .ok_or_else(|| format!("{name} syncs under an unknown epoch"))?
                .at(cursor)
        };
        for (key, state) in &server {
            let held = snapshot.shadow.get(key);
            let expected = (
                state.is_deleted(),
                state.body().map(|body| body.as_str().to_owned()),
            );
            if held != Some(&expected) {
                return Err(format!(
                    "{name}'s shadow of {} {} is not the server's at its cursor {cursor}: {held:?} against {expected:?}",
                    key.0, key.1
                ));
            }
        }
        if let Some(key) = snapshot
            .shadow
            .keys()
            .find(|key| !server.contains_key(*key))
        {
            return Err(format!(
                "{name}'s shadow holds {} {}, which the server did not hold at its cursor {cursor}",
                key.0, key.1
            ));
        }
        for (key, body) in &snapshot.projection {
            if snapshot.marks.contains(key) {
                continue;
            }
            let shadow = snapshot.shadow.get(key);
            if shadow != Some(&(false, Some(body.as_str().to_owned()))) {
                return Err(format!(
                    "{name} holds {} {} unmarked, apart from its shadow: {} against {shadow:?}",
                    key.0,
                    key.1,
                    body.as_str()
                ));
            }
        }
        for (key, (deleted, _)) in &snapshot.shadow {
            if !deleted && !snapshot.projection.contains_key(key) && !snapshot.marks.contains(key) {
                return Err(format!(
                    "{name} lacks {} {} unmarked while its shadow holds it",
                    key.0, key.1
                ));
            }
        }
        Ok(())
    }

    /// The person's use-case on device `on`: the ledger takes what it wrote.
    fn person(&mut self, on: usize, step: Op, work: impl FnOnce(&World) -> bool) {
        let state = self.device(on).state();
        let base = self.base(on);
        let before = self.device(on).projection();
        let used = work(self);
        let name = format!("{step:?}");
        let name = name.split([' ', '{']).next().unwrap_or_default().to_owned();
        let entry = self.stats.by_step.entry(name).or_default();
        if used {
            self.stats.used += 1;
            entry.0 += 1;
        } else {
            self.stats.refused += 1;
            entry.1 += 1;
        }
        let after = self.device(on).projection();
        // A record removed while no trigger watches (sync off) leaves no
        // tombstone. A first merge from the base the device kept of the
        // server's epoch reads a record of that base it no longer holds as
        // its deletion (DECISIONS D66), so that is held to I5 as what was
        // deleted while sync watched is; a record the device never had from
        // the server, or one of a base the server's epoch left (D68), meets
        // a two-way merge that keeps the server's copy (PHASE5-PLAN §2.7). A
        // deletion time (`deleted_at`) is always held. In `choose` the
        // person's choice decides (`choose`).
        let watched = matches!(state, SyncState::On | SyncState::Paused);
        self.wrote(on, &before, &after, watched, &base);
    }

    fn wrote(
        &mut self,
        on: usize,
        before: &Projection,
        after: &Projection,
        watched: bool,
        base: &BTreeSet<Key>,
    ) {
        for (key, body) in after {
            let Some(kind) = kind(&key.0) else { continue };
            let policies = kind.policies();
            let old = before.get(key).map(Body::fields);
            if old.is_none() {
                self.made.insert((on, key.clone()));
                self.deletions.retain(|(_, deleted)| deleted != key);
            }
            let fields = body.fields();
            let names: BTreeSet<&String> = fields
                .keys()
                .chain(old.iter().flat_map(|old| old.keys()))
                .collect();
            for field in names {
                let (now, was) = (
                    fields.get(field),
                    old.as_ref().and_then(|old| old.get(field)),
                );
                if now == was {
                    continue;
                }
                if field == "deleted_at" && now.is_some_and(|at| !at.is_null()) {
                    self.deletions.insert((on, key.clone()));
                    // I4: "or its record was deleted".
                    self.ledger[on]
                        .retain(|(name, record, _), _| (name, record) != (&key.0, &key.1));
                }
                if policies.of(field) == Policy::Value {
                    self.ledger[on]
                        .insert((key.0.clone(), key.1.clone(), field.clone()), now.cloned());
                }
            }
        }
        for key in before.keys() {
            if !after.contains_key(key) {
                // A notice state the person cleared before it ever synced is
                // no record any more, not a deletion (docs/SYNC.md "Rhythm's
                // records"); a notice deleted for good is (below).
                if key.0 != "notice_state" && (watched || base.contains(key)) {
                    self.deletions.insert((on, key.clone()));
                }
                self.ledger[on].retain(|(name, record, _), _| (name, record) != (&key.0, &key.1));
            }
        }
        for key in after.keys() {
            let state = ("notice_state".to_owned(), key.1.clone());
            if key.0 == "deleted_notice"
                && !before.contains_key(key)
                && (watched || base.contains(&state))
            {
                self.deletions.insert((on, state));
            }
        }
    }

    /// Takes every device's conflict log into `logged` and drops the ledger
    /// entries that are found now (I4).
    fn settle(&mut self) {
        for on in 0..DEVICES {
            let log = self.device(on).conflicts();
            self.logged[on].extend(log);
        }
        let mut pushed: BTreeMap<Key, Vec<serde_json::Map<String, Value>>> = BTreeMap::new();
        for epoch in self.epochs.values() {
            for batch in epoch.batches.values() {
                for (_, record) in batch {
                    if let State::Live(body) = &record.state {
                        pushed
                            .entry((
                                record.kind.as_str().to_owned(),
                                record.key.as_str().to_owned(),
                            ))
                            .or_default()
                            .push(body.fields());
                    }
                }
            }
        }
        for on in 0..DEVICES {
            // Rhythm's learning drops a hidden topic no evidence is left for
            // on its own device (B25): a hidden topic gone from the device was
            // deleted there.
            let gone: BTreeSet<Key> = if self.ledger[on]
                .keys()
                .any(|(name, ..)| name == "hidden_topic")
            {
                let held = self.device(on).projection();
                self.ledger[on]
                    .keys()
                    .filter(|(name, ..)| name == "hidden_topic")
                    .map(|(name, key, _)| (name.clone(), key.clone()))
                    .filter(|record| !held.contains_key(record))
                    .collect()
            } else {
                BTreeSet::new()
            };
            let logged = &self.logged[on];
            let ever_deleted = &self.ever_deleted;
            self.ledger[on].retain(|(name, key, field), value| {
                let record = (name.clone(), key.clone());
                let reached = pushed.get(&record).is_some_and(|bodies| {
                    bodies.iter().any(|body| body.get(field) == value.as_ref())
                });
                let mine = value.as_ref().map(canonical::to_string);
                let kept = logged.iter().any(|(t, k, f, m, _)| {
                    t == name
                        && k == key
                        && match f {
                            Some(f) => f == field && *m == mine,
                            None => m
                                .as_deref()
                                .and_then(|m| Body::parse(m).ok())
                                .is_some_and(|body| body.fields().get(field) == value.as_ref()),
                        }
                });
                !(reached || kept || ever_deleted.contains(&record) || gone.contains(&record))
            });
        }
    }

    /// The person replaced this device's records (I4's and I5's exceptions).
    fn replaced(&mut self, on: usize) {
        self.ledger[on].clear();
        self.deletions.retain(|(by, _)| *by != on);
    }

    async fn step(&mut self, op: Op) -> Result<(), String> {
        self.stats.steps += 1;
        match op {
            Op::Round { on, net } => self.round(on, net).await?,
            Op::Offline { on, offline } => self.device(on).link.set_offline(offline),
            Op::Advance { on, minutes } => {
                let delta = i64::from(minutes) * MINUTE_MS;
                self.device(on).clock.advance_ms(delta);
                self.clocks[on] += delta;
            }
            Op::Backup { on } => {
                let archive = self.device(on).backup();
                let kept = self
                    .scratch
                    .path()
                    .join(format!("{}-{}.rhythm-backup", on, self.stats.steps));
                std::fs::copy(&archive, &kept).unwrap();
                self.backups[on] = Some(kept);
            }
            Op::Restore { on, from } => {
                let Some(archive) = self.backups[from].clone() else {
                    return Ok(());
                };
                // A restore keeps the data it replaces in a folder named by
                // the second and the process; between launches of the app
                // those never repeat, in one test process they can.
                let root = self.device(on).root().to_owned();
                for entry in std::fs::read_dir(&root).unwrap() {
                    let path = entry.unwrap().path();
                    let name = path.file_name().unwrap().to_string_lossy().into_owned();
                    if name.starts_with(".rhythm-restore-previous-") {
                        std::fs::rename(
                            &path,
                            root.join(format!("kept-{}-{name}", self.stats.steps)),
                        )
                        .unwrap();
                    }
                }
                self.device(on).restore(&archive);
                self.stats.restores += 1;
                self.replaced(on);
                self.uploading[on] = false;
                let state = self.device(on).state();
                if !matches!(state, SyncState::Choose | SyncState::Off) {
                    return Err(format!("{} restored into {state:?}", NAMES[on]));
                }
                self.quiet(on, "a restored device").await?;
            }
            Op::Choose { on, upload } => self.choose(on, upload).await?,
            Op::ServerBackup => {
                let path = self.sim.backup_server();
                let kept = self
                    .scratch
                    .path()
                    .join(format!("server-{}.sqlite3", self.stats.steps));
                std::fs::copy(&path, &kept).unwrap();
                let status = self.status().await;
                self.server_backup = Some((kept, status.epoch, status.head));
            }
            Op::ServerRestore => self.restore_server().await?,
            Op::Disconnect { on } => self.disconnect(on).await?,
            Op::Join { on, from_server } => self.join(on, from_server).await?,
            use_case => self.use_case(use_case),
        }
        self.follow()?;
        self.settle();
        self.books()
    }

    /// A round of a device in a state other than `on` asks nothing (I1, I12).
    async fn quiet(&self, on: usize, what: &str) -> Result<(), String> {
        let device = self.device(on);
        let sent = device.link.requests();
        match device.round().await {
            Err(RoundError::NotOn(_)) if device.link.requests() == sent => Ok(()),
            other => Err(format!("{what} ({}) went on: {other:?}", NAMES[on])),
        }
    }

    async fn round(&mut self, on: usize, net: Option<Net>) -> Result<(), String> {
        let device = self.devices[on].clone();
        let before = self.snapshot(on);
        let sent = device.link.requests();
        let state = device.state();
        if let Some(net) = net {
            self.stats.faults += 1;
            let link = &device.link;
            // With parts, every other round's push faults hit the commit (a
            // batch sent whole meets none then).
            let push = if self.parts && self.stats.rounds % 2 == 1 {
                "/v1/batches/commit"
            } else {
                "/v1/batches"
            };
            match net {
                Net::PullLost => link.fail_next("/v1/changes", Fault::Unreachable),
                Net::PushLost => link.fail_next(push, Fault::Unreachable),
                Net::AnswerLost => link.fail_next(push, Fault::LoseAnswer),
                Net::AnswerLostForGood => {
                    link.fail_next(push, Fault::LoseAnswer);
                    link.fail_next(push, Fault::Unreachable);
                }
                Net::PushTwice => link.fail_next(push, Fault::Twice),
                Net::PullTwice => link.fail_next("/v1/changes", Fault::Twice),
                Net::StreamCut => link.fail_next("/v1/changes", Fault::CutStream),
                Net::Overtaken(other) => {
                    let other = self.devices[other].clone();
                    let hook: Hook = Box::new(move || {
                        Box::pin(async move {
                            // Whatever it meets; the books and I3 judge it.
                            let _ = other.round().await;
                        })
                    });
                    link.fail_next(push, Fault::Before(hook));
                }
            }
        }
        self.stats.rounds += 1;
        let result = device.round().await;
        device.link.clear_faults();
        let after = self.snapshot(on);
        let name = NAMES[on];
        match &result {
            Ok(outcome) => {
                self.stats.conflicts += outcome.conflicts;
                self.stats.replans += outcome.replan.len();
                if self.uploading[on] && device.marks().is_empty() {
                    self.uploading[on] = false;
                }
            }
            Err(RoundError::NotOn(now)) => {
                if state == SyncState::On {
                    return Err(format!("{name}'s round found {now:?} where it was on"));
                }
                if device.link.requests() != sent || after != before {
                    return Err(format!("I1/I12: {name} in {now:?} went on with its round"));
                }
            }
            Err(error) => {
                self.stats.failed_rounds += 1;
                let expected = match error {
                    RoundError::Offline => true,
                    RoundError::Malformed(_) => matches!(net, Some(Net::StreamCut)),
                    RoundError::Refused(rhythm_device_sync::wire::ErrorCode::EpochMismatch) => {
                        self.epochs.len() > 1
                    }
                    _ => false,
                };
                if !expected {
                    return Err(format!(
                        "{name}'s round failed: {error:?} (network: {net:?})"
                    ));
                }
                // I7: all or nothing (D71). With the cursor where it was the
                // round pulled nothing, so a committed apply had nothing to
                // change either.
                if after.cursor == before.cursor {
                    if after.projection != before.projection
                        || after.shadow != before.shadow
                        || !after.marks.is_subset(&before.marks)
                    {
                        return Err(format!(
                            "I7: {name}'s failed round ({error:?}) changed its records without moving its cursor: {}",
                            differences(&before, &after)
                        ));
                    }
                } else if matches!(net, Some(Net::PullLost | Net::StreamCut)) {
                    return Err(format!(
                        "I7: {name}'s round that pulled nothing moved its cursor"
                    ));
                } else {
                    // D71: the apply committed with its cursor (the books
                    // after this step hold its shadow to the server's
                    // records at that cursor), and every change this device
                    // could not push keeps its mark for the next round.
                    self.stats.applied_then_failed += 1;
                    if let Some(key) = unmarked(&before, &after) {
                        return Err(format!(
                            "I7 (D71): {name}'s failed push ({error:?}) left {} {} apart from its shadow without a mark",
                            key.0, key.1
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    async fn choose(&mut self, on: usize, upload: bool) -> Result<(), String> {
        let device = self.devices[on].clone();
        if device.state() != SyncState::Choose {
            return Ok(());
        }
        self.stats.choices += 1;
        let result = if upload {
            device.upload().await
        } else {
            device.adopt().await
        };
        match result {
            Ok(_) if upload => {
                self.uploading[on] = !device.marks().is_empty();
                // What the upload brings back: I5's exception.
                self.deletions.clear();
                self.follow_upload(on)?;
                Ok(())
            }
            Ok(_) => {
                self.replaced(on);
                Ok(())
            }
            Err(RoundError::Offline) => Ok(()),
            Err(error) => Err(format!(
                "{}'s {} failed: {error:?}",
                NAMES[on],
                if upload { "upload" } else { "match" }
            )),
        }
    }

    /// An upload's own round pushed its marks as the restored side's: those
    /// batches may bring deleted records back (I5's exception).
    fn follow_upload(&mut self, on: usize) -> Result<(), String> {
        let uploading = self.uploading[on];
        self.uploading[on] = true;
        let followed = self.follow();
        self.uploading[on] = uploading;
        followed
    }

    async fn restore_server(&mut self) -> Result<(), String> {
        let Some((backup, epoch, head)) = self.server_backup.clone() else {
            return Ok(());
        };
        self.follow()?;
        let before = self.status().await;
        self.sim.restore_server(&backup);
        self.stats.server_restores += 1;
        let status = self.status().await;
        if status.head != head {
            return Err(format!(
                "the restored server's head is {} where its backup's was {head}",
                status.head
            ));
        }
        let restored = self.epochs[&epoch].at(head);
        let records = server_records(&self.sim);
        if records != restored {
            return Err("the restored server does not hold its backup's records".into());
        }
        if let Some(old) = self.epochs.get_mut(&before.epoch) {
            old.end = Some(before.head);
        }
        self.tombstones = records
            .iter()
            .filter(|(_, state)| state.is_deleted())
            .map(|(key, _)| key.clone())
            .collect();
        self.soft_deleted = records
            .iter()
            .filter(|(_, state)| {
                state.body().is_some_and(|body| {
                    body.fields()
                        .get("deleted_at")
                        .is_some_and(|at| !at.is_null())
                })
            })
            .map(|(key, _)| key.clone())
            .collect();
        // The operator chose the backup over what came after it.
        self.deletions.clear();
        self.epoch = status.epoch.clone();
        self.epochs.insert(
            status.epoch,
            Epoch {
                start: head,
                initial: records,
                ..Epoch::default()
            },
        );
        Ok(())
    }

    /// 이 기기 연결 끊기 on a paired device: the server revokes it, it keeps
    /// the base of a later merge (DECISIONS D66), and it sends nothing more
    /// and has no trigger (I1).
    async fn disconnect(&mut self, on: usize) -> Result<(), String> {
        let device = self.devices[on].clone();
        if !device.paired() {
            return Ok(());
        }
        self.stats.disconnects += 1;
        device.disconnect(&self.sim).await;
        let triggers: i64 = device.query(|connection| {
            connection
                .query_row(
                    "SELECT count(*) FROM sqlite_master WHERE type='trigger' AND name LIKE 'device_sync_mark_%'",
                    [],
                    |row| row.get(0),
                )
                .unwrap()
        });
        if triggers != 0 || !device.marks().is_empty() || device.state() != SyncState::Off {
            return Err(format!(
                "{} disconnected with {triggers} triggers and {} marks in {:?}",
                NAMES[on],
                device.marks().len(),
                device.state()
            ));
        }
        self.quiet(on, "a disconnected device").await
    }

    /// A device with sync off turns it on: it pairs first if it left the
    /// server, then 합치기 (from the base it kept of the server's epoch now,
    /// or two ways; under the server's epoch now in any case, DECISIONS D66,
    /// D68) or 서버 자료로 시작.
    async fn join(&mut self, on: usize, from_server: bool) -> Result<(), String> {
        let device = self.devices[on].clone();
        if device.state() != SyncState::Off {
            return Ok(());
        }
        if !device.paired() {
            device.pair_again(&self.sim, NAMES[on]).await;
            if device.state() == SyncState::Choose {
                // A base of an epoch the server left (DECISIONS D70): the
                // person chooses at a 고르기 step.
                return Ok(());
            }
        }
        self.stats.choices += 1;
        if from_server {
            match device.start_from_server().await {
                Ok(_) => {
                    self.replaced(on);
                    Ok(())
                }
                Err(RoundError::Offline) => Ok(()),
                Err(error) => Err(format!("서버 자료로 시작 failed: {error:?}")),
            }
        } else {
            // 합치기 reads its preview first. What it says goes to the
            // conflict log is what the merge logs there (lane Z: Z4, Z5).
            let preview = device.preview().await;
            let before = device.conflicts().len();
            let merged =
                match device.merge().await {
                    Ok(_) | Err(RoundError::Offline) => Ok(()),
                    // The server went back to a backup since the base this
                    // device kept (DECISIONS D70): it waits for a 고르기 step.
                    Err(RoundError::Refused(
                        rhythm_device_sync::wire::ErrorCode::EpochMismatch,
                    )) if device.state() == SyncState::Choose => Ok(()),
                    Err(error) => Err(format!("{}'s 합치기 failed: {error:?}", NAMES[on])),
                };
            if let Ok(preview) = preview {
                let logged = device.conflicts().len() - before;
                let by_kind: u64 = preview.kinds.iter().map(|kind| kind.conflicts).sum();
                if usize::try_from(preview.conflicts).ok() != Some(logged)
                    || by_kind != preview.conflicts
                    || preview.deleted_conflicts > preview.conflicts
                {
                    return Err(format!(
                        "{}'s 합치기 미리 보기 said {} for the conflict log ({by_kind} by type, {} deleted); the merge logged {logged}",
                        NAMES[on], preview.conflicts, preview.deleted_conflicts
                    ));
                }
                self.stats.previews += 1;
                self.stats.previewed_conflicts += logged;
            }
            merged
        }
    }

    fn use_case(&mut self, op: Op) {
        match op {
            Op::NewTask { on, value } => self.person(on, op, |w| {
                w.device(on).with(|store| {
                    create_task(store, &from::<PlannerTaskCreate>(json!({ "title": format!("할 일 {value}") })))
                        .is_ok()
                })
            }),
            Op::EditTask { on, pick, field, value } => self.person(on, op, |w| {
                let device = w.device(on);
                let tasks = live(device, "task");
                let Some(task) = chosen(&tasks, pick) else { return false };
                let patch = match field {
                    TaskField::Title => json!({ "title": format!("{} 고침 {value}", NAMES[on]) }),
                    TaskField::Description => json!({ "description": format!("메모 {value}") }),
                    TaskField::Priority => json!({ "priority": value % 4 }),
                };
                device.with(|store| {
                    update_task(store, &id(task), &from::<PlannerTaskPatch>(patch), version(task)).is_ok()
                })
            }),
            Op::CompleteTask { on, pick } => self.person(on, op, |w| {
                let device = w.device(on);
                let tasks = live(device, "task");
                let Some(task) = chosen(&tasks, pick) else { return false };
                device.with(|store| complete_task(store, &id(task), version(task)).is_ok())
            }),
            Op::DeleteTask { on, pick } => self.person(on, op, |w| {
                let device = w.device(on);
                let tasks = live(device, "task");
                let Some(task) = chosen(&tasks, pick) else { return false };
                device.with(|store| delete_task(store, &id(task), version(task)).is_ok())
            }),
            Op::Depend { on, pick, value } => self.person(on, op, |w| {
                let device = w.device(on);
                let tasks = live(device, "task");
                let Some(first) = chosen(&tasks, pick) else { return false };
                device.with(|store| {
                    create_task(
                        store,
                        &from::<PlannerTaskCreate>(json!({
                            "title": format!("다음 일 {value}"),
                            "depends_on": [id(first)]
                        })),
                    )
                    .is_ok()
                })
            }),
            Op::NewNote { on, value } => self.person(on, op, |w| {
                w.device(on).with(|store| {
                    create_note(
                        store,
                        &from::<PlannerNoteCreate>(json!({ "title": format!("노트 {value}"), "body_md": "- 하나" })),
                    )
                    .is_ok()
                })
            }),
            Op::EditNote { on, pick, value } => self.person(on, op, |w| {
                let device = w.device(on);
                let notes = live(device, "context_document");
                let Some(note) = chosen(&notes, pick) else { return false };
                let patch = if value % 2 == 0 {
                    json!({ "title": format!("{}의 노트 {value}", NAMES[on]) })
                } else {
                    json!({ "body_md": format!("- {value}") })
                };
                device.with(|store| {
                    update_note(store, &id(note), &from::<PlannerNotePatch>(patch), version(note)).is_ok()
                })
            }),
            Op::DeleteNote { on, pick } => self.person(on, op, |w| {
                let device = w.device(on);
                let notes = live(device, "context_document");
                let Some(note) = chosen(&notes, pick) else { return false };
                device.with(|store| delete_note(store, &id(note), version(note)).is_ok())
            }),
            Op::NewAppointment { on, day, value } => self.person(on, op, |w| {
                let start = w.clocks[on] + i64::from(day) * DAY_MS + 2 * 60 * MINUTE_MS;
                w.device(on).with(|store| {
                    create_commitment(
                        store,
                        &from::<PlannerCommitmentCreate>(json!({
                            "title": format!("약속 {value}"),
                            "start_at": iso(start),
                            "end_at": iso(start + 60 * MINUTE_MS),
                            "time_zone": "Asia/Seoul"
                        })),
                    )
                    .is_ok()
                })
            }),
            Op::MoveAppointment { on, pick, day } => self.person(on, op, |w| {
                let device = w.device(on);
                let appointments = live(device, "commitment_event");
                let Some(appointment) = chosen(&appointments, pick) else { return false };
                let start = w.clocks[on] + i64::from(day) * DAY_MS + 3 * 60 * MINUTE_MS;
                device.with(|store| {
                    update_commitment(
                        store,
                        &id(appointment),
                        &from::<PlannerCommitmentPatch>(json!({
                            "start_at": iso(start),
                            "end_at": iso(start + 90 * MINUTE_MS)
                        })),
                        version(appointment),
                    )
                    .is_ok()
                })
            }),
            Op::DeleteAppointment { on, pick } => self.person(on, op, |w| {
                let device = w.device(on);
                let appointments = live(device, "commitment_event");
                let Some(appointment) = chosen(&appointments, pick) else { return false };
                device.with(|store| {
                    delete_commitment(store, &id(appointment), version(appointment)).is_ok()
                })
            }),
            Op::Hours { on, variant } => self.person(on, op, |w| {
                w.device(on).with(|store| {
                    let Ok(current) = get_availability(store) else { return false };
                    put_availability(store, &hours(variant), current.version).is_ok()
                })
            }),
            Op::Plan { on, value } => self.person(on, op, |w| {
                let now = w.clocks[on];
                w.device(on).with(|store| plan(store, now, value).is_some())
            }),
            Op::Approve { on, pick, candidate } => self.person(on, op, |w| {
                let device = w.device(on);
                let plans = live(device, "plan");
                let Some(chosen) = chosen(&plans, pick) else { return false };
                device.with(|store| {
                    let Ok(plan) = get_plan(store, &id(chosen)) else { return false };
                    let Some(candidate) = plan.candidates.get(candidate.min(plan.candidates.len().max(1) - 1)) else {
                        return false;
                    };
                    approve_candidate(store, &plan.id, &candidate.id, None, plan.availability_version).is_ok()
                })
            }),
            Op::StartFocus { on, pick } => self.person(on, op, |w| {
                let device = w.device(on);
                let tasks = live(device, "task");
                let Some(task) = chosen(&tasks, pick) else { return false };
                device.with(|store| {
                    start_session(store, &from::<PlannerSessionStart>(json!({ "task_id": id(task) }))).is_ok()
                })
            }),
            Op::FocusEvent { on, pick, event } => self.person(on, op, |w| {
                let device = w.device(on);
                let sessions: Vec<Value> = rows_of(device, "work_session")
                    .into_iter()
                    .filter(|session| matches!(session["state"].as_str(), Some("active" | "paused")))
                    .collect();
                let Some(session) = chosen(&sessions, pick) else {
                    // Nothing open here: the person starts a session instead.
                    let tasks = live(device, "task");
                    let Some(task) = chosen(&tasks, pick) else { return false };
                    return device.with(|store| {
                        start_session(store, &from::<PlannerSessionStart>(json!({ "task_id": id(task) })))
                            .is_ok()
                    });
                };
                let (session_id, expected) = (id(session), version(session));
                device.with(|store| match event {
                    Focus::Pause => pause_session(store, &session_id, expected).is_ok(),
                    Focus::Resume => resume_session(store, &session_id, expected).is_ok(),
                    Focus::Complete => complete_session(store, &session_id, expected).is_ok(),
                })
            }),
            Op::NoticeArrives { on, notice } => self.person(on, op, |w| {
                w.device(on).with(|store| {
                    store
                        .upsert_article("one", &article(&format!("n{notice}"), &format!("공지 {notice}")), false)
                        .is_ok()
                })
            }),
            Op::NoticeState { on, pick, action } => self.person(on, op, |w| {
                let device = w.device(on);
                let notices = notices(device);
                let Some(&document) = (!notices.is_empty()).then(|| &notices[pick % notices.len()]) else {
                    return false;
                };
                device.with(|store| match action {
                    Notice::Read => store.set_document_state(document, Some(true), None).is_ok(),
                    Notice::Unread => store.set_document_state(document, Some(false), None).is_ok(),
                    Notice::Save => store.set_document_state(document, None, Some(true)).is_ok(),
                    Notice::Unsave => store.set_document_state(document, None, Some(false)).is_ok(),
                    Notice::Like => store.personalization_set_feedback(document, Some("interested")).is_ok(),
                    Notice::Dislike => store
                        .personalization_set_feedback(document, Some("not_interested"))
                        .is_ok(),
                    Notice::NoFeedback => store.personalization_set_feedback(document, None).is_ok(),
                    Notice::Trash => store.trash_documents(&[document]).is_ok(),
                    Notice::Restore => store.restore_documents(&[document]).is_ok(),
                    Notice::Purge => store.purge_trashed(Some(&[document])).is_ok(),
                })
            }),
            Op::Theme { on, value } => self.person(on, op, |w| {
                w.device(on).with(|store| {
                    let Ok(mut settings) = store.settings() else { return false };
                    settings.theme = ["light", "dark", "system"][usize::from(value)].into();
                    store.save(&settings).is_ok()
                })
            }),
            Op::ClockFormat { on, value } => self.person(on, op, |w| {
                w.device(on).with(|store| {
                    let Ok(mut settings) = store.settings() else { return false };
                    settings.clock_format = ["12h", "24h"][usize::from(value)].into();
                    store.save(&settings).is_ok()
                })
            }),
            Op::Studium { on, enabled } => self.person(on, op, |w| {
                w.device(on).with(|store| store.set_enabled(STUDIUM, enabled).is_ok())
            }),
            Op::Interest { on, name, add } => self.person(on, op, |w| {
                w.device(on).with(|store| {
                    if add {
                        store
                            .personalization_save_interest(&PersonalInterestInput {
                                id: None,
                                name: INTERESTS[name].into(),
                                aliases: vec![],
                                priority: 3,
                                polarity: "positive".into(),
                            })
                            .is_ok()
                    } else {
                        let Ok(snapshot) = store.personalization_snapshot() else { return false };
                        let Some(interest) = snapshot
                            .interests
                            .into_iter()
                            .find(|interest| interest.name == INTERESTS[name] && interest.origin != "learned")
                        else {
                            return false;
                        };
                        store.personalization_remove_interest(interest.id).is_ok()
                    }
                })
            }),
            Op::Revert { on, pick } => self.person(on, op, |w| {
                let device = w.device(on);
                let open: Vec<i64> = device.query(|connection| {
                    let mut statement = connection
                        .prepare(
                            "SELECT id FROM device_sync_conflicts WHERE reverted_at IS NULL AND field IS NOT NULL ORDER BY id",
                        )
                        .unwrap();
                    let ids = statement
                        .query_map([], |row| row.get(0))
                        .unwrap()
                        .map(Result::unwrap)
                        .collect();
                    ids
                });
                if open.is_empty() {
                    return false;
                }
                let entry = open[pick % open.len()];
                device.with(|store| {
                    store
                        .device_sync_write(|unit| conflicts::revert(unit, entry, store.device_sync_server_offset()))
                        .is_ok()
                })
            }),
            _ => unreachable!("not a use-case: {op:?}"),
        }
    }

    /// The end of a run: the network heals, the third device joins if it
    /// has not, every device in `choose` makes its choice, and every device
    /// converges (I6); then the ledgers (I4) and the deletions (I5) are
    /// checked against the server, and every rev against I3.
    async fn finish(&mut self, upload: [bool; DEVICES]) -> Result<(), String> {
        for device in &self.devices {
            device.link.clear_faults();
            device.link.set_offline(false);
        }
        // Every device with sync off (the third before its first enable,
        // one disconnected) pairs and merges.
        for on in 0..DEVICES {
            self.join(on, false).await?;
        }
        // A device meets a restored server at its next round; then it chooses.
        for (on, upload) in upload.into_iter().enumerate() {
            if self.device(on).state() == SyncState::On {
                self.round(on, None).await?;
            }
            self.choose(on, upload).await?;
            self.follow()?;
            self.settle();
        }
        for (device, name) in self.devices.iter().zip(NAMES) {
            let state = device.state();
            if state != SyncState::On {
                return Err(format!("{name} is {state:?} at the end"));
            }
        }
        let devices: Vec<&Device> = self.devices.iter().map(AsRef::as_ref).collect();
        converge(&self.sim, &devices).await;
        for (on, device) in self.devices.iter().enumerate() {
            if device.marks().is_empty() {
                self.uploading[on] = false;
            }
        }
        self.follow()?;
        self.settle();
        self.books()?;
        for (on, ledger) in self.ledger.iter().enumerate() {
            if let Some(((name, key, field), value)) = ledger.iter().next() {
                return Err(format!(
                    "I4: {}'s {name} {key} {field} = {value:?} reached no server, no conflict log and no deletion ({} such values)",
                    NAMES[on],
                    ledger.len()
                ));
            }
        }
        let status = self.status().await;
        let server = self.epochs[&status.epoch].at(status.head);
        for (on, key) in &self.deletions {
            let deleted = match server.get(key) {
                None | Some(State::Deleted) => true,
                Some(State::Live(body)) => body
                    .fields()
                    .get("deleted_at")
                    .is_some_and(|at| !at.is_null()),
            };
            if !deleted {
                return Err(format!(
                    "I5: {} deleted {} {}, which the server holds live",
                    NAMES[*on], key.0, key.1
                ));
            }
        }
        for (name, epoch) in &self.epochs {
            let end = if *name == status.epoch {
                status.head
            } else {
                epoch.end.unwrap_or(epoch.start)
            };
            let seen: Vec<u64> = epoch.batches.keys().copied().collect();
            let all: Vec<u64> = (epoch.start + 1..=end).collect();
            if seen != all {
                return Err(format!("I3: revs {all:?} of an epoch, checked {seen:?}"));
            }
        }
        Ok(())
    }
}

/// What differs between two snapshots of one device, for a failure's
/// message: the records, shadows and marks that changed.
fn differences(before: &Snapshot, after: &Snapshot) -> String {
    let mut found = Vec::new();
    let keys: BTreeSet<&Key> = before
        .projection
        .keys()
        .chain(after.projection.keys())
        .collect();
    for key in keys {
        let (was, now) = (before.projection.get(key), after.projection.get(key));
        if was != now {
            found.push(format!(
                "{} {}: {} -> {}",
                key.0,
                key.1,
                was.map_or("none", Body::as_str),
                now.map_or("none", Body::as_str)
            ));
        }
    }
    let keys: BTreeSet<&Key> = before.shadow.keys().chain(after.shadow.keys()).collect();
    for key in keys {
        if before.shadow.get(key) != after.shadow.get(key) {
            found.push(format!("shadow of {} {}", key.0, key.1));
        }
    }
    for key in after.marks.difference(&before.marks) {
        found.push(format!("marked {} {}", key.0, key.1));
    }
    found.join("; ")
}

/// The records of the server's live file.
fn server_records(sim: &Sim) -> BTreeMap<Key, State> {
    let connection = rusqlite::Connection::open_with_flags(
        sim.data().join(rhythm_sync_server::store::DATABASE_FILE),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let mut statement = connection
        .prepare("SELECT type,key,body FROM record")
        .unwrap();
    let rows = statement
        .query_map([], |row| {
            Ok((
                (row.get::<_, String>(0)?, row.get::<_, String>(1)?),
                row.get::<_, Option<String>>(2)?,
            ))
        })
        .unwrap()
        .map(Result::unwrap)
        .map(|(key, body)| {
            (
                key,
                body.map_or(State::Deleted, |body| {
                    State::Live(Body::parse(&body).unwrap())
                }),
            )
        })
        .collect();
    rows
}

/// A record marked before a round that the round left apart from its
/// shadow and unmarked: a change it could not push and will not push next
/// time (I7, DECISIONS D71).
fn unmarked<'a>(before: &'a Snapshot, after: &Snapshot) -> Option<&'a Key> {
    before.marks.iter().find(|key| {
        let held = after.projection.get(*key);
        let synced = match (held, after.shadow.get(*key)) {
            (Some(body), Some((false, Some(shadow)))) => body.as_str() == shadow,
            (None, None | Some((true, _))) => true,
            _ => false,
        };
        !synced && !after.marks.contains(*key)
    })
}

/// Runs a script on a world of its own: its stats, or the first broken
/// invariant (a panic too) with the steps it took.
fn run(script: &Script) -> Result<Stats, String> {
    let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut world = World::new(script.parts).await;
            for (index, op) in script.ops.iter().enumerate() {
                world.trace.push(format!("{index}: {op:?}"));
                if let Err(failure) = world.step(*op).await {
                    return Err(format!("step {index} {op:?}: {failure}"));
                }
            }
            world
                .finish(script.upload_at_end)
                .await
                .map_err(|failure| format!("at the end: {failure}"))?;
            world.stats.commits = world
                .devices
                .iter()
                .map(|device| {
                    device
                        .link
                        .sent
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|request| request.as_str() == "POST /v1/batches/commit")
                        .count()
                })
                .sum();
            Ok(world.stats)
        })
    }));
    match outcome {
        Ok(result) => result,
        Err(panic) => Err(panic
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| panic.downcast_ref::<&str>().map(|text| (*text).to_owned()))
            .unwrap_or_else(|| "a panic".to_owned())),
    }
}

/// Cuts a failing script down to the fewest steps that still fail.
fn shrink(script: &Script, failure: String) -> (Script, String) {
    let (mut script, mut failure) = (script.clone(), failure);
    let mut runs = 0;
    let mut chunk = script.ops.len().div_ceil(2);
    while chunk >= 1 && runs < SHRINK_RUNS {
        let mut start = 0;
        while start < script.ops.len() && runs < SHRINK_RUNS {
            let mut shorter = script.clone();
            let end = (start + chunk).min(shorter.ops.len());
            shorter.ops.drain(start..end);
            runs += 1;
            match run(&shorter) {
                Err(still) => {
                    script = shorter;
                    failure = still;
                }
                Ok(_) => start += chunk,
            }
        }
        if chunk == 1 {
            break;
        }
        chunk = chunk.div_ceil(2);
    }
    (script, failure)
}

fn setting<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

#[test]
fn random_use_cases_rounds_and_faults_keep_the_invariants() {
    let seeds: u64 = setting("DEVICE_SYNC_SIMULATION_SEEDS", SEEDS);
    let steps: usize = setting("DEVICE_SYNC_SIMULATION_STEPS", STEPS);
    let first: u64 = setting("DEVICE_SYNC_SIMULATION_SEED", FIRST_SEED);
    let started = std::time::Instant::now();
    let mut total = Stats::default();
    for seed in first..first + seeds {
        let script = Script::draw(seed, steps);
        match run(&script) {
            Ok(stats) => total.add(&stats),
            Err(failure) => {
                let (small, failure) = shrink(&script, failure);
                panic!(
                    "seed {} breaks device sync with {} steps (cut from {}): {failure}\n\
                     upload at the end: {:?}, parts: {}\nsteps:\n{}",
                    small.seed,
                    small.ops.len(),
                    script.ops.len(),
                    small.upload_at_end,
                    small.parts,
                    small
                        .ops
                        .iter()
                        .enumerate()
                        .map(|(index, op)| format!("  {index}: {op:?}"))
                        .collect::<Vec<_>>()
                        .join("\n")
                );
            }
        }
    }
    eprintln!(
        "device sync property: {seeds} seeds x {steps} steps from {first} in {:.1} s: {total:?}",
        started.elapsed().as_secs_f64()
    );
    assert!(total.pushes > 0 && total.rounds > 0);
}
