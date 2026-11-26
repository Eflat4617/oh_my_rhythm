//! Account mode over HTTP (PHASE8-PLAN §2.3, §2.4; docs/SYNC.md
//! "Accounts").
//!
//! One function, [`handle`], answers every request. Logging in, its
//! parameters and redeeming an invitation take no token: the client's
//! address is limited first, then the body is read and the accounts file
//! answers. Every other route takes a device token: the token finds its
//! account (refused while the account is off) and the device in that
//! account's space, the device is limited, and protocol v1's routes run on
//! that space as on a one-space server (`crate::http`), with the space's
//! status carrying whether the account's key is held. Pairing does not
//! exist in this mode (404).
//!
//! The account's server jobs (`/v1/core/*`) and its course notices' files
//! (`/v1/files/<sha256>`) go to the account's core as they came
//! ([`KeyHolder::job`], `rhythm_device_sync::wire::core_jobs`): one job and
//! one file of an account at a time, and none while its core does not run.
//!
//! Log lines carry route labels, statuses, account and device ids, counts
//! and durations only: never an account name, an address, a token, `auth`,
//! a key, a code, a secret's name or ciphertext, a job's path, or a body.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use axum::body::Body;
use axum::extract::{ConnectInfo, State as RouterState};
use axum::http::{HeaderMap, HeaderValue, Method, Request, Response, header};
use rhythm_device_sync::account::{self, AuthKey, same_bytes};
use rhythm_device_sync::wire::core_jobs::{JOB_DEADLINE, MAX_JOB_BODY_BYTES};
use rhythm_device_sync::wire::core_link::Method as LinkMethod;
use rhythm_device_sync::wire::{
    self, AccountStatus, ErrorCode, Events, EventsQuery, KeyAnswer, KeyState, KeySupply, LoggedIn,
    LoginParamsRequest, LoginRequest, PasswordChange, PushRegister, PushUnregistered,
    RedeemRequest, SecretDeleted, SecretList, SecretName, SecretPut, ServerAi,
};
use serde::de::DeserializeOwned;

use super::db::{Account, Accounts, CORE_PLATFORM, Redemption, space_dir};
use super::keys::{CoreJob, KeyHolder};
use super::limits::{Limiter, client_ip};
use crate::error::ApiError;
use crate::http::{self as protocol, Route, Server, bearer, json_response, read_body};
use crate::push::{Provider, Push};
use crate::store::Store;
use crate::system::{Clock, Random};

/// The largest body of a login, its parameters, an invitation, a password
/// change and a key.
pub const MAX_ACCOUNT_BODY_BYTES: usize = 4 * 1024;
/// The largest body of a secret.
pub const MAX_SECRET_BODY_BYTES: usize = 8 * 1024;
/// The largest body of a push registration (a provider token is up to
/// 4 KiB).
pub const MAX_PUSH_BODY_BYTES: usize = 8 * 1024;
/// Logins and invitations one client address may try in [`ADDRESS_WINDOW_MS`].
pub const LOGINS_PER_ADDRESS: usize = 20;
/// Login parameters one client address may ask for in [`ADDRESS_WINDOW_MS`]:
/// two for each login.
pub const PARAMS_PER_ADDRESS: usize = 40;
pub const ADDRESS_WINDOW_MS: i64 = 15 * 60 * 1000;
/// Requests one device may make in [`DEVICE_WINDOW_MS`].
pub const REQUESTS_PER_DEVICE: usize = 120;
pub const DEVICE_WINDOW_MS: i64 = 60 * 1000;
/// Keys one account's devices may supply in [`DEVICE_WINDOW_MS`].
pub const KEYS_PER_ACCOUNT: usize = 10;
/// How long `GET /v1/events` waits for the head or the key to move before
/// it answers anyway (PHASE8-PLAN §2.2 "빨리 받기").
pub const EVENTS_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// Everything account mode needs; shared by all connections.
#[derive(Debug)]
pub struct Supervisor {
    accounts: Accounts,
    spaces: Mutex<HashMap<String, Arc<Server>>>,
    keys: Arc<dyn KeyHolder>,
    clock: Arc<dyn Clock>,
    random: Arc<dyn Random>,
    logins: Limiter<IpAddr>,
    params: Limiter<IpAddr>,
    devices: Limiter<String>,
    key_supplies: Limiter<String>,
    max_batch_bytes: Option<u64>,
    requests: AtomicU64,
    /// Per account, a count that moves when its head or key may have moved:
    /// what `GET /v1/events` waits on.
    events: Mutex<HashMap<String, tokio::sync::watch::Sender<u64>>>,
    events_wait: std::time::Duration,
    push: Push,
    /// The AI the accounts' cores run AI jobs with (`serve --ai-key`), as
    /// devices see it in `GET /v1/status`.
    ai: Option<ServerAi>,
    /// The accounts' cores push the shared feed's new notices (`serve
    /// --feed`, E1), as devices see it in `GET /v1/status`.
    feed_alerts: bool,
    /// The accounts with a server job, and those with a file, on their way.
    jobs: Mutex<HashSet<String>>,
    files: Mutex<HashSet<String>>,
}

