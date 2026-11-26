//! The server's shared notice feed (PHASE8-PLAN E1; docs/SYNC.md "The shared
//! feed"). With `serve --feed` (and `--core-host`) the supervisor runs one
//! `rhythm-core-host --feed-mirror <data>/feed` for the whole server: it
//! keeps Sogang's signed public feed there with the app's own feed sync, so
//! the feed is requested once, whatever the number of accounts. Every
//! account's core is told its database (`--feed`, [`database`]), reads it
//! read-only and pushes the new notices its account hears of; devices hear
//! that in `GET /v1/status` (`feed_alerts`), so a phone that takes the
//! pushes announces none of the feed's itself.
//!
//! The folder is public data any sync makes again: backups leave it out. The
//! host gets no environment but `TZ`, its standard output goes nowhere and
//! its standard error is the supervisor's; its standard input is the
//! supervisor's end of a socket pair, whose closing asks it to stop. One
//! that stops is started again after [`FIRST_RESTART`], doubling up to
//! [`LONGEST_RESTART`] (from the first again once it ran [`STEADY`]).

use std::future::Future;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use super::cores::{FIRST_RESTART, LONGEST_RESTART, STEADY, STOP_DEADLINE};

/// The shared feed's folder in the data directory.
pub const FEED_DIR: &str = "feed";
/// Its database, as the host names it (`rhythm_lib::headless::feed::
/// MIRROR_FILE`; this crate does not depend on the core, D49).
pub const MIRROR_FILE: &str = "rhythm.sqlite3";

/// The shared feed's database in `directory`, which the cores read.
#[must_use]
pub fn database(directory: &Path) -> PathBuf {
    directory.join(FEED_DIR).join(MIRROR_FILE)
}

/// How the supervisor runs the shared feed's host.
#[derive(Clone, Debug)]
pub struct FeedHost {
    /// The `rhythm-core-host` binary.
    pub program: PathBuf,
    /// Arguments before `--feed-mirror <DIR>` (none for the real binary).
    pub args: Vec<String>,
    /// The folder it keeps the feed in.
    pub folder: PathBuf,
    pub first_restart: Duration,
    pub longest_restart: Duration,
    pub stop_deadline: Duration,
}

impl FeedHost {
    #[must_use]
    pub fn new(program: PathBuf, directory: &Path) -> Self {
        Self {
            program,
            args: Vec::new(),
            folder: directory.join(FEED_DIR),
            first_restart: FIRST_RESTART,
            longest_restart: LONGEST_RESTART,
            stop_deadline: STOP_DEADLINE,
        }
    }

    /// The wait before a host that stopped `failures` times in a row starts.
    fn restart_after(&self, failures: u32) -> Duration {
        self.first_restart
            .saturating_mul(1_u32.checked_shl(failures.min(31)).unwrap_or(u32::MAX))
            .min(self.longest_restart)
    }

    /// Runs the host, and again after each stop, until `stopped`.
    pub async fn run(self, stopped: impl Future<Output = ()>) {
        tokio::pin!(stopped);
        let mut failures = 0_u32;
        loop {
            let started = Instant::now();
            if !self.run_once(&mut stopped).await {
                return;
            }
            if started.elapsed() >= STEADY {
                failures = 0;
            }
            let wait = self.restart_after(failures);
            failures = failures.saturating_add(1);
            tracing::warn!(
                target: "rhythm_sync::feed",
                restart_in_ms = u64::try_from(wait.as_millis()).unwrap_or(u64::MAX),
                "shared feed stopped"
            );
            tokio::select! {
                () = &mut stopped => return,
                () = tokio::time::sleep(wait) => {}
            }
        }
    }

    /// One run of the host: `true` when it ended by itself (start it
    /// again), `false` when `stopped` came (it was asked to stop).
    async fn run_once(&self, stopped: &mut std::pin::Pin<&mut impl Future<Output = ()>>) -> bool {
        let (here, there) = match std::os::unix::net::UnixStream::pair() {
            Ok(pair) => pair,
            Err(error) => {
                tracing::error!(target: "rhythm_sync::feed", kind = ?error.kind(), "cannot make the shared feed's socket");
                return true;
            }
        };
        let mut command = tokio::process::Command::new(&self.program);
        command
            .args(&self.args)
            .arg("--feed-mirror")
            .arg(&self.folder)
            .stdin(Stdio::from(OwnedFd::from(there)))
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .env_clear()
            .kill_on_drop(true);
        if let Some(zone) = std::env::var_os("TZ") {
            command.env("TZ", zone);
        }
        let spawned = command.spawn();
        // The host's end of the socket closes with it, not with us.
        drop(command);
        let mut child = match spawned {
            Ok(child) => child,
            Err(error) => {
                tracing::error!(target: "rhythm_sync::feed", kind = ?error.kind(), "cannot start the shared feed");
                return true;
            }
        };
        tracing::info!(target: "rhythm_sync::feed", pid = child.id(), "shared feed started");
        tokio::select! {
            status = child.wait() => {
                tracing::warn!(
                    target: "rhythm_sync::feed",
                    code = status.ok().and_then(|status| status.code()),
                    "shared feed ended"
                );
                drop(here);
                true
            }
            () = stopped.as_mut() => {
                // Closing our end asks it to stop; a sync in flight stops at
                // its next file.
                drop(here);
                if tokio::time::timeout(self.stop_deadline, child.wait()).await.is_err() {
                    tracing::warn!(target: "rhythm_sync::feed", "the shared feed did not stop in time; killing it");
                    let _ = child.kill().await;
                }
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restarts_wait_longer_each_time_up_to_the_longest() {
        let host = FeedHost::new(PathBuf::from("/bin/false"), Path::new("/var/lib/rhythm"));
        assert_eq!(host.folder, PathBuf::from("/var/lib/rhythm/feed"));
        assert_eq!(
            database(Path::new("/var/lib/rhythm")),
            PathBuf::from("/var/lib/rhythm/feed/rhythm.sqlite3")
        );
        assert_eq!(host.restart_after(0), FIRST_RESTART);
        assert_eq!(host.restart_after(1), FIRST_RESTART * 2);
        assert_eq!(host.restart_after(40), LONGEST_RESTART);
    }
}
