//! Protocol v1 end to end, in one process and without a socket: requests go
//! through `handle` as the server's router sends them (PHASE5-PLAN §2.11
//! "서버"). The binary and a real socket are in `tests/cli.rs`.

// Test code: a failed unwrap is a failed test.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll};

use axum::body::Body as HttpBody;
use axum::http::{HeaderMap, Request, Response};
use bytes::Bytes;
use http_body::Frame;
use http_body_util::BodyExt as _;
use rhythm_device_sync::wire::{
    BatchAccepted, BatchCommit, BatchPart, BatchRequest, ChangeLine, DeviceInfo, DeviceList,
    ErrorCode, NewPairingCode, Paired, PartAccepted, Status, is_uuid,
};
use rhythm_device_sync::{Body, Digest, Record, RecordKey, RecordType, State};
use rhythm_sync_server::store::{PAIRING_CODE_TTL_MS, PAIRING_FAILURE_WINDOW_MS, StoredRecord};
use rhythm_sync_server::system::{Clock, OsRandom, uuid_v7};
use rhythm_sync_server::{Server, Store, handle};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

const START_MS: i64 = 1_764_000_000_000;

#[derive(Debug)]
struct ManualClock(AtomicI64);

impl Clock for ManualClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

struct TestServer {
    server: Arc<Server>,
    clock: Arc<ManualClock>,
    directory: PathBuf,
    epoch: String,
}

struct Answer {
    status: u16,
    headers: HeaderMap,
    bytes: Vec<u8>,
}

impl Answer {
    async fn read(response: Response<HttpBody>) -> Self {
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec();
        Self {
            status,
            headers,
            bytes,
        }
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.bytes).unwrap_or(Value::Null)
    }

    fn code(&self) -> String {
        self.json()["code"].as_str().unwrap_or("").to_owned()
    }

    fn text(&self) -> String {
        String::from_utf8(self.bytes.clone()).unwrap()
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
}

impl TestServer {
    fn new() -> Self {
        Self::limited(None)
    }

    /// A server whose parts of one batch may take `max_batch_bytes`.
    fn limited(max_batch_bytes: Option<u64>) -> Self {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        captured_logs();
        let directory = std::env::temp_dir().join(format!(
            "rhythm-sync-api-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&directory);
        let space = Store::create(&directory, START_MS, &OsRandom).unwrap();
        let clock = Arc::new(ManualClock(AtomicI64::new(START_MS)));
        let server = Server::new(
            Store::open(&directory).unwrap(),
            clock.clone(),
            Arc::new(OsRandom),
        );
        let server = Arc::new(match max_batch_bytes {
            Some(bytes) => server.with_max_batch_bytes(bytes),
            None => server,
        });
        Self {
            server,
            clock,
            directory,
            epoch: space.epoch,
        }
    }

    fn now(&self) -> i64 {
        self.clock.now_ms()
    }

    fn advance(&self, ms: i64) {
        self.clock.0.fetch_add(ms, Ordering::SeqCst);
    }

    async fn call(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<Vec<u8>>,
    ) -> Answer {
        let mut request = Request::builder().method(method).uri(path);
        if let Some(token) = token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let request = request
            .body(body.map_or_else(HttpBody::empty, HttpBody::from))
            .unwrap();
        Answer::read(handle(&self.server, request).await).await
    }

    /// Starts a `POST` whose body the test hands over later, and returns
    /// once the server reads it: past the token check, as a slow upload is
    /// while its body comes.
    async fn hold(&self, path: &str, token: &str) -> Held {
        let (read, first_read) = oneshot::channel();
        let (body, chunks) = mpsc::unbounded_channel();
        let request = Request::builder()
            .method("POST")
            .uri(path)
            .header("authorization", format!("Bearer {token}"))
            .body(HttpBody::new(HeldBody {
                read: Some(read),
                chunks,
            }))
            .unwrap();
        let server = Arc::clone(&self.server);
        let answer =
            tokio::spawn(async move { Answer::read(handle(&server, request).await).await });
        first_read.await.unwrap();
        Held { body, answer }
    }

    /// `by` revokes the device `id`.
    async fn revoke(&self, by: &str, id: &str) {
        let answer = self
            .call("POST", &format!("/v1/devices/{id}:revoke"), Some(by), None)
            .await;
        assert_eq!(answer.status, 200, "{}", answer.text());
    }

    /// A code made with the CLI.
    fn cli_code(&self) -> String {
        let (code, _) = self
            .server
            .store()
            .new_pairing_code(None, self.now(), &OsRandom)
            .unwrap();
        code.grouped()
    }

    async fn pair_with(&self, code: &str, name: &str) -> Answer {
        let body = json!({"code": code, "name": name}).to_string().into_bytes();
        self.call("POST", "/v1/pair", None, Some(body)).await
    }

    async fn pair(&self, name: &str) -> Paired {
        let code = self.cli_code();
        let answer = self.pair_with(&code, name).await;
        assert_eq!(answer.status, 200, "{}", answer.text());
        answer.parse()
    }

    async fn push(&self, token: &str, batch: &BatchRequest) -> Answer {
        self.call(
            "POST",
            "/v1/batches",
            Some(token),
            Some(serde_json::to_vec(batch).unwrap()),
        )
        .await
    }

    async fn pushed(&self, token: &str, batch: &BatchRequest) -> u64 {
        let answer = self.push(token, batch).await;
        assert_eq!(answer.status, 200, "{}", answer.text());
        answer.parse::<BatchAccepted>().rev
    }

    async fn send_part(&self, token: &str, part: &BatchPart) -> Answer {
        self.call(
            "POST",
            "/v1/batches/parts",
            Some(token),
            Some(serde_json::to_vec(part).unwrap()),
        )
        .await
    }

    /// Sends a part that must be kept; how many parts the server holds.
    async fn part_kept(&self, token: &str, part: &BatchPart) -> u32 {
        let answer = self.send_part(token, part).await;
        assert_eq!(answer.status, 200, "{}", answer.text());
        answer.parse::<PartAccepted>().received
    }

    async fn commit(&self, token: &str, commit: &BatchCommit) -> Answer {
        self.call(
            "POST",
            "/v1/batches/commit",
            Some(token),
            Some(serde_json::to_vec(commit).unwrap()),
        )
        .await
    }

    async fn committed(&self, token: &str, commit: &BatchCommit) -> u64 {
        let answer = self.commit(token, commit).await;
        assert_eq!(answer.status, 200, "{}", answer.text());
        answer.parse::<BatchAccepted>().rev
    }

    /// The uploads the server keeps aside: batch id and parts held.
    fn uploads(&self) -> Vec<(String, u32)> {
        self.server.store().uploads().unwrap()
    }

    async fn pull_as(&self, token: &str, after: u64, epoch: &str, schema: u32) -> Answer {
        self.call(
            "GET",
            &format!("/v1/changes?after={after}&epoch={epoch}&schema={schema}"),
            Some(token),
            None,
        )
        .await
    }

    async fn pull(&self, token: &str, after: u64) -> Vec<ChangeLine> {
        let answer = self.pull_as(token, after, &self.epoch, 1).await;
        assert_eq!(answer.status, 200, "{}", answer.text());
        assert_eq!(answer.header("content-type"), "application/x-ndjson");
        lines(&answer.text())
    }

    async fn status(&self, token: &str) -> Status {
        let answer = self.call("GET", "/v1/status", Some(token), None).await;
        assert_eq!(answer.status, 200, "{}", answer.text());
        answer.parse()
    }

    fn batch(&self, base: u64, records: Vec<Record>) -> BatchRequest {
        BatchRequest {
            batch_id: uuid_v7(self.now(), &OsRandom).unwrap(),
            base,
            epoch: self.epoch.clone(),
            schema: 1,
            records,
        }
    }
}

/// A request body the test hands over by hand ([`TestServer::hold`]). It
/// says when the server first reads it.
struct HeldBody {
    read: Option<oneshot::Sender<()>>,
    chunks: mpsc::UnboundedReceiver<Bytes>,
}

impl http_body::Body for HeldBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, std::io::Error>>> {
        if let Some(read) = self.read.take() {
            let _ = read.send(());
        }
        self.chunks
            .poll_recv(context)
            .map(|chunk| chunk.map(|bytes| Ok(Frame::data(bytes))))
    }
}

/// A request the server is reading the body of.
struct Held {
    body: mpsc::UnboundedSender<Bytes>,
    answer: tokio::task::JoinHandle<Answer>,
}

impl Held {
    /// Sends the whole body and reads the answer.
    async fn finish(self, bytes: Vec<u8>) -> Answer {
        self.body.send(Bytes::from(bytes)).unwrap();
        drop(self.body);
        self.answer.await.unwrap()
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

fn lines(text: &str) -> Vec<ChangeLine> {
    assert!(text.ends_with('\n'), "{text}");
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|error| panic!("{error}: {line}")))
        .collect()
}

fn live(kind: &str, key: &[&str], body: Value) -> Record {
    Record::new(
        RecordType::new(kind).unwrap(),
        RecordKey::new(key.iter().copied()).unwrap(),
        State::Live(Body::from_value(&body).unwrap()),
    )
}

fn gone(kind: &str, key: &[&str]) -> Record {
    Record::new(
        RecordType::new(kind).unwrap(),
        RecordKey::new(key.iter().copied()).unwrap(),
        State::Deleted,
    )
}

fn change(line: &ChangeLine) -> (u64, &Record) {
    match line {
        ChangeLine::Change(change) => (change.rev, &change.record),
        ChangeLine::End { .. } => panic!("not a change: {line:?}"),
    }
}

/// What the server should hold after some batches: the last state of each
/// record.
#[derive(Default)]
struct Model(BTreeMap<(String, String), Record>);

impl Model {
    fn apply(&mut self, batch: &BatchRequest) {
        for record in &batch.records {
            self.0.insert(
                (record.kind.to_string(), record.key.to_string()),
                record.clone(),
            );
        }
    }

