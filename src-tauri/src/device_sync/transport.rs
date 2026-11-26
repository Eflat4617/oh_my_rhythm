//! The paired server as a sync round reaches it (PHASE5-PLAN §2.3, §2.6;
//! docs/SYNC.md "Protocol v1"): one HTTP exchange at a time through a
//! [`Transport`], and the round's three calls of protocol v1 over it
//! ([`Remote`]). The transport carries bytes; reading the answers (the
//! change stream, error codes) is here, so every transport reads them alike.
//!
//! The device list ([`Remote::devices`], [`Remote::revoke`]) and the server's backup
//! before a restored backup is pushed ([`Remote::backup`]) go the same way,
//! and so do account mode's routes (docs/SYNC.md "Accounts"): logging in
//! ([`login_params`], [`login`], [`redeem`]), the account key
//! ([`Remote::account_status`], [`Remote::supply_key`],
//! [`Remote::forget_key`]), the account's events ([`Remote::events`]), the password ([`Remote::change_password`]) and
//! the sealed secrets ([`Remote::secrets`], [`Remote::put_secret`],
//! [`Remote::delete_secret`]), the account's server jobs
//! ([`Remote::core_status`], [`Remote::core_refresh`], [`Remote::core_read`],
//! [`Remote::file`]) and a phone's push registration
//! ([`Remote::push_state`], [`Remote::push_register`],
//! [`Remote::push_unregister`]). Pairing with a one-space server's code
//! (`pair`, `Remote::new_pairing_code`) is the tests' only: the app joins
//! by logging in (DECISIONS U48).
//!
//! The app's transport is HTTPS (`http.rs`); tests also use the one in
//! `simulation.rs` and `testing.rs`, which hand requests to the real
//! server's handler in the same process.

use std::collections::BTreeSet;
use std::future::Future;

use rhythm_device_sync::wire::core_jobs::{CampusRead, CoreStatus, CybercampusJob};
use rhythm_device_sync::wire::{
    self, AccountStatus, BatchAccepted, BatchCommit, BatchPart, Change, ChangeLine, ChangesQuery,
    DeviceInfo, DeviceList, ErrorBody, ErrorCode, Events, EventsQuery, KeyAnswer, KeySupply,
    LoggedIn, LoginParams, LoginParamsRequest, LoginRequest, PartAccepted, PasswordChange,
    RedeemRequest, SecretDeleted, SecretInfo, SecretList, SecretName, SecretPut, ServerBackup,
    Status,
};
// Pairing with a one-space server: the tests' only (DECISIONS U48).
#[cfg(test)]
use rhythm_device_sync::wire::{NewPairingCode, PairRequest, Paired};
// A phone's push registration (`commands/push.rs`).
#[cfg(any(target_os = "android", test))]
use rhythm_device_sync::wire::{PushRegister, PushState, PushUnregistered};
use serde::de::DeserializeOwned;

/// An HTTP method of protocol v1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Method {
    Get,
    Post,
}

/// One request to the paired server.
#[derive(Clone, Debug)]
pub(crate) struct Request<'a> {
    pub(crate) method: Method,
    /// The path and query under the server's origin, such as
    /// `/v1/changes?after=3&…`.
    pub(crate) path: String,
    /// The device token, sent as `Authorization: Bearer`. A secret: a
    /// transport never logs it.
    pub(crate) token: Option<&'a str>,
    /// A JSON body, for a POST.
    pub(crate) body: Option<Vec<u8>>,
}

/// The server's answer: its status and its whole body.
#[derive(Clone, Debug)]
pub(crate) struct Response {
    pub(crate) status: u16,
    pub(crate) body: Vec<u8>,
}

/// Why an exchange gave no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TransportError {
    /// The server could not be reached; the request went nowhere (오프라인).
    Unreachable,
    /// The exchange broke after the request went out: the server may have
    /// acted on it. A push is sent again with the same `batch_id`, which
    /// the server writes once (I9).
    Interrupted,
}

