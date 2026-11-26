//! The shared feed as a core reads it (E1): migration 060's cursor, a mirror
//! opened read-only and only at this schema, the candidates a device's mirror
//! makes above the cursor, and scores equal to a device's that holds the same
//! state in its own tables.
use std::collections::HashMap;

use rhythm_device_sync::{Body, RecordKey};
use rhythm_feed::record::{BodyState, Embedding, Entry, Notice, Record};
use rhythm_feed::{vector, Revision, DIMENSIONS};
use rusqlite::Connection;
use serde_json::{json, Map, Value};

use super::*;
use crate::storage::personalization::PersonalInterestInput;
use crate::storage::proactive::ProactiveEventKind;
use crate::storage::{NEWER_SCHEMA, UNDO_SERVER_FEED};

/// Two of the catalog's public boards.
pub(crate) const BOARD: &str = "sogang-general";
pub(crate) const OTHER_BOARD: &str = "sogang-scholarship";
const SCOPE: &str = "@cf/qwen/qwen3-embedding-0.6b#hash";

/// A feed notice of `board` with an excerpt-only body.
pub(crate) fn notice(board: &str, id: &str, title: &str, body: &str) -> Notice {
    let canonical_url = format!("https://www.sogang.ac.kr/ko/detail/{id}");
    Notice {
        source_id: board.into(),
        external_id: id.into(),
        revision_hash: rhythm_feed::revision_hash(&Revision {
            canonical_url: &canonical_url,
            title,
            author: None,
            category: None,
            published_at: "2026-11-20",
            body_text: body,
            resources: &[],
        }),
        canonical_url,
        title: title.into(),
        author: None,
        category: None,
        published_at: "2026-11-20".into(),
        modified_at: None,
        body_state: BodyState::Normal,
        excerpt: rhythm_feed::excerpt(body),
        body_hash: Some(rhythm_feed::body_hash(body)),
        resources: Vec::new(),
        dates: Vec::new(),
        dates_version: 1,
        historical: false,
        first_seen_at: "2026-11-20T01:00:00.000Z".into(),
        revised_at: "2026-11-20T01:00:00.000Z".into(),
    }
}

pub(crate) fn upsert(seq: u64, notice: &Notice) -> Entry {
    Entry {
        seq,
        record: Some(Record::Notice(Box::new(notice.clone()))),
    }
}

pub(crate) fn embedding(seq: u64, notice: &Notice, vector: u32) -> Entry {
    Entry {
        seq,
        record: Some(Record::Embedding(Embedding {
            source_id: notice.source_id.clone(),
            external_id: notice.external_id.clone(),
            revision_hash: notice.revision_hash.clone(),
            scope: SCOPE.into(),
            vector,
        })),
    }
}

/// Unit-ish vectors: `0` and `1` point one way, `2` another.
pub(crate) fn vectors() -> Vec<u8> {
    let half = |first: bool| -> Vec<f32> {
        (0..DIMENSIONS)
            .map(|i| if (i < 512) == first { 1.0 } else { 0.0 })
            .collect()
    };
    vector::encode(&[
        vector::quantize(&half(true)).unwrap(),
        vector::quantize(&half(true)).unwrap(),
        vector::quantize(&half(false)).unwrap(),
    ])
}

/// A profile with the catalog, as a mirror, a device and a core open it.
pub(crate) fn profile(path: &std::path::Path) -> Store {
    let store = Store::open(path).unwrap();
    store.catalog(&crate::archive::definitions()).unwrap();
    store
}

/// The notices of the tests: on the first sync (a snapshot) A of `BOARD`
/// and C of `OTHER_BOARD`; after it (a segment) B of `BOARD`, D of
/// `OTHER_BOARD` and A again with a new title, and C again with only its
/// time moved.
pub(crate) struct Notices {
    pub a: Notice,
    pub a2: Notice,
    pub b: Notice,
    pub c: Notice,
    pub d: Notice,
}

