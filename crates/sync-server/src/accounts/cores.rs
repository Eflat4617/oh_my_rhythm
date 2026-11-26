//! The accounts' core processes (PHASE8-PLAN §2.1, DECISIONS D83).
//!
//! Given the core host (`serve --core-host <FILE>`), the supervisor runs one
//! `rhythm-core-host` per account that has a password and is not turned
//! off. Each core is a device of its account's space, of platform `core`
//! ([`CORE_PLATFORM`]): the supervisor makes that device the first time,
//! gives it a new token at every start, and hands both to the core over its
//! link, a socket pair whose other end is the core's standard input
//! (`rhythm_device_sync::wire::core_link`). The core sends protocol v1's
//! requests over the link, and they are answered on the account's space as
//! a device's HTTPS requests are (`super::http::space_route`); its token
//! works there only, never over HTTP. Its profile is `accounts/<id>/core/`
//! (0700), which backups leave out: the space holds what it syncs.
//!
//! [`Cores`] is the supervisor's [`KeyHolder`]: a key a device supplies
//! goes to the account's running core and nowhere else, and is held while
//! that process lives. A core that stops is started again after
//! [`FIRST_RESTART`], doubling up to [`LONGEST_RESTART`] (from the first
//! again once a core ran [`STEADY`]), and its key reads `needed` until a
//! device supplies it again. A core whose device was revoked starts again at
//! once with a new device.
//!
//! The account's sealed secrets go to its core too, each as the accounts
//! file keeps it, once the core is ready and whenever a device puts or
//! deletes one; the core opens them with the key. A device's server job
//! (`KeyHolder::job`) goes to the account's running core and its answer
//! back. Every request a core sends to the school waits for its turn
//! ([`Turns`]): the supervisor grants one at a time to all its cores,
//! [`SCHOOL_GAP`] apart, so ten accounts together are as gentle with eClass
//! as one device.
//!
//! The core's process gets no environment but `TZ`, and its standard output
//! goes nowhere; its standard error is the supervisor's (the service log).
//!
//! A core's batches for the shared embedding (`FromCore::Embed`) go to the
//! [`Embedder`] given with [`Cores::use_embedder`], and are answered
//! `no_engine` without one. Its notifications for the account's phones
//! (`FromCore::Notify`, PHASE8-PLAN §2.6) go to [`Supervisor::push_notify`],
//! which keeps quiet hours, the rate limit and dedupe for every phone.

use std::collections::HashMap;
use std::io;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Method as HttpMethod, Response, header};
use http_body_util::BodyExt as _;
use rhythm_device_sync::account::{AccountKey, KeyCommit};
use rhythm_device_sync::wire::core_jobs::MAX_FILE_BYTES;
use rhythm_device_sync::wire::core_link::{
    self, AiSettings, EmbedAnswer, EmbedUnavailable, FromCore, Join, LinkToken,
    MAX_ANSWER_BODY_BYTES, MAX_HEADER_BYTES, MAX_REQUEST_BODY_BYTES, Method, SCHOOL_GAP, ToCore,
};
use rhythm_device_sync::wire::{ErrorBody, ErrorCode, PushNotice};
use serde::de::DeserializeOwned;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::JoinSet;
use zeroize::Zeroizing;

use super::db::{Account, CORE_PLATFORM, core_dir};
use super::http::{Supervisor, blocking, space_route};
use super::keys::{CoreAnswer, CoreJob, JobFuture, JobUnavailable, KeyHolder, KeyUnavailable};
use crate::embedding::Embedder;
use crate::error::ApiError;
use crate::files;
use crate::http::Route;

/// The name of an account's core device, as devices list it.
pub const CORE_DEVICE_NAME: &str = "Rhythm 서버";
/// How long after a core stopped it is started again, the first time.
pub const FIRST_RESTART: Duration = Duration::from_secs(30);
/// The longest wait before a core is started again.
pub const LONGEST_RESTART: Duration = Duration::from_secs(30 * 60);
/// A core that ran this long starts its waits from [`FIRST_RESTART`] again.
pub const STEADY: Duration = Duration::from_secs(10 * 60);
/// How often the supervisor looks which accounts need a core.
pub const RECONCILE_INTERVAL: Duration = Duration::from_secs(60);
/// How long a core may take to stop after its link closes, before it is
/// killed.
pub const STOP_DEADLINE: Duration = Duration::from_secs(20);
/// Frames waiting to go to one core.
const LINK_FRAMES: usize = 16;

