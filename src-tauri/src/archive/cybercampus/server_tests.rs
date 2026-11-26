//! 사이버캠퍼스 on a device of a Rhythm 계정 against the account server in
//! the same process, whose core answers from a script (the real core's
//! answers are `headless`'s): the login moves to the server and leaves the
//! device; another device learns it in its round and drops its own; 새로고침,
//! the reads and the files go to the server; what the server sends is
//! checked here (a file's hash, a page sanitized again, a notification's
//! notice found here); an unreachable server fetches nothing; the login
//! comes back; a device without an account is as it was.
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use rhythm_device_sync::account::{AccountKey, KeyCommit};
use rhythm_device_sync::wire::core_jobs::CybercampusState;
use rhythm_device_sync::wire::core_link::Method;
use rhythm_device_sync::{Body, RecordKey, State};
use rhythm_sync_server::accounts::{
    CoreAnswer, CoreJob, JobFuture, JobUnavailable, KeyHolder, KeyUnavailable, MemoryKeys,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::*;
use crate::archive::cybercampus::tests::Fake;
use crate::device_sync::account::secret;
use crate::device_sync::commands::account::redeem;
use crate::device_sync::commands::{merge, now};
use crate::device_sync::records::rhythm_tests::{key, write};
use crate::device_sync::testing::{AccountServer, Device, ORIGIN};

const PASSWORD: &str = "봄날의 산책 2026";
/// The eClass password the scripted eClass accepts.
const SCHOOL: &str = "right";
const PDF: &[u8] = b"%PDF-1.7 course notice attachment";

/// A core that answers from a script: `GET /v1/core/status`, a read by its
/// name (`read:timetable`), a file by its path. Keys are held in memory.
#[derive(Debug, Default)]
struct Scripted {
    keys: MemoryKeys,
    answers: Mutex<Vec<(String, CoreAnswer)>>,
    asked: Mutex<Vec<String>>,
}

impl Scripted {
    fn answer(&self, key: &str, status: u16, body: impl Into<Vec<u8>>) {
        let mut answers = self.answers.lock().unwrap();
        answers.retain(|(kept, _)| kept != key);
        answers.push((
            key.to_owned(),
            CoreAnswer {
                status,
                content_type: None,
                body: body.into(),
            },
        ));
    }

    fn json(&self, key: &str, value: &Value) {
        self.answer(key, 200, serde_json::to_vec(value).unwrap());
    }

    fn failed(&self, key: &str, code: &str, message: &str) {
        let status = if code == "job_failed" { 502 } else { 409 };
        self.answer(
            key,
            status,
            serde_json::to_vec(&json!({"code": code, "message": message})).unwrap(),
        );
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }

    fn job_state(&self, state: &str, problem: Option<&str>, success: Option<&str>) {
        let job = json!({
            "state": state, "problem": problem, "message": null, "interval_minutes": null,
            "last_attempt_at": success, "last_success_at": success,
        });
        self.json(
            "GET /v1/core/status",
            &json!({"key_held": true, "cybercampus": job}),
        );
        self.json("POST /v1/core/cybercampus/refresh", &job);
    }
}

impl KeyHolder for Scripted {
    fn hand_over(
        &self,
        account: &str,
        commit: &KeyCommit,
        key: AccountKey,
    ) -> Result<(), KeyUnavailable> {
        self.keys.hand_over(account, commit, key)
    }

    fn holds(&self, account: &str, commit: &KeyCommit) -> bool {
        self.keys.holds(account, commit)
    }

    fn forget(&self, account: &str) {
        self.keys.forget(account);
    }

    fn job(&self, _account: &str, job: CoreJob) -> JobFuture {
        let name = if job.path == "/v1/core/cybercampus/read" {
            let body: Value = serde_json::from_slice(&job.body).unwrap();
            format!("read:{}", body["read"].as_str().unwrap())
        } else {
            let method = if job.method == Method::Post {
                "POST"
            } else {
                "GET"
            };
            format!("{method} {}", job.path)
        };
        self.asked.lock().unwrap().push(name.clone());
        let answer = self
            .answers
            .lock()
            .unwrap()
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, answer)| answer.clone());
        Box::pin(async move { answer.ok_or(JobUnavailable) })
    }
}

