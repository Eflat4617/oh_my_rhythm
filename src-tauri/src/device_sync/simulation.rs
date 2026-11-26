//! Devices and a server in one process (PHASE5-PLAN §2.11 "흉내"): the real
//! sync server (`rhythm-sync-server`: its store in a temporary folder and
//! the handler every route goes through), real `Store`s in temporary
//! folders, and a transport between them that can fail as a network does:
//! a request that never arrives, an answer lost after the server acted, a
//! request that arrives twice, a change stream cut short, the device
//! offline, and another device's round slipping in first.
//!
//! Every request also checks that its device's store is not locked while
//! the request is out (I13). A link that watches its pushes
//! ([`Link::watch_pushes`]) also checks every batch the server takes against
//! the state the device committed (I3) and keeps it, so a test can follow the
//! server's history (`simulation/property_tests.rs`).
use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use axum::body::Body as HttpBody;
use axum::http::Request as HttpRequest;
use std::path::PathBuf;

use rhythm_device_sync::wire::{
    BatchAccepted, BatchCommit, BatchPart, BatchRequest, Paired, Status,
};
use rhythm_device_sync::{Body, Digest, Record, RecordKey, RecordType, State};
use rhythm_sync_server::maintenance::{self, BackupKind};
use rhythm_sync_server::system::{Clock, OsRandom};
use rhythm_sync_server::{handle, Server};
use rusqlite::params;
use serde_json::json;

use super::local_backup::{self, Reason};
use super::records::tests::with_connection;
use super::round::choices::DeviceSyncPreview;
use super::round::{adopt, check_rules, preview, round, upload, Outcome, RoundError, Start};
use super::transport::{BatchLimits, Method, Remote, Request, Response, Transport, TransportError};
use crate::storage::device_sync::SyncState;
use crate::storage::planner::{PlannerPorts, TestClock};
use crate::storage::Store;

/// The server's clock: times on the server decide nothing (I8).
#[derive(Debug)]
struct ServerClock;

impl Clock for ServerClock {
    fn now_ms(&self) -> i64 {
        TestClock::START_MS
    }
}

