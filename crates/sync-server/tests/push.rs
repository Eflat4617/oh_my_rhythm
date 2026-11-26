//! Server push end to end (PHASE8-PLAN §2.6, DECISIONS D88): phones
//! register through account mode's routes, the account's core asks for a
//! notice (`Supervisor::push_notify`), and the supervisor delivers it through
//! the FCM provider to fake Google servers on 127.0.0.1 (OAuth and FCM v1,
//! `support/fake_google.rs`), signed with an RSA key made in the test.
//! What Google receives is the sealed payload only; access tokens are reused
//! and renewed; a token FCM no longer knows loses its registration; 429 and
//! 5xx back off; quiet hours, the rate limit and dedupe hold or skip; an
//! account's pushes reach its own phones only; a key missing for five
//! minutes asks the phones for it; no secret reaches a log.

// Test code: a failed unwrap is a failed test.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use axum::body::Body as HttpBody;
use axum::http::Request;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rhythm_device_sync::account::{AccountKey, Ciphertext, Derived, Kdf, Salt, WrappedKey};
use rhythm_device_sync::push::{self, PushKey, PushPayload};
use rhythm_device_sync::wire::{LoggedIn, PushKind, PushNotice, PushOutcome, PushState};
use rhythm_sync_server::accounts::{
    self, Accounts, KeyHolder as _, MemoryKeys, Pepper, Supervisor,
};
use rhythm_sync_server::push::Delivered;
use rhythm_sync_server::push::fcm::{Fcm, ServiceAccount, ServiceAccountError};
use rhythm_sync_server::system::{Clock, OsRandom};
use rhythm_sync_server::{Store, StoreError};
use serde_json::{Value, json};
use support::fake_google::{FakeGoogle, Scripted, Sent};
use support::fake_rsa::{service_account_json, test_key};

const MINUTE: i64 = 60 * 1000;
const HOUR: i64 = 60 * MINUTE;
/// 2025-11-25 00:00 in Seoul.
const SEOUL_MIDNIGHT: i64 = 1_763_996_400_000;
/// Noon in Seoul.
const START_MS: i64 = SEOUL_MIDNIGHT + 12 * HOUR;
const PEPPER: [u8; 32] = [0x5e; 32];
const PROJECT: &str = "rhythm-push-test";
const EMAIL: &str = "rhythm-push@rhythm-push-test.iam.gserviceaccount.com";
const TITLE: &str = "새 과제: 자료구조 3차 과제";
const BODY: &str = "마감 12월 1일 23:59, 제출 파일 하나";
const TARGET: &str = "assignment/0190d5c9-target";

#[derive(Debug)]
struct ManualClock(AtomicI64);

impl Clock for ManualClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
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