/// How large the requests of a push may be (docs/SYNC.md "Protocol v1"):
/// a batch whose request is at most `whole` bytes goes in one request;
/// a larger one in parts of about `part` bytes, up to `total` bytes in all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BatchLimits {
    pub(crate) whole: usize,
    pub(crate) part: usize,
    pub(crate) total: usize,
}

impl BatchLimits {
    /// Protocol v1's: what the server reads.
    pub(crate) const PROTOCOL: Self = Self {
        whole: wire::MAX_REQUEST_BYTES,
        part: wire::PART_BYTES,
        total: wire::MAX_BATCH_BYTES,
    };
}

/// One HTTP exchange with the paired server's origin.
pub(crate) trait Transport: Send + Sync {
    fn send<'a>(
        &'a self,
        request: Request<'a>,
    ) -> impl Future<Output = Result<Response, TransportError>> + Send + 'a;

    /// How large a push's requests may be: protocol v1's, unless a test
    /// makes them small to send a few records in parts.
    fn batch_limits(&self) -> BatchLimits {
        BatchLimits::PROTOCOL
    }

    /// One exchange whose answer the server may hold back for up to a
    /// minute (`GET /v1/events`): as [`Transport::send`], on a transport
    /// that does not cut the held answer as a stalled one.
    fn send_held<'a>(
        &'a self,
        request: Request<'a>,
    ) -> impl Future<Output = Result<Response, TransportError>> + Send + 'a {
        self.send(request)
    }
}

/// Why a call of protocol v1 failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RemoteError {
    Transport(TransportError),
    /// The server refused with this code (docs/SYNC.md's table; a code this
    /// app does not know reads as [`ErrorCode::Unknown`]).
    Refused(ErrorCode),
    /// An answer that is not protocol v1: a change stream that broke off
    /// before its end line, or a body that does not read.
    Malformed(String),
}

/// What `GET /v1/changes` gave: every record above the cursor, once each,
/// in rev order, and the head they reach.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Pulled {
    pub(crate) changes: Vec<Change>,
    pub(crate) head: u64,
}

/// The paired server, reached through `transport` with this device's
/// token.
pub(crate) struct Remote<'a, T> {
    pub(crate) transport: &'a T,
    pub(crate) token: &'a str,
}

/// One exchange of protocol v1: the answer's body on 200, else why not.
async fn exchange<T: Transport>(
    transport: &T,
    method: Method,
    path: String,
    token: Option<&str>,
    body: Option<Vec<u8>>,
) -> Result<Vec<u8>, RemoteError> {
    let response = transport
        .send(Request {
            method,
            path,
            token,
            body,
        })
        .await
        .map_err(RemoteError::Transport)?;
    answer(response)
}

/// An answer of protocol v1: its body on 200, else why not.
fn answer(response: Response) -> Result<Vec<u8>, RemoteError> {
    if response.status == 200 {
        return Ok(response.body);
    }
    match serde_json::from_slice::<ErrorBody>(&response.body) {
        Ok(error) => Err(RemoteError::Refused(error.code)),
        // A gateway in front of a server that is down (`tailscale
        // serve`, a reverse proxy) answers without the protocol's body.
        Err(_) if matches!(response.status, 502..=504) => {
            Err(RemoteError::Transport(TransportError::Unreachable))
        }
        // A redirect is never followed: it reads as no sync server here.
        Err(_) => Err(RemoteError::Malformed(format!(
            "status {} without an error body",
            response.status
        ))),
    }
}

fn read<T: DeserializeOwned>(body: &[u8]) -> Result<T, RemoteError> {
    serde_json::from_slice(body).map_err(|error| RemoteError::Malformed(error.to_string()))
}

/// A request body.
pub(crate) fn encode<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, RemoteError> {
    serde_json::to_vec(value).map_err(|error| RemoteError::Malformed(error.to_string()))
}