pub(crate) fn notices() -> Notices {
    let a = notice(BOARD, "a", "장학금 신청 안내", "신청은 이번 주까지");
    let mut a2 = notice(
        BOARD,
        "a",
        "장학금 신청 안내 (기간 연장)",
        "신청은 이번 주까지",
    );
    a2.revised_at = "2026-11-21T01:00:00.000Z".into();
    Notices {
        a,
        a2,
        b: notice(BOARD, "b", "국가장학금 2차 신청", "국가장학금 안내"),
        c: notice(OTHER_BOARD, "c", "학생식당 휴무", "휴무 안내"),
        d: notice(OTHER_BOARD, "d", "도서관 점검", "점검 안내"),
    }
}

/// The first sync: a snapshot through seq 4.
pub(crate) fn first_sync(store: &Store, notices: &Notices) {
    store
        .feed_apply_snapshot(
            4,
            &[
                upsert(1, &notices.a),
                embedding(2, &notices.a, 0),
                upsert(3, &notices.c),
                embedding(4, &notices.c, 2),
            ],
            &vectors(),
        )
        .unwrap();
}

/// A sync after it: seqs 5 to 11, which are news.
pub(crate) fn next_sync(store: &Store, notices: &Notices) {
    let mut c_again = notices.c.clone();
    c_again.revised_at = "2026-11-22T01:00:00.000Z".into();
    store
        .feed_apply_segment(
            5,
            11,
            &[
                upsert(5, &notices.b),
                embedding(6, &notices.b, 1),
                upsert(7, &notices.d),
                embedding(8, &notices.d, 2),
                upsert(9, &notices.a2),
                upsert(10, &c_again),
                embedding(11, &notices.a2, 0),
            ],
            &vectors(),
            false,
            &std::collections::HashSet::new(),
        )
        .unwrap();
}

/// The shared feed's database after both syncs, in `directory`.
pub(crate) fn mirror(directory: &std::path::Path) -> std::path::PathBuf {
    let path = directory.join("feed.sqlite3");
    let store = profile(&path);
    let notices = notices();
    first_sync(&store, &notices);
    next_sync(&store, &notices);
    path
}

/// Parks the account's state of a notice this profile does not hold, as a
/// round does when one arrives.
pub(crate) fn park(store: &Store, board: &str, id: &str, fields: Value) {
    let mut body = Map::new();
    for name in [
        "read_at",
        "saved_at",
        "feedback",
        "feedback_updated_at",
        "trashed_at",
    ] {
        body.insert(
            name.into(),
            fields.get(name).cloned().unwrap_or(Value::Null),
        );
    }
    let key = RecordKey::new([board, id]).unwrap();
    store
        .connection
        .execute(
            "INSERT INTO device_sync_parked(type,key,deleted,body,rev) VALUES('notice_state',?1,0,?2,1)",
            rusqlite::params![key.as_str(), Body::new(&body).unwrap().as_str()],
        )
        .unwrap();
}

#[test]
fn schema_fifty_nine_upgrades_with_no_cursor_and_a_newer_schema_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    {
        let store = Store::open(&path).unwrap();
        store.set_enabled("planner", true).unwrap();
        store
            .connection
            .execute_batch(&format!("{UNDO_SERVER_FEED}PRAGMA user_version=59;"))
            .unwrap();
    }
    {
        let connection = Connection::open(&path).unwrap();
        let tables: i64 = connection
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE name='server_feed_cursor'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(tables, 0);
    }
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert_eq!(SCHEMA_VERSION, 60);
    assert_eq!(
        store.server_feed_cursor().unwrap(),
        None,
        "no row on any profile"
    );
    assert!(store.enabled("planner").unwrap(), "kept");
    store.server_feed_advance(43_699).unwrap();
    store.server_feed_advance(12).unwrap();
    assert_eq!(store.server_feed_cursor().unwrap(), Some(12), "down too");
    drop(store);
    let newer = SCHEMA_VERSION + 1;
    Connection::open(&path)
        .unwrap()
        .execute_batch(&format!("PRAGMA user_version={newer};"))
        .unwrap();
    assert_eq!(Store::open(&path).err().as_deref(), Some(NEWER_SCHEMA));
    let connection = Connection::open(&path).unwrap();
    let cursor: i64 = connection
        .query_row("SELECT revision_id FROM server_feed_cursor", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(cursor, 12, "a newer schema is left as it is");
}

