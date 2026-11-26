//! The shared embedding (PHASE8-PLAN §2.7, DECISIONS D89): one embedding
//! model for every account of a server with accounts.
//!
//! `serve --llama <FILE>` runs an [`Embedder`]. The accounts' cores send it
//! batches of notices over their links (`wire::core_link::FromCore::Embed`,
//! at most four notices); it answers each with the notices' vectors and
//! classes, scored against the category prototypes of the app's contract
//! (`rhythm_embed`). One `llama-server` ([`engine`]) does the work, started
//! on the first batch and stopped after [`IDLE`] without one. Batches wait
//! per account, at most [`WAITING_PER_ACCOUNT`] each, and the worker takes
//! the accounts in turn, one batch at a time: one account's first fetch
//! never holds the others back for more than one batch each.
//!
//! The engine runs the app's arguments with `-t 2` and at niceness 10, on a
//! socket in an owner-only directory, and its own log goes nowhere (it holds
//! the notices). A failed or late request stops and reaps it; the next batch
//! starts a fresh one, and after two failures in a row batches are refused
//! for [`FIRST_RETRY`], doubling up to [`LONGEST_RETRY`], until one
//! succeeds. The model is the app's pinned one ([`model`]): without the
//! file, or with a file that is not the pin's, nothing is classified (the
//! answer says `no_model`) and the engine never starts; the file is hashed
//! in full before the engine first loads it. The prototypes' vectors are
//! kept on disk per model and contract ([`prototypes`]).
//!
//! The directory is `<data>/embedding/`: `models/`, `prototypes/` and the
//! engine's `run/`. Logs carry account ids, counts and durations, never a
//! notice's text.

pub mod engine;
pub mod model;
pub mod prototypes;

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use rhythm_device_sync::wire::core_link::{
    EmbedAnswer, EmbedRequest, EmbedUnavailable, EmbeddedNotice,
};
use tokio::sync::{Notify, oneshot};

use engine::{Engine, Launch};
use model::{ModelPin, ModelState};
use prototypes::Prototypes;

/// The embedding's directory under the data directory.
pub const DIRECTORY: &str = "embedding";
/// How long the engine stays up without a batch.
pub const IDLE: Duration = Duration::from_secs(60);
/// How long the engine may take to load the model (2.1 s measured on the
/// VM; a cold disk is slower).
pub const LOAD_DEADLINE: Duration = Duration::from_secs(180);
/// How long one request may take: four notices of the largest input took
/// about 30 s each on the VM's two cores.
pub const REQUEST_DEADLINE: Duration = Duration::from_secs(240);
/// The engine's CPU threads (`-t`).
pub const THREADS: u32 = 2;
/// The engine's niceness.
pub const NICE: u32 = 10;
/// The wait after the second failure in a row; it doubles with each next.
pub const FIRST_RETRY: Duration = Duration::from_secs(30);
pub const LONGEST_RETRY: Duration = Duration::from_secs(30 * 60);
/// The most batches one account may have waiting.
pub const WAITING_PER_ACCOUNT: usize = 2;
/// The prototypes go to the engine this many at a time.
const PROTOTYPE_BATCH: usize = 32;

/// How the embedding runs.
#[derive(Clone, Debug)]
pub struct EmbedSettings {
    /// The `llama-server` executable.
    pub llama: PathBuf,
    /// `<data>/embedding`.
    pub directory: PathBuf,
    /// The engine's socket directory, `<data>/embedding/run`.
    pub runtime: PathBuf,
    pub pin: ModelPin,
    pub threads: u32,
    pub nice: Option<u32>,
    pub idle: Duration,
    pub load_deadline: Duration,
    pub request_deadline: Duration,
    pub first_retry: Duration,
    pub longest_retry: Duration,
    pub waiting_per_account: usize,
    /// Whether the engine's log goes to this process's standard error
    /// (`model check`); `serve` drops it.
    pub engine_log: bool,
}

