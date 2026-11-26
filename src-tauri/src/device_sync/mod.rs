//! Device sync on this device (docs/SYNC.md; PHASE5-PLAN §2.3, §2.7;
//! DECISIONS D49–D55). Opt-in: a profile starts with sync off, and with it
//! off the app has no change trigger and makes no sync request (I1).
//!
//! * [`records`]: the registry. Every table and column is synced or the
//!   device's own, and each record type knows how its rows become records
//!   and back.
//! * [`triggers`]: the change triggers that mark what to push while sync is
//!   on, made from the registry.
//! * [`transport`]: the paired server as a round reaches it, through a
//!   transport of bytes.
//! * [`round`]: a sync round: pull, apply and merge, push, finish; and
//!   matching this device to the server.
//! * [`runner`]: the loop that runs rounds while sync is on, one at a time,
//!   and what a round leaves behind (files, extensions, events).
//! * [`http`], [`origin`], [`token`]: the HTTPS transport to the one paired
//!   origin, and the device token in the OS credential store;
//!   [`link`]: HTTPS, or a server's core's link to its supervisor.
//! * [`account`]: a Rhythm 계정's login (the account key in the OS credential
//!   store) and how the key and secrets are locked (PHASE8-PLAN §2.3).
//! * [`commands`]: the `device_sync_*` commands of 설정 › 기기 동기화;
//!   [`conflicts`]: the conflict log and 내 값으로 되돌리기;
//!   [`local_backup`]: the local backup a choice that replaces records makes
//!   first.
//! * [`push`]: server push on a phone (PHASE8-PLAN §2.6): its registration with
//!   an account's server and the words of the notifications the phone's Kotlin
//!   half shows; `push_android` drives that half.
//!
//! Sync's state on this device and the open-time upkeep of its triggers are
//! in `storage/device_sync.rs`.

pub(crate) mod account;
pub(crate) mod commands;
pub(crate) mod conflicts;
pub(crate) mod http;
pub(crate) mod link;
pub(crate) mod local_backup;
pub(crate) mod origin;
pub(crate) mod push;
#[cfg(target_os = "android")]
pub(crate) mod push_android;
#[cfg(feature = "app")]
pub(crate) mod push_opened;
pub(crate) mod records;
pub(crate) mod round;
pub(crate) mod runner;
#[cfg(test)]
mod simulation;
#[cfg(test)]
pub(crate) mod testing;
pub(crate) mod token;
pub(crate) mod transport;
pub(crate) mod triggers;

pub(crate) use runner::DeviceSync;

use rusqlite::{Connection, OptionalExtension};

use crate::planner::model::DESKTOP_CLIENT;

/// This device's sync id, once sync was first turned on here.
pub(crate) fn device_id(connection: &Connection) -> rusqlite::Result<Option<String>> {
    connection
        .query_row(
            "SELECT device_id FROM device_sync_device WHERE id=1",
            [],
            |row| row.get(0),
        )
        .optional()
}

/// The name this device writes into the planner's rows that belong to one
/// device: a focus session's `client_id`, an AI run's `device_id`
/// (PHASE5-PLAN §2.5, task A22). Its sync id once sync was first turned on,
/// [`DESKTOP_CLIENT`] before: a device that never synced is the only one
/// its rows know.
pub(crate) fn device_name(connection: &Connection) -> rusqlite::Result<String> {
    Ok(device_id(connection)?.unwrap_or_else(|| DESKTOP_CLIENT.to_owned()))
}

/// The version of what the registry sends: which record types there are,
/// with which fields (I11). A device below the server's refuses to sync
/// until it is updated, and a newer app reads a field an older record lacks
/// as its migration's default. Raised with every change to a synced table or
/// column once sync has shipped (`records/tests.rs` pins the registry's
/// fingerprint to it); until then, phase 5's tasks change the registry at 1.
/// 2 (K3): the record types `course_notice` and `server_settings`.
/// 3 (K4, B36): a course notice's `classification`, and the record type
/// `ai_job`.
/// 4 (B37): the account's AI provider, `server_settings.ai_provider`.
pub(crate) const SYNC_SCHEMA: u32 = 4;

/// The origin a server's core keeps as its paired server (`headless.rs`):
/// its requests go over the link to its supervisor, never to this name
/// (`.invalid` resolves nowhere). A profile paired with it is a server's
/// core, the one place `course_notice` records come from
/// (`records/course_notices.rs`).
pub(crate) const CORE_ORIGIN: &str = "https://core.rhythm.invalid";