/// How the supervisor runs cores.
#[derive(Clone, Debug)]
pub struct CoreSettings {
    /// The `rhythm-core-host` binary.
    pub program: PathBuf,
    /// Arguments before `--profile <DIR>` (none for the real binary).
    pub args: Vec<String>,
    pub first_restart: Duration,
    pub longest_restart: Duration,
    pub stop_deadline: Duration,
    /// The least time between two school requests of all the cores.
    pub school_gap: Duration,
    /// The operator's AI (`serve --ai-key`, `crate::ai`), handed to every
    /// core right after its join; none sends nothing.
    pub ai: Option<AiSettings>,
    /// The shared feed's database (`serve --feed`, `super::feed`), which
    /// every core reads (`--feed`); none without it.
    pub feed: Option<PathBuf>,
}

impl CoreSettings {
    #[must_use]
    pub fn new(program: PathBuf) -> Self {
        Self {
            program,
            args: Vec::new(),
            first_restart: FIRST_RESTART,
            longest_restart: LONGEST_RESTART,
            stop_deadline: STOP_DEADLINE,
            school_gap: SCHOOL_GAP,
            ai: None,
            feed: None,
        }
    }

    /// The wait before a core that stopped `failures` times in a row starts.
    fn restart_after(&self, failures: u32) -> Duration {
        self.first_restart
            .saturating_mul(1_u32.checked_shl(failures.min(31)).unwrap_or(u32::MAX))
            .min(self.longest_restart)
    }
}

/// The school's turns (eClass): every core asks before each request it
/// sends there, and gets one turn at a time, in the order asked, at least the
/// gap after the one before, whichever account it is for.
#[derive(Debug)]
pub struct Turns {
    last: tokio::sync::Mutex<Option<tokio::time::Instant>>,
    gap: Duration,
}

impl Turns {
    #[must_use]
    pub fn new(gap: Duration) -> Self {
        Self {
            last: tokio::sync::Mutex::new(None),
            gap,
        }
    }

    /// Waits for the next turn. Dropped while it waits, it takes none.
    pub async fn next(&self) {
        let mut last = self.last.lock().await;
        if let Some(at) = *last {
            tokio::time::sleep_until(at + self.gap).await;
        }
        *last = Some(tokio::time::Instant::now());
    }
}

/// The jobs a core runs, by id, and where each answer goes.
type Jobs = Arc<Mutex<HashMap<u64, oneshot::Sender<CoreAnswer>>>>;

fn jobs(jobs: &Jobs) -> MutexGuard<'_, HashMap<u64, oneshot::Sender<CoreAnswer>>> {
    jobs.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A job's place among the core's jobs, given up when its asker stops
/// waiting.
struct Waiting {
    jobs: Jobs,
    id: u64,
}

impl Drop for Waiting {
    fn drop(&mut self) {
        jobs(&self.jobs).remove(&self.id);
    }
}

/// One account's core as the supervisor sees it.
#[derive(Default)]
struct Slot {
    /// Frames to the running core, once it said it is ready.
    link: Option<mpsc::Sender<Zeroizing<Vec<u8>>>>,
    /// The running core's jobs waiting for their answers.
    jobs: Jobs,
    /// The key commitment the running core was handed.
    key: Option<KeyCommit>,
    /// The running core's process id.
    pid: Option<u32>,
}

/// The accounts' cores: starts, watches and stops one process per account,
/// and holds the accounts' keys there.
pub struct Cores {
    settings: CoreSettings,
    supervisor: OnceLock<Weak<Supervisor>>,
    slots: Mutex<HashMap<String, Slot>>,
    /// Look at the accounts now (a login, an invitation, a key for an
    /// account without a core).
    wake: Notify,
    /// Per account, start its core again now (its device was revoked).
    restarts: Mutex<HashMap<String, Arc<Notify>>>,
    /// The school's turns, shared by every core.
    turns: Arc<Turns>,
    next_job: AtomicU64,
    /// The shared embedding, when the server runs one.
    embedder: OnceLock<Arc<Embedder>>,
}

impl std::fmt::Debug for Cores {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Cores")
            .field("program", &self.settings.program)
            .finish_non_exhaustive()
    }
}

impl Cores {
    #[must_use]
    pub fn new(settings: CoreSettings) -> Arc<Self> {
        Arc::new(Self {
            turns: Arc::new(Turns::new(settings.school_gap)),
            next_job: AtomicU64::new(1),
            settings,
            supervisor: OnceLock::new(),
            slots: Mutex::new(HashMap::new()),
            wake: Notify::new(),
            restarts: Mutex::new(HashMap::new()),
            embedder: OnceLock::new(),
        })
    }