/// A device of the account, with 사이버캠퍼스 on and its own connector.
struct Phone {
    device: Device,
    connector: Connector,
    eclass: Fake,
}

impl Phone {
    fn here(&self) -> Here<'_, crate::device_sync::testing::Local> {
        Here {
            sync: &self.device.sync,
            connector: &self.connector,
            root: self.device.directory.path(),
        }
    }

    fn keep_login(&self, password: &str) {
        self.connector
            .vault
            .save(&Credentials::new("20990001", password).unwrap())
            .unwrap();
    }

    fn login_here(&self) -> Option<String> {
        self.connector
            .vault
            .load()
            .unwrap()
            .map(|login| login.password.clone())
    }

    async fn lease(&self) -> crate::operation_gate::AdmissionLease {
        self.device.gate.shared().await.unwrap()
    }
}

fn phone(device: Device) -> Phone {
    let connector = Connector::memory();
    device.sync.follow_campus(connector.server.clone());
    device.with(|store| {
        store.catalog(&crate::archive::definitions()).unwrap();
        store
            .set_enabled(crate::extensions::CYBERCAMPUS, true)
            .unwrap();
    });
    Phone {
        device,
        connector,
        eclass: Fake::default(),
    }
}

/// The account's first device: redeems the invitation and merges.
async fn first(server: &AccountServer) -> Phone {
    let code = server.add("minji");
    let device = Device::for_accounts(server);
    redeem(
        &device.sync,
        ORIGIN,
        "minji",
        &code,
        PASSWORD.into(),
        "노트북",
    )
    .await
    .unwrap();
    assert_eq!(merge(&device.sync).await.unwrap().state, "on");
    phone(device)
}

fn scripted() -> (Arc<Scripted>, AccountServer) {
    let core = Arc::new(Scripted::default());
    let server = AccountServer::with_holder(core.clone());
    (core, server)
}

/// 로그인을 서버에 맡기기 seals the login this device keeps for the server
/// and deletes it here; the device then fetches nothing itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_login_moves_to_the_server_and_leaves_the_device() {
    let (core, server) = scripted();
    let laptop = first(&server).await;
    let password = "학교-비밀번호-7Q";
    laptop.keep_login(password);
    let here = laptop.here();
    assert_eq!(
        here.view().unwrap(),
        Some(ServerView {
            on_server: None,
            interval_minutes: None
        })
    );
    core.job_state("idle", None, None);
    let lease = laptop.lease().await;
    let status = here.hand_over(&lease, None, false).await.unwrap();
    drop(lease);
    assert_eq!(status.on_server, Some(true));
    assert!(status.reachable);
    assert_eq!(status.job.unwrap().state, CybercampusState::Idle);
    assert_eq!(
        laptop.login_here(),
        None,
        "one account's login is in one place"
    );

    // The server keeps what only the account key opens: the login as the
    // core reads it.
    let login = laptop.device.login();
    let account = server.id("minji");
    let (sealed, version) = server.accounts().secret(&account, SECRET).unwrap().unwrap();
    let opened = secret::open(&login.key, &account, version, SECRET, &sealed).unwrap();
    let opened: Value = serde_json::from_slice(&opened).unwrap();
    assert_eq!(opened, json!({"id": "20990001", "password": password}));
    laptop.device.assert_not_on_disk(password);

    // Nothing here fetches it: the scheduler skips, the fetch refuses, and
    // saving a login here waits for 되돌리기.
    assert!(fetched_by_server(&laptop.connector));
    let lease = laptop.lease().await;
    assert_eq!(
        here.hand_over(&lease, None, false).await.unwrap_err(),
        NOTHING_TO_HAND
    );
    assert_eq!(
        here.hand_over(&lease, None, true).await.unwrap_err(),
        BUSY_HERE
    );
    drop(lease);
    assert!(laptop.eclass.requests().is_empty());

    // A device sync round asks again; the server still has it.
    laptop.connector.server.note(None);
    now(&laptop.device.sync).await.unwrap();
    assert_eq!(laptop.connector.server.on_server(), Some(true));
    assert!(laptop
        .device
        .link
        .requests()
        .iter()
        .any(|request| request == "GET /v1/secrets"));
}

