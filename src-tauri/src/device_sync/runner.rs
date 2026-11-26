//! Device sync on this device while the app runs (PHASE5-PLAN §2.3 "언제",
//! §2.7; docs/SYNC.md "The sync loop"): the rounds of `round.rs` run one
//! at a time, by the loop and by the 기기 동기화 commands, against the paired
//! origin with this device's token.
//!
//! - **When.** While sync is `on`: as the app opens, within about five
//!   seconds of a change (the loop looks for marks every five seconds and
//!   gathers what it finds into one round), every two minutes, and when the
//!   person presses 지금 동기화. A failed round waits 30 seconds, then twice
//!   as long each time up to 15 minutes; 지금 동기화 does not wait.
//! - **Off means nothing.** In any other state the loop makes no request
//!   (I1, I12): once it has read the state it sleeps until a command wakes
//!   it. A missing token (a Linux development build after a reboot,
//!   PHASE5-PLAN R8) waits for the person the same way.
//! - **Maintenance.** A round holds the operation gate's shared lease;
//!   backup, restore, an update and exit close the runner, which drops a
//!   round in flight at its next request (a round is safe to drop between
//!   its transactions: I7, and an unfinished push is pulled back next time)
//!   and starts none until it reopens.
//! - **After a round.** The files of notices another device deleted for
//!   good are removed once the store is released; extensions another device
//!   turned off stop their work here as turning them off here does; open
//!   screens hear `device-sync://changed` when the round wrote anything and
//!   `device-sync://status` whenever the status moves.
//! - **AI jobs** (PHASE8-PLAN §2.5, B36). In a Rhythm 계정 each round's
//!   `GET /v1/status` also says whether the server runs AI jobs, and while
//!   an AI job this device asked for is open the loop runs a round every
//!   [`FOLLOW`] instead of every two minutes, so the answer arrives soon.
//! - **빨리 받기** (PHASE8-PLAN §2.2, F2a). Beside the loop, a device of a
//!   Rhythm 계정 keeps one `GET /v1/events` open while sync is on (a phone
//!   only while the app is in front) and runs a round as soon as the
//!   server's head moves or its core waits for the key this device supplies
//!   (`runner/listen.rs`). A device not logged in sends no such request.
//! - **No pairing.** A device joins by logging in (DECISIONS U48); a profile
//!   left paired with a code reads as not connected at the start
//!   ([`DeviceSync::leave_pairing`]). Rounds of a device without a login
//!   remain for a server's core and the tests' one-space servers.
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use rhythm_device_sync::wire::{ErrorCode, KeyState, KeySupply};
use serde::Serialize;
use tokio::sync::Notify;
use tokio::time::Instant;

use super::account::{AccountVault, Login, LoginError};
use super::http::{Clients, HttpTransport};
use super::link::Link;
use super::local_backup::{self, DeviceSyncBackup};
use super::origin::Origin;
use super::records::{registry, take_unused_files};
use super::round::TOO_LARGE;
use super::round::{round, Outcome, RoundError};
use super::token::{Token, TokenError, TokenVault};
use super::transport::{Remote, RemoteError, Transport};
use crate::archive::cybercampus::server::{ServerLogin, SECRET as CYBERCAMPUS_SECRET};
use crate::operation_gate::AdmissionGate;
use crate::storage::device_sync::{SyncConfig, SyncState};
use crate::storage::Store;

/// How often the loop looks for changes to push while sync is on.
pub(crate) const POLL: Duration = Duration::from_secs(5);
/// How often a round runs without changes, to receive other devices'.
pub(crate) const PERIODIC: Duration = Duration::from_secs(2 * 60);
/// How often a round runs while an AI job this device asked for is open.
pub(crate) const FOLLOW: Duration = Duration::from_secs(3);
/// The first wait after a failed round; it doubles up to [`LONGEST_WAIT`].
pub(crate) const FIRST_WAIT: Duration = Duration::from_secs(30);
pub(crate) const LONGEST_WAIT: Duration = Duration::from_secs(15 * 60);
/// A clock this far from the server's is shown (PHASE5-PLAN §2.5).
const CLOCK_TOLERANCE_MS: i64 = 5 * 60 * 1000;
/// An account's sync reads as cut (동기화가 끊겼습니다) after this long
/// without a round that went through (PHASE8-PLAN §2.8).
const DISCONNECTED_AFTER_MS: i64 = 5 * 60 * 1000;

/// The wait before the next attempt after `failures` failed rounds in a
/// row (at least one).
pub(crate) fn backoff(failures: u32) -> Duration {
    let doublings = failures.saturating_sub(1).min(16);
    FIRST_WAIT.saturating_mul(1 << doublings).min(LONGEST_WAIT)
}

/// How the runner reaches a server origin.
pub(crate) trait Connect: Send + Sync + 'static {
    type Transport: Transport + 'static;
    fn connect(&self, origin: &Origin) -> Self::Transport;
}

impl Connect for Clients {
    type Transport = HttpTransport;

    fn connect(&self, origin: &Origin) -> HttpTransport {
        self.to(origin)
    }
}

/// What the runner tells the rest of the app.
pub(crate) trait Events: Send + Sync + 'static {
    /// The status moved (`device-sync://status`).
    fn status(&self, status: &DeviceSyncStatus);
    /// A round wrote records here (`device-sync://changed`): open screens
    /// read again.
    fn changed(&self, changed: &DeviceSyncChanged);
    /// Every extension and whether it is on, read with the store locked.
    fn extensions(&self, store: &Store) -> Vec<(String, bool)>;
    /// Stops the work of extensions a round turned off, as turning them off
    /// here does (`extensions::Registry::stop_work`); the store is locked,
    /// as it is when an extension is turned off here.
    fn turned_off(&self, store: &Store, ids: &[String]);
}