#[test]
fn a_failed_sixty_keeps_schema_fifty_nine() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    Store::open(&path)
        .unwrap()
        .connection
        .execute_batch(&format!("{UNDO_SERVER_FEED}PRAGMA user_version=59;"))
        .unwrap();
    // A table in the way of 060: it failed and rolled back.
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE server_feed_cursor(keep TEXT); INSERT INTO server_feed_cursor VALUES('keep');",
        )
        .unwrap();
    assert!(Store::open(&path).is_err());
    let connection = Connection::open(&path).unwrap();
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, 59);
    let kept: String = connection
        .query_row("SELECT keep FROM server_feed_cursor", [], |row| row.get(0))
        .unwrap();
    assert_eq!(kept, "keep");
    connection
        .execute_batch("DROP TABLE server_feed_cursor;")
        .unwrap();
    drop(connection);
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
}

#[test]
fn the_mirror_opens_read_only_and_only_at_this_schema() {
    let directory = tempfile::tempdir().unwrap();
    assert!(Mirror::open(&directory.path().join("none.sqlite3"))
        .unwrap()
        .is_none());
    let path = mirror(directory.path());
    let opened = Mirror::open(&path).unwrap().unwrap();
    assert!(opened.0.execute("DELETE FROM documents", []).is_err());
    let count: i64 = opened
        .read(|connection| {
            connection
                .query_row("SELECT count(*) FROM documents", [], |row| row.get(0))
                .map_err(|e| e.to_string())
        })
        .unwrap();
    assert_eq!(count, 4, "untouched");
    drop(opened);
    Connection::open(&path)
        .unwrap()
        .execute_batch("PRAGMA user_version=59;")
        .unwrap();
    assert!(Mirror::open(&path).is_err());
}

/// The mirror's candidates are those of a device that applied the same
/// files: none of the first sync, the new notices and the revision with a
/// new title, not the one whose text stayed; above a cursor, only what
/// came after it.
#[test]
fn the_candidates_are_a_devices_above_the_cursor() {
    let directory = tempfile::tempdir().unwrap();
    let path = mirror(directory.path());
    let device = profile(&directory.path().join("device.sqlite3"));
    let notices = notices();
    first_sync(&device, &notices);
    next_sync(&device, &notices);
    let shape = |list: Vec<(String, String, ProactiveEventKind)>| list;
    let expected = shape(
        device
            .proactive_candidates(100)
            .unwrap()
            .into_iter()
            .map(|c| (c.source_id, c.title, c.event_type))
            .collect(),
    );
    assert_eq!(expected.len(), 3);
    let mirror = Mirror::open(&path).unwrap().unwrap();
    let (newest, found, after_first) = mirror
        .read(|connection| {
            let newest = newest_revision(connection)?;
            let found = candidates(connection, 0, 100)?;
            let after_first = candidates(connection, found[0].candidate.revision_id, 100)?;
            Ok((newest, found, after_first))
        })
        .unwrap();
    assert_eq!(
        shape(
            found
                .iter()
                .map(|f| (
                    f.candidate.source_id.clone(),
                    f.candidate.title.clone(),
                    f.candidate.event_type
                ))
                .collect()
        ),
        expected
    );
    assert_eq!(found[0].external_id, "b");
    assert_eq!(found[0].revision_hash, notices.b.revision_hash);
    assert_eq!(found[2].external_id, "a");
    assert_eq!(found[2].candidate.event_type, ProactiveEventKind::Revision);
    assert_eq!(after_first.len(), 2);
    assert!(newest >= found[2].candidate.revision_id);
    assert!(mirror
        .read(|connection| candidates(connection, newest, 100))
        .unwrap()
        .is_empty());
}