/// Another device of the account learns in its round that the login is on
/// the server, drops its own, and fetches nothing; a device whose
/// extension is off asks nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_device_learns_in_its_round_and_drops_its_own_login() {
    let (core, server) = scripted();
    let laptop = first(&server).await;
    laptop.keep_login(SCHOOL);
    core.job_state("idle", None, None);
    let lease = laptop.lease().await;
    laptop.here().hand_over(&lease, None, false).await.unwrap();
    drop(lease);

    let device = Device::for_accounts(&server);
    crate::device_sync::commands::account::login(
        &device.sync,
        ORIGIN,
        "minji",
        PASSWORD.into(),
        "휴대폰",
    )
    .await
    .unwrap();
    assert_eq!(merge(&device.sync).await.unwrap().state, "on");
    let phone = phone(device);
    phone.keep_login(SCHOOL);
    assert_eq!(phone.connector.server.on_server(), None);
    now(&phone.device.sync).await.unwrap();
    assert_eq!(phone.connector.server.on_server(), Some(true));
    assert!(phone.here().through_server().await.unwrap());
    assert_eq!(phone.login_here(), None);

    // 사이버캠퍼스 off: the round does not ask.
    phone.device.with(|store| {
        store
            .set_enabled(crate::extensions::CYBERCAMPUS, false)
            .unwrap();
    });
    phone.device.link.forget_requests();
    now(&phone.device.sync).await.unwrap();
    assert!(!phone
        .device
        .link
        .requests()
        .iter()
        .any(|request| request == "GET /v1/secrets"));
}

/// 새로고침 and the reads go to the server; what comes back is the server's
/// sentence, or checked here: a page sanitized again, a notification that
/// leads to this device's notice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refresh_and_reads_go_to_the_server() {
    let (core, server) = scripted();
    let laptop = first(&server).await;
    laptop.keep_login(SCHOOL);
    core.job_state("idle", None, None);
    let lease = laptop.lease().await;
    laptop.here().hand_over(&lease, None, false).await.unwrap();
    drop(lease);
    let here = laptop.here();

    // Waiting for the key: the core's sentence.
    let waiting = "열쇠를 기다리는 중입니다. 로그인한 기기가 열리면 이어집니다.";
    core.job_state("waiting_for_key", Some(waiting), None);
    let job = here.refresh().await.unwrap();
    assert_eq!(
        (job.state, job.problem.as_deref()),
        (CybercampusState::WaitingForKey, Some(waiting))
    );
    core.job_state("running", None, None);
    assert_eq!(
        here.refresh().await.unwrap().state,
        CybercampusState::Running
    );
    core.job_state("idle", None, Some("2026-11-27T01:00:00Z"));
    let status = here.status().await.unwrap();
    assert_eq!(
        status.job.unwrap().last_success_at.as_deref(),
        Some("2026-11-27T01:00:00Z")
    );

    let cancel = AtomicBool::new(false);
    core.json(
        "read:timetable",
        &json!({"year": 2026, "term": "2학기", "courses": [{
            "course_key": "A2026B1234", "name": "자료구조", "from_card": false, "skipped": null,
            "slots": [{"weekdays": [1, 3], "start": "10:30", "end": "11:45", "room": "R301"}],
        }]}),
    );
    let timetable = here.timetable(&cancel).await.unwrap();
    assert_eq!(timetable.courses[0].slots[0].room.as_deref(), Some("R301"));

    core.json(
        "read:syllabus",
        &json!({"course_key": "A2026B1234", "professor": "김교수", "email": null,
                "html": "<p>평가</p><script>steal()</script><img src=\"https://evil.example/x.png\">",
                "text": "평가", "file": null, "missing": false}),
    );
    let syllabus = here.syllabus(&cancel, "A2026B1234").await.unwrap();
    assert!(syllabus.html.contains("<p>평가</p>"), "{}", syllabus.html);
    for unsafe_part in ["script", "steal", "evil.example", "<img"] {
        assert!(!syllabus.html.contains(unsafe_part), "{}", syllabus.html);
    }

    // The server's notice id is the core's: the target is found here.
    core.json(
        "read:notifications",
        &json!([{"course_key": "A2026B1234", "course": "자료구조", "kind": "공지사항",
                 "title": "'첫 수업 안내' 공지가 등록되었습니다.", "posted": "11월 26일 15:00",
                 "at": null, "read": false, "target": {"kind": "notice", "document_id": 987654}},
                {"course_key": "A2026B1234", "course": "자료구조", "kind": "과제",
                 "title": "과제 1", "posted": "11월 26일 15:00", "at": null, "read": true,
                 "target": {"kind": "course"}}]),
    );
    let rows = here.notifications(&cancel).await.unwrap();
    assert_eq!(rows[0].target, reads::Target::Course);
    assert_eq!(rows[1].target, reads::Target::Tasks);

    // A read that failed on the core: its sentence.
    core.failed("read:materials", "job_failed", "강좌를 찾지 못했습니다.");
    assert_eq!(
        here.materials(&cancel, "A2026B1234").await.unwrap_err(),
        "강좌를 찾지 못했습니다."
    );
    core.failed("read:materials", "busy", "busy");
    assert!(here
        .materials(&cancel, "A2026B1234")
        .await
        .unwrap_err()
        .contains("다른 사이버캠퍼스 작업"));

    // A file read goes to the server and is written where the person picked.
    core.answer("read:file", 200, PDF.to_vec());
    let destination = laptop.device.directory.path().join("강의계획서.pdf");
    let saved = here
        .save_file(
            &cancel,
            "A2026B1234",
            "https://eclass.sogang.ac.kr/ilos/co/efile_download.acl?FILE_SEQ=3",
            &destination,
        )
        .await
        .unwrap();
    assert_eq!(saved.bytes, PDF.len() as u64);
    assert_eq!(std::fs::read(&destination).unwrap(), PDF);

    // The interval goes into the account's row.
    assert_eq!(here.set_interval(Some(60)).unwrap(), Some(60));
    assert!(here.set_interval(Some(10)).is_err());
    assert_eq!(here.view().unwrap().unwrap().interval_minutes, Some(60));
    assert!(
        laptop.eclass.requests().is_empty(),
        "nothing went to eClass here"
    );
}