/// An account's one job (or file) on its way; dropping it frees the slot.
struct Slot<'a> {
    taken: &'a Mutex<HashSet<String>>,
    account: String,
}

impl<'a> Slot<'a> {
    fn take(taken: &'a Mutex<HashSet<String>>, account: &str) -> Option<Self> {
        taken
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(account.to_owned())
            .then(|| Self {
                taken,
                account: account.to_owned(),
            })
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        self.taken
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.account);
    }
}

impl Supervisor {
    #[must_use]
    pub fn new(
        accounts: Accounts,
        keys: Arc<dyn KeyHolder>,
        clock: Arc<dyn Clock>,
        random: Arc<dyn Random>,
    ) -> Self {
        Self {
            accounts,
            spaces: Mutex::new(HashMap::new()),
            keys,
            clock,
            random,
            logins: Limiter::new(LOGINS_PER_ADDRESS, ADDRESS_WINDOW_MS),
            params: Limiter::new(PARAMS_PER_ADDRESS, ADDRESS_WINDOW_MS),
            devices: Limiter::new(REQUESTS_PER_DEVICE, DEVICE_WINDOW_MS),
            key_supplies: Limiter::new(KEYS_PER_ACCOUNT, DEVICE_WINDOW_MS),
            max_batch_bytes: None,
            requests: AtomicU64::new(0),
            events: Mutex::new(HashMap::new()),
            events_wait: EVENTS_WAIT,
            push: Push::default(),
            ai: None,
            feed_alerts: false,
            jobs: Mutex::new(HashSet::new()),
            files: Mutex::new(HashSet::new()),
        }
    }

    /// The same supervisor telling devices that the accounts' cores run AI
    /// jobs with `ai` (PHASE8-PLAN §2.5, B36): only when they do, with the
    /// operator's key handed to them (`crate::ai`).
    #[must_use]
    pub fn with_ai(mut self, ai: ServerAi) -> Self {
        self.ai = Some(ai);
        self
    }

    /// The same supervisor telling devices that the accounts' cores push the
    /// shared feed's new notices to their phones (`serve --feed`, E1).
    #[must_use]
    pub fn with_feed_alerts(mut self) -> Self {
        self.feed_alerts = true;
        self
    }

    /// The same supervisor with `GET /v1/events` waiting `wait` at most,
    /// for tests.
    #[must_use]
    pub fn with_events_wait(mut self, wait: std::time::Duration) -> Self {
        self.events_wait = wait;
        self
    }

    pub(crate) fn events_of(&self, account: &str) -> tokio::sync::watch::Receiver<u64> {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(account.to_owned())
            .or_insert_with(|| tokio::sync::watch::channel(0).0)
            .subscribe()
    }

    /// Wakes the account's `GET /v1/events` requests: a batch was written
    /// to its space, or its key was handed over or dropped.
    pub fn announce(&self, account: &str) {
        if let Some(sender) = self
            .events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(account)
        {
            sender.send_modify(|count| *count = count.wrapping_add(1));
        }
    }

    /// The same supervisor sending pushes through `provider` too
    /// (`crate::push`).
    #[must_use]
    pub fn with_push_provider(mut self, provider: Arc<dyn Provider>) -> Self {
        self.push = std::mem::take(&mut self.push).with_provider(provider);
        self
    }

    /// The same supervisor with spaces whose batches in parts may take
    /// `bytes` (`Server::with_max_batch_bytes`), for tests.
    #[must_use]
    pub fn with_max_batch_bytes(mut self, bytes: u64) -> Self {
        self.max_batch_bytes = Some(bytes);
        self
    }

    #[must_use]
    pub fn accounts(&self) -> &Accounts {
        &self.accounts
    }

    #[must_use]
    pub fn keys(&self) -> &Arc<dyn KeyHolder> {
        &self.keys
    }