    /// Sends the cores' batches for the shared embedding to `embedder`.
    pub fn use_embedder(&self, embedder: Arc<Embedder>) {
        let _ = self.embedder.set(embedder);
    }

    /// Ties the cores to the supervisor that holds them as its key holder.
    pub fn attach(&self, supervisor: &Arc<Supervisor>) {
        let _ = self.supervisor.set(Arc::downgrade(supervisor));
    }

    fn supervisor(&self) -> Option<Arc<Supervisor>> {
        self.supervisor.get().and_then(Weak::upgrade)
    }

    fn slots(&self) -> MutexGuard<'_, HashMap<String, Slot>> {
        self.slots
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn restart_of(&self, account: &str) -> Arc<Notify> {
        Arc::clone(
            self.restarts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .entry(account.to_owned())
                .or_default(),
        )
    }

    /// The process id of `account`'s core, while it runs.
    #[must_use]
    pub fn pid(&self, account: &str) -> Option<u32> {
        self.slots().get(account).and_then(|slot| slot.pid)
    }

    /// Whether `account`'s core runs and said it is ready.
    #[must_use]
    pub fn ready(&self, account: &str) -> bool {
        self.slots()
            .get(account)
            .is_some_and(|slot| slot.link.is_some())
    }

    /// Runs the accounts' cores until `shutdown` resolves, then stops them
    /// all and waits for them.
    pub async fn run(self: Arc<Self>, shutdown: impl std::future::Future<Output = ()>) {
        tokio::pin!(shutdown);
        let mut tasks = JoinSet::new();
        // Each account's task and its stop switch; an entry stays until its
        // task ended, so an account never has two.
        let mut running: HashMap<String, watch::Sender<bool>> = HashMap::new();
        let mut ids = HashMap::new();
        loop {
            if let Some(wanted) = self.wanted().await {
                for account in &wanted {
                    if !running.contains_key(account) {
                        let (stop, stopped) = watch::channel(false);
                        running.insert(account.clone(), stop);
                        let handle =
                            tasks.spawn(Arc::clone(&self).run_account(account.clone(), stopped));
                        ids.insert(handle.id(), account.clone());
                    }
                }
                for (account, stop) in &running {
                    if !wanted.contains(account) {
                        stop.send_replace(true);
                    }
                }
            }
            tokio::select! {
                () = &mut shutdown => break,
                () = self.wake.notified() => {}
                () = tokio::time::sleep(RECONCILE_INTERVAL) => {}
                Some(ended) = tasks.join_next_with_id(), if !tasks.is_empty() => {
                    let id = match ended {
                        Ok((id, ())) => id,
                        Err(error) => {
                            tracing::error!(target: "rhythm_sync::core", "an account's core task failed");
                            error.id()
                        }
                    };
                    if let Some(account) = ids.remove(&id) {
                        running.remove(&account);
                    }
                }
            }
        }
        for stop in running.values() {
            stop.send_replace(true);
        }
        while tasks.join_next().await.is_some() {}
    }

    /// The accounts that should have a core: a device logged in (they have
    /// a password) and they are not turned off. `None` when the accounts
    /// file cannot be read now.
    async fn wanted(&self) -> Option<Vec<String>> {
        let supervisor = self.supervisor()?;
        let listed = tokio::task::spawn_blocking(move || supervisor.accounts().list()).await;
        match listed {
            Ok(Ok(accounts)) => Some(
                accounts
                    .into_iter()
                    .filter(|account| {
                        account.disabled_at_ms.is_none() && account.credentials.is_some()
                    })
                    .map(|account| account.id)
                    .collect(),
            ),
            _ => {
                tracing::error!(target: "rhythm_sync::core", "cannot list the accounts");
                None
            }
        }
    }

    /// Keeps `account`'s core running until `stop`.
    async fn run_account(self: Arc<Self>, account: String, mut stop: watch::Receiver<bool>) {
        let mut failures = 0_u32;
        loop {
            if *stop.borrow() {
                break;
            }
            let started = Instant::now();
            let restart_now = self.run_core(&account, &mut stop).await;
            if *stop.borrow() {
                break;
            }
            if restart_now || started.elapsed() >= STEADY {
                failures = 0;
            }
            if restart_now {
                continue;
            }
            let wait = self.settings.restart_after(failures);
            failures = failures.saturating_add(1);
            tracing::warn!(
                target: "rhythm_sync::core",
                account = %account,
                restart_in_ms = u64::try_from(wait.as_millis()).unwrap_or(u64::MAX),
                "core stopped"
            );
            tokio::select! {
                _ = stop.changed() => {}
                () = tokio::time::sleep(wait) => {}
            }
        }
        self.slots().remove(&account);
    }

