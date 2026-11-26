//! The messages of protocol v1 (PHASE5-PLAN §2.3, §2.6; docs/SYNC.md
//! "Protocol v1").
//!
//! JSON over HTTPS under `/v1`; an error is `{code, message}`. The bodies
//! here are the ones a sync round, pairing and the device list read and
//! write, so the app and the server share them; the server crate owns the
//! routes, authentication and storage.

use std::collections::HashSet;
use std::ops::Range;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::record::WireRecord;
use crate::{Digest, Error, PairingCode, Record};

mod accounts;
pub mod core_jobs;
pub mod core_link;
mod push;

pub use accounts::{
    AccountStatus, Events, EventsQuery, KeyAnswer, KeyState, KeySupply, LoggedIn, LoginParams,
    LoginParamsRequest, LoginRequest, PasswordChange, RedeemRequest, SecretDeleted, SecretInfo,
    SecretList, SecretName, SecretPut, ServerAi,
};
pub use push::{
    MAX_BODY_CHARS, MAX_CATEGORIES, MAX_DEDUPE_BYTES, MAX_PUSH_TOKEN_BYTES, MAX_TARGET_BYTES,
    MAX_TITLE_CHARS, MINUTES_PER_DAY, PushKind, PushNotice, PushOutcome, PushRegister,
    PushRegistration, PushState, PushUnregistered, QuietHours, push_word,
};

/// The path prefix of protocol v1.
pub const PREFIX: &str = "/v1";

/// The largest request body the server reads, in bytes (32 MiB). A batch
/// whose request is larger goes in parts ([`BatchPart`]).
pub const MAX_REQUEST_BYTES: usize = 32 << 20;

/// The size a device aims each part request of a batch at, in bytes (8 MiB),
/// when the batch's request is over [`MAX_REQUEST_BYTES`].
pub const PART_BYTES: usize = 8 << 20;

/// The most a batch sent in parts may take: its part requests together, in
/// bytes (128 MiB). The server refuses a part past it with 413 `too_large`.
pub const MAX_BATCH_BYTES: usize = 128 << 20;

/// The most parts one batch may have.
pub const MAX_PARTS: u32 = 1024;

/// What a part request takes besides its records, at most: the header
/// fields at their longest and the brackets.
const PART_OVERHEAD: usize = 512;

/// Whether `text` is a UUID in canonical lowercase form (any version), as
/// batch ids, epochs, spaces and device ids are written.
#[must_use]
pub fn is_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_digit() || (b'a'..=b'f').contains(byte),
        })
}

/// The query of `GET /v1/changes`.
///
/// The server answers 426 `upgrade_required` to a `schema` below its own and
/// 409 `epoch_mismatch` to an `epoch` that is not its current one, so a
/// device whose cursor belongs to a restored server's past reads nothing
/// (I11, I12).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangesQuery {
    /// The last rev this device applied (0 before its first pull).
    pub after: u64,
    /// The epoch `after` belongs to.
    pub epoch: String,
    /// This device's sync schema.
    pub schema: u32,
}

impl ChangesQuery {
    /// The query string, without the `?`.
    #[must_use]
    pub fn to_query_string(&self) -> String {
        // An epoch is a UUID, which needs no escaping; anything else is
        // refused by the server, so it is not escaped here either.
        format!(
            "after={}&epoch={}&schema={}",
            self.after, self.epoch, self.schema
        )
    }

    /// Reads a query string, without the `?`. Parameters other than the
    /// three are ignored.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidMessage`] for a missing or repeated parameter,
    /// `after` or `schema` not in decimal digits or out of range, a schema
    /// of 0, or an `epoch` that is not a UUID.
    pub fn from_query_string(text: &str) -> Result<Self, Error> {
        let (mut after, mut epoch, mut schema) = (None, None, None);
        for pair in text.split('&').filter(|pair| !pair.is_empty()) {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            let slot = match name {
                "after" => &mut after,
                "epoch" => &mut epoch,
                "schema" => &mut schema,
                _ => continue,
            };
            if slot.replace(value).is_some() {
                return Err(Error::InvalidMessage(format!("{name} appears twice")));
            }
        }
        let after = decimal(after, "after")?;
        let schema = u32::try_from(decimal(schema, "schema")?)
            .map_err(|_| Error::InvalidMessage("schema out of range".into()))?;
        if schema == 0 {
            return Err(Error::InvalidMessage("schema 0".into()));
        }
        let epoch = epoch.ok_or_else(|| Error::InvalidMessage("epoch is missing".into()))?;
        if !is_uuid(epoch) {
            return Err(Error::InvalidMessage("epoch is not a UUID".into()));
        }
        Ok(Self {
            after,
            epoch: epoch.to_owned(),
            schema,
        })
    }
}

