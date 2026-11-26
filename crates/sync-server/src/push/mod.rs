//! Server push (PHASE8-PLAN §2.6, DECISIONS D88; docs/SYNC.md "Push"): the
//! supervisor of a server with accounts sends notifications to the
//! account's registered phones through a push provider.
//!
//! Everything here but the provider is the provider's business of no one:
//! the registration routes (`GET /v1/push`, `POST /v1/push/register` and
//! `/v1/push/unregister`), the payload sealed with the push key the phone
//! registered (`rhythm_device_sync::push`), the three kinds (`notify`,
//! `sync`, `key`) with their priority and time to live, quiet hours, the
//! rate limit and dedupe ([`rules`]), the outbox in the accounts file
//! ([`db`]), the backoff after a provider's 429 or 5xx and the deleting of a
//! registration the provider no longer knows. A provider ([`Provider`])
//! only sends one sealed payload to one token; FCM v1 is the one there is
//! ([`fcm`]).
//!
//! The account's core asks for a notification through
//! [`Supervisor::push_notify`] (K2 calls it from the core's socket); the
//! supervisor itself asks the account's phones for the account key when it
//! has been missing for five minutes ([`Supervisor::request_keys`]). Pushes
//! go out from [`Supervisor::deliver_pushes`], one delivery at a time.
//!
//! Logs name accounts, devices, kinds, counts and statuses; never a token,
//! a key, a payload, a dedupe key or a notification's words.

pub mod db;
pub mod fcm;
#[cfg(feature = "test-push")]
pub mod loopback;
pub mod provider;
pub mod rules;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};

use rhythm_device_sync::push::{self as sealing, NONCE_BYTES, PAYLOAD_VERSION, PushPayload};
use rhythm_device_sync::wire::{
    ErrorCode, PushKind, PushNotice, PushOutcome, PushRegister, PushState,
};

pub use provider::{Delivery, Outgoing, Priority, Provider};

use crate::accounts::Supervisor;
use crate::error::ApiError;
use crate::system;
use db::{NewPush, Queued, Registration};

/// What one delivery did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Delivered {
    pub sent: u32,
    /// Held back by quiet hours, the rate limit or a provider's backoff.
    pub held: u32,
    /// Sent and refused for now: tried again later.
    pub retried: u32,
    /// Registrations deleted because the provider no longer knows them.
    pub gone: u32,
    /// Refused for good, or no longer for anyone (unregistered, revoked).
    pub dropped: u32,
    /// Past the time they were worth sending.
    pub expired: u32,
    /// When the next waiting push is due.
    pub next_due_ms: Option<i64>,
}

/// An account whose key is missing.
#[derive(Clone, Copy, Debug)]
struct KeyEpisode {
    since_ms: i64,
    /// Its phones got a `key` push for this absence.
    pushed: bool,
    /// A device asked the server to forget the key (서버에서 열쇠 지우기):
    /// its phones are not asked for it.
    forgotten: bool,
}

/// Push's part of the supervisor: the providers and the delivery's state.
pub struct Push {
    providers: BTreeMap<&'static str, Arc<dyn Provider>>,
    wake: tokio::sync::Notify,
    delivering: tokio::sync::Mutex<()>,
    paused: Mutex<HashMap<&'static str, i64>>,
    episodes: Mutex<HashMap<String, KeyEpisode>>,
}

impl Default for Push {
    fn default() -> Self {
        Self {
            providers: BTreeMap::new(),
            wake: tokio::sync::Notify::new(),
            delivering: tokio::sync::Mutex::new(()),
            paused: Mutex::new(HashMap::new()),
            episodes: Mutex::new(HashMap::new()),
        }
    }
}