    /// Starts `account`'s core and serves its link until the process ends,
    /// `stop` or a restart. Whether to start it again at once.
    #[allow(clippy::too_many_lines)]
    async fn run_core(&self, account: &str, stop: &mut watch::Receiver<bool>) -> bool {
        let Some(supervisor) = self.supervisor() else {
            return false;
        };
        let restart = self.restart_of(account);
        let id = account.to_owned();
        let prepared = blocking(&supervisor, move |supervisor, now_ms| {
            prepare(supervisor, &id, now_ms)
        })
        .await;
        let (join, profile) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                tracing::error!(target: "rhythm_sync::core", account, status = error.status(), "cannot prepare the core");
                return false;
            }
        };
        let (here, there) = match std::os::unix::net::UnixStream::pair() {
            Ok(pair) => pair,
            Err(error) => {
                tracing::error!(target: "rhythm_sync::core", account, kind = ?error.kind(), "cannot make the core's link");
                return false;
            }
        };
        let mut command = tokio::process::Command::new(&self.settings.program);
        command
            .args(&self.settings.args)
            .arg("--profile")
            .arg(&profile)
            .args(
                self.settings
                    .feed
                    .iter()
                    .flat_map(|feed| [std::ffi::OsStr::new("--feed"), feed.as_os_str()]),
            )
            .stdin(Stdio::from(OwnedFd::from(there)))
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .env_clear()
            .kill_on_drop(true);
        if let Some(zone) = std::env::var_os("TZ") {
            command.env("TZ", zone);
        }
        let spawned = command.spawn();
        // The command holds the core's end of the link until it is dropped:
        // without that, the link would not close when the core dies.
        drop(command);
        let mut child = match spawned {
            Ok(child) => child,
            Err(error) => {
                tracing::error!(target: "rhythm_sync::core", account, kind = ?error.kind(), "cannot start the core");
                return false;
            }
        };
        let pid = child.id();
        self.slots().entry(account.to_owned()).or_default().pid = pid;
        let stream = match here
            .set_nonblocking(true)
            .and_then(|()| tokio::net::UnixStream::from_std(here))
        {
            Ok(stream) => stream,
            Err(error) => {
                tracing::error!(target: "rhythm_sync::core", account, kind = ?error.kind(), "cannot use the core's link");
                let _ = child.kill().await;
                return false;
            }
        };
        tracing::info!(target: "rhythm_sync::core", account, pid, device = %join.device_id, "core started");
        let device = join.device_id.clone();
        let (mut reader, mut writer) = stream.into_split();
        let (frames, mut outgoing) = mpsc::channel::<Zeroizing<Vec<u8>>>(LINK_FRAMES);
        let writing = tokio::spawn(async move {
            while let Some(frame) = outgoing.recv().await {
                if writer.write_all(&frame).await.is_err() {
                    break;
                }
            }
            // Closing the link asks the core to stop.
            let _ = writer.shutdown().await;
        });
        let (incoming, mut received) = mpsc::channel(LINK_FRAMES);
        let reading = tokio::spawn(async move {
            while let Ok(Some(frame)) = read_frame_by::<FromCore, _>(&mut reader, |header| {
                // A job's answer may be a file of a course notice.
                if matches!(header, FromCore::Done { .. }) {
                    MAX_FILE_BYTES + MAX_HEADER_BYTES
                } else {
                    MAX_REQUEST_BODY_BYTES
                }
            })
            .await
            {
                if incoming.send(frame).await.is_err() {
                    break;
                }
            }
        });
        let joined = core_link::encode(&ToCore::Join(join), b"").map(Zeroizing::new);
        // The operator's AI follows the join, so the core has it before it
        // looks at its first AI job (B36).
        let ai = self
            .settings
            .ai
            .as_ref()
            .map(|ai| core_link::encode(&ToCore::Ai(ai.clone()), b"").map(Zeroizing::new));
        let mut restart_now = false;
        // This run's jobs: a job of the core before goes unanswered.
        let running_jobs = Jobs::default();
        if let Ok(frame) = joined
            && frames.send(frame).await.is_ok()
            && match ai {
                Some(Ok(frame)) => frames.send(frame).await.is_ok(),
                Some(Err(_)) => false,
                None => true,
            }
        {
            let mut requests = JoinSet::new();
            // Another device's batch or a key moved: the core runs a round
            // now instead of at its next two-minute one.
            let mut moved = supervisor.events_of(account);
            let mut moving = true;
            loop {
                tokio::select! {
                    changed = moved.changed(), if moving => {
                        moving = changed.is_ok();
                        if let Ok(frame) = core_link::encode(&ToCore::Moved, b"") {
                            let _ = frames.try_send(Zeroizing::new(frame));
                        }
                    }
                    frame = received.recv() => {
                        let Some((message, body)) = frame else { break };
                        match message {
                            FromCore::Ready => {
                                {
                                    let mut slots = self.slots();
                                    let slot = slots.entry(account.to_owned()).or_default();
                                    slot.link = Some(frames.clone());
                                    slot.jobs = Arc::clone(&running_jobs);
                                }
                                // After the link is the slot's: a secret a device
                                // puts from now on goes too, at worst twice.
                                let secrets = self.send_secrets(&supervisor, account, &frames).await;
                                supervisor.announce(account);
                                tracing::info!(target: "rhythm_sync::core", account, "core ready");
                                // A core whose account keeps a secret can use
                                // none until a device supplies the key (PHASE8-PLAN
                                // §2.3): after a restart the operator reads that
                                // here, not only in a device's status (R6).
                                if secrets > 0
                                    && self.slots().get(account).is_some_and(|slot| slot.key.is_none())
                                {
                                    tracing::info!(target: "rhythm_sync::core", account, secrets, "core waits for the account's key");
                                }
                            }
                            FromCore::Turn { id } => {
                                let turns = Arc::clone(&self.turns);
                                let frames = frames.clone();
                                requests.spawn(async move {
                                    turns.next().await;
                                    if let Ok(frame) = core_link::encode(&ToCore::Turn { id }, b"") {
                                        let _ = frames.send(Zeroizing::new(frame)).await;
                                    }
                                });
                            }
                            FromCore::Done { id, status, content_type } => {
                                if let Some(answer) = jobs(&running_jobs).remove(&id) {
                                    let _ = answer.send(CoreAnswer { status, content_type, body });
                                }
                            }
                            FromCore::Request { id, method, path, token } => {
                                let supervisor = Arc::clone(&supervisor);
                                let account = account.to_owned();
                                let device = device.clone();
                                let frames = frames.clone();
                                let restart = Arc::clone(&restart);
                                requests.spawn(async move {
                                    let (status, body) = answer(
                                        &supervisor, &account, &device, method, &path, &token, body, &restart,
                                    )
                                    .await;
                                    if let Ok(frame) = core_link::encode(&ToCore::Answer { id, status }, &body) {
                                        let _ = frames.send(Zeroizing::new(frame)).await;
                                    }
                                });
                            }
                            FromCore::KeyHeld { commit } => {
                                let held = self
                                    .slots()
                                    .get(account)
                                    .is_some_and(|slot| slot.key == Some(commit));
                                tracing::info!(target: "rhythm_sync::core", account, held, "core holds the key");
                            }
                            FromCore::KeyRefused => {
                                if let Some(slot) = self.slots().get_mut(account) {
                                    slot.key = None;
                                }
                                supervisor.announce(account);
                                tracing::warn!(target: "rhythm_sync::core", account, "core refused a key");
                            }
                            FromCore::Embed { id } => {
                                let embedder = self.embedder.get().cloned();
                                let account = account.to_owned();
                                let frames = frames.clone();
                                requests.spawn(async move {
                                    let answer = match embedder {
                                        Some(embedder) => embedder.embed(&account, &body).await,
                                        None => EmbedAnswer::unavailable(EmbedUnavailable::NoEngine),
                                    };
                                    if let Ok(body) = answer.to_body()
                                        && let Ok(frame) = core_link::encode(&ToCore::Answer { id, status: 200 }, &body)
                                    {
                                        let _ = frames.send(Zeroizing::new(frame)).await;
                                    }
                                });
                            }
                            FromCore::Notify { id } => {
                                let supervisor = Arc::clone(&supervisor);
                                let account = account.to_owned();
                                let frames = frames.clone();
                                requests.spawn(async move {
                                    let (status, body) = notify(&supervisor, &account, &body).await;
                                    if let Ok(frame) = core_link::encode(&ToCore::Answer { id, status }, &body) {
                                        let _ = frames.send(Zeroizing::new(frame)).await;
                                    }
                                });
                            }
                        }
                    }
                    exited = child.wait() => {
                        let code = exited.ok().and_then(|status| status.code());
                        tracing::warn!(target: "rhythm_sync::core", account, pid, code, "core exited");
                        break;
                    }
                    _ = stop.changed() => break,
                    () = restart.notified() => {
                        restart_now = true;
                        break;
                    }
                    Some(_) = requests.join_next(), if !requests.is_empty() => {}
                }
            }
            requests.shutdown().await;
        }
        if let Some(slot) = self.slots().get_mut(account) {
            slot.link = None;
            slot.key = None;
            slot.pid = None;
            slot.jobs = Jobs::default();
        }
        // The jobs still waiting get no answer.
        jobs(&running_jobs).clear();
        supervisor.announce(account);
        drop(frames);
        // The writer closes the link once the last frame went; the core
        // stops on that, or is killed.
        let _ = writing.await;
        if tokio::time::timeout(self.settings.stop_deadline, child.wait())
            .await
            .is_err()
        {
            tracing::warn!(target: "rhythm_sync::core", account, pid, "core did not stop; killing it");
            let _ = child.kill().await;
        }
        reading.abort();
        tracing::info!(target: "rhythm_sync::core", account, pid, "core stopped");
        restart_now
    }
}