/// `POST /v1/pair` (a one-space server; the tests' only): no token. The
/// answer's token is a secret; [`Paired`]'s `Debug` hides it.
#[cfg(test)]
pub(crate) async fn pair<T: Transport>(
    transport: &T,
    request: &PairRequest,
) -> Result<Paired, RemoteError> {
    let body =
        serde_json::to_vec(request).map_err(|error| RemoteError::Malformed(error.to_string()))?;
    let answer = exchange(transport, Method::Post, "/v1/pair".into(), None, Some(body)).await?;
    read(&answer)
}

/// `POST /v1/login/params` (account mode, no token): the salt and the
/// parameters to derive `auth` with.
pub(crate) async fn login_params<T: Transport>(
    transport: &T,
    request: &LoginParamsRequest,
) -> Result<LoginParams, RemoteError> {
    let body = encode(request)?;
    let answer = exchange(
        transport,
        Method::Post,
        "/v1/login/params".into(),
        None,
        Some(body),
    )
    .await?;
    read(&answer)
}

/// `POST /v1/login` (account mode, no token). The body carries `auth` and
/// the answer the new device's token: secrets both, neither is logged.
pub(crate) async fn login<T: Transport>(
    transport: &T,
    request: &LoginRequest,
) -> Result<LoggedIn, RemoteError> {
    let body = encode(request)?;
    let answer = exchange(
        transport,
        Method::Post,
        "/v1/login".into(),
        None,
        Some(body),
    )
    .await?;
    read(&answer)
}

/// `POST /v1/invites/redeem` (account mode, no token).
pub(crate) async fn redeem<T: Transport>(
    transport: &T,
    request: &RedeemRequest,
) -> Result<LoggedIn, RemoteError> {
    let body = encode(request)?;
    let answer = exchange(
        transport,
        Method::Post,
        "/v1/invites/redeem".into(),
        None,
        Some(body),
    )
    .await?;
    read(&answer)
}