/// A conflict log entry: type, key, field, mine, kept.
pub(crate) type Logged = (
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// A way the network fails one request.
pub(crate) enum Fault {
    /// The request never reaches the server.
    Unreachable,
    /// The server acts on the request; its answer is lost.
    LoseAnswer,
    /// The request reaches the server twice; the second answer comes back.
    Twice,
    /// The change stream loses its end line.
    CutStream,
    /// Something happens on the way: another device's round (끼어들기).
    Before(Hook),
}

pub(crate) type Hook = Box<dyn FnOnce() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send>;

/// The server now: a restore of the server replaces it (`Sim::restore_server`).
type ServerCell = Arc<Mutex<Option<Arc<Server>>>>;

/// The server: the real store and handler.
pub(crate) struct Sim {
    server: ServerCell,
    directory: tempfile::TempDir,
    /// What the parts of one batch may take together on this server.
    max_batch_bytes: u64,
}

fn open_server(path: &Path, max_batch_bytes: u64) -> Arc<Server> {
    Arc::new(
        Server::new(
            rhythm_sync_server::Store::open(path).unwrap(),
            Arc::new(ServerClock),
            Arc::new(OsRandom),
        )
        .with_max_batch_bytes(max_batch_bytes),
    )
}

impl Sim {
    pub(crate) fn new() -> Self {
        Self::limited(u64::try_from(rhythm_device_sync::wire::MAX_BATCH_BYTES).unwrap())
    }

    /// A server whose batches in parts may take `max_batch_bytes`.
    pub(crate) fn limited(max_batch_bytes: u64) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("server");
        rhythm_sync_server::Store::create(&path, TestClock::START_MS, &OsRandom).unwrap();
        Self {
            server: Arc::new(Mutex::new(Some(open_server(&path, max_batch_bytes)))),
            directory,
            max_batch_bytes,
        }
    }

    /// The server's data directory.
    pub(crate) fn data(&self) -> PathBuf {
        self.directory.path().join("server")
    }

    pub(crate) fn server(&self) -> Arc<Server> {
        self.server
            .lock()
            .unwrap()
            .clone()
            .expect("the server is running")
    }

    /// The operator's `backup` while the server runs.
    pub(crate) fn backup_server(&self) -> PathBuf {
        maintenance::backup_into_dir(&self.data(), BackupKind::Manual, TestClock::START_MS)
            .unwrap()
            .0
    }

    /// The operator's `restore` of `backup`: the server stops, its data
    /// goes back to the backup under a new epoch, and it serves again.
    pub(crate) fn restore_server(&self, backup: &Path) {
        let mut cell = self.server.lock().unwrap();
        let running = cell.take().unwrap();
        assert_eq!(Arc::strong_count(&running), 1, "no request is out");
        drop(running);
        maintenance::restore(&self.data(), backup, TestClock::START_MS, &OsRandom).unwrap();
        *cell = Some(open_server(&self.data(), self.max_batch_bytes));
    }

    /// The backups `POST /v1/backups` made, oldest first.
    pub(crate) fn pre_upload_backups(&self) -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = std::fs::read_dir(self.data().join(maintenance::BACKUP_DIR))
            .map(|entries| {
                entries
                    .map(|entry| entry.unwrap().path())
                    .filter(|path| {
                        path.file_name()
                            .and_then(|name| name.to_str())
                            .is_some_and(|name| name.starts_with("pre-upload-"))
                    })
                    .collect()
            })
            .unwrap_or_default();
        found.sort();
        found
    }

    async fn call(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<Vec<u8>>,
    ) -> (u16, Vec<u8>) {
        forward(&self.server(), method, path, token, body).await
    }

    /// The server's status, as a paired device reads it.
    pub(crate) async fn status(&self, device: &Device) -> Status {
        self.status_by(&device.token()).await
    }

    /// The server's status, as the device of `token` reads it.
    pub(crate) async fn status_by(&self, token: &str) -> Status {
        let (status, body) = self.call("GET", "/v1/status", Some(token), None).await;
        assert_eq!(status, 200);
        serde_json::from_slice(&body).unwrap()
    }

    /// A token of a device that only reads the server (a test's observer).
    pub(crate) async fn observer(&self) -> String {
        self.pair("관찰").await.token
    }

    /// `by` revokes the device the server knows as `id` (its 기기 목록).
    pub(crate) async fn revoke(&self, by: &Device, id: &str) {
        let (status, _) = self
            .call(
                "POST",
                &format!("/v1/devices/{id}:revoke"),
                Some(&by.token()),
                None,
            )
            .await;
        assert_eq!(status, 200);
    }

    /// A batch from a newer app of sync schema `schema`, as `by` (a task
    /// record of its own key, so no device holds it yet).
    pub(crate) async fn push_raw(&self, by: &Device, base: u64, schema: u32) {
        let epoch: String = by.query(|connection| {
            connection
                .query_row("SELECT epoch FROM device_sync_config", [], |row| row.get(0))
                .unwrap()
        });
        let batch = rhythm_device_sync::wire::BatchRequest {
            batch_id: "0190d5c3-7a3b-7cde-8f00-123456789abc".into(),
            base,
            epoch,
            schema,
            records: vec![Record::new(
                RecordType::new("newer_kind").unwrap(),
                RecordKey::new(["1"]).unwrap(),
                State::Live(Body::from_value(&json!({ "id": "1" })).unwrap()),
            )],
        };
        let (status, body) = self
            .call(
                "POST",
                "/v1/batches",
                Some(&by.token()),
                Some(serde_json::to_vec(&batch).unwrap()),
            )
            .await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    }

    async fn pair(&self, name: &str) -> Paired {
        let (code, _) = self
            .server()
            .store()
            .new_pairing_code(None, TestClock::START_MS, &OsRandom)
            .unwrap();
        let body = json!({ "code": code.grouped(), "name": name })
            .to_string()
            .into_bytes();
        let (status, answer) = self.call("POST", "/v1/pair", None, Some(body)).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&answer));
        serde_json::from_slice(&answer).unwrap()
    }

    /// The first device: a fresh profile with the planner on, paired and
    /// turned on; nothing is pushed yet.
    pub(crate) async fn first(&self, name: &str) -> Device {
        let device = self.paired(name).await;
        device.with(|store| store.device_sync_set_state(SyncState::On).unwrap());
        device
    }

    /// A fresh profile with the planner on, paired with sync still off, as
    /// 짝짓기 leaves it before 합치기 or 서버 자료로 시작.
    pub(crate) async fn paired(&self, name: &str) -> Device {
        let directory = tempfile::tempdir().unwrap();
        let (ports, clock) = PlannerPorts::pinned("Asia/Seoul");
        let store =
            Store::open_with_ports(&directory.path().join("rhythm.sqlite3"), ports).unwrap();
        store.set_enabled("planner", true).unwrap();
        let paired = self.pair(name).await;
        store.device_sync_make_device(name).unwrap();
        with_connection(&store, |connection| {
            connection
                .execute(
                    "UPDATE device_sync_config SET origin='https://sync.test',space_id=?1,epoch=?2,cursor=0 WHERE id=1",
                    params![paired.space, paired.epoch],
                )
                .unwrap();
        });
        self.device(store, clock, paired, directory)
    }

    /// Another device that starts as a copy of `from`'s profile (the same
    /// records, shadow and cursor), with its own device id and token.
    pub(crate) async fn copy(&self, from: &Device, name: &str) -> Device {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("rhythm.sqlite3");
        from.with(|store| copy_file(store, &path));
        let (ports, clock) = PlannerPorts::pinned("Asia/Seoul");
        let store = Store::open_with_ports(&path, ports).unwrap();
        with_connection(&store, |connection| {
            connection
                .execute("DELETE FROM device_sync_device", [])
                .unwrap();
        });
        store.device_sync_make_device(name).unwrap();
        let paired = self.pair(name).await;
        self.device(store, clock, paired, directory)
    }

    fn device(
        &self,
        store: Store,
        clock: Arc<TestClock>,
        paired: Paired,
        directory: tempfile::TempDir,
    ) -> Device {
        let store = Arc::new(Mutex::new(store));
        Device {
            link: Arc::new(Link {
                server: self.server.clone(),
                store: store.clone(),
                faults: Mutex::new(VecDeque::new()),
                offline: AtomicBool::new(false),
                sent: Mutex::new(Vec::new()),
                watch: AtomicBool::new(false),
                pushes: Mutex::new(Vec::new()),
                sizes: Mutex::new(Vec::new()),
                limits: Mutex::new(BatchLimits::PROTOCOL),
                parts: Mutex::new(BTreeMap::new()),
            }),
            store,
            clock,
            token: Mutex::new(paired.token),
            server_id: Mutex::new(paired.device_id),
            directory,
        }
    }
}

