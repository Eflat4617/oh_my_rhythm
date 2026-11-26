//! A server's core (PHASE8-PLAN §2.1, DECISIONS D83): Rhythm without its
//! windows, as `rhythm-core-host` runs it for one account of a server with
//! accounts. The only public part of `rhythm_lib`, and only in the
//! `headless` build.
//!
//! A [`ServerCore`] opens one profile (locked as the app locks its own, a
//! pending restore finished, the store and its catalogue opened) and is a
//! device of its account's space: its requests of protocol v1 go over a
//! [`Relay`] to the supervisor, which answers them on that space, whatever
//! origin the profile keeps ([`CORE_ORIGIN`], which no network resolves).
//! The supervisor gives it a new device token at every start ([`Join`]);
//! the token and the account key it is handed live in this process's memory
//! only, never in the profile or a log.
//!
//! The core takes the server's records the first time (서버 자료로 시작), so
//! a new profile's defaults never reach the account's devices; afterwards
//! rounds run as on any device. When the server's records cannot be applied
//! or the server was restored, the core matches the server again by itself
//! (이 기기를 서버에 맞추기): it has no person to choose, and its data is
//! the space's.
//!
//! Its supervisor sends it the account's secrets as devices sealed them with
//! the account key (`cybercampus`, the eClass login) and, once a device
//! supplies it, the key: the core opens the login in memory for each use
//! (never in a file, a log line or an error) and fetches 사이버캠퍼스 for the
//! account (`campus.rs`): on the account's interval (`server_settings`), when
//! a device asks (`/v1/core/*`, [`ServerCore::job`]), and the reads a person
//! starts; every request to the school waits for a turn its supervisor
//! grants (`school.rs`). Without the key the fetch waits, and the status
//! says why ([`WAITING_FOR_KEY`]). What it fetched reaches the account's
//! devices as their records do: courses and tasks, and its notices as
//! `course_notice` (`device_sync/records/course_notices.rs`), whose files
//! it serves to the account's devices by hash. It classifies those notices
//! with its supervisor's shared embedding (`classify.rs`), and their
//! records carry the class once it has one. It computes the account's
//! alerts (new notices and 과제·마감, 다시 맞추기 detection and its proposals,
//! the overloaded week) and asks its supervisor to push them to the
//! account's phones (`alerts.rs`).
//!
//! The account's AI jobs (B36) run with the operator's AI the supervisor
//! hands over ([`ServerCore::hold_ai`]), which needs no account key: the
//! loop in `ai.rs` runs them as rounds bring them.
use std::fmt;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use std::collections::HashMap;

use rhythm_device_sync::account::{AccountKey, Ciphertext, KeyCommit};
use rhythm_device_sync::wire::core_link::AiSettings;
use tokio::sync::Notify;
use zeroize::Zeroizing;

mod alerts;
mod campus;
mod classify;
pub mod feed;
mod school;

pub use rhythm_device_sync::wire::core_link::Method;
pub use school::{School, TurnFuture, Turns};

pub use crate::device_sync::link::relay::{
    EmbedExchange, Exchange, Notified, NotifyExchange, Relay, RelayError, RelayRequest,
    RelayResponse,
};
pub use rhythm_device_sync::wire::core_link::Join;

use crate::archive::cybercampus::credentials::Vault;
use crate::assistant::keys::KeyVault;
use crate::core::DataDirLock;
use crate::device_sync::commands;
use crate::device_sync::link::Link;
use crate::device_sync::origin::Origin;
use crate::device_sync::runner::{DeviceSyncChanged, DeviceSyncStatus, Events};
use crate::device_sync::token::{Token, TokenVault};
use crate::host::Windowless;
use crate::secrets::{SecretKind, SecretStore, SharedSecrets};
use crate::state::{Core, Parts, Vaults};
use crate::storage::device_sync::SyncState;
use crate::storage::Store;