/// What the account did with the feed's notices waits on the core; scored
/// with it, a mirror's notice gets the score a device gives it with the same
/// state in its tables: interests, a saved notice (and the AI extension's
/// similarity to it), a 관심 없음, the boards subscribed.
#[test]
fn feed_scores_are_a_devices_with_the_same_state() {
    let directory = tempfile::tempdir().unwrap();
    let path = mirror(directory.path());
    let notices = notices();
    let device = profile(&directory.path().join("device.sqlite3"));
    first_sync(&device, &notices);
    next_sync(&device, &notices);
    let core = profile(&directory.path().join("core.sqlite3"));
    for store in [&device, &core] {
        store.set_enabled(crate::extensions::NOTICES, true).unwrap();
        store.set_enabled(crate::extensions::AI, true).unwrap();
        store.subscribe(BOARD, true).unwrap();
        store
            .personalization_save_interest(&PersonalInterestInput {
                id: None,
                name: "장학".into(),
                aliases: Vec::new(),
                priority: 3,
                polarity: "positive".into(),
            })
            .unwrap();
    }
    let saved_at = "2026-11-20T03:00:00.000Z";
    let marked_at = "2026-11-21T03:00:00.000Z";
    // The device holds the state in its tables ...
    let id = |store: &Store, external: &str| -> i64 {
        store
            .connection
            .query_row(
                "SELECT id FROM documents WHERE external_id=?1",
                [external],
                |row| row.get(0),
            )
            .unwrap()
    };
    device
        .connection
        .execute(
            "UPDATE document_state SET saved=1,saved_at=?2 WHERE document_id=?1",
            rusqlite::params![id(&device, "a"), saved_at],
        )
        .unwrap();
    device
        .connection
        .execute(
            "INSERT INTO personalization_feedback(document_id,value,updated_at) VALUES(?1,'not_interested',?2)",
            rusqlite::params![id(&device, "d"), marked_at],
        )
        .unwrap();
    // ... and the core as device sync left it waiting.
    park(&core, BOARD, "a", json!({ "saved_at": saved_at }));
    park(
        &core,
        OTHER_BOARD,
        "d",
        json!({ "feedback": "not_interested", "feedback_updated_at": marked_at }),
    );
    let waiting = core.server_feed_waiting().unwrap();
    assert_eq!(waiting.len(), 2);
    let externals = ["a", "b", "d"];
    let by_key =
        |scores: Vec<crate::storage::personalization::PersonalizationNotificationScore>,
         store: &Store| {
            scores
                .into_iter()
                .map(|score| {
                    let external: String = store
                        .connection
                        .query_row(
                            "SELECT external_id FROM documents WHERE id=?1",
                            [score.document_id],
                            |row| row.get(0),
                        )
                        .unwrap();
                    (external, score)
                })
                .collect::<HashMap<_, _>>()
        };
    let on_device = by_key(
        device
            .personalization_notification_scores(&externals.map(|external| id(&device, external)))
            .unwrap(),
        &device,
    );
    let mirror_store = Store::open(&path).unwrap();
    let mirror = Mirror::open(&path).unwrap().unwrap();
    let on_core = by_key(
        mirror
            .read(|connection| {
                core.personalization_feed_scores(
                    connection,
                    &externals.map(|external| id(&mirror_store, external)),
                    &waiting,
                )
            })
            .unwrap(),
        &mirror_store,
    );
    assert_eq!(on_core.len(), 3);
    for external in externals {
        let (here, there) = (&on_device[external], &on_core[external]);
        assert_eq!(
            (
                here.score,
                &here.reasons,
                here.has_preferences,
                here.explicit_interest_match,
                &here.negative_interest_matches,
                here.negative_feedback,
            ),
            (
                there.score,
                &there.reasons,
                there.has_preferences,
                there.explicit_interest_match,
                &there.negative_interest_matches,
                there.negative_feedback,
            ),
            "{external}"
        );
    }
    // The similarity term came from the saved notice the core holds only as waiting state.
    assert!(on_core["b"]
        .reasons
        .iter()
        .any(|reason| reason.contains("공지와 비슷함")));
    assert!(on_core["d"].negative_feedback);
}