fn copy_file(store: &Store, path: &Path) {
    with_connection(store, |connection| {
        connection
            .execute("VACUUM INTO ?1", [path.to_str().unwrap()])
            .unwrap();
    });
}

async fn forward(
    server: &Arc<Server>,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<Vec<u8>>,
) -> (u16, Vec<u8>) {
    let mut request = HttpRequest::builder().method(method).uri(path);
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    let request = request
        .body(body.map_or_else(HttpBody::empty, HttpBody::from))
        .unwrap();
    let response = handle(server, request).await;
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec();
    (status, bytes)
}

/// One device's way to the server.
pub(crate) struct Link {
    server: ServerCell,
    /// The device's store: no request goes out while it is locked (I13).
    store: Arc<Mutex<Store>>,
    faults: Mutex<VecDeque<(&'static str, Fault)>>,
    offline: AtomicBool,
    /// Every request that left the device: method and path without query.
    pub(crate) sent: Mutex<Vec<String>>,
    watch: AtomicBool,
    /// Every batch the server took from this device while it watched.
    pub(crate) pushes: Mutex<Vec<Pushed>>,
    /// Every exchange's route, request bytes and answer bytes.
    pub(crate) sizes: Mutex<Vec<(String, usize, usize)>>,
    /// How large its pushes' requests may be (`set_batch_limits`).
    limits: Mutex<BatchLimits>,
    /// The records of the parts the server took, by batch and place, for
    /// the commit's check (I3).
    parts: Mutex<BTreeMap<String, BTreeMap<u32, Vec<Record>>>>,
}

/// A batch the server took from a device that watches its pushes.
#[derive(Clone, Debug)]
pub(crate) struct Pushed {
    pub(crate) epoch: String,
    /// The rev the server wrote it as.
    pub(crate) rev: u64,
    pub(crate) records: Vec<Record>,
    /// I3: the server's records at `rev` are the device's committed state as
    /// it sent the batch (its records, the tombstones of its shadow and of
    /// the batch), and that state keeps the foreign keys and the planner's
    /// rules; otherwise what differs.
    pub(crate) matched: Result<(), String>,
}

impl Link {
    /// The next request whose path starts with `route` fails as `fault`.
    pub(crate) fn fail_next(&self, route: &'static str, fault: Fault) {
        self.faults.lock().unwrap().push_back((route, fault));
    }