impl Cores {
    /// Sends the core every secret the account keeps; how many it keeps.
    /// Reads the accounts file on a blocking thread.
    async fn send_secrets(
        &self,
        supervisor: &Arc<Supervisor>,
        account: &str,
        frames: &mpsc::Sender<Zeroizing<Vec<u8>>>,
    ) -> usize {
        let id = account.to_owned();
        let sealed = blocking(supervisor, move |supervisor, _| {
            supervisor.accounts().sealed_secrets(&id)
        })
        .await;
        match sealed {
            Ok(sealed) => {
                let count = sealed.len();
                for (name, ciphertext, key_version) in sealed {
                    if let Ok(frame) = core_link::encode(
                        &ToCore::Secret {
                            name,
                            ciphertext,
                            key_version,
                        },
                        b"",
                    ) {
                        let _ = frames.send(Zeroizing::new(frame)).await;
                    }
                }
                count
            }
            Err(_) => {
                tracing::error!(target: "rhythm_sync::core", account, "cannot read the account's secrets");
                0
            }
        }
    }
}

impl KeyHolder for Cores {
    fn hand_over(
        &self,
        account: &str,
        commit: &KeyCommit,
        key: AccountKey,
    ) -> Result<(), KeyUnavailable> {
        let frame = core_link::encode(&ToCore::Key { key }, b"")
            .map(Zeroizing::new)
            .map_err(|_| KeyUnavailable)?;
        let mut slots = self.slots();
        let Some(slot) = slots.get_mut(account) else {
            drop(slots);
            self.wake.notify_one();
            return Err(KeyUnavailable);
        };
        let Some(link) = &slot.link else {
            return Err(KeyUnavailable);
        };
        link.try_send(frame).map_err(|_| KeyUnavailable)?;
        slot.key = Some(*commit);
        Ok(())
    }