/// Why rounds are not going well: the last attempt's failure while sync is
/// `on`. The states that need the person (`choose`, `upgrade`, `revoked`,
/// `stopped`) speak for themselves; `stopped` also names a problem when
/// the server refused this device's changes ([`Problem::of_stop`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Problem {
    /// The server could not be reached (오프라인).
    Offline,
    /// The server does not know this device's token.
    Unauthorized,
    /// The OS credential store has no token for the server.
    NoToken,
    /// This device has no OS credential store the app can use.
    NoTokenStore,
    /// The answer was not protocol v1: no sync server at the address, or a
    /// redirect (never followed).
    NotAServer,
    /// The server refused or failed for its own reasons.
    Server,
    /// What this device has to push is over the server's limit: a record
    /// over the body limit, or a batch over what the server takes in parts
    /// (in `stopped`).
    TooLarge,
    /// Other devices pushed faster than this one could merge.
    Busy,
    /// This device's storage failed.
    Storage,
}

impl Problem {
    #[cfg(test)]
    pub(crate) const ALL: [Self; 9] = [
        Self::Offline,
        Self::Unauthorized,
        Self::NoToken,
        Self::NoTokenStore,
        Self::NotAServer,
        Self::Server,
        Self::TooLarge,
        Self::Busy,
        Self::Storage,
    ];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Offline => "offline",
            Self::Unauthorized => "unauthorized",
            Self::NoToken => "no_token",
            Self::NoTokenStore => "no_token_store",
            Self::NotAServer => "not_a_server",
            Self::Server => "server",
            Self::TooLarge => "too_large",
            Self::Busy => "busy",
            Self::Storage => "storage",
        }
    }

    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Offline => "서버에 연결하지 못했습니다. 네트워크가 돌아오면 다시 맞춥니다.",
            Self::Unauthorized => {
                "서버가 이 기기를 알아보지 못합니다. 로그아웃한 뒤 다시 로그인해 주세요."
            }
            Self::NoToken => {
                "이 기기에 동기화 토큰이 없습니다. 로그아웃한 뒤 다시 로그인해 주세요."
            }
            Self::NoTokenStore => "이 기기에는 동기화 토큰을 둘 운영체제 보안 저장소가 없습니다.",
            Self::NotAServer => "기기 동기화 서버의 응답이 아닙니다. 잠시 뒤 다시 맞춥니다.",
            Self::Server => "서버가 요청을 처리하지 못했습니다. 잠시 뒤 다시 맞춥니다.",
            Self::TooLarge => "올릴 변경이 서버의 한도보다 큽니다.",
            Self::Busy => {
                "다른 기기가 계속 올리고 있어 이번에는 맞추지 못했습니다. 곧 다시 맞춥니다."
            }
            Self::Storage => "이 기기의 저장소 오류로 동기화하지 못했습니다.",
        }
    }

    /// Whether only the person can end it: rounds wait for a command.
    fn waits_for_person(self) -> bool {
        matches!(self, Self::NoToken | Self::NoTokenStore)
    }

    /// The problem a failed round left in the config row, read back after
    /// the app opens again (`round.rs` writes a `RoundError`'s debug form).
    pub(crate) fn of_last_error(text: &str) -> Option<Self> {
        if text.starts_with("Offline") {
            Some(Self::Offline)
        } else if text.starts_with("Refused(Unauthorized)") {
            Some(Self::Unauthorized)
        } else if text.starts_with("Refused(TooLarge)") {
            Some(Self::TooLarge)
        } else if text.starts_with("Refused(") {
            Some(Self::Server)
        } else if text.starts_with("Malformed(") {
            Some(Self::NotAServer)
        } else {
            None
        }
    }

    /// Why a device stopped, when the server refused its changes or one of
    /// its records is over the limit (DECISIONS D67): `too_large` for their
    /// size, `server` for their form. `None` for a stop because the
    /// server's records cannot be applied here.
    pub(crate) fn of_stop(text: &str) -> Option<Self> {
        if text.starts_with("Refused(TooLarge)") || text.starts_with(&format!("{TOO_LARGE}(")) {
            Some(Self::TooLarge)
        } else if text.starts_with("Refused(InvalidRequest)") {
            Some(Self::Server)
        } else {
            None
        }
    }
}

/// What 설정 › 기기 동기화 shows. Never the token.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct DeviceSyncStatus {
    /// `off`, `on`, `paused`, `choose`, `upgrade`, `revoked` or `stopped`.
    pub(crate) state: &'static str,
    /// A server is paired: its origin is saved.
    pub(crate) paired: bool,
    pub(crate) origin: Option<String>,
    /// The name this device paired under.
    pub(crate) device_name: Option<String>,
    /// A round is running now (동기화 중).
    pub(crate) syncing: bool,
    /// The last round could not reach the server (오프라인).
    pub(crate) offline: bool,
    /// Changes of this device not pushed yet.
    pub(crate) pending: u64,
    /// Values this device lost and has not reverted.
    pub(crate) conflicts: u64,
    pub(crate) last_success_at: Option<String>,
    pub(crate) last_attempt_at: Option<String>,
    /// Why rounds are failing while sync is on.
    pub(crate) problem: Option<&'static str>,
    /// What to tell the person about the state or the problem, in Korean.
    pub(crate) message: Option<&'static str>,
    /// This device can keep a token in its OS credential store.
    pub(crate) token_storage: bool,
    /// The OS credential store holds a token for the paired server.
    pub(crate) token_saved: bool,
    /// This device's clock minus the server's, in whole minutes, when they
    /// differ by more than five ("이 기기의 시계가 서버와 N분 다릅니다").
    pub(crate) clock_skew_minutes: Option<i64>,
    /// In `choose`, what was restored: `restored` (a backup on this device:
    /// 이 기기를 서버에 맞추기 or 복원한 자료를 서버에 올리기),
    /// `server_restored` (the server went back to a backup: 이 기기를 서버에
    /// 맞추기 or 이 기기의 자료를 서버에 올리기) or `rejoined` (the server went
    /// back while this device was disconnected, and it paired again; DECISIONS
    /// D70: the same two choices).
    pub(crate) choose_reason: Option<&'static str>,
    /// The newest local backup a choice made first (합치기, 서버 자료로 시작,
    /// 이 기기를 서버에 맞추기), to restore from 설정 › 백업.
    pub(crate) local_backup: Option<DeviceSyncBackup>,
    /// The Rhythm 계정 this device logged in to; absent for a device paired
    /// with a code (whose status stays as it was) and one never paired.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) account: Option<DeviceSyncAccount>,
}

