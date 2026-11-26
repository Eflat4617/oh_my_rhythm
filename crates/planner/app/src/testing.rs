//! Test support: a pinned clock, counting ids and an app over a temp file.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU32, AtomicU64, Ordering};

use ohmydate_domain::{Clock, Id, IdGenerator, Instant};
use ohmydate_store::Store;

use crate::{App, OwnerDefaults};

pub(crate) fn id(suffix: u8) -> Id {
    Id::parse(&format!("0193a8f2-6c1e-7b41-9a2e-ffffffffff{suffix:02x}")).unwrap()
}

#[derive(Debug)]
pub(crate) struct TestClock(AtomicI64);

impl TestClock {
    pub(crate) fn at(epoch_ms: i64) -> Self {
        Self(AtomicI64::new(epoch_ms))
    }

    pub(crate) fn advance_ms(&self, delta_ms: i64) {
        self.0.fetch_add(delta_ms, Ordering::SeqCst);
    }
}

impl Clock for TestClock {
    fn now(&self) -> Instant {
        Instant::from_epoch_ms(self.0.load(Ordering::SeqCst)).unwrap()
    }
}

/// Ids `…-000000000001`, `…-000000000002`, … in creation order.
#[derive(Debug, Default)]
pub(crate) struct CountingIds(AtomicU64);

impl IdGenerator for CountingIds {
    fn next_id(&self) -> Id {
        let next = self.0.fetch_add(1, Ordering::SeqCst) + 1;
        Id::parse(&format!("0193a8f2-6c1e-7b41-9a2e-{next:012x}")).unwrap()
    }
}

pub(crate) struct TestApp {
    pub(crate) app: App,
    ids: Arc<CountingIds>,
    pub(crate) clock: Arc<TestClock>,
    /// `None` once ownership of the directory moved to a reopened instance.
    directory: Option<PathBuf>,
}

pub(crate) fn defaults() -> OwnerDefaults {
    OwnerDefaults {
        email: "owner@ohmydate.local".into(),
        time_zone: "Asia/Seoul".into(),
        locale: "ko-KR".into(),
    }
}

impl TestApp {
    /// 2026-11-13T12:00:00.000Z.
    pub(crate) const START_MS: i64 = 1_794_571_200_000;

    pub(crate) fn new() -> Self {
        Self::open(
            Self::directory(),
            Arc::new(TestClock::at(Self::START_MS)),
            &defaults(),
        )
    }

    fn directory() -> PathBuf {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let directory = std::env::temp_dir().join(format!(
            "ohmydate-app-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    /// Another device (`device` 1–255) with a copy of this app's data file,
    /// its own clock at this one's time, and ids of its own: they continue
    /// from `device << 40`, so two devices never make the same id.
    pub(crate) fn copy_as_device(&self, device: u8) -> Self {
        let directory = Self::directory();
        self.app
            .store()
            .backup_to(&directory.join("data.db"))
            .unwrap();
        let clock = Arc::new(TestClock::at(self.clock.now().epoch_ms()));
        Self::open_with_ids(directory, clock, &defaults(), u64::from(device) << 40)
    }

    /// A device of its own (`device` 1–255): a new data file with its own
    /// owner and Inbox, at `START_MS`, with ids as [`Self::copy_as_device`].
    pub(crate) fn new_device(device: u8) -> Self {
        Self::open_with_ids(
            Self::directory(),
            Arc::new(TestClock::at(Self::START_MS)),
            &defaults(),
            u64::from(device) << 40,
        )
    }

    fn open(directory: PathBuf, clock: Arc<TestClock>, defaults: &OwnerDefaults) -> Self {
        Self::open_with_ids(directory, clock, defaults, 0)
    }

    fn open_with_ids(
        directory: PathBuf,
        clock: Arc<TestClock>,
        defaults: &OwnerDefaults,
        id_base: u64,
    ) -> Self {
        let store = Store::open(&directory.join("data.db")).unwrap();
        // Continue numbering after ids already in the file.
        let used: i64 = store
            .read(|connection| {
                connection.query_row(
                    "SELECT (SELECT count(*) FROM owner) + (SELECT count(*) FROM project) \
                          + (SELECT count(*) FROM task) \
                          + (SELECT count(*) FROM commitment_event) \
                          + (SELECT count(*) FROM goal) + (SELECT count(*) FROM intake_session) \
                          + (SELECT count(*) FROM intake_answer) \
                          + (SELECT count(*) FROM agent_run) \
                          + (SELECT count(*) FROM agent_proposal) \
                          + (SELECT count(*) FROM estimate) \
                          + (SELECT count(*) FROM plan) + (SELECT count(*) FROM plan_candidate) \
                          + (SELECT count(*) FROM plan_version) \
                          + (SELECT count(*) FROM schedule_block) \
                          + (SELECT count(*) FROM schedule_approval) \
                          + (SELECT count(*) FROM audit_event) \
                          + (SELECT count(*) FROM work_session) \
                          + (SELECT count(*) FROM task_completion_review) \
                          + (SELECT count(*) FROM estimation_feedback) \
                          + (SELECT count(*) FROM today_proposal) \
                          + (SELECT count(*) FROM context_document) \
                          + (SELECT count(*) FROM document_link) \
                          + (SELECT count(*) FROM note_ai_usage) \
                          + (SELECT count(*) FROM llm_spend) \
                          + (SELECT count(*) FROM task_template) \
                          + (SELECT count(*) FROM task_type_fingerprint) \
                          + (SELECT count(*) FROM task_step) \
                          + (SELECT count(*) FROM replan_proposal) \
                          + (SELECT count(*) FROM replan_suppression) \
                          + (SELECT count(*) FROM term)",
                    [],
                    |row| row.get(0),
                )
            })
            .unwrap();
        let ids = Arc::new(CountingIds(AtomicU64::new(
            id_base + u64::try_from(used).unwrap(),
        )));
        let app = App::open(store, clock.clone(), ids.clone(), defaults).unwrap();
        Self {
            app,
            ids,
            clock,
            directory: Some(directory),
        }
    }

    pub(crate) fn ids(&self) -> &dyn IdGenerator {
        self.ids.as_ref()
    }

    /// Closes the data file and opens it again, as an app restart does.
    pub(crate) fn reopen(mut self, defaults: &OwnerDefaults) -> Self {
        let directory = self.directory.take().unwrap();
        let clock = self.clock.clone();
        // Closes the SQLite connection; the directory stays for the new instance.
        drop(self);
        Self::open(directory, clock, defaults)
    }
}

impl Drop for TestApp {
    fn drop(&mut self) {
        if let Some(directory) = &self.directory {
            let _ = std::fs::remove_dir_all(directory);
        }
    }
}