    fn holds(&self, account: &str, commit: &KeyCommit) -> bool {
        self.slots()
            .get(account)
            .is_some_and(|slot| slot.link.is_some() && slot.key.as_ref() == Some(commit))
    }

    fn forget(&self, account: &str) {
        let mut slots = self.slots();
        if let Some(slot) = slots.get_mut(account) {
            slot.key = None;
            if let (Some(link), Ok(frame)) = (&slot.link, core_link::encode(&ToCore::Forget, b"")) {
                let _ = link.try_send(Zeroizing::new(frame));
            }
        }
    }

    fn account_changed(&self, _account: &str) {
        self.wake.notify_one();
    }

    /// Called on a blocking thread (the secret routes'): reads the secret
    /// as it is kept now and sends it, or that it is gone, to the core.
    fn secret_changed(&self, account: &str, name: &str) {
        let Some(link) = self.slots().get(account).and_then(|slot| slot.link.clone()) else {
            // A core that starts gets every secret once it is ready.
            return;
        };
        let Some(supervisor) = self.supervisor() else {
            return;
        };
        let message = match supervisor.accounts().secret(account, name) {
            Ok(Some((ciphertext, key_version))) => ToCore::Secret {
                name: name.to_owned(),
                ciphertext,
                key_version,
            },
            Ok(None) => ToCore::SecretGone {
                name: name.to_owned(),
            },
            Err(_) => {
                tracing::error!(target: "rhythm_sync::core", account, "cannot read a secret for the core");
                return;
            }
        };
        if let Ok(frame) = core_link::encode(&message, b"") {
            let _ = link.try_send(Zeroizing::new(frame));
        }
    }

