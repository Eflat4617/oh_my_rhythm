//! 빨리 받기 (PHASE8-PLAN §2.2, §2.6 "데스크톱"; F2a): beside the loop, a
//! device of a Rhythm 계정 keeps one `GET /v1/events` open while sync is
//! on, and runs a round as soon as the answer says the server's head moved
//! or the account's core waits for the key this device supplies (열쇠 공급).
//! The server answers at once when the head is not the one this device saw,
//! else when the head or the key moves, else after a minute.
//!
//! - **Who.** Only a device logged in to a Rhythm 계정, with sync on and a
//!   token: one not logged in sends nothing new (I1). A
//!   phone listens only while the app is in front ([`DeviceSync::set_front`]);
//!   a desktop while the app runs, its window shown or not.
//! - **One at a time.** One listener per runner and one request of it at a
//!   time: it asks, waits for the answer, runs the round it calls for, then
//!   asks again. Rounds stay one at a time (`sync_once`).
//! - **Unreachable.** A request that fails waits [`LISTEN_FIRST_WAIT`],
//!   doubling to [`LISTEN_LONGEST_WAIT`]. After a failure, a pause, a
//!   disconnect, maintenance or the app's return to the front, the listener
//!   first reads `GET /v1/status`, which answers at once: the key a
//!   restarted server's core waits for goes as soon as the server answers,
//!   and a round that failed while the server was away runs again.
//! - **Stops** at a pause, 이 기기 연결 끊기 or 로그아웃 (they interrupt the
//!   request in flight), maintenance and exit, and a phone's pause. It holds
//!   no operation-gate lease while it waits; the rounds it runs take one.
//! - **The status** follows the key at every answer: 서버 작업 reads
//!   "열쇠를 기다리는 중" while the core waits, also on a device that supplies
//!   the key, until its round has sent it.
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use rhythm_device_sync::wire::KeyState;

use super::{Connect, DeviceSync, Problem};
use crate::device_sync::account::Login;
use crate::device_sync::origin::Origin;
use crate::device_sync::token::Token;
use crate::device_sync::transport::Remote;
use crate::storage::device_sync::SyncState;
use crate::storage::Store;

/// The first wait after the server could not be reached; it doubles up to
/// [`LISTEN_LONGEST_WAIT`].
pub(crate) const LISTEN_FIRST_WAIT: Duration = Duration::from_secs(2);
pub(crate) const LISTEN_LONGEST_WAIT: Duration = Duration::from_secs(60);
/// How long an answer waits for a round in flight, which may be the one
/// that moved the head, before it looks again.
const ROUND_WAIT: Duration = Duration::from_secs(30);

/// The wait before the next request after `failures` failed ones in a row
/// (at least one).
pub(crate) fn listen_backoff(failures: u32) -> Duration {
    let doublings = failures.saturating_sub(1).min(16);
    LISTEN_FIRST_WAIT
        .saturating_mul(1 << doublings)
        .min(LISTEN_LONGEST_WAIT)
}

/// A device that listens: its account's server and what it saw last.
struct Here {
    origin: Origin,
    token: Token,
    login: Login,
    cursor: u64,
}

/// What the server said: its head and the key's state.
struct Heard {
    head: u64,
    key: KeyState,
    forgotten: bool,
    /// From `GET /v1/status` after a failure or a restart of listening.
    probe: bool,
}

impl<C: Connect> DeviceSync<C> {
    /// The app came to the front (`true`) or went to the back: a phone
    /// listens only in front; the request in flight goes at once.
    #[cfg(any(target_os = "android", test))]
    pub(crate) fn set_front(&self, front: bool) {
        let was = self.front.swap(front, Ordering::AcqRel);
        if front && !was {
            self.listen_wake.notify_one();
        } else if !front {
            self.hush.notify_waiters();
        }
    }

