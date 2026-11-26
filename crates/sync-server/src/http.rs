//! Protocol v1 over HTTP (PHASE5-PLAN §2.6; docs/SYNC.md "Protocol v1").
//!
//! One function, [`handle`], answers every request: route → (except
//! `/healthz` and `/v1/pair`) the device token → the body, read only after
//! the token → the store, on a blocking thread. Every failure is an answer
//! `{code, message}`; nothing panics.
//!
//! Log lines carry route labels, statuses, device ids, revs, counts and
//! durations only. Paths, query strings, headers, bodies, device names,
//! record keys, tokens and pairing codes are never logged.

use std::future::Future;
use std::io;
use std::ops::ControlFlow;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::State as RouterState;
use axum::http::{HeaderMap, HeaderValue, Method, Request, Response, header};
use bytes::Bytes;
use http_body::Frame;
use http_body_util::{BodyExt as _, LengthLimitError, Limited};
use rhythm_device_sync::wire::{
    self, BatchAccepted, BatchCommit, BatchPart, BatchRequest, ChangesQuery, DeviceList, ErrorCode,
    NewPairingCode, PairRequest, Paired, PartAccepted, ServerBackup, is_uuid,
};
use rhythm_device_sync::{
    Body as RecordBody, Error as RecordError, Record, RecordKey, RecordType, State,
};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use tokio::sync::{mpsc, oneshot};

use crate::error::{ApiError, no_store, status_code};
use crate::maintenance;
use crate::store::{Store, end_line};
use crate::system::{Clock, Random};

/// The largest `POST /v1/pair` body.
pub const MAX_PAIR_BYTES: usize = 4 * 1024;
/// The largest `POST /v1/batches/commit` body.
pub const MAX_COMMIT_BYTES: usize = 4 * 1024;
/// A change stream is sent in chunks of about this size.
const CHUNK_BYTES: usize = 64 * 1024;
/// Chunks a change stream may run ahead of the connection.
const CHUNKS_AHEAD: usize = 8;
/// A device that takes no chunk for this long loses its change stream, so a
/// stalled connection does not hold a read snapshot open.
const CHUNK_DEADLINE: Duration = Duration::from_secs(60);
/// A request body that brings nothing for this long is not waited for (503
/// `unavailable`), as a change stream's `CHUNK_DEADLINE` and the app's
/// own stall timeout: a device gone mid-upload does not hold its request,
/// and up to 32 MiB of it, open.
pub const BODY_STALL_DEADLINE: Duration = Duration::from_secs(60);
/// The longest a request body may take in all (503 `unavailable` past it):
/// 32 MiB in 15 minutes is about 300 kbit/s. Whatever a proxy in front
/// does, the server bounds how long a request stays between its token check
/// and its write.
pub const BODY_DEADLINE: Duration = Duration::from_secs(15 * 60);

/// Everything a request needs; shared by all connections.
#[derive(Debug)]
pub struct Server {
    store: Store,
    clock: Arc<dyn Clock>,
    random: Arc<dyn Random>,
    requests: AtomicU64,
    /// The last backup `POST /v1/backups` made in this process, while it
    /// still holds the records as they are.
    upload_backup: std::sync::Mutex<Option<ServerBackup>>,
    /// The most the parts of one batch may take together, in request bytes.
    max_batch_bytes: u64,
}

impl Server {
    #[must_use]
    pub fn new(store: Store, clock: Arc<dyn Clock>, random: Arc<dyn Random>) -> Self {
        Self {
            store,
            clock,
            random,
            requests: AtomicU64::new(0),
            upload_backup: std::sync::Mutex::new(None),
            max_batch_bytes: u64::try_from(wire::MAX_BATCH_BYTES).unwrap_or(u64::MAX),
        }
    }

    /// The same server with another limit on what the parts of one batch
    /// may take together ([`wire::MAX_BATCH_BYTES`] by default), and so on
    /// what the space's unfinished batches may ([`SPACE_UPLOAD_BATCHES`]
    /// times it), so a test can reach them with a few records.
    ///
    /// [`SPACE_UPLOAD_BATCHES`]: crate::store::SPACE_UPLOAD_BATCHES
    #[must_use]
    pub fn with_max_batch_bytes(mut self, bytes: u64) -> Self {
        self.max_batch_bytes = bytes;
        self
    }