fn temporary(name: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let path = std::env::temp_dir().join(format!(
        "rhythm-sync-push-{name}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&path);
    path
}

struct Answer {
    status: u16,
    bytes: Vec<u8>,
}

impl Answer {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }

    fn code(&self) -> String {
        serde_json::from_slice::<Value>(&self.bytes).unwrap_or(Value::Null)["code"]
            .as_str()
            .unwrap_or("")
            .to_owned()
    }

    fn parse<T: serde::de::DeserializeOwned>(&self) -> T {
        serde_json::from_slice(&self.bytes)
            .unwrap_or_else(|error| panic!("{error}: {} {}", self.status, self.text()))
    }

    #[track_caller]
    fn ok(&self) -> &Self {
        assert_eq!(self.status, 200, "{}", self.text());
        self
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

struct Server {
    supervisor: Arc<Supervisor>,
    keys: Arc<MemoryKeys>,
    clock: Arc<ManualClock>,
    google: FakeGoogle,
    root: PathBuf,
    next_address: AtomicU32,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Server {
    async fn new() -> Self {
        Self::with_push(true).await
    }

    async fn with_push(push: bool) -> Self {
        captured_logs();
        let root = temporary("server");
        let data = root.join("data");
        Accounts::create(&data, START_MS).unwrap();
        let clock = Arc::new(ManualClock(AtomicI64::new(START_MS)));
        let google = FakeGoogle::start(PROJECT, EMAIL, &test_key().public_der).await;
        let keys = Arc::new(MemoryKeys::default());
        let mut supervisor = Supervisor::new(
            Accounts::open(&data, Pepper::from_bytes(PEPPER)).unwrap(),
            keys.clone(),
            clock.clone(),
            Arc::new(OsRandom),
        );
        if push {
            let account =
                ServiceAccount::parse(service_account_json(PROJECT, EMAIL).as_bytes()).unwrap();
            let fcm =
                Fcm::with_endpoints(account, clock.clone(), &google.token_uri(), &google.origin)
                    .unwrap();
            supervisor = supervisor.with_push_provider(Arc::new(fcm));
        }
        Self {
            supervisor: Arc::new(supervisor),
            keys,
            clock,
            google,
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

    fn set(&self, ms: i64) {
        self.clock.0.store(ms, Ordering::SeqCst);
    }

    async fn call(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> Answer {
        let n = self.next_address.fetch_add(1, Ordering::SeqCst);
        let mut request = Request::builder().method(method).uri(path).header(
            "x-forwarded-for",
            format!("10.9.{}.{}", (n >> 8) & 0xff, n & 0xff),
        );
        if let Some(token) = token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let request = request
            .body(body.map_or_else(HttpBody::empty, |body| HttpBody::from(body.to_string())))
            .unwrap();
        let response = accounts::handle(&self.supervisor, request).await;
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec();
        Answer { status, bytes }
    }

    /// An account with a password and a laptop: its id, the laptop and
    /// the account key.
    async fn account(&self, name: &str, seed: u8) -> (String, LoggedIn, AccountKey) {
        let (account, invitation) = self
            .supervisor
            .accounts()
            .add(name, self.now(), &OsRandom)
            .unwrap();
        let derived = Derived::from_master(&[seed; 32]).unwrap();
        let key = AccountKey::from_bytes([seed ^ 0x77; 32]);
        let laptop: LoggedIn = self
            .call(
                "POST",
                "/v1/invites/redeem",
                None,
                Some(json!({
                    "name": name,
                    "code": invitation.code.as_str(),
                    "salt": Salt::from_bytes([seed; 16]),
                    "kdf": Kdf::CURRENT,
                    "auth": derived.auth,
                    "wrapped_key": WrappedKey::new(vec![seed; 60]).unwrap(),
                    "key_commit": key.commit(),
                    "device_name": "laptop",
                    "platform": "linux",
                })),
            )
            .await
            .ok()
            .parse();
        (account.id, laptop, key)
    }

    /// Another device of the account: a phone.
    async fn phone(&self, name: &str, seed: u8) -> LoggedIn {
        let derived = Derived::from_master(&[seed; 32]).unwrap();
        self.call(
            "POST",
            "/v1/login",
            None,
            Some(json!({"name": name, "auth": derived.auth, "device_name": "phone", "platform": "android"})),
        )
        .await
        .ok()
        .parse()
    }

    async fn register(
        &self,
        phone: &LoggedIn,
        token: &str,
        key: &PushKey,
        categories: &[&str],
        sensitivity: &str,
        quiet: Option<Value>,
    ) -> Answer {
        let mut body = json!({
            "provider": "fcm",
            "token": token,
            "key": key,
            "categories": categories,
            "sensitivity": sensitivity,
        });
        if let Some(quiet) = quiet {
            body["quiet"] = quiet;
        }
        self.call("POST", "/v1/push/register", Some(&phone.token), Some(body))
            .await
    }

    async fn state(&self, device: &LoggedIn) -> PushState {
        self.call("GET", "/v1/push", Some(&device.token), None)
            .await
            .ok()
            .parse()
    }

    async fn notify(&self, account: &str, notice: PushNotice) -> PushOutcome {
        self.try_notify(account, notice).await.unwrap()
    }

    async fn try_notify(
        &self,
        account: &str,
        notice: PushNotice,
    ) -> Result<PushOutcome, rhythm_sync_server::ApiError> {
        let supervisor = Arc::clone(&self.supervisor);
        let account = account.to_owned();
        tokio::task::spawn_blocking(move || supervisor.push_notify(&account, &notice))
            .await
            .unwrap()
    }

    async fn sync(&self, account: &str) -> PushOutcome {
        let supervisor = Arc::clone(&self.supervisor);
        let account = account.to_owned();
        tokio::task::spawn_blocking(move || supervisor.push_sync(&account, None))
            .await
            .unwrap()
            .unwrap()
    }

    async fn request_keys(&self) -> usize {
        let supervisor = Arc::clone(&self.supervisor);
        tokio::task::spawn_blocking(move || supervisor.request_keys())
            .await
            .unwrap()
            .unwrap()
    }

    async fn deliver(&self) -> Delivered {
        self.supervisor.deliver_pushes().await
    }
}

fn notice(category: &str, title: &str, dedupe: Option<&str>) -> PushNotice {
    PushNotice {
        category: category.to_owned(),
        title: title.to_owned(),
        body: BODY.to_owned(),
        target: Some(TARGET.to_owned()),
        dedupe: dedupe.map(str::to_owned),
        admits: None,
        expires_at_ms: None,
    }
}

/// What the phone reads from a message Google got.
fn opened(sent: &Sent, key: &PushKey, device: &str) -> PushPayload {
    let sealed = URL_SAFE_NO_PAD
        .decode(sent.json["message"]["data"]["c"].as_str().unwrap())
        .unwrap();
    push::open(key, device, &sealed).unwrap()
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

fn delivered(sent: u32, held: u32) -> (u32, u32) {
    (sent, held)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn google_gets_the_sealed_payload_and_nothing_else() {
    let server = Server::new().await;
    let (account, _, _) = server.account("minji", 1).await;
    let phone = server.phone("minji", 1).await;
    let key = PushKey::from_bytes([0x61; 32]);
    let token = "dQw4w9WgXcQ:APA91bFphone_token";
    let state: PushState = server
        .register(&phone, token, &key, &["cybercampus"], "important", None)
        .await
        .ok()
        .parse();
    assert_eq!(state.providers, ["fcm"]);
    let registration = state.registration.unwrap();
    assert_eq!(registration.categories, ["cybercampus"]);
    assert_eq!(registration.registered_at_ms, START_MS);
    // The phone's token and key never come back.
    let shown = server
        .call("GET", "/v1/push", Some(&phone.token), None)
        .await;
    let shown = shown.ok().text();
    assert!(
        !shown.contains("APA91b") && !shown.contains(&key.to_hex()),
        "{shown}"
    );

    let outcome = server
        .notify(
            &account,
            notice("cybercampus", TITLE, Some("assignment:42:new")),
        )
        .await;
    assert_eq!(
        outcome,
        PushOutcome {
            devices: 1,
            queued: 1,
            ..PushOutcome::default()
        }
    );
    assert_eq!(server.deliver().await.sent, 1);
    let sends = server.google.sends();
    assert_eq!(sends.len(), 1);
    let sent = &sends[0];
    assert_eq!(sent.status, 200);
    assert_eq!(sent.path, format!("/v1/projects/{PROJECT}/messages:send"));
    assert_eq!(
        sent.authorization,
        format!("Bearer {}", server.google.issued()[0])
    );
    let message = sent.json["message"].as_object().unwrap();
    let mut fields: Vec<&str> = message.keys().map(String::as_str).collect();
    fields.sort_unstable();
    assert_eq!(fields, ["android", "data", "token"]);
    assert_eq!(message["token"], token);
    assert_eq!(
        message["android"],
        json!({"priority": "HIGH", "ttl": "3600s"})
    );
    let data = message["data"].as_object().unwrap();
    assert_eq!(data.len(), 2);
    assert_eq!(data["v"], "1");
    // Not a word of the notice in what Google got, its body or its headers.
    let everything = format!("{} {:?}", sent.raw, sent.headers);
    for word in [
        TITLE,
        BODY,
        TARGET,
        "자료구조",
        "cybercampus",
        "assignment",
        "minji",
    ] {
        assert!(!everything.contains(word), "{word} in {everything}");
    }
    // The phone opens it with its key; another device's id does not.
    let payload = opened(sent, &key, &phone.device_id);
    assert_eq!(payload.kind, PushKind::Notify);
    assert_eq!(payload.v, push::PAYLOAD_VERSION);
    assert_eq!(payload.at_ms, START_MS);
    assert_eq!(payload.category.as_deref(), Some("cybercampus"));
    assert_eq!(payload.title.as_deref(), Some(TITLE));
    assert_eq!(payload.body.as_deref(), Some(BODY));
    assert_eq!(payload.target.as_deref(), Some(TARGET));
    let sealed = URL_SAFE_NO_PAD.decode(data["c"].as_str().unwrap()).unwrap();
    for word in [TITLE, BODY, TARGET, "cybercampus", "notify"] {
        assert!(
            !contains(&sealed, word.as_bytes()),
            "{word} in the sealed bytes"
        );
    }
    assert!(push::open(&key, "0190d5c7-3333-7444-8555-666677778888", &sealed).is_err());
    // One token request, its JWT signed and dated by the server's clock.
    let tokens = server.google.tokens();
    assert_eq!(tokens.len(), 1);
    let claims = tokens[0].claims.as_ref().expect("the JWT verified");
    assert_eq!(claims["iat"], START_MS / 1000);
    assert_eq!(claims["iss"], EMAIL);
    assert_eq!(tokens[0].header.as_ref().unwrap()["alg"], "RS256");
    assert!(tokens[0].raw.starts_with(
        "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion=ey"
    ));
    // The accounts file keeps no word of the notice, nor its dedupe key.
    let mut found = Vec::new();
    files_under(&server.data(), &mut found);
    for path in found {
        let bytes = std::fs::read(&path).unwrap();
        for word in [TITLE, BODY, TARGET, "assignment:42:new"] {
            assert!(
                !contains(&bytes, word.as_bytes()),
                "{word} in {}",
                path.display()
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_access_token_is_reused_for_55_minutes_and_renewed() {
    let server = Server::new().await;
    let (account, _, _) = server.account("minji", 1).await;
    let phone = server.phone("minji", 1).await;
    let key = PushKey::from_bytes([0x62; 32]);
    server
        .register(&phone, "token-of-the-phone", &key, &["replan"], "all", None)
        .await
        .ok();
    for n in 0..2 {
        server
            .notify(&account, notice("replan", &format!("제안 {n}"), None))
            .await;
    }
    assert_eq!(server.deliver().await.sent, 2);
    assert_eq!(server.google.tokens().len(), 1);
    server.advance(54 * MINUTE);
    server
        .notify(&account, notice("replan", "제안 2", None))
        .await;
    assert_eq!(server.deliver().await.sent, 1);
    assert_eq!(server.google.tokens().len(), 1, "reused within 55 minutes");
    server.advance(2 * MINUTE);
    server
        .notify(&account, notice("replan", "제안 3", None))
        .await;
    assert_eq!(server.deliver().await.sent, 1);
    let tokens = server.google.tokens();
    assert_eq!(tokens.len(), 2, "renewed after 55 minutes");
    assert_eq!(
        tokens[1].claims.as_ref().unwrap()["iat"],
        (START_MS + 56 * MINUTE) / 1000
    );
    let issued = server.google.issued();
    let sends = server.google.sends();
    assert!(
        sends[..3]
            .iter()
            .all(|sent| sent.authorization == format!("Bearer {}", issued[0]))
    );
    assert_eq!(sends[3].authorization, format!("Bearer {}", issued[1]));
    // FCM stops taking the token before its time: one new token, the same
    // message again.
    server.google.expire_tokens();
    server.advance(11 * MINUTE);
    server
        .notify(&account, notice("replan", "제안 4", None))
        .await;
    assert_eq!(server.deliver().await.sent, 1);
    let sends = server.google.sends();
    assert_eq!(sends.len(), 6);
    assert_eq!(sends[4].status, 401);
    assert_eq!(sends[5].status, 200);
    assert_eq!(
        sends[4].json["message"]["data"],
        sends[5].json["message"]["data"]
    );
    let issued = server.google.issued();
    assert_eq!(issued.len(), 3);
    assert_eq!(sends[5].authorization, format!("Bearer {}", issued[2]));
    assert!(
        server
            .google
            .tokens()
            .iter()
            .all(|token| token.claims.is_some())
    );
    // The OAuth server refusing the service account fails the message, and
    // keeps the registration.
    server.google.expire_tokens();
    server.google.script_send(Scripted::new(401, json!({})));
    server
        .google
        .script_token(Scripted::new(400, json!({"error": "invalid_grant"})));
    server.advance(11 * MINUTE);
    server
        .notify(&account, notice("replan", "제안 5", None))
        .await;
    let delivered = server.deliver().await;
    assert_eq!((delivered.sent, delivered.dropped), (0, 1));
    assert!(server.state(&phone).await.registration.is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_token_fcm_no_longer_knows_loses_its_registration() {
    let server = Server::new().await;
    let (account, _, _) = server.account("minji", 1).await;
    let old_phone = server.phone("minji", 1).await;
    let new_phone = server.phone("minji", 1).await;
    let key = PushKey::from_bytes([0x63; 32]);
    server
        .register(&old_phone, "token-gone", &key, &["replan"], "all", None)
        .await
        .ok();
    server.advance(1);
    server
        .register(&new_phone, "token-kept", &key, &["replan"], "all", None)
        .await
        .ok();
    server
        .google
        .script_send(Scripted::fcm_error(404, "UNREGISTERED"));
    let outcome = server
        .notify(&account, notice("replan", "제안", None))
        .await;
    assert_eq!(outcome.queued, 2);
    let delivered = server.deliver().await;
    assert_eq!((delivered.sent, delivered.gone), (1, 1));
    let sends = server.google.sends();
    assert_eq!(sends[0].json["message"]["token"], "token-gone");
    assert_eq!(sends[1].json["message"]["token"], "token-kept");
    assert_eq!(server.state(&old_phone).await.registration, None);
    assert!(server.state(&new_phone).await.registration.is_some());
    assert_eq!(
        server
            .notify(&account, notice("replan", "다음", None))
            .await
            .devices,
        1
    );
    server.deliver().await;
    // A 404 without FCM's own word (a wrong project, say) refuses the
    // message only: the registration stays.
    server.advance(11 * MINUTE);
    server.google.script_send(Scripted::new(
        404,
        json!({"error": {"code": 404, "status": "NOT_FOUND"}}),
    ));
    server.notify(&account, notice("replan", "또", None)).await;
    let delivered = server.deliver().await;
    assert_eq!(
        (delivered.sent, delivered.dropped, delivered.gone),
        (0, 1, 0)
    );
    assert!(server.state(&new_phone).await.registration.is_some());
    // So does a token of another sender, which FCM names.
    server.advance(11 * MINUTE);
    server
        .google
        .script_send(Scripted::fcm_error(403, "SENDER_ID_MISMATCH"));
    server
        .notify(&account, notice("replan", "또또", None))
        .await;
    assert_eq!(server.deliver().await.gone, 1);
    assert_eq!(server.state(&new_phone).await.registration, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn busy_or_failing_fcm_is_backed_off() {
    let server = Server::new().await;
    let (account, _, _) = server.account("minji", 1).await;
    let first = server.phone("minji", 1).await;
    let second = server.phone("minji", 1).await;
    let key = PushKey::from_bytes([0x64; 32]);
    server
        .register(&first, "token-first", &key, &["replan"], "all", None)
        .await
        .ok();
    server.advance(1);
    server
        .register(&second, "token-second", &key, &["replan"], "all", None)
        .await
        .ok();
    // 429 with Retry-After: the provider waits two minutes, for every phone.
    server
        .google
        .script_send(Scripted::fcm_error(429, "QUOTA_EXCEEDED").retry_after(120));
    server
        .notify(&account, notice("replan", "제안", None))
        .await;
    let delivered = server.deliver().await;
    assert_eq!(
        (delivered.sent, delivered.retried, delivered.held),
        (0, 1, 1)
    );
    assert_eq!(delivered.next_due_ms, Some(server.now() + 120_000));
    assert_eq!(server.deliver().await.sent, 0);
    server.advance(119_000);
    assert_eq!(server.deliver().await.sent, 0);
    assert_eq!(server.google.sends().len(), 1);
    server.advance(1_000);
    assert_eq!(server.deliver().await.sent, 2);
    assert_eq!(server.google.sends().len(), 3);
    // 5xx without Retry-After: ten seconds, then twenty.
    server.advance(11 * MINUTE);
    server
        .google
        .script_send(Scripted::fcm_error(503, "UNAVAILABLE"));
    server
        .google
        .script_send(Scripted::fcm_error(500, "INTERNAL"));
    server
        .notify(&account, notice("replan", "제안 2", None))
        .await;
    let first_try = server.deliver().await;
    assert_eq!((first_try.retried, first_try.held), (1, 1));
    server.advance(9_999);
    assert_eq!(server.deliver().await.sent, 0);
    server.advance(1);
    let second_try = server.deliver().await;
    assert_eq!((second_try.sent, second_try.retried), (0, 1));
    server.advance(19_999);
    assert_eq!(server.deliver().await.sent, 0);
    server.advance(1);
    assert_eq!(server.deliver().await.sent, 2);
    assert_eq!(server.google.sends().len(), 7);
    // A notice whose end comes before the wait is dropped, never sent late.
    server.advance(11 * MINUTE);
    server
        .google
        .script_send(Scripted::fcm_error(500, "INTERNAL").retry_after(600));
    let mut short = notice("replan", "곧 지나감", None);
    short.expires_at_ms = Some(server.now() + MINUTE);
    server.notify(&account, short).await;
    let late = server.deliver().await;
    assert_eq!((late.sent, late.expired), (0, 2));
    server.advance(11 * MINUTE);
    assert_eq!(server.deliver().await.sent, 0);
    assert_eq!(server.google.sends().len(), 8);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quiet_hours_the_rate_limit_and_dedupe_hold_or_skip() {
    let server = Server::new().await;
    let (account, _, _) = server.account("minji", 1).await;
    let phone = server.phone("minji", 1).await;
    let key = PushKey::from_bytes([0x65; 32]);
    let quiet = json!({"start_minute": 23 * 60, "end_minute": 7 * 60, "time_zone": "Asia/Seoul"});
    server
        .register(
            &phone,
            "token-quiet",
            &key,
            &["replan", "notice"],
            "important",
            Some(quiet),
        )
        .await
        .ok();
    // 23:30 in Seoul: the notice waits for 07:00; a sync push does not.
    server.set(SEOUL_MIDNIGHT + 23 * HOUR + 30 * MINUTE);
    server
        .notify(&account, notice("replan", "밤의 제안", None))
        .await;
    let night = server.deliver().await;
    assert_eq!(delivered(night.sent, night.held), (0, 1));
    assert_eq!(night.next_due_ms, Some(SEOUL_MIDNIGHT + 31 * HOUR));
    assert_eq!(server.sync(&account).await.queued, 1);
    assert_eq!(
        server.sync(&account).await.duplicates,
        1,
        "one sync push waits at a time"
    );
    let synced = server.deliver().await;
    assert_eq!(delivered(synced.sent, synced.held), (1, 0));
    let sends = server.google.sends();
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0].json["message"]["android"]["priority"], "NORMAL");
    let payload = opened(&sends[0], &key, &phone.device_id);
    assert_eq!(payload.kind, PushKind::Sync);
    assert_eq!(
        (payload.title, payload.body, payload.category),
        (None, None, None)
    );
    server.set(SEOUL_MIDNIGHT + 31 * HOUR - 1);
    assert_eq!(server.deliver().await.sent, 0);
    server.set(SEOUL_MIDNIGHT + 31 * HOUR);
    assert_eq!(server.deliver().await.sent, 1);
    assert_eq!(
        opened(&server.google.sends()[1], &key, &phone.device_id)
            .title
            .as_deref(),
        Some("밤의 제안")
    );
    // Three visible pushes in ten minutes; the rest wait.
    server.advance(11 * MINUTE);
    for n in 0..5 {
        assert_eq!(
            server
                .notify(&account, notice("replan", &format!("제안 {n}"), None))
                .await
                .queued,
            1
        );
    }
    let burst = server.deliver().await;
    assert_eq!(delivered(burst.sent, burst.held), (3, 2));
    server.advance(10 * MINUTE - 1);
    assert_eq!(server.deliver().await.sent, 0);
    server.advance(1);
    assert_eq!(server.deliver().await.sent, 2);
    let titles: Vec<String> = server.google.sends()[2..]
        .iter()
        .map(|sent| opened(sent, &key, &phone.device_id).title.unwrap())
        .collect();
    assert_eq!(titles, ["제안 0", "제안 1", "제안 2", "제안 3", "제안 4"]);
    // The same dedupe key is sent once.
    let first = server
        .notify(&account, notice("replan", "같은 것", Some("replan:p1")))
        .await;
    let again = server
        .notify(&account, notice("replan", "같은 것", Some("replan:p1")))
        .await;
    assert_eq!((first.queued, again.queued, again.duplicates), (1, 0, 1));
    // Categories and sensitivities the phone did not register filter.
    let other = server
        .notify(&account, notice("overload", "과부하", None))
        .await;
    assert_eq!((other.queued, other.filtered), (0, 1));
    let mut broad = notice("notice", "새 소식", None);
    broad.admits = Some(vec!["all".into()]);
    assert_eq!(server.notify(&account, broad.clone()).await.filtered, 1);
    broad.admits = Some(vec!["important".into(), "all".into()]);
    assert_eq!(server.notify(&account, broad).await.queued, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pushes_stay_within_their_account() {
    let server = Server::new().await;
    let (minji, _, _) = server.account("minji", 1).await;
    let (seoyun, _, _) = server.account("seoyun", 2).await;
    let minji_phone = server.phone("minji", 1).await;
    let seoyun_phone = server.phone("seoyun", 2).await;
    let minji_key = PushKey::from_bytes([0x66; 32]);
    let seoyun_key = PushKey::from_bytes([0x67; 32]);
    server
        .register(
            &minji_phone,
            "token-minji",
            &minji_key,
            &["replan"],
            "all",
            None,
        )
        .await
        .ok();
    server
        .register(
            &seoyun_phone,
            "token-seoyun",
            &seoyun_key,
            &["notice"],
            "all",
            None,
        )
        .await
        .ok();
    let outcome = server
        .notify(&minji, notice("replan", "민지에게", None))
        .await;
    assert_eq!((outcome.devices, outcome.queued), (1, 1));
    // Another account's category reaches nobody here.
    assert_eq!(
        server
            .notify(&minji, notice("notice", "x", None))
            .await
            .filtered,
        1
    );
    server.deliver().await;
    let sends = server.google.sends();
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0].json["message"]["token"], "token-minji");
    // Each device sees its own registration only, and unregisters only it.
    let seen = server.state(&seoyun_phone).await.registration.unwrap();
    assert_eq!(seen.categories, ["notice"]);
    server
        .call(
            "POST",
            "/v1/push/unregister",
            Some(&seoyun_phone.token),
            None,
        )
        .await
        .ok();
    assert!(server.state(&minji_phone).await.registration.is_some());
    assert_eq!(server.state(&seoyun_phone).await.registration, None);
    // The phone moves to the other account: its token goes with it, and what
    // waited for the old account never reaches it.
    server.advance(11 * MINUTE);
    server
        .notify(&minji, notice("replan", "민지만 볼 것", None))
        .await;
    server
        .register(
            &seoyun_phone,
            "token-minji",
            &seoyun_key,
            &["replan"],
            "all",
            None,
        )
        .await
        .ok();
    assert_eq!(server.state(&minji_phone).await.registration, None);
    assert_eq!(server.deliver().await.sent, 0);
    assert_eq!(
        server
            .notify(&minji, notice("replan", "아무도", None))
            .await
            .devices,
        0
    );
    server
        .notify(&seoyun, notice("replan", "서윤에게", None))
        .await;
    server.deliver().await;
    let sends = server.google.sends();
    assert_eq!(sends.len(), 2);
    let payload = opened(&sends[1], &seoyun_key, &seoyun_phone.device_id);
    assert_eq!(payload.title.as_deref(), Some("서윤에게"));
    // No such account; one turned off.
    let missing = server
        .try_notify(
            "0190d5c3-7a3b-7cde-8f00-123456789abc",
            notice("replan", "x", None),
        )
        .await;
    assert_eq!(missing.unwrap_err().status(), 404);
    server
        .supervisor
        .accounts()
        .set_disabled("minji", true, server.now())
        .unwrap();
    let off = server.try_notify(&minji, notice("replan", "x", None)).await;
    assert_eq!(off.unwrap_err().status(), 403);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_key_asks_the_phones_after_five_minutes() {
    let server = Server::new().await;
    let (account, laptop, account_key) = server.account("minji", 1).await;
    let phone = server.phone("minji", 1).await;
    let key = PushKey::from_bytes([0x68; 32]);
    server
        .register(&phone, "token-key", &key, &[], "all", None)
        .await
        .ok();
    server
        .call(
            "POST",
            "/v1/secrets",
            Some(&laptop.token),
            Some(
                json!({"name": "cybercampus", "ciphertext": Ciphertext::new(vec![7; 40]).unwrap()}),
            ),
        )
        .await
        .ok();
    // The server started without the key: five minutes, then the phones.
    assert_eq!(server.request_keys().await, 0);
    server.advance(4 * MINUTE + 59_999);
    assert_eq!(server.request_keys().await, 0);
    server.advance(1);
    assert_eq!(server.request_keys().await, 1);
    assert_eq!(server.deliver().await.sent, 1);
    let sends = server.google.sends();
    assert_eq!(sends[0].json["message"]["android"]["priority"], "HIGH");
    let payload = opened(&sends[0], &key, &phone.device_id);
    assert_eq!(payload.kind, PushKind::Key);
    assert_eq!(
        (payload.title, payload.body, payload.target),
        (None, None, None)
    );
    // Once per absence.
    server.advance(30 * MINUTE);
    assert_eq!(server.request_keys().await, 0);
    // Supplied, then forgotten on purpose: not asked again.
    server
        .call(
            "POST",
            "/v1/key",
            Some(&laptop.token),
            Some(json!({"key": account_key})),
        )
        .await
        .ok();
    assert_eq!(server.request_keys().await, 0);
    server
        .call("POST", "/v1/key:forget", Some(&laptop.token), None)
        .await
        .ok();
    server.advance(30 * MINUTE);
    assert_eq!(server.request_keys().await, 0);
    // Forgotten for the whole account: a runner's supply is refused.
    server
        .call(
            "POST",
            "/v1/key",
            Some(&laptop.token),
            Some(json!({"key": account_key})),
        )
        .await
        .refused(409, "key_forgotten");
    server.advance(30 * MINUTE);
    assert_eq!(server.request_keys().await, 0);
    // Sent again (열쇠 보내기), then lost (as by a restart): a new absence
    // asks again.
    server
        .call(
            "POST",
            "/v1/key",
            Some(&laptop.token),
            Some(json!({"key": account_key, "resume": true})),
        )
        .await
        .ok();
    assert_eq!(server.request_keys().await, 0);
    server.keys.forget(&account);
    assert_eq!(server.request_keys().await, 0);
    server.advance(5 * MINUTE);
    assert_eq!(server.request_keys().await, 1);
    assert_eq!(server.deliver().await.sent, 1);
    // An account that keeps no secret needs no key: its phones are not asked.
    let (_, _, _) = server.account("seoyun", 2).await;
    let other = server.phone("seoyun", 2).await;
    server
        .register(&other, "token-other", &key, &[], "all", None)
        .await
        .ok();
    server.request_keys().await;
    server.advance(10 * MINUTE);
    assert_eq!(server.request_keys().await, 0);
    assert_eq!(server.google.sends().len(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_revoked_device_gets_nothing() {
    let server = Server::new().await;
    let (account, laptop, _) = server.account("minji", 1).await;
    let phone = server.phone("minji", 1).await;
    let key = PushKey::from_bytes([0x69; 32]);
    server
        .register(&phone, "token-revoked", &key, &["replan"], "all", None)
        .await
        .ok();
    assert_eq!(
        server
            .notify(&account, notice("replan", "가기 전", None))
            .await
            .queued,
        1
    );
    server
        .call(
            "POST",
            &format!("/v1/devices/{}:revoke", phone.device_id),
            Some(&laptop.token),
            None,
        )
        .await
        .ok();
    let delivered = server.deliver().await;
    assert_eq!((delivered.sent, delivered.dropped), (0, 1));
    assert!(server.google.sends().is_empty());
    server
        .call("GET", "/v1/push", Some(&phone.token), None)
        .await
        .refused(401, "revoked");
    assert_eq!(
        server
            .notify(&account, notice("replan", "간 뒤", None))
            .await
            .devices,
        0
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn registrations_are_checked_and_need_a_provider() {
    let server = Server::new().await;
    let (_, _, _) = server.account("minji", 1).await;
    let phone = server.phone("minji", 1).await;
    let key = PushKey::from_bytes([0x6a; 32]);
    let good = json!({"provider": "fcm", "token": "token-SECRET-x", "key": key, "categories": ["replan"], "sensitivity": "all"});
    let mut bad = Vec::new();
    for (field, value) in [
        ("provider", json!("unifiedpush")),
        ("provider", json!("FCM")),
        ("key", json!("00")),
        ("token", json!("token SECRET with spaces")),
        ("categories", json!(["Replan"])),
        ("sensitivity", json!("")),
        (
            "quiet",
            json!({"start_minute": 60, "end_minute": 60, "time_zone": "Asia/Seoul"}),
        ),
        (
            "quiet",
            json!({"start_minute": 60, "end_minute": 61, "time_zone": "Mars/Olympus"}),
        ),
    ] {
        let mut body = good.clone();
        body[field] = value;
        bad.push(body);
    }
    for body in bad {
        let answer = server
            .call(
                "POST",
                "/v1/push/register",
                Some(&phone.token),
                Some(body.clone()),
            )
            .await;
        answer.refused(400, "invalid_request");
        assert!(!answer.text().contains("SECRET"), "{}", answer.text());
    }
    let huge = json!({"provider": "fcm", "token": "t".repeat(9000), "key": key, "categories": [], "sensitivity": "all"});
    server
        .call("POST", "/v1/push/register", Some(&phone.token), Some(huge))
        .await
        .refused(413, "too_large");
    server
        .call("POST", "/v1/push/register", None, Some(good.clone()))
        .await
        .refused(401, "unauthorized");
    assert_eq!(server.state(&phone).await.registration, None);
    server
        .call("POST", "/v1/push/register", Some(&phone.token), Some(good))
        .await
        .ok();

    // A server whose operator set up no provider says so and takes none.
    let plain = Server::with_push(false).await;
    let (_, _, _) = plain.account("minji", 1).await;
    let phone = plain.phone("minji", 1).await;
    assert_eq!(
        plain.state(&phone).await,
        PushState {
            providers: Vec::new(),
            registration: None
        }
    );
    plain
        .register(&phone, "token", &key, &[], "all", None)
        .await
        .refused(400, "invalid_request");

    // A one-space server has no push routes.
    let space = temporary("space");
    Store::create(&space, START_MS, &OsRandom).unwrap();
    let one = Arc::new(rhythm_sync_server::Server::new(
        Store::open(&space).unwrap(),
        Arc::new(ManualClock(AtomicI64::new(START_MS))),
        Arc::new(OsRandom),
    ));
    for (method, path) in [
        ("GET", "/v1/push"),
        ("POST", "/v1/push/register"),
        ("POST", "/v1/push/unregister"),
    ] {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .body(HttpBody::empty())
            .unwrap();
        let response = rhythm_sync_server::handle(&one, request).await;
        assert_eq!(response.status().as_u16(), 404, "{method} {path}");
    }
    let _ = std::fs::remove_dir_all(&space);
    let _: Option<StoreError> = None;
}

/// The service account file is checked before anything is read from it, and
/// its key, the access tokens, the phones' tokens and keys and the notices'
/// words never reach a log line.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_service_account_stays_private_and_out_of_the_logs() {
    let root = temporary("service-account");
    let data = root.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let json = service_account_json(PROJECT, EMAIL);
    let outside = root.join("fcm.json");
    std::fs::write(&outside, &json).unwrap();
    let inside = data.join("fcm.json");
    std::fs::write(&inside, &json).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        for mode in [0o644, 0o640, 0o604] {
            std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(mode)).unwrap();
            let refused = ServiceAccount::open(&outside, &data).unwrap_err();
            assert!(
                matches!(refused, ServiceAccountError::Permissions(got) if got == mode),
                "{refused:?}"
            );
        }
        std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o400)).unwrap();
        assert!(ServiceAccount::open(&outside, &data).is_ok());
        std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::set_permissions(&inside, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let account = ServiceAccount::open(&outside, &data).unwrap();
    assert_eq!(account.project_id(), PROJECT);
    assert_eq!(format!("{account:?}"), "ServiceAccount(…)");
    assert!(matches!(
        ServiceAccount::open(&inside, &data),
        Err(ServiceAccountError::InsideDataDir)
    ));
    assert!(matches!(
        ServiceAccount::open(&root.join("none.json"), &data),
        Err(ServiceAccountError::Missing(_))
    ));
    // A file whose key does not read: the error does not repeat it.
    let body = test_key().pem.lines().nth(5).unwrap().to_owned();
    let broken = json.replace(&body, &body[..body.len() - 4]);
    let refused = ServiceAccount::parse(broken.as_bytes()).unwrap_err();
    assert!(matches!(refused, ServiceAccountError::Key));
    assert!(!format!("{refused} {refused:?}").contains(&body[..20]));
    let _ = std::fs::remove_dir_all(&root);

    // A whole run: tokens fetched and renewed, a 429, an UNREGISTERED.
    let server = Server::new().await;
    let (account, laptop, account_key) = server.account("logs.check", 3).await;
    let phone = server.phone("logs.check", 3).await;
    let key = PushKey::from_bytes([0x6b; 32]);
    let fcm_token = "fcmTOKEN-logs:APA91bLOGSECRET";
    server
        .register(&phone, fcm_token, &key, &["replan"], "all", None)
        .await
        .ok();
    server
        .call(
            "POST",
            "/v1/key",
            Some(&laptop.token),
            Some(json!({"key": account_key})),
        )
        .await
        .ok();
    let mut secret = notice("replan", TITLE, Some("dedupe-LOGSECRET"));
    secret.target = Some("target-LOGSECRET".into());
    server.notify(&account, secret).await;
    server
        .google
        .script_send(Scripted::fcm_error(429, "QUOTA_EXCEEDED").retry_after(1));
    server.deliver().await;
    server.advance(2_000);
    server.google.expire_tokens();
    server.deliver().await;
    server.advance(11 * MINUTE);
    server
        .google
        .script_send(Scripted::fcm_error(404, "UNREGISTERED"));
    server
        .notify(&account, notice("replan", "마지막", None))
        .await;
    server.deliver().await;
    assert_eq!(server.google.issued().len(), 2);
    assert_eq!(server.state(&phone).await.registration, None);

    let logs = String::from_utf8(captured_logs().0.lock().unwrap().clone()).unwrap();
    assert!(
        logs.contains("push sent") && logs.contains("push registration dropped"),
        "{logs}"
    );
    let pem_lines: Vec<&str> = test_key()
        .pem
        .lines()
        .filter(|line| !line.starts_with("-----"))
        .collect();
    let mut needles: Vec<String> = pem_lines.iter().map(|line| line[..24].to_owned()).collect();
    needles.extend(server.google.issued());
    needles.extend([
        "PRIVATE KEY".to_owned(),
        "eyJhbGci".to_owned(),
        "fake-access".to_owned(),
        fcm_token.to_owned(),
        "APA91b".to_owned(),
        key.to_hex(),
        account_key.to_hex(),
        TITLE.to_owned(),
        BODY.to_owned(),
        "LOGSECRET".to_owned(),
        EMAIL.to_owned(),
        laptop.token.clone(),
        phone.token.clone(),
    ]);
    for needle in needles {
        assert!(!logs.contains(&needle), "a log line holds {needle}");
    }
}