impl EmbedSettings {
    /// The settings of `serve` for the data directory `data`.
    ///
    /// # Errors
    ///
    /// When the catalog's pin does not read.
    pub fn new(llama: PathBuf, data: &Path) -> Result<Self, String> {
        let directory = data.join(DIRECTORY);
        Ok(Self {
            llama,
            runtime: directory.join("run"),
            directory,
            pin: ModelPin::catalog()?,
            threads: THREADS,
            nice: Some(NICE),
            idle: IDLE,
            load_deadline: LOAD_DEADLINE,
            request_deadline: REQUEST_DEADLINE,
            first_retry: FIRST_RETRY,
            longest_retry: LONGEST_RETRY,
            waiting_per_account: WAITING_PER_ACCOUNT,
            engine_log: false,
        })
    }

    fn launch(&self) -> Launch {
        Launch {
            llama: self.llama.clone(),
            pooling: self.pin.pooling.clone(),
            threads: self.threads,
            nice: self.nice,
            load_deadline: self.load_deadline,
            log: self.engine_log,
        }
    }

    /// The wait before the next try after `failures` in a row.
    fn retry_after(&self, failures: u32) -> Duration {
        if failures < 2 {
            return Duration::ZERO;
        }
        self.first_retry
            .saturating_mul(1_u32.checked_shl(failures - 2).unwrap_or(u32::MAX))
            .min(self.longest_retry)
    }
}

struct Job {
    account: String,
    request: EmbedRequest,
    answer: oneshot::Sender<EmbedAnswer>,
    queued: Instant,
}

/// The batches waiting, per account, and the accounts' turns.
#[derive(Default)]
struct Queue {
    waiting: HashMap<String, VecDeque<Job>>,
    /// The accounts with a batch waiting, in the order of their turns.
    turns: VecDeque<String>,
    closed: bool,
}

impl Queue {
    /// The first batch of the account whose turn it is; the account goes
    /// to the end of the turns while it has more.
    fn next(&mut self) -> Option<Job> {
        let account = self.turns.pop_front()?;
        let list = self.waiting.get_mut(&account)?;
        let job = list.pop_front();
        if list.is_empty() {
            self.waiting.remove(&account);
        } else {
            self.turns.push_back(account);
        }
        job
    }
}

/// What the embedding is doing, for the operator and the tests.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EmbedStatus {
    /// The engine's process, while it runs.
    pub engine: Option<u32>,
    /// The model file as last checked.
    pub model: Option<ModelState>,
    /// Failures in a row.
    pub failures: u32,
    /// Batches waiting.
    pub waiting: usize,
    /// Engines started since the embedding began.
    pub starts: u64,
}

/// The worker's own state.
#[derive(Default)]
struct Worker {
    engine: Option<Engine>,
    last_work: Option<Instant>,
    failures: u32,
    retry_at: Option<Instant>,
    /// The model file's size and modification time when it was checked in
    /// full and matched its pin.
    verified: Option<(u64, SystemTime)>,
    prototypes: Option<(String, Prototypes)>,
}

/// The shared embedding: a queue per account and the one worker that
/// serves them in turn.
pub struct Embedder {
    settings: EmbedSettings,
    queue: Mutex<Queue>,
    wake: Notify,
    status: Mutex<EmbedStatus>,
}

impl std::fmt::Debug for Embedder {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Embedder")
            .field("llama", &self.settings.llama)
            .finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

impl Embedder {
    #[must_use]
    pub fn new(settings: EmbedSettings) -> Arc<Self> {
        Arc::new(Self {
            settings,
            queue: Mutex::new(Queue::default()),
            wake: Notify::new(),
            status: Mutex::new(EmbedStatus::default()),
        })
    }

    #[must_use]
    pub fn settings(&self) -> &EmbedSettings {
        &self.settings
    }

    #[must_use]
    pub fn status(&self) -> EmbedStatus {
        let mut status = lock(&self.status).clone();
        status.waiting = lock(&self.queue).waiting.values().map(VecDeque::len).sum();
        status
    }

    fn model_path(&self) -> PathBuf {
        self.settings.pin.path(&self.settings.directory)
    }

