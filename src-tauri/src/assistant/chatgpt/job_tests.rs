//! ChatGPT jobs in a Rhythm 계정, in one process (PHASE8-PLAN §2.5, U42;
//! B37): an account server on a loopback port, a desktop with ChatGPT
//! connected to the fake OpenAI (a whole core, as the app runs it) and a
//! phone without it. The phone's 말로 적기 becomes a job for the executor
//! `chatgpt`, the desktop's loop claims and runs it and the answer reaches
//! the phone; with two desktops, the claim that reaches the server first
//! runs it; no token is in any profile, the server's folder or an answer.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;

use super::testing::FakeOpenai;
use super::tests::{note, tasks};
use crate::assistant::jobs::Reach;
use crate::assistant::runs::Runs;
use crate::assistant::transport::TransportOptions;
use crate::assistant::Assistant;
use crate::device_sync::commands::account::{login, redeem};
use crate::device_sync::commands::merge;
use crate::device_sync::runner::{DeviceSync, DeviceSyncChanged, DeviceSyncStatus, Events};
use crate::device_sync::testing::{assert_not_in_files, AccountServer};
use crate::device_sync::token::TokenVault;
use crate::planner::capture::{self, Answer};
use crate::state::{Core, Parts, Vaults};
use crate::storage::ai_jobs::{self, Executor, JobKind, JobState, NewJob};
use crate::storage::Store;

const PASSWORD: &str = "correct horse battery staple";
const ACCOUNT: &str = "minji.kim";

struct Quiet;

impl Events for Quiet {
    fn status(&self, _status: &DeviceSyncStatus) {}
    fn changed(&self, _changed: &DeviceSyncChanged) {}
    fn extensions(&self, _store: &Store) -> Vec<(String, bool)> {
        Vec::new()
    }
    fn turned_off(&self, _store: &Store, _ids: &[String]) {}
}

/// The account server on a loopback port, as Caddy hands it requests.
async fn listen(server: &AccountServer) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(rhythm_sync_server::accounts::serve(
        listener,
        server.supervisor.clone(),
        std::future::pending(),
    ));
    origin
}

fn opened(directory: &tempfile::TempDir) -> Store {
    let store = Store::open(&directory.path().join("rhythm.sqlite3")).unwrap();
    store.set_enabled(crate::extensions::PLANNER, true).unwrap();
    store
        .set_enabled(crate::extensions::ASSISTANT, true)
        .unwrap();
    store
}

/// How a device joins the account: its first device redeems the invite,
/// the others log in.
enum Join<'a> {
    Redeem(&'a str),
    Login,
}

async fn join<C: crate::device_sync::runner::Connect>(
    sync: &DeviceSync<C>,
    origin: &str,
    how: Join<'_>,
    name: &str,
) {
    match how {
        Join::Redeem(code) => redeem(sync, origin, ACCOUNT, code, PASSWORD.into(), name)
            .await
            .unwrap(),
        Join::Login => login(sync, origin, ACCOUNT, PASSWORD.into(), name)
            .await
            .unwrap(),
    };
    assert_eq!(merge(sync).await.unwrap().state, "on");
}

/// A desktop: a whole core with its credential stores in memory, ChatGPT
/// pointed at `fake`, logged in to the account and syncing.
struct Desktop {
    core: Arc<Core>,
    directory: tempfile::TempDir,
}

async fn desktop(fake: &FakeOpenai, origin: &str, how: Join<'_>, name: &str) -> Desktop {
    let directory = tempfile::tempdir().unwrap();
    let store = opened(&directory);
    let mut core = Core::new(Parts {
        store: Arc::new(Mutex::new(store)),
        data_root: directory.path().to_path_buf(),
        host: crate::host::Windowless::shared(),
        llama: directory.path().join("llama"),
        vaults: Vaults {
            login: crate::archive::cybercampus::credentials::Vault::memory(),
            keys: crate::assistant::keys::KeyVault::memory(),
            token: TokenVault::memory(),
            chatgpt: super::vault::Vault::memory(),
        },
        sync_events: Box::new(Quiet),
    })
    .unwrap();
    let assistant = Assistant::for_tests(
        core.registry.assistant_runs().clone(),
        None,
        TransportOptions::default(),
    )
    .with_chatgpt(fake.chatgpt());
    let reach: Arc<dyn Reach> = core.device_sync.clone();
    assistant.attach_reach(Arc::downgrade(&reach));
    core.assistant = Arc::new(assistant);
    join(&core.device_sync, origin, how, name).await;
    Desktop {
        core: Arc::new(core),
        directory,
    }
}

impl Desktop {
    async fn connect_chatgpt(&self, fake: &FakeOpenai) {
        super::commands::connect(
            &self.core.assistant,
            &self.core.store,
            false,
            fake.browser(),
        )
        .await
        .unwrap();
    }