/// The account a logged-in device belongs to (PHASE8-PLAN §2.8). Never the
/// account key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct DeviceSyncAccount {
    /// The account's name (아이디).
    pub(crate) name: String,
    /// This device sends the account key when the server's core needs it
    /// (off after 서버에서 열쇠 지우기, until 열쇠 보내기).
    pub(crate) supply_key: bool,
    /// Whether the server's core held the account key at the last look:
    /// `held` (서버 작업 동작 중) or `needed` (열쇠를 기다리는 중); none
    /// before this device has asked since the app opened.
    pub(crate) server_key: Option<&'static str>,
    /// The server refused this device's key as not the account's: another
    /// device set a new key (로그아웃 then 로그인 mends it).
    pub(crate) key_refused: bool,
    /// A device of the account asked the server to forget the key
    /// (서버에서 열쇠 지우기): no device supplies it until one presses 열쇠
    /// 보내기, as last heard.
    pub(crate) key_forgotten: bool,
    /// The account's 사이버캠퍼스 on its server, as last heard: present
    /// while the account keeps the eClass login there (B35).
    pub(crate) server_campus: Option<ServerCampus>,
    /// Sync is on and no round went through for more than five minutes
    /// (동기화가 끊겼습니다 · 마지막 동기화 N분 전, from `last_success_at`).
    pub(crate) disconnected: bool,
}

/// The server's 사이버캠퍼스 for a device whose account keeps the eClass
/// login there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ServerCampus {
    /// When the server's last fetch went through (RFC 3339): what the
    /// sidebar's 마지막 확인 reads on such a device, whose own source never
    /// fetches. None before the server's first, or before this device heard.
    pub(crate) last_success_at: Option<String>,
}

/// What a round wrote here, for the screens that read again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct DeviceSyncChanged {
    pub(crate) pulled: usize,
    pub(crate) written: usize,
    pub(crate) pushed: usize,
    pub(crate) conflicts: usize,
    /// Plans whose blocks ahead gave way to another plan's: 다시 맞추기 필요.
    pub(crate) replan: Vec<String>,
    /// Terms whose dates overlap now.
    pub(crate) overlapping_terms: Vec<[String; 2]>,
}

/// How a round went, for the runner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Ran {
    Done(Outcome),
    Failed(Problem),
    /// The server's answer moved the state to one that needs the person
    /// (`choose`, `upgrade`, `revoked`, `stopped`).
    NeedsPerson,
    /// Sync is not on: no request was made.
    NotOn,
    /// Maintenance, exit, a pause or a disconnect stopped it.
    Cancelled,
}

/// The runner's memory of the rounds since the app opened.
#[derive(Default)]
struct Live {
    syncing: bool,
    failures: u32,
    retry_at: Option<Instant>,
    last_round: Option<Instant>,
    problem: Option<Problem>,
    clock_skew_ms: Option<i64>,
    clock_checked: bool,
    /// The token of an origin, once read from the credential store.
    token: Option<(String, Option<Token>)>,
    /// The account login of an origin, once read from the credential store.
    login: Option<(String, Option<Login>)>,
    /// Whether the account's core held the key at the last look.
    server_key: Option<KeyState>,
    /// The server refused this device's account key.
    key_refused: bool,
    /// What the account's server said of its AI at the last look.
    server_ai: Option<Option<rhythm_device_sync::wire::ServerAi>>,
    /// Whether the account's server pushes the shared feed's new notices,
    /// as it said at the last look (E1).
    server_feed: Option<bool>,
    /// A device of the account asked the server to forget the key
    /// (서버에서 열쇠 지우기): no runner supplies it until 열쇠 보내기.
    key_forgotten: bool,
}

/// Closing for maintenance and exit.
#[derive(Default)]
struct Stop {
    closed: AtomicBool,
    shutdown: AtomicBool,
    notify: Notify,
}

impl Stop {
    fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }

    fn reopen(&self) {
        if !self.shutdown.load(Ordering::Acquire) {
            self.closed.store(false, Ordering::Release);
        }
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    async fn closed(&self) {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.is_closed() {
                return;
            }
            notified.await;
        }
    }
}

/// What the loop does next.
enum Next {
    After(Duration),
    /// Sleep until a command wakes the loop.
    Wake,
}

/// Device sync's runner: the loop, the rounds and what they leave.
pub(crate) struct DeviceSync<C: Connect = Link> {
    connect: C,
    pub(crate) tokens: TokenVault,
    /// The account logins, in the store the tokens are in.
    pub(crate) logins: AccountVault,
    pub(crate) store: Arc<Mutex<Store>>,
    data_root: PathBuf,
    pub(crate) gate: Arc<AdmissionGate>,
    events: Box<dyn Events>,
    /// One round at a time.
    rounds: tokio::sync::Mutex<()>,
    /// One change of the pairing or the state at a time.
    pub(crate) changes: tokio::sync::Mutex<()>,
    wake: Notify,
    /// Stops the round in flight (a pause, a disconnect).
    interrupt: Notify,
    stop: Stop,
    /// What the events listener waits on (`runner/listen.rs`): a command
    /// woke the runner, or the app came to the front.
    listen_wake: Notify,
    /// Drops the listener's request in flight: the app went to the back.
    hush: Notify,
    /// The app is in front (always on a desktop; a phone between its
    /// resume and its pause).
    front: AtomicBool,
    /// A listener runs: one at a time.
    listening: AtomicBool,
    live: Mutex<Live>,
    /// Where the account keeps the eClass login, shared with 사이버캠퍼스
    /// (`archive::cybercampus::server`): an account's rounds ask.
    campus: OnceLock<Arc<ServerLogin>>,
}