    #[must_use]
    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.clock
    }

    #[must_use]
    pub fn random(&self) -> &Arc<dyn Random> {
        &self.random
    }

    /// Push's providers and delivery state.
    #[must_use]
    pub fn push(&self) -> &Push {
        &self.push
    }

    /// Requests answered so far.
    #[must_use]
    pub fn requests(&self) -> u64 {
        self.requests.load(Ordering::Relaxed)
    }

    /// The server of `account`'s space, opened the first time it is asked
    /// for. Blocks.
    ///
    /// # Errors
    ///
    /// `internal` when the space cannot be opened.
    pub fn space(&self, account: &str) -> Result<Arc<Server>, ApiError> {
        let mut spaces = self
            .spaces
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(server) = spaces.get(account) {
            return Ok(Arc::clone(server));
        }
        let store = Store::open(&space_dir(self.accounts.directory(), account)).map_err(|error| {
            tracing::error!(target: "rhythm_sync::accounts", account, reason = %error, "cannot open an account's space");
            ApiError::internal()
        })?;
        let server = Server::new(store, Arc::clone(&self.clock), Arc::clone(&self.random));
        let server = Arc::new(match self.max_batch_bytes {
            Some(bytes) => server.with_max_batch_bytes(bytes),
            None => server,
        });
        spaces.insert(account.to_owned(), Arc::clone(&server));
        Ok(server)
    }

    /// Whether the account's devices asked the server to forget its key
    /// (`KeySupply::resume`). Blocks.
    pub(crate) fn key_refused(&self, account: &Account) -> Result<bool, ApiError> {
        self.accounts.key_refused(&account.id)
    }

    /// Whether the key of `account` is held now.
    pub(crate) fn key_state(&self, account: &Account) -> KeyState {
        match &account.credentials {
            Some(credentials) if self.keys.holds(&account.id, &credentials.key_commit) => {
                KeyState::Held
            }
            _ => KeyState::Needed,
        }
    }

    /// Drops the keys of accounts turned off or rekeyed since (the operator's
    /// commands run in another process); `serve` runs it every minute.
    /// Returns how many accounts it looked at. Blocks.
    ///
    /// # Errors
    ///
    /// `internal` on a database failure.
    pub fn sweep_keys(&self) -> Result<usize, ApiError> {
        let accounts = self.accounts.list()?;
        for account in &accounts {
            match &account.credentials {
                Some(credentials)
                    if account.disabled_at_ms.is_none()
                        && self.keys.holds(&account.id, &credentials.key_commit) => {}
                _ => self.keys.forget(&account.id),
            }
        }
        Ok(accounts.len())
    }

    /// Drops, in every open space, the parts of batches that can never be
    /// committed (`Store::prune_uploads`); how many. Blocks.
    ///
    /// # Errors
    ///
    /// `internal` on a database failure.
    pub fn prune_uploads(&self, now_ms: i64) -> Result<usize, ApiError> {
        let spaces: Vec<Arc<Server>> = self
            .spaces
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        let mut pruned = 0;
        for server in spaces {
            pruned += server.store().prune_uploads(now_ms)?;
        }
        Ok(pruned)
    }
}

/// Serves account mode on `listener` until `shutdown` resolves, then
/// stops accepting connections and lets requests in flight finish. Each
/// request knows its peer's address, for `X-Forwarded-For`.
///
/// # Errors
///
/// When accepting connections fails.
pub async fn serve(
    listener: tokio::net::TcpListener,
    supervisor: Arc<Supervisor>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let router = axum::Router::new()
        .fallback(dispatch)
        .with_state(supervisor);
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
    .await
}

async fn dispatch(
    RouterState(supervisor): RouterState<Arc<Supervisor>>,
    request: Request<Body>,
) -> Response<Body> {
    handle(&supervisor, request).await
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum AccountRoute {
    Health,
    Params,
    Login,
    Redeem,
    Key,
    KeyForget,
    Password,
    Secrets,
    SecretPut,
    SecretDelete,
    Events,
    Push,
    PushRegister,
    PushUnregister,
    /// A server job for the account's core.
    Core,
    /// A file of the account's course notices, from its core.
    File,
    /// Protocol v1's routes for the account's space.
    Space(Route),
    Unknown,
}

/// A server job's path: `/v1/core/` and a name of lowercase letters,
/// digits, `_`, `-` and `/`.
fn core_path(path: &str) -> bool {
    path.strip_prefix("/v1/core/").is_some_and(|name| {
        !name.is_empty()
            && name.len() <= 64
            && !name.starts_with('/')
            && !name.contains("//")
            && name.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_-/".contains(&byte)
            })
    })
}

/// A file's path: `/v1/files/` and a SHA-256 in lowercase hex.
fn file_path(path: &str) -> bool {
    path.strip_prefix("/v1/files/").is_some_and(|hash| {
        hash.len() == 64
            && hash
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    })
}