    #[must_use]
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// Requests answered so far.
    #[must_use]
    pub fn requests(&self) -> u64 {
        self.requests.load(Ordering::Relaxed)
    }

    /// `POST /v1/backups`: a backup of the records as they are now in the
    /// backups folder (`pre-upload-…`), before a device pushes a restored
    /// backup over them (PHASE5-PLAN §2.8, I4). When nothing was written
    /// since the last one this process made (the same epoch and head), that
    /// one holds them already: it is answered again and nothing is written,
    /// so asking twice costs nothing. A device revoked since its token was
    /// checked is refused first (401 `revoked`).
    fn pre_upload_backup(&self, device_id: &str, now_ms: i64) -> Result<ServerBackup, ApiError> {
        let mut last = self
            .upload_backup
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.store.admit_device(device_id)?;
        let space = self.store.space()?;
        if let Some(made) = last
            .as_ref()
            .filter(|made| made.epoch == space.epoch && made.head == space.head)
        {
            return Ok(made.clone());
        }
        let directory = self
            .store
            .path()
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."));
        let (_, summary) = maintenance::pre_upload_backup(directory, now_ms).map_err(|error| {
            tracing::error!(
                target: "rhythm_sync::backup",
                reason = error.label(),
                "pre-upload backup failed"
            );
            ApiError::internal()
        })?;
        let made = ServerBackup {
            epoch: summary.epoch,
            head: summary.head,
        };
        *last = Some(made.clone());
        Ok(made)
    }
}

/// Serves requests on `listener` until `shutdown` resolves, then stops
/// accepting connections and lets requests in flight finish.
///
/// # Errors
///
/// When accepting connections fails.
pub async fn serve(
    listener: tokio::net::TcpListener,
    server: Arc<Server>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let router = axum::Router::new().fallback(dispatch).with_state(server);
    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown)
        .await
}

async fn dispatch(
    RouterState(server): RouterState<Arc<Server>>,
    request: Request<Body>,
) -> Response<Body> {
    handle(&server, request).await
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Route {
    Health,
    Pair,
    Status,
    Changes,
    Batches,
    BatchParts,
    BatchCommit,
    PairingCodes,
    Devices,
    Revoke(String),
    Backups,
    Unknown,
}

impl Route {
    pub(crate) fn of(method: &Method, path: &str) -> Self {
        match (method, path) {
            (&Method::GET, "/healthz") => Self::Health,
            (&Method::POST, "/v1/pair") => Self::Pair,
            (&Method::GET, "/v1/status") => Self::Status,
            (&Method::GET, "/v1/changes") => Self::Changes,
            (&Method::POST, "/v1/batches") => Self::Batches,
            (&Method::POST, "/v1/batches/parts") => Self::BatchParts,
            (&Method::POST, "/v1/batches/commit") => Self::BatchCommit,
            (&Method::POST, "/v1/pairing-codes") => Self::PairingCodes,
            (&Method::GET, "/v1/devices") => Self::Devices,
            (&Method::POST, "/v1/backups") => Self::Backups,
            (&Method::POST, path) => path
                .strip_prefix("/v1/devices/")
                .and_then(|rest| rest.strip_suffix(":revoke"))
                .filter(|id| is_uuid(id))
                .map_or(Self::Unknown, |id| Self::Revoke(id.to_owned())),
            _ => Self::Unknown,
        }
    }

    /// The route's name in logs.
    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::Health => "healthz",
            Self::Pair => "pair",
            Self::Status => "status",
            Self::Changes => "changes",
            Self::Batches => "batches",
            Self::BatchParts => "batch_parts",
            Self::BatchCommit => "batch_commit",
            Self::PairingCodes => "pairing_codes",
            Self::Devices => "devices",
            Self::Revoke(_) => "revoke",
            Self::Backups => "backups",
            Self::Unknown => "-",
        }
    }
}