fn decimal(value: Option<&str>, name: &str) -> Result<u64, Error> {
    let value = value.ok_or_else(|| Error::InvalidMessage(format!("{name} is missing")))?;
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(Error::InvalidMessage(format!("{name} is not a number")));
    }
    value
        .parse()
        .map_err(|_| Error::InvalidMessage(format!("{name} out of range")))
}

/// A record as `GET /v1/changes` streams it, with the rev that last wrote it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub rev: u64,
    pub record: Record,
}

/// One line of the `GET /v1/changes` stream (NDJSON, one JSON object and
/// `\n` per line).
///
/// The server sends, from one read snapshot, every record whose last rev is
/// above `after` in rev order, then an end line with the head the snapshot
/// saw: `{"rev":7,"type":…,"key":…,"deleted":…,"body":…}` …
/// `{"head":9}`. A stream that stops before its end line is discarded whole.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangeLine {
    Change(Change),
    End { head: u64 },
}

#[derive(Serialize, Deserialize)]
struct WireChange {
    rev: u64,
    #[serde(flatten)]
    record: WireRecord,
}

#[derive(Serialize, Deserialize)]
struct WireEnd {
    head: u64,
}

impl Serialize for ChangeLine {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Change(change) => WireChange {
                rev: change.rev,
                record: change.record.clone().into(),
            }
            .serialize(serializer),
            Self::End { head } => WireEnd { head: *head }.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ChangeLine {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;
        let value = Value::deserialize(deserializer)?;
        if value.get("head").is_some() {
            let end = WireEnd::deserialize(value).map_err(D::Error::custom)?;
            return Ok(Self::End { head: end.head });
        }
        let change = WireChange::deserialize(value).map_err(D::Error::custom)?;
        let record = Record::try_from(change.record).map_err(D::Error::custom)?;
        Ok(Self::Change(Change {
            rev: change.rev,
            record,
        }))
    }
}

fn check_header(batch_id: &str, epoch: &str, schema: u32) -> Result<(), Error> {
    if !is_uuid(batch_id) {
        return Err(Error::InvalidMessage("batch_id is not a UUID".into()));
    }
    if !is_uuid(epoch) {
        return Err(Error::InvalidMessage("epoch is not a UUID".into()));
    }
    if schema == 0 {
        return Err(Error::InvalidMessage("schema 0".into()));
    }
    Ok(())
}

fn check_records(records: &[Record]) -> Result<(), Error> {
    if records.is_empty() {
        return Err(Error::InvalidMessage("no records".into()));
    }
    let mut seen = HashSet::with_capacity(records.len());
    for record in records {
        if !seen.insert((&record.kind, &record.key)) {
            // Not the key: it can be text the person wrote (an interest's
            // name), and this error reaches answers and logs.
            return Err(Error::InvalidMessage("a record appears twice".into()));
        }
    }
    Ok(())
}

fn check_parts(parts: u32) -> Result<(), Error> {
    if parts == 0 || parts > MAX_PARTS {
        return Err(Error::InvalidMessage(format!(
            "{parts} parts, not 1 to {MAX_PARTS}"
        )));
    }
    Ok(())
}

/// Counts the bytes written to it.
struct Counter(usize);