impl<C: Connect> DeviceSync<C> {
    pub(crate) fn new(
        connect: C,
        tokens: TokenVault,
        store: Arc<Mutex<Store>>,
        data_root: PathBuf,
        gate: Arc<AdmissionGate>,
        events: Box<dyn Events>,
    ) -> Self {
        Self {
            connect,
            logins: tokens.account_vault(),
            tokens,
            store,
            data_root,
            gate,
            events,
            rounds: tokio::sync::Mutex::new(()),
            changes: tokio::sync::Mutex::new(()),
            wake: Notify::new(),
            interrupt: Notify::new(),
            stop: Stop::default(),
            listen_wake: Notify::new(),
            hush: Notify::new(),
            front: AtomicBool::new(true),
            listening: AtomicBool::new(false),
            live: Mutex::new(Live::default()),
            campus: OnceLock::new(),
        }
    }

    /// Shares with 사이버캠퍼스 what this device knows of where its
    /// account keeps the eClass login.
    pub(crate) fn follow_campus(&self, login: Arc<ServerLogin>) {
        let _ = self.campus.set(login);
    }

    /// The account keeps the eClass login on its server, as last heard
    /// (B35): its server fetches 사이버캠퍼스 for every device of it.
    pub(crate) fn campus_on_server(&self) -> bool {
        self.campus
            .get()
            .is_some_and(|campus| campus.on_server() == Some(true))
    }

    /// Whether the account's server pushes the account's phones the shared
    /// feed's new notices (`serve --feed`, PHASE8-PLAN E1), as it said in
    /// `GET /v1/status` at the last round; `None` before the first answer
    /// since the app opened.
    pub(crate) fn feed_on_server(&self) -> Option<bool> {
        self.live().server_feed
    }

    /// Forgets where the account keeps the eClass login: another login, or
    /// none.
    fn forget_campus(&self) {
        if let Some(campus) = self.campus.get() {
            campus.note(None);
        }
    }

    fn live(&self) -> MutexGuard<'_, Live> {
        self.live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Runs `work` on the locked store; the guard is gone when it returns,
    /// so no request waits with the store locked (I13).
    pub(crate) fn with_store<T>(
        &self,
        work: impl FnOnce(&Store) -> Result<T, String>,
    ) -> Result<T, String> {
        let store = self
            .store
            .lock()
            .map_err(|_| "로컬 저장소에 접근할 수 없습니다.".to_owned())?;
        work(&store)
    }

    pub(crate) fn connect(&self, origin: &Origin) -> C::Transport {
        self.connect.connect(origin)
    }

    /// The data folder: the local backups go in it.
    pub(crate) fn data_root(&self) -> &std::path::Path {
        &self.data_root
    }

    /// Every extension and whether it is on, before a round or a choice
    /// writes: [`DeviceSync::settle`] compares with it.
    pub(crate) fn extensions_now(&self) -> Vec<(String, bool)> {
        self.with_store(|store| Ok(self.events.extensions(store)))
            .unwrap_or_default()
    }

    /// After a choice wrote records here (서버에 맞추기, 서버 자료로 시작,
    /// 복원한 자료를 올리기), as after a round: the files of notices deleted for
    /// good go, extensions it turned off stop their work, and open screens
    /// hear what changed.
    pub(crate) async fn settle(&self, before: &[(String, bool)], outcome: &Outcome) {
        self.release_files().await;
        self.announce_written(before, outcome);
    }

    fn announce_written(&self, before: &[(String, bool)], outcome: &Outcome) {
        if outcome.written == 0 {
            return;
        }
        let _ = self.with_store(|store| {
            let now = self.events.extensions(store);
            let off: Vec<String> = before
                .iter()
                .filter(|(id, on)| *on && now.iter().any(|(other, on)| other == id && !on))
                .map(|(id, _)| id.clone())
                .collect();
            if !off.is_empty() {
                self.events.turned_off(store, &off);
            }
            Ok(())
        });
        self.events.changed(&DeviceSyncChanged {
            pulled: outcome.pulled,
            written: outcome.written,
            pushed: outcome.pushed,
            conflicts: outcome.conflicts,
            replan: outcome.replan.clone(),
            overlapping_terms: outcome
                .overlapping_terms
                .iter()
                .map(|(a, b)| [a.clone(), b.clone()])
                .collect(),
        });
    }

    /// Wakes the loop and the events listener: the state may have moved.
    pub(crate) fn wake(&self) {
        self.wake.notify_one();
        self.listen_wake.notify_one();
    }

    /// Stops the round in flight, if any.
    pub(crate) fn interrupt(&self) {
        self.interrupt.notify_waiters();
    }

    /// Backup, restore or an update: the round in flight stops and none
    /// starts until [`DeviceSync::reopen`].
    pub(crate) fn close(&self) {
        self.stop.close();
    }

    pub(crate) fn reopen(&self) {
        self.stop.reopen();
        self.wake();
    }

    /// Exit: as [`DeviceSync::close`], for good; the loop ends.
    pub(crate) fn shutdown(&self) {
        self.stop.shutdown.store(true, Ordering::Release);
        self.stop.close();
        self.wake();
    }

    /// Keeps rounds from starting while the pairing goes (이 기기 연결 끊기).
    pub(crate) async fn hold_rounds(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.rounds.lock().await
    }

    pub(crate) fn announce_status(&self, status: &DeviceSyncStatus) {
        self.events.status(status);
    }

    /// Records here changed outside a round (내 값으로 되돌리기).
    pub(crate) fn announce_changed(&self, changed: &DeviceSyncChanged) {
        self.events.changed(changed);
    }

    /// Waits up to `limit` for the round in flight to end.
    pub(crate) async fn wait_idle(&self, limit: Duration) {
        let _ = tokio::time::timeout(limit, self.rounds.lock()).await;
    }

    /// Forgets the token and the rounds' memory: after pairing, merging or
    /// disconnecting.
    pub(crate) fn reset(&self, token: Option<(String, Option<Token>)>) {
        *self.live() = Live {
            token,
            ..Live::default()
        };
        self.forget_campus();
    }

