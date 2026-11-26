//! Account mode (PHASE8-PLAN §2.2–§2.4, DECISIONS D85, D86): one server for
//! several people, each with an account the operator makes.
//!
//! The data directory holds the accounts file (`accounts.sqlite3`, [`db`])
//! and, per account, a space directory (`accounts/<id>/space/`) that is a
//! one-space server's data directory as [`crate::Store`] keeps it. A device
//! logs in with the account's name and a value derived from the password
//! on the device (never the password: `rhythm_device_sync::account`), and
//! gets a device token of the account's space; protocol v1's routes then
//! serve that space and no other. The server keeps the account key's
//! commitment and the key wrapped by the device; a device supplies the key
//! itself after a restart, and the server hands it to the account's core
//! without writing it ([`keys`]).
//!
//! A one-space directory (`init` without `--accounts`, pairing codes) is
//! served as before: the two modes never share a directory.
//!
//! * [`db`]: the accounts file;
//! * [`http`]: the routes of account mode, in front of protocol v1;
//! * [`pepper`]: the keyed MACs' key, outside the data directory;
//! * [`keys`]: where a supplied key goes;
//! * [`cores`]: the accounts' core processes, which hold the keys (Unix);
//! * [`feed`]: the server's shared notice feed, which every core reads
//!   (Unix, `serve --feed`);
//! * [`limits`]: request limits by address and device, and the client's
//!   address behind the proxy;
//! * [`ops`]: the operator's backups, check and adopting a one-space file.

#[cfg(unix)]
pub mod cores;
pub mod db;
#[cfg(unix)]
pub mod feed;
pub mod http;
pub mod keys;
pub mod limits;
pub mod ops;
pub mod pepper;

use std::path::Path;

#[cfg(unix)]
pub use cores::{CoreSettings, Cores};
pub use db::{
    ACCOUNTS_DIR, ACCOUNTS_FILE, Account, AccountState, Accounts, CORE_PLATFORM, core_dir,
    space_dir,
};
pub use http::{Supervisor, handle, serve};
pub use keys::{
    CoreAnswer, CoreJob, JobFuture, JobUnavailable, KeyHolder, KeyUnavailable, MemoryKeys,
};
pub use pepper::{Pepper, PepperError};

/// What a data directory holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Nothing yet.
    Empty,
    /// One space (`sync.sqlite3`): `init`, pairing codes.
    Space,
    /// Accounts (`accounts.sqlite3`): `init --accounts`.
    Accounts,
    /// Both files: not something `init` makes; every command refuses it.
    Both,
}

/// What `directory` holds.
#[must_use]
pub fn mode(directory: &Path) -> Mode {
    let space = directory.join(crate::store::DATABASE_FILE).exists();
    let accounts = directory.join(ACCOUNTS_FILE).exists();
    match (space, accounts) {
        (false, false) => Mode::Empty,
        (true, false) => Mode::Space,
        (false, true) => Mode::Accounts,
        (true, true) => Mode::Both,
    }
}