    async fn round(&self) {
        crate::device_sync::commands::now(&self.core.device_sync)
            .await
            .unwrap();
    }
}

/// A phone without ChatGPT: its own sync (running) and AI 도우미.
struct Phone {
    sync: Arc<crate::device_sync::DeviceSync>,
    store: Arc<Mutex<Store>>,
    assistant: Assistant,
    directory: tempfile::TempDir,
    _runner: tokio::task::JoinHandle<()>,
}

async fn phone(origin: &str) -> Phone {
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(Mutex::new(opened(&directory)));
    let sync = Arc::new(DeviceSync::new(
        crate::device_sync::link::Link::Https(crate::device_sync::http::Clients::new().unwrap()),
        TokenVault::memory(),
        store.clone(),
        directory.path().to_path_buf(),
        Arc::new(crate::operation_gate::AdmissionGate::default()),
        Box::new(Quiet),
    ));
    join(&sync, origin, Join::Login, "휴대폰").await;
    let assistant = Assistant::for_tests(Runs::new(), None, TransportOptions::default());
    let reach: Arc<dyn Reach> = sync.clone();
    assistant.attach_reach(Arc::downgrade(&reach));
    let runner = tokio::spawn(sync.clone().run());
    Phone {
        sync,
        store,
        assistant,
        directory,
        _runner: runner,
    }
}