fn notice_record(external: &str, hash: &str) -> (RecordKey, State) {
    let files = json!([{
        "url": format!("https://eclass.sogang.ac.kr/ilos/co/efile_download.acl?FILE_SEQ={external}"),
        "name": "1주차.pdf", "kind": "attachment", "mime": "application/pdf",
        "bytes": PDF.len(), "sha256": hash,
    }]);
    let body = json!({
        "source_id": SOURCE_ID, "external_id": external, "title": "첫 수업 안내",
        "author": "김교수", "category": "자료구조", "published_at": "2026-09-01",
        "body_html": "<p>자료를 확인하세요.</p>", "body_text": "자료를 확인하세요.",
        "content_hash": "core", "files": files.to_string(),
    });
    (
        key(&[SOURCE_ID, external]),
        State::Live(Body::from_value(&body).unwrap()),
    )
}

/// A file of a received course notice comes from the server when the
/// notice is opened, and is kept only with the hash the record named.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_notices_files_come_from_the_server_with_their_hash() {
    let (core, server) = scripted();
    let laptop = first(&server).await;
    let hash = format!("{:x}", Sha256::digest(PDF));
    let other = format!("{:x}", Sha256::digest(b"another file"));
    for (external, named) in [("A2026-1", &hash), ("A2026-2", &other)] {
        let (record, state) = notice_record(external, named);
        laptop
            .device
            .with(|store| write(store, "course_notice", &record, state).unwrap());
    }
    let document = |external: &str| {
        laptop
            .device
            .with(|store| store.document_id(SOURCE_ID, external).unwrap().unwrap())
    };
    core.answer(&format!("GET /v1/files/{hash}"), 200, PDF.to_vec());
    // The server answers with bytes that are not the file the record named.
    core.answer(&format!("GET /v1/files/{other}"), 200, PDF.to_vec());

    let (one, two) = (document("A2026-1"), document("A2026-2"));
    let here = laptop.here();
    let cancel = AtomicBool::new(false);
    assert!(here.download_waiting(one, &cancel).await.unwrap());
    let resources = laptop
        .device
        .with(|store| store.pending_resources(one).unwrap());
    assert!(resources.is_empty(), "{resources:?}");
    let id = laptop
        .device
        .with(|store| store.document(one, None).unwrap().resources[0].id);
    let (resource, bytes) = crate::archive::sync::local_resource(
        &laptop.device.store,
        laptop.device.directory.path(),
        id,
    )
    .await
    .unwrap();
    assert_eq!(
        (resource.sha256.as_deref(), bytes.as_slice()),
        (Some(hash.as_str()), PDF)
    );
    // Opened again: nothing waits.
    assert!(!here.download_waiting(one, &cancel).await.unwrap());

    let error = here.download_waiting(two, &cancel).await.unwrap_err();
    assert!(error.contains("달라 저장하지 않았습니다"), "{error}");
    let waiting = laptop
        .device
        .with(|store| store.pending_resources(two).unwrap());
    assert_eq!(waiting.len(), 1);
    assert!(
        on_server(&waiting[0]),
        "the file still waits for the server"
    );
    core.answer(
        &format!("GET /v1/files/{other}"),
        404,
        &br#"{"code":"not_found","message":"no such file"}"#[..],
    );
    assert!(here
        .download_waiting(two, &cancel)
        .await
        .unwrap_err()
        .contains("서버에 이 파일이 없습니다"));
}

