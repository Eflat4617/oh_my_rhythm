//! Notice state and permanent deletion (task B25's evidence): a state
//! received before its notice waits and reaches the notice when the feed or
//! a crawl stores it, with the evidence it teaches; a permanent deletion is a
//! tombstone that deletes the notice on the device that receives it; learned
//! interests never leave the device; the feed's first sync and a state
//! cleared after it synced are no deletion; keys are natural, never local ids.
use rhythm_device_sync::State;
use rhythm_feed::record::{BodyState, Entry, Notice, Record};
use serde_json::json;

use super::rhythm_tests::{
    article, catalog, clear, dirty, key, live, read, stored, synced, value, write,
};
use super::tests::{in_transaction, projection, with_connection};
use super::{kind, take_unused_files};
use crate::storage::device_sync::SyncState;
use crate::storage::personalization::PersonalInterestInput;
use crate::storage::{temp_store, Store};

/// The feed's record of a notice of board `one`.
fn feed_notice(external_id: &str, title: &str) -> Notice {
    Notice {
        source_id: "one".into(),
        external_id: external_id.into(),
        revision_hash: format!("{:064x}", external_id.len() * 7919 + title.len()),
        canonical_url: format!("https://www.sogang.ac.kr/ko/detail/{external_id}"),
        title: title.into(),
        author: None,
        category: Some("장학".into()),
        published_at: "2026-11-02".into(),
        modified_at: None,
        body_state: BodyState::Normal,
        excerpt: title.into(),
        body_hash: None,
        resources: vec![],
        dates: vec![],
        dates_version: 1,
        historical: false,
        first_seen_at: "2026-11-02T01:00:00.000Z".into(),
        revised_at: "2026-11-02T01:00:00.000Z".into(),
    }
}

/// A snapshot of the feed listing `notices`, as a first sync applies it.
fn snapshot(store: &Store, seq: u64, notices: &[Notice]) {
    let entries: Vec<Entry> = notices
        .iter()
        .enumerate()
        .map(|(index, notice)| Entry {
            seq: index as u64 + 1,
            record: Some(Record::Notice(Box::new(notice.clone()))),
        })
        .collect();
    store.feed_apply_snapshot(seq, &entries, &[]).unwrap();
}

fn document(store: &Store, external_id: &str) -> Option<i64> {
    store.document_id("one", external_id).unwrap()
}