    pub(crate) fn set_offline(&self, offline: bool) {
        self.offline.store(offline, Ordering::SeqCst);
    }

    pub(crate) fn requests(&self) -> usize {
        self.sent.lock().unwrap().len()
    }

    /// Drops the faults no request has met yet.
    pub(crate) fn clear_faults(&self) {
        self.faults.lock().unwrap().clear();
    }

    /// From now on, every batch the server takes is checked and kept
    /// ([`Pushed`]).
    pub(crate) fn watch_pushes(&self) {
        self.watch.store(true, Ordering::SeqCst);
    }

    /// From now on, pushes take these limits: small ones send a few
    /// records in parts.
    pub(crate) fn set_batch_limits(&self, limits: BatchLimits) {
        *self.limits.lock().unwrap() = limits;
    }

    /// Small limits: a batch over 2 KiB goes in parts of about 1 KiB.
    pub(crate) const SMALL: BatchLimits = BatchLimits {
        whole: 2048,
        part: 1024,
        total: rhythm_device_sync::wire::MAX_BATCH_BYTES,
    };

    /// The batch a request the server took carries: a whole batch's, or for
    /// a commit, the records of the parts the server took before it.
    fn taken(&self, route: &str, request: &Request<'_>) -> Option<BatchRequest> {
        let body = request.body.as_deref().unwrap_or_default();
        match route {
            "/v1/batches" => Some(serde_json::from_slice(body).unwrap()),
            "/v1/batches/parts" => {
                let part: BatchPart = serde_json::from_slice(body).unwrap();
                self.parts
                    .lock()
                    .unwrap()
                    .entry(part.batch_id)
                    .or_default()
                    .insert(part.part, part.records);
                None
            }
            "/v1/batches/commit" => {
                let commit: BatchCommit = serde_json::from_slice(body).unwrap();
                // Kept: a commit whose answer was lost is taken again.
                let parts = self.parts.lock().unwrap().get(&commit.batch_id).cloned();
                Some(BatchRequest {
                    batch_id: commit.batch_id,
                    base: commit.base,
                    epoch: commit.epoch,
                    schema: commit.schema,
                    records: parts
                        .into_iter()
                        .flat_map(BTreeMap::into_values)
                        .flatten()
                        .collect(),
                })
            }
            _ => None,
        }
    }

