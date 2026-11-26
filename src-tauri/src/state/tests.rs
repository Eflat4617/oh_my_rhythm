//! A core without windows (PHASE8-PLAN §2.1): built over a store in a
//! temporary folder with a host that has no windows, its loops run and stop.
//! The same test runs in the app's build and the headless one.
use super::{Core, Parts, Vaults};
use crate::{
    archive::{
        self,
        model::{ArchiveQuery, ArticleInput},
    },
    device_sync::runner::{DeviceSyncChanged, DeviceSyncStatus, Events},
    extensions,
    host::{Host, SharedHost},
    secrets::{testing::Memory, SharedSecrets},
    storage::Store,
};
use std::{
    sync::{atomic::Ordering, Arc, Mutex},
    time::Duration,
};

/// A host that records what the core would show.
#[derive(Default)]
struct Recording {
    events: Mutex<Vec<String>>,
    raised: Mutex<u32>,
}

impl Host for Recording {
    fn emit_json(&self, event: &str, _payload: String) -> Result<(), String> {
        self.events.lock().unwrap().push(event.into());
        Ok(())
    }
    fn run_on_main_thread_boxed(&self, task: Box<dyn FnOnce() + Send>) -> Result<(), String> {
        task();
        Ok(())
    }
    fn show_main_window(&self) -> Result<(), String> {
        *self.raised.lock().unwrap() += 1;
        Ok(())
    }
}

/// Device sync's loop tells nobody.
struct Quiet;

impl Events for Quiet {
    fn status(&self, _status: &DeviceSyncStatus) {}
    fn changed(&self, _changed: &DeviceSyncChanged) {}
    fn extensions(&self, _store: &Store) -> Vec<(String, bool)> {
        Vec::new()
    }
    fn turned_off(&self, _store: &Store, _ids: &[String]) {}
}

fn notice(external_id: &str, published_at: &str) -> ArticleInput {
    ArticleInput {
        external_id: external_id.into(),
        canonical_url: format!("https://www.sogang.ac.kr/ko/detail/{external_id}"),
        title: "오래된 공지".into(),
        author: None,
        category: None,
        published_at: published_at.into(),
        modified_at: None,
        original: "{}".into(),
        unsupported_body: false,
        body_html: "<p>본문</p>".into(),
        body_text: "본문".into(),
        resources: vec![],
        etag: None,
        last_modified: None,
    }
}

fn trashed(store: &Mutex<Store>) -> Vec<i64> {
    store
        .lock()
        .unwrap()
        .archive_query(&ArchiveQuery {
            trashed: true,
            ..Default::default()
        })
        .unwrap()
        .items
        .into_iter()
        .map(|item| item.id)
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_core_runs_its_loops_with_no_windows_and_stops() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("profile");
    std::fs::create_dir_all(&root).unwrap();
    let store = Store::open(&root.join("rhythm.sqlite3")).unwrap();
    store.catalog(&archive::definitions()).unwrap();
    let board = archive::definitions()
        .into_iter()
        .find(|definition| definition.supported && !archive::app_collected(&definition.id))
        .unwrap()
        .id;
    // An old notice and 휴지통's age rule: the loop moves it when it starts.
    let old = store
        .upsert_article(&board, &notice("1", "2001-03-02"), false)
        .unwrap()
        .0;
    let mut settings = store.settings().unwrap();
    settings.auto_trash_months = 3;
    store.save(&settings).unwrap();
    let recording = Arc::new(Recording::default());
    let host: SharedHost = recording.clone();
    // A server core's secrets, closed until an account key arrives.
    let memory = Arc::new(Memory::default());
    *memory.closed.lock().unwrap() = Some("열쇠를 기다리는 중");
    let secrets: SharedSecrets = memory.clone();
    let core = Arc::new(
        Core::new(Parts {
            store: Arc::new(Mutex::new(store)),
            data_root: root.clone(),
            host,
            // No llama.cpp build: the classifier reports it missing.
            llama: root.join("llama"),
            vaults: Vaults::held(secrets.clone()),
            sync_events: Box::new(Quiet),
        })
        .unwrap(),
    );
    // The notice feed is the one automatic request; tests make none.
    {
        let store = core.store.lock().unwrap();
        core.registry
            .set(&store, extensions::NOTICES, false)
            .unwrap();
    }
    assert!(trashed(&core.store).is_empty());

    core.start();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while trashed(&core.store) != [old] {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the auto-trash loop did not run"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // The vaults are the server core's: closed until the key arrives.
    assert_eq!(
        core.archive.cybercampus.vault.availability(),
        Err("열쇠를 기다리는 중")
    );
    *memory.closed.lock().unwrap() = None;
    assert_eq!(core.archive.cybercampus.vault.availability(), Ok(()));
    // Device sync's loop runs too, off as a new profile is (I1).
    assert_eq!(
        crate::device_sync::commands::status(&core.device_sync)
            .await
            .unwrap()
            .state,
        "off"
    );
    // Nothing reaches a window, and with no notifier nothing is shown.
    assert_eq!(
        crate::notification_permission::notification_authorization_status().await,
        "unavailable"
    );

    core.maintenance_shutdown.store(true, Ordering::Release);
    core.registry.stop_all();
    core.device_sync.shutdown();
    core.device_sync.wait_idle(Duration::from_secs(5)).await;
    core.proactive.shutdown().await;
    core.classifier.wake();
    core.classifier.shutdown().await;
    assert!(recording.events.lock().unwrap().is_empty());
    assert_eq!(*recording.raised.lock().unwrap(), 0);
}