/// Answers one request.
pub async fn handle(server: &Arc<Server>, request: Request<Body>) -> Response<Body> {
    let started = Instant::now();
    server.requests.fetch_add(1, Ordering::Relaxed);
    let (parts, body) = request.into_parts();
    let route = Route::of(&parts.method, parts.uri.path());
    let label = route.label();
    let mut device = None;
    let response = match respond(
        server,
        route,
        &parts.headers,
        parts.uri.query(),
        body,
        &mut device,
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
        device = device.as_deref().unwrap_or("-"),
        duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        "request"
    );
    response
}

async fn respond(
    server: &Arc<Server>,
    route: Route,
    headers: &HeaderMap,
    query: Option<&str>,
    body: Body,
    device: &mut Option<String>,
) -> Result<Response<Body>, ApiError> {
    match route {
        Route::Health => return Ok(json_response(200, &serde_json::json!({"status": "ok"}))),
        Route::Unknown => {
            return Err(ApiError::new(
                ErrorCode::NotFound,
                "no route matches this request",
            ));
        }
        Route::Pair => return pair(server, headers, body, device).await,
        _ => {}
    }
    let token =
        bearer(headers).ok_or_else(|| ApiError::new(ErrorCode::Unauthorized, "no device token"))?;
    let device_id = blocking(server, move |server, now_ms| {
        server.store.authenticate(&token, now_ms)
    })
    .await?;
    *device = Some(device_id.clone());
    match route {
        Route::Status => {
            let status = blocking(server, |server, now_ms| {
                Ok(server.store.space()?.status(now_ms))
            })
            .await?;
            Ok(json_response(200, &status))
        }
        other => device_route(server, other, device_id, headers, query, body).await,
    }
}

/// Answers a route of protocol v1 for `device_id`, whose token was
/// checked, on `server`'s space: what a one-space server and an account's
/// space serve alike (`accounts::http`).
pub(crate) async fn device_route(
    server: &Arc<Server>,
    route: Route,
    device_id: String,
    headers: &HeaderMap,
    query: Option<&str>,
    body: Body,
) -> Result<Response<Body>, ApiError> {
    let device = Some(device_id.clone());
    match route {
        Route::Changes => changes(server, device_id, query).await,
        Route::Batches => batches(server, device_id, headers, body).await,
        Route::BatchParts => batch_part(server, device_id, headers, body).await,
        Route::BatchCommit => batch_commit(server, device_id, headers, body).await,
        Route::PairingCodes => {
            let (code, expires_at_ms) = blocking(server, move |server, now_ms| {
                server
                    .store
                    .new_pairing_code(Some(&device_id), now_ms, server.random.as_ref())
            })
            .await?;
            tracing::info!(
                target: "rhythm_sync::pairing",
                device = device.as_deref().unwrap_or("-"),
                "pairing code made"
            );
            Ok(json_response(
                200,
                &NewPairingCode {
                    code,
                    expires_at_ms,
                },
            ))
        }
        Route::Devices => {
            let devices = blocking(server, move |server, _| {
                server.store.devices(Some(&device_id))
            })
            .await?;
            Ok(json_response(200, &DeviceList { devices }))
        }
        Route::Revoke(target) => {
            let revoked = blocking(server, move |server, now_ms| {
                server.store.revoke(&target, Some(&device_id), now_ms)
            })
            .await?;
            tracing::info!(
                target: "rhythm_sync::pairing",
                device = device.as_deref().unwrap_or("-"),
                revoked = %revoked.id,
                "device revoked"
            );
            Ok(json_response(200, &revoked))
        }
        Route::Backups => {
            let made = blocking(server, move |server, now_ms| {
                server.pre_upload_backup(&device_id, now_ms)
            })
            .await?;
            tracing::info!(
                target: "rhythm_sync::backup",
                device = device.as_deref().unwrap_or("-"),
                head = made.head,
                "pre-upload backup ready"
            );
            Ok(json_response(200, &made))
        }
        Route::Health | Route::Pair | Route::Status | Route::Unknown => Err(ApiError::internal()),
    }
}