    /// I3 for a batch the server has just taken: the device's store is not
    /// held while its request is out (I13), so it is the state the round
    /// committed before it sent the batch.
    async fn observe(
        &self,
        server: &Arc<Server>,
        request: &Request<'_>,
        batch: BatchRequest,
        answer: &[u8],
    ) -> Pushed {
        let accepted: BatchAccepted = serde_json::from_slice(answer).unwrap();
        let (digest, rules) = {
            let store = self.store.lock().unwrap();
            let tombstones = batch
                .records
                .iter()
                .filter(|record| record.state.is_deleted())
                .map(|record| {
                    (
                        record.kind.as_str().to_owned(),
                        record.key.as_str().to_owned(),
                    )
                });
            let digest = digest_of(&store, tombstones);
            let rules = with_connection(&store, check_rules);
            (digest, rules)
        };
        let (_, status) = forward(server, "GET", "/v1/status", request.token, None).await;
        let status: Status = serde_json::from_slice(&status).unwrap();
        let matched = match rules {
            Err(broken) => Err(format!(
                "rev {} came from a state that breaks: {broken}",
                accepted.rev
            )),
            Ok(()) if status.head != accepted.rev => Err(format!(
                "the batch was written as rev {} but the head is {}",
                accepted.rev, status.head
            )),
            Ok(()) if status.digest != digest => Err(format!(
                "the server's records at rev {} are not the pushing device's",
                accepted.rev
            )),
            Ok(()) => Ok(()),
        };
        Pushed {
            epoch: batch.epoch,
            rev: accepted.rev,
            records: batch.records,
            matched,
        }
    }

    fn fault(&self, path: &str) -> Option<Fault> {
        let mut faults = self.faults.lock().unwrap();
        let index = faults
            .iter()
            .position(|(route, _)| path.starts_with(route))?;
        faults.remove(index).map(|(_, fault)| fault)
    }
}

impl Transport for Link {
    fn batch_limits(&self) -> BatchLimits {
        *self.limits.lock().unwrap()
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
        self.sent.lock().unwrap().push(format!("{method} {route}"));
        if self.offline.load(Ordering::SeqCst) {
            return Err(TransportError::Unreachable);
        }
        let fault = self.fault(&request.path);
        let fault = match fault {
            Some(Fault::Unreachable) => return Err(TransportError::Unreachable),
            Some(Fault::Before(hook)) => {
                hook().await;
                None
            }
            other => other,
        };
        let server = self
            .server
            .lock()
            .unwrap()
            .clone()
            .expect("the server is running");
        let send = || {
            forward(
                &server,
                method,
                &request.path,
                request.token,
                request.body.clone(),
            )
        };
        let (status, mut body) = send().await;
        self.sizes.lock().unwrap().push((
            route.clone(),
            request.body.as_ref().map_or(0, Vec::len),
            body.len(),
        ));
        if status == 200 && self.watch.load(Ordering::SeqCst) {
            if let Some(batch) = self.taken(&route, &request) {
                let pushed = self.observe(&server, &request, batch, &body).await;
                self.pushes.lock().unwrap().push(pushed);
            }
        }
        match fault {
            Some(Fault::LoseAnswer) => return Err(TransportError::Interrupted),
            Some(Fault::Twice) => {
                let (status, body) = send().await;
                return Ok(Response { status, body });
            }
            Some(Fault::CutStream) => {
                let text = String::from_utf8(body).unwrap();
                let kept = text
                    .trim_end_matches('\n')
                    .rsplit_once('\n')
                    .map_or("", |(kept, _)| kept);
                body = format!("{kept}\n").into_bytes();
            }
            _ => {}
        }
        Ok(Response { status, body })
    }
}

/// A device: its store, its planner clock and its way to the server.
pub(crate) struct Device {
    pub(crate) store: Arc<Mutex<Store>>,
    pub(crate) clock: Arc<TestClock>,
    pub(crate) link: Arc<Link>,
    /// The token of its pairing: a new one when it pairs again.
    token: Mutex<String>,
    /// The id the server gave this device.
    server_id: Mutex<String>,
    directory: tempfile::TempDir,
}

impl Device {
    fn token(&self) -> String {
        self.token.lock().unwrap().clone()
    }