impl std::io::Write for Counter {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.0 += buffer.len();
        Ok(buffer.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The bytes `record` takes in a request's `records` list.
fn encoded_len(record: &Record) -> usize {
    let mut counter = Counter(0);
    // Writing a record cannot fail: its parts are strings and a canonical
    // object.
    let _ = serde_json::to_writer(&mut counter, record);
    counter.0
}

/// The body of `POST /v1/batches`: every record this device changed since
/// its shadow, built on `base`.
///
/// The server writes the whole batch as rev `head + 1` in one transaction,
/// only when its head is `base` and its epoch `epoch` (I2, I3); otherwise
/// 409 `stale_base` or `epoch_mismatch` and nothing is written. A
/// `batch_id` it already wrote returns that write's result again (I9).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchRequest {
    /// A UUID the device draws once per batch and reuses on retries.
    pub batch_id: String,
    /// The head this device merged up to.
    pub base: u64,
    /// The epoch `base` belongs to.
    pub epoch: String,
    /// This device's sync schema.
    pub schema: u32,
    pub records: Vec<Record>,
}

impl BatchRequest {
    /// Checks what both ends can check without the server's state.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidMessage`] for a `batch_id` or `epoch` that is not a
    /// UUID, a schema of 0, no records, or one record twice.
    pub fn validate(&self) -> Result<(), Error> {
        check_header(&self.batch_id, &self.epoch, self.schema)?;
        check_records(&self.records)
    }

    /// The records as consecutive runs, each of which makes a part request
    /// ([`BatchPart`]) of at most `budget` bytes; a record too large for
    /// `budget` alone makes a part of its own. A record body is at most
    /// 1 MiB, so parts of [`PART_BYTES`] always hold one.
    #[must_use]
    pub fn part_ranges(&self, budget: usize) -> Vec<Range<usize>> {
        let mut ranges = Vec::new();
        let mut start = 0;
        let mut size = PART_OVERHEAD;
        for (index, record) in self.records.iter().enumerate() {
            // The record and the comma before the next.
            let length = encoded_len(record) + 1;
            if index > start && size + length > budget {
                ranges.push(start..index);
                start = index;
                size = PART_OVERHEAD;
            }
            size += length;
        }
        if start < self.records.len() {
            ranges.push(start..self.records.len());
        }
        ranges
    }

    /// Part `part` of `parts` of this batch, holding the records of `range`.
    #[must_use]
    pub fn part(&self, part: u32, parts: u32, range: Range<usize>) -> BatchPart {
        BatchPart {
            batch_id: self.batch_id.clone(),
            base: self.base,
            epoch: self.epoch.clone(),
            schema: self.schema,
            part,
            parts,
            records: self.records[range].to_vec(),
        }
    }

    /// The commit of this batch once its `parts` parts are sent.
    #[must_use]
    pub fn commit(&self, parts: u32) -> BatchCommit {
        BatchCommit {
            batch_id: self.batch_id.clone(),
            base: self.base,
            epoch: self.epoch.clone(),
            schema: self.schema,
            parts,
            records: u64::try_from(self.records.len()).unwrap_or(u64::MAX),
            digest: Digest::of(&self.records),
        }
    }
}

/// The body of `POST /v1/batches/parts`: one part of a batch whose request
/// would be over [`MAX_REQUEST_BYTES`] (docs/SYNC.md "Protocol v1",
/// DECISIONS D67).
///
/// Every part carries the batch's header. The server keeps the parts aside,
/// where no pull sees them, until [`BatchCommit`] writes the whole batch as
/// one rev in one transaction (I2, I3). Parts may come in any order and
/// again; a part sent again with the same records changes nothing, with
/// other records it is refused.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchPart {
    /// The batch's `batch_id`, the same in every part and the commit.
    pub batch_id: String,
    /// The head this device merged up to.
    pub base: u64,
    /// The epoch `base` belongs to.
    pub epoch: String,
    /// This device's sync schema.
    pub schema: u32,
    /// This part's place in the batch, from 0.
    pub part: u32,
    /// How many parts the batch has, 1 to [`MAX_PARTS`].
    pub parts: u32,
    pub records: Vec<Record>,
}

impl BatchPart {
    /// Checks what both ends can check without the server's state.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidMessage`] as for [`BatchRequest::validate`], and for
    /// `parts` out of range or `part` not below it.
    pub fn validate(&self) -> Result<(), Error> {
        check_header(&self.batch_id, &self.epoch, self.schema)?;
        check_parts(self.parts)?;
        if self.part >= self.parts {
            return Err(Error::InvalidMessage(format!(
                "part {} of {}",
                self.part, self.parts
            )));
        }
        check_records(&self.records)
    }
}

/// The answer to a part: how many of the batch's parts the server holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartAccepted {
    pub received: u32,
}

