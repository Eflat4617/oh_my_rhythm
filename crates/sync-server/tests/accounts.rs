//! Account mode end to end, in one process and without a socket: requests
//! go through `accounts::handle` as the server's router sends them
//! (PHASE8-PLAN §2.3, §2.4). Logins, locks and their end, the same answer
//! for a name no account has, invitations, the key against its commitment,
//! accounts kept apart, limits, and no secret in logs or files.

// Test code: a failed unwrap is a failed test.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::body::Body as HttpBody;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Request};
use rhythm_device_sync::account::{
    self, AccountKey, AuthKey, Ciphertext, Derived, Kdf, Salt, WrappedKey,
};
use rhythm_device_sync::wire::{
    AccountStatus, BatchAccepted, BatchRequest, ChangeLine, DeviceList, Events, KeyState, LoggedIn,
    LoginParams, SecretList,
};
use rhythm_device_sync::{Body, PairingCode, Record, RecordKey, RecordType, State};
use rhythm_sync_server::accounts::db::{INVITE_FAILURE_WINDOW_MS, INVITE_TTL_MS, LOGIN_LOCK_MS};
use rhythm_sync_server::accounts::{
    self, Accounts, KeyHolder as _, MemoryKeys, Pepper, PepperError, Supervisor, ops, space_dir,
};
use rhythm_sync_server::maintenance::{self, MaintenanceError};
use rhythm_sync_server::system::{Clock, OsRandom, uuid_v7};
use rhythm_sync_server::{Store, StoreError};
use serde_json::{Value, json};

const START_MS: i64 = 1_764_000_000_000;
const MINUTE: i64 = 60 * 1000;
const PEPPER: [u8; 32] = [0x5e; 32];
/// How long `GET /v1/events` waits here.
const EVENTS_WAIT: Duration = Duration::from_secs(2);

#[derive(Debug)]
struct ManualClock(AtomicI64);

impl Clock for ManualClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// A device's view of the password: `M` stands for the password's Argon2id
/// output, so most tests skip Argon2's second of work; one test derives
/// from a real password.
#[derive(Clone)]
struct Password {
    salt: Salt,
    derived: Derived,
}

impl Password {
    fn new(seed: u8) -> Self {
        Self {
            salt: Salt::from_bytes([seed; 16]),
            derived: Derived::from_master(&[seed; 32]).unwrap(),
        }
    }

    fn auth(&self) -> &AuthKey {
        &self.derived.auth
    }

    /// A stand-in for the device's AEAD of the key under `unlock`: opaque
    /// to the server, and not the key's bytes.
    fn wrap(&self, key: &AccountKey) -> WrappedKey {
        let mut bytes: Vec<u8> = key
            .bytes()
            .iter()
            .zip(self.derived.unlock.bytes())
            .map(|(key, unlock)| key ^ unlock ^ 0xa5)
            .collect();
        bytes.extend([0x11; 28]);
        WrappedKey::new(bytes).unwrap()
    }
}

struct Answer {
    status: u16,
    headers: HeaderMap,
    bytes: Vec<u8>,
}

impl Answer {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.bytes).unwrap_or(Value::Null)
    }

    fn code(&self) -> String {
        self.json()["code"].as_str().unwrap_or("").to_owned()
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }

    fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
    }

    fn parse<T: serde::de::DeserializeOwned>(&self) -> T {
        serde_json::from_slice(&self.bytes)
            .unwrap_or_else(|error| panic!("{error}: {} {}", self.status, self.text()))
    }

    #[track_caller]
    fn refused(&self, status: u16, code: &str) {
        assert_eq!(
            (self.status, self.code().as_str()),
            (status, code),
            "{}",
            self.text()
        );
    }

    #[track_caller]
    fn ok(&self) -> &Self {
        assert_eq!(self.status, 200, "{}", self.text());
        self
    }

    /// Status, headers and body: what a client can tell apart.
    fn shape(&self) -> (u16, Vec<(String, String)>, Vec<u8>) {
        let mut headers: Vec<(String, String)> = self
            .headers
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_str().unwrap_or("").to_owned()))
            .collect();
        headers.sort();
        (self.status, headers, self.bytes.clone())
    }
}

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Every log line of this test binary.
fn captured_logs() -> &'static Captured {
    static CAPTURED: OnceLock<Captured> = OnceLock::new();
    CAPTURED.get_or_init(|| {
        let captured = Captured::default();
        let writer = captured.clone();
        let subscriber = tracing_subscriber::fmt()
            .json()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::set_global_default(subscriber).unwrap();
        captured
    })
}