/// The origin a server's core keeps as its paired server: its requests go
/// over the link, never to this name (`.invalid` resolves nowhere).
pub const CORE_ORIGIN: &str = crate::device_sync::CORE_ORIGIN;
/// The name a server's core gives its own device.
const DEVICE_NAME: &str = "Rhythm 서버";
/// Why the eClass login cannot be read yet.
pub const WAITING_FOR_KEY: &str = "열쇠를 기다리는 중입니다. 로그인한 기기가 열리면 이어집니다.";
/// The name of the account's secret that holds the eClass login: the JSON
/// `{"id": <학번>, "password": <비밀번호>}` a device sealed with the account key
/// (`device_sync/account/secret.rs`).
pub const CYBERCAMPUS_SECRET: &str = "cybercampus";
/// Secrets reach a server's core sealed from the account's devices.
const FROM_DEVICES: &str = "서버의 비밀은 계정의 기기에서 맡깁니다.";
/// The first wait after the core failed to settle its sync, doubling.
const SETTLE_FIRST: Duration = Duration::from_secs(30);
const SETTLE_LONGEST: Duration = Duration::from_secs(15 * 60);
/// How often the core looks at its sync's state without being told to.
const SETTLE_LOOK: Duration = Duration::from_secs(5 * 60);

/// Why a profile did not open.
#[derive(Debug)]
pub enum OpenError {
    /// Another process holds the profile.
    Locked(String),
    /// A restore left half done could not be finished.
    Restore(String),
    /// The store could not be opened or the core made.
    Store(String),
}

impl fmt::Display for OpenError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Locked(reason) => write!(formatter, "the profile is in use: {reason}"),
            Self::Restore(reason) => write!(formatter, "a restore could not be finished: {reason}"),
            Self::Store(reason) => write!(formatter, "the store did not open: {reason}"),
        }
    }
}

impl std::error::Error for OpenError {}

/// A key whose commitment is not the account's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyRefused;

/// The core's device token, the only secret of its kind here.
#[derive(Default)]
struct CoreToken(Mutex<Option<(String, Zeroizing<String>)>>);

impl CoreToken {
    fn held(&self) -> std::sync::MutexGuard<'_, Option<(String, Zeroizing<String>)>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl SecretStore for CoreToken {
    fn availability(&self) -> Result<(), &'static str> {
        Ok(())
    }

    fn get(&self, kind: SecretKind, name: &str) -> Result<Option<String>, String> {
        Ok(match (kind, &*self.held()) {
            (SecretKind::SyncToken, Some((origin, token))) if origin == name => {
                Some(token.as_str().to_owned())
            }
            _ => None,
        })
    }

    fn set(&self, kind: SecretKind, name: &str, value: &str) -> Result<(), String> {
        if kind != SecretKind::SyncToken {
            return Err(FROM_DEVICES.into());
        }
        *self.held() = Some((name.to_owned(), Zeroizing::new(value.to_owned())));
        Ok(())
    }

    fn delete(&self, kind: SecretKind, name: &str) -> Result<(), String> {
        let mut held = self.held();
        if kind == SecretKind::SyncToken && held.as_ref().is_some_and(|(origin, _)| origin == name)
        {
            *held = None;
        }
        Ok(())
    }
}

/// The account's secrets: each as a device sealed it with the account key,
/// sent by the supervisor; closed until a device's key is here, and opened in
/// memory only for the use that reads it. The AI's key is the server's own
/// (DECISIONS U43): no account secret holds one.
#[derive(Default)]
struct AccountSecrets {
    key: Mutex<Option<AccountKey>>,
    /// The account's id, which each secret's sealing names.
    account: Mutex<Option<String>>,
    sealed: Mutex<HashMap<String, (Ciphertext, u32)>>,
}

/// A sealed secret that does not open with the key held.
const UNREADABLE: &str =
    "서버에 맡긴 사이버캠퍼스 로그인을 열지 못했습니다. 기기에서 다시 맡겨 주세요.";

impl AccountSecrets {
    fn key(&self) -> std::sync::MutexGuard<'_, Option<AccountKey>> {
        self.key
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn sealed(&self) -> std::sync::MutexGuard<'_, HashMap<String, (Ciphertext, u32)>> {
        self.sealed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether a device has put the secret `name` on the server.
    fn has(&self, name: &str) -> bool {
        self.sealed().contains_key(name)
    }