impl AccountRoute {
    fn of(method: &Method, path: &str) -> Self {
        match (method, path) {
            (&Method::GET, "/healthz") => Self::Health,
            (&Method::POST, "/v1/login/params") => Self::Params,
            (&Method::POST, "/v1/login") => Self::Login,
            (&Method::POST, "/v1/invites/redeem") => Self::Redeem,
            (&Method::POST, "/v1/key") => Self::Key,
            (&Method::POST, "/v1/key:forget") => Self::KeyForget,
            (&Method::POST, "/v1/account/password") => Self::Password,
            (&Method::GET, "/v1/secrets") => Self::Secrets,
            (&Method::POST, "/v1/secrets") => Self::SecretPut,
            (&Method::POST, "/v1/secrets:delete") => Self::SecretDelete,
            (&Method::GET, "/v1/events") => Self::Events,
            (&Method::GET, "/v1/push") => Self::Push,
            (&Method::POST, "/v1/push/register") => Self::PushRegister,
            (&Method::POST, "/v1/push/unregister") => Self::PushUnregister,
            (&Method::GET | &Method::POST, path) if core_path(path) => Self::Core,
            (&Method::GET, path) if file_path(path) => Self::File,
            _ => match Route::of(method, path) {
                // Devices join by logging in; pairing is one-space mode's.
                Route::Health | Route::Pair | Route::PairingCodes | Route::Unknown => Self::Unknown,
                route => Self::Space(route),
            },
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Health => "healthz",
            Self::Params => "login_params",
            Self::Login => "login",
            Self::Redeem => "invites_redeem",
            Self::Key => "key",
            Self::KeyForget => "key_forget",
            Self::Password => "account_password",
            Self::Secrets => "secrets",
            Self::SecretPut => "secret_put",
            Self::SecretDelete => "secret_delete",
            Self::Events => "events",
            Self::Push => "push",
            Self::PushRegister => "push_register",
            Self::PushUnregister => "push_unregister",
            Self::Core => "core",
            Self::File => "file",
            Self::Space(route) => route.label(),
            Self::Unknown => "-",
        }
    }
}

/// Who a request was for, as its log line names them.
#[derive(Default)]
struct Caller {
    account: Option<String>,
    device: Option<String>,
}

/// Answers one request.
pub async fn handle(supervisor: &Arc<Supervisor>, request: Request<Body>) -> Response<Body> {
    let started = Instant::now();
    supervisor.requests.fetch_add(1, Ordering::Relaxed);
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0);
    let (parts, body) = request.into_parts();
    let route = AccountRoute::of(&parts.method, parts.uri.path());
    let label = route.label();
    let mut caller = Caller::default();
    let response = match respond(
        supervisor,
        route,
        peer,
        (&parts.method, parts.uri.path()),
        &parts.headers,
        parts.uri.query(),
        body,
        &mut caller,
    )
    .await
    {
        Ok(response) => response,
        Err(error) => error.into_response(),
    };
    tracing::info!(
        target: "rhythm_sync::http",
        route = label,
        status = response.status().as_u16(),
        account = caller.account.as_deref().unwrap_or("-"),
        device = caller.device.as_deref().unwrap_or("-"),
        duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        "request"
    );
    response
}

/// Runs `job` with the time now on a blocking thread: the files block.
pub(crate) async fn blocking<T: Send + 'static>(
    supervisor: &Arc<Supervisor>,
    job: impl FnOnce(&Supervisor, i64) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    let supervisor = Arc::clone(supervisor);
    tokio::task::spawn_blocking(move || {
        let now_ms = supervisor.clock.now_ms();
        job(&supervisor, now_ms)
    })
    .await
    .unwrap_or_else(|_| {
        tracing::error!(target: "rhythm_sync::http", "a request's work panicked");
        Err(ApiError::internal())
    })
}

/// Reads a JSON body of at most `limit` bytes as `T`. A body that does
/// not read is refused with `what` alone: a parser's message could quote
/// the body.
async fn read_json<T: DeserializeOwned>(
    headers: &HeaderMap,
    body: Body,
    limit: usize,
    what: &str,
) -> Result<T, ApiError> {
    let bytes = read_body(headers, body, limit).await?;
    serde_json::from_slice(&bytes).map_err(|_| ApiError::invalid(format!("the body is not {what}")))
}

fn rate_limited(ms: i64) -> ApiError {
    ApiError::new(ErrorCode::RateLimited, "too many requests; try again later").retry_after(ms)
}

fn invalid(error: &rhythm_device_sync::Error) -> ApiError {
    ApiError::invalid(error.to_string())
}