    /// Embeds and classifies the notices of one request of `account`'s
    /// core (the body of `FromCore::Embed`), waiting for the account's
    /// turn. A request that is dropped while it waits is skipped; one the
    /// engine is working on is finished and its answer dropped.
    pub async fn embed(&self, account: &str, body: &[u8]) -> EmbedAnswer {
        let Ok(request) = EmbedRequest::parse(body) else {
            return EmbedAnswer::unavailable(EmbedUnavailable::Invalid);
        };
        if request.config_hash != rhythm_embed::config_hash() {
            return EmbedAnswer::unavailable(EmbedUnavailable::ConfigMismatch);
        }
        // Without the file nothing waits; the worker checks the rest.
        if !self.model_path().is_file() {
            return EmbedAnswer::unavailable(EmbedUnavailable::NoModel);
        }
        let (answer, answered) = oneshot::channel();
        {
            let mut queue = lock(&self.queue);
            if queue.closed {
                return EmbedAnswer::unavailable(EmbedUnavailable::Stopping);
            }
            let list = queue.waiting.entry(account.to_owned()).or_default();
            if list.len() >= self.settings.waiting_per_account {
                return EmbedAnswer::unavailable(EmbedUnavailable::Busy);
            }
            let first = list.is_empty();
            list.push_back(Job {
                account: account.to_owned(),
                request,
                answer,
                queued: Instant::now(),
            });
            if first {
                queue.turns.push_back(account.to_owned());
            }
        }
        self.wake.notify_one();
        answered
            .await
            .unwrap_or_else(|_| EmbedAnswer::unavailable(EmbedUnavailable::Stopping))
    }

    /// Serves the batches until `shutdown` resolves, then stops the engine
    /// and answers what still waits with `stopping`.
    pub async fn run(self: Arc<Self>, shutdown: impl std::future::Future<Output = ()>) {
        tokio::pin!(shutdown);
        let mut worker = Worker::default();
        loop {
            let job = lock(&self.queue).next();
            if let Some(job) = job {
                if job.answer.is_closed() {
                    continue;
                }
                let started = Instant::now();
                let answer = tokio::select! {
                    answer = self.process(&mut worker, &job) => answer,
                    () = &mut shutdown => {
                        let _ = job.answer.send(EmbedAnswer::unavailable(EmbedUnavailable::Stopping));
                        break;
                    }
                };
                tracing::info!(
                    target: "rhythm_sync::embedding",
                    account = %job.account,
                    notices = job.request.notices.len(),
                    outcome = answer.outcome(),
                    wait_ms = millis(started.duration_since(job.queued)),
                    duration_ms = millis(started.elapsed()),
                    "batch"
                );
                let _ = job.answer.send(answer);
                continue;
            }
            let idle_at = worker
                .engine
                .as_ref()
                .map(|_| worker.last_work.unwrap_or_else(Instant::now) + self.settings.idle);
            tokio::select! {
                () = &mut shutdown => break,
                () = self.wake.notified() => {}
                () = sleep_until(idle_at), if idle_at.is_some() => {
                    self.stop_engine(&mut worker, "idle").await;
                }
            }
        }
        let waiting: Vec<Job> = {
            let mut queue = lock(&self.queue);
            queue.closed = true;
            queue.turns.clear();
            queue.waiting.drain().flat_map(|(_, list)| list).collect()
        };
        for job in waiting {
            let _ = job
                .answer
                .send(EmbedAnswer::unavailable(EmbedUnavailable::Stopping));
        }
        self.stop_engine(&mut worker, "shutdown").await;
    }

