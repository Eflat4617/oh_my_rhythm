//! A device of a Rhythm 계정 with its account's core, both in this process
//! behind the account server's handler, and a scripted eClass (B35): the
//! device hands the server its eClass login, keeps none, and fetches
//! nothing itself; the core waits for the key the device's round supplies,
//! fetches when the device's 새로고침 asks, and its course notices and tasks
//! come to the device as its own, sanitized again; a notice's attachment
//! comes from the server with its hash; a read goes to the core; an
//! unreachable server fetches nothing; 서버에서 로그인 지우기 stops the core.
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use axum::body::Body as HttpBody;
use axum::http::Request as HttpRequest;
use rhythm_device_sync::account::{AccountKey, KeyCommit};
use rhythm_device_sync::wire::core_jobs::CybercampusState;
use rhythm_device_sync::wire::core_link::{LinkToken, Method};
use rhythm_sync_server::accounts::{
    CoreAnswer, CoreJob, JobFuture, JobUnavailable, KeyHolder, KeyUnavailable, MemoryKeys,
    Supervisor, CORE_PLATFORM,
};
use rhythm_sync_server::system::{Clock as _, OsRandom, SystemClock};

use super::*;
use crate::archive::cybercampus::credentials::Credentials;
use crate::archive::cybercampus::server::{Here, SECRET, UNREACHABLE};
use crate::archive::cybercampus::tests::{Fake, PDF};
use crate::archive::cybercampus::{Connector, SOURCE_ID};
use crate::device_sync::commands::account::redeem;
use crate::device_sync::commands::{merge, now};
use crate::device_sync::testing::{AccountServer, Device, Local, ORIGIN};

const PASSWORD: &str = "봄날의 산책 2026";

/// The account's core as the supervisor reaches it: the keys, the sealed
/// secrets and the server jobs go to the core in this process.
#[derive(Default)]
struct InProcess {
    keys: MemoryKeys,
    supervisor: OnceLock<Weak<Supervisor>>,
    core: OnceLock<ServerCore>,
}

impl std::fmt::Debug for InProcess {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("InProcess")
    }
}

impl KeyHolder for InProcess {
    fn hand_over(
        &self,
        account: &str,
        commit: &KeyCommit,
        key: AccountKey,
    ) -> Result<(), KeyUnavailable> {
        let core = self.core.get().ok_or(KeyUnavailable)?;
        core.hold_key(key.clone()).map_err(|_| KeyUnavailable)?;
        self.keys.hand_over(account, commit, key)
    }

    fn holds(&self, account: &str, commit: &KeyCommit) -> bool {
        self.keys.holds(account, commit)
    }

    fn forget(&self, account: &str) {
        self.keys.forget(account);
        if let Some(core) = self.core.get() {
            core.forget_key();
        }
    }

    fn secret_changed(&self, account: &str, name: &str) {
        let (Some(core), Some(supervisor)) = (
            self.core.get(),
            self.supervisor.get().and_then(Weak::upgrade),
        ) else {
            return;
        };
        match supervisor.accounts().secret(account, name).unwrap() {
            Some((ciphertext, version)) => core.hold_secret(name, ciphertext, version),
            None => core.drop_secret(name),
        }
    }

    fn job(&self, _account: &str, job: CoreJob) -> JobFuture {
        let Some(core) = self.core.get() else {
            return Box::pin(async { Err(JobUnavailable) });
        };
        let answer = core.job(job.method, &job.path, job.body);
        Box::pin(async move {
            let answer = answer.await;
            Ok(CoreAnswer {
                status: answer.status,
                content_type: answer.content_type,
                body: answer.body,
            })
        })
    }
}

/// Hands the core's requests to its account's space, as the supervisor
/// answers its link (a core's token is unknown over HTTP).
struct AccountRelay(Arc<rhythm_sync_server::Server>);

impl Relay for AccountRelay {
    fn exchange(&self, request: RelayRequest) -> Exchange {
        let space = self.0.clone();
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
            let response = rhythm_sync_server::handle(&space, forwarded).await;
            let status = response.status().as_u16();
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .map_err(|_| RelayError::Interrupted)?
                .to_vec();
            Ok(RelayResponse { status, body })
        })
    }
}