struct Server {
    supervisor: Arc<Supervisor>,
    keys: Arc<MemoryKeys>,
    clock: Arc<ManualClock>,
    root: PathBuf,
    /// Each call comes from another client address unless it names one.
    next_address: AtomicU32,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn temporary(name: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let path = std::env::temp_dir().join(format!(
        "rhythm-sync-accounts-{name}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&path);
    path
}

impl Server {
    fn new() -> Self {
        captured_logs();
        let root = temporary("server");
        let data = root.join("data");
        Accounts::create(&data, START_MS).unwrap();
        let clock = Arc::new(ManualClock(AtomicI64::new(START_MS)));
        let keys = Arc::new(MemoryKeys::default());
        let supervisor = Supervisor::new(
            Accounts::open(&data, Pepper::from_bytes(PEPPER)).unwrap(),
            keys.clone(),
            clock.clone(),
            Arc::new(OsRandom),
        )
        .with_events_wait(EVENTS_WAIT);
        Self {
            supervisor: Arc::new(supervisor),
            keys,
            clock,
            root,
            next_address: AtomicU32::new(1),
        }
    }

    fn data(&self) -> PathBuf {
        self.root.join("data")
    }

    fn now(&self) -> i64 {
        self.clock.now_ms()
    }

    fn advance(&self, ms: i64) {
        self.clock.0.fetch_add(ms, Ordering::SeqCst);
    }

    fn accounts(&self) -> &Accounts {
        self.supervisor.accounts()
    }

    /// `account add`: the account's id and its invitation code.
    fn add(&self, name: &str) -> (String, PairingCode) {
        let (account, invitation) = self.accounts().add(name, self.now(), &OsRandom).unwrap();
        (account.id, invitation.code)
    }

    fn fresh_address(&self) -> String {
        let n = self.next_address.fetch_add(1, Ordering::SeqCst);
        format!("10.{}.{}.{}", (n >> 16) & 0xff, (n >> 8) & 0xff, n & 0xff)
    }

    /// A request from `peer` (none: as a test calling the handler) with
    /// `X-Forwarded-For: forwarded`.
    async fn call_as(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
        peer: Option<SocketAddr>,
        forwarded: Option<&str>,
    ) -> Answer {
        let mut request = Request::builder().method(method).uri(path);
        if let Some(token) = token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        if let Some(forwarded) = forwarded {
            request = request.header("x-forwarded-for", forwarded);
        }
        let mut request = request
            .body(body.map_or_else(HttpBody::empty, |body| HttpBody::from(body.to_string())))
            .unwrap();
        if let Some(peer) = peer {
            request.extensions_mut().insert(ConnectInfo(peer));
        }
        let response = accounts::handle(&self.supervisor, request).await;
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec();
        Answer {
            status,
            headers,
            bytes,
        }
    }

    async fn call(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> Answer {
        let address = self.fresh_address();
        self.call_as(method, path, token, body, None, Some(&address))
            .await
    }

    async fn params(&self, name: &str) -> Answer {
        self.call(
            "POST",
            "/v1/login/params",
            None,
            Some(json!({"name": name})),
        )
        .await
    }

    fn redeem_body(
        name: &str,
        code: &PairingCode,
        password: &Password,
        key: &AccountKey,
        device: &str,
    ) -> Value {
        json!({
            "name": name,
            "code": code.as_str(),
            "salt": password.salt,
            "kdf": Kdf::CURRENT,
            "auth": password.auth(),
            "wrapped_key": password.wrap(key),
            "key_commit": key.commit(),
            "device_name": device,
            "platform": "linux",
        })
    }

    async fn redeem_as(
        &self,
        name: &str,
        code: &PairingCode,
        password: &Password,
        key: &AccountKey,
        device: &str,
    ) -> Answer {
        self.call(
            "POST",
            "/v1/invites/redeem",
            None,
            Some(Self::redeem_body(name, code, password, key, device)),
        )
        .await
    }

    async fn redeem(
        &self,
        name: &str,
        code: &PairingCode,
        password: &Password,
        key: &AccountKey,
    ) -> LoggedIn {
        self.redeem_as(name, code, password, key, "laptop")
            .await
            .ok()
            .parse()
    }

    async fn login_as(&self, name: &str, auth: &AuthKey, device: &str) -> Answer {
        self.call(
            "POST",
            "/v1/login",
            None,
            Some(json!({"name": name, "auth": auth, "device_name": device, "platform": "android"})),
        )
        .await
    }

    async fn login(&self, name: &str, auth: &AuthKey) -> Answer {
        self.login_as(name, auth, "phone").await
    }

    /// An account with a password and a first device.
    async fn account(&self, name: &str, seed: u8) -> (LoggedIn, Password, AccountKey) {
        let (_, code) = self.add(name);
        let password = Password::new(seed);
        let key = AccountKey::from_bytes([seed ^ 0x77; 32]);
        let logged_in = self.redeem(name, &code, &password, &key).await;
        (logged_in, password, key)
    }

    async fn status(&self, token: &str) -> AccountStatus {
        self.call("GET", "/v1/status", Some(token), None)
            .await
            .ok()
            .parse()
    }
}

fn live(kind: &str, key: &str, body: Value) -> Record {
    Record::new(
        RecordType::new(kind).unwrap(),
        RecordKey::new([key]).unwrap(),
        State::Live(Body::from_value(&body).unwrap()),
    )
}

fn batch(epoch: &str, base: u64, records: Vec<Record>) -> Value {
    serde_json::to_value(BatchRequest {
        batch_id: uuid_v7(START_MS, &OsRandom).unwrap(),
        base,
        epoch: epoch.to_owned(),
        schema: 1,
        records,
    })
    .unwrap()
}

fn changes(text: &str) -> Vec<ChangeLine> {
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty()
        && haystack
            .windows(needle.len())
            .any(|window| window == needle)
}

fn files_under(directory: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files_under(&path, found);
        } else {
            found.push(path);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_invitation_sets_the_password_and_a_login_adds_a_device() {
    let server = Server::new();
    let (id, code) = server.add("Minji.Kim");
    let account = server.accounts().find("minji.kim").unwrap().unwrap();
    assert_eq!(account.id, id);
    assert_eq!(account.name, "minji.kim");
    assert_eq!(account.state(), accounts::AccountState::Invited);
    let password = Password::new(1);
    let key = AccountKey::from_bytes([9; 32]);
    let first = server.redeem("minji.kim", &code, &password, &key).await;
    assert_eq!(first.account, id);
    assert_eq!(first.name, "minji.kim");
    assert_eq!(first.key_commit, key.commit());
    assert_eq!(first.key_version, 1);
    assert_eq!(first.wrapped_key, password.wrap(&key));
    let space = Store::open(&space_dir(&server.data(), &id))
        .unwrap()
        .space()
        .unwrap();
    assert_eq!(
        (first.space.as_str(), first.epoch.as_str()),
        (space.id.as_str(), space.epoch.as_str())
    );
    // The salt the device drew comes back for the next login.
    let params: LoginParams = server.params("minji.kim").await.ok().parse();
    assert_eq!(params.salt, password.salt);
    assert_eq!(params.kdf, Kdf::CURRENT);
    let second: LoggedIn = server
        .login("MINJI.kim", password.auth())
        .await
        .ok()
        .parse();
    assert_eq!(second.account, id);
    assert_ne!(second.device_id, first.device_id);
    assert_ne!(second.token, first.token);
    assert_eq!(second.wrapped_key, first.wrapped_key);
    let devices: DeviceList = server
        .call("GET", "/v1/devices", Some(&second.token), None)
        .await
        .ok()
        .parse();
    let names: Vec<&str> = devices
        .devices
        .iter()
        .map(|device| device.name.as_str())
        .collect();
    assert_eq!(names.len(), 2);
    assert!(
        names.contains(&"laptop") && names.contains(&"phone"),
        "{names:?}"
    );
    let indexed = server.accounts().devices_of(&id).unwrap();
    let mut platforms: Vec<&str> = indexed
        .iter()
        .map(|device| device.platform.as_str())
        .collect();
    platforms.sort_unstable();
    assert_eq!(platforms, ["android", "linux"]);
    // Pairing is one-space mode's.
    for (method, path) in [("POST", "/v1/pair"), ("POST", "/v1/pairing-codes")] {
        server
            .call(
                method,
                path,
                Some(&second.token),
                Some(json!({"code": "ABCDE-FGHJK", "name": "x"})),
            )
            .await
            .refused(404, "not_found");
    }
}

/// A device derives `auth` from a real password with Argon2id: the salt it
/// drew at the invitation comes back from `login/params`, and only the
/// same password logs in.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_real_password_logs_in_through_the_derivation() {
    let server = Server::new();
    let (_, code) = server.add("seoyeon");
    let salt = Salt::from_bytes(*b"sixteen byte slt");
    let derived = account::derive("서강 2026 비밀번호".as_bytes(), &salt, &Kdf::CURRENT).unwrap();
    let key = AccountKey::from_bytes([3; 32]);
    let body = json!({
        "name": "seoyeon",
        "code": code.as_str(),
        "salt": salt,
        "kdf": Kdf::CURRENT,
        "auth": derived.auth,
        "wrapped_key": WrappedKey::new(vec![7; 60]).unwrap(),
        "key_commit": key.commit(),
        "device_name": "laptop",
        "platform": "linux",
    });
    server
        .call("POST", "/v1/invites/redeem", None, Some(body))
        .await
        .ok();
    let params: LoginParams = server.params("seoyeon").await.ok().parse();
    let again =
        account::derive("서강 2026 비밀번호".as_bytes(), &params.salt, &params.kdf).unwrap();
    server.login("seoyeon", &again.auth).await.ok();
    let wrong = Derived::from_master(&[0; 32]).unwrap();
    server
        .login("seoyeon", &wrong.auth)
        .await
        .refused(401, "login_failed");
    // A redemption must use the current parameters.
    let (_, code) = server.add("weak");
    let mut body = Server::redeem_body("weak", &code, &Password::new(4), &key, "laptop");
    body["kdf"] = json!({"alg": "argon2id", "m": 1024, "t": 1, "p": 1});
    server
        .call("POST", "/v1/invites/redeem", None, Some(body))
        .await
        .refused(400, "invalid_request");
}

/// A name no account has, a wrong password, an account turned off and an
/// account whose invitation is not redeemed get the same answer, made with
/// the same work, so no answer tells whether an account exists.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_name_no_account_has_answers_as_a_wrong_password() {
    let server = Server::new();
    let (_, password, _) = server.account("hyunwoo", 10).await;
    server.add("invited-only");
    let (_, off, _) = server.account("turned-off", 11).await;
    server
        .accounts()
        .set_disabled("turned-off", true, server.now())
        .unwrap();
    let wrong = Password::new(12);
    let unknown = server.login("nobody", wrong.auth()).await;
    unknown.refused(401, "login_failed");
    for answer in [
        server.login("hyunwoo", wrong.auth()).await,
        server.login("invited-only", wrong.auth()).await,
        server.login("turned-off", off.auth()).await,
        server.login("nobody2", password.auth()).await,
    ] {
        assert_eq!(answer.shape(), unknown.shape(), "{}", answer.text());
    }
    // Parameters: a stand-in salt of the same shape, the same every time,
    // for a name no account has and for one not redeemed yet.
    let real: LoginParams = server.params("hyunwoo").await.ok().parse();
    assert_eq!(real.salt, password.salt);
    let stand_in = server.params("nobody").await;
    let again = server.params("nobody").await;
    assert_eq!(stand_in.shape(), again.shape());
    let stand_in: LoginParams = stand_in.parse();
    assert_eq!(stand_in.kdf, real.kdf);
    assert_ne!(
        stand_in.salt,
        server.params("nobody2").await.parse::<LoginParams>().salt
    );
    let invited: LoginParams = server.params("invited-only").await.parse();
    assert_eq!(invited.kdf, Kdf::CURRENT);
    assert_eq!(
        server
            .params("hyunwoo")
            .await
            .json()
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        server
            .params("nobody")
            .await
            .json()
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>()
    );
    // The same work: interleaved, a name no account has takes as long as a
    // wrong password (four tries a name, below the lock).
    let mut known_names = Vec::new();
    for index in 0..8 {
        let name = format!("timed-{index}");
        server.account(&name, 20 + index).await;
        known_names.push(name);
    }
    let (mut unknown_ms, mut known_ms) = (Vec::new(), Vec::new());
    for round in 0..4 {
        for (index, name) in known_names.iter().enumerate() {
            let started = Instant::now();
            let answer = server.login(&format!("ghost-{index}"), wrong.auth()).await;
            unknown_ms.push(started.elapsed());
            assert_eq!(answer.shape(), unknown.shape(), "round {round}");
            let started = Instant::now();
            let answer = server.login(name, wrong.auth()).await;
            known_ms.push(started.elapsed());
            assert_eq!(answer.shape(), unknown.shape(), "round {round}");
        }
    }
    let median = |times: &mut Vec<Duration>| {
        times.sort();
        times[times.len() / 2]
    };
    let (unknown_median, known_median) = (median(&mut unknown_ms), median(&mut known_ms));
    let ratio = unknown_median.as_secs_f64() / known_median.as_secs_f64();
    assert!(
        (1.0 / 3.0..3.0).contains(&ratio),
        "a name no account has: {unknown_median:?}, a wrong password: {known_median:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn five_failed_logins_lock_a_name_and_the_lock_ends() {
    let server = Server::new();
    let (_, password, _) = server.account("jiwoo", 30).await;
    let wrong = Password::new(31);
    for _ in 0..4 {
        server
            .login("jiwoo", wrong.auth())
            .await
            .refused(401, "login_failed");
    }
    let locked = server.login("jiwoo", wrong.auth()).await;
    locked.refused(429, "login_locked");
    assert_eq!(locked.header("retry-after"), "900");
    // The right password is refused while the lock lasts.
    server.advance(5 * MINUTE);
    let still = server.login("jiwoo", password.auth()).await;
    still.refused(429, "login_locked");
    assert_eq!(still.header("retry-after"), "600");
    // A name no account has locks the same way, with the same answer.
    for _ in 0..4 {
        server
            .login("ghost", wrong.auth())
            .await
            .refused(401, "login_failed");
    }
    let ghost = server.login("ghost", wrong.auth()).await;
    assert_eq!(ghost.shape(), locked.shape());
    // The lock ends; locks that follow it without a success in between
    // last twice as long each.
    server.advance(10 * MINUTE);
    for _ in 0..4 {
        server
            .login("jiwoo", wrong.auth())
            .await
            .refused(401, "login_failed");
    }
    let doubled = server.login("jiwoo", wrong.auth()).await;
    doubled.refused(429, "login_locked");
    assert_eq!(doubled.header("retry-after"), "1800");
    server.advance(30 * MINUTE - 1);
    server
        .login("jiwoo", password.auth())
        .await
        .refused(429, "login_locked");
    server.advance(1);
    server.login("jiwoo", password.auth()).await.ok();
    // A success clears the count and the lock's growth.
    for _ in 0..4 {
        server
            .login("jiwoo", wrong.auth())
            .await
            .refused(401, "login_failed");
    }
    server.login("jiwoo", password.auth()).await.ok();
    for _ in 0..4 {
        server
            .login("jiwoo", wrong.auth())
            .await
            .refused(401, "login_failed");
    }
    let reset = server.login("jiwoo", wrong.auth()).await;
    assert_eq!(reset.header("retry-after"), "900");
    server.advance(LOGIN_LOCK_MS);
    server.login("jiwoo", password.auth()).await.ok();
    // Failures older than the window are not counted.
    for _ in 0..4 {
        server
            .login("jiwoo", wrong.auth())
            .await
            .refused(401, "login_failed");
    }
    server.advance(LOGIN_LOCK_MS);
    server
        .login("jiwoo", wrong.auth())
        .await
        .refused(401, "login_failed");
    // A day after a lock ended it no longer makes the next one longer.
    server.advance(25 * 60 * MINUTE);
    for _ in 0..4 {
        server
            .login("jiwoo", wrong.auth())
            .await
            .refused(401, "login_failed");
    }
    assert_eq!(
        server
            .login("jiwoo", wrong.auth())
            .await
            .header("retry-after"),
        "900"
    );
    server.advance(LOGIN_LOCK_MS + 25 * 60 * MINUTE);
    for _ in 0..4 {
        server
            .login("jiwoo", wrong.auth())
            .await
            .refused(401, "login_failed");
    }
    let fresh = server.login("jiwoo", wrong.auth()).await;
    assert_eq!(fresh.header("retry-after"), "900");
    // Locks grow at most to a day.
    for level in 1..10 {
        // Each lock waited out to its end, no longer.
        server.advance((LOGIN_LOCK_MS << (level - 1)).min(24 * 60 * MINUTE));
        for _ in 0..4 {
            server
                .login("jiwoo", wrong.auth())
                .await
                .refused(401, "login_failed");
        }
        let lock = server.login("jiwoo", wrong.auth()).await;
        let seconds: i64 = lock.header("retry-after").parse().unwrap();
        assert_eq!(
            seconds,
            ((LOGIN_LOCK_MS << level).min(24 * 60 * MINUTE)) / 1000
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_invitation_works_once_within_seven_days_for_its_account() {
    let server = Server::new();
    let (_, code) = server.add("dahye");
    let (_, other_code) = server.add("junho");
    let password = Password::new(40);
    let key = AccountKey::from_bytes([40; 32]);
    // Another account's name with this code: refused, and the code is not
    // spent.
    server
        .redeem_as("junho", &code, &password, &key, "laptop")
        .await
        .refused(401, "invite_failed");
    server.redeem("dahye", &code, &password, &key).await;
    // Used.
    server
        .redeem_as("dahye", &code, &password, &key, "phone")
        .await
        .refused(401, "invite_failed");
    // Expired.
    server.advance(INVITE_TTL_MS);
    server
        .redeem_as("junho", &other_code, &password, &key, "laptop")
        .await
        .refused(401, "invite_failed");
    // A new invitation replaces it; one for an account with a password is a
    // reset.
    assert!(
        server
            .accounts()
            .invite("dahye", false, server.now(), &OsRandom)
            .is_err()
    );
    let fresh = server
        .accounts()
        .invite("junho", false, server.now(), &OsRandom)
        .unwrap();
    server.redeem("junho", &fresh.code, &password, &key).await;
    // An account turned off redeems nothing.
    let (_, off) = server.add("off-account");
    server
        .accounts()
        .set_disabled("off-account", true, server.now())
        .unwrap();
    server
        .redeem_as("off-account", &off, &password, &key, "laptop")
        .await
        .refused(401, "invite_failed");
    assert!(
        server
            .accounts()
            .invite("off-account", false, server.now(), &OsRandom)
            .is_err()
    );
    // Malformed requests are 400 and count nothing.
    let mut body = Server::redeem_body("junho", &fresh.code, &password, &key, "laptop");
    body["code"] = json!("not a code!");
    server
        .call("POST", "/v1/invites/redeem", None, Some(body))
        .await
        .refused(400, "invalid_request");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ten_wrong_invitation_codes_lock_redemptions_until_a_new_invitation() {
    let server = Server::new();
    let (_, code) = server.add("sohee");
    let password = Password::new(50);
    let key = AccountKey::from_bytes([50; 32]);
    let wrong = |n: u64| PairingCode::from_bits(0x2_0000_0000 + n);
    // Wrong codes counted in ten minutes only.
    for n in 0..9 {
        server
            .redeem_as("sohee", &wrong(n), &password, &key, "laptop")
            .await
            .refused(401, "invite_failed");
    }
    server.advance(INVITE_FAILURE_WINDOW_MS);
    for n in 0..9 {
        server
            .redeem_as("sohee", &wrong(n), &password, &key, "laptop")
            .await
            .refused(401, "invite_failed");
    }
    server
        .redeem_as("sohee", &wrong(9), &password, &key, "laptop")
        .await
        .refused(429, "invite_locked");
    // Locked: the right code too.
    server
        .redeem_as("sohee", &code, &password, &key, "laptop")
        .await
        .refused(429, "invite_locked");
    server.advance(60 * MINUTE);
    server
        .redeem_as("sohee", &code, &password, &key, "laptop")
        .await
        .refused(429, "invite_locked");
    // Any new invitation lifts the lock; this account's code still works.
    server.add("someone-else");
    server.redeem("sohee", &code, &password, &key).await;
}

/// `account invite --reset`: from a device that has the key, the account
/// keeps it, its secrets and devices; from one without it, the account gets
/// a new key, loses its secrets and every other device, and the key the
/// server held goes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reset_keeps_the_key_from_a_logged_in_device_or_starts_a_new_one() {
    let server = Server::new();
    let (first, old_password, key) = server.account("eunji", 60).await;
    let secret =
        json!({"name": "cybercampus", "ciphertext": Ciphertext::new(vec![1; 48]).unwrap()});
    server
        .call("POST", "/v1/secrets", Some(&first.token), Some(secret))
        .await
        .ok();
    server
        .call(
            "POST",
            "/v1/key",
            Some(&first.token),
            Some(json!({"key": key})),
        )
        .await
        .ok();
    // The same key, rewrapped under a new password.
    let reset = server
        .accounts()
        .invite("eunji", true, server.now(), &OsRandom)
        .unwrap();
    let new_password = Password::new(61);
    let second = server
        .redeem("eunji", &reset.code, &new_password, &key)
        .await;
    assert_eq!(second.key_version, 1);
    assert_eq!(second.key_commit, key.commit());
    assert_eq!(server.status(&first.token).await.key, KeyState::Held);
    let secrets: SecretList = server
        .call("GET", "/v1/secrets", Some(&first.token), None)
        .await
        .ok()
        .parse();
    assert_eq!(secrets.secrets.len(), 1);
    server
        .login("eunji", old_password.auth())
        .await
        .refused(401, "login_failed");
    server.login("eunji", new_password.auth()).await.ok();
    // A new key: from a device that lost it.
    let reset = server
        .accounts()
        .invite("eunji", true, server.now(), &OsRandom)
        .unwrap();
    let newest = Password::new(62);
    let new_key = AccountKey::from_bytes([62; 32]);
    let third = server.redeem("eunji", &reset.code, &newest, &new_key).await;
    assert_eq!(third.key_version, 2);
    assert_eq!(third.key_commit, new_key.commit());
    for token in [&first.token, &second.token] {
        server
            .call("GET", "/v1/status", Some(token), None)
            .await
            .refused(401, "revoked");
    }
    let status = server.status(&third.token).await;
    assert_eq!(status.key, KeyState::Needed);
    assert!(server.keys.is_empty());
    let secrets: SecretList = server
        .call("GET", "/v1/secrets", Some(&third.token), None)
        .await
        .ok()
        .parse();
    assert!(secrets.secrets.is_empty());
    let devices: DeviceList = server
        .call("GET", "/v1/devices", Some(&third.token), None)
        .await
        .ok()
        .parse();
    let active: Vec<&str> = devices
        .devices
        .iter()
        .filter(|device| device.revoked_at_ms.is_none())
        .map(|device| device.id.as_str())
        .collect();
    assert_eq!(active, [third.device_id.as_str()]);
    // A reset clears the name's failed logins.
    let wrong = Password::new(63);
    for _ in 0..5 {
        server.login("eunji", wrong.auth()).await;
    }
    server
        .login("eunji", newest.auth())
        .await
        .refused(429, "login_locked");
    let reset = server
        .accounts()
        .invite("eunji", true, server.now(), &OsRandom)
        .unwrap();
    server.redeem("eunji", &reset.code, &newest, &new_key).await;
    server.login("eunji", newest.auth()).await.ok();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_supplied_key_must_match_its_commitment() {
    let server = Server::new();
    let (device, _, key) = server.account("taeyang", 70).await;
    assert_eq!(server.status(&device.token).await.key, KeyState::Needed);
    let other = AccountKey::from_bytes([71; 32]);
    server
        .call(
            "POST",
            "/v1/key",
            Some(&device.token),
            Some(json!({"key": other})),
        )
        .await
        .refused(409, "key_mismatch");
    assert_eq!(server.status(&device.token).await.key, KeyState::Needed);
    for bad in [json!({"key": "zz"}), json!({"key": 5}), json!({})] {
        let answer = server
            .call("POST", "/v1/key", Some(&device.token), Some(bad))
            .await;
        answer.refused(400, "invalid_request");
        assert!(!answer.text().contains("zz"), "{}", answer.text());
    }
    let held = server
        .call(
            "POST",
            "/v1/key",
            Some(&device.token),
            Some(json!({"key": key})),
        )
        .await;
    assert_eq!(held.ok().json(), json!({"key": "held"}));
    let account = server.accounts().find("taeyang").unwrap().unwrap();
    assert!(server.keys.holds(&account.id, &key.commit()));
    let status = server.status(&device.token).await;
    assert_eq!(status.key, KeyState::Held);
    // The status is the space's status too.
    let plain: rhythm_device_sync::wire::Status = server
        .call("GET", "/v1/status", Some(&device.token), None)
        .await
        .parse();
    assert_eq!(plain, status.status);
    // 서버에서 열쇠 지우기.
    let forgotten = server
        .call("POST", "/v1/key:forget", Some(&device.token), None)
        .await;
    assert_eq!(forgotten.ok().json(), json!({"key": "needed"}));
    let status = server.status(&device.token).await;
    assert_eq!((status.key, status.key_forgotten), (KeyState::Needed, true));
    // For the whole account: a runner's supply is refused, the same device's
    // or another's, until one comes with `resume` (열쇠 보내기).
    server
        .call(
            "POST",
            "/v1/key",
            Some(&device.token),
            Some(json!({"key": key})),
        )
        .await
        .refused(409, "key_forgotten");
    assert!(!server.keys.holds(&account.id, &key.commit()));
    server
        .call(
            "POST",
            "/v1/key",
            Some(&device.token),
            Some(json!({"key": key, "resume": true})),
        )
        .await
        .ok();
    let status = server.status(&device.token).await;
    assert_eq!((status.key, status.key_forgotten), (KeyState::Held, false));
    // Ten keys a minute per account, refused ones counted: seven so far.
    for _ in 0..3 {
        server
            .call(
                "POST",
                "/v1/key",
                Some(&device.token),
                Some(json!({"key": key})),
            )
            .await
            .ok();
    }
    let limited = server
        .call(
            "POST",
            "/v1/key",
            Some(&device.token),
            Some(json!({"key": key})),
        )
        .await;
    limited.refused(429, "rate_limited");
    assert!(limited.header("retry-after").parse::<i64>().unwrap() <= 60);
    server.advance(MINUTE);
    server
        .call(
            "POST",
            "/v1/key",
            Some(&device.token),
            Some(json!({"key": key})),
        )
        .await
        .ok();
    // An account turned off loses its key: at its next request, or within
    // the minute of serve's sweep.
    server
        .accounts()
        .set_disabled("taeyang", true, server.now())
        .unwrap();
    assert_eq!(server.supervisor.sweep_keys().unwrap(), 1);
    assert!(server.keys.is_empty());
    server
        .accounts()
        .set_disabled("taeyang", false, server.now())
        .unwrap();
    server
        .call(
            "POST",
            "/v1/key",
            Some(&device.token),
            Some(json!({"key": key})),
        )
        .await
        .ok();
    server
        .accounts()
        .set_disabled("taeyang", true, server.now())
        .unwrap();
    server
        .call("GET", "/v1/status", Some(&device.token), None)
        .await
        .refused(403, "account_disabled");
    assert!(server.keys.is_empty());
    server
        .accounts()
        .set_disabled("taeyang", false, server.now())
        .unwrap();
    assert_eq!(server.status(&device.token).await.key, KeyState::Needed);
}

/// Another account's token reaches nothing of this account: not its
/// space's records, devices or status, not its secrets or key.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accounts_are_kept_apart() {
    let server = Server::new();
    let (alice, _, alice_key) = server.account("alice", 80).await;
    let (bob, _, bob_key) = server.account("bobby", 81).await;
    assert_ne!(alice.space, bob.space);
    // Alice writes to her space.
    let pushed = server
        .call(
            "POST",
            "/v1/batches",
            Some(&alice.token),
            Some(batch(
                &alice.epoch,
                0,
                vec![live(
                    "task",
                    "alice-task",
                    json!({"title": "앨리스의 과제"}),
                )],
            )),
        )
        .await;
    assert_eq!(pushed.ok().parse::<BatchAccepted>().rev, 1);
    // Bob's space is untouched; his pull sees nothing of it, and Alice's
    // epoch is not his.
    let bob_status = server.status(&bob.token).await;
    assert_eq!((bob_status.status.head, bob_status.status.records), (0, 0));
    let pull = server
        .call(
            "GET",
            &format!("/v1/changes?after=0&epoch={}&schema=1", bob.epoch),
            Some(&bob.token),
            None,
        )
        .await;
    assert_eq!(
        changes(&pull.ok().text()),
        vec![ChangeLine::End { head: 0 }]
    );
    server
        .call(
            "GET",
            &format!("/v1/changes?after=0&epoch={}&schema=1", alice.epoch),
            Some(&bob.token),
            None,
        )
        .await
        .refused(409, "epoch_mismatch");
    server
        .call(
            "POST",
            "/v1/batches",
            Some(&bob.token),
            Some(batch(&alice.epoch, 1, vec![live("task", "x", json!({}))])),
        )
        .await
        .refused(409, "epoch_mismatch");
    // A second device of Alice's sees her record.
    let alice_phone: LoggedIn = server
        .login("alice", Password::new(80).auth())
        .await
        .ok()
        .parse();
    let pull = server
        .call(
            "GET",
            &format!("/v1/changes?after=0&epoch={}&schema=1", alice.epoch),
            Some(&alice_phone.token),
            None,
        )
        .await;
    assert_eq!(changes(&pull.ok().text()).len(), 2);
    // Devices: each lists its own; Bob cannot revoke Alice's.
    let listed: DeviceList = server
        .call("GET", "/v1/devices", Some(&bob.token), None)
        .await
        .ok()
        .parse();
    assert_eq!(listed.devices.len(), 1);
    assert_eq!(listed.devices[0].id, bob.device_id);
    server
        .call(
            "POST",
            &format!("/v1/devices/{}:revoke", alice.device_id),
            Some(&bob.token),
            None,
        )
        .await
        .refused(404, "not_found");
    server.status(&alice.token).await;
    // Secrets: Bob sees and removes only his.
    let sealed = Ciphertext::new(vec![2; 40]).unwrap();
    server
        .call(
            "POST",
            "/v1/secrets",
            Some(&alice.token),
            Some(json!({"name": "cybercampus", "ciphertext": sealed})),
        )
        .await
        .ok();
    let bobs: SecretList = server
        .call("GET", "/v1/secrets", Some(&bob.token), None)
        .await
        .ok()
        .parse();
    assert!(bobs.secrets.is_empty());
    let deleted = server
        .call(
            "POST",
            "/v1/secrets:delete",
            Some(&bob.token),
            Some(json!({"name": "cybercampus"})),
        )
        .await;
    assert_eq!(deleted.ok().json(), json!({"deleted": false}));
    let alices: SecretList = server
        .call("GET", "/v1/secrets", Some(&alice.token), None)
        .await
        .ok()
        .parse();
    assert_eq!(alices.secrets.len(), 1);
    let account = server.accounts().find("alice").unwrap().unwrap();
    assert!(
        server
            .accounts()
            .secret(&account.id, "cybercampus")
            .unwrap()
            .is_some()
    );
    // Keys: Alice's key is not Bob's, and Bob's supply holds only his.
    server
        .call(
            "POST",
            "/v1/key",
            Some(&bob.token),
            Some(json!({"key": alice_key})),
        )
        .await
        .refused(409, "key_mismatch");
    server
        .call(
            "POST",
            "/v1/key",
            Some(&bob.token),
            Some(json!({"key": bob_key})),
        )
        .await
        .ok();
    assert_eq!(server.status(&alice.token).await.key, KeyState::Needed);
    assert_eq!(server.status(&bob.token).await.key, KeyState::Held);
    // Bob logging out (revoking himself) leaves Alice's devices as they are.
    server
        .call(
            "POST",
            &format!("/v1/devices/{}:revoke", bob.device_id),
            Some(&bob.token),
            None,
        )
        .await
        .ok();
    server
        .call("GET", "/v1/status", Some(&bob.token), None)
        .await
        .refused(401, "revoked");
    server.status(&alice.token).await;
    // A token of no device, and a one-space token's shape that no account
    // indexes, reach nothing.
    server
        .call("GET", "/v1/status", Some(&"ab".repeat(32)), None)
        .await
        .refused(401, "unauthorized");
    server
        .call("GET", "/v1/secrets", None, None)
        .await
        .refused(401, "unauthorized");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_password_changes_from_a_logged_in_device_and_the_key_stays() {
    let server = Server::new();
    let (laptop, old, key) = server.account("minseo", 90).await;
    let phone: LoggedIn = server.login("minseo", old.auth()).await.ok().parse();
    let new = Password::new(91);
    let change = |auth: &AuthKey| {
        json!({
            "auth": auth,
            "salt": new.salt,
            "kdf": Kdf::CURRENT,
            "new_auth": new.auth(),
            "wrapped_key": new.wrap(&key),
        })
    };
    // A wrong old password counts as a failed login of the name.
    let wrong = Password::new(92);
    for _ in 0..4 {
        server
            .call(
                "POST",
                "/v1/account/password",
                Some(&laptop.token),
                Some(change(wrong.auth())),
            )
            .await
            .refused(401, "login_failed");
    }
    server
        .login("minseo", wrong.auth())
        .await
        .refused(429, "login_locked");
    server
        .call(
            "POST",
            "/v1/account/password",
            Some(&laptop.token),
            Some(change(old.auth())),
        )
        .await
        .refused(429, "login_locked");
    server.advance(LOGIN_LOCK_MS);
    let changed = server
        .call(
            "POST",
            "/v1/account/password",
            Some(&laptop.token),
            Some(change(old.auth())),
        )
        .await;
    let params: LoginParams = changed.ok().parse();
    assert_eq!(params.salt, new.salt);
    assert_eq!(
        server.params("minseo").await.parse::<LoginParams>().salt,
        new.salt
    );
    server
        .login("minseo", old.auth())
        .await
        .refused(401, "login_failed");
    let again: LoggedIn = server.login("minseo", new.auth()).await.ok().parse();
    assert_eq!(again.key_commit, key.commit());
    assert_eq!(again.key_version, 1);
    assert_eq!(again.wrapped_key, new.wrap(&key));
    // Other devices stay.
    server.status(&phone.token).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_account_turned_off_logs_in_nowhere_until_it_is_on() {
    let server = Server::new();
    let (device, password, _) = server.account("yerin", 100).await;
    server
        .accounts()
        .set_disabled("yerin", true, server.now())
        .unwrap();
    server
        .login("yerin", password.auth())
        .await
        .refused(401, "login_failed");
    server
        .call("GET", "/v1/status", Some(&device.token), None)
        .await
        .refused(403, "account_disabled");
    server
        .call("GET", "/v1/devices", Some(&device.token), None)
        .await
        .refused(403, "account_disabled");
    // Its params still look like any account's.
    let params: LoginParams = server.params("yerin").await.ok().parse();
    assert_eq!(params.salt, password.salt);
    server
        .accounts()
        .set_disabled("yerin", false, server.now())
        .unwrap();
    server.status(&device.token).await;
    server.login("yerin", password.auth()).await.ok();
}

/// Logins and invitations are limited by the client's address, which is the
/// last `X-Forwarded-For` entry of a request from loopback; requests by
/// device; bodies by size.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requests_are_limited_by_address_device_and_size() {
    let server = Server::new();
    let (device, password, _) = server.account("dongmin", 110).await;
    let wrong = Password::new(111);
    let loopback: SocketAddr = "127.0.0.1:41000".parse().unwrap();
    let login = |name: &str, auth: &AuthKey| json!({"name": name, "auth": auth, "device_name": "x", "platform": "linux"});
    for n in 0..20 {
        let answer = server
            .call_as(
                "POST",
                "/v1/login",
                None,
                Some(login(&format!("spray-{n}"), wrong.auth())),
                Some(loopback),
                Some("203.0.113.5, 198.51.100.7"),
            )
            .await;
        answer.refused(401, "login_failed");
    }
    let limited = server
        .call_as(
            "POST",
            "/v1/login",
            None,
            Some(login("dongmin", password.auth())),
            Some(loopback),
            Some("198.51.100.7"),
        )
        .await;
    limited.refused(429, "rate_limited");
    assert_eq!(limited.header("retry-after"), "900");
    // Another client address is not limited; invitations share the count.
    server
        .call_as(
            "POST",
            "/v1/login",
            None,
            Some(login("dongmin", password.auth())),
            Some(loopback),
            Some("198.51.100.8"),
        )
        .await
        .ok();
    server
        .call_as(
            "POST",
            "/v1/invites/redeem",
            None,
            Some(json!({})),
            Some(loopback),
            Some("198.51.100.7"),
        )
        .await
        .refused(429, "rate_limited");
    // From a peer that is not loopback the header is not believed: every
    // spoofed address counts against the peer.
    let outside: SocketAddr = "192.0.2.50:41000".parse().unwrap();
    for n in 0..20 {
        server
            .call_as(
                "POST",
                "/v1/login",
                None,
                Some(login("dongmin", wrong.auth())),
                Some(outside),
                Some(&format!("10.9.0.{n}")),
            )
            .await;
    }
    server
        .call_as(
            "POST",
            "/v1/login",
            None,
            Some(login("dongmin", password.auth())),
            Some(outside),
            Some("10.9.1.1"),
        )
        .await
        .refused(429, "rate_limited");
    server.advance(LOGIN_LOCK_MS);
    // Parameters: forty an address in the window.
    for _ in 0..40 {
        server
            .call_as(
                "POST",
                "/v1/login/params",
                None,
                Some(json!({"name": "x-name"})),
                Some(loopback),
                Some("198.51.100.9"),
            )
            .await
            .ok();
    }
    server
        .call_as(
            "POST",
            "/v1/login/params",
            None,
            Some(json!({"name": "x-name"})),
            Some(loopback),
            Some("198.51.100.9"),
        )
        .await
        .refused(429, "rate_limited");
    // A device: 120 requests a minute.
    for _ in 0..120 {
        server
            .call("GET", "/v1/status", Some(&device.token), None)
            .await
            .ok();
    }
    let busy = server
        .call("GET", "/v1/status", Some(&device.token), None)
        .await;
    busy.refused(429, "rate_limited");
    server.advance(MINUTE);
    server.status(&device.token).await;
    // Bodies.
    let big = json!({"name": "dongmin", "auth": password.auth(), "device_name": "a".repeat(5000), "platform": "linux"});
    server
        .call("POST", "/v1/login", None, Some(big))
        .await
        .refused(413, "too_large");
    let sealed = Ciphertext::new(vec![3; 2048]).unwrap();
    server
        .call(
            "POST",
            "/v1/secrets",
            Some(&device.token),
            Some(json!({"name": "assistant:https://opencode.ai", "ciphertext": sealed})),
        )
        .await
        .ok();
    server
        .call(
            "POST",
            "/v1/secrets",
            Some(&device.token),
            Some(json!({"name": "Bad Name", "ciphertext": "00"})),
        )
        .await
        .refused(400, "invalid_request");
}

/// After a whole account's life (invitation, logins, the key, secrets, a
/// password change, backups), neither the logs nor any file under the data
/// directory holds a password's derived values, the account key, a token,
/// an invitation code, the pepper, a client address or a secret; the
/// account name is only in the accounts file and its backups, never in a
/// log line, a space or a file name.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_secret_reaches_the_logs_or_the_files() {
    let server = Server::new();
    let name = "scan.target-7";
    let (id, code) = server.add(name);
    let password = Password::new(0xc4);
    let new = Password::new(0xc5);
    let key = AccountKey::from_bytes([0xd6; 32]);
    let address = "198.51.100.231";
    let loopback: SocketAddr = "127.0.0.1:42000".parse().unwrap();
    let laptop: LoggedIn = server
        .call_as(
            "POST",
            "/v1/invites/redeem",
            None,
            Some(Server::redeem_body(
                name,
                &code,
                &password,
                &key,
                "스캔 노트북",
            )),
            Some(loopback),
            Some(address),
        )
        .await
        .ok()
        .parse();
    let phone: LoggedIn = server
        .call_as(
            "POST",
            "/v1/login",
            None,
            Some(json!({"name": name, "auth": password.auth(), "device_name": "스캔 휴대폰", "platform": "android"})),
            Some(loopback),
            Some(address),
        )
        .await
        .ok()
        .parse();
    server
        .login(name, new.auth())
        .await
        .refused(401, "login_failed");
    server.params(name).await.ok();
    server
        .call(
            "POST",
            "/v1/key",
            Some(&laptop.token),
            Some(json!({"key": key})),
        )
        .await
        .ok();
    let sealed = Ciphertext::new(vec![0xe7; 64]).unwrap();
    server
        .call(
            "POST",
            "/v1/secrets",
            Some(&laptop.token),
            Some(json!({"name": "cybercampus", "ciphertext": sealed})),
        )
        .await
        .ok();
    server
        .call(
            "POST",
            "/v1/account/password",
            Some(&phone.token),
            Some(json!({"auth": password.auth(), "salt": new.salt, "kdf": Kdf::CURRENT, "new_auth": new.auth(), "wrapped_key": new.wrap(&key)})),
        )
        .await
        .ok();
    server
        .call(
            "POST",
            "/v1/batches",
            Some(&phone.token),
            Some(batch(
                &phone.epoch,
                0,
                vec![live("settings", "settings", json!({"theme": "dark"}))],
            )),
        )
        .await
        .ok();
    let reset = server
        .accounts()
        .invite(name, true, server.now(), &OsRandom)
        .unwrap();
    // Backups of everything, as `backup` and the daily run make them.
    ops::backup_all(&server.data(), server.now()).unwrap();
    ops::daily_backups(&server.data(), server.now()).unwrap();
    let unlock = password.derived.unlock.bytes().to_vec();
    let mut secrets: Vec<(&str, Vec<u8>)> = vec![
        ("auth", password.auth().bytes().to_vec()),
        ("auth hex", password.auth().to_hex().into_bytes()),
        ("new auth", new.auth().bytes().to_vec()),
        ("new auth hex", new.auth().to_hex().into_bytes()),
        ("unlock", unlock),
        ("key", key.bytes().to_vec()),
        ("key hex", key.to_hex().into_bytes()),
        ("laptop token", laptop.token.clone().into_bytes()),
        ("phone token", phone.token.clone().into_bytes()),
        ("code", code.as_str().as_bytes().to_vec()),
        ("code grouped", code.grouped().into_bytes()),
        ("reset code", reset.code.as_str().as_bytes().to_vec()),
        ("pepper", PEPPER.to_vec()),
        ("address", address.as_bytes().to_vec()),
    ];
    // Logs: none of those, nor the name, a device name, the secret's name
    // or ciphertext.
    let logs = captured_logs().0.lock().unwrap().clone();
    assert!(contains(&logs, id.as_bytes()), "the account id is logged");
    secrets.push(("name", name.as_bytes().to_vec()));
    secrets.push(("device name", "스캔 노트북".as_bytes().to_vec()));
    secrets.push(("secret name", b"cybercampus".to_vec()));
    secrets.push(("ciphertext hex", "e7e7e7e7e7e7".as_bytes().to_vec()));
    for (what, bytes) in &secrets {
        assert!(!contains(&logs, bytes), "the logs hold the {what}");
    }
    secrets.truncate(secrets.len() - 4);
    // Files: none of the secrets anywhere; the name in the accounts file and
    // its backups only.
    let mut files = Vec::new();
    files_under(&server.data(), &mut files);
    assert!(files.len() >= 8, "{files:?}");
    let mut named = Vec::new();
    for path in &files {
        let bytes = std::fs::read(path).unwrap();
        let shown = path
            .strip_prefix(server.data())
            .unwrap()
            .display()
            .to_string();
        for (what, secret) in &secrets {
            assert!(!contains(&bytes, secret), "{shown} holds the {what}");
        }
        assert!(
            !shown.contains(name),
            "a file name holds the account name: {shown}"
        );
        if contains(&bytes, name.as_bytes()) {
            named.push(shown);
        }
    }
    for shown in &named {
        assert!(
            shown.starts_with("accounts.sqlite3") || shown.starts_with("backups/"),
            "{shown} holds the account name"
        );
    }
    assert!(
        named
            .iter()
            .any(|shown| shown.starts_with("accounts.sqlite3")),
        "{named:?}"
    );
}

/// `account adopt`: a one-space server's data becomes an account's space
/// with its space id and epoch, so its devices merge from the base they
/// kept; its old devices are revoked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_one_space_file_is_adopted_with_its_space_and_epoch() {
    let server = Server::new();
    let old = temporary("old-space");
    let space = Store::create(&old, START_MS, &OsRandom).unwrap();
    let store = Store::open(&old).unwrap();
    let (pairing, _) = store.new_pairing_code(None, START_MS, &OsRandom).unwrap();
    let paired = store
        .pair(&pairing, "old laptop", START_MS, &OsRandom)
        .unwrap();
    let request: BatchRequest = serde_json::from_value(batch(
        &space.epoch,
        0,
        vec![live("task", "old-task", json!({"title": "옮겨 올 과제"}))],
    ))
    .unwrap();
    store.write_batch(&paired.id, &request, START_MS).unwrap();
    drop(store);
    let (id, code) = server.add("adopter");
    let summary = maintenance::adopt(
        &space_dir(&server.data(), &id),
        &old.join(rhythm_sync_server::store::DATABASE_FILE),
        server.now(),
    )
    .unwrap();
    assert_eq!(
        (summary.space.as_str(), summary.epoch.as_str()),
        (space.id.as_str(), space.epoch.as_str())
    );
    assert_eq!((summary.head, summary.devices, summary.revoked), (1, 1, 1));
    let logged_in = server
        .redeem(
            "adopter",
            &code,
            &Password::new(120),
            &AccountKey::from_bytes([120; 32]),
        )
        .await;
    assert_eq!(
        (logged_in.space.as_str(), logged_in.epoch.as_str()),
        (space.id.as_str(), space.epoch.as_str())
    );
    let pull = server
        .call(
            "GET",
            &format!("/v1/changes?after=0&epoch={}&schema=1", space.epoch),
            Some(&logged_in.token),
            None,
        )
        .await;
    assert_eq!(changes(&pull.ok().text()).len(), 2);
    // The one-space token reaches nothing here.
    server
        .call("GET", "/v1/status", Some(&paired.token), None)
        .await
        .refused(401, "unauthorized");
    // A space with a device or records is not adopted over.
    let refused = maintenance::adopt(
        &space_dir(&server.data(), &id),
        &old.join(rhythm_sync_server::store::DATABASE_FILE),
        server.now(),
    );
    assert!(
        matches!(refused, Err(MaintenanceError::NotEmpty)),
        "{refused:?}"
    );
    let _ = std::fs::remove_dir_all(&old);
}

#[test]
fn backups_and_the_check_cover_the_accounts_file_and_every_space() {
    let root = temporary("ops");
    let data = root.join("data");
    Accounts::create(&data, START_MS).unwrap();
    assert!(matches!(
        Accounts::create(&data, START_MS),
        Err(StoreError::Exists(_))
    ));
    let accounts = Accounts::open(&data, Pepper::from_bytes(PEPPER)).unwrap();
    accounts.add("first", START_MS, &OsRandom).unwrap();
    accounts.add("second", START_MS, &OsRandom).unwrap();
    assert!(accounts.add("FIRST", START_MS, &OsRandom).is_err());
    assert!(accounts.add("x", START_MS, &OsRandom).is_err());
    assert_eq!(ops::account_dirs(&data).unwrap().len(), 2);
    let report = ops::check(&data).unwrap();
    assert!(report.is_consistent(), "{report:?}");
    assert_eq!(report.spaces.len(), 2);
    let daily = ops::daily_backups(&data, START_MS).unwrap();
    assert!(daily.accounts_file.is_some());
    assert_eq!(
        daily
            .spaces
            .iter()
            .filter(|(_, made)| made.is_some())
            .count(),
        2
    );
    // Not again within the day.
    let again = ops::daily_backups(&data, START_MS + 60 * MINUTE).unwrap();
    assert!(again.accounts_file.is_none());
    assert!(again.spaces.iter().all(|(_, made)| made.is_none()));
    let manual = ops::backup_all(&data, START_MS).unwrap();
    assert_eq!(manual.spaces.len(), 2);
    // The accounts file's backup is a whole file SQLite reads alone.
    let copy = rusqlite::Connection::open(&manual.accounts_file).unwrap();
    let names: i64 = copy
        .query_row("SELECT count(*) FROM account", [], |row| row.get(0))
        .unwrap();
    assert_eq!(names, 2);
    assert_eq!(accounts::mode(&data), accounts::Mode::Accounts);
    let _ = std::fs::remove_dir_all(&root);
}

/// The pepper file: made owner-only, refused when others may read it, the
/// wrong size, or inside the data directory.
#[test]
fn the_pepper_file_is_private_and_outside_the_data() {
    let root = temporary("pepper");
    let data = root.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let path = root.join("pepper");
    Pepper::create(&path, &data, &OsRandom).unwrap();
    assert_eq!(std::fs::metadata(&path).unwrap().len(), 32);
    let pepper = Pepper::open(&path, &data).unwrap();
    assert_eq!(format!("{pepper:?}"), "Pepper(…)");
    assert!(matches!(
        Pepper::create(&path, &data, &OsRandom),
        Err(PepperError::Exists(_))
    ));
    assert!(matches!(
        Pepper::create(&data.join("pepper"), &data, &OsRandom),
        Err(PepperError::InsideDataDir)
    ));
    assert!(!data.join("pepper").exists());
    assert!(matches!(
        Pepper::open(&root.join("none"), &data),
        Err(PepperError::Missing(_))
    ));
    std::fs::write(data.join("inside"), [1; 32]).unwrap();
    owner_only(&data.join("inside"));
    assert!(matches!(
        Pepper::open(&data.join("inside"), &data),
        Err(PepperError::InsideDataDir)
    ));
    std::fs::write(root.join("short"), [1; 31]).unwrap();
    owner_only(&root.join("short"));
    assert!(matches!(
        Pepper::open(&root.join("short"), &data),
        Err(PepperError::Size(31))
    ));
    // Two peppers give two keys; one pepper the same MAC every time.
    let other = root.join("other");
    Pepper::create(&other, &data, &OsRandom).unwrap();
    let other = Pepper::open(&other, &data).unwrap();
    assert_eq!(pepper.mac("label", b"x"), pepper.mac("label", b"x"));
    assert_ne!(pepper.mac("label", b"x"), other.mac("label", b"x"));
    assert_ne!(pepper.mac("label", b"x"), pepper.mac("other label", b"x"));
    modes(&path, &data);
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
fn owner_only(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

#[cfg(windows)]
fn owner_only(_path: &Path) {}

/// Unix: the file is made 0600; 0400 is taken, a mode others may read is
/// not.
#[cfg(unix)]
fn modes(path: &Path, data: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode(path), 0o600);
    for (set, taken) in [
        (0o400, true),
        (0o640, false),
        (0o644, false),
        (0o604, false),
        (0o620, false),
        (0o600, true),
    ] {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(set)).unwrap();
        let opened = Pepper::open(path, data);
        if taken {
            assert!(opened.is_ok(), "{set:o}");
        } else {
            assert!(
                matches!(opened, Err(PepperError::Permissions(_))),
                "{set:o}"
            );
        }
    }
}

#[cfg(windows)]
fn modes(_path: &Path, _data: &Path) {}

/// The accounts file drops an account's devices with the redemption of a
/// new key, before the space revokes them one by one: a device it dropped
/// is refused even while its space still lists it (a server stopped
/// between the two).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_device_the_accounts_file_dropped_is_refused_before_its_space_revokes_it() {
    let server = Server::new();
    let (device, _, _) = server.account("crashy", 130).await;
    let reset = server
        .accounts()
        .invite("crashy", true, server.now(), &OsRandom)
        .unwrap();
    let password = Password::new(131);
    let key = AccountKey::from_bytes([131; 32]);
    let wrapped = password.wrap(&key);
    let redeemed = server
        .accounts()
        .redeem(
            &accounts::db::Redemption {
                name: "crashy",
                code: &reset.code,
                salt: password.salt,
                kdf: Kdf::CURRENT,
                auth: password.auth(),
                wrapped_key: &wrapped,
                key_commit: key.commit(),
            },
            server.now(),
        )
        .unwrap();
    assert!(redeemed.key_changed);
    assert_eq!(
        redeemed.dropped_devices,
        std::slice::from_ref(&device.device_id)
    );
    let space = Store::open(&space_dir(&server.data(), &redeemed.account.id)).unwrap();
    assert!(space.devices(None).unwrap()[0].revoked_at_ms.is_none());
    server
        .call("GET", "/v1/status", Some(&device.token), None)
        .await
        .refused(401, "revoked");
}

/// `GET /v1/events` (PHASE8-PLAN §2.2 "빨리 받기"): at once when the head is
/// not the one the device saw, else when a batch lands, the key is handed
/// over or dropped, or the wait ends; for the caller's account only.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn events_answer_when_the_head_or_the_key_moves() {
    let server = Server::new();
    let (laptop, password, key) = server.account("minji", 1).await;
    let phone: LoggedIn = server.login("minji", password.auth()).await.ok().parse();
    let (other, _, _) = server.account("seoyeon", 2).await;
    let events = |token: String, after: u64| {
        let server = &server;
        async move {
            let started = Instant::now();
            let answer: Events = server
                .call(
                    "GET",
                    &format!("/v1/events?after={after}"),
                    Some(&token),
                    None,
                )
                .await
                .ok()
                .parse();
            (answer, started.elapsed())
        }
    };
    // Nothing moves: the whole wait, then the head and the key as they are.
    let (answer, waited) = events(laptop.token.clone(), 0).await;
    assert_eq!(
        answer,
        Events {
            head: 0,
            key: KeyState::Needed,
            key_forgotten: false,
        }
    );
    assert!(waited >= EVENTS_WAIT, "{waited:?}");

    // Another device's batch wakes it.
    let push = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        server
            .call(
                "POST",
                "/v1/batches",
                Some(&phone.token),
                Some(batch(
                    &phone.epoch,
                    0,
                    vec![live("task", "a", json!({"id": "a"}))],
                )),
            )
            .await
            .ok();
    };
    // Another account's batch does not.
    let elsewhere = async {
        server
            .call(
                "POST",
                "/v1/batches",
                Some(&other.token),
                Some(batch(
                    &other.epoch,
                    0,
                    vec![live("task", "b", json!({"id": "b"}))],
                )),
            )
            .await
            .ok();
    };
    let ((answer, waited), (), ()) = tokio::join!(events(laptop.token.clone(), 0), push, elsewhere);
    assert_eq!(
        answer,
        Events {
            head: 1,
            key: KeyState::Needed,
            key_forgotten: false,
        }
    );
    assert!(waited < EVENTS_WAIT, "{waited:?}");
    // A head the device has not seen answers at once.
    let (answer, waited) = events(laptop.token.clone(), 0).await;
    assert_eq!(answer.head, 1);
    assert!(waited < EVENTS_WAIT / 2, "{waited:?}");

    // The key handed over wakes it, and dropping it again.
    let supply = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        server
            .call(
                "POST",
                "/v1/key",
                Some(&phone.token),
                Some(json!({"key": key})),
            )
            .await
            .ok();
    };
    let ((answer, waited), ()) = tokio::join!(events(laptop.token.clone(), 1), supply);
    assert_eq!(
        answer,
        Events {
            head: 1,
            key: KeyState::Held,
            key_forgotten: false,
        }
    );
    assert!(waited < EVENTS_WAIT, "{waited:?}");
    let forget = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        server
            .call("POST", "/v1/key:forget", Some(&phone.token), None)
            .await
            .ok();
    };
    let ((answer, waited), ()) = tokio::join!(events(laptop.token.clone(), 1), forget);
    assert_eq!(
        answer,
        Events {
            head: 1,
            key: KeyState::Needed,
            key_forgotten: true,
        }
    );
    assert!(waited < EVENTS_WAIT, "{waited:?}");
    assert!(!server.keys.holds(&laptop.account, &key.commit()));

    // The query is checked, and a token is needed.
    for query in ["", "?after=x", "?after=1&after=2", "?after=-1"] {
        server
            .call(
                "GET",
                &format!("/v1/events{query}"),
                Some(&laptop.token),
                None,
            )
            .await
            .refused(400, "invalid_request");
    }
    server
        .call("GET", "/v1/events?after=0", None, None)
        .await
        .refused(401, "unauthorized");
    // A login may not claim to be the server's core.
    let answer = server
        .call(
            "POST",
            "/v1/login",
            None,
            Some(json!({"name": "minji", "auth": password.auth(), "device_name": "x", "platform": "core"})),
        )
        .await;
    answer.refused(400, "invalid_request");
}