    /// The secret `name` opened, in memory; `None` when no device put it.
    fn open(&self, name: &str) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
        let key = self.key().clone().ok_or(WAITING_FOR_KEY)?;
        let Some((ciphertext, version)) = self.sealed().get(name).cloned() else {
            return Ok(None);
        };
        let account = self
            .account
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .ok_or(UNREADABLE)?;
        crate::device_sync::account::secret::open(&key, &account, version, name, &ciphertext)
            .map(Some)
            .map_err(|_| UNREADABLE.to_owned())
    }
}

impl SecretStore for AccountSecrets {
    fn availability(&self) -> Result<(), &'static str> {
        if self.key().is_some() {
            Ok(())
        } else {
            Err(WAITING_FOR_KEY)
        }
    }

    fn get(&self, kind: SecretKind, _name: &str) -> Result<Option<String>, String> {
        self.availability()?;
        if kind != SecretKind::CybercampusLogin {
            return Ok(None);
        }
        self.open(CYBERCAMPUS_SECRET)?
            .map(|opened| {
                String::from_utf8(opened.to_vec()).map_err(|error| {
                    let mut bytes = error.into_bytes();
                    zeroize::Zeroize::zeroize(&mut bytes);
                    UNREADABLE.to_owned()
                })
            })
            .transpose()
    }

    fn set(&self, _kind: SecretKind, _name: &str, _value: &str) -> Result<(), String> {
        self.availability()?;
        Err(FROM_DEVICES.into())
    }

    fn delete(&self, _kind: SecretKind, _name: &str) -> Result<(), String> {
        Ok(())
    }
}

/// What the core's sync loop tells the rest of the core.
#[derive(Default)]
struct Shared {
    core: OnceLock<Weak<Core>>,
    /// The sync's state may need the core to settle it.
    settle: Notify,
    /// After a revocation the core merges with what it kept, instead of
    /// taking the server's records.
    merge_next: AtomicBool,
    /// The space moved: run a round now.
    moved: Notify,
    /// The last state and problem written to the log.
    last: Mutex<Option<(&'static str, Option<&'static str>)>>,
    /// The operator's AI and the AI jobs' loop (B36).
    ai: Arc<ai::AiJobs>,
}

impl Shared {
    fn core(&self) -> Option<Arc<Core>> {
        self.core.get().and_then(Weak::upgrade)
    }
}

struct CoreEvents(Arc<Shared>);

impl Events for CoreEvents {
    fn status(&self, status: &DeviceSyncStatus) {
        let now = (status.state, status.problem);
        let mut last = self
            .0
            .last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *last != Some(now) {
            *last = Some(now);
            eprintln!(
                "기기 동기화: {}{}",
                status.state,
                status
                    .problem
                    .map(|problem| format!(" ({problem})"))
                    .unwrap_or_default()
            );
        }
        drop(last);
        if matches!(status.state, "choose" | "stopped") || (status.state == "off" && status.paired)
        {
            self.0.settle.notify_one();
        }
    }

    fn changed(&self, _changed: &DeviceSyncChanged) {
        // A round brought something: an AI job, perhaps, or its 취소.
        self.0.ai.wake();
    }