/// An unreachable server: nothing is fetched, here or there, and the
/// person reads why.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unreachable_server_fetches_nothing() {
    let (core, server) = scripted();
    let laptop = first(&server).await;
    laptop.keep_login(SCHOOL);
    core.job_state("idle", None, None);
    let lease = laptop.lease().await;
    laptop.here().hand_over(&lease, None, false).await.unwrap();
    drop(lease);
    let here = laptop.here();
    laptop.device.link.set_offline(true);
    assert_eq!(here.refresh().await.unwrap_err(), UNREACHABLE);
    let cancel = AtomicBool::new(false);
    assert!(here
        .timetable(&cancel)
        .await
        .unwrap_err()
        .starts_with("서버에 닿지 않아"));
    let status = here.status().await.unwrap();
    assert_eq!((status.on_server, status.reachable), (Some(true), false));

    // After a restart nothing is known: a device without a login of its own
    // cannot fetch and says so; one with a login fetches as before.
    laptop.connector.server.note(None);
    assert_eq!(here.through_server().await.unwrap_err(), UNREACHABLE);
    laptop.keep_login(SCHOOL);
    assert!(!here.through_server().await.unwrap());
    assert!(laptop.eclass.requests().is_empty());
    assert!(
        !core
            .asked()
            .contains(&"POST /v1/core/cybercampus/refresh".to_owned()),
        "{:?}",
        core.asked()
    );
}

/// 이 기기로 되돌리기 checks the login with eClass, deletes the server's, and
/// keeps it here; a wrong one changes nothing. 서버에서 로그인 지우기 deletes
/// it only.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_login_comes_back_to_the_device() {
    let (core, server) = scripted();
    let laptop = first(&server).await;
    laptop.keep_login(SCHOOL);
    core.job_state("idle", None, None);
    let lease = laptop.lease().await;
    let here = laptop.here();
    here.hand_over(&lease, None, false).await.unwrap();
    let account = server.id("minji");

    let wrong = Credentials::new("20990001", "wrong").unwrap();
    assert!(here
        .take_back(&lease, &laptop.eclass, Some(wrong))
        .await
        .is_err());
    assert!(server
        .accounts()
        .secret(&account, SECRET)
        .unwrap()
        .is_some());
    assert_eq!(laptop.login_here(), None);

    let right = Credentials::new("20990001", SCHOOL).unwrap();
    let status = here
        .take_back(&lease, &laptop.eclass, Some(right))
        .await
        .unwrap();
    assert_eq!(status.on_server, Some(false));
    assert!(server
        .accounts()
        .secret(&account, SECRET)
        .unwrap()
        .is_none());
    assert_eq!(laptop.login_here().as_deref(), Some(SCHOOL));
    assert!(!here.through_server().await.unwrap());

    // Handed over again (the one kept here), then deleted from the server only.
    here.hand_over(&lease, None, false).await.unwrap();
    let status = here.take_back(&lease, &laptop.eclass, None).await.unwrap();
    assert_eq!(status.on_server, Some(false));
    assert!(server
        .accounts()
        .secret(&account, SECRET)
        .unwrap()
        .is_none());
    assert_eq!(laptop.login_here(), None);
}

