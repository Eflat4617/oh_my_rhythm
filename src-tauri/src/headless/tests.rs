//! A server's core against the real sync server in the same process: the
//! core's requests go over a relay to the server's handler, as the core
//! host carries them to the supervisor. It takes the space's records
//! without pushing its own, converges with two devices (I6), settles a
//! state that needs a choice by itself, pairs again after a revocation, and
//! keeps its token and the account key out of its files.
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body as HttpBody;
use axum::http::Request as HttpRequest;
use rhythm_device_sync::account::AccountKey;
use rhythm_device_sync::wire::core_link::{EmbedRequest, EmbedUnavailable, LinkToken, Method};
use rhythm_sync_server::system::{Clock as _, OsRandom, SystemClock};
use serde_json::json;

use super::*;
use crate::device_sync::commands::{check, merge, now, pair};
use crate::device_sync::testing::{assert_not_in_files, Device, LocalServer, ORIGIN};
use crate::planner::commands::create_task;
use crate::planner::model::PlannerTaskCreate;
use crate::planner::plan_tests::from;

/// Hands the core's requests to the server's handler, and its batches to
/// a scripted shared embedding when there is one; keeps the notices it is
/// asked to push.
struct ServerRelay(
    Arc<rhythm_sync_server::Server>,
    Option<Arc<classify::tests::FakeEmbedding>>,
    Arc<std::sync::Mutex<Vec<rhythm_device_sync::wire::PushNotice>>>,
);

impl Relay for ServerRelay {
    fn exchange(&self, request: RelayRequest) -> Exchange {
        let server = self.0.clone();
        Box::pin(async move {
            let method = match request.method {
                Method::Get => "GET",
                Method::Post => "POST",
            };
            let forwarded = HttpRequest::builder()
                .method(method)
                .uri(&request.path)
                .header(
                    "authorization",
                    format!("Bearer {}", request.token.expose()),
                )
                .body(if request.body.is_empty() {
                    HttpBody::empty()
                } else {
                    HttpBody::from(request.body)
                })
                .unwrap();
            let response = rhythm_sync_server::handle(&server, forwarded).await;
            let status = response.status().as_u16();
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .map_err(|_| RelayError::Interrupted)?
                .to_vec();
            Ok(RelayResponse { status, body })
        })
    }

    fn embed(&self, request: EmbedRequest) -> EmbedExchange {
        let answer = self.1.as_ref().map(|embedding| embedding.answer(request));
        Box::pin(async move { answer.ok_or(RelayError::Unreachable) })
    }

    fn notify(&self, notice: rhythm_device_sync::wire::PushNotice) -> NotifyExchange {
        self.2.lock().unwrap().push(notice);
        Box::pin(async {
            Ok(Notified::Queued(
                rhythm_device_sync::wire::PushOutcome::default(),
            ))
        })
    }
}

fn task(device: &Device, title: &str) -> String {
    device.with(|store| {
        create_task(store, &from::<PlannerTaskCreate>(json!({ "title": title })))
            .unwrap()
            .id
    })
}

async fn device(server: &LocalServer, name: &str) -> Device {
    let device = Device::new(server);
    pair(&device.sync, ORIGIN, &server.code(), name)
        .await
        .unwrap();
    assert_eq!(merge(&device.sync).await.unwrap().state, "on");
    device
}

/// A core of the server's space: its profile, and the device the
/// supervisor would make for it.
struct Joined {
    core: ServerCore,
    join: Join,
    directory: tempfile::TempDir,
}

fn join_of(server: &LocalServer, key: Option<&AccountKey>) -> Join {
    let added = server
        .server
        .store()
        .add_device("Rhythm 서버", SystemClock.now_ms(), &OsRandom)
        .unwrap();
    Join {
        account: "0190d5c8-4444-7555-8666-777788889999".into(),
        device_id: added.id,
        token: LinkToken::new(added.token),
        space: added.space,
        epoch: added.epoch,
        key_commit: key.map(AccountKey::commit),
    }
}