async fn pair(
    server: &Arc<Server>,
    headers: &HeaderMap,
    body: Body,
    device: &mut Option<String>,
) -> Result<Response<Body>, ApiError> {
    let bytes = read_body(headers, body, MAX_PAIR_BYTES).await?;
    let request: PairRequest = serde_json::from_slice(&bytes)
        .map_err(|_| ApiError::invalid("the body is not a pairing request with a valid code"))?;
    let paired = blocking(server, move |server, now_ms| {
        server
            .store
            .pair(&request.code, &request.name, now_ms, server.random.as_ref())
    })
    .await?;
    tracing::info!(target: "rhythm_sync::pairing", device = %paired.id, "device paired");
    *device = Some(paired.id.clone());
    Ok(json_response(
        200,
        &Paired {
            device_id: paired.id,
            token: paired.token,
            space: paired.space,
            epoch: paired.epoch,
        },
    ))
}

async fn batches(
    server: &Arc<Server>,
    device_id: String,
    headers: &HeaderMap,
    body: Body,
) -> Result<Response<Body>, ApiError> {
    let bytes = read_body(headers, body, wire::MAX_REQUEST_BYTES).await?;
    let written = blocking(server, move |server, now_ms| {
        let batch = parse_batch(&bytes)?;
        let written = server.store.write_batch(&device_id, &batch, now_ms)?;
        tracing::info!(
            target: "rhythm_sync::batch",
            device = %device_id,
            rev = written.rev,
            records = batch.records.len(),
            replayed = written.replayed,
            "batch accepted"
        );
        Ok(written)
    })
    .await?;
    Ok(json_response(200, &BatchAccepted { rev: written.rev }))
}

/// `POST /v1/batches/parts`: one part of a batch too large for one request,
/// kept aside until its commit.
async fn batch_part(
    server: &Arc<Server>,
    device_id: String,
    headers: &HeaderMap,
    body: Body,
) -> Result<Response<Body>, ApiError> {
    let bytes = read_body(headers, body, wire::MAX_REQUEST_BYTES).await?;
    let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    let written = blocking(server, move |server, now_ms| {
        let part = parse_part(&bytes)?;
        let written =
            server
                .store
                .write_part(&device_id, &part, size, server.max_batch_bytes, now_ms)?;
        tracing::info!(
            target: "rhythm_sync::batch",
            device = %device_id,
            part = part.part,
            parts = part.parts,
            records = part.records.len(),
            received = written.received,
            replayed = written.replayed,
            "batch part accepted"
        );
        Ok(written)
    })
    .await?;
    Ok(json_response(
        200,
        &PartAccepted {
            received: written.received,
        },
    ))
}

/// `POST /v1/batches/commit`: writes a batch whose parts the server holds.
async fn batch_commit(
    server: &Arc<Server>,
    device_id: String,
    headers: &HeaderMap,
    body: Body,
) -> Result<Response<Body>, ApiError> {
    let bytes = read_body(headers, body, MAX_COMMIT_BYTES).await?;
    let commit: BatchCommit = serde_json::from_slice(&bytes)
        .map_err(|_| ApiError::invalid("the body is not a batch commit"))?;
    commit
        .validate()
        .map_err(|error| ApiError::invalid(error.to_string()))?;
    let written = blocking(server, move |server, now_ms| {
        let written = server.store.commit_batch(&device_id, &commit, now_ms)?;
        tracing::info!(
            target: "rhythm_sync::batch",
            device = %device_id,
            rev = written.rev,
            records = commit.records,
            parts = commit.parts,
            replayed = written.replayed,
            "batch accepted"
        );
        Ok(written)
    })
    .await?;
    Ok(json_response(200, &BatchAccepted { rev: written.rev }))
}