impl<T: Transport> Remote<'_, T> {
    async fn call(
        &self,
        method: Method,
        path: String,
        body: Option<Vec<u8>>,
    ) -> Result<Vec<u8>, RemoteError> {
        exchange(self.transport, method, path, Some(self.token), body).await
    }

    /// `GET /v1/devices`: every device ever paired, oldest first.
    pub(crate) async fn devices(&self) -> Result<Vec<DeviceInfo>, RemoteError> {
        let body = self.call(Method::Get, "/v1/devices".into(), None).await?;
        read::<DeviceList>(&body).map(|list| list.devices)
    }

    /// `POST /v1/pairing-codes`: a code for the next device (새 기기 연결;
    /// a one-space server, the tests' only).
    #[cfg(test)]
    pub(crate) async fn new_pairing_code(&self) -> Result<NewPairingCode, RemoteError> {
        let body = self
            .call(Method::Post, "/v1/pairing-codes".into(), None)
            .await?;
        read(&body)
    }

    /// `POST /v1/devices/{id}:revoke`. The caller checked that `id` is a
    /// UUID, so the path needs no escaping.
    pub(crate) async fn revoke(&self, id: &str) -> Result<DeviceInfo, RemoteError> {
        let body = self
            .call(Method::Post, format!("/v1/devices/{id}:revoke"), None)
            .await?;
        read(&body)
    }

    /// `POST /v1/backups`: the server backs up its records as they are now,
    /// before this device pushes a restored backup over them; the answer
    /// names the head and epoch the backup holds.
    pub(crate) async fn backup(&self) -> Result<ServerBackup, RemoteError> {
        let body = self.call(Method::Post, "/v1/backups".into(), None).await?;
        read(&body)
    }

    /// `GET /v1/status`.
    pub(crate) async fn status(&self) -> Result<Status, RemoteError> {
        let body = self.call(Method::Get, "/v1/status".into(), None).await?;
        read(&body)
    }

    /// `GET /v1/changes`: the whole stream, or an error. A stream that
    /// stops before its end line is discarded whole.
    pub(crate) async fn changes(&self, query: &ChangesQuery) -> Result<Pulled, RemoteError> {
        let path = format!("/v1/changes?{}", query.to_query_string());
        let body = self.call(Method::Get, path, None).await?;
        read_changes(&body, query.after).map_err(RemoteError::Malformed)
    }

    /// `POST /v1/batches` of an encoded [`BatchRequest`]: the rev the batch
    /// was written as.
    pub(crate) async fn push_encoded(&self, body: Vec<u8>) -> Result<u64, RemoteError> {
        let answer = self
            .call(Method::Post, "/v1/batches".into(), Some(body))
            .await?;
        read::<BatchAccepted>(&answer).map(|accepted| accepted.rev)
    }

    /// `POST /v1/batches/parts`: how many of the batch's parts the server
    /// holds now.
    pub(crate) async fn push_part(&self, part: &BatchPart) -> Result<u32, RemoteError> {
        let answer = self
            .call(
                Method::Post,
                "/v1/batches/parts".into(),
                Some(encode(part)?),
            )
            .await?;
        read::<PartAccepted>(&answer).map(|accepted| accepted.received)
    }

    /// `GET /v1/events?after=<head>` of an account server (PHASE8-PLAN §2.2
    /// "빨리 받기"): the space's head and the account key's state, at once
    /// when the head is not `after`, else when either moves or after a
    /// minute. Sent through [`Transport::send_held`].
    pub(crate) async fn events(&self, after: u64) -> Result<Events, RemoteError> {
        let response = self
            .transport
            .send_held(Request {
                method: Method::Get,
                path: format!("/v1/events?{}", EventsQuery { after }.to_query_string()),
                token: Some(self.token),
                body: None,
            })
            .await
            .map_err(RemoteError::Transport)?;
        read(&answer(response)?)
    }

    /// `GET /v1/status` of an account server: the space's status and whether
    /// the account's core holds the account key.
    pub(crate) async fn account_status(&self) -> Result<AccountStatus, RemoteError> {
        let body = self.call(Method::Get, "/v1/status".into(), None).await?;
        read(&body)
    }

    /// `POST /v1/key`: the account key, for the account's core to hold.
    pub(crate) async fn supply_key(&self, supply: &KeySupply) -> Result<KeyAnswer, RemoteError> {
        let body = self
            .call(Method::Post, "/v1/key".into(), Some(encode(supply)?))
            .await?;
        read(&body)
    }

    /// `GET /v1/push`: the server's push providers and this device's
    /// registration (never its token or key). A phone's (`commands/push.rs`).
    #[cfg(any(target_os = "android", test))]
    pub(crate) async fn push_state(&self) -> Result<PushState, RemoteError> {
        let body = self.call(Method::Get, "/v1/push".into(), None).await?;
        read(&body)
    }

    /// `POST /v1/push/register`: this phone's provider token, push key,
    /// categories, sensitivity and quiet hours, replacing its registration.
    #[cfg(any(target_os = "android", test))]
    pub(crate) async fn push_register(
        &self,
        register: &PushRegister,
    ) -> Result<PushState, RemoteError> {
        let body = self
            .call(
                Method::Post,
                "/v1/push/register".into(),
                Some(encode(register)?),
            )
            .await?;
        read(&body)
    }

    /// `POST /v1/push/unregister`: whether there was a registration.
    #[cfg(any(target_os = "android", test))]
    pub(crate) async fn push_unregister(&self) -> Result<bool, RemoteError> {
        let body = self
            .call(Method::Post, "/v1/push/unregister".into(), None)
            .await?;
        read::<PushUnregistered>(&body).map(|answer| answer.removed)
    }

    /// `POST /v1/key:forget`: the account's core drops the key.
    pub(crate) async fn forget_key(&self) -> Result<KeyAnswer, RemoteError> {
        let body = self
            .call(Method::Post, "/v1/key:forget".into(), None)
            .await?;
        read(&body)
    }

    /// `POST /v1/account/password`: the new password's salt and parameters.
    pub(crate) async fn change_password(
        &self,
        change: &PasswordChange,
    ) -> Result<LoginParams, RemoteError> {
        let body = self
            .call(
                Method::Post,
                "/v1/account/password".into(),
                Some(encode(change)?),
            )
            .await?;
        read(&body)
    }

    /// `POST /v1/batches/commit`: the rev the batch in parts was written as.
    pub(crate) async fn commit(&self, commit: &BatchCommit) -> Result<u64, RemoteError> {
        let answer = self
            .call(
                Method::Post,
                "/v1/batches/commit".into(),
                Some(encode(commit)?),
            )
            .await?;
        read::<BatchAccepted>(&answer).map(|accepted| accepted.rev)
    }
}

