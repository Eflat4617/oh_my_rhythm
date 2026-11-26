//! Tests only: the runner and the 기기 동기화 commands against the real sync
//! server in the same process, with no socket and no clock of the network:
//! a [`Local`] connector hands each request to the server's handler, logs
//! it, can go offline or hold a request until the test lets it go, and
//! checks that the device's store is not locked while a request is out
//! (I13). Devices have their own temporary profile, an in-memory token
//! vault and an event recorder. An [`AccountServer`] is the server in
//! account mode (PHASE8-PLAN §2.3), reached the same way.
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use axum::body::Body as HttpBody;
use axum::http::Request as HttpRequest;
use rhythm_sync_server::accounts::{Accounts, MemoryKeys, Pepper, Supervisor};
use rhythm_sync_server::system::{Clock, OsRandom, SystemClock};
use rhythm_sync_server::{handle, Server};
use tokio::sync::Notify;

use super::origin::Origin;
use super::runner::{Connect, DeviceSync, DeviceSyncChanged, DeviceSyncStatus, Events};
use super::token::TokenVault;
use super::transport::{BatchLimits, Method, Request, Response, Transport, TransportError};
use crate::extensions;
use crate::operation_gate::AdmissionGate;
use crate::storage::planner::PlannerPorts;
use crate::storage::Store;

/// The origin devices pair with: the connector ignores it.
pub(crate) const ORIGIN: &str = "https://sync.test";

/// A sync server in a temporary folder, on the system clock.
pub(crate) struct LocalServer {
    pub(crate) server: Arc<Server>,
    _directory: tempfile::TempDir,
}

impl LocalServer {
    pub(crate) fn new() -> Self {
        Self::limited(u64::try_from(rhythm_device_sync::wire::MAX_BATCH_BYTES).unwrap())
    }

    /// A server whose batches in parts may take `max_batch_bytes`.
    pub(crate) fn limited(max_batch_bytes: u64) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("server");
        rhythm_sync_server::Store::create(&path, SystemClock.now_ms(), &OsRandom).unwrap();
        let server = Arc::new(
            Server::new(
                rhythm_sync_server::Store::open(&path).unwrap(),
                Arc::new(SystemClock),
                Arc::new(OsRandom),
            )
            .with_max_batch_bytes(max_batch_bytes),
        );
        Self {
            server,
            _directory: directory,
        }
    }

    /// A pairing code as the server's CLI prints it (`ABCDE-FGHJK`).
    pub(crate) fn code(&self) -> String {
        self.server
            .store()
            .new_pairing_code(None, SystemClock.now_ms(), &OsRandom)
            .unwrap()
            .0
            .grouped()
    }
}

/// A sync server in account mode (`init --accounts`) in a temporary folder,
/// on the system clock, with the account keys its cores would hold in
/// memory.
pub(crate) struct AccountServer {
    pub(crate) supervisor: Arc<Supervisor>,
    pub(crate) keys: Arc<MemoryKeys>,
    _directory: tempfile::TempDir,
}

impl AccountServer {
    pub(crate) fn new() -> Self {
        Self::build(None, None, None)
    }

    /// The same, telling devices its accounts' cores push the shared feed's
    /// new notices (`serve --feed`'s place, E1).
    pub(crate) fn with_feed_alerts() -> Self {
        Self::build_with(None, None, None, true)
    }

    /// The same, sending pushes through `provider` (`serve --fcm`'s place).
    pub(crate) fn with_push(provider: Arc<dyn rhythm_sync_server::push::Provider>) -> Self {
        Self::build(Some(provider), None, None)
    }

    /// The same, the account keys and the server jobs going to `holder`
    /// (a core in this process, a scripted one; B35).
    pub(crate) fn with_holder(holder: Arc<dyn rhythm_sync_server::accounts::KeyHolder>) -> Self {
        Self::build(None, None, Some(holder))
    }

    /// The same, telling devices its accounts' cores run AI jobs with `ai`
    /// (`serve --ai-key`'s place, B36).
    #[cfg(feature = "headless")]
    pub(crate) fn with_ai(ai: rhythm_device_sync::wire::ServerAi) -> Self {
        Self::build(None, Some(ai), None)
    }