    /// The token for `origin`, read once from the credential store.
    pub(crate) fn token(&self, origin: &Origin) -> Result<Option<Token>, TokenError> {
        if let Some((cached, token)) = &self.live().token {
            if cached == origin.as_str() {
                return Ok(token.clone());
            }
        }
        let token = self.tokens.load(origin.as_str())?;
        self.live().token = Some((origin.as_str().to_owned(), token.clone()));
        Ok(token)
    }

    /// The account login for `origin`, read once from the credential store:
    /// none for a server's core, which logs in nowhere.
    pub(crate) fn login(&self, origin: &Origin) -> Result<Option<Login>, LoginError> {
        if let Some((cached, login)) = &self.live().login {
            if cached == origin.as_str() {
                return Ok(login.clone());
            }
        }
        let login = self.logins.load(origin.as_str())?;
        self.live().login = Some((origin.as_str().to_owned(), login.clone()));
        Ok(login)
    }

    /// Whether this device is logged in to a Rhythm 계정 (PHASE8-PLAN §2.1): its account's server
    /// then runs 다시 맞추기 detection and the 과부하 주 check and pushes the computed alerts to
    /// the phones (B38). A paired origin's login is read once from the credential store, as the
    /// status reads it; a device that never paired reads nothing.
    pub(crate) fn on_account(&self) -> bool {
        let Ok(config) = self.with_store(Store::device_sync_config) else {
            return false;
        };
        let Some(origin) = config.origin.as_deref().and_then(Origin::stored) else {
            return false;
        };
        // As the status reads it: never from a credential store that is not there.
        self.tokens.available() && matches!(self.login(&origin), Ok(Some(_)))
    }

    /// Pairing with a code (짝짓기) is gone from the app (DECISIONS U48): a
    /// profile left paired so, or one whose account login is gone from the
    /// credential store, reads as not connected, so its person can log in.
    /// Run at the app's start before the loop's first look: the token goes
    /// from the credential store and sync turns off as 이 기기 연결 끊기
    /// leaves it, keeping every record and the base of the next merge (D66),
    /// with no request (the old server is not asked to revoke this device).
    /// A credential store that cannot say now (Linux's Secret Service
    /// missing or locked) leaves it for the next start; a server's core,
    /// paired with its own origin and logged in nowhere, never comes here.
    /// True when it left a pairing.
    pub(crate) async fn leave_pairing(&self) -> bool {
        let Ok(_lease) = self.gate.shared().await else {
            return false;
        };
        let _change = self.changes.lock().await;
        let Ok(config) = self.with_store(Store::device_sync_config) else {
            return false;
        };
        let Some(origin) = config.origin else {
            return false;
        };
        if origin == super::CORE_ORIGIN || !self.tokens.available() || !self.logins.available() {
            return false;
        }
        if !matches!(self.logins.load(&origin), Ok(None)) {
            return false;
        }
        self.interrupt();
        let _rounds = self.hold_rounds().await;
        if !matches!(
            self.tokens.delete(&origin),
            Ok(()) | Err(TokenError::Unavailable)
        ) {
            return false;
        }
        if self.with_store(Store::device_sync_disconnect).is_err() {
            return false;
        }
        self.reset(None);
        self.announce();
        true
    }

    /// Remembers the login just saved (or deleted) for `origin`.
    pub(crate) fn remember_login(&self, origin: &Origin, login: Option<Login>) {
        self.live().login = Some((origin.as_str().to_owned(), login));
        self.forget_campus();
    }

    /// Notes whether the account's core holds the key, as the server just
    /// said, and whether it refused this device's.
    pub(crate) fn note_key(&self, key: KeyState, refused: bool) {
        let mut live = self.live();
        live.server_key = Some(key);
        live.key_refused = refused;
    }

    /// Notes what the server said of the key without a supply (its status
    /// or its events): whether the core holds it and whether the account
    /// asked the server to forget it. True when that moved.
    pub(crate) fn note_heard_key(&self, key: KeyState, forgotten: bool) -> bool {
        let mut live = self.live();
        let moved = live.server_key != Some(key) || live.key_forgotten != forgotten;
        live.server_key = Some(key);
        live.key_forgotten = forgotten;
        moved
    }

    /// Before an account's round: reads the server's status (and its clock)
    /// and, when the account's core waits for the key and this device
    /// supplies it, sends the key (PHASE8-PLAN §2.3 "열쇠 공급"). A failure
    /// here leaves the round to say what went wrong.
    async fn keep_key<T: Transport>(&self, remote: &Remote<'_, T>, login: &Login) {
        let Ok(status) = remote.account_status().await else {
            return;
        };
        {
            let mut live = self.live();
            live.server_ai = Some(status.ai.clone());
            live.server_feed = Some(status.feed_alerts);
            live.key_forgotten = status.key_forgotten;
        }
        self.note_clock(status.status.server_time_ms);
        let (mut key, mut refused) = (status.key, false);
        // A key the account's devices asked the server to forget stays
        // forgotten until a person sends it again (열쇠 보내기, `resume`).
        if key == KeyState::Needed && login.supply && !status.key_forgotten {
            match remote
                .supply_key(&KeySupply {
                    key: login.key.clone(),
                    resume: false,
                })
                .await
            {
                Ok(answer) => key = answer.key,
                Err(RemoteError::Refused(ErrorCode::KeyMismatch)) => refused = true,
                Err(_) => {}
            }
        }
        self.note_key(key, refused);
    }

    /// Before an account's round, while 사이버캠퍼스 is on here: asks the
    /// server whether the account's eClass login is on it, so this device
    /// does not fetch what the server fetches (PHASE8-PLAN §2.2). Once it is
    /// known to be, the core's status answers instead, in the same one
    /// request, and also says when the server last fetched (the sidebar's
    /// 마지막 확인, F2a); a core that is away, says the login is gone or has
    /// 사이버캠퍼스 off, and the first look, ask the secrets. A failure leaves
    /// what was heard before.
    async fn keep_campus<T: Transport>(&self, remote: &Remote<'_, T>) {
        use rhythm_device_sync::wire::core_jobs::CybercampusState;
        let Some(campus) = self.campus.get() else {
            return;
        };
        let on = self
            .with_store(|store| store.enabled(crate::extensions::CYBERCAMPUS))
            .unwrap_or(false);
        if !on {
            return;
        }
        if campus.on_server() == Some(true) {
            if let Ok(status) = remote.core_status().await {
                if !matches!(
                    status.cybercampus.state,
                    CybercampusState::Off | CybercampusState::NoLogin
                ) {
                    campus.note_job(&status.cybercampus);
                    return;
                }
            }
        }
        if let Ok(secrets) = remote.secrets().await {
            let on_server = secrets
                .iter()
                .any(|secret| secret.name == CYBERCAMPUS_SECRET);
            campus.note(Some(on_server));
        }
    }