fn open(server: &LocalServer, key: Option<&AccountKey>) -> Joined {
    let directory = tempfile::tempdir().unwrap();
    let core = ServerCore::open(
        &directory.path().join("core"),
        Arc::new(ServerRelay(server.server.clone(), None, Arc::default())),
        School::scripted(
            Arc::new(crate::archive::cybercampus::tests::Fake::default()),
            Arc::new(school::FreeTurns::default()),
        ),
    )
    .unwrap();
    let join = join_of(server, key);
    core.join(&join).unwrap();
    Joined {
        core,
        join,
        directory,
    }
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn head(server: &LocalServer) -> u64 {
    server.server.store().space().unwrap().head
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_core_takes_the_spaces_records_and_converges_with_two_devices() {
    let server = LocalServer::new();
    let laptop = device(&server, "노트북").await;
    let phone = device(&server, "휴대폰").await;
    task(&laptop, "보고서 초안");
    task(&laptop, "발표 연습");
    now(&laptop.sync).await.unwrap();
    now(&phone.sync).await.unwrap();
    let before = head(&server);
    assert!(before > 0);

    let joined = open(&server, None);
    let core = &joined.core;
    assert_eq!(core.sync_state(), "off");
    core.start();
    until("the core's first records", || core.sync_state() == "on").await;
    let sync = &core.core().device_sync;
    // It took the server's records and pushed none of its own (a new
    // profile's defaults stay out of the space).
    assert_eq!(head(&server), before);
    assert_eq!(check(sync).await.unwrap().result, "same");

    // Changes on either device reach the core, and one on the core's side
    // would too; every side ends with the server's digest (I6).
    task(&phone, "과제 제출");
    now(&phone.sync).await.unwrap();
    let laptop_task = task(&laptop, "장보기");
    now(&laptop.sync).await.unwrap();
    now(sync).await.unwrap();
    now(&phone.sync).await.unwrap();
    for (name, device) in [("laptop", &laptop.sync), ("phone", &phone.sync)] {
        let checked = check(device).await.unwrap();
        assert_eq!(checked.result, "same", "{name}");
    }
    let checked = check(sync).await.unwrap();
    assert_eq!(checked.result, "same");
    assert_eq!(checked.local_records, checked.server_records);
    assert_eq!(checked.head, head(&server));
    let titles: Vec<String> = sync
        .with_store(|store| {
            Ok(crate::device_sync::records::tests::with_connection(
                store,
                |connection| {
                    let mut statement = connection.prepare("SELECT id FROM task").unwrap();
                    statement
                        .query_map([], |row| row.get::<_, String>(0))
                        .unwrap()
                        .map(Result::unwrap)
                        .collect()
                },
            ))
        })
        .unwrap();
    assert!(titles.contains(&laptop_task), "{titles:?}");
    assert_eq!(titles.len(), 4);

    // The supervisor's word that the space moved runs a round at once.
    task(&phone, "발표 자료");
    now(&phone.sync).await.unwrap();
    core.space_moved();
    let wanted = head(&server);
    until("the core to follow", || {
        sync.with_store(|store| store.device_sync_config())
            .is_ok_and(|config| config.cursor == wanted)
    })
    .await;
    joined.core.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_token_and_the_key_stay_in_memory() {
    let server = LocalServer::new();
    let key = AccountKey::from_bytes([0x4b; 32]);
    let joined = open(&server, Some(&key));
    let core = &joined.core;
    let root = joined.directory.path().join("core");
    let core_ref = core.core();
    // Until the key is here, the account's secrets wait for it; the token
    // works all the same.
    assert_eq!(
        core_ref.archive.cybercampus.vault.availability(),
        Err(WAITING_FOR_KEY)
    );
    assert!(!core_ref.assistant.keys().available());
    assert_eq!(
        core_ref
            .device_sync
            .tokens
            .load(CORE_ORIGIN)
            .unwrap()
            .map(|token| token.expose().to_owned()),
        Some(joined.join.token.expose().to_owned())
    );
    assert_eq!(
        core.hold_key(AccountKey::from_bytes([1; 32])),
        Err(KeyRefused)
    );
    assert!(!core.key_held());
    assert_eq!(core.hold_key(key.clone()), Ok(key.commit()));
    assert!(core.key_held());
    assert_eq!(core_ref.archive.cybercampus.vault.availability(), Ok(()));
    assert!(core_ref.assistant.keys().available());
    core.start();
    until("the core's first records", || core.sync_state() == "on").await;
    now(&core_ref.device_sync).await.unwrap();
    // Neither the key nor the token is in any file of the profile.
    assert_not_in_files(&root, &key.to_hex());
    assert_not_in_files(&root, joined.join.token.expose());
    let raw = key.bytes();
    let mut folders = vec![root.clone()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                let bytes = std::fs::read(&path).unwrap_or_default();
                assert!(
                    !bytes.windows(raw.len()).any(|window| window == raw),
                    "the key's bytes are in {}",
                    path.display()
                );
            }
        }
    }
    use std::os::unix::fs::PermissionsExt as _;
    assert_eq!(
        std::fs::metadata(&root).unwrap().permissions().mode() & 0o777,
        0o700
    );
    core.forget_key();
    assert_eq!(
        core_ref.archive.cybercampus.vault.availability(),
        Err(WAITING_FOR_KEY)
    );
    joined.core.shutdown().await;
    // The profile is free again once the core is gone.
    let reopened = ServerCore::open(
        &root,
        Arc::new(ServerRelay(server.server.clone(), None, Arc::default())),
        School::scripted(
            Arc::new(crate::archive::cybercampus::tests::Fake::default()),
            Arc::new(school::FreeTurns::default()),
        ),
    )
    .unwrap();
    reopened.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_core_settles_a_choice_and_a_revocation_by_itself() {
    let server = LocalServer::new();
    let laptop = device(&server, "노트북").await;
    task(&laptop, "보고서 초안");
    now(&laptop.sync).await.unwrap();
    let joined = open(&server, None);
    let core = &joined.core;
    core.start();
    until("the core's first records", || core.sync_state() == "on").await;
    let sync = core.core().device_sync.clone();

    // A state only a person chooses from on a device (after the server was
    // restored, say): the core matches the server.
    sync.with_store(|store| store.device_sync_set_state(SyncState::Choose))
        .unwrap();
    sync.announce_status(&sync.status().unwrap());
    until("서버에 맞추기", || core.sync_state() == "on").await;
    assert_eq!(check(&sync).await.unwrap().result, "same");

    // The operator revokes the core's device: its next round finds it
    // revoked, and the supervisor's new device pairs it again, merging what
    // it kept.
    server
        .server
        .store()
        .revoke(&joined.join.device_id, None, SystemClock.now_ms())
        .unwrap();
    now(&sync).await.ok();
    until("revoked", || core.sync_state() == "revoked").await;
    let again = join_of(&server, None);
    core.join(&again).unwrap();
    sync.announce_status(&sync.status().unwrap());
    until("on again", || core.sync_state() == "on").await;
    task(&laptop, "발표 연습");
    now(&laptop.sync).await.unwrap();
    now(&sync).await.unwrap();
    assert_eq!(check(&sync).await.unwrap().result, "same");
    joined.core.shutdown().await;
}

/// A core of the server's space with a scripted eClass behind it, each of
/// whose requests took a turn.
struct Fetching {
    joined: Joined,
    fake: Arc<crate::archive::cybercampus::tests::Fake>,
    turns: Arc<school::FreeTurns>,
    /// The notices the core asked to push.
    notices: Arc<std::sync::Mutex<Vec<rhythm_device_sync::wire::PushNotice>>>,
}

fn open_fetching(server: &LocalServer, key: &AccountKey) -> Fetching {
    open_fetching_with(server, key, None)
}

fn open_fetching_with(
    server: &LocalServer,
    key: &AccountKey,
    embedding: Option<Arc<classify::tests::FakeEmbedding>>,
) -> Fetching {
    let directory = tempfile::tempdir().unwrap();
    let fake = Arc::new(crate::archive::cybercampus::tests::Fake::default());
    let turns = Arc::new(school::FreeTurns::default());
    let notices = Arc::default();
    let core = ServerCore::open(
        &directory.path().join("core"),
        Arc::new(ServerRelay(
            server.server.clone(),
            embedding,
            Arc::clone(&notices),
        )),
        School::scripted(fake.clone(), turns.clone()),
    )
    .unwrap();
    let join = join_of(server, Some(key));
    core.join(&join).unwrap();
    Fetching {
        joined: Joined {
            core,
            join,
            directory,
        },
        fake,
        turns,
        notices,
    }
}

async fn job(
    core: &ServerCore,
    method: Method,
    path: &str,
    body: &str,
) -> (u16, serde_json::Value) {
    let answer = core.job(method, path, body.as_bytes().to_vec()).await;
    (
        answer.status,
        serde_json::from_slice(&answer.body).unwrap_or(serde_json::Value::Null),
    )
}

async fn campus_state(core: &ServerCore) -> String {
    let (status, body) = job(core, Method::Get, "/v1/core/status", "").await;
    assert_eq!(status, 200, "{body}");
    body["cybercampus"]["state"].as_str().unwrap().to_owned()
}

/// K3's evidence on one process: the login a device sealed waits for the
/// key, the core fetches from a scripted eClass once it is here (each
/// request after a turn), another device gets the tasks and the course
/// notices, a notice's file comes by its hash and no other hash does, a
/// fetch that finds nothing new sends nothing (D69), and a forgotten key
/// stops it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_core_fetches_cybercampus_with_the_sealed_login_once_the_key_is_here() {
    let server = LocalServer::new();
    let laptop = device(&server, "노트북").await;
    let phone = device(&server, "휴대폰").await;
    laptop.with(|store| {
        store.catalog(&crate::archive::definitions()).unwrap();
        store
            .set_enabled(crate::extensions::CYBERCAMPUS, true)
            .unwrap();
        store
            .subscribe(crate::archive::cybercampus::SOURCE_ID, true)
            .unwrap();
    });
    now(&laptop.sync).await.unwrap();
    let key = AccountKey::from_bytes([0x3c; 32]);
    let fetching = open_fetching(&server, &key);
    let core = &fetching.joined.core;
    core.start();
    until("the core's first records", || core.sync_state() == "on").await;
    let deadline = Instant::now() + Duration::from_secs(20);
    while campus_state(core).await == "off" {
        assert!(
            Instant::now() < deadline,
            "the settings never reached the core"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(campus_state(core).await, "no_login");

    // A device seals the login for the account; without the key it waits.
    let login = br#"{"id":"20990001","password":"right"}"#;
    let account = fetching.joined.join.account.clone();
    let sealed =
        crate::device_sync::account::secret::seal(&key, &account, 1, CYBERCAMPUS_SECRET, login)
            .unwrap();
    core.hold_secret(CYBERCAMPUS_SECRET, sealed.clone(), 1);
    assert_eq!(campus_state(core).await, "waiting_for_key");
    let (status, body) = job(core, Method::Post, "/v1/core/cybercampus/refresh", "").await;
    assert_eq!(
        (status, body["state"].as_str()),
        (200, Some("waiting_for_key")),
        "{body}"
    );
    assert_eq!(body["problem"].as_str(), Some(WAITING_FOR_KEY));
    let (status, body) = job(
        core,
        Method::Post,
        "/v1/core/cybercampus/read",
        r#"{"read":"timetable"}"#,
    )
    .await;
    assert_eq!(
        (status, body["code"].as_str()),
        (502, Some("job_failed")),
        "{body}"
    );
    assert!(
        fetching.fake.requests().is_empty(),
        "nothing went to eClass"
    );

    // The key: a refresh fetches, every request after a turn.
    core.hold_key(key.clone()).unwrap();
    assert_eq!(campus_state(core).await, "idle");
    let (status, body) = job(core, Method::Post, "/v1/core/cybercampus/refresh", "").await;
    assert_eq!(
        (status, body["state"].as_str()),
        (200, Some("running")),
        "{body}"
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    while campus_state(core).await == "running" {
        assert!(Instant::now() < deadline, "the fetch did not end");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let (_, status) = job(core, Method::Get, "/v1/core/status", "").await;
    assert_eq!(status["cybercampus"]["state"], "idle", "{status}");
    assert!(
        status["cybercampus"]["last_success_at"].is_string(),
        "{status}"
    );
    let requests = fetching.fake.requests().len();
    assert!(requests > 5, "{requests}");
    assert_eq!(
        fetching.turns.0.load(std::sync::atomic::Ordering::SeqCst),
        requests,
        "each request took its turn"
    );

    // Its rounds bring the courses, the tasks and the notices to the phone.
    now(&core.core().device_sync).await.unwrap();
    now(&phone.sync).await.unwrap();
    let projection = phone.with(crate::device_sync::records::tests::projection);
    let notices: Vec<_> = projection
        .iter()
        .filter(|((kind, _), _)| kind == "course_notice")
        .collect();
    assert!(!notices.is_empty(), "no course notice reached the phone");
    assert!(projection.keys().any(|(kind, _)| kind == "course_task"));
    assert!(phone.with(|store| !store.cybercampus_tasks().unwrap().is_empty()));
    let core_projection = core
        .core()
        .device_sync
        .with_store(|store| Ok(crate::device_sync::records::tests::projection(store)))
        .unwrap();
    for ((kind, record_key), body) in &notices {
        assert_eq!(
            core_projection.get(&(kind.clone(), record_key.clone())),
            Some(*body),
            "the phone holds the core's record"
        );
    }
    now(&laptop.sync).await.unwrap();
    for device in [&phone, &laptop] {
        assert_eq!(check(&device.sync).await.unwrap().result, "same");
    }

    // A notice's file by its hash; any other hash is 404.
    let files: Vec<serde_json::Value> = notices
        .iter()
        .flat_map(|(_, body)| {
            serde_json::from_str::<Vec<serde_json::Value>>(body.fields()["files"].as_str().unwrap())
                .unwrap()
        })
        .collect();
    let pdf = files
        .iter()
        .find(|file| file["kind"] == "attachment")
        .expect("a notice with an attachment");
    let hash = pdf["sha256"].as_str().unwrap();
    let answer = core
        .job(Method::Get, &format!("/v1/files/{hash}"), Vec::new())
        .await;
    assert_eq!(answer.status, 200);
    assert_eq!(answer.body, crate::archive::cybercampus::tests::PDF);
    assert_eq!(
        pdf["bytes"].as_i64(),
        Some(i64::try_from(crate::archive::cybercampus::tests::PDF.len()).unwrap())
    );
    for other in ["0".repeat(64), "ABC".into(), hash.to_uppercase()] {
        let answer = core
            .job(Method::Get, &format!("/v1/files/{other}"), Vec::new())
            .await;
        assert_eq!(answer.status, 404, "{other}");
    }

    // Fetched again with nothing new: nothing goes to the space (D69).
    let head_before = head(&server);
    let (status, _) = job(core, Method::Post, "/v1/core/cybercampus/refresh", "").await;
    assert_eq!(status, 200);
    let deadline = Instant::now() + Duration::from_secs(30);
    while campus_state(core).await == "running" {
        assert!(Instant::now() < deadline, "the second fetch did not end");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        fetching.fake.requests().len() > requests,
        "it fetched again"
    );
    now(&core.core().device_sync).await.unwrap();
    assert_eq!(
        head(&server),
        head_before,
        "an unchanged fetch sent records"
    );

    // A person's read: what the app's read answers.
    let (status, body) = job(
        core,
        Method::Post,
        "/v1/core/cybercampus/read",
        r#"{"read":"timetable"}"#,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(body["courses"].is_array(), "{body}");
    let (status, _) = job(
        core,
        Method::Post,
        "/v1/core/cybercampus/read",
        r#"{"read":"submit"}"#,
    )
    .await;
    assert_eq!(status, 400);

    // 서버에서 열쇠 지우기: it waits again, and fetches nothing.
    core.forget_key();
    assert_eq!(campus_state(core).await, "waiting_for_key");
    let asked = fetching.fake.requests().len();
    job(core, Method::Post, "/v1/core/cybercampus/refresh", "").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(fetching.fake.requests().len(), asked);

    // The login and the key stay out of the core's files.
    let root = fetching.joined.directory.path();
    assert_not_in_files(root, std::str::from_utf8(login).unwrap());
    assert_not_in_files(root, &key.to_hex());
    crate::device_sync::testing::assert_bytes_not_in_files(root, key.bytes());
    let Fetching { joined, .. } = fetching;
    joined.core.shutdown().await;
}

/// The course notices another device holds: each one's title and class
/// (null without one).
fn course_classes(store: &crate::storage::Store) -> Vec<(String, serde_json::Value)> {
    crate::device_sync::records::tests::projection(store)
        .into_iter()
        .filter(|((kind, _), _)| kind == "course_notice")
        .map(|(_, body)| {
            let fields = body.fields();
            let class = match &fields["classification"] {
                serde_json::Value::String(text) => serde_json::from_str(text).unwrap(),
                other => other.clone(),
            };
            (fields["title"].as_str().unwrap().to_owned(), class)
        })
        .collect()
}

/// K4's evidence on one process: the core's fetch reaches the phone at once
/// without a class while the server has no model, and once the shared
/// embedding answers, the core classifies those notices and the phone's
/// records carry each one's class, the core's and the phone's the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_core_classifies_what_it_fetched_and_another_device_gets_the_class() {
    let server = LocalServer::new();
    let laptop = device(&server, "노트북").await;
    let phone = device(&server, "휴대폰").await;
    laptop.with(|store| {
        store.catalog(&crate::archive::definitions()).unwrap();
        store
            .set_enabled(crate::extensions::CYBERCAMPUS, true)
            .unwrap();
        store
            .subscribe(crate::archive::cybercampus::SOURCE_ID, true)
            .unwrap();
    });
    now(&laptop.sync).await.unwrap();
    let embedding = Arc::new(classify::tests::FakeEmbedding::default());
    embedding.set_unavailable(Some(EmbedUnavailable::NoModel));
    let key = AccountKey::from_bytes([0x4d; 32]);
    let fetching = open_fetching_with(&server, &key, Some(embedding.clone()));
    let core = &fetching.joined.core;
    core.start();
    until("the core's first records", || core.sync_state() == "on").await;
    let deadline = Instant::now() + Duration::from_secs(20);
    while campus_state(core).await == "off" {
        assert!(
            Instant::now() < deadline,
            "the settings never reached the core"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let login = br#"{"id":"20990001","password":"right"}"#;
    let sealed = crate::device_sync::account::secret::seal(
        &key,
        &fetching.joined.join.account,
        1,
        CYBERCAMPUS_SECRET,
        login,
    )
    .unwrap();
    core.hold_secret(CYBERCAMPUS_SECRET, sealed, 1);
    core.hold_key(key.clone()).unwrap();
    let (status, body) = job(core, Method::Post, "/v1/core/cybercampus/refresh", "").await;
    assert_eq!(
        (status, body["state"].as_str()),
        (200, Some("running")),
        "{body}"
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    while campus_state(core).await == "running" {
        assert!(Instant::now() < deadline, "the fetch did not end");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // The fetch's end asked the embedding, which has no model.
    until("the core's first batch", || !embedding.batches().is_empty()).await;

    // The notices do not wait: the phone has them, without a class.
    now(&core.core().device_sync).await.unwrap();
    now(&phone.sync).await.unwrap();
    let before = phone.with(course_classes);
    assert!(!before.is_empty(), "no course notice reached the phone");
    assert!(
        before.iter().all(|(_, class)| class.is_null()),
        "{before:?}"
    );

    // The model is there: the next look (after the next fetch, or the
    // wait without a model) classifies them, and the records follow.
    embedding.set_unavailable(None);
    core.classifier.wake();
    let classified = || {
        core.core()
            .device_sync
            .with_store(|store| Ok(course_classes(store)))
            .unwrap()
            .iter()
            .all(|(_, class)| !class.is_null())
    };
    until("the core's classes", classified).await;
    now(&core.core().device_sync).await.unwrap();
    now(&phone.sync).await.unwrap();
    let after = phone.with(course_classes);
    assert_eq!(after.len(), before.len());
    for (title, class) in &after {
        let (category, _, _, low_confidence) = classify::tests::class_of(title);
        assert_eq!(class["category"], category, "{title}");
        assert_eq!(class["low_confidence"], low_confidence, "{title}");
        assert_eq!(
            class["config_hash"],
            crate::intelligence::classification::config_hash()
        );
        assert_eq!(class["model_sha256"], classify::tests::MODEL);
    }
    let core_classes = core
        .core()
        .device_sync
        .with_store(|store| Ok(course_classes(store)))
        .unwrap();
    assert_eq!(after, core_classes, "the phone holds the core's records");
    now(&laptop.sync).await.unwrap();
    for device in [&phone, &laptop] {
        assert_eq!(check(&device.sync).await.unwrap().result, "same");
    }
    // Every notice went in batches of at most four.
    assert!(embedding
        .batches()
        .iter()
        .all(|batch| (1..=4).contains(&batch.len())));
    let Fetching { joined, .. } = fetching;
    joined.core.shutdown().await;
}

/// B38 on one process: the account's alerts on, a first fetch archives what
/// is there and announces nothing; a later fetch that brings new 과제·마감
/// items asks once for a push with a device's words and the tap's target,
/// and a fetch that brings nothing new asks for none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fetch_that_brings_new_tasks_asks_once_for_a_push() {
    use crate::archive::cybercampus::tests::{fixture, page, COURSE};
    let server = LocalServer::new();
    let laptop = device(&server, "노트북").await;
    laptop.with(|store| {
        store.catalog(&crate::archive::definitions()).unwrap();
        store
            .set_enabled(crate::extensions::CYBERCAMPUS, true)
            .unwrap();
        store
            .subscribe(crate::archive::cybercampus::SOURCE_ID, true)
            .unwrap();
        store
            .server_save_settings(&crate::storage::server_settings::ServerSettings {
                server_alerts: true,
                ..crate::storage::server_settings::ServerSettings::default()
            })
            .unwrap();
    });
    now(&laptop.sync).await.unwrap();
    let key = AccountKey::from_bytes([0x3c; 32]);
    let fetching = open_fetching(&server, &key);
    let core = &fetching.joined.core;
    // No assignment and an empty TODO list at first.
    let activity = format!("/ilos/cls/st/activity/activity_list.acl#{COURSE}");
    let empty = page("<div class=\"activity_list\"></div>");
    fetching.fake.answer(&activity, empty.clone());
    fetching.fake.answer("/ilos/mp/todo_list.acl", empty);
    core.start();
    until("the core's first records", || core.sync_state() == "on").await;
    until("the account's alerts at the core", || {
        core.core()
            .store
            .lock()
            .unwrap()
            .server_settings()
            .unwrap()
            .server_alerts
    })
    .await;
    let account = fetching.joined.join.account.clone();
    let sealed = crate::device_sync::account::secret::seal(
        &key,
        &account,
        1,
        CYBERCAMPUS_SECRET,
        br#"{"id":"20990001","password":"right"}"#,
    )
    .unwrap();
    core.hold_secret(CYBERCAMPUS_SECRET, sealed, 1);
    core.hold_key(key.clone()).unwrap();
    let fetch = || async {
        let (status, body) = job(core, Method::Post, "/v1/core/cybercampus/refresh", "").await;
        assert_eq!(status, 200, "{body}");
        let deadline = Instant::now() + Duration::from_secs(30);
        while campus_state(core).await != "idle" {
            assert!(Instant::now() < deadline, "the fetch did not end");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        // The alerts' pass after it.
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    let asked = || fetching.notices.lock().unwrap().clone();
    fetch().await;
    assert!(asked().is_empty(), "the first fetch announced");

    fetching
        .fake
        .answer(&activity, page(fixture("activity.html")));
    fetching
        .fake
        .answer("/ilos/mp/todo_list.acl", page(fixture("todo.html")));
    fetch().await;
    until("the push", || !asked().is_empty()).await;
    let notices = asked();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].category, "cybercampus");
    assert!(notices[0].title.starts_with("새 과제"), "{:?}", notices[0]);
    assert!(notices[0]
        .target
        .as_deref()
        .is_some_and(|target| target.starts_with(&format!("task/{COURSE}/"))));

    fetch().await;
    assert_eq!(asked().len(), 1, "asked again for the same items");
    let Fetching { joined, .. } = fetching;
    joined.core.shutdown().await;
}