    fn digest(&self) -> Digest {
        Digest::of(self.0.values())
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

impl Captured {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

/// Every log line of this test binary, as the server writes them.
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn health_needs_no_token_and_unknown_routes_are_not_found() {
    let server = TestServer::new();
    let health = server.call("GET", "/healthz", None, None).await;
    assert_eq!(health.status, 200);
    assert_eq!(health.json(), json!({"status": "ok"}));
    assert_eq!(health.header("cache-control"), "no-store");
    let device = server.pair("laptop").await;
    for (method, path) in [
        ("GET", "/"),
        ("GET", "/v1"),
        ("GET", "/v1/batches"),
        ("POST", "/v1/status"),
        ("DELETE", "/v1/devices"),
        ("POST", "/v1/devices/laptop:revoke"),
        ("GET", "/api/v1/tasks"),
    ] {
        let answer = server.call(method, path, Some(&device.token), None).await;
        answer.refused(404, "not_found");
        assert_eq!(answer.header("content-type"), "application/json");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requests_without_a_known_token_are_refused() {
    let server = TestServer::new();
    let device = server.pair("laptop").await;
    let routes = [
        ("GET", "/v1/status".to_owned()),
        (
            "GET",
            format!("/v1/changes?after=0&epoch={}&schema=1", server.epoch),
        ),
        ("POST", "/v1/batches".to_owned()),
        ("POST", "/v1/pairing-codes".to_owned()),
        ("GET", "/v1/devices".to_owned()),
        ("POST", format!("/v1/devices/{}:revoke", device.device_id)),
    ];
    let unknown = "0".repeat(64);
    for (method, path) in &routes {
        server
            .call(method, path, None, None)
            .await
            .refused(401, "unauthorized");
        for token in [unknown.as_str(), "short", &device.token.to_uppercase()] {
            server
                .call(method, path, Some(token), None)
                .await
                .refused(401, "unauthorized");
        }
        let mut request = Request::builder().method(*method).uri(path.as_str());
        request = request.header("authorization", format!("Basic {}", device.token));
        let answer = handle(&server.server, request.body(HttpBody::empty()).unwrap()).await;
        assert_eq!(answer.status().as_u16(), 401);
    }
    // The device itself was never revoked by any of this.
    assert_eq!(server.status(&device.token).await.head, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_code_pairs_one_device_once() {
    let server = TestServer::new();
    let code = server.cli_code();
    // A person may type it in lowercase, without the hyphen, with O for 0.
    let typed = code.to_lowercase().replace('-', "").replace('0', "o");
    let answer = server.pair_with(&typed, "  내 노트북 ").await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert_eq!(answer.header("cache-control"), "no-store");
    let paired: Paired = answer.parse();
    assert!(is_uuid(&paired.device_id));
    assert_eq!(paired.token.len(), 64);
    let status = server.status(&paired.token).await;
    assert_eq!(paired.epoch, status.epoch);
    assert_eq!(paired.epoch, server.epoch);
    assert_eq!(paired.space, server.server.store().space().unwrap().id);
    // Used once.
    server
        .pair_with(&code, "phone")
        .await
        .refused(401, "pairing_failed");
    let devices: DeviceList = server
        .call("GET", "/v1/devices", Some(&paired.token), None)
        .await
        .parse();
    assert_eq!(devices.devices.len(), 1);
    assert_eq!(devices.devices[0].name, "내 노트북");
    assert!(devices.devices[0].current);
    // Two devices get two tokens.
    let second = server.pair("phone").await;
    assert_ne!(second.token, paired.token);
    assert_ne!(second.device_id, paired.device_id);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn codes_expire_and_a_new_code_replaces_the_old() {
    let server = TestServer::new();
    let code = server.cli_code();
    server.advance(PAIRING_CODE_TTL_MS);
    server
        .pair_with(&code, "late")
        .await
        .refused(401, "pairing_failed");

    let first = server.cli_code();
    let second = server.cli_code();
    server
        .pair_with(&first, "old code")
        .await
        .refused(401, "pairing_failed");
    assert_eq!(server.pair_with(&second, "new code").await.status, 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ten_wrong_codes_lock_pairing_until_a_new_code() {
    let server = TestServer::new();
    let code = server.cli_code();
    let wrong = if code == "00000-00000" {
        "11111-11111"
    } else {
        "00000-00000"
    };
    for _ in 0..9 {
        server
            .pair_with(wrong, "guess")
            .await
            .refused(401, "pairing_failed");
    }
    server
        .pair_with(wrong, "guess")
        .await
        .refused(429, "pairing_locked");
    // Locked: even the right code is refused now.
    server
        .pair_with(&code, "owner")
        .await
        .refused(429, "pairing_locked");
    let fresh = server.cli_code();
    assert_eq!(server.pair_with(&fresh, "owner").await.status, 200);

    // Guesses count while no code is live too. Spread over more than the
    // window they never lock; ten within it do.
    for _ in 0..9 {
        server
            .pair_with(wrong, "guess")
            .await
            .refused(401, "pairing_failed");
    }
    server.advance(PAIRING_FAILURE_WINDOW_MS);
    for _ in 0..9 {
        server
            .pair_with(wrong, "guess")
            .await
            .refused(401, "pairing_failed");
    }
    server
        .pair_with(wrong, "guess")
        .await
        .refused(429, "pairing_locked");
    let code = server.cli_code();
    assert_eq!(server.pair_with(&code, "owner").await.status, 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bad_pairing_requests_do_not_spend_the_code() {
    let server = TestServer::new();
    let code = server.cli_code();
    for name in ["", "   ", &"가".repeat(65), "a\nb"] {
        server
            .pair_with(&code, name)
            .await
            .refused(400, "invalid_request");
    }
    for body in [
        "not json".to_owned(),
        json!({"code": code}).to_string(),
        json!({"name": "x"}).to_string(),
        json!({"code": "ABCDE-FGHJ", "name": "x"}).to_string(),
        json!({"code": "ABCDE-FGHJU", "name": "x"}).to_string(),
    ] {
        server
            .call("POST", "/v1/pair", None, Some(body.clone().into_bytes()))
            .await
            .refused(400, "invalid_request");
    }
    let huge = json!({"code": code, "name": "x".repeat(5000)}).to_string();
    server
        .call("POST", "/v1/pair", None, Some(huge.into_bytes()))
        .await
        .refused(413, "too_large");
    assert_eq!(server.pair_with(&code, "laptop").await.status, 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn devices_make_codes_list_and_revoke_devices() {
    let server = TestServer::new();
    let laptop = server.pair("laptop").await;
    // A paired device makes the next code (새 기기 연결).
    let answer = server
        .call("POST", "/v1/pairing-codes", Some(&laptop.token), None)
        .await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    assert_eq!(answer.header("cache-control"), "no-store");
    let made: NewPairingCode = answer.parse();
    assert_eq!(made.expires_at_ms, server.now() + PAIRING_CODE_TTL_MS);
    server.advance(61_000);
    let answer = server.pair_with(&made.code.grouped(), "phone").await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    let phone: Paired = answer.parse();

    server.advance(61_000);
    let listed: DeviceList = server
        .call("GET", "/v1/devices", Some(&phone.token), None)
        .await
        .parse();
    let names: Vec<(&str, bool)> = listed
        .devices
        .iter()
        .map(|device| (device.name.as_str(), device.current))
        .collect();
    assert_eq!(names, [("laptop", false), ("phone", true)]);
    assert_eq!(listed.devices[0].created_at_ms, START_MS);
    // A request within a minute of the last one is not recorded again: the
    // laptop made the code at pairing time.
    assert_eq!(listed.devices[0].last_seen_at_ms, START_MS);
    assert_eq!(listed.devices[1].last_seen_at_ms, server.now());
    assert!(
        listed
            .devices
            .iter()
            .all(|device| device.revoked_at_ms.is_none())
    );

    // The phone makes a code, then the laptop revokes the phone.
    let phone_code: NewPairingCode = server
        .call("POST", "/v1/pairing-codes", Some(&phone.token), None)
        .await
        .parse();
    let answer = server
        .call(
            "POST",
            &format!("/v1/devices/{}:revoke", phone.device_id),
            Some(&laptop.token),
            None,
        )
        .await;
    assert_eq!(answer.status, 200, "{}", answer.text());
    let revoked: DeviceInfo = answer.parse();
    assert_eq!(revoked.revoked_at_ms, Some(server.now()));
    assert!(!revoked.current);
    for (method, path) in [
        ("GET", "/v1/status"),
        ("GET", "/v1/devices"),
        ("POST", "/v1/pairing-codes"),
        ("POST", "/v1/batches"),
    ] {
        server
            .call(method, path, Some(&phone.token), None)
            .await
            .refused(401, "revoked");
    }
    // The revoked device's code went with it.
    server
        .pair_with(&phone_code.code.grouped(), "thief")
        .await
        .refused(401, "pairing_failed");
    // Revoking again changes nothing.
    server.advance(5_000);
    let again: DeviceInfo = server
        .call(
            "POST",
            &format!("/v1/devices/{}:revoke", phone.device_id),
            Some(&laptop.token),
            None,
        )
        .await
        .parse();
    assert_eq!(again.revoked_at_ms, revoked.revoked_at_ms);
    server
        .call(
            "POST",
            "/v1/devices/0190d5c3-7a3b-7cde-8f00-123456789abc:revoke",
            Some(&laptop.token),
            None,
        )
        .await
        .refused(404, "not_found");
    // A device may revoke itself (이 기기 연결 끊기).
    let answer = server
        .call(
            "POST",
            &format!("/v1/devices/{}:revoke", laptop.device_id),
            Some(&laptop.token),
            None,
        )
        .await;
    assert_eq!(answer.status, 200);
    assert!(answer.parse::<DeviceInfo>().current);
    server
        .call("GET", "/v1/status", Some(&laptop.token), None)
        .await
        .refused(401, "revoked");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_upload_in_flight_when_its_device_is_revoked_writes_nothing() {
    let server = TestServer::new();
    let laptop = server.pair("laptop").await;
    let first = server.batch(0, vec![live("task", &["a"], json!({"title": "a"}))]);
    server.pushed(&laptop.token, &first).await;
    let before = server.status(&laptop.token).await;

    // The server reads a batch's body after it checked the token; the
    // laptop revokes the phone meanwhile.
    let phone = server.pair("phone").await;
    let batch = server.batch(1, vec![live("task", &["b"], json!({"title": "b"}))]);
    let held = server.hold("/v1/batches", &phone.token).await;
    server.revoke(&laptop.token, &phone.device_id).await;
    held.finish(serde_json::to_vec(&batch).unwrap())
        .await
        .refused(401, "revoked");

    // The same for a part...
    let tablet = server.pair("tablet").await;
    let (_, parts) = split(&server, 1, "t");
    server.part_kept(&tablet.token, &parts[0]).await;
    let held = server.hold("/v1/batches/parts", &tablet.token).await;
    server.revoke(&laptop.token, &tablet.device_id).await;
    held.finish(serde_json::to_vec(&parts[1]).unwrap())
        .await
        .refused(401, "revoked");

    // ...and for the commit of parts the server holds.
    let desktop = server.pair("desktop").await;
    let (batch, parts) = split(&server, 1, "d");
    for part in &parts {
        server.part_kept(&desktop.token, part).await;
    }
    let held = server.hold("/v1/batches/commit", &desktop.token).await;
    server.revoke(&laptop.token, &desktop.device_id).await;
    held.finish(serde_json::to_vec(&batch.commit(3)).unwrap())
        .await
        .refused(401, "revoked");

    assert_eq!(server.status(&laptop.token).await, before);
    assert_eq!(
        server.pull(&laptop.token, 1).await,
        [ChangeLine::End { head: 1 }]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_revoked_device_writes_nothing_whenever_its_token_was_checked() {
    let server = TestServer::new();
    let laptop = server.pair("laptop").await;
    let phone = server.pair("phone").await;
    let store = server.server.store();
    store.revoke(&phone.device_id, None, server.now()).unwrap();
    // What a request the phone made before the revocation would do next,
    // each in its own transaction: every one is refused.
    let revoked = |result: Result<(), rhythm_sync_server::ApiError>| {
        assert_eq!(result.unwrap_err().code, ErrorCode::Revoked);
    };
    let batch = server.batch(0, vec![live("task", &["a"], json!({"title": "a"}))]);
    revoked(
        store
            .write_batch(&phone.device_id, &batch, server.now())
            .map(drop),
    );
    let (whole, parts) = split(&server, 0, "p");
    revoked(
        store
            .write_part(&phone.device_id, &parts[0], 100, u64::MAX, server.now())
            .map(drop),
    );
    revoked(
        store
            .commit_batch(&phone.device_id, &whole.commit(3), server.now())
            .map(drop),
    );
    revoked(
        store
            .new_pairing_code(Some(&phone.device_id), server.now(), &OsRandom)
            .map(drop),
    );
    revoked(
        store
            .revoke(&laptop.device_id, Some(&phone.device_id), server.now())
            .map(drop),
    );
    let devices = store.devices(None).unwrap();
    let still = devices
        .iter()
        .find(|device| device.id == laptop.device_id)
        .unwrap();
    assert_eq!(still.revoked_at_ms, None);
    assert!(server.uploads().is_empty());
    assert_eq!(server.status(&laptop.token).await.head, 0);
    // The laptop is unaffected, and the CLI revokes without a device.
    server.pushed(&laptop.token, &batch).await;
    store.revoke(&laptop.device_id, None, server.now()).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn batches_fast_forward_only() {
    let server = TestServer::new();
    let device = server.pair("laptop").await;
    let first = server.batch(0, vec![live("task", &["t1"], json!({"title": "a"}))]);
    assert_eq!(server.pushed(&device.token, &first).await, 1);
    let before = server.status(&device.token).await;

    // Built on a head that moved: refused, nothing written.
    let stale = server.batch(0, vec![live("task", &["t2"], json!({"title": "b"}))]);
    let answer = server.push(&device.token, &stale).await;
    answer.refused(409, "stale_base");
    assert_eq!(answer.json()["message"], "head is 1, not 0");
    assert_eq!(server.status(&device.token).await, before);

    // A base past the head: this server's file is older than the device's
    // cursor, as after a restore by hand.
    server
        .push(&device.token, &server.batch(5, stale.records.clone()))
        .await
        .refused(409, "epoch_mismatch");

    let next = server.batch(1, stale.records.clone());
    assert_eq!(server.pushed(&device.token, &next).await, 2);
    assert_eq!(server.status(&device.token).await.head, 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_batch_sent_again_is_written_once() {
    let server = TestServer::new();
    let laptop = server.pair("laptop").await;
    let phone = server.pair("phone").await;
    let batch = server.batch(0, vec![live("task", &["t1"], json!({"title": "a"}))]);
    assert_eq!(server.pushed(&laptop.token, &batch).await, 1);
    let after_first = server.status(&laptop.token).await;
    // The answer was lost; the device sends the same batch again.
    assert_eq!(server.pushed(&laptop.token, &batch).await, 1);
    assert_eq!(server.status(&laptop.token).await, after_first);
    // Still the first answer after another device moved the head.
    let other = server.batch(1, vec![live("task", &["t2"], json!({"title": "b"}))]);
    assert_eq!(server.pushed(&phone.token, &other).await, 2);
    assert_eq!(server.pushed(&laptop.token, &batch).await, 1);
    // The same id for other records is a device's bug: refused, not a
    // silent success that would lose them.
    let mut reused = batch.clone();
    reused.base = 2;
    reused.records = vec![live("task", &["t3"], json!({"title": "c"}))];
    server
        .push(&laptop.token, &reused)
        .await
        .refused(400, "invalid_request");
    let status = server.status(&laptop.token).await;
    assert_eq!((status.head, status.records), (2, 2));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changes_stream_the_records_above_the_cursor_in_rev_order() {
    let server = TestServer::new();
    let device = server.pair("laptop").await;
    let first = server.batch(
        0,
        vec![
            live("task", &["t2"], json!({"title": "two"})),
            live("task", &["t1"], json!({"title": "one"})),
            live(
                "notice_state",
                &["scc", "9"],
                json!({"read_at": "2026-11-24T00:00:00Z"}),
            ),
        ],
    );
    server.pushed(&device.token, &first).await;
    let second = server.batch(
        1,
        vec![
            live("task", &["t2"], json!({"title": "two, again"})),
            gone("task", &["t1"]),
        ],
    );
    server.pushed(&device.token, &second).await;

    let all = server.pull(&device.token, 0).await;
    let seen: Vec<(u64, String, String)> = all[..all.len() - 1]
        .iter()
        .map(|line| {
            let (rev, record) = change(line);
            (rev, record.kind.to_string(), record.key.to_string())
        })
        .collect();
    // Each record once, at the rev that last wrote it; then type and key.
    assert_eq!(
        seen,
        [
            (1, "notice_state".into(), r#"["scc","9"]"#.into()),
            (2, "task".into(), r#"["t1"]"#.into()),
            (2, "task".into(), r#"["t2"]"#.into()),
        ]
    );
    assert_eq!(all.last(), Some(&ChangeLine::End { head: 2 }));
    assert_eq!(change(&all[1]).1, &second.records[1]);
    assert_eq!(change(&all[2]).1, &second.records[0]);

    let newer = server.pull(&device.token, 1).await;
    assert_eq!(newer.len(), 3);
    assert!(newer[..2].iter().all(|line| change(line).0 == 2));
    assert_eq!(
        server.pull(&device.token, 2).await,
        [ChangeLine::End { head: 2 }]
    );
}

#[test]
fn change_lines_are_the_golden_wire_text() {
    let golden = include_str!("../../device-sync/tests/golden/changes.ndjson");
    let mut written = String::new();
    for line in golden.lines() {
        match serde_json::from_str::<ChangeLine>(line).unwrap() {
            ChangeLine::Change(change) => {
                written.push_str(
                    &StoredRecord {
                        rev: change.rev,
                        kind: change.record.kind.to_string(),
                        key: change.record.key.to_string(),
                        body: change
                            .record
                            .state
                            .body()
                            .map(|body| body.as_str().to_owned()),
                    }
                    .change_line(),
                );
            }
            ChangeLine::End { head } => {
                written.push_str(&rhythm_sync_server::store::end_line(head))
            }
        }
    }
    assert_eq!(written, golden);
}

#[test]
fn batches_parse_as_the_golden_wire_text() {
    let golden = include_str!("../../device-sync/tests/golden/batch.json");
    assert_eq!(
        rhythm_sync_server::http::parse_batch(golden.as_bytes()).unwrap(),
        serde_json::from_str::<BatchRequest>(golden).unwrap()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_digest_and_record_count_follow_every_batch() {
    let server = TestServer::new();
    let device = server.pair("laptop").await;
    let mut model = Model::default();
    let empty = server.status(&device.token).await;
    assert_eq!((empty.head, empty.records, empty.sync_schema), (0, 0, 0));
    assert_eq!(empty.digest, Digest::EMPTY);
    assert_eq!(empty.server_time_ms, server.now());
    let batches = [
        vec![
            live("task", &["a"], json!({"title": "a", "version": 1})),
            live("task", &["b"], json!({"title": "b"})),
        ],
        vec![
            live("task", &["a"], json!({"title": "a!", "version": 2})),
            gone("task", &["c"]),
        ],
        vec![
            gone("task", &["a"]),
            live("settings", &["settings"], json!({"theme": "dark"})),
        ],
        vec![live("task", &["a"], json!({"title": "restored"}))],
    ];
    for (base, records) in (0..).zip(batches) {
        let batch = server.batch(base, records);
        server.pushed(&device.token, &batch).await;
        model.apply(&batch);
        let status = server.status(&device.token).await;
        assert_eq!(status.head, base + 1);
        assert_eq!(status.records, u64::try_from(model.0.len()).unwrap());
        assert_eq!(status.digest, model.digest());
        assert_eq!(status.sync_schema, 1);
    }
    // The pulled records hash to the same digest.
    let pulled = server.pull(&device.token, 0).await;
    let records: Vec<Record> = pulled[..pulled.len() - 1]
        .iter()
        .map(|line| change(line).1.clone())
        .collect();
    assert_eq!(Digest::of(&records), model.digest());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failure_inside_a_batch_writes_nothing() {
    let server = TestServer::new();
    let device = server.pair("laptop").await;
    server
        .pushed(
            &device.token,
            &server.batch(0, vec![live("task", &["a"], json!({"title": "a"}))]),
        )
        .await;
    let before = server.status(&device.token).await;
    // The second of three records fails inside the transaction.
    let saboteur = rusqlite::Connection::open(server.server.store().path()).unwrap();
    saboteur
        .execute_batch(
            r#"CREATE TRIGGER poison BEFORE INSERT ON record WHEN NEW.key = '["poison"]'
               BEGIN SELECT RAISE(ABORT, 'injected failure'); END;"#,
        )
        .unwrap();
    let batch = server.batch(
        1,
        vec![
            live("task", &["a"], json!({"title": "changed"})),
            live("task", &["poison"], json!({"title": "x"})),
            live("task", &["z"], json!({"title": "z"})),
        ],
    );
    server
        .push(&device.token, &batch)
        .await
        .refused(500, "internal");
    assert_eq!(server.status(&device.token).await, before);
    assert_eq!(
        server.pull(&device.token, 1).await,
        [ChangeLine::End { head: 1 }]
    );
    let pulled = server.pull(&device.token, 0).await;
    assert_eq!(
        change(&pulled[0]).1,
        &live("task", &["a"], json!({"title": "a"}))
    );
    // The batch id was not spent: the same batch goes through once the
    // failure is gone, as rev 2.
    saboteur.execute_batch("DROP TRIGGER poison").unwrap();
    assert_eq!(server.pushed(&device.token, &batch).await, 2);
}

/// Six task records, in three parts of two.
fn split(server: &TestServer, base: u64, tag: &str) -> (BatchRequest, Vec<BatchPart>) {
    let records = (0..6)
        .map(|index| {
            live(
                "task",
                &[&format!("{tag}{index}")],
                json!({"title": format!("{tag} {index}")}),
            )
        })
        .collect();
    let batch = server.batch(base, records);
    let parts = (0..3)
        .map(|part| batch.part(part, 3, part as usize * 2..part as usize * 2 + 2))
        .collect();
    (batch, parts)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_batch_in_parts_is_written_whole_only_at_its_commit() {
    let server = TestServer::new();
    let laptop = server.pair("laptop").await;
    let phone = server.pair("phone").await;
    let first = server.batch(0, vec![live("task", &["a"], json!({"title": "a"}))]);
    server.pushed(&laptop.token, &first).await;
    let before = server.status(&phone.token).await;
    let (batch, parts) = split(&server, 1, "t");

    // Out of order, one missing: nothing a pull or the status reads moves.
    assert_eq!(server.part_kept(&laptop.token, &parts[2]).await, 1);
    assert_eq!(server.part_kept(&laptop.token, &parts[0]).await, 2);
    let pulled = server.pull(&phone.token, 0).await;
    assert_eq!(pulled.len(), 2);
    assert_eq!(pulled[1], ChangeLine::End { head: 1 });
    assert_eq!(server.status(&phone.token).await, before);
    server
        .commit(&laptop.token, &batch.commit(3))
        .await
        .refused(409, "upload_incomplete");
    assert_eq!(server.status(&phone.token).await, before);
    assert_eq!(server.uploads(), [(batch.batch_id.clone(), 2)]);

    // The last part, then the commit: one rev with every record.
    assert_eq!(server.part_kept(&laptop.token, &parts[1]).await, 3);
    assert_eq!(server.status(&phone.token).await, before);
    assert_eq!(server.committed(&laptop.token, &batch.commit(3)).await, 2);
    let pulled = server.pull(&phone.token, 1).await;
    assert_eq!(pulled.len(), 7);
    assert!(pulled[..6].iter().all(|line| change(line).0 == 2));
    let mut model = Model::default();
    model.apply(&first);
    model.apply(&batch);
    let status = server.status(&phone.token).await;
    assert_eq!((status.head, status.records), (2, 7));
    assert_eq!(status.digest, model.digest());
    assert!(server.uploads().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn parts_and_commits_sent_again_are_written_once() {
    let server = TestServer::new();
    let laptop = server.pair("laptop").await;
    let phone = server.pair("phone").await;
    let (batch, parts) = split(&server, 0, "t");
    // A part whose answer was lost goes again: kept once.
    assert_eq!(server.part_kept(&laptop.token, &parts[0]).await, 1);
    assert_eq!(server.part_kept(&laptop.token, &parts[0]).await, 1);
    // The same place with other records, a record another part holds, or
    // another header under the batch's id: a device's bug, refused.
    let mut other = parts[0].clone();
    other.records = vec![live("task", &["x"], json!({"title": "x"}))];
    server
        .send_part(&laptop.token, &other)
        .await
        .refused(400, "invalid_request");
    let mut overlapping = parts[1].clone();
    overlapping.records.push(parts[0].records[0].clone());
    server
        .send_part(&laptop.token, &overlapping)
        .await
        .refused(400, "invalid_request");
    let mut recounted = parts[1].clone();
    recounted.parts = 4;
    server
        .send_part(&laptop.token, &recounted)
        .await
        .refused(400, "invalid_request");
    assert_eq!(server.uploads(), [(batch.batch_id.clone(), 1)]);
    assert_eq!(server.part_kept(&laptop.token, &parts[1]).await, 2);
    assert_eq!(server.part_kept(&laptop.token, &parts[2]).await, 3);
    // Parts that do not hold what the commit names are never written.
    let mut wrong = batch.commit(3);
    wrong.records = 5;
    server
        .commit(&laptop.token, &wrong)
        .await
        .refused(400, "invalid_request");
    let mut wrong = batch.commit(3);
    wrong.digest = Digest::EMPTY;
    server
        .commit(&laptop.token, &wrong)
        .await
        .refused(400, "invalid_request");
    // Another device cannot commit this device's parts.
    server
        .commit(&phone.token, &batch.commit(3))
        .await
        .refused(400, "invalid_request");
    assert_eq!(server.status(&laptop.token).await.head, 0);

    // The commit's answer was lost: the same commit answers the same rev.
    assert_eq!(server.committed(&laptop.token, &batch.commit(3)).await, 1);
    let after = server.status(&laptop.token).await;
    assert_eq!(server.committed(&laptop.token, &batch.commit(3)).await, 1);
    // A part sent after its batch was written changes nothing.
    assert_eq!(server.part_kept(&laptop.token, &parts[2]).await, 3);
    assert!(server.uploads().is_empty());
    assert_eq!(server.status(&laptop.token).await, after);
    // So does a whole batch of the same records under the same id; the
    // same id for other records is refused.
    assert_eq!(server.pushed(&laptop.token, &batch).await, 1);
    let other = server.batch(1, vec![live("task", &["y"], json!({"title": "y"}))]);
    assert_eq!(server.pushed(&phone.token, &other).await, 2);
    assert_eq!(server.committed(&laptop.token, &batch.commit(3)).await, 1);
    let mut reused = batch.commit(3);
    reused.base = 2;
    server
        .commit(&laptop.token, &reused)
        .await
        .refused(400, "invalid_request");
    let status = server.status(&laptop.token).await;
    assert_eq!((status.head, status.records), (2, 7));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn parts_on_a_head_that_moved_are_refused_and_dropped() {
    let server = TestServer::new();
    let laptop = server.pair("laptop").await;
    let phone = server.pair("phone").await;
    let (batch, parts) = split(&server, 0, "t");
    server.part_kept(&laptop.token, &parts[0]).await;
    server.part_kept(&laptop.token, &parts[1]).await;
    // Another device's batch moves the head; the parts can never be
    // committed now, and that batch's write drops them.
    let other = server.batch(0, vec![live("task", &["y"], json!({"title": "y"}))]);
    assert_eq!(server.pushed(&phone.token, &other).await, 1);
    assert!(server.uploads().is_empty());
    server
        .send_part(&laptop.token, &parts[2])
        .await
        .refused(409, "stale_base");
    server
        .commit(&laptop.token, &batch.commit(3))
        .await
        .refused(409, "stale_base");
    assert!(server.uploads().is_empty());
    // The same once the parts are all there, and for a commit after the
    // head moved by another batch in parts.
    let (mine, my_parts) = split(&server, 1, "m");
    let (theirs, their_parts) = split(&server, 1, "o");
    for part in &my_parts {
        server.part_kept(&laptop.token, part).await;
    }
    for part in &their_parts {
        server.part_kept(&phone.token, part).await;
    }
    assert_eq!(server.uploads().len(), 2);
    assert_eq!(server.committed(&phone.token, &theirs.commit(3)).await, 2);
    assert!(server.uploads().is_empty());
    server
        .commit(&laptop.token, &mine.commit(3))
        .await
        .refused(409, "stale_base");
    // A base past the head: the file is older than the device's cursor.
    let mut ahead = my_parts[0].clone();
    ahead.base = 7;
    server
        .send_part(&laptop.token, &ahead)
        .await
        .refused(409, "epoch_mismatch");
    let status = server.status(&laptop.token).await;
    assert_eq!((status.head, status.records), (2, 7));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unfinished_uploads_are_dropped_by_the_next_upload_or_in_time() {
    let server = TestServer::new();
    let laptop = server.pair("laptop").await;
    let phone = server.pair("phone").await;
    let (left, left_parts) = split(&server, 0, "l");
    server.part_kept(&laptop.token, &left_parts[0]).await;
    // The laptop's round ended; its next upload drops the one it left.
    let (next, next_parts) = split(&server, 0, "n");
    server.part_kept(&laptop.token, &next_parts[0]).await;
    assert_eq!(server.uploads(), [(next.batch_id.clone(), 1)]);
    server
        .commit(&laptop.token, &left.commit(3))
        .await
        .refused(409, "upload_incomplete");
    // Another device's upload keeps it while it is fresh...
    let (phones, phone_parts) = split(&server, 0, "p");
    server.part_kept(&phone.token, &phone_parts[0]).await;
    assert_eq!(server.uploads().len(), 2);
    // ...and drops it a day after its last part.
    server.advance(rhythm_sync_server::store::UPLOAD_TTL_MS);
    let (_, later_parts) = split(&server, 0, "q");
    server.part_kept(&phone.token, &later_parts[0]).await;
    assert_eq!(server.uploads().len(), 1);
    // The hourly sweep drops what no later upload reaches.
    server.advance(rhythm_sync_server::store::UPLOAD_TTL_MS);
    assert_eq!(
        server.server.store().prune_uploads(server.now()).unwrap(),
        1
    );
    assert!(server.uploads().is_empty());
    server
        .commit(&phone.token, &phones.commit(3))
        .await
        .refused(409, "upload_incomplete");
    assert_eq!(server.status(&laptop.token).await.head, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revoking_a_device_drops_its_unfinished_uploads() {
    let server = TestServer::new();
    let laptop = server.pair("laptop").await;
    let phone = server.pair("phone").await;
    let (mine, my_parts) = split(&server, 0, "l");
    server.part_kept(&laptop.token, &my_parts[0]).await;
    let (_, phone_parts) = split(&server, 0, "p");
    server.part_kept(&phone.token, &phone_parts[0]).await;
    server.part_kept(&phone.token, &phone_parts[1]).await;
    assert_eq!(server.uploads().len(), 2);
    server.revoke(&laptop.token, &phone.device_id).await;
    assert_eq!(server.uploads(), [(mine.batch_id.clone(), 1)]);
    // The CLI's revocation too.
    server
        .server
        .store()
        .revoke(&laptop.device_id, None, server.now())
        .unwrap();
    assert!(server.uploads().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unfinished_uploads_of_the_whole_space_have_a_limit() {
    // Parts of one size: tags of one length, two records each.
    let part_bytes = {
        let probe = TestServer::new();
        let (_, parts) = split(&probe, 0, "a");
        u64::try_from(serde_json::to_vec(&parts[0]).unwrap().len()).unwrap()
    };
    // One batch's parts may take three parts' bytes; the space's
    // unfinished uploads, twice that.
    let server = TestServer::limited(Some(part_bytes * 3));
    let laptop = server.pair("laptop").await;
    let phone = server.pair("phone").await;
    let tablet = server.pair("tablet").await;
    let (laptops, laptop_parts) = split(&server, 0, "a");
    for part in &laptop_parts {
        server.part_kept(&laptop.token, part).await;
    }
    let (phones, phone_parts) = split(&server, 0, "b");
    server.part_kept(&phone.token, &phone_parts[0]).await;
    server.part_kept(&phone.token, &phone_parts[1]).await;
    let (_, tablet_parts) = split(&server, 0, "c");
    server.part_kept(&tablet.token, &tablet_parts[0]).await;
    // The space is full: the next part is refused for now, and its upload
    // goes, so the others can finish (none waits on another for a day).
    let answer = server.send_part(&phone.token, &phone_parts[2]).await;
    answer.refused(503, "unavailable");
    let mut kept = server.uploads();
    kept.sort();
    let mut expected = vec![
        (laptops.batch_id.clone(), 3),
        (tablet_parts[0].batch_id.clone(), 1),
    ];
    expected.sort();
    assert_eq!(kept, expected);
    server
        .commit(&phone.token, &phones.commit(3))
        .await
        .refused(409, "upload_incomplete");
    assert_eq!(server.committed(&laptop.token, &laptops.commit(3)).await, 1);
    assert!(server.uploads().is_empty());
    // The room is back once the batch is written.
    let (_, again) = split(&server, 1, "b");
    server.part_kept(&phone.token, &again[0]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn parts_are_checked_like_batches() {
    let server = TestServer::limited(Some(700));
    let laptop = server.pair("laptop").await;
    let (batch, parts) = split(&server, 0, "t");
    // Past the limit on a batch's parts: refused, and the parts go.
    server.part_kept(&laptop.token, &parts[0]).await;
    server.part_kept(&laptop.token, &parts[1]).await;
    let answer = server.send_part(&laptop.token, &parts[2]).await;
    answer.refused(413, "too_large");
    assert!(server.uploads().is_empty());
    server
        .commit(&laptop.token, &batch.commit(3))
        .await
        .refused(409, "upload_incomplete");
    // A record body over the record limit, as in a whole batch.
    let big = format!(
        r#"{{"batch_id":"{}","base":0,"epoch":"{}","schema":1,"part":0,"parts":3,"records":[{{"type":"note","key":"[\"big\"]","deleted":false,"body":{{"text":"{}"}}}}]}}"#,
        batch.batch_id,
        server.epoch,
        "x".repeat(1 << 20)
    );
    server
        .call(
            "POST",
            "/v1/batches/parts",
            Some(&laptop.token),
            Some(big.into_bytes()),
        )
        .await
        .refused(413, "too_large");
    // Malformed: a place past the count, no records, or not a part.
    let mut past = parts[0].clone();
    past.part = 3;
    let mut empty = parts[0].clone();
    empty.records.clear();
    for body in [
        serde_json::to_vec(&past).unwrap(),
        serde_json::to_vec(&empty).unwrap(),
        serde_json::to_vec(&batch).unwrap(),
    ] {
        server
            .call("POST", "/v1/batches/parts", Some(&laptop.token), Some(body))
            .await
            .refused(400, "invalid_request");
    }
    server
        .call(
            "POST",
            "/v1/batches/commit",
            Some(&laptop.token),
            Some(b"{\"batch_id\":1}".to_vec()),
        )
        .await
        .refused(400, "invalid_request");
    // The schema and the epoch, as for a batch.
    let mut old = parts[0].clone();
    old.schema = 1;
    let mut newer = batch.clone();
    newer.batch_id = uuid_v7(server.now(), &OsRandom).unwrap();
    newer.schema = 2;
    server.pushed(&laptop.token, &newer).await;
    old.base = 1;
    server
        .send_part(&laptop.token, &old)
        .await
        .refused(426, "upgrade_required");
    let mut elsewhere = parts[0].clone();
    elsewhere.schema = 2;
    elsewhere.base = 1;
    elsewhere.epoch = uuid_v7(server.now(), &OsRandom).unwrap();
    server
        .send_part(&laptop.token, &elsewhere)
        .await
        .refused(409, "epoch_mismatch");
    // Without a token, nothing.
    server
        .call(
            "POST",
            "/v1/batches/parts",
            None,
            Some(serde_json::to_vec(&parts[0]).unwrap()),
        )
        .await
        .refused(401, "unauthorized");
    assert!(server.uploads().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failure_inside_a_commit_writes_nothing_and_keeps_the_parts() {
    let server = TestServer::new();
    let device = server.pair("laptop").await;
    let (batch, parts) = split(&server, 0, "t");
    for part in &parts {
        server.part_kept(&device.token, part).await;
    }
    let before = server.status(&device.token).await;
    let saboteur = rusqlite::Connection::open(server.server.store().path()).unwrap();
    saboteur
        .execute_batch(
            r#"CREATE TRIGGER poison BEFORE INSERT ON record WHEN NEW.key = '["t4"]'
               BEGIN SELECT RAISE(ABORT, 'injected failure'); END;"#,
        )
        .unwrap();
    server
        .commit(&device.token, &batch.commit(3))
        .await
        .refused(500, "internal");
    assert_eq!(server.status(&device.token).await, before);
    assert_eq!(
        server.pull(&device.token, 0).await,
        [ChangeLine::End { head: 0 }]
    );
    assert_eq!(server.uploads(), [(batch.batch_id.clone(), 3)]);
    saboteur.execute_batch("DROP TRIGGER poison").unwrap();
    assert_eq!(server.committed(&device.token, &batch.commit(3)).await, 1);
    assert_eq!(server.status(&device.token).await.records, 6);
}

#[test]
fn a_file_without_the_upload_tables_gets_them_when_opened() {
    let directory =
        std::env::temp_dir().join(format!("rhythm-sync-api-old-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    Store::create(&directory, START_MS, &OsRandom).unwrap();
    let path = directory.join(rhythm_sync_server::store::DATABASE_FILE);
    {
        // A file an older server made: no upload tables.
        let connection = rusqlite::Connection::open(&path).unwrap();
        connection
            .execute_batch("DROP TABLE upload_record; DROP TABLE upload_part; DROP TABLE upload;")
            .unwrap();
    }
    let store = Store::open(&directory).unwrap();
    assert!(store.uploads().unwrap().is_empty());
    drop(store);
    let report = rhythm_sync_server::maintenance::check(&directory).unwrap();
    assert!(report.is_consistent(), "{:?}", report.problems);
    let _ = std::fs::remove_dir_all(&directory);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn epochs_and_schemas_are_checked() {
    let server = TestServer::new();
    let device = server.pair("laptop").await;
    let other_epoch = uuid_v7(server.now(), &OsRandom).unwrap();
    server
        .pull_as(&device.token, 0, &other_epoch, 1)
        .await
        .refused(409, "epoch_mismatch");
    let mut batch = server.batch(0, vec![live("task", &["a"], json!({}))]);
    batch.epoch.clone_from(&other_epoch);
    server
        .push(&device.token, &batch)
        .await
        .refused(409, "epoch_mismatch");
    server
        .pull_as(&device.token, 1, &server.epoch, 1)
        .await
        .refused(409, "epoch_mismatch");

    // A newer app pushes schema 2: the space is at 2 from then on.
    let mut newer = server.batch(0, vec![live("task", &["a"], json!({"new": true}))]);
    newer.schema = 2;
    assert_eq!(server.pushed(&device.token, &newer).await, 1);
    assert_eq!(server.status(&device.token).await.sync_schema, 2);
    let older = server.batch(1, vec![live("task", &["b"], json!({}))]);
    server
        .push(&device.token, &older)
        .await
        .refused(426, "upgrade_required");
    server
        .pull_as(&device.token, 0, &server.epoch, 1)
        .await
        .refused(426, "upgrade_required");
    assert_eq!(
        server
            .pull_as(&device.token, 0, &server.epoch, 2)
            .await
            .status,
        200
    );
    assert_eq!(
        server
            .pull_as(&device.token, 0, &server.epoch, 3)
            .await
            .status,
        200
    );
    // A newer push raises it again; an older schema never lowers it.
    let mut newest = server.batch(1, vec![live("task", &["b"], json!({}))]);
    newest.schema = 3;
    server.pushed(&device.token, &newest).await;
    assert_eq!(server.status(&device.token).await.sync_schema, 3);
    assert_eq!(server.status(&device.token).await.head, 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversized_requests_are_refused() {
    let server = TestServer::new();
    let device = server.pair("laptop").await;
    // Declared too large: refused before reading.
    let request = Request::builder()
        .method("POST")
        .uri("/v1/batches")
        .header("authorization", format!("Bearer {}", device.token))
        .header("content-length", "33554433")
        .body(HttpBody::from("{}"))
        .unwrap();
    let answer = handle(&server.server, request).await;
    assert_eq!(answer.status().as_u16(), 413);
    // Too large as read.
    let over = vec![b' '; (32 << 20) + 1];
    server
        .call("POST", "/v1/batches", Some(&device.token), Some(over))
        .await
        .refused(413, "too_large");
    // One record body over 1 MiB.
    let text = "x".repeat(1 << 20);
    let raw = format!(
        r#"{{"batch_id":"{}","base":0,"epoch":"{}","schema":1,"records":[{{"type":"note","key":"[\"n\"]","deleted":false,"body":{{"text":"{text}"}}}}]}}"#,
        uuid_v7(server.now(), &OsRandom).unwrap(),
        server.epoch
    );
    server
        .call(
            "POST",
            "/v1/batches",
            Some(&device.token),
            Some(raw.into_bytes()),
        )
        .await
        .refused(413, "too_large");
    // Just under the record limit is fine.
    let fits = "x".repeat((1 << 20) - 11);
    let batch = server.batch(0, vec![live("note", &["n"], json!({"text": fits}))]);
    assert_eq!(server.pushed(&device.token, &batch).await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn malformed_batches_and_queries_are_invalid_requests() {
    let server = TestServer::new();
    let device = server.pair("laptop").await;
    let id = uuid_v7(server.now(), &OsRandom).unwrap();
    let epoch = server.epoch.clone();
    let record = r#"{"type":"task","key":"[\"a\"]","deleted":false,"body":{}}"#;
    for body in [
        "not json".to_owned(),
        "{}".to_owned(),
        format!(r#"{{"batch_id":"{id}","base":0,"epoch":"{epoch}","schema":1,"records":[]}}"#),
        format!(r#"{{"batch_id":"x","base":0,"epoch":"{epoch}","schema":1,"records":[{record}]}}"#),
        format!(
            r#"{{"batch_id":"{id}","base":-1,"epoch":"{epoch}","schema":1,"records":[{record}]}}"#
        ),
        format!(
            r#"{{"batch_id":"{id}","base":0,"epoch":"{epoch}","schema":0,"records":[{record}]}}"#
        ),
        format!(
            r#"{{"batch_id":"{id}","base":0,"epoch":"{epoch}","schema":1,"records":[{record},{record}]}}"#
        ),
        format!(
            r#"{{"batch_id":"{id}","base":0,"epoch":"{epoch}","schema":1,"records":[{{"type":"Task","key":"[\"a\"]","deleted":true}}]}}"#
        ),
        format!(
            r#"{{"batch_id":"{id}","base":0,"epoch":"{epoch}","schema":1,"records":[{{"type":"task","key":"[ \"a\" ]","deleted":true}}]}}"#
        ),
        format!(
            r#"{{"batch_id":"{id}","base":0,"epoch":"{epoch}","schema":1,"records":[{{"type":"task","key":"[\"a\"]","deleted":false}}]}}"#
        ),
        format!(
            r#"{{"batch_id":"{id}","base":0,"epoch":"{epoch}","schema":1,"records":[{{"type":"task","key":"[\"a\"]","deleted":true,"body":{{}}}}]}}"#
        ),
        format!(
            r#"{{"batch_id":"{id}","base":0,"epoch":"{epoch}","schema":1,"records":[{{"type":"task","key":"[\"a\"]","deleted":false,"body":[]}}]}}"#
        ),
    ] {
        server
            .call(
                "POST",
                "/v1/batches",
                Some(&device.token),
                Some(body.clone().into_bytes()),
            )
            .await
            .refused(400, "invalid_request");
    }
    for query in [
        String::new(),
        "?after=0&schema=1".to_owned(),
        format!("?after=x&epoch={epoch}&schema=1"),
        format!("?after=0&epoch={epoch}&schema=0"),
        format!("?after=0&after=0&epoch={epoch}&schema=1"),
    ] {
        server
            .call(
                "GET",
                &format!("/v1/changes{query}"),
                Some(&device.token),
                None,
            )
            .await
            .refused(400, "invalid_request");
    }
    let status = server.status(&device.token).await;
    assert_eq!((status.head, status.records), (0, 0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pull_reads_one_snapshot_while_batches_are_written() {
    let server = TestServer::new();
    let device = server.pair("laptop").await;
    // About 1.5 MiB of changes: more than the stream runs ahead of its reader.
    let text = "x".repeat(32 * 1024);
    let records: Vec<Record> = (0..48)
        .map(|index| live("note", &[&format!("n{index:02}")], json!({"text": text})))
        .collect();
    server
        .pushed(&device.token, &server.batch(0, records))
        .await;

    let request = Request::builder()
        .uri(format!(
            "/v1/changes?after=0&epoch={}&schema=1",
            server.epoch
        ))
        .header("authorization", format!("Bearer {}", device.token))
        .body(HttpBody::empty())
        .unwrap();
    let response = handle(&server.server, request).await;
    assert_eq!(response.status().as_u16(), 200);
    let mut body = response.into_body();
    let first = body.frame().await.unwrap().unwrap().into_data().unwrap();
    // A batch lands while the pull is half sent. It changes a record the
    // pull has not sent yet and adds one.
    let late = server.batch(
        1,
        vec![
            live("note", &["n47"], json!({"text": "changed"})),
            live("note", &["late"], json!({"text": "late"})),
        ],
    );
    assert_eq!(server.pushed(&device.token, &late).await, 2);
    let mut received = first.to_vec();
    while let Some(frame) = body.frame().await {
        received.extend_from_slice(&frame.unwrap().into_data().unwrap());
    }
    let pulled = lines(&String::from_utf8(received).unwrap());
    // Rev 1 whole, as it was: n47 with its first text, no late record.
    assert_eq!(pulled.len(), 49);
    assert!(pulled[..48].iter().all(|line| change(line).0 == 1));
    assert_eq!(
        change(&pulled[47]).1,
        &live("note", &["n47"], json!({"text": text}))
    );
    assert_eq!(pulled[48], ChangeLine::End { head: 1 });
    // The next pull has the late batch.
    assert_eq!(server.pull(&device.token, 1).await.len(), 3);
}

#[test]
fn a_snapshot_does_not_see_later_batches() {
    let directory =
        std::env::temp_dir().join(format!("rhythm-sync-snapshot-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    let space = Store::create(&directory, START_MS, &OsRandom).unwrap();
    let store = Store::open(&directory).unwrap();
    let (code, _) = store.new_pairing_code(None, START_MS, &OsRandom).unwrap();
    let device = store.pair(&code, "laptop", START_MS, &OsRandom).unwrap();
    let batch = |base: u64, records: Vec<Record>| BatchRequest {
        batch_id: uuid_v7(START_MS, &OsRandom).unwrap(),
        base,
        epoch: space.epoch.clone(),
        schema: 1,
        records,
    };
    let first = batch(0, vec![live("task", &["a"], json!({"v": 1}))]);
    store.write_batch(&device.id, &first, START_MS).unwrap();
    let snapshot = store.snapshot().unwrap();
    // Rev 2 changes "a" and adds "b" before the snapshot reads its records.
    let second = batch(
        1,
        vec![
            live("task", &["a"], json!({"v": 2})),
            live("task", &["b"], json!({})),
        ],
    );
    store.write_batch(&device.id, &second, START_MS).unwrap();
    assert_eq!(snapshot.space().head, 1);
    let mut seen = Vec::new();
    snapshot
        .for_each_after(0, |record| {
            seen.push(record);
            std::ops::ControlFlow::Continue(())
        })
        .unwrap();
    assert_eq!(
        seen,
        [StoredRecord {
            rev: 1,
            kind: "task".into(),
            key: r#"["a"]"#.into(),
            body: Some(r#"{"v":1}"#.into()),
        }]
    );
    assert_eq!(store.space().unwrap().head, 2);
    drop((snapshot, store));
    std::fs::remove_dir_all(&directory).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn error_answers_hold_no_record_keys_or_bodies() {
    let server = TestServer::new();
    let laptop = server.pair("laptop").await;
    // An interest is keyed by the name the person typed.
    let private = "내가 쓴 관심사 KEY-SECRET-6b0e";
    let record = || live("interest", &[private], json!({"name": "BODY-SECRET-2c4d"}));
    let mut answers = Vec::new();
    // The same record twice in a batch, and in a part.
    let twice = server.batch(0, vec![record(), record()]);
    answers.push(server.push(&laptop.token, &twice).await);
    answers.push(
        server
            .send_part(&laptop.token, &twice.part(0, 2, 0..2))
            .await,
    );
    // A record another part of the batch holds.
    let halves = server.batch(0, vec![record(), gone("task", &["a"])]);
    server
        .part_kept(&laptop.token, &halves.part(0, 2, 0..1))
        .await;
    let mut overlapping = halves.part(1, 2, 1..2);
    overlapping.records.push(record());
    answers.push(server.send_part(&laptop.token, &overlapping).await);
    for answer in &answers {
        answer.refused(400, "invalid_request");
        let text = answer.text();
        for secret in [private, "KEY-SECRET", "BODY-SECRET", "관심사"] {
            assert!(!text.contains(secret), "{text}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn logs_hold_no_bodies_tokens_codes_names_or_keys() {
    let server = TestServer::new();
    let code = server.cli_code();
    let answer = server.pair_with(&code, "NAME-SECRET-5d1f").await;
    let laptop: Paired = answer.parse();
    // A refused pairing with text of its own.
    server
        .pair_with(&code, "NAME-SECRET-5d1f")
        .await
        .refused(401, "pairing_failed");
    let made: NewPairingCode = server
        .call("POST", "/v1/pairing-codes", Some(&laptop.token), None)
        .await
        .parse();
    let phone: Paired = server
        .pair_with(made.code.as_str(), "NAME-SECRET-77ab")
        .await
        .parse();
    let batch = server.batch(
        0,
        vec![
            live(
                "task",
                &["KEY-SECRET-0c1d"],
                json!({"title": "BODY-SECRET-9e2f"}),
            ),
            live(
                "notice_state",
                &["scc", "KEY-SECRET-4a4a"],
                json!({"read_at": "BODY-SECRET-1b3c"}),
            ),
        ],
    );
    server.pushed(&laptop.token, &batch).await;
    let pulled = server.pull(&phone.token, 0).await;
    assert_eq!(pulled.len(), 3);
    let parted = server.batch(
        1,
        vec![
            live(
                "task",
                &["KEY-SECRET-77c1"],
                json!({"title": "BODY-SECRET-55d0"}),
            ),
            gone("task", &["KEY-SECRET-0c1d"]),
        ],
    );
    server
        .part_kept(&laptop.token, &parted.part(1, 2, 1..2))
        .await;
    server
        .part_kept(&laptop.token, &parted.part(0, 2, 0..1))
        .await;
    server.committed(&laptop.token, &parted.commit(2)).await;
    server
        .call("GET", "/v1/devices", Some(&phone.token), None)
        .await;
    server
        .call(
            "POST",
            &format!("/v1/devices/{}:revoke", phone.device_id),
            Some(&laptop.token),
            None,
        )
        .await;
    server
        .call("GET", "/v1/status", Some(&phone.token), None)
        .await;
    server
        .call(
            "GET",
            &format!(
                "/v1/changes?after=0&epoch={}&schema=1&q=QUERY-SECRET-3e3e",
                server.epoch
            ),
            Some(&laptop.token),
            None,
        )
        .await;
    let logs = captured_logs().text();
    for secret in [
        laptop.token.as_str(),
        phone.token.as_str(),
        code.as_str(),
        &code.replace('-', ""),
        made.code.as_str(),
        &made.code.grouped(),
        "NAME-SECRET",
        "BODY-SECRET",
        "KEY-SECRET",
        "QUERY-SECRET",
    ] {
        assert!(!logs.contains(secret), "the logs hold {secret}");
    }
    // The lines are there, with what may be logged.
    for expected in [
        "\"route\":\"pair\"",
        "\"route\":\"batches\"",
        "\"route\":\"changes\"",
        "\"route\":\"revoke\"",
        "\"route\":\"batch_parts\"",
        "\"route\":\"batch_commit\"",
        "batch part accepted",
        "batch accepted",
        "changes sent",
        "device paired",
        &laptop.device_id,
    ] {
        assert!(logs.contains(expected), "the logs lack {expected}");
    }
}