    fn extensions(&self, store: &Store) -> Vec<(String, bool)> {
        self.0
            .core()
            .and_then(|core| core.registry.list(store).ok())
            .map(|list| {
                list.into_iter()
                    .map(|extension| (extension.id.to_owned(), extension.enabled))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn turned_off(&self, _store: &Store, ids: &[String]) {
        if let Some(core) = self.0.core() {
            for id in ids {
                core.registry.stop_work(id);
            }
        }
    }
}

/// One account's profile, opened as a server's core.
pub struct ServerCore {
    core: Arc<Core>,
    token: Arc<CoreToken>,
    secrets: Arc<AccountSecrets>,
    campus: Arc<campus::Campus>,
    classifier: Arc<classify::Classifier>,
    alerts: Arc<alerts::Alerts>,
    shared: Arc<Shared>,
    /// The account key's commitment as the join named it.
    expected: Mutex<Option<KeyCommit>>,
    tasks: Mutex<Vec<crate::runtime::JoinHandle<()>>>,
    _lock: DataDirLock,
}

impl fmt::Debug for ServerCore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("ServerCore").finish_non_exhaustive()
    }
}

impl ServerCore {
    /// Opens the profile in `root` (made, owner-only, when missing) as a
    /// server's core whose requests go over `relay` and whose requests to
    /// the school go through `school`. Nothing runs until
    /// [`ServerCore::start`]. Call it within a Tokio runtime.
    ///
    /// # Errors
    ///
    /// When another process holds the profile, a restore cannot be
    /// finished, or the store does not open.
    pub fn open(root: &Path, relay: Arc<dyn Relay>, school: School) -> Result<Self, OpenError> {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(root)
            .map_err(|error| OpenError::Store(error.to_string()))?;
        let lock = crate::core::lock_data_dir(root).map_err(OpenError::Locked)?;
        let restored = crate::backup::recover_pending_restore(root).map_err(OpenError::Restore)?;
        crate::backup::remove_stale_backup_snapshots(root);
        let store = Store::open(&root.join("rhythm.sqlite3")).map_err(OpenError::Store)?;
        store
            .catalog(&crate::archive::definitions())
            .map_err(OpenError::Store)?;
        if let Some(kept) = restored
            .as_ref()
            .and_then(|outcome| outcome.device_sync.as_ref())
        {
            if let Err(error) = store.device_sync_restored(kept) {
                eprintln!("기기 동기화: 복원 뒤 설정을 되살리지 못했습니다: {error}");
            }
        }
        let token = Arc::new(CoreToken::default());
        let secrets = Arc::new(AccountSecrets::default());
        let shared = Arc::new(Shared::default());
        let account: SharedSecrets = secrets.clone();
        let core = Core::with_link(
            Parts {
                store: Arc::new(Mutex::new(store)),
                data_root: root.to_path_buf(),
                host: Windowless::shared(),
                // No model runs here: classification on a server is the
                // supervisor's shared one (PHASE8-PLAN §2.7).
                llama: root.join("llama"),
                vaults: Vaults {
                    login: Vault::held(account.clone()),
                    keys: KeyVault::held(account),
                    token: TokenVault::held(token.clone()),
                    // ChatGPT runs on the devices (U42).
                    chatgpt: crate::assistant::chatgpt::vault::Vault::none(),
                },
                sync_events: Box::new(CoreEvents(shared.clone())),
            },
            Some(Link::Relay(relay.clone())),
        )
        .map_err(OpenError::Store)?;
        let core = Arc::new(core);
        let _ = shared.core.set(Arc::downgrade(&core));
        let fetched = Arc::new(Notify::new());
        let alerts = Arc::new(alerts::Alerts::new(core.store.clone(), relay.clone()));
        let campus = Arc::new(campus::Campus::new(
            core.clone(),
            Arc::new(school),
            secrets.clone(),
            fetched.clone(),
            alerts.clone(),
        ));
        let classifier = Arc::new(classify::Classifier::new(core.clone(), relay, fetched));
        Ok(Self {
            core,
            token,
            secrets,
            campus,
            classifier,
            alerts,
            shared,
            expected: Mutex::new(None),
            tasks: Mutex::new(Vec::new()),
            _lock: lock,
        })
    }