/// `BatchRequest` as it arrives, record bodies still text: an oversized body
/// is then told apart (413) from a malformed one (400). The fields are
/// `BatchRequest`'s (crates/device-sync golden `batch.json`).
#[derive(Deserialize)]
struct RawBatch<'a> {
    batch_id: String,
    base: u64,
    epoch: String,
    schema: u32,
    #[serde(borrow)]
    records: Vec<RawRecord<'a>>,
}

/// `BatchPart` as it arrives, as [`RawBatch`] (golden `batch-part.json`).
#[derive(Deserialize)]
struct RawPart<'a> {
    batch_id: String,
    base: u64,
    epoch: String,
    schema: u32,
    part: u32,
    parts: u32,
    #[serde(borrow)]
    records: Vec<RawRecord<'a>>,
}

#[derive(Deserialize)]
struct RawRecord<'a> {
    #[serde(rename = "type")]
    kind: String,
    key: String,
    deleted: bool,
    #[serde(default, borrow)]
    body: Option<&'a RawValue>,
}

/// Reads and checks a `POST /v1/batches` body.
///
/// # Errors
///
/// 413 `too_large` for a record body over the record limit, 400
/// `invalid_request` for anything else wrong.
pub fn parse_batch(bytes: &[u8]) -> Result<BatchRequest, ApiError> {
    let raw: RawBatch<'_> =
        serde_json::from_slice(bytes).map_err(|_| ApiError::invalid("the body is not a batch"))?;
    let batch = BatchRequest {
        batch_id: raw.batch_id,
        base: raw.base,
        epoch: raw.epoch,
        schema: raw.schema,
        records: records_of(raw.records)?,
    };
    batch
        .validate()
        .map_err(|error| ApiError::invalid(error.to_string()))?;
    Ok(batch)
}

/// Reads and checks a `POST /v1/batches/parts` body.
///
/// # Errors
///
/// As [`parse_batch`].
pub fn parse_part(bytes: &[u8]) -> Result<BatchPart, ApiError> {
    let raw: RawPart<'_> = serde_json::from_slice(bytes)
        .map_err(|_| ApiError::invalid("the body is not a batch part"))?;
    let part = BatchPart {
        batch_id: raw.batch_id,
        base: raw.base,
        epoch: raw.epoch,
        schema: raw.schema,
        part: raw.part,
        parts: raw.parts,
        records: records_of(raw.records)?,
    };
    part.validate()
        .map_err(|error| ApiError::invalid(error.to_string()))?;
    Ok(part)
}

/// The records of a batch or a part as they arrived.
fn records_of(raw: Vec<RawRecord<'_>>) -> Result<Vec<Record>, ApiError> {
    let invalid = |error: RecordError| ApiError::invalid(error.to_string());
    raw.into_iter()
        .map(|record| {
            let kind = RecordType::new(record.kind).map_err(invalid)?;
            let key = RecordKey::parse(&record.key).map_err(invalid)?;
            let state = match (record.deleted, record.body) {
                (false, Some(body)) => {
                    State::Live(RecordBody::parse(body.get()).map_err(|error| match error {
                        RecordError::BodyTooLarge { .. } => {
                            ApiError::new(ErrorCode::TooLarge, error.to_string())
                        }
                        other => invalid(other),
                    })?)
                }
                (true, None) => State::Deleted,
                (false, None) => return Err(ApiError::invalid("a live record needs a body")),
                (true, Some(_)) => return Err(ApiError::invalid("a tombstone has no body")),
            };
            Ok(Record::new(kind, key, state))
        })
        .collect()
}

async fn changes(
    server: &Arc<Server>,
    device_id: String,
    query: Option<&str>,
) -> Result<Response<Body>, ApiError> {
    let query = ChangesQuery::from_query_string(query.unwrap_or(""))
        .map_err(|error| ApiError::invalid(error.to_string()))?;
    let (started, start) = oneshot::channel();
    let (lines, chunks) = mpsc::channel(CHUNKS_AHEAD);
    let server = Arc::clone(server);
    let runtime = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        stream_changes(&server, &query, &device_id, started, &lines, &runtime);
    });
    match start.await {
        Ok(Ok(())) => {
            let mut response = Response::new(Body::new(Chunks { chunks }));
            let headers = response.headers_mut();
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/x-ndjson"),
            );
            let (name, value) = no_store();
            headers.insert(name, value);
            Ok(response)
        }
        Ok(Err(error)) => Err(error),
        Err(_) => Err(ApiError::internal()),
    }
}