    /// Notes the server's clock against this device's: for the status, and
    /// for the repair after a merge, which decides which blocks have started
    /// by the server's time (DECISIONS D72; `Store::device_sync_server_offset`).
    pub(crate) fn note_clock(&self, server_time_ms: i64) {
        let here = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| {
                i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
            });
        let skew = here.saturating_sub(server_time_ms);
        {
            let mut live = self.live();
            live.clock_skew_ms = Some(skew);
            live.clock_checked = true;
        }
        let _ = self.with_store(|store| {
            store.device_sync_set_server_offset(skew.saturating_neg());
            Ok(())
        });
    }

    /// The loop, from the app's start to its exit.
    pub(crate) async fn run(self: Arc<Self>) {
        loop {
            if self.stop.shutdown.load(Ordering::Acquire) {
                return;
            }
            let next = self.tick().await;
            if self.stop.shutdown.load(Ordering::Acquire) {
                return;
            }
            match next {
                Next::After(wait) => {
                    tokio::select! {
                        () = self.wake.notified() => {}
                        () = tokio::time::sleep(wait) => {}
                    }
                }
                Next::Wake => self.wake.notified().await,
            }
        }
    }

    /// One look: a round when one is due, and when to look again.
    async fn tick(&self) -> Next {
        if self.stop.is_closed() {
            return Next::After(POLL);
        }
        let Ok(_lease) = self.gate.shared().await else {
            return Next::After(POLL);
        };
        let looked = self.with_store(|store| {
            let state = store.device_sync_config()?.state;
            let (pending, following) = if state == SyncState::On {
                store
                    .device_sync_read(|connection| {
                        Ok((pending(connection)?, following(connection)?))
                    })
                    .map_err(|error: rusqlite::Error| error.to_string())?
            } else {
                (false, false)
            };
            Ok((state, pending, following))
        });
        let Ok((state, pending, following)) = looked else {
            return Next::After(POLL);
        };
        if state != SyncState::On {
            return Next::Wake;
        }
        let now = Instant::now();
        let (due, measure) = {
            let live = self.live();
            if live.problem.is_some_and(Problem::waits_for_person) {
                return Next::Wake;
            }
            if let Some(retry_at) = live.retry_at {
                if now < retry_at {
                    return Next::After(retry_at - now);
                }
            }
            let every = if following { FOLLOW } else { PERIODIC };
            let periodic = live.last_round.is_none_or(|last| now >= last + every);
            (pending || periodic, !live.clock_checked)
        };
        let look = if following { FOLLOW } else { POLL };
        if !due {
            let last = self.live().last_round.unwrap_or(now);
            let every = if following { FOLLOW } else { PERIODIC };
            return Next::After(look.min((last + every).saturating_duration_since(now)));
        }
        self.sync_once(measure).await;
        Next::After(look)
    }

    /// One round now, after any in flight; `measure` reads the server's
    /// clock first. The caller holds an operation-gate lease.
    pub(crate) async fn sync_once(&self, measure: bool) -> Ran {
        let _round = self.rounds.lock().await;
        // Listening before the state is read: a pause, a disconnect or a
        // choice that moves the state after this read interrupts the round
        // before its first request (I1; review 9). `notify_waiters` reaches
        // every `Notified` made before it, polled or not.
        let interrupted = self.interrupt.notified();
        tokio::pin!(interrupted);
        interrupted.as_mut().enable();
        let config = match self.with_store(|store| store.device_sync_config()) {
            Ok(config) => config,
            Err(_) => return self.failed(Problem::Storage),
        };
        if config.state != SyncState::On {
            return Ran::NotOn;
        }
        let Some(origin) = config.origin.as_deref().and_then(Origin::stored) else {
            return self.failed(Problem::Storage);
        };
        let token = match self.token(&origin) {
            Ok(Some(token)) => token,
            Ok(None) => return self.failed(Problem::NoToken),
            Err(_) => return self.failed(Problem::NoTokenStore),
        };
        // An account's device also keeps the server's core supplied with the
        // account key; a server's core has no login.
        let login = self.login(&origin).ok().flatten();
        let transport = self.connect.connect(&origin);
        let remote = Remote {
            transport: &transport,
            token: token.expose(),
        };
        let before = self.extensions_now();
        self.live().syncing = true;
        self.announce();
        let work = async {
            if let Some(login) = &login {
                self.keep_key(&remote, login).await;
                self.keep_campus(&remote).await;
            } else if measure {
                if let Ok(status) = remote.status().await {
                    self.note_clock(status.server_time_ms);
                }
            }
            round(&self.store, &remote).await
        };
        let result = tokio::select! {
            biased;
            () = self.stop.closed() => None,
            () = &mut interrupted => None,
            result = work => Some(result),
        };
        self.live().syncing = false;
        self.release_files().await;
        let ran = match result {
            None => Ran::Cancelled,
            Some(Ok(outcome)) => Ran::Done(outcome),
            Some(Err(error)) => match read_error(&error) {
                Ok(()) => Ran::NeedsPerson,
                Err(None) => Ran::NotOn,
                Err(Some(problem)) => return self.failed(problem),
            },
        };
        match &ran {
            Ran::Done(outcome) => {
                self.announce_written(&before, outcome);
                self.note(None);
            }
            Ran::NeedsPerson => {
                let mut live = self.live();
                live.failures = 0;
                live.retry_at = None;
                live.problem = None;
                drop(live);
                self.announce();
            }
            _ => self.announce(),
        }
        ran
    }

    fn failed(&self, problem: Problem) -> Ran {
        self.note(Some(problem));
        Ran::Failed(problem)
    }

    /// Remembers how a round went (`None`: it succeeded) and announces the
    /// status.
    fn note(&self, problem: Option<Problem>) {
        let now = Instant::now();
        {
            let mut live = self.live();
            live.last_round = Some(now);
            live.problem = problem;
            if problem.is_some() {
                live.failures = live.failures.saturating_add(1);
                live.retry_at = Some(now + backoff(live.failures));
            } else {
                live.failures = 0;
                live.retry_at = None;
            }
        }
        self.announce();
    }

    /// Deletes the files the last round released, the store unlocked.
    pub(crate) async fn release_files(&self) {
        let files = self
            .with_store(|store| {
                store
                    .device_sync_write(|unit| take_unused_files(unit.connection))
                    .map_err(|error| error.to_string())
            })
            .unwrap_or_default();
        // The rows are gone, so a file left behind is only unused disk space.
        for path in files {
            let _ = tokio::fs::remove_file(self.data_root.join(path)).await;
        }
    }

    fn announce(&self) {
        if let Ok(status) = self.status() {
            self.events.status(&status);
        }
    }

    /// The status now.
    pub(crate) fn status(&self) -> Result<DeviceSyncStatus, String> {
        let (config, name, pending, conflicts) = self.with_store(|store| {
            let config = store.device_sync_config()?;
            let (name, pending, conflicts) = store
                .device_sync_read(counts)
                .map_err(|error: rusqlite::Error| error.to_string())?;
            Ok((config, name, pending, conflicts))
        })?;
        let origin = config.origin.as_deref().and_then(Origin::stored);
        let token_storage = self.tokens.available();
        let token_saved = match &origin {
            Some(origin) if token_storage => self.token(origin).ok().flatten().is_some(),
            _ => false,
        };
        let login = match &origin {
            Some(origin) if token_storage => self.login(origin).ok().flatten(),
            _ => None,
        };
        let cut = config.state == SyncState::On && disconnected(&config);
        let live = self.live();
        let problem = match config.state {
            SyncState::On => live.problem.or_else(|| {
                // After the app opens again: the last round's failure.
                (live.last_round.is_none())
                    .then(|| {
                        config
                            .last_error
                            .as_deref()
                            .and_then(Problem::of_last_error)
                    })
                    .flatten()
            }),
            SyncState::Stopped => config.last_error.as_deref().and_then(Problem::of_stop),
            _ => None,
        };
        let problem = match (config.state, origin.is_some(), token_saved) {
            (SyncState::On | SyncState::Paused, true, false) if token_storage => {
                Some(Problem::NoToken)
            }
            (SyncState::On | SyncState::Paused, true, false) => Some(Problem::NoTokenStore),
            _ => problem,
        };
        let message = match config.state {
            // The stop's own words, which say why when the problem does.
            SyncState::Stopped => state_message(&config),
            _ => problem
                .map(|problem| match problem {
                    // Linux's Secret Service says whether it is missing or locked.
                    Problem::NoTokenStore => {
                        self.tokens.closed_reason().unwrap_or(problem.message())
                    }
                    _ => problem.message(),
                })
                .or_else(|| state_message(&config)),
        };
        let choose_reason = (config.state == SyncState::Choose).then(|| {
            if config.rejoined() {
                "rejoined"
            } else if config.server_restored() {
                "server_restored"
            } else {
                "restored"
            }
        });
        Ok(DeviceSyncStatus {
            state: config.state.as_str(),
            paired: config.origin.is_some(),
            origin: config.origin.clone(),
            device_name: name,
            syncing: live.syncing,
            offline: problem == Some(Problem::Offline),
            pending,
            conflicts,
            last_success_at: config.last_success_at,
            last_attempt_at: config.last_attempt_at,
            problem: problem.map(Problem::as_str),
            message,
            token_storage,
            token_saved,
            clock_skew_minutes: live
                .clock_skew_ms
                .filter(|skew| skew.abs() > CLOCK_TOLERANCE_MS)
                .map(|skew| skew / 60_000),
            choose_reason,
            local_backup: local_backup::newest(&self.data_root),
            account: login.map(|login| DeviceSyncAccount {
                name: login.name,
                supply_key: login.supply,
                server_key: live.server_key.map(|key| match key {
                    KeyState::Held => "held",
                    KeyState::Needed => "needed",
                }),
                key_refused: live.key_refused,
                key_forgotten: live.key_forgotten,
                disconnected: cut,
                server_campus: self
                    .campus
                    .get()
                    .filter(|campus| campus.on_server() == Some(true))
                    .map(|campus| ServerCampus {
                        last_success_at: campus.last_success(),
                    }),
            }),
        })
    }
}