    async fn process(&self, worker: &mut Worker, job: &Job) -> EmbedAnswer {
        if let Some(at) = worker.retry_at {
            let now = Instant::now();
            if now < at {
                return EmbedAnswer::Unavailable {
                    reason: EmbedUnavailable::Failed,
                    retry_after_ms: Some(millis(at - now)),
                };
            }
        }
        if !self.model_ready(worker).await {
            self.stop_engine(worker, "no_model").await;
            return EmbedAnswer::unavailable(EmbedUnavailable::NoModel);
        }
        if worker.engine.as_mut().is_some_and(Engine::exited) {
            tracing::warn!(target: "rhythm_sync::embedding", "engine exited by itself");
            self.stop_engine(worker, "exited").await;
        }
        if worker.engine.is_none() {
            let started = Instant::now();
            match Engine::start(
                &self.settings.launch(),
                &self.model_path(),
                &self.settings.runtime,
            )
            .await
            {
                Ok(engine) => {
                    tracing::info!(
                        target: "rhythm_sync::embedding",
                        pid = engine.pid(),
                        load_ms = millis(started.elapsed()),
                        "engine started"
                    );
                    let mut status = lock(&self.status);
                    status.engine = engine.pid();
                    status.starts += 1;
                    drop(status);
                    worker.engine = Some(engine);
                }
                Err(reason) => {
                    tracing::error!(target: "rhythm_sync::embedding", reason, "engine did not start");
                    return self.failed(worker).await;
                }
            }
        }
        let Some(prototypes) = self.prototypes(worker).await else {
            return self.failed(worker).await;
        };
        let inputs: Vec<String> = job
            .request
            .notices
            .iter()
            .map(|notice| rhythm_embed::input(&notice.title, &notice.body))
            .collect();
        let deadline = self.settings.request_deadline;
        let Some(engine) = worker.engine.as_mut() else {
            return self.failed(worker).await;
        };
        let vectors = match engine.embed(&inputs, deadline).await {
            Ok(vectors) => vectors,
            Err(reason) => {
                tracing::error!(target: "rhythm_sync::embedding", reason, "embedding failed");
                return self.failed(worker).await;
            }
        };
        let dimension = prototypes.first().map_or(0, |(_, vector)| vector.len());
        if vectors.iter().any(|vector| vector.len() != dimension) {
            tracing::error!(target: "rhythm_sync::embedding", "vectors of another size than the prototypes'");
            return self.failed(worker).await;
        }
        worker.failures = 0;
        worker.retry_at = None;
        worker.last_work = Some(Instant::now());
        lock(&self.status).failures = 0;
        let notices = vectors
            .into_iter()
            .map(|vector| {
                let classified = rhythm_embed::classify_with(&vector, &prototypes);
                EmbeddedNotice {
                    vector,
                    category: classified.category.to_owned(),
                    score: classified.score,
                    margin: classified.margin,
                    low_confidence: classified.low_confidence,
                }
            })
            .collect();
        EmbedAnswer::Embedded {
            model: self.settings.pin.sha256.clone(),
            config_hash: rhythm_embed::config_hash().to_owned(),
            notices,
        }
    }

    /// A failure: the engine is stopped and reaped (never used again), and
    /// after two in a row batches wait.
    async fn failed(&self, worker: &mut Worker) -> EmbedAnswer {
        self.stop_engine(worker, "failed").await;
        worker.failures = worker.failures.saturating_add(1);
        worker.last_work = Some(Instant::now());
        let wait = self.settings.retry_after(worker.failures);
        worker.retry_at = (!wait.is_zero()).then(|| Instant::now() + wait);
        lock(&self.status).failures = worker.failures;
        EmbedAnswer::Unavailable {
            reason: EmbedUnavailable::Failed,
            retry_after_ms: Some(millis(wait)),
        }
    }

    async fn stop_engine(&self, worker: &mut Worker, reason: &'static str) {
        if let Some(engine) = worker.engine.take() {
            let pid = engine.pid();
            engine.stop().await;
            lock(&self.status).engine = None;
            tracing::info!(target: "rhythm_sync::embedding", pid, reason, "engine stopped");
        }
    }

    /// Whether the model file is the pin's: checked in full the first time
    /// and whenever its size or modification time changes.
    async fn model_ready(&self, worker: &mut Worker) -> bool {
        let path = self.model_path();
        let seen = std::fs::metadata(&path)
            .ok()
            .and_then(|metadata| Some((metadata.len(), metadata.modified().ok()?)));
        if seen.is_some() && seen == worker.verified {
            return true;
        }
        worker.verified = None;
        let pin = self.settings.pin.clone();
        let checked = tokio::task::spawn_blocking(move || model::check(&path, &pin))
            .await
            .ok()
            .and_then(Result::ok);
        let state = checked.unwrap_or(ModelState::Mismatch);
        let mut status = lock(&self.status);
        if status.model != Some(state) {
            status.model = Some(state);
            if state == ModelState::Ready {
                tracing::info!(target: "rhythm_sync::embedding", state = state.as_str(), "model");
            } else {
                tracing::warn!(
                    target: "rhythm_sync::embedding",
                    state = state.as_str(),
                    "no model: notices are not classified (rhythm-sync-server model install)"
                );
            }
        }
        drop(status);
        if state == ModelState::Ready {
            worker.verified = seen;
        }
        state == ModelState::Ready
    }