/// The body of `POST /v1/batches/commit`: writes a batch whose parts the
/// server holds, as one rev in one transaction, under the same rules as a
/// whole batch (only on `base`, once per `batch_id`). The answer is
/// [`BatchAccepted`].
///
/// `records` and `digest` name what the parts must hold together, so a
/// part missing or from another attempt is never written: the server
/// answers 409 `upload_incomplete` while parts are missing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchCommit {
    pub batch_id: String,
    pub base: u64,
    pub epoch: String,
    pub schema: u32,
    /// How many parts the batch has.
    pub parts: u32,
    /// How many records the parts hold together.
    pub records: u64,
    /// The [`Digest`] of those records.
    pub digest: Digest,
}

impl BatchCommit {
    /// Checks what both ends can check without the server's state.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidMessage`] for a `batch_id` or `epoch` that is not a
    /// UUID, a schema of 0, `parts` out of range, or fewer records than
    /// parts.
    pub fn validate(&self) -> Result<(), Error> {
        check_header(&self.batch_id, &self.epoch, self.schema)?;
        check_parts(self.parts)?;
        if self.records < u64::from(self.parts) {
            return Err(Error::InvalidMessage(format!(
                "{} records in {} parts",
                self.records, self.parts
            )));
        }
        Ok(())
    }
}

/// The answer to an accepted batch: the rev it was written as.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchAccepted {
    pub rev: u64,
}

/// The body of `GET /v1/status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    /// The last rev written; 0 for an empty space.
    pub head: u64,
    /// Changes when the server is restored from a backup.
    pub epoch: String,
    /// The highest sync schema any device has pushed.
    pub sync_schema: u32,
    /// The server's clock, Unix milliseconds, for the device's clock check
    /// (PHASE5-PLAN §2.5). It decides nothing.
    pub server_time_ms: i64,
    /// Records the server holds, tombstones included.
    pub records: u64,
    /// The [`Digest`] of those records.
    pub digest: Digest,
}

/// The answer to `POST /v1/backups`: the server saved a backup of its
/// records as they are at `head` under `epoch`, before a device pushes a
/// restored backup over them ("복원한 자료를 서버에 올리기", PHASE5-PLAN §2.8).
/// The device pulls next and goes on only when the head it reaches is this
/// one, so every value its push replaces is in that backup (I4). A request
/// while nothing was written since the last such backup answers that one
/// again and writes none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerBackup {
    pub epoch: String,
    pub head: u64,
}

/// The longest device name, in characters.
pub const MAX_DEVICE_NAME_CHARS: usize = 64;

/// A device name as the server keeps it: `name` without surrounding
/// whitespace, 1 to [`MAX_DEVICE_NAME_CHARS`] characters, none of them a
/// control character.
///
/// # Errors
///
/// [`Error::InvalidMessage`] otherwise. The message does not repeat the
/// name: it is the user's text and errors reach logs.
pub fn device_name(name: &str) -> Result<String, Error> {
    let name = name.trim();
    let characters = name.chars().count();
    if characters == 0 {
        return Err(Error::InvalidMessage("the device name is empty".into()));
    }
    if characters > MAX_DEVICE_NAME_CHARS {
        return Err(Error::InvalidMessage(format!(
            "the device name is longer than {MAX_DEVICE_NAME_CHARS} characters"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(Error::InvalidMessage(
            "the device name has a control character".into(),
        ));
    }
    Ok(name.to_owned())
}

/// The body of `POST /v1/pair`: a pairing code and the new device's name.
///
/// The device reads what the user typed with [`PairingCode::parse`] before
/// sending; the server answers 401 `pairing_failed` to a wrong, expired or
/// used code and 429 `pairing_locked` after too many wrong ones.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairRequest {
    pub code: PairingCode,
    /// Shown in the device list; see [`device_name`].
    pub name: String,
}

/// The answer to a pairing: who the device is now and the space it joined.
///
/// The device keeps the token in the OS credential store and sends it as
/// `Authorization: Bearer <token>`; the server keeps only its hash.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paired {
    /// The id the server gave this device (a UUID).
    pub device_id: String,
    /// 64 lowercase hex digits.
    pub token: String,
    /// The server's space id (a UUID). It never changes.
    pub space: String,
    /// The server's epoch now (a UUID).
    pub epoch: String,
}

impl std::fmt::Debug for Paired {
    /// The token is a secret: debug output does not show it.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Paired")
            .field("device_id", &self.device_id)
            .field("token", &"…")
            .field("space", &self.space)
            .field("epoch", &self.epoch)
            .finish()
    }
}