/// Sends one change stream from one read snapshot (PHASE5-PLAN §2.3 step
/// 1): the records above the cursor in rev order, then the head. When the
/// snapshot fails halfway the body ends in an error, so the device sees a
/// broken stream and not one without its end line.
fn stream_changes(
    server: &Server,
    query: &ChangesQuery,
    device_id: &str,
    started: oneshot::Sender<Result<(), ApiError>>,
    lines: &mpsc::Sender<Result<Bytes, io::Error>>,
    runtime: &tokio::runtime::Handle,
) {
    let snapshot = match server.store.snapshot().and_then(|snapshot| {
        snapshot.admit(query.schema, &query.epoch, query.after)?;
        Ok(snapshot)
    }) {
        Ok(snapshot) => snapshot,
        Err(error) => {
            let _ = started.send(Err(error));
            return;
        }
    };
    if started.send(Ok(())).is_err() {
        return;
    }
    let send = |chunk: Bytes| -> bool {
        runtime.block_on(async {
            matches!(
                tokio::time::timeout(CHUNK_DEADLINE, lines.send(Ok(chunk))).await,
                Ok(Ok(()))
            )
        })
    };
    let head = snapshot.space().head;
    let mut buffer = String::with_capacity(CHUNK_BYTES * 2);
    let mut delivered = true;
    let read = snapshot.for_each_after(query.after, |record| {
        buffer.push_str(&record.change_line());
        if buffer.len() >= CHUNK_BYTES && !send(Bytes::from(std::mem::take(&mut buffer))) {
            delivered = false;
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    });
    match read {
        Ok(records) if delivered => {
            buffer.push_str(&end_line(head));
            if send(Bytes::from(buffer)) {
                tracing::info!(
                    target: "rhythm_sync::changes",
                    device = device_id,
                    after = query.after,
                    head,
                    records,
                    "changes sent"
                );
            } else {
                tracing::warn!(target: "rhythm_sync::changes", device = device_id, "changes not delivered");
            }
        }
        Ok(_) => {
            tracing::warn!(target: "rhythm_sync::changes", device = device_id, "changes not delivered");
        }
        Err(_) => {
            let failed = Err(io::Error::other("the change stream failed"));
            let _ = runtime.block_on(lines.send(failed));
        }
    }
}

/// The body of a change stream.
struct Chunks {
    chunks: mpsc::Receiver<Result<Bytes, io::Error>>,
}

impl http_body::Body for Chunks {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
        self.get_mut()
            .chunks
            .poll_recv(context)
            .map(|chunk| chunk.map(|chunk| chunk.map(Frame::data)))
    }
}

/// Runs `job` with the time now on a blocking thread: the store blocks.
async fn blocking<T: Send + 'static>(
    server: &Arc<Server>,
    job: impl FnOnce(&Server, i64) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    let server = Arc::clone(server);
    tokio::task::spawn_blocking(move || {
        let now_ms = server.clock.now_ms();
        job(&server, now_ms)
    })
    .await
    .unwrap_or_else(|_| {
        tracing::error!(target: "rhythm_sync::http", "a request's work panicked");
        Err(ApiError::internal())
    })
}

/// The token of `Authorization: Bearer <token>`.
pub(crate) fn bearer(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| token.trim().to_owned())
}