    fn build(
        provider: Option<Arc<dyn rhythm_sync_server::push::Provider>>,
        ai: Option<rhythm_device_sync::wire::ServerAi>,
        holder: Option<Arc<dyn rhythm_sync_server::accounts::KeyHolder>>,
    ) -> Self {
        Self::build_with(provider, ai, holder, false)
    }

    fn build_with(
        provider: Option<Arc<dyn rhythm_sync_server::push::Provider>>,
        ai: Option<rhythm_device_sync::wire::ServerAi>,
        holder: Option<Arc<dyn rhythm_sync_server::accounts::KeyHolder>>,
        feed: bool,
    ) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let data = directory.path().join("data");
        Accounts::create(&data, SystemClock.now_ms()).unwrap();
        let keys = Arc::new(MemoryKeys::default());
        let mut supervisor = Supervisor::new(
            Accounts::open(&data, Pepper::from_bytes([0x5e; 32])).unwrap(),
            holder.unwrap_or_else(|| keys.clone()),
            Arc::new(SystemClock),
            Arc::new(OsRandom),
        );
        if let Some(provider) = provider {
            supervisor = supervisor.with_push_provider(provider);
        }
        if let Some(ai) = ai {
            supervisor = supervisor.with_ai(ai);
        }
        if feed {
            supervisor = supervisor.with_feed_alerts();
        }
        Self {
            supervisor: Arc::new(supervisor),
            keys,
            _directory: directory,
        }
    }

    pub(crate) fn accounts(&self) -> &Accounts {
        self.supervisor.accounts()
    }

    /// The server's data folder (the accounts file, the spaces).
    pub(crate) fn directory(&self) -> &Path {
        self._directory.path()
    }

    /// `account add <name>`: the first invitation as the operator hands it
    /// over (`ABCDE-FGHJK`).
    pub(crate) fn add(&self, name: &str) -> String {
        let (_, invitation) = self
            .accounts()
            .add(name, SystemClock.now_ms(), &OsRandom)
            .unwrap();
        invitation.code.grouped()
    }

    /// `account invite <name> --reset`.
    pub(crate) fn reset(&self, name: &str) -> String {
        self.accounts()
            .invite(name, true, SystemClock.now_ms(), &OsRandom)
            .unwrap()
            .code
            .grouped()
    }

    /// The account `name`'s id.
    pub(crate) fn id(&self, name: &str) -> String {
        self.accounts().find(name).unwrap().unwrap().id
    }
}

/// The server a link hands requests to.
#[derive(Clone)]
enum Target {
    Space(Arc<Server>),
    Accounts(Arc<Supervisor>),
}

/// What a link does to the next request.
#[derive(Default)]
struct Controls {
    offline: AtomicBool,
    /// Requests wait here while set, until the test notifies.
    hold: Mutex<Option<Arc<Notify>>>,
    /// Notified when a request starts waiting at the hold.
    held: Notify,
    /// How large pushes' requests may be; protocol v1's when unset.
    limits: Mutex<Option<BatchLimits>>,
}

/// Connects a device to a [`LocalServer`] in the same process.
#[derive(Clone)]
pub(crate) struct Local {
    /// The server requests go to; a test may move the device to another.
    target: Arc<Mutex<Target>>,
    store: Arc<Mutex<Store>>,
    /// Every request that left the device: method and path without query.
    pub(crate) log: Arc<Mutex<Vec<String>>>,
    /// When each of them left, on the runtime's clock.
    times: Arc<Mutex<Vec<tokio::time::Instant>>>,
    controls: Arc<Controls>,
}

