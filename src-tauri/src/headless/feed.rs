//! The server's shared notice feed (PHASE8-PLAN E1; docs/SYNC.md "The shared
//! feed"): one copy of Sogang's signed public feed for the whole server, which
//! every account's core reads and none keeps itself (the feed is the same for
//! everyone: about 38,000 notices, 200 MB).
//!
//! [`FeedMirror`] is a profile of its own (`<data>/feed/`, the supervisor's
//! `serve --feed`) that nothing but the feed sync writes: the app's own
//! (`crate::feed`), with its compiled-in trusted keys, signed moves, cursor
//! or snapshot path, one transaction per file and its schedule (every 30
//! minutes after a success, 5 after a failure, longer when the feed asks).
//! So the server requests the feed once, whatever the number of accounts,
//! exactly as one app would. The accounts' cores open its database
//! read-only (`storage/server_feed.rs`) and announce to each account's phones
//! the new notices the account hears of (`alerts/feed.rs`). Nothing of an
//! account reaches this profile.
use std::future::Future;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::archive::sync::{with_store, SharedStore};
use crate::core::DataDirLock;
use crate::feed::{transport::HttpsTransport, Controller};
use crate::storage::Store;

pub use super::OpenError;

/// The shared feed's database in its folder: what `rhythm-core-host --feed`
/// opens read-only.
pub const MIRROR_FILE: &str = "rhythm.sqlite3";
/// How often the mirror looks whether a sync is due, as the app's scheduler
/// wakes.
const LOOK: Duration = Duration::from_secs(15);

/// The server's one copy of the feed.
pub struct FeedMirror {
    store: SharedStore,
    root: PathBuf,
    controller: Controller,
    /// The last line logged, so a lasting state is logged once.
    said: Mutex<Option<String>>,
    _lock: DataDirLock,
}

impl std::fmt::Debug for FeedMirror {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("FeedMirror").finish_non_exhaustive()
    }
}

impl FeedMirror {
    /// Opens the shared feed's folder `root` (made, owner-only, when
    /// missing), locked as a profile is.
    ///
    /// # Errors
    ///
    /// When another process holds the folder or the store does not open.
    pub fn open(root: &Path) -> Result<Self, OpenError> {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(root)
            .map_err(|error| OpenError::Store(error.to_string()))?;
        let lock = crate::core::lock_data_dir(root).map_err(OpenError::Locked)?;
        let store = Store::open(&root.join(MIRROR_FILE)).map_err(OpenError::Store)?;
        store
            .catalog(&crate::archive::definitions())
            .map_err(OpenError::Store)?;
        Ok(Self {
            store: Arc::new(Mutex::new(store)),
            root: root.to_path_buf(),
            controller: Controller::default(),
            said: Mutex::new(None),
            _lock: lock,
        })
    }

    /// Syncs whenever the feed's schedule says, until `stopped`; a sync in
    /// flight then stops at its next file.
    pub async fn run(&self, stopped: impl Future<Output = ()>) {
        tokio::pin!(stopped);
        loop {
            if self.controller.due() {
                let sync = self.sync();
                tokio::pin!(sync);
                tokio::select! {
                    () = &mut sync => {}
                    () = &mut stopped => {
                        self.controller.cancel();
                        sync.await;
                        return;
                    }
                }
            }
            tokio::select! {
                () = &mut stopped => return,
                () = tokio::time::sleep(LOOK) => {}
            }
        }
    }

    /// One sync now, as the schedule would start it, and a line of how it
    /// ended for the service log (never a notice's words).
    pub async fn sync(&self) {
        let outcome = self
            .controller
            .run(&self.store, &self.root, &HttpsTransport)
            .await;
        let line = match outcome.and_then(|_| self.summary()) {
            Ok(line) => line,
            Err(error) => format!("공용 피드: {error}"),
        };
        let mut said = self
            .said
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if said.as_deref() != Some(line.as_str()) {
            eprintln!("{line}");
            *said = Some(line);
        }
    }

    /// How the mirror stands: the last sync's result, the manifest it holds
    /// and how many notices.
    fn summary(&self) -> Result<String, String> {
        let status = self.controller.status(&self.store)?;
        let (notices, newest) = with_store(&self.store, Store::server_feed_counts)?;
        Ok(format!(
            "공용 피드: {} (manifest {}, notices {notices}, newest revision {newest}){}",
            status.result.as_deref().unwrap_or("none"),
            status.generated_at.as_deref().unwrap_or("none"),
            status
                .error
                .map(|error| format!(": {error}"))
                .unwrap_or_default()
        ))
    }

    /// The database the accounts' cores read.
    #[must_use]
    pub fn database(&self) -> PathBuf {
        self.root.join(MIRROR_FILE)
    }
}