#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
async fn respond(
    supervisor: &Arc<Supervisor>,
    route: AccountRoute,
    peer: Option<SocketAddr>,
    (method, path): (&Method, &str),
    headers: &HeaderMap,
    query: Option<&str>,
    body: Body,
    caller: &mut Caller,
) -> Result<Response<Body>, ApiError> {
    match route {
        AccountRoute::Health => {
            return Ok(json_response(200, &serde_json::json!({"status": "ok"})));
        }
        AccountRoute::Unknown => {
            return Err(ApiError::new(
                ErrorCode::NotFound,
                "no route matches this request",
            ));
        }
        AccountRoute::Params => {
            let address = client_ip(peer, headers);
            supervisor
                .params
                .admit(&address, supervisor.clock.now_ms())
                .map_err(rate_limited)?;
            let request: LoginParamsRequest = read_json(
                headers,
                body,
                MAX_ACCOUNT_BODY_BYTES,
                "a login parameters request",
            )
            .await?;
            let name = account::account_name(&request.name).map_err(|error| invalid(&error))?;
            let params = blocking(supervisor, move |supervisor, _| {
                supervisor.accounts.params(&name)
            })
            .await?;
            return Ok(json_response(200, &params));
        }
        AccountRoute::Login => {
            let address = client_ip(peer, headers);
            supervisor
                .logins
                .admit(&address, supervisor.clock.now_ms())
                .map_err(rate_limited)?;
            let request: LoginRequest =
                read_json(headers, body, MAX_ACCOUNT_BODY_BYTES, "a login request").await?;
            let logged_in = login(supervisor, request, caller).await?;
            return Ok(json_response(200, &logged_in));
        }
        AccountRoute::Redeem => {
            let address = client_ip(peer, headers);
            supervisor
                .logins
                .admit(&address, supervisor.clock.now_ms())
                .map_err(rate_limited)?;
            let request: RedeemRequest =
                read_json(headers, body, MAX_ACCOUNT_BODY_BYTES, "an invitation").await?;
            let logged_in = redeem(supervisor, request, caller).await?;
            return Ok(json_response(200, &logged_in));
        }
        _ => {}
    }
    let token =
        bearer(headers).ok_or_else(|| ApiError::new(ErrorCode::Unauthorized, "no device token"))?;
    let (account, device, space) = blocking(supervisor, move |supervisor, now_ms| {
        let (account, device) = supervisor.accounts.device_of(&token)?;
        if account.disabled_at_ms.is_some() {
            supervisor.keys.forget(&account.id);
            return Err(ApiError::new(
                ErrorCode::AccountDisabled,
                "the account is turned off",
            ));
        }
        let space = supervisor.space(&account.id)?;
        // The space checks the token again, and whether its device was
        // revoked there.
        if space.store().authenticate(&token, now_ms)? != device {
            tracing::error!(target: "rhythm_sync::accounts", account = %account.id, "a token's device differs between the index and the space");
            return Err(ApiError::internal());
        }
        Ok((account, device, space))
    })
    .await?;
    caller.account = Some(account.id.clone());
    caller.device = Some(device.clone());
    supervisor
        .devices
        .admit(&device, supervisor.clock.now_ms())
        .map_err(rate_limited)?;
    match route {
        AccountRoute::Space(route) => {
            space_route(
                supervisor, &account, &space, route, device, headers, query, body,
            )
            .await
        }
        AccountRoute::Core | AccountRoute::File => {
            let file = route == AccountRoute::File;
            let slots = if file {
                &supervisor.files
            } else {
                &supervisor.jobs
            };
            let Some(_slot) = Slot::take(slots, &account.id) else {
                return Err(ApiError::new(
                    ErrorCode::Busy,
                    "the account's core runs another job; try again once it ends",
                ));
            };
            let body = read_body(headers, body, MAX_JOB_BODY_BYTES).await?.to_vec();
            let job = CoreJob {
                method: if method == Method::POST {
                    LinkMethod::Post
                } else {
                    LinkMethod::Get
                },
                path: query.map_or_else(|| path.to_owned(), |query| format!("{path}?{query}")),
                device: device.clone(),
                body,
            };
            let unavailable = || {
                ApiError::new(
                    ErrorCode::Unavailable,
                    "the account's core cannot run it now; try again later",
                )
            };
            let answer = tokio::time::timeout(JOB_DEADLINE, supervisor.keys.job(&account.id, job))
                .await
                .map_err(|_| unavailable())?
                .map_err(|_| unavailable())?;
            let content_type = answer
                .content_type
                .as_deref()
                .and_then(|value| HeaderValue::from_str(value).ok())
                .unwrap_or_else(|| HeaderValue::from_static("application/json"));
            Response::builder()
                .status(answer.status)
                .header(header::CONTENT_TYPE, content_type)
                .header(header::CACHE_CONTROL, "no-store")
                .body(Body::from(answer.body))
                .map_err(|_| ApiError::internal())
        }
        AccountRoute::Events => {
            let query = EventsQuery::from_query_string(query.unwrap_or(""))
                .map_err(|error| invalid(&error))?;
            let answer = events(supervisor, &account, &space, query.after).await?;
            Ok(json_response(200, &answer))
        }
        AccountRoute::Key => {
            supervisor
                .key_supplies
                .admit(&account.id, supervisor.clock.now_ms())
                .map_err(rate_limited)?;
            let supply: KeySupply =
                read_json(headers, body, MAX_ACCOUNT_BODY_BYTES, "a key").await?;
            let mismatch =
                || ApiError::new(ErrorCode::KeyMismatch, "the key is not this account's key");
            let id = account.id.clone();
            let resume = supply.resume;
            let refused = blocking(supervisor, move |supervisor, _| {
                if resume {
                    supervisor.accounts.allow_key(&id)?;
                    return Ok(false);
                }
                supervisor.accounts.key_refused(&id)
            })
            .await?;
            if refused {
                return Err(ApiError::new(
                    ErrorCode::KeyForgotten,
                    "the account's devices asked the server to forget its key",
                ));
            }
            let commit = account
                .credentials
                .as_ref()
                .map(|credentials| credentials.key_commit)
                .ok_or_else(mismatch)?;
            if !same_bytes(supply.key.commit().bytes(), commit.bytes()) {
                return Err(mismatch());
            }
            let id = account.id.clone();
            blocking(supervisor, move |supervisor, _| {
                supervisor
                    .keys
                    .hand_over(&id, &commit, supply.key)
                    .map_err(|_| {
                        ApiError::new(
                            ErrorCode::Unavailable,
                            "the account's core cannot take the key now; try again later",
                        )
                    })?;
                supervisor.key_supplied(&id);
                Ok(())
            })
            .await?;
            supervisor.announce(&account.id);
            tracing::info!(target: "rhythm_sync::accounts", account = %account.id, device = %device, "key supplied");
            Ok(json_response(
                200,
                &KeyAnswer {
                    key: KeyState::Held,
                },
            ))
        }
        AccountRoute::KeyForget => {
            let id = account.id.clone();
            blocking(supervisor, move |supervisor, now_ms| {
                // For the whole account: no device supplies the key again
                // until one sends it with `resume` (열쇠 보내기).
                supervisor.accounts.refuse_key(&id, now_ms)?;
                supervisor.keys.forget(&id);
                supervisor.key_forgotten(&id);
                Ok(())
            })
            .await?;
            supervisor.announce(&account.id);
            tracing::info!(target: "rhythm_sync::accounts", account = %account.id, device = %device, "key forgotten");
            Ok(json_response(
                200,
                &KeyAnswer {
                    key: KeyState::Needed,
                },
            ))
        }
        AccountRoute::Password => {
            let change: PasswordChange =
                read_json(headers, body, MAX_ACCOUNT_BODY_BYTES, "a password change").await?;
            if !change.kdf.is_current() {
                return Err(ApiError::invalid(
                    "the key derivation is not the current one",
                ));
            }
            let id = account.id.clone();
            let params = blocking(supervisor, move |supervisor, now_ms| {
                supervisor.accounts.change_password(&id, &change, now_ms)?;
                Ok(wire::LoginParams {
                    salt: change.salt,
                    kdf: change.kdf,
                })
            })
            .await?;
            tracing::info!(target: "rhythm_sync::accounts", account = %account.id, device = %device, "password changed");
            Ok(json_response(200, &params))
        }
        AccountRoute::Secrets => {
            let id = account.id.clone();
            let secrets = blocking(supervisor, move |supervisor, _| {
                supervisor.accounts.secrets(&id)
            })
            .await?;
            Ok(json_response(200, &SecretList { secrets }))
        }
        AccountRoute::SecretPut => {
            let put: SecretPut =
                read_json(headers, body, MAX_SECRET_BODY_BYTES, "a secret").await?;
            let name = account::secret_name(&put.name).map_err(|error| invalid(&error))?;
            let id = account.id.clone();
            let info = blocking(supervisor, move |supervisor, now_ms| {
                let info = supervisor
                    .accounts
                    .put_secret(&id, &name, &put.ciphertext, now_ms)?;
                supervisor.keys.secret_changed(&id, &name);
                Ok(info)
            })
            .await?;
            tracing::info!(target: "rhythm_sync::accounts", account = %account.id, device = %device, "secret kept");
            Ok(json_response(200, &info))
        }
        AccountRoute::SecretDelete => {
            let named: SecretName =
                read_json(headers, body, MAX_ACCOUNT_BODY_BYTES, "a secret's name").await?;
            let name = account::secret_name(&named.name).map_err(|error| invalid(&error))?;
            let id = account.id.clone();
            let deleted = blocking(supervisor, move |supervisor, _| {
                let deleted = supervisor.accounts.delete_secret(&id, &name)?;
                supervisor.keys.secret_changed(&id, &name);
                Ok(deleted)
            })
            .await?;
            if deleted {
                tracing::info!(target: "rhythm_sync::accounts", account = %account.id, device = %device, "secret removed");
            }
            Ok(json_response(200, &SecretDeleted { deleted }))
        }
        AccountRoute::Push => {
            let state = blocking(supervisor, move |supervisor, _| {
                supervisor.push_state(&device)
            })
            .await?;
            Ok(json_response(200, &state))
        }
        AccountRoute::PushRegister => {
            let request: PushRegister =
                read_json(headers, body, MAX_PUSH_BODY_BYTES, "a push registration").await?;
            let id = account.id.clone();
            let state = blocking(supervisor, move |supervisor, now_ms| {
                supervisor.push_register(&id, &device, request, now_ms)
            })
            .await?;
            Ok(json_response(200, &state))
        }
        AccountRoute::PushUnregister => {
            let id = account.id.clone();
            let removed = blocking(supervisor, move |supervisor, now_ms| {
                supervisor.push_unregister(&id, &device, now_ms)
            })
            .await?;
            Ok(json_response(200, &PushUnregistered { removed }))
        }
        AccountRoute::Health
        | AccountRoute::Params
        | AccountRoute::Login
        | AccountRoute::Redeem
        | AccountRoute::Unknown => Err(ApiError::internal()),
    }
}