    /// The id the server gave this device's pairing.
    pub(crate) fn server_id(&self) -> String {
        self.server_id.lock().unwrap().clone()
    }

    /// A server is paired: the config row names its origin.
    pub(crate) fn paired(&self) -> bool {
        self.query(|connection| {
            connection
                .query_row(
                    "SELECT origin IS NOT NULL FROM device_sync_config",
                    [],
                    |row| row.get(0),
                )
                .unwrap()
        })
    }

    /// 이 기기 연결 끊기 as the command does it, but for the OS credential
    /// store: the server revokes this device's token, and the device
    /// forgets the server but for the base of a later merge (DECISIONS D66).
    pub(crate) async fn disconnect(&self, sim: &Sim) {
        sim.revoke(self, &self.server_id()).await;
        self.with(|store| store.device_sync_disconnect().unwrap());
    }

    /// 짝짓기 again after 이 기기 연결 끊기: a new code, a new token, and the
    /// pairing recorded with sync still off.
    pub(crate) async fn pair_again(&self, sim: &Sim, name: &str) {
        let paired = sim.pair(name).await;
        let recorded = self.with(|store| {
            store
                .device_sync_pair("https://sync.test", &paired.space, &paired.epoch, name)
                .unwrap()
        });
        assert!(recorded, "a device pairs only once it has left");
        *self.token.lock().unwrap() = paired.token;
        *self.server_id.lock().unwrap() = paired.device_id;
    }
    pub(crate) fn with<T>(&self, work: impl FnOnce(&Store) -> T) -> T {
        work(&self.store.lock().unwrap())
    }

    pub(crate) async fn round(&self) -> Result<Outcome, RoundError> {
        let token = self.token();
        let remote = Remote {
            transport: self.link.as_ref(),
            token: &token,
        };
        round(&self.store, &remote).await
    }

    /// The data folder.
    pub(crate) fn root(&self) -> &Path {
        self.directory.path()
    }

    /// 합치기, without its local backup (the command's): sync on, then the
    /// first round.
    pub(crate) async fn merge(&self) -> Result<Outcome, RoundError> {
        self.with(|store| {
            store
                .device_sync_change_state(SyncState::Off, SyncState::On)
                .unwrap()
                .unwrap();
        });
        self.round().await
    }

    /// 합치기 미리 보기.
    pub(crate) async fn preview(&self) -> Result<DeviceSyncPreview, RoundError> {
        let token = self.token();
        let remote = Remote {
            transport: self.link.as_ref(),
            token: &token,
        };
        preview(&self.store, &remote).await
    }

    /// A backup of this profile as 설정 › 백업 makes it (here, the local
    /// backup a choice makes first).
    pub(crate) fn backup(&self) -> PathBuf {
        PathBuf::from(
            local_backup::make(&self.store, self.root(), Reason::MatchServer)
                .unwrap()
                .backup
                .path,
        )
    }