fn read<T: rusqlite::types::FromSql>(store: &Arc<Mutex<Store>>, sql: &str) -> T {
    store
        .lock()
        .unwrap()
        .planner_read(|unit| {
            Ok(unit
                .connection
                .query_row(sql, [], |row| row.get(0))
                .unwrap())
        })
        .unwrap()
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_phones_note_is_read_by_the_desktops_chatgpt_and_no_token_leaves_it() {
    let fake = FakeOpenai::start().await;
    fake.answer_with(tasks());
    let server = AccountServer::new();
    let origin = listen(&server).await;
    let code = server.add(ACCOUNT);
    let desktop = desktop(&fake, &origin, Join::Redeem(&code), "데스크톱").await;
    desktop.connect_chatgpt(&fake).await;
    crate::assistant::commands::set_consent(
        &desktop.core.assistant,
        &desktop.core.store,
        true,
        "chatgpt",
    )
    .await
    .unwrap();
    desktop.round().await;
    // In the account the choice is the account's, not this device's.
    assert_eq!(
        read::<String>(
            &desktop.core.store,
            "SELECT ai_provider FROM server_settings"
        ),
        "chatgpt"
    );
    assert_eq!(
        read::<String>(
            &desktop.core.store,
            "SELECT provider FROM assistant_settings"
        ),
        "api_key"
    );
    let status =
        crate::assistant::commands::status(&desktop.core.assistant, &desktop.core.store).unwrap();
    assert_eq!(
        (status.executor, status.blocked, status.account),
        ("device", None, true)
    );
    assert!(super::commands::serves(
        &desktop.core.assistant,
        &desktop.core.store
    ));

    let phone = phone(&origin).await;
    let status = crate::assistant::commands::status(&phone.assistant, &phone.store).unwrap();
    assert_eq!(status.provider, "chatgpt", "the provider is the account's");
    assert_eq!(status.host.as_deref(), Some("chatgpt"));
    assert!(!status.chatgpt.connected);
    assert_eq!(
        (status.executor, status.blocked, status.account),
        ("chatgpt", None, true)
    );
    assert!(!super::commands::serves(&phone.assistant, &phone.store));

    let core = Arc::clone(&desktop.core);
    let serving = tokio::spawn(async move {
        loop {
            super::commands::serve_once(&core).await.unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    });
    let answer = capture::parse_tasks_routed(
        &phone.assistant,
        &phone.store,
        &note("금요일까지 보고서 내기"),
        "note-1",
    )
    .await
    .unwrap();
    serving.abort();
    let Answer::Server(value) = answer else {
        panic!("not read by the desktop: {answer:?}");
    };
    assert_eq!(value["drafts"][0]["title"], "보고서 내기");
    // One call, from the desktop, with its ChatGPT access token.
    let calls = fake.seen("/v1/responses");
    assert_eq!(calls.len(), 1);
    assert!(calls[0]
        .authorization
        .as_deref()
        .unwrap()
        .starts_with("Bearer at-"));
    // The job was read and deleted; the desktop's run and its spend (no
    // cost, the tokens) reach the phone as ordinary rows.
    assert_eq!(read::<i64>(&phone.store, "SELECT count(*) FROM ai_job"), 0);
    let desktop_id: String = read(
        &desktop.core.store,
        "SELECT device_id FROM device_sync_device",
    );
    until("the desktop's run on the phone", || {
        read::<i64>(
            &phone.store,
            &format!(
                "SELECT count(*) FROM agent_run WHERE status='succeeded' AND provider='chatgpt' AND device_id='{desktop_id}'"
            ),
        ) == 1
    })
    .await;
    until("its spend on the phone", || {
        read::<i64>(
            &phone.store,
            "SELECT count(*) FROM llm_spend WHERE state='settled' AND actual_micro_usd=0 AND input_tokens=120",
        ) == 1
    })
    .await;

    // No token in either profile, a backup, the server's folder or an
    // answer: only the desktop's credential store holds them.
    let backup = desktop.directory.path().join("scan.sqlite3");
    desktop
        .core
        .store
        .lock()
        .unwrap()
        .backup_to(&backup)
        .unwrap();
    let shown = [
        serde_json::to_string(
            &crate::assistant::commands::status(&desktop.core.assistant, &desktop.core.store)
                .unwrap(),
        )
        .unwrap(),
        serde_json::to_string(
            &crate::assistant::commands::status(&phone.assistant, &phone.store).unwrap(),
        )
        .unwrap(),
        serde_json::to_string(
            &crate::device_sync::commands::status(&phone.sync)
                .await
                .unwrap(),
        )
        .unwrap(),
    ]
    .concat();
    let tokens = fake.tokens();
    assert!(tokens.len() >= 3);
    for token in &tokens {
        assert_not_in_files(desktop.directory.path(), token);
        assert_not_in_files(phone.directory.path(), token);
        assert_not_in_files(server.directory(), token);
        assert!(!shown.contains(token.as_str()));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn of_two_desktops_the_claim_that_reaches_the_server_first_runs_the_job() {
    let fake = FakeOpenai::start().await;
    fake.answer_with(tasks());
    let server = AccountServer::new();
    let origin = listen(&server).await;
    let code = server.add(ACCOUNT);
    let first = desktop(&fake, &origin, Join::Redeem(&code), "데스크톱 1").await;
    first.connect_chatgpt(&fake).await;
    crate::assistant::commands::set_consent(
        &first.core.assistant,
        &first.core.store,
        true,
        "chatgpt",
    )
    .await
    .unwrap();
    first.round().await;
    let second = desktop(&fake, &origin, Join::Login, "데스크톱 2").await;
    second.connect_chatgpt(&fake).await;
    second.round().await;
    first.round().await;

    // A phone's job, queued as the phone's 말로 적기 queues it.
    let phone = phone(&origin).await;
    let id = "00000000-0000-4000-8000-0000000000aa";
    {
        let store = phone.store.lock().unwrap();
        store
            .planner_write(|unit| {
                let me = crate::device_sync::device_name(unit.connection).unwrap();
                ai_jobs::insert(
                    unit.connection,
                    &NewJob {
                        id,
                        kind: JobKind::TaskParse,
                        executor: Executor::Chatgpt,
                        request: &json!({ "text": "금요일까지 보고서 내기", "time_zone": "Asia/Seoul" }),
                        requested_by: &me,
                    },
                    ai_jobs::now_ms(),
                )
                .unwrap();
                Ok(())
            })
            .unwrap();
    }
    crate::device_sync::commands::now(&phone.sync)
        .await
        .unwrap();
    first.round().await;
    second.round().await;
    // Both claim it here; the second's claim reaches the server first.
    let claim = |desktop: &Desktop| {
        let store = desktop.core.store.lock().unwrap();
        store
            .planner_write(|unit| {
                let me = crate::device_sync::device_name(unit.connection).unwrap();
                Ok(ai_jobs::claim(unit.connection, id, &me, ai_jobs::now_ms()).unwrap())
            })
            .unwrap()
    };
    assert!(claim(&first) && claim(&second));
    second.round().await;
    first.round().await;
    let holder = |desktop: &Desktop| -> String {
        read(
            &desktop.core.store,
            &format!("SELECT claimed_by FROM ai_job WHERE id='{id}'"),
        )
    };
    let second_id: String = read(
        &second.core.store,
        "SELECT device_id FROM device_sync_device",
    );
    assert_eq!(holder(&first), second_id);
    assert_eq!(holder(&second), second_id);
    // The first runs nothing; the second runs it once.
    assert_eq!(super::commands::serve_once(&first.core).await.unwrap(), 0);
    assert!(fake.seen("/v1/responses").is_empty());
    assert_eq!(super::commands::serve_once(&second.core).await.unwrap(), 1);
    assert_eq!(fake.seen("/v1/responses").len(), 1);
    crate::device_sync::commands::now(&phone.sync)
        .await
        .unwrap();
    let state: String = read(
        &phone.store,
        &format!("SELECT state FROM ai_job WHERE id='{id}'"),
    );
    assert_eq!(state, JobState::Done.as_str());
}