/// A device's name and platform as a login or an invitation gives them.
/// No device may claim to be an account's core.
fn device_fields(name: &str, platform: &str) -> Result<(String, String), ApiError> {
    let name = wire::device_name(name).map_err(|error| invalid(&error))?;
    let platform = account::platform(platform).map_err(|error| invalid(&error))?;
    if platform == CORE_PLATFORM {
        return Err(ApiError::invalid("that platform is the server's own"));
    }
    Ok((name, platform))
}

/// Protocol v1's `route` for `device` of `account` on its space, for a
/// device over HTTP and for the account's core over its link: the status
/// carries whether the key is held, and a written batch wakes the account's
/// `GET /v1/events`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn space_route(
    supervisor: &Arc<Supervisor>,
    account: &Account,
    space: &Arc<Server>,
    route: Route,
    device: String,
    headers: &HeaderMap,
    query: Option<&str>,
    body: Body,
) -> Result<Response<Body>, ApiError> {
    if route == Route::Status {
        let space = Arc::clone(space);
        let account = account.clone();
        let answer = blocking(supervisor, move |supervisor, now_ms| {
            Ok(AccountStatus {
                status: space.store().space()?.status(now_ms),
                key: supervisor.key_state(&account),
                ai: supervisor.ai.clone(),
                key_forgotten: supervisor.key_refused(&account)?,
                feed_alerts: supervisor.feed_alerts,
            })
        })
        .await?;
        return Ok(json_response(200, &answer));
    }
    let writes = matches!(route, Route::Batches | Route::BatchCommit);
    let response = protocol::device_route(space, route, device, headers, query, body).await?;
    if writes && response.status().is_success() {
        supervisor.announce(&account.id);
    }
    Ok(response)
}