/// Whether an account's sync, while on, has gone more than five minutes
/// without a round that went through: since the last success, or since it
/// was turned on when a round was tried and none went through yet.
fn disconnected(config: &SyncConfig) -> bool {
    let millis = |text: &Option<String>| {
        text.as_deref()
            .and_then(|text| chrono::DateTime::parse_from_rfc3339(text).ok())
            .map(|time| time.timestamp_millis())
    };
    match (millis(&config.last_success_at), &config.last_attempt_at) {
        (Some(success), _) => {
            chrono::Utc::now().timestamp_millis() - success > DISCONNECTED_AFTER_MS
        }
        (None, Some(_)) => true,
        (None, None) => false,
    }
}

/// What a state tells the person, when it needs saying: in a Rhythm 계정's
/// words, the only way a device joins (DECISIONS U48).
pub(crate) fn state_message(config: &SyncConfig) -> Option<&'static str> {
    match config.state {
        SyncState::Off if config.origin.is_some() => Some(
            "로그인했습니다. 합치기를 누르면 이 기기를 로컬 백업한 뒤 이 기기의 자료와 계정의 자료를 합쳐 동기화를 시작합니다. 서버 자료로 시작할 수도 있습니다.",
        ),
        SyncState::Off | SyncState::On => None,
        SyncState::Paused => Some("일시 중지했습니다. 다시 켜면 그동안 바뀐 내용을 맞춥니다."),
        SyncState::Choose if config.rejoined() => Some(
            "로그아웃한 사이 서버를 백업으로 되돌려, 로그아웃하기 전에 맞춘 상태에서 이어 합칠 수 없습니다. 이 기기를 서버에 맞출지, 이 기기의 자료를 서버에 올릴지 골라 주세요.",
        ),
        SyncState::Choose if config.server_restored() => Some(
            "서버를 백업으로 되돌려 동기화를 멈췄습니다. 이 기기를 서버에 맞출지, 이 기기의 자료를 서버에 올릴지 골라 주세요.",
        ),
        SyncState::Choose => Some(
            "백업을 복원해 동기화를 멈췄습니다. 이 기기를 서버에 맞출지, 복원한 자료를 서버에 올릴지 골라 주세요.",
        ),
        SyncState::Upgrade => Some("앱을 업데이트해야 동기화가 이어집니다."),
        SyncState::Revoked => Some(
            "이 기기의 로그인이 끊겼습니다. 다시 쓰려면 로그아웃한 뒤 다시 로그인해 주세요.",
        ),
        SyncState::Stopped => Some(
            match config.last_error.as_deref().and_then(Problem::of_stop) {
                Some(Problem::TooLarge) => {
                    "올릴 변경 가운데 서버가 받을 수 있는 크기를 넘는 것이 있어 동기화를 멈췄습니다. 이 기기를 서버에 맞추면(먼저 로컬 백업을 만듭니다) 이어집니다."
                }
                Some(_) => {
                    "서버가 이 기기의 변경을 받지 않아 동기화를 멈췄습니다. 이 기기를 서버에 맞추면(먼저 로컬 백업을 만듭니다) 이어집니다."
                }
                None => {
                    "이 기기의 자료와 서버의 자료를 합칠 수 없어 동기화를 멈췄습니다. 이 기기를 서버에 맞추면(먼저 로컬 백업을 만듭니다) 이어집니다."
                }
            },
        ),
    }
}