#[test]
fn the_account_hears_of_its_subscribed_boards_with_the_extension_on() {
    let directory = tempfile::tempdir().unwrap();
    let core = profile(&directory.path().join("core.sqlite3"));
    core.subscribe(BOARD, true).unwrap();
    assert!(core.server_feed_boards().unwrap().is_empty(), "공지 off");
    core.set_enabled(crate::extensions::NOTICES, true).unwrap();
    assert_eq!(
        core.server_feed_boards().unwrap(),
        std::collections::HashSet::from([BOARD.to_owned()])
    );
    core.connection
        .execute(
            "INSERT INTO deleted_notices(source_id,external_id,deleted_at) VALUES(?1,'a','2026-11-21T00:00:00Z')",
            [BOARD],
        )
        .unwrap();
    let keys = [
        (BOARD.to_owned(), "a".to_owned()),
        (BOARD.to_owned(), "b".to_owned()),
    ];
    assert_eq!(
        core.server_feed_deleted(&keys).unwrap(),
        std::collections::HashSet::from([keys[0].clone()])
    );
}

/// One core's look at a real mirror (E1's measurement; opt-in, no network):
/// `RHYTHM_MEASURE_FEED_MIRROR=<a shared feed's rhythm.sqlite3> cargo test
/// --locked -p rhythm --lib measure_a_look_at_a_real_mirror -- --ignored
/// --nocapture`. A core with every public board subscribed, an interest,
/// the AI extension on and 2,000 notices read (50 saved) waiting looks at
/// the newest 300 revisions as at a pass, and at none.
#[test]
#[ignore = "needs a real mirror; see the test"]
fn measure_a_look_at_a_real_mirror() {
    let Some(path) = std::env::var_os("RHYTHM_MEASURE_FEED_MIRROR") else {
        return;
    };
    let path = std::path::PathBuf::from(path);
    let directory = tempfile::tempdir().unwrap();
    let core = profile(&directory.path().join("core.sqlite3"));
    core.set_enabled(crate::extensions::NOTICES, true).unwrap();
    core.set_enabled(crate::extensions::AI, true).unwrap();
    core.connection
        .execute_batch("UPDATE sources SET selected=1,subscribed=1 WHERE supported=1")
        .unwrap();
    core.personalization_save_interest(&PersonalInterestInput {
        id: None,
        name: "장학".into(),
        aliases: Vec::new(),
        priority: 3,
        polarity: "positive".into(),
    })
    .unwrap();
    let mirror = Mirror::open(&path).unwrap().unwrap();
    let keys: Vec<(String, String)> = mirror
        .read(|connection| {
            connection
                .prepare("SELECT source_id,external_id FROM documents ORDER BY id DESC LIMIT 2000")
                .unwrap()
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())
        })
        .unwrap();
    for (index, (source, external)) in keys.iter().enumerate() {
        let saved = (index % 40 == 0).then_some("2026-11-20T03:00:00.000Z");
        park(
            &core,
            source,
            external,
            json!({ "read_at": "2026-11-20T02:00:00.000Z", "saved_at": saved }),
        );
    }
    let timed = |floor_back: i64| {
        let started = std::time::Instant::now();
        let (found, scored) = mirror
            .read(|connection| {
                let newest = newest_revision(connection)?;
                let found = candidates(connection, newest - floor_back, 100)?;
                let waiting = core.server_feed_waiting()?;
                let ids: Vec<i64> = found.iter().map(|f| f.candidate.document_id).collect();
                let scored = core.personalization_feed_scores(connection, &ids, &waiting)?;
                Ok((found.len(), scored.len()))
            })
            .unwrap();
        (started.elapsed(), found, scored)
    };
    for floor_back in [300, 0, 300] {
        let (took, found, scored) = timed(floor_back);
        println!(
            "a look {floor_back} revisions back: {} ms, {found} candidates, {scored} scored",
            took.as_millis()
        );
    }
}