impl fmt::Debug for Push {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Push")
            .field("providers", &self.providers.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Push {
    /// Sends through `provider` too (under its name).
    #[must_use]
    pub fn with_provider(mut self, provider: Arc<dyn Provider>) -> Self {
        self.providers.insert(provider.name(), provider);
        self
    }

    /// The providers' names.
    #[must_use]
    pub fn providers(&self) -> Vec<String> {
        self.providers
            .keys()
            .map(|name| (*name).to_owned())
            .collect()
    }

    /// Wakes the delivery loop: something was queued.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    /// Resolves when something was queued since the last wake.
    pub async fn woken(&self) {
        self.wake.notified().await;
    }
}

fn sqlite(error: &rusqlite::Error) -> ApiError {
    ApiError::sqlite(error)
}

/// What to do with one due push.
enum Step {
    Send(Box<Registration>, Arc<dyn Provider>),
    Held,
    Dropped,
    Expired,
}

impl Supervisor {
    /// The devices of `account` revoked neither in its space nor in the
    /// index. Blocks.
    fn active_devices(&self, account: &str) -> Result<HashSet<String>, ApiError> {
        let in_space: HashSet<String> = self
            .space(account)?
            .store()
            .devices(None)?
            .into_iter()
            .filter(|device| device.revoked_at_ms.is_none())
            .map(|device| device.id)
            .collect();
        Ok(self
            .accounts()
            .devices_of(account)?
            .into_iter()
            .filter(|device| device.revoked_at_ms.is_none() && in_space.contains(&device.device))
            .map(|device| device.device)
            .collect())
    }

    /// The registrations of `account`'s active devices; a revoked device's
    /// is deleted. Blocks.
    fn live_registrations(
        &self,
        account: &str,
        now_ms: i64,
    ) -> Result<Vec<Registration>, ApiError> {
        let active = self.active_devices(account)?;
        let mut connection = self.accounts().writer();
        let (live, revoked): (Vec<Registration>, Vec<Registration>) =
            db::registrations_of(&connection, account)
                .map_err(|error| sqlite(&error))?
                .into_iter()
                .partition(|registration| active.contains(&registration.device));
        for registration in revoked {
            db::unregister(&mut connection, &registration.device, now_ms)
                .map_err(|error| sqlite(&error))?;
            tracing::info!(target: "rhythm_sync::push", account, device = %registration.device, reason = "revoked", "push registration dropped");
        }
        Ok(live)
    }

    /// `GET /v1/push` for `device`. Blocks.
    ///
    /// # Errors
    ///
    /// `internal` on a database failure.
    pub fn push_state(&self, device: &str) -> Result<PushState, ApiError> {
        let connection = self.accounts().writer();
        let registration = db::registration(&connection, device).map_err(|error| sqlite(&error))?;
        Ok(PushState {
            providers: self.push().providers(),
            registration: registration.map(|registration| registration.shown()),
        })
    }

    /// `POST /v1/push/register` from `device` of `account`. Blocks.
    ///
    /// # Errors
    ///
    /// 400 for a malformed registration, a provider this server lacks or a
    /// time zone it does not know; `internal`.
    pub fn push_register(
        &self,
        account: &str,
        device: &str,
        request: PushRegister,
        now_ms: i64,
    ) -> Result<PushState, ApiError> {
        let categories = request
            .validate()
            .map_err(|error| ApiError::invalid(error.to_string()))?;
        if !self
            .push()
            .providers
            .contains_key(request.provider.as_str())
        {
            return Err(ApiError::invalid(
                "this server sends no pushes through that provider",
            ));
        }
        if let Some(quiet) = &request.quiet
            && !rules::known_zone(&quiet.time_zone)
        {
            return Err(ApiError::invalid(
                "the time zone is not one this server knows",
            ));
        }
        let registration = Registration {
            device: device.to_owned(),
            account: account.to_owned(),
            provider: request.provider,
            token: request.token,
            key: request.key,
            categories,
            sensitivity: request.sensitivity,
            quiet: request.quiet,
            registered_at_ms: now_ms,
        };
        let registered = {
            let mut connection = self.accounts().writer();
            db::register(&mut connection, &registration, now_ms).map_err(|error| sqlite(&error))?
        };
        tracing::info!(
            target: "rhythm_sync::push",
            account,
            device,
            provider = %registration.provider,
            moved = registered.moved_from.len(),
            dropped = registered.dropped,
            "push registered"
        );
        Ok(PushState {
            providers: self.push().providers(),
            registration: Some(registration.shown()),
        })
    }

    /// `POST /v1/push/unregister` from `device`; whether there was one.
    /// Blocks.
    ///
    /// # Errors
    ///
    /// `internal` on a database failure.
    pub fn push_unregister(
        &self,
        account: &str,
        device: &str,
        now_ms: i64,
    ) -> Result<bool, ApiError> {
        let removed = {
            let mut connection = self.accounts().writer();
            db::unregister(&mut connection, device, now_ms).map_err(|error| sqlite(&error))?
        };
        if removed {
            tracing::info!(target: "rhythm_sync::push", account, device, "push unregistered");
        }
        Ok(removed)
    }

    fn seal(
        &self,
        registration: &Registration,
        payload: &PushPayload,
    ) -> Result<Vec<u8>, ApiError> {
        let mut nonce = [0_u8; NONCE_BYTES];
        self.random().fill(&mut nonce).map_err(|_| {
            tracing::error!(target: "rhythm_sync::push", "the random source failed");
            ApiError::internal()
        })?;
        sealing::seal(&registration.key, &registration.device, nonce, payload).map_err(|_| {
            tracing::error!(target: "rhythm_sync::push", "a payload did not seal");
            ApiError::internal()
        })
    }

    fn new_id(&self, now_ms: i64) -> Result<String, ApiError> {
        system::uuid_v7(now_ms, self.random().as_ref()).map_err(|_| {
            tracing::error!(target: "rhythm_sync::push", "the random source failed");
            ApiError::internal()
        })
    }

    /// The account, refused when it is off.
    fn pushing_account(&self, account: &str) -> Result<(), ApiError> {
        if self.accounts().account(account)?.disabled_at_ms.is_some() {
            return Err(ApiError::new(
                ErrorCode::AccountDisabled,
                "the account is turned off",
            ));
        }
        Ok(())
    }

    /// Queues `notice` for each registered phone of `account` whose
    /// categories and sensitivity it fits: what the account's core calls
    /// (K2's socket, B38's notifications). It goes out at once, or after the
    /// phone's quiet hours or the rate limit, until `expires_at_ms` (a day
    /// by default, a week at most). Blocks.
    ///
    /// # Errors
    ///
    /// 400 for a malformed notice, 404 for no such account, 403 for one
    /// turned off; `internal`.
    pub fn push_notify(&self, account: &str, notice: &PushNotice) -> Result<PushOutcome, ApiError> {
        notice
            .validate()
            .map_err(|error| ApiError::invalid(error.to_string()))?;
        self.pushing_account(account)?;
        let now_ms = self.clock().now_ms();
        let expires_at_ms = notice
            .expires_at_ms
            .unwrap_or(now_ms + rules::DEFAULT_NOTICE_LIFETIME_MS)
            .min(now_ms + rules::MAX_NOTICE_LIFETIME_MS);
        let dedupe = notice.dedupe.as_deref().map(rules::dedupe_hash);
        let registrations = self.live_registrations(account, now_ms)?;
        let mut outcome = PushOutcome {
            devices: u32::try_from(registrations.len()).unwrap_or(u32::MAX),
            ..PushOutcome::default()
        };
        let connection = self.accounts().writer();
        for registration in &registrations {
            if expires_at_ms <= now_ms {
                outcome.skipped += 1;
                continue;
            }
            if !registration.categories.contains(&notice.category)
                || notice
                    .admits
                    .as_ref()
                    .is_some_and(|admits| !admits.contains(&registration.sensitivity))
            {
                outcome.filtered += 1;
                continue;
            }
            if !self
                .push()
                .providers
                .contains_key(registration.provider.as_str())
            {
                outcome.skipped += 1;
                continue;
            }
            if let Some(hash) = &dedupe
                && db::seen(
                    &connection,
                    &registration.device,
                    hash,
                    now_ms - rules::DEDUPE_WINDOW_MS,
                )
                .map_err(|error| sqlite(&error))?
            {
                outcome.duplicates += 1;
                continue;
            }
            let (waiting, _) = db::waiting(&connection, &registration.device, PushKind::Notify)
                .map_err(|error| sqlite(&error))?;
            if waiting >= rules::MAX_QUEUED_PER_DEVICE {
                outcome.skipped += 1;
                continue;
            }
            let payload = rules::fit(PushPayload {
                v: PAYLOAD_VERSION,
                id: self.new_id(now_ms)?,
                kind: PushKind::Notify,
                at_ms: now_ms,
                category: Some(notice.category.clone()),
                title: Some(notice.title.clone()),
                body: (!notice.body.is_empty()).then(|| notice.body.clone()),
                target: notice.target.clone(),
            });
            let sealed = self.seal(registration, &payload)?;
            db::enqueue(
                &connection,
                &NewPush {
                    device: &registration.device,
                    account,
                    kind: PushKind::Notify,
                    dedupe,
                    sealed: &sealed,
                    expires_at_ms,
                },
                now_ms,
            )
            .map_err(|error| sqlite(&error))?;
            outcome.queued += 1;
        }
        drop(connection);
        if outcome.queued > 0 {
            self.push().wake();
        }
        tracing::info!(
            target: "rhythm_sync::push",
            account,
            kind = "notify",
            devices = outcome.devices,
            queued = outcome.queued,
            duplicates = outcome.duplicates,
            filtered = outcome.filtered,
            skipped = outcome.skipped,
            "push queued"
        );
        Ok(outcome)
    }

    /// Queues a `sync` or `key` push for each registered phone of
    /// `account` but `except`; one already waiting counts as a duplicate.
    fn push_signal(
        &self,
        account: &str,
        kind: PushKind,
        except: Option<&str>,
    ) -> Result<PushOutcome, ApiError> {
        self.pushing_account(account)?;
        let now_ms = self.clock().now_ms();
        let registrations: Vec<Registration> = self
            .live_registrations(account, now_ms)?
            .into_iter()
            .filter(|registration| Some(registration.device.as_str()) != except)
            .collect();
        let mut outcome = PushOutcome {
            devices: u32::try_from(registrations.len()).unwrap_or(u32::MAX),
            ..PushOutcome::default()
        };
        let connection = self.accounts().writer();
        for registration in &registrations {
            if !self
                .push()
                .providers
                .contains_key(registration.provider.as_str())
            {
                outcome.skipped += 1;
                continue;
            }
            let (waiting, of_kind) = db::waiting(&connection, &registration.device, kind)
                .map_err(|error| sqlite(&error))?;
            if of_kind > 0 {
                outcome.duplicates += 1;
                continue;
            }
            if waiting >= rules::MAX_QUEUED_PER_DEVICE {
                outcome.skipped += 1;
                continue;
            }
            let payload = PushPayload {
                v: PAYLOAD_VERSION,
                id: self.new_id(now_ms)?,
                kind,
                at_ms: now_ms,
                category: None,
                title: None,
                body: None,
                target: None,
            };
            let sealed = self.seal(registration, &payload)?;
            db::enqueue(
                &connection,
                &NewPush {
                    device: &registration.device,
                    account,
                    kind,
                    dedupe: None,
                    sealed: &sealed,
                    expires_at_ms: now_ms + rules::SIGNAL_LIFETIME_MS,
                },
                now_ms,
            )
            .map_err(|error| sqlite(&error))?;
            outcome.queued += 1;
        }
        drop(connection);
        if outcome.queued > 0 {
            self.push().wake();
        }
        if outcome.devices == 0 {
            // `request_keys` asks every minute while a key is missing: an
            // account without phones would log a line each time.
            return Ok(outcome);
        }
        tracing::info!(
            target: "rhythm_sync::push",
            account,
            kind = kind.as_str(),
            devices = outcome.devices,
            queued = outcome.queued,
            duplicates = outcome.duplicates,
            skipped = outcome.skipped,
            "push queued"
        );
        Ok(outcome)
    }

    /// Asks `account`'s registered phones but `except` to run a sync round
    /// (a `sync` push, normal priority). Blocks.
    ///
    /// # Errors
    ///
    /// 404 for no such account, 403 for one turned off; `internal`.
    pub fn push_sync(&self, account: &str, except: Option<&str>) -> Result<PushOutcome, ApiError> {
        self.push_signal(account, PushKind::Sync, except)
    }

    /// Asks the phones of each account whose key has been missing for five
    /// minutes for it, once per absence (PHASE8-PLAN §2.3 "서버 재시작"): an
    /// account that is on, has a key and keeps secrets, whose key was not
    /// forgotten on purpose (서버에서 열쇠 지우기). `serve` runs it every
    /// minute, so an absence starts with the server. Returns how many
    /// accounts' phones were asked. Blocks.
    ///
    /// # Errors
    ///
    /// `internal` on a database failure.
    pub fn request_keys(&self) -> Result<usize, ApiError> {
        let now_ms = self.clock().now_ms();
        let accounts = self.accounts().list()?;
        let mut due = Vec::new();
        {
            let mut episodes = lock(&self.push().episodes);
            let ids: HashSet<&str> = accounts.iter().map(|account| account.id.as_str()).collect();
            episodes.retain(|id, _| ids.contains(id.as_str()));
            for account in &accounts {
                let missing = match &account.credentials {
                    Some(credentials) if account.disabled_at_ms.is_none() => {
                        !self.keys().holds(&account.id, &credentials.key_commit)
                    }
                    _ => false,
                };
                if !missing {
                    episodes.remove(&account.id);
                    continue;
                }
                let episode = episodes.entry(account.id.clone()).or_insert(KeyEpisode {
                    since_ms: now_ms,
                    pushed: false,
                    forgotten: false,
                });
                if !episode.pushed
                    && !episode.forgotten
                    && now_ms - episode.since_ms >= rules::KEY_WAIT_MS
                {
                    due.push(account.id.clone());
                }
            }
        }
        let mut asked = 0;
        for account in due {
            // No secret to open, or the account's devices asked the server
            // to forget its key (for good, until one sends it again).
            if self.accounts().secrets(&account)?.is_empty()
                || self.accounts().key_refused(&account)?
            {
                continue;
            }
            let outcome = self.push_signal(&account, PushKind::Key, None)?;
            if outcome.queued + outcome.duplicates > 0 {
                if let Some(episode) = lock(&self.push().episodes).get_mut(&account) {
                    episode.pushed = true;
                }
                asked += 1;
                tracing::info!(target: "rhythm_sync::push", account = %account, devices = outcome.queued, "key push queued");
            }
        }
        Ok(asked)
    }

    /// A device asked the server to forget the account's key: its phones are
    /// not asked for it until a device supplies it again.
    pub(crate) fn key_forgotten(&self, account: &str) {
        let now_ms = self.clock().now_ms();
        lock(&self.push().episodes)
            .entry(account.to_owned())
            .or_insert(KeyEpisode {
                since_ms: now_ms,
                pushed: false,
                forgotten: false,
            })
            .forgotten = true;
    }

    /// A device supplied the account's key.
    pub(crate) fn key_supplied(&self, account: &str) {
        lock(&self.push().episodes).remove(account);
    }

    /// Runs `job` on a blocking thread: the files block.
    async fn on_blocking<T: Send + 'static>(
        self: &Arc<Self>,
        job: impl FnOnce(&Self) -> Result<T, ApiError> + Send + 'static,
    ) -> Result<T, ApiError> {
        let supervisor = Arc::clone(self);
        tokio::task::spawn_blocking(move || job(&supervisor))
            .await
            .unwrap_or_else(|_| {
                tracing::error!(target: "rhythm_sync::push", "push work panicked");
                Err(ApiError::internal())
            })
    }

    /// Whether `message` goes now, waits or is dropped. Blocks.
    fn step(&self, message: &Queued, now_ms: i64) -> Result<Step, ApiError> {
        let connection = self.accounts().writer();
        let registration =
            db::registration(&connection, &message.device).map_err(|error| sqlite(&error))?;
        drop(connection);
        let finish_dropped = |supervisor: &Self| {
            let connection = supervisor.accounts().writer();
            db::finish(&connection, message.id, false, now_ms).map_err(|error| sqlite(&error))
        };
        let Some(registration) =
            registration.filter(|registration| registration.account == message.account)
        else {
            finish_dropped(self)?;
            return Ok(Step::Dropped);
        };
        let off = self
            .accounts()
            .account(&message.account)?
            .disabled_at_ms
            .is_some();
        if off
            || !self
                .active_devices(&message.account)?
                .contains(&message.device)
        {
            // Revoked or turned off since it was queued.
            let mut connection = self.accounts().writer();
            if !off {
                db::unregister(&mut connection, &message.device, now_ms)
                    .map_err(|error| sqlite(&error))?;
            }
            db::finish(&connection, message.id, false, now_ms).map_err(|error| sqlite(&error))?;
            return Ok(Step::Dropped);
        }
        let Some((name, provider)) = self
            .push()
            .providers
            .get_key_value(registration.provider.as_str())
            .map(|(name, provider)| (*name, Arc::clone(provider)))
        else {
            finish_dropped(self)?;
            return Ok(Step::Dropped);
        };
        let mut wait = lock(&self.push().paused)
            .get(name)
            .copied()
            .filter(|until| *until > now_ms)
            .map(|until| until - now_ms);
        if wait.is_none() && rules::is_visible(message.kind) {
            wait = registration
                .quiet
                .as_ref()
                .and_then(|quiet| rules::quiet_wait_ms(quiet, now_ms));
            if wait.is_none() {
                let connection = self.accounts().writer();
                let sent =
                    db::visible_sent(&connection, &message.device, now_ms - rules::RATE_WINDOW_MS)
                        .map_err(|error| sqlite(&error))?;
                wait = rules::rate_wait_ms(&sent, now_ms);
            }
        }
        let Some(wait) = wait else {
            return Ok(Step::Send(Box::new(registration), provider));
        };
        let connection = self.accounts().writer();
        if now_ms + wait >= message.expires_at_ms {
            db::finish(&connection, message.id, false, now_ms).map_err(|error| sqlite(&error))?;
            return Ok(Step::Expired);
        }
        db::hold(&connection, message.id, now_ms + wait, message.attempts)
            .map_err(|error| sqlite(&error))?;
        Ok(Step::Held)
    }

    /// Records how sending `message` went. Blocks.
    fn record(
        &self,
        message: &Queued,
        provider: &'static str,
        delivery: Delivery,
        delivered: &mut Delivered,
    ) -> Result<(), ApiError> {
        let now_ms = self.clock().now_ms();
        let mut connection = self.accounts().writer();
        let account = message.account.as_str();
        let device = message.device.as_str();
        let kind = message.kind.as_str();
        match delivery {
            Delivery::Sent => {
                db::finish(&connection, message.id, true, now_ms)
                    .map_err(|error| sqlite(&error))?;
                delivered.sent += 1;
                tracing::info!(target: "rhythm_sync::push", account, device, kind, attempts = message.attempts + 1, "push sent");
            }
            Delivery::Gone => {
                db::unregister(&mut connection, device, now_ms).map_err(|error| sqlite(&error))?;
                delivered.gone += 1;
                tracing::info!(target: "rhythm_sync::push", account, device, reason = "unregistered", "push registration dropped");
            }
            Delivery::Failed => {
                db::finish(&connection, message.id, false, now_ms)
                    .map_err(|error| sqlite(&error))?;
                delivered.dropped += 1;
                tracing::warn!(target: "rhythm_sync::push", account, device, kind, "push refused");
            }
            Delivery::Retry { after_ms } => {
                let attempts = message.attempts + 1;
                let wait = rules::backoff_ms(attempts, after_ms);
                lock(&self.push().paused).insert(provider, now_ms + wait);
                if now_ms + wait >= message.expires_at_ms {
                    db::finish(&connection, message.id, false, now_ms)
                        .map_err(|error| sqlite(&error))?;
                    delivered.expired += 1;
                } else {
                    db::hold(&connection, message.id, now_ms + wait, attempts)
                        .map_err(|error| sqlite(&error))?;
                    delivered.retried += 1;
                }
                tracing::warn!(target: "rhythm_sync::push", provider, account, device, kind, attempts, wait_ms = wait, "push provider backoff");
            }
        }
        Ok(())
    }

    /// Sends every push due now, one at a time, holding back what quiet
    /// hours, the rate limit or a provider's backoff hold: what `serve`'s
    /// delivery loop runs whenever something is queued or comes due. One
    /// delivery runs at a time.
    pub async fn deliver_pushes(self: &Arc<Self>) -> Delivered {
        let _one = self.push().delivering.lock().await;
        let mut delivered = Delivered::default();
        loop {
            let now_ms = self.clock().now_ms();
            let batch = self
                .on_blocking(move |supervisor| {
                    let connection = supervisor.accounts().writer();
                    let expired =
                        db::expire(&connection, now_ms).map_err(|error| sqlite(&error))?;
                    db::prune(&connection, now_ms).map_err(|error| sqlite(&error))?;
                    let due = db::due(&connection, now_ms, 32).map_err(|error| sqlite(&error))?;
                    Ok((expired, due))
                })
                .await;
            let Ok((expired, batch)) = batch else {
                tracing::error!(target: "rhythm_sync::push", "reading the pushes due failed");
                break;
            };
            delivered.expired += u32::try_from(expired).unwrap_or(u32::MAX);
            if batch.is_empty() {
                break;
            }
            for message in batch {
                let message = Arc::new(message);
                let stepping = Arc::clone(&message);
                let step = self
                    .on_blocking(move |supervisor| supervisor.step(&stepping, now_ms))
                    .await;
                let (registration, provider) = match step {
                    Ok(Step::Send(registration, provider)) => (registration, provider),
                    Ok(Step::Held) => {
                        delivered.held += 1;
                        continue;
                    }
                    Ok(Step::Dropped) => {
                        delivered.dropped += 1;
                        continue;
                    }
                    Ok(Step::Expired) => {
                        delivered.expired += 1;
                        continue;
                    }
                    Err(_) => {
                        tracing::error!(target: "rhythm_sync::push", "a push could not be prepared");
                        return delivered;
                    }
                };
                let delivery = provider
                    .send(Outgoing {
                        token: &registration.token,
                        sealed: &message.sealed,
                        priority: rules::priority(message.kind),
                        ttl_seconds: rules::TTL_SECONDS,
                    })
                    .await;
                let name = provider.name();
                let recording = Arc::clone(&message);
                let recorded = self
                    .on_blocking(move |supervisor| {
                        let mut counts = Delivered::default();
                        supervisor.record(&recording, name, delivery, &mut counts)?;
                        Ok(counts)
                    })
                    .await;
                match recorded {
                    Ok(counts) => {
                        delivered.sent += counts.sent;
                        delivered.gone += counts.gone;
                        delivered.dropped += counts.dropped;
                        delivered.retried += counts.retried;
                        delivered.expired += counts.expired;
                    }
                    Err(_) => {
                        tracing::error!(target: "rhythm_sync::push", "a push's outcome could not be recorded");
                        return delivered;
                    }
                }
            }
        }
        delivered.next_due_ms = self
            .on_blocking(|supervisor| {
                let connection = supervisor.accounts().writer();
                db::next_due(&connection).map_err(|error| sqlite(&error))
            })
            .await
            .ok()
            .flatten();
        delivered
    }
}