/// The answer to `POST /v1/pairing-codes`: a code for the next device.
///
/// A new code replaces any unused one and lifts a pairing lock. The code is
/// in canonical form; show it with [`PairingCode::grouped`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewPairingCode {
    pub code: PairingCode,
    /// When the code stops working, Unix milliseconds (ten minutes on).
    pub expires_at_ms: i64,
}

/// A paired device, as `GET /v1/devices` lists it and
/// `POST /v1/devices/{id}:revoke` answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    /// When it paired, Unix milliseconds.
    pub created_at_ms: i64,
    /// Its last authenticated request, to the minute.
    pub last_seen_at_ms: i64,
    /// When it was revoked; `null` while it may sync.
    pub revoked_at_ms: Option<i64>,
    /// Whether this is the device that asked.
    pub current: bool,
}

/// The body of `GET /v1/devices`: every device ever paired, revoked ones
/// included, oldest first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceList {
    pub devices: Vec<DeviceInfo>,
}

/// The body of every error answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: ErrorCode,
    /// English, for logs; the app words what the user sees from `code`.
    pub message: String,
}

/// Why the server refused a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// 400: a malformed request or message.
    InvalidRequest,
    /// 401: no token, or one the server does not know.
    Unauthorized,
    /// 401: the device's token was revoked, also while a request it made
    /// before was still being read.
    Revoked,
    /// 401: a pairing code that is wrong, expired or used.
    PairingFailed,
    /// 429: too many wrong pairing codes; locked until a new code.
    PairingLocked,
    /// 404: no such route or device.
    NotFound,
    /// 409: the head moved past the batch's base; pull and merge again.
    StaleBase,
    /// 409: the server was restored; the device stops until the user picks
    /// what to keep (I12).
    EpochMismatch,
    /// 409: the server lacks parts of the batch a commit names (they were
    /// cleared, or never came): send the batch again.
    UploadIncomplete,
    /// 413: a request over [`MAX_REQUEST_BYTES`] or a body over the record limit.
    TooLarge,
    /// 426: the device's sync schema is below the server's (I11).
    UpgradeRequired,
    /// 500: the server failed.
    Internal,
    /// 503: the server cannot take the request now, and wrote nothing: the
    /// space's unfinished uploads take all the room they have, or the
    /// request body came too slowly. Try again later.
    Unavailable,
    /// 401, account mode: a login refused, whatever the reason (no such
    /// account, a wrong password, an account turned off), so the answer
    /// does not tell which.
    LoginFailed,
    /// 429, account mode: too many failed logins for this name; try again
    /// after `Retry-After` seconds. Names no account has lock alike.
    LoginLocked,
    /// 401, account mode: an invitation code that is wrong, expired, used
    /// or not this account's.
    InviteFailed,
    /// 429, account mode: too many wrong invitation codes; locked until the
    /// operator makes a new invitation.
    InviteLocked,
    /// 429, account mode: too many requests from this address or device;
    /// try again after `Retry-After` seconds.
    RateLimited,
    /// 409, account mode: the key a device supplied is not the account's
    /// (its key commitment differs).
    KeyMismatch,
    /// 403, account mode: the operator turned the account off.
    AccountDisabled,
    /// 409, account mode: a device asked the server to forget the account
    /// key, and no device has sent it again with `resume` since
    /// ([`KeySupply`]).
    KeyForgotten,
    /// 409, account mode: the account's core runs another server job; try
    /// again once it ends (PHASE8-PLAN §2.2 "서버 작업 요청").
    Busy,
    /// 502, account mode: a server job ran and failed; the message is the
    /// core's sentence for the person, in Korean.
    JobFailed,
    /// A code this version does not know.
    #[serde(other)]
    Unknown,
}