/// The account's sealed secrets (`commands/account/secrets.rs`).
impl<T: Transport> Remote<'_, T> {
    /// `GET /v1/secrets`: the account's secrets by name, without their
    /// ciphertexts.
    pub(crate) async fn secrets(&self) -> Result<Vec<SecretInfo>, RemoteError> {
        let body = self.call(Method::Get, "/v1/secrets".into(), None).await?;
        read::<SecretList>(&body).map(|list| list.secrets)
    }

    /// `POST /v1/secrets`: keeps a sealed secret, replacing the one of its
    /// name.
    pub(crate) async fn put_secret(&self, put: &SecretPut) -> Result<SecretInfo, RemoteError> {
        let body = self
            .call(Method::Post, "/v1/secrets".into(), Some(encode(put)?))
            .await?;
        read(&body)
    }

    /// `POST /v1/secrets:delete`: whether there was one.
    pub(crate) async fn delete_secret(&self, name: &SecretName) -> Result<bool, RemoteError> {
        let body = self
            .call(
                Method::Post,
                "/v1/secrets:delete".into(),
                Some(encode(name)?),
            )
            .await?;
        read::<SecretDeleted>(&body).map(|deleted| deleted.deleted)
    }
}

/// Why a server job (`/v1/core/*`, `/v1/files/*`) gave no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum JobError {
    /// The core ran the job and it failed, with the core's sentence for
    /// the person (Korean, `job_failed`).
    Failed(String),
    Remote(RemoteError),
}

impl From<RemoteError> for JobError {
    fn from(error: RemoteError) -> Self {
        Self::Remote(error)
    }
}

/// The account's server jobs (`wire::core_jobs`, PHASE8-PLAN §2.2 "서버 작업
/// 요청"): what this device asks its account's core to do and to read.
impl<T: Transport> Remote<'_, T> {
    /// One job: the answer's body on 200; a failed job's sentence; else why
    /// not, as any call's.
    async fn job(
        &self,
        method: Method,
        path: String,
        body: Option<Vec<u8>>,
    ) -> Result<Vec<u8>, JobError> {
        let response = self
            .transport
            .send(Request {
                method,
                path,
                token: Some(self.token),
                body,
            })
            .await
            .map_err(RemoteError::Transport)?;
        if response.status == 200 {
            return Ok(response.body);
        }
        match serde_json::from_slice::<ErrorBody>(&response.body) {
            Ok(error) if error.code == ErrorCode::JobFailed => Err(JobError::Failed(error.message)),
            Ok(error) => Err(RemoteError::Refused(error.code).into()),
            Err(_) if matches!(response.status, 502..=504) => {
                Err(RemoteError::Transport(TransportError::Unreachable).into())
            }
            Err(_) => Err(RemoteError::Malformed(format!(
                "status {} without an error body",
                response.status
            ))
            .into()),
        }
    }

    /// `GET /v1/core/status`: what the core's jobs do now.
    pub(crate) async fn core_status(&self) -> Result<CoreStatus, JobError> {
        let body = self
            .job(Method::Get, "/v1/core/status".into(), None)
            .await?;
        Ok(read(&body)?)
    }

    /// `POST /v1/core/cybercampus/refresh`: starts a fetch when one can run,
    /// and says where it stands.
    pub(crate) async fn core_refresh(&self) -> Result<CybercampusJob, JobError> {
        let body = self
            .job(Method::Post, "/v1/core/cybercampus/refresh".into(), None)
            .await?;
        Ok(read(&body)?)
    }

    /// `POST /v1/core/cybercampus/read`: a read the person started, as the
    /// core answers it (JSON, or a file's bytes).
    pub(crate) async fn core_read(&self, read: &CampusRead) -> Result<Vec<u8>, JobError> {
        self.job(
            Method::Post,
            "/v1/core/cybercampus/read".into(),
            Some(encode(read)?),
        )
        .await
    }

    /// `GET /v1/files/<sha256>`: a file of the account's course notices.
    /// The caller hashes what came before it keeps it.
    pub(crate) async fn file(&self, sha256: &str) -> Result<Vec<u8>, JobError> {
        self.job(Method::Get, format!("/v1/files/{sha256}"), None)
            .await
    }
}