/// A device without a Rhythm 계정 never reaches the server's side.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_device_without_an_account_is_as_it_was() {
    let (_core, server) = scripted();
    let alone = phone(Device::for_accounts(&server));
    alone.keep_login(SCHOOL);
    let here = alone.here();
    assert_eq!(here.view().unwrap(), None);
    assert!(!here.through_server().await.unwrap());
    assert_eq!(here.status().await.unwrap_err(), NOT_AN_ACCOUNT);
    let lease = alone.lease().await;
    assert_eq!(
        here.hand_over(&lease, None, false).await.unwrap_err(),
        NOT_AN_ACCOUNT
    );
    drop(lease);
    assert!(!fetched_by_server(&alone.connector));
    assert!(alone.device.link.requests().is_empty(), "no request");
    assert_eq!(alone.login_here().as_deref(), Some(SCHOOL));
}

/// The fetch itself refuses while the account's login is on the server,
/// drops a login this device still kept, and sends eClass nothing.
#[tokio::test]
async fn the_devices_own_fetch_refuses_while_the_server_fetches() {
    let setup = crate::archive::cybercampus::tests::setup(Some(SCHOOL));
    setup.connector.server.note(Some(true));
    assert_eq!(
        crate::archive::cybercampus::tests::run(&setup)
            .await
            .unwrap_err(),
        ON_SERVER
    );
    assert!(setup.fake.requests().is_empty());
    assert_eq!(setup.connector.vault.load().unwrap(), None);
    // Without the account's server, it fetches as it did.
    setup.connector.server.note(None);
    setup
        .connector
        .vault
        .save(&Credentials::new("20990001", SCHOOL).unwrap())
        .unwrap();
    crate::archive::cybercampus::tests::run(&setup)
        .await
        .unwrap();
    assert!(!setup.fake.requests().is_empty());
}

/// F2a: once the login is known to be on the server, a round asks the
/// core's status in place of the secrets (one request either way) and the
/// device's status carries the server's last fetch, which the sidebar's
/// 마지막 확인 reads; a core that is away, or says the login is gone, is
/// checked against the secrets.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_round_hears_the_servers_last_fetch_in_its_one_request() {
    use crate::device_sync::runner::ServerCampus;
    let (core, server) = scripted();
    let laptop = first(&server).await;
    laptop.keep_login(SCHOOL);
    core.job_state("idle", None, None);
    let lease = laptop.lease().await;
    laptop.here().hand_over(&lease, None, false).await.unwrap();
    drop(lease);
    let campus = |device: &Device| {
        device
            .sync
            .status()
            .unwrap()
            .account
            .and_then(|account| account.server_campus)
    };
    let asks = |device: &Device, route: &str| {
        device
            .link
            .requests()
            .iter()
            .filter(|request| *request == route)
            .count()
    };

    core.job_state("idle", None, Some("2026-11-27T01:00:00Z"));
    laptop.device.link.forget_requests();
    now(&laptop.device.sync).await.unwrap();
    assert_eq!(asks(&laptop.device, "GET /v1/core/status"), 1);
    assert_eq!(asks(&laptop.device, "GET /v1/secrets"), 0);
    assert_eq!(
        campus(&laptop.device),
        Some(ServerCampus {
            last_success_at: Some("2026-11-27T01:00:00Z".into())
        })
    );

    // The core is away: the secrets answer, the last fetch heard stays.
    core.answers
        .lock()
        .unwrap()
        .retain(|(key, _)| key != "GET /v1/core/status");
    laptop.device.link.forget_requests();
    now(&laptop.device.sync).await.unwrap();
    assert_eq!(asks(&laptop.device, "GET /v1/secrets"), 1);
    assert_eq!(laptop.connector.server.on_server(), Some(true));
    assert_eq!(
        campus(&laptop.device).and_then(|campus| campus.last_success_at),
        Some("2026-11-27T01:00:00Z".into())
    );

    // The core says no login and the server holds none: nothing on the
    // server any more, and the status says nothing of it.
    core.job_state("no_login", None, None);
    let account = server.id("minji");
    server.accounts().delete_secret(&account, SECRET).unwrap();
    now(&laptop.device.sync).await.unwrap();
    assert_eq!(laptop.connector.server.on_server(), Some(false));
    assert_eq!(campus(&laptop.device), None);
}