impl Local {
    pub(crate) fn requests(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    pub(crate) fn forget_requests(&self) {
        self.log.lock().unwrap().clear();
        self.times.lock().unwrap().clear();
    }

    /// When each request since the last [`Local::forget_requests`] left.
    pub(crate) fn times(&self) -> Vec<tokio::time::Instant> {
        self.times.lock().unwrap().clone()
    }

    pub(crate) fn set_offline(&self, offline: bool) {
        self.controls.offline.store(offline, Ordering::SeqCst);
    }

    /// Holds every request from now on until the returned notify is
    /// notified (or the request is dropped).
    pub(crate) fn hold(&self) -> Arc<Notify> {
        let release = Arc::new(Notify::new());
        *self.controls.hold.lock().unwrap() = Some(release.clone());
        release
    }

    pub(crate) fn unhold(&self) {
        *self.controls.hold.lock().unwrap() = None;
    }

    /// Waits until a request waits at the hold.
    pub(crate) async fn held(&self) {
        self.controls.held.notified().await;
    }

    /// From now on, pushes take these limits.
    pub(crate) fn set_batch_limits(&self, limits: BatchLimits) {
        *self.controls.limits.lock().unwrap() = Some(limits);
    }
}

impl Connect for Local {
    type Transport = Local;

    fn connect(&self, _origin: &Origin) -> Local {
        self.clone()
    }
}

impl Transport for Local {
    fn batch_limits(&self) -> BatchLimits {
        self.controls
            .limits
            .lock()
            .unwrap()
            .unwrap_or(BatchLimits::PROTOCOL)
    }

    async fn send<'a>(&'a self, request: Request<'a>) -> Result<Response, TransportError> {
        assert!(
            self.store.try_lock().is_ok(),
            "a request went out while the device held its store (I13)"
        );
        let method = match request.method {
            Method::Get => "GET",
            Method::Post => "POST",
        };
        let route = request
            .path
            .split('?')
            .next()
            .unwrap_or_default()
            .to_owned();
        self.log.lock().unwrap().push(format!("{method} {route}"));
        self.times.lock().unwrap().push(tokio::time::Instant::now());
        if self.controls.offline.load(Ordering::SeqCst) {
            return Err(TransportError::Unreachable);
        }
        let hold = self.controls.hold.lock().unwrap().clone();
        if let Some(release) = hold {
            let released = release.notified();
            tokio::pin!(released);
            released.as_mut().enable();
            self.controls.held.notify_waiters();
            released.await;
        }
        let mut forwarded = HttpRequest::builder().method(method).uri(&request.path);
        if let Some(token) = request.token {
            forwarded = forwarded.header("authorization", format!("Bearer {token}"));
        }
        let forwarded = forwarded
            .body(request.body.map_or_else(HttpBody::empty, HttpBody::from))
            .unwrap();
        let target = self.target.lock().unwrap().clone();
        let response = match &target {
            Target::Space(server) => handle(server, forwarded).await,
            Target::Accounts(supervisor) => {
                rhythm_sync_server::accounts::handle(supervisor, forwarded).await
            }
        };
        let status = response.status().as_u16();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .map_err(|_| TransportError::Interrupted)?
            .to_vec();
        Ok(Response { status, body })
    }
}

/// Runs once, from the runner's announcement that a round began.
pub(crate) type OnSyncing = Box<dyn FnOnce() + Send>;

/// What the runner told the app.
#[derive(Default)]
pub(crate) struct Recorder {
    pub(crate) statuses: Mutex<Vec<DeviceSyncStatus>>,
    pub(crate) changed: Mutex<Vec<DeviceSyncChanged>>,
    pub(crate) turned_off: Mutex<Vec<String>>,
    /// Runs at the next status that says a round is syncing: the moment a
    /// round has read its state and sent nothing yet.
    pub(crate) on_syncing: Mutex<Option<OnSyncing>>,
}

struct Recording(Arc<Recorder>);

/// The extensions a round can turn off.
const EXTENSIONS: [&str; 6] = [
    extensions::NOTICES,
    extensions::CYBERCAMPUS,
    extensions::PLANNER,
    extensions::ASSISTANT,
    extensions::STUDIUM,
    extensions::CAMPUS,
];

impl Events for Recording {
    fn status(&self, status: &DeviceSyncStatus) {
        self.0.statuses.lock().unwrap().push(status.clone());
        if status.syncing {
            let hook = self.0.on_syncing.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
        }
    }

    fn changed(&self, changed: &DeviceSyncChanged) {
        self.0.changed.lock().unwrap().push(changed.clone());
    }

    fn extensions(&self, store: &Store) -> Vec<(String, bool)> {
        EXTENSIONS
            .iter()
            .map(|id| ((*id).to_owned(), store.enabled(id).unwrap()))
            .collect()
    }

