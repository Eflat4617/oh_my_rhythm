//! The shared feed's new notices against a recording relay (E1): a first look
//! announces nothing; what a later sync brings goes once as a device's digest
//! per sensitivity, only for the account's boards and outside its 휴지통; a
//! digest the link lost is asked for again, what the supervisor took never
//! is (a core started again included); what came while the account's alerts
//! were off is not announced; a mirror made anew starts over quietly.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use rhythm_device_sync::wire::{PushNotice, PushOutcome};
use serde_json::json;

use super::super::Alerts;
use crate::archive::sync::SharedStore;
use crate::headless::{Exchange, Notified, Relay, RelayError, RelayRequest};
use crate::storage::personalization::PersonalInterestInput;
use crate::storage::server_feed::tests::{
    first_sync, next_sync, notice, notices, park, profile, upsert, BOARD, OTHER_BOARD,
};
use crate::storage::server_settings::ServerSettings;
use crate::storage::Store;

/// The supervisor's side of the link.
#[derive(Default)]
struct Phones {
    asked: Mutex<Vec<PushNotice>>,
    down: AtomicBool,
}

impl Phones {
    fn asked(&self) -> Vec<PushNotice> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }
}

impl Relay for Phones {
    fn exchange(&self, _request: RelayRequest) -> Exchange {
        Box::pin(async { Err(RelayError::Unreachable) })
    }

    fn notify(&self, notice: PushNotice) -> crate::headless::NotifyExchange {
        notice.validate().unwrap();
        let down = self.down.load(Ordering::Acquire);
        if !down {
            self.asked.lock().unwrap().push(notice);
        }
        Box::pin(async move {
            if down {
                Err(RelayError::Interrupted)
            } else {
                Ok(Notified::Queued(PushOutcome {
                    devices: 1,
                    queued: 1,
                    ..PushOutcome::default()
                }))
            }
        })
    }
}

/// A core's profile: 공지 on, both boards subscribed, an interest, the
/// account's alerts on.
fn core(directory: &std::path::Path) -> Store {
    let store = profile(&directory.join("core.sqlite3"));
    store.set_enabled(crate::extensions::NOTICES, true).unwrap();
    store.subscribe(BOARD, true).unwrap();
    store.subscribe(OTHER_BOARD, true).unwrap();
    store
        .personalization_save_interest(&PersonalInterestInput {
            id: None,
            name: "장학".into(),
            aliases: Vec::new(),
            priority: 3,
            polarity: "positive".into(),
        })
        .unwrap();
    store
        .server_save_settings(&ServerSettings {
            server_alerts: true,
            ..ServerSettings::default()
        })
        .unwrap();
    store
}

fn reading(store: SharedStore, mirror: &std::path::Path) -> (Alerts, Arc<Phones>) {
    let phones = Arc::new(Phones::default());
    let alerts = Alerts::new(store, phones.clone());
    alerts.read_feed(mirror.to_path_buf());
    (alerts, phones)
}

fn by<'a>(asked: &'a [PushNotice], word: &str) -> Option<&'a PushNotice> {
    asked
        .iter()
        .find(|notice| notice.admits.as_deref() == Some(&[word.to_owned()][..]))
}

fn switch(store: &SharedStore, on: bool) {
    let store = store.lock().unwrap();
    let mut settings = store.server_settings().unwrap();
    settings.server_alerts = on;
    store.server_save_settings(&settings).unwrap();
}

#[tokio::test]
async fn a_later_syncs_notices_go_once_as_a_devices_digest_for_the_accounts_boards() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("feed.sqlite3");
    let mirror = profile(&path);
    let found = notices();
    first_sync(&mirror, &found);
    let store = core(directory.path());
    // The other board's new notice D is in the account's 휴지통 already.
    park(
        &store,
        OTHER_BOARD,
        "d",
        json!({ "trashed_at": "2026-11-21T00:00:00.000Z" }),
    );
    let store: SharedStore = Arc::new(Mutex::new(store));
    let (alerts, phones) = reading(store.clone(), &path);
    // The first look: what the mirror holds is no news.
    alerts.pass().await.unwrap();
    assert!(phones.asked().is_empty());
    next_sync(&mirror, &found);
    alerts.pass().await.unwrap();
    let asked = phones.asked();
    assert!(asked.iter().all(|notice| notice.category == "notice"));
    let all = by(&asked, "all").unwrap();
    assert_eq!(all.title, "새 소식 2건");
    assert!(
        all.body
            .ends_with(" · 국가장학금 2차 신청 외 1건의 새 소식이 있습니다."),
        "{}",
        all.body
    );
    assert_eq!(all.target.as_deref(), Some("notice/sogang-general/b"));
    assert!(all
        .dedupe
        .as_deref()
        .is_some_and(|key| key.starts_with("feed:all:")));
    // Both match the account's interest: the interested phones get the same two.
    assert_eq!(by(&asked, "interested").unwrap().title, "새 소식 2건");
    // Again: nothing more.
    alerts.pass().await.unwrap();
    assert!(phones.asked().is_empty());

    // A notice the link lost is asked for again; what went is not.
    phones.down.store(true, Ordering::Release);
    mirror
        .feed_apply_segment(
            12,
            12,
            &[upsert(
                12,
                &notice(BOARD, "e", "장학생 면담 일정", "면담 안내"),
            )],
            &[],
            false,
            &std::collections::HashSet::new(),
        )
        .unwrap();
    alerts.pass().await.unwrap();
    assert!(phones.asked().is_empty());
    phones.down.store(false, Ordering::Release);
    alerts.pass().await.unwrap();
    let asked = phones.asked();
    assert_eq!(by(&asked, "all").unwrap().title, "새 소식이 도착했습니다");
    assert!(by(&asked, "all")
        .unwrap()
        .body
        .ends_with(" · 장학생 면담 일정"));
    // A core started again remembers how far it looked.
    let (again, phones) = reading(store.clone(), &path);
    again.pass().await.unwrap();
    assert!(phones.asked().is_empty());
}