/// Reads a request body of at most `limit` bytes, within
/// [`BODY_DEADLINE`] and with no pause of [`BODY_STALL_DEADLINE`].
pub(crate) async fn read_body(
    headers: &HeaderMap,
    body: Body,
    limit: usize,
) -> Result<Bytes, ApiError> {
    let too_large = || {
        ApiError::new(
            ErrorCode::TooLarge,
            format!("the request body is over {limit} bytes"),
        )
    };
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok());
    if declared.is_some_and(|length| length > u64::try_from(limit).unwrap_or(u64::MAX)) {
        return Err(too_large());
    }
    let deadline = tokio::time::Instant::now() + BODY_DEADLINE;
    let mut body = Limited::new(body, limit);
    let mut bytes = Vec::new();
    loop {
        let stall = tokio::time::Instant::now() + BODY_STALL_DEADLINE;
        let Ok(frame) = tokio::time::timeout_at(stall.min(deadline), body.frame()).await else {
            return Err(ApiError::new(
                ErrorCode::Unavailable,
                "the request body came too slowly; try again",
            ));
        };
        match frame {
            None => return Ok(Bytes::from(bytes)),
            Some(Ok(frame)) => {
                if let Ok(data) = frame.into_data() {
                    bytes.extend_from_slice(&data);
                }
            }
            Some(Err(error)) if error.downcast_ref::<LengthLimitError>().is_some() => {
                return Err(too_large());
            }
            Some(Err(_)) => return Err(ApiError::invalid("the request body could not be read")),
        }
    }
}

