//! Device sync's server (PHASE5-PLAN §2.6; docs/SYNC.md "Running the
//! server").
//!
//! A record store for one person's devices that never reads what it keeps.
//! Each record (type, key) has its last state and the rev of the batch that
//! wrote it; devices pull every record above their cursor and push a batch
//! only when the head has not moved since they pulled. The planner's
//! use-cases run on devices only, so this crate knows no tables and depends
//! on no planner crate.
//!
//! * [`store`]: the SQLite file: the space, devices and their token
//!   hashes, pairing codes, batches and records;
//! * [`http`]: protocol v1, authentication and pairing;
//! * [`system`]: the clock, random bits, ids and tokens;
//! * [`files`]: owner-only files on each platform;
//! * [`maintenance`]: backups, daily backups and their retention, the
//!   consistency check and restore under a new epoch;
//! * [`accounts`]: account mode, a server for several people;
//! * [`push`]: account mode's push notifications to phones, sealed, through
//!   a provider (FCM v1);
//! * [`embedding`]: account mode's shared embedding, one model the
//!   accounts' cores classify notices with (Unix);
//! * [`ai`]: account mode's AI, the operator's shared key the accounts'
//!   cores run AI jobs with.
//!
//! The binary `rhythm-sync-server` (`src/main.rs`) is the command line:
//! `init`, `serve`, `pair-code`, `devices`, `revoke`, `backup`, `check`,
//! `restore`.

pub mod accounts;
pub mod ai;
#[cfg(unix)]
pub mod embedding;
pub mod error;
pub mod files;
pub mod http;
pub mod maintenance;
pub mod push;
pub mod store;
pub mod system;

pub use error::ApiError;
pub use http::{Server, handle, serve};
pub use store::{Store, StoreError};