/// How a failed round reads: `Ok` when the server moved the state to one
/// that needs the person, `Err(None)` when sync was not on, else the
/// problem.
fn read_error(error: &RoundError) -> Result<(), Option<Problem>> {
    match error {
        RoundError::NotOn(_) => Err(None),
        RoundError::Stopped(_)
        | RoundError::Refused(
            ErrorCode::EpochMismatch
            | ErrorCode::UpgradeRequired
            | ErrorCode::Revoked
            | ErrorCode::TooLarge
            | ErrorCode::InvalidRequest,
        ) => Ok(()),
        RoundError::Offline => Err(Some(Problem::Offline)),
        RoundError::Refused(ErrorCode::Unauthorized) => Err(Some(Problem::Unauthorized)),
        RoundError::Refused(_) => Err(Some(Problem::Server)),
        RoundError::Malformed(_) => Err(Some(Problem::NotAServer)),
        RoundError::Busy | RoundError::Changed => Err(Some(Problem::Busy)),
        RoundError::Store(_) => Err(Some(Problem::Storage)),
    }
}

/// Whether this device has a change to push: a mark of a record type this
/// build reads (a newer build's marks wait, `round.rs`).
fn pending(connection: &rusqlite::Connection) -> rusqlite::Result<bool> {
    let mut statement = connection.prepare_cached("SELECT DISTINCT type FROM device_sync_dirty")?;
    let types: Vec<String> = statement
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(types
        .iter()
        .any(|name| registry().iter().any(|kind| kind.name() == name)))
}

/// How the AI 도우미 reaches a Rhythm 계정's server: through this runner
/// (PHASE8-PLAN §2.5, B36).
impl<C: Connect> crate::assistant::jobs::Reach for DeviceSync<C> {
    fn account(&self) -> Option<crate::assistant::jobs::Account> {
        use crate::assistant::jobs::{Account, Known};
        let config = self.with_store(Store::device_sync_config).ok()?;
        let origin = config.origin.as_deref().and_then(Origin::stored)?;
        // Only a device logged in to an account: a paired one keeps its AI.
        self.login(&origin).ok().flatten()?;
        let live = self.live();
        Some(Account {
            sync_on: config.state == SyncState::On,
            ai: match &live.server_ai {
                None => Known::NotAsked,
                Some(None) => Known::Absent,
                Some(Some(ai)) => Known::Present(ai.clone()),
            },
            reachable: live.last_round.map(|_| live.problem.is_none()),
        })
    }

    fn round(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            if let Ok(_lease) = self.gate.shared().await {
                self.sync_once(false).await;
            }
        })
    }

    fn wake(&self) {
        DeviceSync::wake(self);
    }
}

/// Whether an AI job this device asked for is still open (B36): the loop
/// follows it with frequent rounds.
fn following(connection: &rusqlite::Connection) -> rusqlite::Result<bool> {
    let me = super::device_name(connection)?;
    crate::storage::ai_jobs::waiting_on(connection, &me)
}

/// This device's name, its unpushed changes and its unreverted conflicts.
fn counts(connection: &rusqlite::Connection) -> rusqlite::Result<(Option<String>, u64, u64)> {
    use rusqlite::OptionalExtension;
    let name: Option<String> = connection
        .query_row(
            "SELECT name FROM device_sync_device WHERE id=1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let pending: i64 =
        connection.query_row("SELECT count(*) FROM device_sync_dirty", [], |row| {
            row.get(0)
        })?;
    let conflicts: i64 = connection.query_row(
        "SELECT count(*) FROM device_sync_conflicts WHERE reverted_at IS NULL",
        [],
        |row| row.get(0),
    )?;
    Ok((
        name.filter(|name| !name.is_empty()),
        u64::try_from(pending).unwrap_or_default(),
        u64::try_from(conflicts).unwrap_or_default(),
    ))
}

mod listen;

#[cfg(test)]
mod tests;