    /// 설정 › 복원 of `archive`, as the app does it: staged and journaled
    /// while the profile is open, installed by the next launch before the
    /// store opens, then the store opens (and writes what the staged file
    /// could not hold of this device's sync).
    pub(crate) fn restore(&self, archive: &Path) {
        crate::backup::stage_restore_for_tests(self.root(), archive).unwrap();
        let ports = || PlannerPorts {
            clock: self.clock.clone(),
            ids: Arc::new(ohmydate_domain::UuidV7Generator::new(
                self.clock.clone(),
                ohmydate_store::system::OsRandom,
            )),
            time_zone: "Asia/Seoul".into(),
        };
        let mut store = self.store.lock().unwrap();
        // Quit: the profile closes.
        let elsewhere = tempfile::tempdir().unwrap();
        drop(std::mem::replace(
            &mut *store,
            Store::open_with_ports(&elsewhere.path().join("rhythm.sqlite3"), ports()).unwrap(),
        ));
        // The next launch.
        let outcome = crate::backup::recover_pending_restore(self.root())
            .unwrap()
            .unwrap();
        *store = Store::open_with_ports(&self.root().join("rhythm.sqlite3"), ports()).unwrap();
        if let Some(kept) = &outcome.device_sync {
            store.device_sync_restored(kept).unwrap();
        }
    }

    /// 이 기기를 서버에 맞추기 (the local backup before it is the command's).
    pub(crate) async fn adopt(&self) -> Result<Outcome, RoundError> {
        let token = self.token();
        let remote = Remote {
            transport: self.link.as_ref(),
            token: &token,
        };
        adopt(&self.store, &remote, Start::Paired, None).await
    }

    /// 이 기기를 서버에 맞추기 after a local backup whose records have
    /// `guard` as their digest.
    pub(crate) async fn adopt_guarded(&self, guard: Digest) -> Result<Outcome, RoundError> {
        let token = self.token();
        let remote = Remote {
            transport: self.link.as_ref(),
            token: &token,
        };
        adopt(&self.store, &remote, Start::Paired, Some(guard)).await
    }

    /// 서버 자료로 시작, from sync off.
    pub(crate) async fn start_from_server(&self) -> Result<Outcome, RoundError> {
        let token = self.token();
        let remote = Remote {
            transport: self.link.as_ref(),
            token: &token,
        };
        adopt(&self.store, &remote, Start::Off, None).await
    }

    /// 복원한 자료를 서버에 올리기, then the round that pushes it.
    pub(crate) async fn upload(&self) -> Result<Outcome, RoundError> {
        let token = self.token();
        let remote = Remote {
            transport: self.link.as_ref(),
            token: &token,
        };
        let uploaded = upload(&self.store, &remote).await?;
        let pushed = round(&self.store, &remote).await?;
        Ok(Outcome {
            pushed: pushed.pushed,
            cursor: pushed.cursor,
            ..uploaded
        })
    }

    /// A round that must succeed.
    pub(crate) async fn synced(&self) -> Outcome {
        self.round().await.unwrap()
    }

    /// Something for another device's round to do while this one waits:
    /// its whole round.
    pub(crate) fn round_hook(self: &Arc<Self>) -> Hook {
        let device = self.clone();
        Box::new(move || {
            Box::pin(async move {
                device.synced().await;
            })
        })
    }

    pub(crate) fn state(&self) -> SyncState {
        self.with(|store| store.device_sync_state().unwrap())
    }

    /// Runs `sql` on the device's file: what a test reads.
    pub(crate) fn query<T>(&self, work: impl FnOnce(&rusqlite::Connection) -> T) -> T {
        self.with(|store| with_connection(store, work))
    }

    pub(crate) fn cursor(&self) -> i64 {
        self.query(|connection| {
            connection
                .query_row("SELECT cursor FROM device_sync_config", [], |row| {
                    row.get(0)
                })
                .unwrap()
        })
    }

    pub(crate) fn marks(&self) -> Vec<(String, String)> {
        self.query(|connection| {
            let mut statement = connection
                .prepare("SELECT type,key FROM device_sync_dirty ORDER BY type,key")
                .unwrap();
            let marks = statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            marks
        })
    }