    /// The listener, from the app's start to its exit; a second one ends at
    /// once.
    pub(crate) async fn listen(self: Arc<Self>) {
        if self.listening.swap(true, Ordering::AcqRel) {
            return;
        }
        let mut failures: u32 = 0;
        let mut probe = true;
        let mut seen: Option<(String, u64)> = None;
        loop {
            if self.stop.shutdown.load(Ordering::Acquire) {
                break;
            }
            // Listening before the state is read, as a round does: a pause
            // or a disconnect after the read still drops the request.
            let interrupted = self.interrupt.notified();
            tokio::pin!(interrupted);
            interrupted.as_mut().enable();
            let hushed = self.hush.notified();
            tokio::pin!(hushed);
            hushed.as_mut().enable();
            let Some(here) = self.listenable() else {
                failures = 0;
                probe = true;
                self.listen_wake.notified().await;
                continue;
            };
            let transport = self.connect.connect(&here.origin);
            let remote = Remote {
                transport: &transport,
                token: here.token.expose(),
            };
            let after = seen
                .as_ref()
                .filter(|(origin, _)| origin == here.origin.as_str())
                .map_or(here.cursor, |(_, head)| (*head).max(here.cursor));
            let asked = async {
                if probe {
                    remote.account_status().await.map(|status| Heard {
                        head: status.status.head,
                        key: status.key,
                        forgotten: status.key_forgotten,
                        probe: true,
                    })
                } else {
                    remote.events(after).await.map(|events| Heard {
                        head: events.head,
                        key: events.key,
                        forgotten: events.key_forgotten,
                        probe: false,
                    })
                }
            };
            let heard = tokio::select! {
                biased;
                () = self.stop.closed() => None,
                () = &mut interrupted => None,
                () = &mut hushed => None,
                heard = asked => Some(heard),
            };
            match heard {
                // Stopped in flight: look again from the start.
                None => probe = true,
                Some(Ok(heard)) => {
                    failures = 0;
                    probe = false;
                    seen = Some((here.origin.as_str().to_owned(), heard.head));
                    self.act(&here, &heard).await;
                }
                Some(Err(_)) => {
                    failures = failures.saturating_add(1);
                    probe = true;
                    tokio::select! {
                        () = tokio::time::sleep(listen_backoff(failures)) => {}
                        () = self.stop.closed() => {}
                        () = &mut interrupted => {}
                        () = &mut hushed => {}
                    }
                }
            }
        }
        self.listening.store(false, Ordering::Release);
    }

    /// The account device that listens now, if this one does.
    fn listenable(&self) -> Option<Here> {
        if self.stop.is_closed() || !self.front.load(Ordering::Acquire) {
            return None;
        }
        if self.live().problem.is_some_and(Problem::waits_for_person) {
            return None;
        }
        let config = self.with_store(Store::device_sync_config).ok()?;
        if config.state != SyncState::On || !self.tokens.available() {
            return None;
        }
        let origin = config.origin.as_deref().and_then(Origin::stored)?;
        // Only a Rhythm 계정's device: a server's core has no login.
        let login = self.login(&origin).ok().flatten()?;
        let token = self.token(&origin).ok().flatten()?;
        Some(Here {
            origin,
            token,
            login,
            cursor: config.cursor,
        })
    }

    /// What an answer calls for: the status follows the key, and a round
    /// runs when the server holds what this device has not merged, when its
    /// core waits for the key this device supplies, or when the last round
    /// failed and the server answers again.
    async fn act(&self, here: &Here, heard: &Heard) {
        if self.note_heard_key(heard.key, heard.forgotten) {
            self.announce();
        }
        // A round in flight may be the one that moved the head or sent the
        // key: after it, look again.
        self.wait_idle(ROUND_WAIT).await;
        let cursor = self
            .with_store(Store::device_sync_config)
            .map(|config| config.cursor)
            .ok();
        let behind = cursor != Some(heard.head);
        let (supplies, failing) = {
            let live = self.live();
            (
                heard.key == KeyState::Needed
                    && here.login.supply
                    && !heard.forgotten
                    && live.server_key == Some(KeyState::Needed),
                heard.probe && live.problem.is_some(),
            )
        };
        if !(behind || supplies || failing) {
            return;
        }
        if let Ok(_lease) = self.gate.shared().await {
            self.sync_once(false).await;
        }
    }
}

#[cfg(test)]
mod tests;