/// `GET /v1/events`: the head and the key's state, at once when the head
/// is not `after`, else when the account's events move or after
/// [`EVENTS_WAIT`]. Holds no lock while it waits.
async fn events(
    supervisor: &Arc<Supervisor>,
    account: &Account,
    space: &Arc<Server>,
    after: u64,
) -> Result<Events, ApiError> {
    let deadline = tokio::time::Instant::now() + supervisor.events_wait;
    // Listening before reading, so a batch between the read and the wait
    // still wakes it.
    let mut moved = supervisor.events_of(&account.id);
    let read = || {
        let space = Arc::clone(space);
        let account = account.clone();
        blocking(supervisor, move |supervisor, _| {
            Ok(Events {
                head: space.store().space()?.head,
                key: supervisor.key_state(&account),
                key_forgotten: supervisor.key_refused(&account)?,
            })
        })
    };
    let now = read().await?;
    if now.head != after {
        return Ok(now);
    }
    tokio::select! {
        changed = moved.changed() => {
            if changed.is_err() {
                tokio::time::sleep_until(deadline).await;
            }
        }
        () = tokio::time::sleep_until(deadline) => {}
    }
    read().await
}

/// Adds the device that logged in to `account`'s space and the index, and
/// words the answer.
fn admit_device(
    supervisor: &Supervisor,
    account: &Account,
    device_name: &str,
    platform: &str,
    now_ms: i64,
) -> Result<LoggedIn, ApiError> {
    let credentials = account.credentials.clone().ok_or_else(ApiError::internal)?;
    let space = supervisor.space(&account.id)?;
    let device = space
        .store()
        .add_device(device_name, now_ms, supervisor.random.as_ref())?;
    if let Err(error) =
        supervisor
            .accounts
            .index_device(&account.id, &device.id, &device.token, platform, now_ms)
    {
        let _ = space.store().revoke(&device.id, None, now_ms);
        return Err(error);
    }
    Ok(LoggedIn {
        account: account.id.clone(),
        name: account.name.clone(),
        device_id: device.id,
        token: device.token,
        space: device.space,
        epoch: device.epoch,
        wrapped_key: credentials.wrapped_key,
        key_commit: credentials.key_commit,
        key_version: credentials.key_version,
    })
}