    /// The shadow: what this device last synced of each record.
    pub(crate) fn shadow(&self) -> BTreeMap<(String, String), (bool, Option<String>, i64)> {
        self.query(|connection| {
            let mut statement = connection
                .prepare("SELECT type,key,deleted,body,rev FROM device_sync_shadow")
                .unwrap();
            let rows = statement
                .query_map([], |row| {
                    Ok((
                        (row.get(0)?, row.get(1)?),
                        (row.get(2)?, row.get(3)?, row.get(4)?),
                    ))
                })
                .unwrap()
                .map(Result::unwrap)
                .collect();
            rows
        })
    }

    /// The conflict log: type, key, field, mine, kept.
    pub(crate) fn conflicts(&self) -> Vec<Logged> {
        self.query(|connection| {
            let mut statement = connection
                .prepare("SELECT type,key,field,mine,kept FROM device_sync_conflicts ORDER BY id")
                .unwrap();
            let rows = statement
                .query_map([], |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                })
                .unwrap()
                .map(Result::unwrap)
                .collect();
            rows
        })
    }

    /// Every synced record this device holds, by type and key.
    pub(crate) fn projection(&self) -> BTreeMap<(String, String), Body> {
        self.with(super::records::tests::projection)
    }

    /// The digest of this device's records: its synced rows, and the
    /// tombstones of its shadow (docs/SYNC.md "Digest").
    pub(crate) fn digest(&self) -> Digest {
        self.with(|store| digest_of(store, std::iter::empty()))
    }

    /// The planner's rules hold on this device's file.
    pub(crate) fn assert_rules(&self) {
        let broken = self.with(|store| {
            store
                .planner_read(|unit| Ok(ohmydate_store::invariants::check(unit.connection)?))
                .unwrap()
        });
        assert!(broken.is_empty(), "{broken:?}");
    }
}

/// The digest of a store's records: its synced rows, the tombstones of its
/// shadow and `deleted` (records it has none of; docs/SYNC.md "Digest").
fn digest_of(store: &Store, deleted: impl IntoIterator<Item = (String, String)>) -> Digest {
    let projection = super::records::tests::projection(store);
    let shadow: Vec<(String, String)> = with_connection(store, |connection| {
        let mut statement = connection
            .prepare("SELECT type,key FROM device_sync_shadow WHERE deleted")
            .unwrap();
        let rows = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        rows
    });
    let mut tombstones: Vec<(String, String)> = shadow.into_iter().chain(deleted).collect();
    tombstones.sort();
    tombstones.dedup();
    let mut records: Vec<Record> = tombstones
        .into_iter()
        .filter(|record| !projection.contains_key(record))
        .map(|(kind, key)| {
            Record::new(
                RecordType::new(kind).unwrap(),
                RecordKey::parse(&key).unwrap(),
                State::Deleted,
            )
        })
        .collect();
    records.extend(projection.into_iter().map(|((kind, key), body)| {
        Record::new(
            RecordType::new(kind).unwrap(),
            RecordKey::parse(&key).unwrap(),
            State::Live(body),
        )
    }));
    Digest::of(&records)
}

/// Every device and the server hold the same records: two rounds each
/// without changes, then one digest everywhere (I6).
pub(crate) async fn converge(sim: &Sim, devices: &[&Device]) {
    for _ in 0..2 {
        for device in devices {
            device.synced().await;
        }
    }
    let server = sim.status(devices[0]).await;
    for device in devices {
        assert_eq!(
            device.digest(),
            server.digest,
            "a device's records differ from the server's"
        );
        assert!(device.marks().is_empty(), "{:?}", device.marks());
        assert_eq!(u64::try_from(device.cursor()).unwrap(), server.head);
        device.assert_rules();
    }
}

#[cfg(test)]
mod choice_tests;
#[cfg(test)]
mod part_tests;
#[cfg(test)]
mod property_tests;
#[cfg(test)]
mod rejoin_tests;
#[cfg(test)]
mod scale_tests;
#[cfg(test)]
mod tests;