    /// The prototypes of this model and contract: in memory, on disk, or
    /// embedded now and kept.
    async fn prototypes(&self, worker: &mut Worker) -> Option<Prototypes> {
        let model = &self.settings.pin.sha256;
        let config = rhythm_embed::config_hash();
        let key = format!("{model}-{config}");
        if let Some((held, prototypes)) = &worker.prototypes
            && *held == key
        {
            return Some(prototypes.clone());
        }
        let started = Instant::now();
        if let Some(prototypes) = prototypes::load(&self.settings.directory, model, config) {
            tracing::info!(
                target: "rhythm_sync::embedding",
                source = "disk",
                count = prototypes.len(),
                "prototypes"
            );
            worker.prototypes = Some((key, prototypes.clone()));
            return Some(prototypes);
        }
        let (categories, texts): (Vec<_>, Vec<_>) =
            rhythm_embed::prototype_inputs().into_iter().unzip();
        let mut vectors = Vec::with_capacity(texts.len());
        let engine = worker.engine.as_mut()?;
        for chunk in texts.chunks(PROTOTYPE_BATCH) {
            match engine.embed(chunk, self.settings.request_deadline).await {
                Ok(done) => vectors.extend(done),
                Err(reason) => {
                    tracing::error!(target: "rhythm_sync::embedding", reason, "embedding the prototypes failed");
                    return None;
                }
            }
        }
        let prototypes: Prototypes = Arc::new(categories.into_iter().zip(vectors).collect());
        tracing::info!(
            target: "rhythm_sync::embedding",
            source = "engine",
            count = prototypes.len(),
            duration_ms = millis(started.elapsed()),
            "prototypes"
        );
        if let Err(error) = prototypes::save(&self.settings.directory, model, config, &prototypes) {
            tracing::warn!(target: "rhythm_sync::embedding", kind = ?error.kind(), "cannot keep the prototypes");
        }
        worker.prototypes = Some((key, prototypes.clone()));
        Some(prototypes)
    }
}

async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at.into()).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn job(account: &str) -> (Job, oneshot::Receiver<EmbedAnswer>) {
        let (answer, answered) = oneshot::channel();
        (
            Job {
                account: account.to_owned(),
                request: EmbedRequest {
                    config_hash: String::new(),
                    notices: Vec::new(),
                },
                answer,
                queued: Instant::now(),
            },
            answered,
        )
    }

    fn push(queue: &mut Queue, account: &str) {
        let list = queue.waiting.entry(account.to_owned()).or_default();
        if list.is_empty() {
            queue.turns.push_back(account.to_owned());
        }
        list.push_back(job(account).0);
    }

    #[test]
    fn accounts_take_turns() {
        let mut queue = Queue::default();
        for account in ["a", "a", "a", "b", "c", "c"] {
            push(&mut queue, account);
        }
        let mut order = Vec::new();
        while let Some(job) = queue.next() {
            order.push(job.account);
            if order.len() == 2 {
                // A batch that comes while the others wait joins the turns.
                push(&mut queue, "b");
            }
        }
        assert_eq!(order, ["a", "b", "c", "a", "b", "c", "a"]);
        assert!(queue.waiting.is_empty() && queue.turns.is_empty());
    }

    #[test]
    fn the_wait_grows_from_the_second_failure_in_a_row() {
        let settings = EmbedSettings::new(PathBuf::from("/llama"), Path::new("/data")).unwrap();
        assert_eq!(settings.runtime, Path::new("/data/embedding/run"));
        assert_eq!(settings.threads, 2);
        assert_eq!(settings.nice, Some(10));
        assert_eq!(settings.idle, Duration::from_secs(60));
        let waits: Vec<u64> = [0, 1, 2, 3, 4, 8, 40]
            .into_iter()
            .map(|failures| settings.retry_after(failures).as_secs())
            .collect();
        assert_eq!(waits, [0, 0, 30, 60, 120, 1800, 1800]);
    }
}