    fn turned_off(&self, _store: &Store, ids: &[String]) {
        self.0
            .turned_off
            .lock()
            .unwrap()
            .extend(ids.iter().cloned());
    }
}

/// A device: its profile, its runner and how it reaches the server.
pub(crate) struct Device {
    pub(crate) sync: Arc<DeviceSync<Local>>,
    pub(crate) store: Arc<Mutex<Store>>,
    pub(crate) link: Local,
    pub(crate) events: Arc<Recorder>,
    pub(crate) gate: Arc<AdmissionGate>,
    pub(crate) directory: tempfile::TempDir,
}

impl Device {
    /// A fresh profile with the planner on and sync off.
    pub(crate) fn new(server: &LocalServer) -> Self {
        Self::reaching(Target::Space(server.server.clone()))
    }

    /// A fresh profile, as [`Device::new`], whose server is in account mode.
    pub(crate) fn for_accounts(server: &AccountServer) -> Self {
        Self::reaching(Target::Accounts(server.supervisor.clone()))
    }

    fn reaching(target: Target) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let (ports, _clock) = PlannerPorts::pinned("Asia/Seoul");
        let store =
            Store::open_with_ports(&directory.path().join("rhythm.sqlite3"), ports).unwrap();
        store.set_enabled(extensions::PLANNER, true).unwrap();
        let store = Arc::new(Mutex::new(store));
        let link = Local {
            target: Arc::new(Mutex::new(target)),
            store: store.clone(),
            log: Arc::default(),
            times: Arc::default(),
            controls: Arc::default(),
        };
        let gate = Arc::new(AdmissionGate::default());
        let events = Arc::new(Recorder::default());
        let sync = Arc::new(DeviceSync::new(
            link.clone(),
            TokenVault::memory(),
            store.clone(),
            directory.path().to_path_buf(),
            gate.clone(),
            Box::new(Recording(events.clone())),
        ));
        Self {
            sync,
            store,
            link,
            events,
            gate,
            directory,
        }
    }

    pub(crate) fn with<T>(&self, work: impl FnOnce(&Store) -> T) -> T {
        work(&self.store.lock().unwrap())
    }

    pub(crate) fn query<T>(&self, work: impl FnOnce(&rusqlite::Connection) -> T) -> T {
        self.with(|store| super::records::tests::with_connection(store, work))
    }

    /// The token the vault keeps, the only place it is.
    pub(crate) fn token(&self) -> String {
        let stored = self.sync.tokens.stored();
        assert_eq!(stored.len(), 1, "one token");
        stored[0].1.clone()
    }

    /// From now on this device's requests go to `server` (a one-space
    /// server), whatever origin it names.
    pub(crate) fn reach(&self, server: &LocalServer) {
        *self.link.target.lock().unwrap() = Target::Space(server.server.clone());
    }

    /// From now on this device's requests go to the account server `server`.
    pub(crate) fn reach_accounts(&self, server: &AccountServer) {
        *self.link.target.lock().unwrap() = Target::Accounts(server.supervisor.clone());
    }

    /// The account login the vault keeps, the only place it is.
    pub(crate) fn login(&self) -> super::account::Login {
        let origin = super::origin::Origin::stored(ORIGIN).unwrap();
        self.sync.logins.load(origin.as_str()).unwrap().unwrap()
    }

    /// Fails when `secret` is in any file of the profile's folder.
    pub(crate) fn assert_not_on_disk(&self, secret: &str) {
        assert_not_in_files(self.directory.path(), secret);
    }
}

/// Fails when `secret` is in any file under `root` (without printing it).
pub(crate) fn assert_not_in_files(root: &Path, secret: &str) {
    assert_bytes_not_in_files(root, secret.as_bytes());
}

/// Fails when the bytes `needle` are in any file under `root` (without
/// printing them).
pub(crate) fn assert_bytes_not_in_files(root: &Path, needle: &[u8]) {
    let mut found = Vec::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                let bytes = std::fs::read(&path).unwrap_or_default();
                if bytes.windows(needle.len()).any(|window| window == needle) {
                    found.push(path.display().to_string());
                }
            }
        }
    }
    assert!(found.is_empty(), "a secret is in {found:?}");
}