/// The account's core device, as the supervisor makes it (`cores.rs`).
fn join_of(server: &AccountServer, account: &str, key: &AccountKey) -> Join {
    let space = server.supervisor.space(account).unwrap();
    let now = SystemClock.now_ms();
    let added = space
        .store()
        .add_device("Rhythm 서버", now, &OsRandom)
        .unwrap();
    server
        .accounts()
        .index_device(account, &added.id, &added.token, CORE_PLATFORM, now)
        .unwrap();
    let state = space.store().space().unwrap();
    Join {
        account: account.to_owned(),
        device_id: added.id,
        token: LinkToken::new(added.token),
        space: state.id,
        epoch: state.epoch,
        key_commit: Some(key.commit()),
    }
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn core_state(core: &ServerCore) -> String {
    let answer = core.job(Method::Get, "/v1/core/status", Vec::new()).await;
    let body: serde_json::Value = serde_json::from_slice(&answer.body).unwrap();
    body["cybercampus"]["state"].as_str().unwrap().to_owned()
}

fn here<'a>(device: &'a Device, connector: &'a Connector) -> Here<'a, Local> {
    Here {
        sync: &device.sync,
        connector,
        root: device.directory.path(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_device_hands_the_login_over_and_shows_what_the_server_fetched() {
    let holder = Arc::new(InProcess::default());
    let server = AccountServer::with_holder(holder.clone());
    holder
        .supervisor
        .set(Arc::downgrade(&server.supervisor))
        .unwrap();

    // The laptop: invited, merged, 사이버캠퍼스 on and subscribed, with the
    // login it saved before the account had a server.
    let code = server.add("minji");
    let laptop = Device::for_accounts(&server);
    redeem(
        &laptop.sync,
        ORIGIN,
        "minji",
        &code,
        PASSWORD.into(),
        "노트북",
    )
    .await
    .unwrap();
    assert_eq!(merge(&laptop.sync).await.unwrap().state, "on");
    let connector = Connector::memory();
    laptop.sync.follow_campus(connector.server.clone());
    laptop.with(|store| {
        store.catalog(&crate::archive::definitions()).unwrap();
        store
            .set_enabled(crate::extensions::CYBERCAMPUS, true)
            .unwrap();
        store.subscribe(SOURCE_ID, true).unwrap();
    });
    connector
        .vault
        .save(&Credentials::new("20990001", "right").unwrap())
        .unwrap();
    now(&laptop.sync).await.unwrap();

    // The account's core, as the supervisor starts it.
    let account = server.id("minji");
    let key = laptop.login().key;
    let directory = tempfile::tempdir().unwrap();
    let eclass = Arc::new(Fake::default());
    let core = ServerCore::open(
        &directory.path().join("core"),
        Arc::new(AccountRelay(server.supervisor.space(&account).unwrap())),
        School::scripted(eclass.clone(), Arc::new(school::FreeTurns::default())),
    )
    .unwrap();
    core.join(&join_of(&server, &account, &key)).unwrap();
    assert!(holder.core.set(core).is_ok());
    let core = holder.core.get().unwrap();
    core.start();
    until("the core's first records", || core.sync_state() == "on").await;
    let deadline = Instant::now() + Duration::from_secs(30);
    while core_state(core).await == "off" {
        assert!(
            Instant::now() < deadline,
            "the settings never reached the core"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(core_state(core).await, "no_login");

    // 로그인을 서버에 맡기기: sealed for the core, gone from the laptop.
    let here = here(&laptop, &connector);
    let lease = laptop.gate.shared().await.unwrap();
    let status = here.hand_over(&lease, None, false).await.unwrap();
    drop(lease);
    assert_eq!(status.on_server, Some(true));
    assert_eq!(connector.vault.load().unwrap(), None);
    // No device has supplied the key since the core started: it waits, and
    // says so.
    assert_eq!(core_state(core).await, "waiting_for_key");
    let job = here.refresh().await.unwrap();
    assert_eq!(job.state, CybercampusState::WaitingForKey);
    assert_eq!(job.problem.as_deref(), Some(WAITING_FOR_KEY));
    assert!(eclass.requests().is_empty());

    // The laptop's round supplies the key; 새로고침 fetches on the server.
    now(&laptop.sync).await.unwrap();
    assert!(core.key_held());
    let job = here.refresh().await.unwrap();
    assert!(
        matches!(
            job.state,
            CybercampusState::Running | CybercampusState::Idle
        ),
        "{job:?}"
    );
    // The core's own state while it fetches (the device's requests are
    // limited to 120 a minute), then the device's view of it.
    let deadline = Instant::now() + Duration::from_secs(120);
    while core_state(core).await != "idle" {
        assert!(Instant::now() < deadline, "the server's fetch did not end");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let job = here.status().await.unwrap().job.unwrap();
    assert_eq!(job.state, CybercampusState::Idle, "{job:?}");
    assert!(job.last_success_at.is_some(), "{job:?}");
    assert!(!eclass.requests().is_empty(), "the core fetched");

    // The core's records come to the laptop: its notices as its own. A
    // round of the core's own loop may be in flight with part of them; the
    // next brings the rest.
    let deadline = Instant::now() + Duration::from_secs(30);
    let (notices, tasks, waiting) = loop {
        now(&core.core().device_sync).await.unwrap();
        now(&laptop.sync).await.unwrap();
        let (notices, tasks, waiting) = laptop.with(|store| {
            let page = store
                .archive_query(&crate::archive::model::ArchiveQuery {
                    source_id: Some(SOURCE_ID.into()),
                    ..crate::archive::model::ArchiveQuery::default()
                })
                .unwrap();
            let mut waiting = Vec::new();
            for item in &page.items {
                for resource in store.pending_resources(item.id).unwrap() {
                    if crate::archive::cybercampus::server::on_server(&resource) {
                        waiting.push((item.id, resource));
                    }
                }
            }
            (page.items, store.cybercampus_tasks().unwrap(), waiting)
        });
        if notices.len() >= 2 && !tasks.is_empty() && !waiting.is_empty() {
            break (notices, tasks, waiting);
        }
        assert!(
            Instant::now() < deadline,
            "the laptop has {} notices, {} tasks, {} files waiting",
            notices.len(),
            tasks.len(),
            waiting.len()
        );
        tokio::time::sleep(Duration::from_secs(1)).await;
    };
    assert!(
        notices
            .iter()
            .any(|notice| notice.title == "[중요] 중간고사 범위 안내"),
        "{notices:?}"
    );
    assert!(!tasks.is_empty(), "the tasks came too");
    assert_eq!(connector.vault.load().unwrap(), None);

    // Opening a notice gets its attachment from the server, by its hash.
    let (document, resource) = waiting
        .iter()
        .find(|(_, resource)| resource.kind == "attachment")
        .expect("an attachment waits on the server")
        .clone();
    let asked = eclass.requests().len();
    assert!(here
        .download_waiting(document, &AtomicBool::new(false))
        .await
        .unwrap());
    let (kept, bytes) =
        crate::archive::sync::local_resource(&laptop.store, laptop.directory.path(), resource.id)
            .await
            .unwrap();
    assert_eq!(bytes, PDF);
    assert_eq!(kept.sha256, resource.sha256);
    assert_eq!(
        eclass.requests().len(),
        asked,
        "the file came from the core's copy"
    );

    // A read: the core reads eClass and answers.
    let timetable = here.timetable(&AtomicBool::new(false)).await.unwrap();
    assert!(!timetable.courses.is_empty());

    // Unreachable: nothing is fetched anywhere.
    let asked = eclass.requests().len();
    laptop.link.set_offline(true);
    assert_eq!(here.refresh().await.unwrap_err(), UNREACHABLE);
    laptop.link.set_offline(false);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(eclass.requests().len(), asked);

    // 서버에서 로그인 지우기: the core has no login again.
    let lease = laptop.gate.shared().await.unwrap();
    let status = here
        .take_back(&lease, &Fake::default(), None)
        .await
        .unwrap();
    drop(lease);
    assert_eq!(status.on_server, Some(false));
    assert!(server
        .accounts()
        .secret(&account, SECRET)
        .unwrap()
        .is_none());
    assert_eq!(core_state(core).await, "no_login");
}