    /// Takes who the core is in its account's space: the first time it
    /// pairs the profile with the space (its records come with
    /// [`ServerCore::start`]); after that it keeps the new token, and a
    /// profile of another space or a revoked device pairs again.
    ///
    /// # Errors
    ///
    /// For a join that does not read or a store that fails.
    pub fn join(&self, join: &Join) -> Result<(), String> {
        let origin = Origin::parse(CORE_ORIGIN).map_err(str::to_owned)?;
        let token = Token::parse(join.token.expose()).ok_or("the join's token is not a token")?;
        *self
            .expected
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = join.key_commit;
        *self
            .secrets
            .account
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(join.account.clone());
        let sync = &self.core.device_sync;
        let revoked = sync.with_store(|store| {
            let config = store.device_sync_config()?;
            let kept = store
                .device_sync_read(crate::storage::device_sync::kept)
                .map_err(|error| error.to_string())?;
            let space = kept
                .and_then(|kept| kept.pairing)
                .and_then(|pairing| pairing.space_id);
            let same = config.origin.as_deref() == Some(origin.as_str())
                && space.as_deref() == Some(join.space.as_str());
            let revoked = config.state == SyncState::Revoked;
            if config.origin.is_some() && (!same || revoked) {
                store.device_sync_disconnect()?;
            }
            if (config.origin.is_none() || !same || revoked)
                && !store.device_sync_pair(
                    origin.as_str(),
                    &join.space,
                    &join.epoch,
                    DEVICE_NAME,
                )?
            {
                return Err("the profile's sync could not be paired".to_owned());
            }
            Ok(same && revoked)
        })?;
        sync.tokens
            .save(origin.as_str(), &token)
            .map_err(|_| "the token could not be kept".to_owned())?;
        sync.reset(Some((origin.as_str().to_owned(), Some(token))));
        self.shared.merge_next.store(revoked, Ordering::Release);
        Ok(())
    }

    /// Starts the core: device sync's loop, the settling of its state (the
    /// first 서버 자료로 시작, and 서버에 맞추기 when needed), and a round each
    /// time the space moves ([`ServerCore::space_moved`]).
    pub fn start(&self) {
        self.core.start_server();
        let core = self.core.clone();
        let shared = self.shared.clone();
        let alerts = self.alerts.clone();
        let following = crate::runtime::spawn(async move {
            loop {
                shared.moved.notified().await;
                // Off or waiting for a choice, there is nothing to run.
                let _ = commands::now(&core.device_sync).await;
                // A device may have turned the account's alerts on.
                alerts.wake();
            }
        });
        let core = self.core.clone();
        let shared = self.shared.clone();
        let settling = crate::runtime::spawn(async move {
            let mut failures = 0_u32;
            loop {
                let wait = match settle(&core, &shared).await {
                    Ok(()) => {
                        failures = 0;
                        SETTLE_LOOK
                    }
                    Err(message) => {
                        eprintln!("기기 동기화: {message}");
                        let wait = SETTLE_FIRST
                            .saturating_mul(1 << failures.min(10))
                            .min(SETTLE_LONGEST);
                        failures = failures.saturating_add(1);
                        wait
                    }
                };
                tokio::select! {
                    () = shared.settle.notified() => {}
                    () = tokio::time::sleep(wait) => {}
                }
            }
        });
        let fetching = crate::runtime::spawn(self.campus.clone().run());
        let classifying = crate::runtime::spawn(self.classifier.clone().run());
        let alerting = crate::runtime::spawn(self.alerts.clone().run());
        let jobs = ai::spawn(self.core.clone(), self.shared.ai.clone());
        self.tasks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend([following, settling, fetching, classifying, alerting, jobs]);
        self.shared.settle.notify_one();
    }

    /// Reads the server's shared notice feed at `mirror` (its database, which
    /// the server's feed host keeps: `serve --feed`, PHASE8-PLAN E1) and asks
    /// its supervisor to push the new notices the account hears of to its
    /// phones (`alerts/feed.rs`). Call it before [`ServerCore::start`].
    pub fn read_feed(&self, mirror: std::path::PathBuf) {
        self.alerts.read_feed(mirror);
    }

    /// Holds the operator's AI the supervisor handed over (`serve
    /// --ai-key`), in memory: the account's AI jobs run with it (B36).
    pub fn hold_ai(&self, settings: AiSettings) {
        self.shared.ai.hold(&settings);
    }

    /// Whether the operator's AI is here.
    #[must_use]
    pub fn ai_held(&self) -> bool {
        self.shared.ai.has_ai()
    }

    /// The supervisor says the account's space moved: a round runs now.
    /// Several before it starts make one.
    pub fn space_moved(&self) {
        self.shared.moved.notify_one();
    }