impl ErrorCode {
    /// The HTTP status the code goes with.
    #[must_use]
    pub fn status(self) -> u16 {
        match self {
            Self::InvalidRequest => 400,
            Self::Unauthorized
            | Self::Revoked
            | Self::PairingFailed
            | Self::LoginFailed
            | Self::InviteFailed => 401,
            Self::AccountDisabled => 403,
            Self::NotFound => 404,
            Self::StaleBase
            | Self::EpochMismatch
            | Self::UploadIncomplete
            | Self::KeyMismatch
            | Self::KeyForgotten
            | Self::Busy => 409,
            Self::TooLarge => 413,
            Self::UpgradeRequired => 426,
            Self::PairingLocked | Self::LoginLocked | Self::InviteLocked | Self::RateLimited => 429,
            Self::Internal | Self::Unknown => 500,
            Self::JobFailed => 502,
            Self::Unavailable => 503,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RecordKey, RecordType, State};

    const UUID: &str = "0190d5c3-7a3b-7cde-8f00-123456789abc";

    fn batch(records: Vec<Record>) -> BatchRequest {
        BatchRequest {
            batch_id: UUID.into(),
            base: 3,
            epoch: UUID.into(),
            schema: 1,
            records,
        }
    }

    fn tombstone(kind: &str, key: &str) -> Record {
        Record::new(
            RecordType::new(kind).unwrap(),
            RecordKey::new([key]).unwrap(),
            State::Deleted,
        )
    }

    #[test]
    fn uuids_are_canonical_lowercase() {
        assert!(is_uuid(UUID));
        assert!(is_uuid("00000000-0000-0000-0000-000000000000"));
        for text in [
            "0190D5C3-7A3B-7CDE-8F00-123456789ABC",
            "0190d5c37a3b7cde8f00123456789abc",
            "{0190d5c3-7a3b-7cde-8f00-123456789abc}",
            "0190d5c3-7a3b-7cde-8f00-123456789ab",
            "0190d5c3-7a3b-7cde-8f00_123456789abc",
            "g190d5c3-7a3b-7cde-8f00-123456789abc",
        ] {
            assert!(!is_uuid(text), "{text}");
        }
    }

    #[test]
    fn batches_are_checked_before_sending_and_on_receipt() {
        let good = batch(vec![
            tombstone("task", "a"),
            tombstone("task", "b"),
            tombstone("note", "a"),
        ]);
        assert_eq!(good.validate(), Ok(()));
        let mut twice = good.clone();
        twice.records.push(tombstone("task", "a"));
        let mut bad_id = good.clone();
        bad_id.batch_id = "x".into();
        let mut bad_epoch = good.clone();
        bad_epoch.epoch = UUID.to_uppercase();
        let mut no_schema = good.clone();
        no_schema.schema = 0;
        for bad in [twice, bad_id, bad_epoch, no_schema, batch(Vec::new())] {
            assert!(
                matches!(bad.validate(), Err(Error::InvalidMessage(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn a_record_twice_is_refused_without_its_key() {
        // An interest is keyed by the name the person typed; errors reach
        // answers and logs.
        let private = "내가 쓴 관심사";
        let record = Record::new(
            RecordType::new("interest").unwrap(),
            RecordKey::new([private]).unwrap(),
            State::Deleted,
        );
        let twice = batch(vec![record.clone(), tombstone("task", "a"), record]);
        for error in [
            twice.validate().unwrap_err(),
            twice.part(0, 1, 0..3).validate().unwrap_err(),
        ] {
            assert!(matches!(error, Error::InvalidMessage(_)), "{error:?}");
            assert!(!error.to_string().contains(private), "{error}");
            assert!(!format!("{error:?}").contains(private), "{error:?}");
        }
    }

    fn note(key: usize, bytes: usize) -> Record {
        Record::new(
            RecordType::new("context_document").unwrap(),
            RecordKey::new([format!("n{key}")]).unwrap(),
            State::Live(
                crate::Body::from_value(&serde_json::json!({"body_md": "가".repeat(bytes / 3)}))
                    .unwrap(),
            ),
        )
    }

    #[test]
    fn a_batch_splits_into_parts_within_the_budget_in_order() {
        let records: Vec<Record> = (0..200).map(|key| note(key, 300 + key * 7)).collect();
        let whole = batch(records.clone());
        let budget = 4096;
        let ranges = whole.part_ranges(budget);
        assert!(ranges.len() > 10, "{}", ranges.len());
        let parts = u32::try_from(ranges.len()).unwrap();
        let mut joined = Vec::new();
        for (index, range) in ranges.into_iter().enumerate() {
            let part = whole.part(u32::try_from(index).unwrap(), parts, range);
            assert_eq!(part.validate(), Ok(()));
            let bytes = serde_json::to_vec(&part).unwrap();
            assert!(bytes.len() <= budget, "part {index}: {} bytes", bytes.len());
            assert_eq!(serde_json::from_slice::<BatchPart>(&bytes).unwrap(), part);
            joined.extend(part.records);
        }
        assert_eq!(joined, records);
        let commit = whole.commit(parts);
        assert_eq!(commit.validate(), Ok(()));
        assert_eq!(commit.records, 200);
        assert_eq!(commit.digest, Digest::of(&records));
        // A record over the budget makes a part of its own; one part holds
        // a small batch whole.
        let ranges = batch(vec![note(1, 100), note(2, 9000), note(3, 100)]).part_ranges(4096);
        assert_eq!(ranges, vec![0..1, 1..2, 2..3]);
        assert_eq!(batch(records).part_ranges(usize::MAX), vec![0..200]);
    }

    #[test]
    fn parts_and_commits_are_checked_before_sending_and_on_receipt() {
        let good = batch(vec![tombstone("task", "a"), tombstone("task", "b")]);
        assert_eq!(good.part(1, 2, 1..2).validate(), Ok(()));
        let mut past = good.part(2, 2, 0..1);
        assert!(past.validate().is_err());
        past.part = 0;
        past.parts = 0;
        assert!(past.validate().is_err());
        let mut many = good.part(0, MAX_PARTS, 0..1);
        assert_eq!(many.validate(), Ok(()));
        many.parts = MAX_PARTS + 1;
        assert!(many.validate().is_err());
        assert!(good.part(0, 2, 0..0).validate().is_err());
        let mut twice = good.part(0, 2, 0..2);
        twice.records.push(tombstone("task", "a"));
        assert!(twice.validate().is_err());
        let mut bad_epoch = good.part(0, 1, 0..2);
        bad_epoch.epoch = "x".into();
        assert!(bad_epoch.validate().is_err());

        assert_eq!(good.commit(2).validate(), Ok(()));
        for bad in [
            good.commit(0),
            good.commit(3),
            good.commit(MAX_PARTS + 1),
            BatchCommit {
                schema: 0,
                ..good.commit(1)
            },
            BatchCommit {
                batch_id: "x".into(),
                ..good.commit(1)
            },
        ] {
            assert!(
                matches!(bad.validate(), Err(Error::InvalidMessage(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn change_lines_are_records_with_a_rev_or_the_end() {
        let line: ChangeLine =
            serde_json::from_str(r#"{"rev":7,"type":"task","key":"[\"a\"]","deleted":true}"#)
                .unwrap();
        assert_eq!(
            line,
            ChangeLine::Change(Change {
                rev: 7,
                record: tombstone("task", "a")
            })
        );
        let end: ChangeLine = serde_json::from_str(r#"{"head":9}"#).unwrap();
        assert_eq!(end, ChangeLine::End { head: 9 });
        for text in [
            r#"{"rev":7,"type":"task","key":"[\"a\"]","deleted":false}"#,
            r#"{"type":"task","key":"[\"a\"]","deleted":true}"#,
            r#"{"head":-1}"#,
            r#"{"head":"9"}"#,
            "[]",
        ] {
            assert!(serde_json::from_str::<ChangeLine>(text).is_err(), "{text}");
        }
    }

    #[test]
    fn queries_read_back() {
        let query = ChangesQuery {
            after: 12,
            epoch: UUID.into(),
            schema: 2,
        };
        assert_eq!(
            ChangesQuery::from_query_string(&query.to_query_string()),
            Ok(query.clone())
        );
        assert_eq!(
            ChangesQuery::from_query_string(&format!("schema=2&x=1&epoch={UUID}&&after=12")),
            Ok(query)
        );
        let max = format!("after={}&epoch={UUID}&schema={}", u64::MAX, u32::MAX);
        assert!(ChangesQuery::from_query_string(&max).is_ok());
        for text in [
            String::new(),
            format!("epoch={UUID}&schema=1"),
            "after=1&schema=1".to_owned(),
            format!("after=1&epoch={UUID}"),
            format!("after=1&after=1&epoch={UUID}&schema=1"),
            format!("after=-1&epoch={UUID}&schema=1"),
            format!("after=+1&epoch={UUID}&schema=1"),
            format!("after=&epoch={UUID}&schema=1"),
            format!("after=1&epoch={UUID}&schema=0"),
            format!("after=1&epoch={UUID}&schema={}", u64::from(u32::MAX) + 1),
            format!("after=18446744073709551616&epoch={UUID}&schema=1"),
            format!("after=1&epoch={}&schema=1", UUID.to_uppercase()),
            "after=1&epoch&schema=1".to_owned(),
        ] {
            assert!(
                matches!(
                    ChangesQuery::from_query_string(&text),
                    Err(Error::InvalidMessage(_))
                ),
                "{text}"
            );
        }
    }

    #[test]
    fn device_names_are_trimmed_short_plain_text() {
        assert_eq!(device_name("  내 노트북 \n").unwrap(), "내 노트북");
        assert_eq!(
            device_name(&"가".repeat(MAX_DEVICE_NAME_CHARS)).unwrap(),
            "가".repeat(MAX_DEVICE_NAME_CHARS)
        );
        for name in [
            String::new(),
            " \t ".to_owned(),
            "가".repeat(MAX_DEVICE_NAME_CHARS + 1),
            "a\u{0}b".to_owned(),
            "a\nb".to_owned(),
            "a\u{7f}b".to_owned(),
        ] {
            let error = device_name(&name).unwrap_err();
            assert!(matches!(error, Error::InvalidMessage(_)), "{name:?}");
            if name.trim().len() > 2 {
                assert!(!error.to_string().contains(name.trim()), "{error}");
            }
        }
    }

    #[test]
    fn a_paired_answer_hides_its_token_from_debug_output() {
        let paired = Paired {
            device_id: UUID.into(),
            token: "ab".repeat(32),
            space: UUID.into(),
            epoch: UUID.into(),
        };
        let shown = format!("{paired:?}");
        assert!(!shown.contains(&paired.token), "{shown}");
        assert!(shown.contains(UUID), "{shown}");
    }

    #[test]
    fn queries_and_error_codes_have_fixed_forms() {
        let query = ChangesQuery {
            after: 12,
            epoch: UUID.into(),
            schema: 2,
        };
        assert_eq!(
            query.to_query_string(),
            format!("after=12&epoch={UUID}&schema=2")
        );
        for (code, text, status) in [
            (ErrorCode::InvalidRequest, "invalid_request", 400),
            (ErrorCode::Unauthorized, "unauthorized", 401),
            (ErrorCode::Revoked, "revoked", 401),
            (ErrorCode::PairingFailed, "pairing_failed", 401),
            (ErrorCode::NotFound, "not_found", 404),
            (ErrorCode::StaleBase, "stale_base", 409),
            (ErrorCode::EpochMismatch, "epoch_mismatch", 409),
            (ErrorCode::UploadIncomplete, "upload_incomplete", 409),
            (ErrorCode::TooLarge, "too_large", 413),
            (ErrorCode::UpgradeRequired, "upgrade_required", 426),
            (ErrorCode::PairingLocked, "pairing_locked", 429),
            (ErrorCode::Internal, "internal", 500),
            (ErrorCode::Unavailable, "unavailable", 503),
            (ErrorCode::LoginFailed, "login_failed", 401),
            (ErrorCode::LoginLocked, "login_locked", 429),
            (ErrorCode::InviteFailed, "invite_failed", 401),
            (ErrorCode::InviteLocked, "invite_locked", 429),
            (ErrorCode::RateLimited, "rate_limited", 429),
            (ErrorCode::KeyMismatch, "key_mismatch", 409),
            (ErrorCode::AccountDisabled, "account_disabled", 403),
            (ErrorCode::KeyForgotten, "key_forgotten", 409),
            (ErrorCode::Busy, "busy", 409),
            (ErrorCode::JobFailed, "job_failed", 502),
        ] {
            assert_eq!(serde_json::to_string(&code).unwrap(), format!("\"{text}\""));
            assert_eq!(
                serde_json::from_str::<ErrorCode>(&format!("\"{text}\"")).unwrap(),
                code
            );
            assert_eq!(code.status(), status, "{text}");
        }
        assert_eq!(
            serde_json::from_str::<ErrorCode>("\"teapot\"").unwrap(),
            ErrorCode::Unknown
        );
    }
}