/// `(is_read, read_at, saved, saved_at)` of a notice.
fn flags(store: &Store, external_id: &str) -> (bool, Option<String>, bool, Option<String>) {
    let id = document(store, external_id).unwrap();
    with_connection(store, |connection| {
        connection
            .query_row(
                "SELECT is_read,read_at,saved,saved_at FROM document_state WHERE document_id=?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap()
    })
}

fn evidence(store: &Store, external_id: &str) -> Vec<String> {
    let id = document(store, external_id).unwrap();
    with_connection(store, |connection| {
        let mut statement = connection
            .prepare("SELECT DISTINCT kind FROM personalization_evidence WHERE document_id=?1 ORDER BY kind")
            .unwrap();
        let kinds = statement
            .query_map([id], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        kinds
    })
}

fn learned(store: &Store) -> i64 {
    value(
        store,
        "SELECT count(*) FROM personalization_interests WHERE origin='learned'",
    )
}

const READ: &str = "2026-11-20T01:00:00.000Z";
const SAVED: &str = "2026-11-20T02:00:00.000Z";
const ANSWERED: &str = "2026-11-20T03:00:00.000Z";

#[test]
fn a_notice_state_waits_for_its_notice_and_reaches_it_when_the_feed_or_a_crawl_stores_it() {
    let (_directory, store) = temp_store();
    catalog(&store);
    let crawled = key(&["one", "crawled"]);
    let mirrored = key(&["one", "mirrored"]);
    let saved_and_liked = json!({
        "read_at": READ, "saved_at": SAVED, "feedback": "interested",
        "feedback_updated_at": ANSWERED, "trashed_at": null
    });
    let saved = json!({
        "read_at": null, "saved_at": SAVED, "feedback": null,
        "feedback_updated_at": null, "trashed_at": null
    });
    write(
        &store,
        "notice_state",
        &crawled,
        live(saved_and_liked.clone()),
    )
    .unwrap();
    write(&store, "notice_state", &mirrored, live(saved.clone())).unwrap();
    let parked: i64 = value(
        &store,
        "SELECT count(*) FROM device_sync_parked WHERE type='notice_state'",
    );
    assert_eq!(parked, 2);
    // Parked, it is what this device holds of the record.
    assert_eq!(
        read(&store, "notice_state", &crawled).unwrap().fields(),
        saved_and_liked.as_object().unwrap().clone()
    );
    assert!(
        projection(&store).contains_key(&("notice_state".to_owned(), mirrored.as_str().to_owned()))
    );
    assert_eq!(learned(&store), 0);

    // A crawl stores one (Cybercampus's path, `upsert_article`).
    stored(&store, "crawled", "장학금 신청 안내");
    assert_eq!(
        flags(&store, "crawled"),
        (true, Some(READ.into()), true, Some(SAVED.into()))
    );
    assert_eq!(evidence(&store, "crawled"), ["feedback", "saved"]);
    assert_eq!(
        store
            .personalization_feedback(document(&store, "crawled").unwrap())
            .unwrap()
            .as_deref(),
        Some("interested")
    );
    // The feed's first sync stores the other, read without a time; the
    // state it waited with keeps it so.
    snapshot(&store, 1, &[feed_notice("mirrored", "장학금 추가 모집")]);
    assert_eq!(
        flags(&store, "mirrored"),
        (true, None, true, Some(SAVED.into()))
    );
    assert_eq!(evidence(&store, "mirrored"), ["saved"]);
    let parked: i64 = value(&store, "SELECT count(*) FROM device_sync_parked");
    assert_eq!(parked, 0);
    // Two saved notices of one topic teach it here, as saving them here would.
    assert!(learned(&store) >= 1);
    assert_eq!(
        read(&store, "notice_state", &mirrored).unwrap().fields(),
        saved.as_object().unwrap().clone()
    );
}

#[test]
fn a_notice_already_here_takes_the_state_with_rhythms_effects_and_keys_stay_natural() {
    let (_here, store) = temp_store();
    catalog(&store);
    let (_there, other) = temp_store();
    catalog(&other);
    // The same notice under different local ids.
    stored(&other, "first", "먼저 들어온 공지");
    let here = stored(&store, "same", "장학금 신청 안내");
    let there = stored(&other, "same", "장학금 신청 안내");
    assert_ne!(here, there);
    store
        .set_document_state(here, Some(true), Some(true))
        .unwrap();
    store
        .personalization_set_feedback(here, Some("not_interested"))
        .unwrap();
    store.trash_documents(&[here]).unwrap();
    let records = with_connection(&store, |connection| {
        kind("notice_state").unwrap().read_all(connection).unwrap()
    });
    assert_eq!(records.len(), 1);
    let (same, body) = records.into_iter().next().unwrap();
    assert_eq!(same, key(&["one", "same"]));
    let fields = body.fields();
    assert_eq!(fields["feedback"], json!("not_interested"));
    assert!(fields["trashed_at"].is_string() && fields["saved_at"].is_string());

    write(&other, "notice_state", &same, State::Live(body.clone())).unwrap();
    assert_eq!(read(&other, "notice_state", &same), Some(body));
    assert_eq!(other.archive_summary().unwrap().trashed, 1);
    assert_eq!(evidence(&other, "same"), ["saved"]);

    // Cleared there: unsaved, unread, unanswered, restored.
    let cleared = json!({
        "read_at": null, "saved_at": null, "feedback": null,
        "feedback_updated_at": null, "trashed_at": null
    });
    write(&other, "notice_state", &same, live(cleared)).unwrap();
    assert_eq!(flags(&other, "same"), (false, None, false, None));
    assert!(evidence(&other, "same").is_empty());
    assert_eq!(other.archive_summary().unwrap().trashed, 0);
    assert_eq!(other.personalization_feedback(there).unwrap(), None);

    // What a notice state cannot hold is refused.
    for (body, says) in [
        (json!({ "read_at": 1 }), "not text or null"),
        (json!({ "feedback": "maybe" }), "not an answer"),
        (json!({ "pinned": true }), "unknown field"),
    ] {
        let error = write(&other, "notice_state", &same, live(body)).unwrap_err();
        assert!(error.to_string().contains(says), "{error}");
    }
    assert!(write(&other, "notice_state", &key(&["one"]), live(json!({}))).is_err());
}

#[test]
fn a_permanent_deletion_is_a_tombstone_that_deletes_the_notice_where_it_arrives() {
    let (_here, store) = temp_store();
    catalog(&store);
    store.device_sync_set_state(SyncState::On).unwrap();
    let id = stored(&store, "gone", "지울 공지");
    store
        .set_document_state(id, Some(true), Some(true))
        .unwrap();
    store.trash_documents(&[id]).unwrap();
    let gone = key(&["one", "gone"]);
    let state = read(&store, "notice_state", &gone).unwrap();
    synced(&store, "notice_state", &gone, &State::Live(state));
    clear(&store);
    store.purge_trashed(None).unwrap();
    // Both records go up: the deletion, and the end of the notice's state.
    assert_eq!(
        dirty(&store),
        [
            ("deleted_notice".to_owned(), gone.as_str().to_owned()),
            ("notice_state".to_owned(), gone.as_str().to_owned())
        ]
        .into()
    );
    assert_eq!(read(&store, "notice_state", &gone), None);
    let deletion = read(&store, "deleted_notice", &gone).unwrap();
    assert_eq!(deletion.fields()["source_id"], json!("one"));

    // Where it arrives, the notice goes with its files and state, and never
    // comes back.
    let (_there, other) = temp_store();
    catalog(&other);
    let there = stored(&other, "gone", "지울 공지");
    other
        .set_document_state(there, Some(true), Some(true))
        .unwrap();
    in_transaction(&other, |connection| {
        connection
            .execute_batch(&format!(
                "INSERT INTO resources(document_id,revision_id,url,filename,kind,status,local_path)
                 VALUES({there},(SELECT MAX(id) FROM document_revisions WHERE document_id={there}),
                   'https://www.sogang.ac.kr/file/a.pdf','a.pdf','attachment','downloaded','resources/aa.pdf');"
            ))
            .unwrap()
    });
    // A todo made from it here meanwhile.
    other
        .set_enabled(crate::extensions::CALENDAR, true)
        .unwrap();
    let todo = other
        .calendar_create_todo(&crate::storage::calendar::TodoInput {
            title: "신청 마감".into(),
            day: "2026-11-20".into(),
            time: None,
            memo: String::new(),
            document_id: Some(there),
            reminder_minutes: None,
        })
        .unwrap();
    other.device_sync_set_state(SyncState::On).unwrap();
    clear(&other);
    in_transaction(&other, |connection| {
        kind("deleted_notice")
            .unwrap()
            .write(connection, &gone, &State::Live(deletion.clone()))
            .unwrap();
        kind("notice_state")
            .unwrap()
            .write(connection, &gone, &State::Deleted)
            .unwrap();
    });
    assert_eq!(document(&other, "gone"), None);
    assert!(other.notice_deleted("one", "gone").unwrap());
    assert_eq!(read(&other, "notice_state", &gone), None);
    assert_eq!(
        read(&other, "deleted_notice", &gone),
        Some(deletion.clone())
    );
    assert!(other
        .upsert_article("one", &article("gone", "지울 공지"), false)
        .is_err());
    let files = with_connection(&other, |connection| take_unused_files(connection).unwrap());
    assert_eq!(files, ["resources/aa.pdf"]);
    let files = with_connection(&other, |connection| take_unused_files(connection).unwrap());
    assert!(files.is_empty());
    // Applying them marked both, to compare with what arrived, and the
    // todo, which lost its link as 휴지통's permanent deletion clears it.
    let marked = dirty(&other);
    assert!(marked.contains(&("notice_state".to_owned(), gone.as_str().to_owned())));
    let task = other
        .planner_read(|unit| {
            ohmydate_app::tasks::get(unit, &ohmydate_domain::Id::parse(&todo.id).unwrap())
        })
        .unwrap()
        .unwrap();
    assert_eq!(task.origin, None);
    assert!(marked.contains(&("task".to_owned(), key(&[&todo.id]).as_str().to_owned())));

    // A deletion of a board this build lacks waits for the catalog.
    let later = key(&["later", "x"]);
    write(
        &other,
        "deleted_notice",
        &later,
        live(json!({ "source_id": "later", "external_id": "x", "deleted_at": "2026-11-24T00:00:00.000Z" })),
    )
    .unwrap();
    assert!(!other.notice_deleted("later", "x").unwrap());
    assert!(read(&other, "deleted_notice", &later).is_some());
    other
        .catalog_for_extension(
            crate::extensions::NOTICES,
            &[super::rhythm_tests::definition("later", None)],
        )
        .unwrap();
    assert!(other.notice_deleted("later", "x").unwrap());
    let parked: i64 = value(&other, "SELECT count(*) FROM device_sync_parked");
    assert_eq!(parked, 0);

    // A state received for a notice deleted here holds nothing, and says so.
    clear(&other);
    let state = json!({
        "read_at": READ, "saved_at": null, "feedback": null,
        "feedback_updated_at": null, "trashed_at": null
    });
    write(&other, "notice_state", &gone, live(state)).unwrap();
    assert_eq!(read(&other, "notice_state", &gone), None);
    assert_eq!(
        dirty(&other),
        [("notice_state".to_owned(), gone.as_str().to_owned())].into()
    );
}

#[test]
fn learned_interests_never_leave_the_device() {
    let (_directory, store) = temp_store();
    catalog(&store);
    store.device_sync_set_state(SyncState::On).unwrap();
    clear(&store);
    for (external, title) in [("a", "장학금 신청 안내"), ("b", "장학금 추가 모집")] {
        let id = stored(&store, external, title);
        store.set_document_state(id, None, Some(true)).unwrap();
    }
    assert!(learned(&store) >= 1);
    let interests = with_connection(&store, |connection| {
        kind("interest").unwrap().read_all(connection).unwrap()
    });
    assert!(interests.is_empty(), "{interests:?}");
    assert!(!dirty(&store).iter().any(|(name, _)| name == "interest"));
    store
        .personalization_save_interest(&PersonalInterestInput {
            id: None,
            name: "인공지능".into(),
            aliases: vec![],
            priority: 2,
            polarity: "positive".into(),
        })
        .unwrap();
    let interests = with_connection(&store, |connection| {
        kind("interest").unwrap().read_all(connection).unwrap()
    });
    assert_eq!(interests.len(), 1);
    assert_eq!(interests[0].1.fields()["origin"], json!("explicit"));
    assert!(dirty(&store).contains(&("interest".to_owned(), interests[0].0.as_str().to_owned())));
}

#[test]
fn the_feeds_first_sync_and_a_state_cleared_after_it_synced_are_no_deletion() {
    let (_directory, store) = temp_store();
    catalog(&store);
    store.device_sync_set_state(SyncState::On).unwrap();
    clear(&store);
    // Stored read by the first sync: not the person's state, no record.
    snapshot(
        &store,
        1,
        &[
            feed_notice("kept", "학사 공지"),
            feed_notice("dropped", "다른 공지"),
        ],
    );
    assert!(flags(&store, "kept").0);
    assert!(dirty(&store).is_empty(), "{:?}", dirty(&store));
    let none = with_connection(&store, |connection| {
        kind("notice_state").unwrap().read_all(connection).unwrap()
    });
    assert!(none.is_empty());

    // Read by the person: a record. Unread after it synced: a record of
    // empty times, not a tombstone.
    let kept = key(&["one", "kept"]);
    let id = document(&store, "kept").unwrap();
    store.set_document_state(id, Some(true), None).unwrap();
    assert!(dirty(&store).contains(&("notice_state".to_owned(), kept.as_str().to_owned())));
    let read_state = read(&store, "notice_state", &kept).unwrap();
    assert!(read_state.fields()["read_at"].is_string());
    synced(
        &store,
        "notice_state",
        &kept,
        &State::Live(read_state.clone()),
    );
    store.set_document_state(id, Some(false), None).unwrap();
    assert_eq!(
        read(&store, "notice_state", &kept).unwrap().fields()["read_at"],
        json!(null)
    );
    store.set_document_state(id, Some(true), None).unwrap();
    let read_state = read(&store, "notice_state", &kept).unwrap();
    synced(
        &store,
        "notice_state",
        &kept,
        &State::Live(read_state.clone()),
    );

    // The feed removes it here (not saved): the state stays what it was,
    // and comes back with the notice.
    snapshot(&store, 2, &[feed_notice("dropped", "다른 공지")]);
    assert_eq!(document(&store, "kept"), None);
    assert_eq!(
        read(&store, "notice_state", &kept),
        Some(read_state.clone())
    );
    snapshot(
        &store,
        3,
        &[
            feed_notice("kept", "학사 공지"),
            feed_notice("dropped", "다른 공지"),
        ],
    );
    assert_eq!(read(&store, "notice_state", &kept), Some(read_state));
    let flags = flags(&store, "kept");
    assert!(flags.0 && flags.1.is_some());
}

#[test]
fn every_action_on_a_notice_marks_its_natural_key() {
    let (_directory, store) = temp_store();
    catalog(&store);
    // Old enough for 휴지통's automatic move below.
    let old = crate::archive::model::ArticleInput {
        published_at: "2025-01-02".into(),
        ..article("n", "학사 공지")
    };
    let id = store.upsert_article("one", &old, false).unwrap().0;
    store.device_sync_set_state(SyncState::On).unwrap();
    let n = (
        "notice_state".to_owned(),
        key(&["one", "n"]).as_str().to_owned(),
    );
    let actions: [&dyn Fn(); 8] = [
        &|| store.set_document_state(id, Some(true), None).unwrap(),
        &|| store.set_document_state(id, Some(false), None).unwrap(),
        &|| store.set_document_state(id, None, Some(true)).unwrap(),
        &|| store.set_document_state(id, None, Some(false)).unwrap(),
        &|| {
            store
                .personalization_set_feedback(id, Some("interested"))
                .unwrap();
        },
        &|| {
            store.personalization_set_feedback(id, None).unwrap();
        },
        &|| store.trash_documents(&[id]).unwrap(),
        &|| store.restore_documents(&[id]).unwrap(),
    ];
    for (index, action) in actions.iter().enumerate() {
        clear(&store);
        action();
        assert_eq!(dirty(&store), [n.clone()].into(), "action {index}");
    }
    // 휴지통's automatic move too.
    let mut settings = store.settings().unwrap();
    settings.auto_trash_months = 1;
    store.save(&settings).unwrap();
    clear(&store);
    assert_eq!(store.auto_trash_old().unwrap(), 1);
    assert_eq!(dirty(&store), [n].into());
}
