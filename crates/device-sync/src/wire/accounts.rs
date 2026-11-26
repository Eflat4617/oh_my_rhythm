//! The bodies of account mode (PHASE8-PLAN §2.3, DECISIONS D85): logging
//! in, invitations, the password, the account key and secrets. They sit
//! beside protocol v1's sync bodies, which account mode serves unchanged for
//! each account's space (docs/SYNC.md "Accounts").

use serde::{Deserialize, Serialize};

use super::Status;
use crate::account::{AccountKey, AuthKey, Ciphertext, Kdf, KeyCommit, Salt, WrappedKey};
use crate::{Error, PairingCode};

/// The body of `POST /v1/login/params`: the account name the person typed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginParamsRequest {
    pub name: String,
}

/// The answer: the salt and parameters to derive `auth` with. A name no
/// account has gets a salt of the same shape, the same one every time, so
/// the answer does not tell whether the account exists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginParams {
    pub salt: Salt,
    pub kdf: Kdf,
}

/// The body of `POST /v1/login`. A refusal is 401 `login_failed` whatever
/// the reason (no such account, a wrong password, an account turned off).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoginRequest {
    pub name: String,
    pub auth: AuthKey,
    /// Shown in the account's device list; see [`super::device_name`].
    pub device_name: String,
    /// See [`crate::account::platform`].
    pub platform: String,
}

/// The answer to a login or an invitation redeemed: the new device's token
/// and the account's space and key.
///
/// The device keeps the token as a paired device keeps its own, and sends
/// it as `Authorization: Bearer <token>` to protocol v1's routes, which
/// then reach this account's space only. It opens `wrapped_key` with
/// `unlock` and checks the key against `key_commit`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoggedIn {
    /// The account's id (a UUID): it never changes, and logs name it.
    pub account: String,
    /// The account's name, in its canonical form.
    pub name: String,
    /// The id the server gave this device (a UUID).
    pub device_id: String,
    /// 64 lowercase hex digits.
    pub token: String,
    /// The account's sync space (a UUID).
    pub space: String,
    /// The space's epoch now (a UUID).
    pub epoch: String,
    pub wrapped_key: WrappedKey,
    pub key_commit: KeyCommit,
    /// The account key's generation, 1 for the first key; an invitation
    /// redeemed with a new key raises it.
    pub key_version: u32,
}

impl std::fmt::Debug for LoggedIn {
    /// The token is a secret: debug output does not show it.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LoggedIn")
            .field("account", &self.account)
            .field("device_id", &self.device_id)
            .field("token", &"…")
            .field("space", &self.space)
            .field("epoch", &self.epoch)
            .field("key_commit", &self.key_commit)
            .field("key_version", &self.key_version)
            .finish_non_exhaustive()
    }
}

/// The body of `POST /v1/invites/redeem`: an invitation the operator made
/// (`account add` or `account invite`), the password set on this device
/// and the account key.
///
/// The code is ten Crockford base32 symbols like a pairing code, and works
/// once within seven days. A first invitation sets the password and the
/// key. A reset invitation (`account invite --reset`) sets a new password:
/// when `key_commit` is the account's, the device rewrapped the same key
/// and everything stays; with another key, the server drops the account's
/// secrets and every other device, and the key's generation goes up. A
/// refusal is 401 `invite_failed` whatever the reason.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedeemRequest {
    pub name: String,
    pub code: PairingCode,
    /// The new password's salt, drawn by the device.
    pub salt: Salt,
    /// [`Kdf::CURRENT`].
    pub kdf: Kdf,
    pub auth: AuthKey,
    pub wrapped_key: WrappedKey,
    pub key_commit: KeyCommit,
    pub device_name: String,
    pub platform: String,
}

/// The body of `POST /v1/account/password`, from a logged-in device: the
/// old password's `auth` and the new password's salt, `auth` and wrapped
/// key. The account key stays, so other devices and secrets are untouched.
/// A wrong `auth` is 401 `login_failed` and counts as a failed login.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasswordChange {
    pub auth: AuthKey,
    pub salt: Salt,
    pub kdf: Kdf,
    pub new_auth: AuthKey,
    pub wrapped_key: WrappedKey,
}