async fn login(
    supervisor: &Arc<Supervisor>,
    request: LoginRequest,
    caller: &mut Caller,
) -> Result<LoggedIn, ApiError> {
    let name = account::account_name(&request.name).map_err(|error| invalid(&error))?;
    let (device_name, platform) = device_fields(&request.device_name, &request.platform)?;
    let auth: AuthKey = request.auth;
    let logged_in = blocking(supervisor, move |supervisor, now_ms| {
        let account = supervisor.accounts.login(&name, &auth, now_ms)?;
        admit_device(supervisor, &account, &device_name, &platform, now_ms)
    })
    .await?;
    caller.account = Some(logged_in.account.clone());
    caller.device = Some(logged_in.device_id.clone());
    supervisor.keys.account_changed(&logged_in.account);
    tracing::info!(target: "rhythm_sync::accounts", account = %logged_in.account, device = %logged_in.device_id, "logged in");
    Ok(logged_in)
}

async fn redeem(
    supervisor: &Arc<Supervisor>,
    request: RedeemRequest,
    caller: &mut Caller,
) -> Result<LoggedIn, ApiError> {
    let name = account::account_name(&request.name).map_err(|error| invalid(&error))?;
    let (device_name, platform) = device_fields(&request.device_name, &request.platform)?;
    if !request.kdf.is_current() {
        return Err(ApiError::invalid(
            "the key derivation is not the current one",
        ));
    }
    let (logged_in, key_changed, dropped) = blocking(supervisor, move |supervisor, now_ms| {
        let redeemed = supervisor.accounts.redeem(
            &Redemption {
                name: &name,
                code: &request.code,
                salt: request.salt,
                kdf: request.kdf,
                auth: &request.auth,
                wrapped_key: &request.wrapped_key,
                key_commit: request.key_commit,
            },
            now_ms,
        )?;
        let account = redeemed.account;
        if redeemed.key_changed {
            supervisor.keys.forget(&account.id);
        }
        let logged_in = admit_device(supervisor, &account, &device_name, &platform, now_ms)?;
        let mut dropped = 0;
        if redeemed.key_changed {
            // Every other device of the space: those the index dropped, and
            // any it never held (a space adopted from one-space mode). The
            // account's core stays: it is the server's, and forgot the key.
            let core = supervisor.accounts.core_device(&account.id)?;
            let space = supervisor.space(&account.id)?;
            for device in space.store().devices(None)? {
                if device.id != logged_in.device_id
                    && Some(&device.id) != core.as_ref()
                    && device.revoked_at_ms.is_none()
                {
                    space.store().revoke(&device.id, None, now_ms)?;
                    dropped += 1;
                }
            }
        }
        Ok((logged_in, redeemed.key_changed, dropped))
    })
    .await?;
    caller.account = Some(logged_in.account.clone());
    caller.device = Some(logged_in.device_id.clone());
    if key_changed {
        supervisor.announce(&logged_in.account);
    }
    supervisor.keys.account_changed(&logged_in.account);
    tracing::info!(
        target: "rhythm_sync::accounts",
        account = %logged_in.account,
        device = %logged_in.device_id,
        key_changed,
        devices_dropped = dropped,
        "invitation redeemed"
    );
    Ok(logged_in)
}