/// A JSON answer.
pub(crate) fn json_response(status: u16, value: &impl Serialize) -> Response<Body> {
    let body = serde_json::to_vec(value).unwrap_or_else(|_| {
        br#"{"code":"internal","message":"the answer could not be written"}"#.to_vec()
    });
    let mut response = Response::new(Body::from(body));
    *response.status_mut() = status_code(status);
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    let (name, value) = no_store();
    headers.insert(name, value);
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A request body fed by the test.
    fn fed() -> (mpsc::Sender<Result<Bytes, io::Error>>, Body) {
        let (sender, chunks) = mpsc::channel(1);
        (sender, Body::new(Chunks { chunks }))
    }

    /// Reads `body` as a route does, giving up after a day; how long it
    /// took.
    async fn read_for_a_day(body: Body, limit: usize) -> (Result<Bytes, ApiError>, Duration) {
        let started = tokio::time::Instant::now();
        let read = tokio::time::timeout(
            Duration::from_secs(24 * 60 * 60),
            read_body(&HeaderMap::new(), body, limit),
        )
        .await
        .expect("waited a day");
        (read, started.elapsed())
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_body_that_stops_coming_is_not_waited_for() {
        let (sender, body) = fed();
        sender.send(Ok(Bytes::from_static(b"{"))).await.unwrap();
        let (read, took) = read_for_a_day(body, 1024).await;
        assert_eq!(read.unwrap_err().code, ErrorCode::Unavailable);
        assert!(
            (BODY_STALL_DEADLINE..BODY_STALL_DEADLINE + Duration::from_secs(1)).contains(&took),
            "{took:?}"
        );
        drop(sender);
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_body_that_trickles_is_not_waited_for() {
        let (sender, body) = fed();
        let trickle = tokio::spawn(async move {
            while sender.send(Ok(Bytes::from_static(b" "))).await.is_ok() {
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        });
        let (read, took) = read_for_a_day(body, 1 << 20).await;
        assert_eq!(read.unwrap_err().code, ErrorCode::Unavailable);
        assert!(
            (BODY_DEADLINE..BODY_DEADLINE + Duration::from_secs(1)).contains(&took),
            "{took:?}"
        );
        trickle.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_body_that_keeps_coming_is_read_whole() {
        let (sender, body) = fed();
        let steady = tokio::spawn(async move {
            for _ in 0..10 {
                tokio::time::sleep(BODY_STALL_DEADLINE - Duration::from_secs(1)).await;
                sender.send(Ok(Bytes::from_static(b"ab"))).await.unwrap();
            }
        });
        let (read, _) = read_for_a_day(body, 1024).await;
        assert_eq!(read.unwrap(), Bytes::from_static(b"abababababababababab"));
        steady.await.unwrap();
        let (sender, body) = fed();
        sender
            .send(Ok(Bytes::from(vec![b' '; 1025])))
            .await
            .unwrap();
        let (read, _) = read_for_a_day(body, 1024).await;
        assert_eq!(read.unwrap_err().code, ErrorCode::TooLarge);
    }

    #[test]
    fn a_backup_for_a_device_revoked_meanwhile_is_refused() {
        use crate::system::{OsRandom, SystemClock};
        let directory =
            std::env::temp_dir().join(format!("rhythm-sync-http-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        let now_ms = 1_764_000_000_000;
        Store::create(&directory, now_ms, &OsRandom).unwrap();
        let store = Store::open(&directory).unwrap();
        let (code, _) = store.new_pairing_code(None, now_ms, &OsRandom).unwrap();
        let laptop = store.pair(&code, "laptop", now_ms, &OsRandom).unwrap();
        let (code, _) = store.new_pairing_code(None, now_ms, &OsRandom).unwrap();
        let phone = store.pair(&code, "phone", now_ms, &OsRandom).unwrap();
        let server = Server::new(store, Arc::new(SystemClock), Arc::new(OsRandom));
        // The phone's token was checked; the laptop revokes it before the
        // backup is made.
        server
            .store
            .revoke(&phone.id, Some(&laptop.id), now_ms)
            .unwrap();
        let refused = server.pre_upload_backup(&phone.id, now_ms).unwrap_err();
        assert_eq!(refused.code, ErrorCode::Revoked);
        assert!(!directory.join(maintenance::BACKUP_DIR).exists());
        assert!(server.pre_upload_backup(&laptop.id, now_ms).is_ok());
        drop(server);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn routes_are_exact() {
        let id = "0190d5c3-7a3b-7cde-8f00-123456789abc";
        for (method, path, route) in [
            (Method::GET, "/healthz", Route::Health),
            (Method::POST, "/v1/pair", Route::Pair),
            (Method::GET, "/v1/status", Route::Status),
            (Method::GET, "/v1/changes", Route::Changes),
            (Method::POST, "/v1/batches", Route::Batches),
            (Method::POST, "/v1/batches/parts", Route::BatchParts),
            (Method::POST, "/v1/batches/commit", Route::BatchCommit),
            (Method::GET, "/v1/batches/parts", Route::Unknown),
            (Method::POST, "/v1/batches/", Route::Unknown),
            (Method::POST, "/v1/pairing-codes", Route::PairingCodes),
            (Method::GET, "/v1/devices", Route::Devices),
            (Method::POST, "/v1/backups", Route::Backups),
            (Method::GET, "/v1/backups", Route::Unknown),
            (
                Method::POST,
                "/v1/devices/0190d5c3-7a3b-7cde-8f00-123456789abc:revoke",
                Route::Revoke(id.to_owned()),
            ),
            (Method::POST, "/v1/status", Route::Unknown),
            (Method::GET, "/v1/batches", Route::Unknown),
            (Method::GET, "/v1/status/", Route::Unknown),
            (
                Method::POST,
                "/v1/devices/not-a-uuid:revoke",
                Route::Unknown,
            ),
            (
                Method::POST,
                "/v1/devices/0190D5C3-7A3B-7CDE-8F00-123456789ABC:revoke",
                Route::Unknown,
            ),
            (
                Method::GET,
                "/v1/devices/0190d5c3-7a3b-7cde-8f00-123456789abc:revoke",
                Route::Unknown,
            ),
            (Method::GET, "/", Route::Unknown),
        ] {
            assert_eq!(Route::of(&method, path), route, "{method} {path}");
        }
    }

    #[test]
    fn bearer_tokens_are_read_from_the_authorization_header() {
        let mut headers = HeaderMap::new();
        assert_eq!(bearer(&headers), None);
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer abc"),
        );
        assert_eq!(bearer(&headers).as_deref(), Some("abc"));
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("bearer  abc "),
        );
        assert_eq!(bearer(&headers).as_deref(), Some("abc"));
        headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Basic abc"));
        assert_eq!(bearer(&headers), None);
        headers.insert(header::AUTHORIZATION, HeaderValue::from_static("Bearer"));
        assert_eq!(bearer(&headers), None);
    }
}