    /// Holds the account key a device supplied, in memory.
    ///
    /// # Errors
    ///
    /// [`KeyRefused`] when its commitment is not the one the join named.
    pub fn hold_key(&self, key: AccountKey) -> Result<KeyCommit, KeyRefused> {
        let commit = key.commit();
        let expected = *self
            .expected
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if expected != Some(commit) {
            return Err(KeyRefused);
        }
        *self.secrets.key() = Some(key);
        self.campus.wake();
        Ok(commit)
    }

    /// Drops the account key (서버에서 열쇠 지우기): a fetch in flight stops and
    /// the eClass session it opened goes with it.
    pub fn forget_key(&self) {
        *self.secrets.key() = None;
        self.campus.login_gone();
    }

    /// Holds the account's secret `name` as a device sealed it, replacing
    /// one of that name. A new eClass login is tried again even after eClass
    /// refused the one before.
    pub fn hold_secret(&self, name: &str, ciphertext: Ciphertext, key_version: u32) {
        self.secrets
            .sealed()
            .insert(name.to_owned(), (ciphertext, key_version));
        if name == CYBERCAMPUS_SECRET {
            self.campus.login_changed();
        }
    }

    /// Drops the account's secret `name`: a device deleted it.
    pub fn drop_secret(&self, name: &str) {
        self.secrets.sealed().remove(name);
        if name == CYBERCAMPUS_SECRET {
            self.campus.login_gone();
        }
    }

    /// Runs a server job a device of the account asked for (`/v1/core/*`,
    /// `/v1/files/<sha256>`; `rhythm_device_sync::wire::core_jobs`). The
    /// future owns what it needs: the core host runs jobs beside its link.
    pub fn job(
        &self,
        method: Method,
        path: &str,
        body: Vec<u8>,
    ) -> impl std::future::Future<Output = JobAnswer> + Send + 'static {
        let campus = self.campus.clone();
        let path = path.to_owned();
        async move { campus.job(method, &path, &body).await }
    }

    /// Whether the account key is here.
    #[must_use]
    pub fn key_held(&self) -> bool {
        self.secrets.key().is_some()
    }

    /// Sync's state here, as 설정 › 기기 동기화 names it (`on`, `off`, …).
    #[must_use]
    pub fn sync_state(&self) -> &'static str {
        self.core
            .device_sync
            .with_store(|store| store.device_sync_config())
            .map_or("unknown", |config| config.state.as_str())
    }

    /// Stops the core as the app stops at its exit, and drops the key and
    /// the token.
    pub async fn shutdown(self) {
        self.core.archive.cancel();
        let tasks = std::mem::take(
            &mut *self
                .tasks
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        for task in tasks {
            task.abort();
        }
        self.core.shutdown_server().await;
        self.shared.ai.forget();
        self.forget_key();
        *self.token.held() = None;
    }

    #[cfg(test)]
    pub(crate) fn core(&self) -> &Arc<Core> {
        &self.core
    }
}

/// A server job's answer: its status, its type (JSON unless a file's) and
/// its body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobAnswer {
    pub status: u16,
    pub content_type: Option<String>,
    pub body: Vec<u8>,
}

/// Settles sync's state where no person can choose: the first time and
/// after a revocation it starts from the server's records (or merges what
/// it kept), and when the server's records cannot be applied or the server
/// was restored it matches the server.
async fn settle(core: &Arc<Core>, shared: &Shared) -> Result<(), String> {
    let sync = &core.device_sync;
    let config = sync.with_store(Store::device_sync_config)?;
    let settled = match config.state {
        SyncState::Off if config.origin.is_some() => {
            if shared.merge_next.swap(false, Ordering::AcqRel) {
                commands::merge(sync).await
            } else {
                commands::start_from_server(sync).await
            }
        }
        SyncState::Choose | SyncState::Stopped => commands::match_server(sync).await,
        _ => return Ok(()),
    };
    settled.map(|_| ()).map_err(|error| error.message)
}

mod ai;
#[cfg(test)]
mod ai_e2e_tests;
#[cfg(test)]
mod ai_tests;
#[cfg(test)]
mod device_tests;
#[cfg(test)]
mod e2e_tests;
#[cfg(test)]
mod tests;