    fn job(&self, account: &str, job: CoreJob) -> JobFuture {
        let found = self
            .slots()
            .get(account)
            .and_then(|slot| slot.link.clone().map(|link| (link, Arc::clone(&slot.jobs))));
        let Some((link, running)) = found else {
            return Box::pin(async { Err(JobUnavailable) });
        };
        let id = self.next_job.fetch_add(1, Ordering::Relaxed);
        let (answer, answered) = oneshot::channel();
        jobs(&running).insert(id, answer);
        let waiting = Waiting { jobs: running, id };
        let frame = core_link::encode(
            &ToCore::Job {
                id,
                method: job.method,
                path: job.path,
                device: job.device,
            },
            &job.body,
        );
        Box::pin(async move {
            let _waiting = waiting;
            let frame = frame.map_err(|_| JobUnavailable)?;
            link.send(Zeroizing::new(frame))
                .await
                .map_err(|_| JobUnavailable)?;
            answered.await.map_err(|_| JobUnavailable)
        })
    }
}

/// The core's device and a new token for it, and its profile directory.
/// Blocks.
fn prepare(
    supervisor: &Supervisor,
    account: &str,
    now_ms: i64,
) -> Result<(Join, PathBuf), ApiError> {
    let accounts = supervisor.accounts();
    let record: Account = accounts.account(account)?;
    let space = supervisor.space(account)?;
    let random = supervisor.random().as_ref();
    let mut renewed = None;
    if let Some(device) = accounts.core_device(account)? {
        match space.store().renew_token(&device, random) {
            Ok(token) => {
                accounts.retoken_device(&device, &token)?;
                renewed = Some((device, token));
            }
            // Revoked (by the operator) or gone: a new device takes its place.
            Err(error) if matches!(error.code, ErrorCode::Revoked | ErrorCode::Unauthorized) => {
                accounts.drop_device(&device, now_ms)?;
            }
            Err(error) => return Err(error),
        }
    }
    let (device, token) = match renewed {
        Some(pair) => pair,
        None => {
            let new = space.store().add_device(CORE_DEVICE_NAME, now_ms, random)?;
            if let Err(error) =
                accounts.index_device(account, &new.id, &new.token, CORE_PLATFORM, now_ms)
            {
                let _ = space.store().revoke(&new.id, None, now_ms);
                return Err(error);
            }
            tracing::info!(target: "rhythm_sync::core", account, device = %new.id, "core device added");
            (new.id, new.token)
        }
    };
    let state = space.store().space()?;
    let profile = core_dir(accounts.directory(), account);
    files::create_private_dir(&profile).map_err(|error| {
        tracing::error!(target: "rhythm_sync::core", account, kind = ?error.kind(), "cannot make the core's profile directory");
        ApiError::internal()
    })?;
    Ok((
        Join {
            account: account.to_owned(),
            device_id: device,
            token: LinkToken::new(token),
            space: state.id,
            epoch: state.epoch,
            key_commit: record.credentials.map(|credentials| credentials.key_commit),
        },
        profile,
    ))
}

/// Answers one request of a core: protocol v1's routes a device uses, as
/// its device, on its account's space. The core's token must be its
/// device's; a revoked device starts the core again with a new one.
#[allow(clippy::too_many_arguments)]
async fn answer(
    supervisor: &Arc<Supervisor>,
    account: &str,
    device: &str,
    method: Method,
    path: &str,
    token: &LinkToken,
    body: Vec<u8>,
    restart: &Notify,
) -> (u16, Vec<u8>) {
    let started = Instant::now();
    let (path_only, query) = path
        .split_once('?')
        .map_or((path, None), |(path, query)| (path, Some(query)));
    let method = match method {
        Method::Get => HttpMethod::GET,
        Method::Post => HttpMethod::POST,
    };
    let route = Route::of(&method, path_only);
    let label = route.label();
    let response = match route {
        Route::Status
        | Route::Changes
        | Route::Batches
        | Route::BatchParts
        | Route::BatchCommit
        | Route::Devices
        | Route::Backups => {
            let id = account.to_owned();
            let presented = token.expose().to_owned();
            let expected = device.to_owned();
            let checked = blocking(supervisor, move |supervisor, now_ms| {
                let record = supervisor.accounts().account(&id)?;
                if record.disabled_at_ms.is_some() {
                    return Err(ApiError::new(
                        ErrorCode::AccountDisabled,
                        "the account is turned off",
                    ));
                }
                let space = supervisor.space(&id)?;
                if space.store().authenticate(&presented, now_ms)? != expected {
                    return Err(ApiError::new(
                        ErrorCode::Unauthorized,
                        "not this core's token",
                    ));
                }
                Ok((record, space))
            })
            .await;
            match checked {
                Ok((record, space)) => {
                    let mut headers = HeaderMap::new();
                    headers.insert(
                        header::CONTENT_TYPE,
                        HeaderValue::from_static("application/json"),
                    );
                    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(body.len()));
                    space_route(
                        supervisor,
                        &record,
                        &space,
                        route,
                        device.to_owned(),
                        &headers,
                        query,
                        Body::from(body),
                    )
                    .await
                    .unwrap_or_else(ApiError::into_response)
                }
                Err(error) => {
                    if error.code == ErrorCode::Revoked {
                        restart.notify_one();
                    }
                    error.into_response()
                }
            }
        }
        _ => ApiError::new(ErrorCode::NotFound, "no route matches this request").into_response(),
    };
    let (status, body) = collect(response).await;
    tracing::info!(
        target: "rhythm_sync::core",
        route = label,
        status,
        account,
        device,
        duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        "core request"
    );
    (status, body)
}