/// Reads a change stream: NDJSON lines of changes above `after` in rev
/// order, each record once, then one end line with the head, and nothing
/// after it.
pub(crate) fn read_changes(body: &[u8], after: u64) -> Result<Pulled, String> {
    let text =
        std::str::from_utf8(body).map_err(|_| "the change stream is not UTF-8".to_owned())?;
    let mut changes = Vec::new();
    let mut seen = BTreeSet::new();
    let mut last = after;
    let mut lines = text.split_terminator('\n');
    for line in lines.by_ref() {
        match serde_json::from_str::<ChangeLine>(line).map_err(|error| error.to_string())? {
            ChangeLine::Change(change) => {
                if change.rev <= after || change.rev < last {
                    return Err(format!("rev {} out of order", change.rev));
                }
                if !seen.insert((change.record.kind.clone(), change.record.key.clone())) {
                    return Err(format!("{} appears twice", change.record.kind));
                }
                last = change.rev;
                changes.push(change);
            }
            ChangeLine::End { head } => {
                if head < last {
                    return Err(format!("head {head} below rev {last}"));
                }
                if lines.next().is_some() || !text.ends_with('\n') {
                    return Err("the change stream goes on after its end".into());
                }
                return Ok(Pulled { changes, head });
            }
        }
    }
    Err("the change stream ended before its head".into())
}

#[cfg(test)]
mod tests {
    use rhythm_device_sync::{Body, Record, RecordKey, RecordType, State};
    use serde_json::json;

    use super::*;

    fn line(rev: u64, key: &str) -> String {
        serde_json::to_string(&ChangeLine::Change(Change {
            rev,
            record: Record::new(
                RecordType::new("task").unwrap(),
                RecordKey::new([key]).unwrap(),
                State::Live(Body::from_value(&json!({"id": key})).unwrap()),
            ),
        }))
        .unwrap()
    }

    #[test]
    fn a_change_stream_is_read_whole_or_not_at_all() {
        let whole = format!("{}\n{}\n{{\"head\":5}}\n", line(2, "a"), line(4, "b"));
        let pulled = read_changes(whole.as_bytes(), 1).unwrap();
        assert_eq!(pulled.head, 5);
        assert_eq!(pulled.changes.len(), 2);
        assert_eq!(
            read_changes(b"{\"head\":0}\n", 0).unwrap(),
            Pulled::default()
        );
        for broken in [
            // Cut before the end line, or inside a line.
            format!("{}\n{}\n", line(2, "a"), line(4, "b")),
            format!("{}\n{}", line(2, "a"), &line(4, "b")[..20]),
            String::new(),
            // At or below the cursor, out of order, twice, past the head.
            format!("{}\n{{\"head\":5}}\n", line(1, "a")),
            format!("{}\n{}\n{{\"head\":5}}\n", line(4, "a"), line(2, "b")),
            format!("{}\n{}\n{{\"head\":5}}\n", line(2, "a"), line(3, "a")),
            format!("{}\n{{\"head\":3}}\n", line(4, "a")),
            // Anything after the end, or an end without its newline.
            format!("{{\"head\":5}}\n{}\n", line(4, "a")),
            "{\"head\":5}".to_owned(),
        ] {
            assert!(read_changes(broken.as_bytes(), 1).is_err(), "{broken}");
        }
    }
}
