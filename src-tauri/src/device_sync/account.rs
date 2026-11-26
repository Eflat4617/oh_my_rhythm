//! Rhythm 계정 on this device (PHASE8-PLAN §2.3, §2.8; DECISIONS D85): what
//! account mode keeps here and how it locks what it sends.
//!
//! A device joins an account server by logging in (or redeeming an
//! invitation) instead of pairing: the password never leaves it; it derives
//! `auth` and `unlock` from it (`rhythm_device_sync::account::derive`),
//! sends `auth`, and opens the account key (AK) the server keeps wrapped
//! with `unlock`. From then on the device is a paired device of the
//! account's space: the same token in the credential store, the same rounds
//! and runner. What account mode adds:
//!
//! * [`vault`]: the login, kept only in the OS credential store under
//!   `<identifier>.account-key` with the server's origin as the account: the
//!   AK and the account it opens (id, name, key version), and whether this
//!   device supplies the AK when the server's core needs it. Never in SQLite,
//!   a backup, a log, an error or a command's answer (I10). Logging out
//!   (이 기기 연결 끊기) deletes it with the token.
//! * [`crypto`]: the AK wrapped under `unlock`; [`secret`]: secrets (the
//!   school login) sealed under the AK for the account's core on the server.
//!
//! The commands are `device_sync/commands/account.rs`; the runner supplies the
//! AK while sync is on (`runner.rs`).

pub(crate) mod crypto;
pub(crate) mod secret;
pub(crate) mod vault;

pub(crate) use vault::{AccountVault, Login, LoginError};