#[tokio::test]
async fn an_unsubscribed_board_and_the_notices_extension_off_announce_nothing() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("feed.sqlite3");
    let mirror = profile(&path);
    let found = notices();
    first_sync(&mirror, &found);
    let store = core(directory.path());
    store.subscribe(BOARD, false).unwrap();
    let store: SharedStore = Arc::new(Mutex::new(store));
    let (alerts, phones) = reading(store.clone(), &path);
    alerts.pass().await.unwrap();
    next_sync(&mirror, &found);
    alerts.pass().await.unwrap();
    // Only D of the other board, the one still subscribed.
    let asked = phones.asked();
    let all = by(&asked, "all").unwrap();
    assert_eq!(all.title, "새 소식이 도착했습니다");
    assert!(all.body.ends_with(" · 도서관 점검"), "{}", all.body);
    // The board's own name (장학) matches the interest, as on a device.
    assert_eq!(
        by(&asked, "interested").unwrap().title,
        "새 소식이 도착했습니다"
    );
    store
        .lock()
        .unwrap()
        .set_enabled(crate::extensions::NOTICES, false)
        .unwrap();
    mirror
        .feed_apply_segment(
            12,
            12,
            &[upsert(12, &notice(OTHER_BOARD, "f", "열람실 안내", "안내"))],
            &[],
            false,
            &std::collections::HashSet::new(),
        )
        .unwrap();
    alerts.pass().await.unwrap();
    assert!(phones.asked().is_empty());
}

#[tokio::test]
async fn what_came_while_the_alerts_were_off_is_not_announced() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("feed.sqlite3");
    let mirror = profile(&path);
    let found = notices();
    first_sync(&mirror, &found);
    let store: SharedStore = Arc::new(Mutex::new(core(directory.path())));
    let (alerts, phones) = reading(store.clone(), &path);
    alerts.pass().await.unwrap();
    switch(&store, false);
    next_sync(&mirror, &found);
    alerts.pass().await.unwrap();
    switch(&store, true);
    alerts.pass().await.unwrap();
    assert!(phones.asked().is_empty());
    mirror
        .feed_apply_segment(
            12,
            12,
            &[upsert(
                12,
                &notice(BOARD, "e", "장학생 면담 일정", "면담 안내"),
            )],
            &[],
            false,
            &std::collections::HashSet::new(),
        )
        .unwrap();
    alerts.pass().await.unwrap();
    assert_eq!(
        by(&phones.asked(), "all").unwrap().title,
        "새 소식이 도착했습니다"
    );
}

#[tokio::test]
async fn a_mirror_made_anew_starts_over_quietly() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("feed.sqlite3");
    let found = notices();
    {
        let mirror = profile(&path);
        first_sync(&mirror, &found);
        next_sync(&mirror, &found);
    }
    let store: SharedStore = Arc::new(Mutex::new(core(directory.path())));
    let (alerts, phones) = reading(store.clone(), &path);
    alerts.pass().await.unwrap();
    let before = store.lock().unwrap().server_feed_cursor().unwrap().unwrap();
    // The operator removed the folder: the new mirror's first sync.
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
    // Missing for a while: nothing, and the cursor stays.
    alerts.pass().await.unwrap();
    assert_eq!(
        store.lock().unwrap().server_feed_cursor().unwrap(),
        Some(before)
    );
    let mirror = profile(&path);
    first_sync(&mirror, &found);
    alerts.pass().await.unwrap();
    assert!(phones.asked().is_empty());
    let after = store.lock().unwrap().server_feed_cursor().unwrap().unwrap();
    assert!(after < before, "it starts at the new mirror's newest");
    next_sync(&mirror, &found);
    alerts.pass().await.unwrap();
    assert_eq!(by(&phones.asked(), "all").unwrap().title, "새 소식 3건");
}