/// The body of `POST /v1/key`: the account key, for the account's core to
/// hold in memory. The server checks it against the account's key
/// commitment (409 `key_mismatch`) and never writes it.
///
/// After a device asked the server to forget the key (`POST /v1/key:forget`,
/// 서버에서 열쇠 지우기), the server refuses every supply with 409
/// `key_forgotten` until one comes with `resume` (열쇠 보내기, pressed on
/// any of the account's devices): a runner supplies without it, so a forgotten
/// key stays forgotten for the whole account.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeySupply {
    pub key: AccountKey,
    /// The person pressed 열쇠 보내기: the account takes keys again.
    #[serde(default, skip_serializing_if = "is_false")]
    pub resume: bool,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_false(value: &bool) -> bool {
    !*value
}

/// Whether the account's core holds the account key now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyState {
    Held,
    /// A device that has the key sends it (`POST /v1/key`).
    Needed,
}

/// The answer to `POST /v1/key` and `POST /v1/key:forget`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyAnswer {
    pub key: KeyState,
}

/// `GET /v1/status` in account mode: the space's [`Status`] and whether
/// the account's key is held. A device that reads it as a [`Status`] sees
/// the space's fields only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountStatus {
    #[serde(flatten)]
    pub status: Status,
    pub key: KeyState,
    /// A device asked the server to forget the key: runners do not supply
    /// it until a device's 열쇠 보내기 ([`KeySupply::resume`]). Absent when
    /// false.
    #[serde(default, skip_serializing_if = "is_false")]
    pub key_forgotten: bool,
    /// The AI the account's core runs the account's AI jobs with (the
    /// operator's shared key, DECISIONS U43): absent when the server holds
    /// no key or runs no cores, and then no job goes to the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai: Option<ServerAi>,
    /// The server keeps the shared notice feed and its cores push the
    /// account's phones the feed's new notices the account hears of
    /// (`serve --feed`, PHASE8-PLAN E1): a phone that takes the server's
    /// pushes then announces none of the feed's itself. Absent when false.
    #[serde(default, skip_serializing_if = "is_false")]
    pub feed_alerts: bool,
}

/// The server's AI as a device sees it (PHASE8-PLAN §2.5, B36): the host its
/// requests go to, which the account's consent must name, and the model.
/// Never the key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerAi {
    pub host: String,
    pub model: String,
}

/// The query of `GET /v1/events`: the head this device last saw.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventsQuery {
    pub after: u64,
}

impl EventsQuery {
    /// The query string, without the `?`.
    #[must_use]
    pub fn to_query_string(&self) -> String {
        format!("after={}", self.after)
    }

    /// Reads a query string, without the `?`. Other parameters are ignored.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidMessage`] for a missing or repeated `after`, or one
    /// not in decimal digits.
    pub fn from_query_string(text: &str) -> Result<Self, Error> {
        let mut after = None;
        for pair in text.split('&').filter(|pair| !pair.is_empty()) {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            if name == "after" && after.replace(value).is_some() {
                return Err(Error::InvalidMessage("after appears twice".into()));
            }
        }
        Ok(Self {
            after: super::decimal(after, "after")?,
        })
    }
}

/// The answer to `GET /v1/events` (PHASE8-PLAN §2.2 "빨리 받기"): the
/// space's head and whether the account's key is held. The server answers
/// at once when the head is not the one the device saw, and otherwise when
/// either moves or after a minute.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Events {
    pub head: u64,
    pub key: KeyState,
    /// As in [`AccountStatus::key_forgotten`].
    #[serde(default, skip_serializing_if = "is_false")]
    pub key_forgotten: bool,
}

/// The body of `POST /v1/secrets`: a secret sealed with the account key,
/// under its name ([`crate::account::secret_name`]); it replaces the one of
/// that name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretPut {
    pub name: String,
    pub ciphertext: Ciphertext,
}

/// The body of `POST /v1/secrets:delete`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretName {
    pub name: String,
}

/// A secret the server keeps for the account, without its ciphertext:
/// devices never read a ciphertext back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretInfo {
    pub name: String,
    /// When it was put, Unix milliseconds.
    pub updated_at_ms: i64,
}

/// The body of `GET /v1/secrets`, by name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretList {
    pub secrets: Vec<SecretInfo>,
}

/// The answer to `POST /v1/secrets:delete`: whether there was one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretDeleted {
    pub deleted: bool,
}