/// A response's status and whole body; a body that breaks off or is over
/// the link's limit is a 500 (the core reads it as a failed exchange).
/// A core's notification for the account's registered phones
/// (`FromCore::Notify`): queued as every push is (`Supervisor::push_notify`,
/// on a blocking thread), answered with the outcome or the refusal. The
/// notice's words never reach the log.
async fn notify(supervisor: &Arc<Supervisor>, account: &str, body: &[u8]) -> (u16, Vec<u8>) {
    let notice = match PushNotice::parse(body) {
        Ok(notice) => notice,
        Err(_) => return refusal(ApiError::invalid("a core's notice does not read")),
    };
    let owner = account.to_owned();
    let category = notice.category.clone();
    let queued = blocking(supervisor, move |supervisor, _| {
        supervisor.push_notify(&owner, &notice)
    })
    .await;
    match queued {
        Ok(outcome) => {
            tracing::info!(
                target: "rhythm_sync::core",
                account,
                category,
                devices = outcome.devices,
                queued = outcome.queued,
                duplicates = outcome.duplicates,
                "core notice"
            );
            match outcome.to_body() {
                Ok(body) => (200, body),
                Err(_) => refusal(ApiError::internal()),
            }
        }
        Err(error) => {
            tracing::warn!(target: "rhythm_sync::core", account, category, code = ?error.code, "core notice refused");
            refusal(error)
        }
    }
}

/// An error's status and `{code, message}` body.
fn refusal(error: ApiError) -> (u16, Vec<u8>) {
    let status = error.status();
    let body = serde_json::to_vec(&ErrorBody {
        code: error.code,
        message: error.message,
    })
    .unwrap_or_default();
    (status, body)
}

async fn collect(response: Response<Body>) -> (u16, Vec<u8>) {
    let status = response.status().as_u16();
    let limited = http_body_util::Limited::new(response.into_body(), MAX_ANSWER_BODY_BYTES);
    match limited.collect().await {
        Ok(collected) => (status, collected.to_bytes().to_vec()),
        Err(_) => {
            tracing::error!(target: "rhythm_sync::core", "an answer to a core broke off");
            (500, Vec::new())
        }
    }
}

/// Reads one frame of the link: its header as `T` and its body. `None` at
/// the link's end.
///
/// # Errors
///
/// A broken frame or one over its limits.
pub async fn read_frame<T: DeserializeOwned, R: AsyncRead + Unpin>(
    reader: &mut R,
    body_limit: usize,
) -> io::Result<Option<(T, Vec<u8>)>> {
    read_frame_by(reader, |_| body_limit).await
}

/// [`read_frame`] with the body's limit by the header the frame has.
///
/// # Errors
///
/// A broken frame or one over its limits.
pub async fn read_frame_by<T: DeserializeOwned, R: AsyncRead + Unpin>(
    reader: &mut R,
    body_limit: impl Fn(&T) -> usize,
) -> io::Result<Option<(T, Vec<u8>)>> {
    let invalid = |error: rhythm_device_sync::Error| {
        io::Error::new(io::ErrorKind::InvalidData, error.to_string())
    };
    let mut length = [0_u8; core_link::LENGTH_BYTES];
    match reader.read_exact(&mut length).await {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    let mut header = Zeroizing::new(vec![
        0;
        core_link::length(length, MAX_HEADER_BYTES)
            .map_err(invalid)?
    ]);
    reader.read_exact(&mut header).await?;
    let parsed: T = core_link::header(&header).map_err(invalid)?;
    reader.read_exact(&mut length).await?;
    let mut body = vec![0; core_link::length(length, body_limit(&parsed)).map_err(invalid)?];
    reader.read_exact(&mut body).await?;
    Ok(Some((parsed, body)))
}
