//! AI 작업의 자리 in one process (PHASE8-PLAN §2.5, B36): an account server
//! (the supervisor's handler, telling devices its cores run AI jobs), the
//! account's core relayed to the account's space as the core host carries it,
//! a phone logged in to the account, and a fake OpenAI-compatible provider on
//! 127.0.0.1 standing for the operator's AI. The phone presses a task, the
//! core runs it with the shared key, the answer reaches the phone; the
//! budget does not stop it, a server without the AI queues nothing, a core
//! that stops mid-call runs the job again, a 취소 stops the server's call,
//! two accounts' jobs stay apart, and the key is in no file, record or
//! answer. The real binaries are `ai_e2e_tests`.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body as HttpBody;
use axum::http::Request as HttpRequest;
use rhythm_device_sync::wire::core_link::{AiKey, LinkToken, Method};
use rhythm_device_sync::wire::ServerAi as Advertised;
use rhythm_sync_server::system::{Clock as _, OsRandom, SystemClock};
use serde_json::json;
use tokio::sync::Notify;

use super::*;
use crate::assistant::jobs::Reach;
use crate::assistant::runs::Runs;
use crate::assistant::tests::{completion, reply, Answer, Provider, KEY, MODEL};
use crate::assistant::transport::TransportOptions;
use crate::assistant::Assistant;
use crate::device_sync::commands::account::redeem;
use crate::device_sync::commands::merge;
use crate::device_sync::runner::DeviceSync;
use crate::device_sync::testing::{assert_not_in_files, AccountServer};
use crate::planner::capture::{self, Answer as Read};
use crate::planner::model::{PlannerCaptureInput, PlannerIntakeAnswer, PlannerIntakeStart};
use crate::planner::plan_tests::from;

const PASSWORD: &str = "correct horse battery staple";

/// Hands the core's requests to the account's space, as the supervisor
/// answers them over the link.
struct SpaceRelay(Arc<rhythm_sync_server::Server>);

impl Relay for SpaceRelay {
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
}

/// The operator's AI as the supervisor hands it over: the fake provider.
fn settings(provider: &Provider) -> AiSettings {
    AiSettings {
        address: provider.endpoint().base_url().to_owned(),
        model: MODEL.into(),
        reasoning_effort: None,
        input_micro_usd_per_m: 300_000,
        output_micro_usd_per_m: 1_200_000,
        cached_input_micro_usd_per_m: 6_000,
        key: AiKey::new(KEY.into()),
    }
}

/// What the account server tells devices of that AI.
fn advertised(provider: &Provider) -> Advertised {
    Advertised {
        host: provider.endpoint().host().to_owned(),
        model: MODEL.into(),
    }
}

/// An account's core over its space, with the operator's AI when given.
struct Core {
    core: ServerCore,
    directory: tempfile::TempDir,
    /// Plays the supervisor's `moved`: a round now and then.
    _nudge: tokio::task::JoinHandle<()>,
}

fn join(server: &AccountServer, account: &str) -> (Arc<rhythm_sync_server::Server>, Join) {
    codes(server, account);
    let id = server.id(account);
    let space = server.supervisor.space(&id).unwrap();
    let added = space
        .store()
        .add_device("Rhythm 서버", SystemClock.now_ms(), &OsRandom)
        .unwrap();
    let join = Join {
        account: id,
        device_id: added.id,
        token: LinkToken::new(added.token),
        space: added.space,
        epoch: added.epoch,
        key_commit: None,
    };
    (space, join)
}

/// Opens (or opens again, in `directory`) the core of `account`.
fn core_in(
    directory: tempfile::TempDir,
    server: &AccountServer,
    account: &str,
    ai: Option<AiSettings>,
) -> Core {
    let (space, join) = join(server, account);
    // No school here: a scripted eClass that is never asked (K3's).
    let core = ServerCore::open(
        &directory.path().join("core"),
        Arc::new(SpaceRelay(space)),
        School::scripted(
            Arc::new(crate::archive::cybercampus::tests::Fake::default()),
            Arc::new(school::FreeTurns::default()),
        ),
    )
    .unwrap();
    core.join(&join).unwrap();
    core.start();
    if let Some(ai) = ai {
        core.hold_ai(ai);
    }
    let shared = core.shared.clone();
    let nudge = tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(300)).await;
            shared.moved.notify_one();
        }
    });
    Core {
        core,
        directory,
        _nudge: nudge,
    }
}

/// The account's invitation: made the first time its core or phone needs it.
fn codes(server: &AccountServer, account: &str) -> String {
    static CODES: std::sync::LazyLock<Mutex<std::collections::BTreeMap<String, String>>> =
        std::sync::LazyLock::new(Mutex::default);
    let key = format!("{:p}/{account}", server.supervisor);
    CODES
        .lock()
        .unwrap()
        .entry(key)
        .or_insert_with(|| server.add(account))
        .clone()
}

fn core(server: &AccountServer, account: &str, ai: Option<AiSettings>) -> Core {
    core_in(tempfile::tempdir().unwrap(), server, account, ai)
}

/// What the phone's sync tells the rest of the phone: nothing here.
struct Quiet;

impl Events for Quiet {
    fn status(&self, _status: &DeviceSyncStatus) {}
    fn changed(&self, _changed: &DeviceSyncChanged) {}
    fn extensions(&self, _store: &Store) -> Vec<(String, bool)> {
        Vec::new()
    }
    fn turned_off(&self, _store: &Store, _ids: &[String]) {}
}

/// The account server on a loopback port, as Caddy hands it requests: the
/// phone reaches it over HTTP with the app's own transport (a development
/// build takes `http://` to a loopback address), and its own commands use
/// its store while its rounds run, as in the app.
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

/// A phone's profile and sync, as the app makes them.
pub(super) struct Device {
    pub(super) sync: Arc<DeviceSync<crate::device_sync::link::Link>>,
    pub(super) store: Arc<Mutex<Store>>,
    pub(super) directory: tempfile::TempDir,
}

/// A phone logged in to `account` (its first device), syncing, with the AI
/// 도우미 on and consent given for `host` when one is named.
pub(super) struct Phone {
    pub(super) device: Device,
    pub(super) assistant: Assistant,
    _runner: tokio::task::JoinHandle<()>,
}

async fn phone(server: &AccountServer, account: &str, consent: Option<&str>) -> Phone {
    let code = codes(server, account);
    let origin = listen(server).await;
    phone_at(&origin, account, &code, consent).await
}

/// A phone that redeems `code` for `account` at `origin` (its first device)
/// and syncs, with the AI 도우미 on and consent given for `host` when one is
/// named.
pub(super) async fn phone_at(
    origin: &str,
    account: &str,
    code: &str,
    consent: Option<&str>,
) -> Phone {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(&directory.path().join("rhythm.sqlite3")).unwrap();
    store.set_enabled(crate::extensions::PLANNER, true).unwrap();
    store
        .set_enabled(crate::extensions::ASSISTANT, true)
        .unwrap();
    let store = Arc::new(Mutex::new(store));
    let sync = Arc::new(DeviceSync::new(
        crate::device_sync::link::Link::Https(crate::device_sync::http::Clients::new().unwrap()),
        TokenVault::memory(),
        store.clone(),
        directory.path().to_path_buf(),
        Arc::new(crate::operation_gate::AdmissionGate::default()),
        Box::new(Quiet),
    ));
    redeem(&sync, origin, account, code, PASSWORD.into(), "휴대폰")
        .await
        .unwrap();
    assert_eq!(merge(&sync).await.unwrap().state, "on");
    let device = Device {
        sync,
        store,
        directory,
    };
    let assistant = Assistant::for_tests(Runs::new(), None, TransportOptions::default());
    let reach: Arc<dyn Reach> = device.sync.clone();
    assistant.attach_reach(Arc::downgrade(&reach));
    if let Some(host) = consent {
        crate::assistant::commands::set_consent(&assistant, &device.store, true, host)
            .await
            .unwrap();
    }
    let runner = tokio::spawn(device.sync.clone().run());
    Phone {
        device,
        assistant,
        _runner: runner,
    }
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

pub(super) fn number(store: &Arc<Mutex<Store>>, sql: &str) -> i64 {
    let store = store.lock().unwrap();
    store
        .planner_read(|unit| {
            Ok(unit
                .connection
                .query_row(sql, [], |row| row.get(0))
                .unwrap())
        })
        .unwrap()
}

pub(super) fn note(text: &str) -> PlannerCaptureInput {
    PlannerCaptureInput {
        text: text.into(),
        time_zone: Some("Asia/Seoul".into()),
    }
}

/// A `task_parse@v1` answer with one to-do.
pub(super) fn tasks() -> Answer {
    reply(
        200,
        completion(&json!({
            "items": [{
                "title": "보고서 내기",
                "dueDate": null,
                "dueTime": null,
                "dateWasGuessed": false,
                "meridiemWasGuessed": false
            }],
            "leftover": ""
        })),
    )
}

/// A `decomposition@v3` answer of two steps.
fn draft() -> Answer {
    let step = |key: &str, title: &str, kind: &str, depends_on: &[&str]| {
        json!({
            "key": key,
            "title": title,
            "deliverable": format!("{title} 결과"),
            "doneCriteria": format!("{title} 끝"),
            "kind": kind,
            "estimate": { "p50Minutes": 60, "p90Minutes": 90 },
            "dependsOn": depends_on,
            "splittable": kind == "work",
        })
    };
    reply(
        200,
        completion(&json!({
            "steps": [step("s1", "자료 모으기", "prep", &[]), step("s2", "본문 쓰기", "work", &["s1"])],
            "assumptions": [],
            "questionsRemaining": [],
        })),
    )
}

pub(super) fn drafts_of(answer: &Read<crate::planner::model::PlannerTaskCapture>) -> Vec<String> {
    let Read::Server(value) = answer else {
        panic!("the server did not answer: {answer:?}");
    };
    value["drafts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|draft| draft["title"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_phones_note_is_read_by_the_server_with_the_shared_key_and_no_budget_limit() {
    let provider = Provider::start(vec![tasks()]).await;
    let server = AccountServer::with_ai(advertised(&provider));
    let core = core(&server, "minji.kim", Some(settings(&provider)));
    let host = provider.endpoint().host().to_owned();
    let phone = phone(&server, "minji.kim", Some(&host)).await;
    // A budget of one micro-dollar a day: on this device it would refuse.
    crate::assistant::commands::save_budget(
        &phone.assistant,
        &phone.device.store,
        &from(json!({ "daily_usd": 0.000_001, "monthly_usd": 0.000_001 })),
    )
    .await
    .unwrap();
    let status = crate::assistant::commands::status(&phone.assistant, &phone.device.store).unwrap();
    assert_eq!(
        (status.executor, status.blocked, status.account),
        ("server", None, true)
    );
    assert_eq!(status.host.as_deref(), Some(host.as_str()));
    assert_eq!(status.server.unwrap().model, MODEL);

    let answer = capture::parse_tasks_routed(
        &phone.assistant,
        &phone.device.store,
        &note("금요일까지 보고서 내기"),
        "note-1",
    )
    .await
    .unwrap();
    assert_eq!(drafts_of(&answer), ["보고서 내기"]);
    // One call, from the core, with the operator's key.
    let seen = provider.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].headers["authorization"], format!("Bearer {KEY}"));
    // The job was read and deleted; the core's run and its spend reach the
    // phone as ordinary rows.
    assert_eq!(
        number(&phone.device.store, "SELECT count(*) FROM ai_job"),
        0
    );
    let core_store = core.core.core().store.clone();
    let core_device = number_text(&core_store, "SELECT device_id FROM device_sync_device");
    until("the core's run on the phone", || {
        number(
            &phone.device.store,
            &format!(
                "SELECT count(*) FROM agent_run WHERE status='succeeded' AND device_id='{core_device}'"
            ),
        ) == 1
    })
    .await;
    assert!(
        number(
            &phone.device.store,
            "SELECT count(*) FROM llm_spend WHERE state='settled' AND actual_micro_usd>0"
        ) >= 1
    );
    // The key is in no file of either profile or the server's folder.
    assert_not_in_files(phone.device.directory.path(), KEY);
    assert_not_in_files(core.directory.path(), KEY);
    assert_not_in_files(server.directory(), KEY);
}

fn number_text(store: &Arc<Mutex<Store>>, sql: &str) -> String {
    let store = store.lock().unwrap();
    store
        .planner_read(|unit| {
            Ok(unit
                .connection
                .query_row(sql, [], |row| row.get(0))
                .unwrap())
        })
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_interview_handed_to_the_server_gets_its_draft_on_the_phone() {
    let provider = Provider::start(vec![draft()]).await;
    let server = AccountServer::with_ai(advertised(&provider));
    let core = core(&server, "minji.kim", Some(settings(&provider)));
    let host = provider.endpoint().host().to_owned();
    let phone = phone(&server, "minji.kim", Some(&host)).await;
    let (assistant, store) = (&phone.assistant, &phone.device.store);
    let start: PlannerIntakeStart = from(json!({ "input": {
        "title": "기말 보고서",
        "deliverable": "10쪽 보고서",
        "due_at": "2026-12-20T09:00:00+09:00",
        "estimated_scope": "medium",
        "current_progress": 0.1,
        "availability_confirmed": true
    } }));
    let session = crate::planner::intake_ai::start(assistant, store, &start).unwrap();
    assert!(!session.manual);
    let answers: Vec<PlannerIntakeAnswer> =
        from(json!([{ "question_key": "priority", "action": "answer", "value": 2 }]));
    let waiting =
        crate::planner::intake_ai::answer(assistant, store, &session.id, &answers, session.version)
            .await
            .unwrap();
    // The step answers at once: the session waits for the server's draft.
    assert!(waiting.ai_waiting, "{waiting:?}");
    assert_eq!(number(store, "SELECT count(*) FROM ai_job"), 1);
    let read = || {
        crate::planner::intake_ai::read(assistant.runs(), &store.lock().unwrap(), &session.id)
            .unwrap()
    };
    until("the server's draft on the phone", || read().draft.is_some()).await;
    let drafted = read();
    assert!(!drafted.ai_waiting && !drafted.manual, "{drafted:?}");
    assert_eq!(drafted.draft.unwrap().steps.len(), 2);
    assert_eq!(provider.seen().len(), 1);
    // The run the phone handed over ended unspent; the core's own did it.
    assert_eq!(
        number(store, "SELECT count(*) FROM agent_run WHERE device_id LIKE 'job:%' AND status='cancelled' AND cost_micro_usd=0"),
        1
    );
    assert_eq!(
        number(
            store,
            "SELECT count(*) FROM agent_run WHERE status='succeeded'"
        ),
        1
    );
    until("the job's end on the phone", || {
        number(store, "SELECT count(*) FROM ai_job WHERE state='done'") == 1
    })
    .await;
    drop(core);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_the_servers_ai_nothing_is_queued_and_the_phone_says_why() {
    let server = AccountServer::new();
    let _core = core(&server, "minji.kim", None);
    let phone = phone(&server, "minji.kim", None).await;
    let status = crate::assistant::commands::status(&phone.assistant, &phone.device.store).unwrap();
    assert_eq!(
        (status.executor, status.blocked, status.server),
        ("server", Some("server_no_ai"), None)
    );
    let refused = capture::parse_tasks_routed(
        &phone.assistant,
        &phone.device.store,
        &note("보고서 내기"),
        "note-1",
    )
    .await
    .unwrap_err();
    assert_eq!(refused.code, "llm_unavailable");
    assert!(refused
        .message
        .contains("계정 서버에 AI가 준비되어 있지 않습니다"));
    assert_eq!(
        number(&phone.device.store, "SELECT count(*) FROM ai_job"),
        0
    );
    // Consent cannot name a server AI that is not there.
    assert!(crate::assistant::commands::set_consent(
        &phone.assistant,
        &phone.device.store,
        true,
        "x"
    )
    .await
    .is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_core_that_stops_mid_call_runs_the_job_again_when_it_is_back() {
    let gate = Arc::new(Notify::new());
    let provider = Provider::start(vec![
        Answer::Held(Arc::clone(&gate), Box::new(draft())),
        draft(),
    ])
    .await;
    let server = AccountServer::with_ai(advertised(&provider));
    let first = core(&server, "minji.kim", Some(settings(&provider)));
    let host = provider.endpoint().host().to_owned();
    let phone = phone(&server, "minji.kim", Some(&host)).await;
    let (assistant, store) = (&phone.assistant, &phone.device.store);
    let start: PlannerIntakeStart = from(json!({ "input": {
        "title": "기말 보고서",
        "deliverable": "10쪽 보고서",
        "due_at": "2026-12-20T09:00:00+09:00",
        "estimated_scope": "medium",
        "current_progress": 0.1,
        "availability_confirmed": true
    } }));
    let session = crate::planner::intake_ai::start(assistant, store, &start).unwrap();
    let answers: Vec<PlannerIntakeAnswer> =
        from(json!([{ "question_key": "priority", "action": "answer", "value": 2 }]));
    crate::planner::intake_ai::answer(assistant, store, &session.id, &answers, session.version)
        .await
        .unwrap();
    // The core's call is out when the core stops.
    provider.wait_for(1).await;
    let Core {
        core: stopped,
        directory,
        _nudge,
    } = first;
    _nudge.abort();
    stopped.shutdown().await;
    // The same profile opens again, as the supervisor starts the core anew.
    let _again = core_in(directory, &server, "minji.kim", Some(settings(&provider)));
    let read = || {
        crate::planner::intake_ai::read(assistant.runs(), &store.lock().unwrap(), &session.id)
            .unwrap()
    };
    until("the draft after the restart", || read().draft.is_some()).await;
    assert_eq!(provider.seen().len(), 2, "the job ran again");
    gate.notify_waiters();
    let drafted = read();
    assert!(!drafted.manual && drafted.error.is_none(), "{drafted:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_phones_cancel_stops_the_servers_call() {
    let gate = Arc::new(Notify::new());
    let provider = Provider::start(vec![Answer::Held(Arc::clone(&gate), Box::new(tasks()))]).await;
    let server = AccountServer::with_ai(advertised(&provider));
    let core = core(&server, "minji.kim", Some(settings(&provider)));
    let host = provider.endpoint().host().to_owned();
    let phone = phone(&server, "minji.kim", Some(&host)).await;
    let input = note("보고서 내기");
    let reading =
        capture::parse_tasks_routed(&phone.assistant, &phone.device.store, &input, "note-1");
    let cancelling = async {
        provider.wait_for(1).await;
        capture::cancel(&phone.assistant, "note-1").await.unwrap();
    };
    let (read, ()) = tokio::join!(reading, cancelling);
    let refused = read.unwrap_err();
    assert_eq!(refused.message, "읽기를 취소했습니다.");
    // The cancellation reaches the core, which stops its call.
    let core_store = core.core.core().store.clone();
    until("the core's run cancelled", || {
        number(
            &core_store,
            "SELECT count(*) FROM agent_run WHERE status='cancelled'",
        ) == 1
    })
    .await;
    gate.notify_waiters();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_accounts_jobs_stay_with_their_own_core() {
    let provider = Provider::start(vec![tasks(), tasks()]).await;
    let server = AccountServer::with_ai(advertised(&provider));
    let minji_core = core(&server, "minji.kim", Some(settings(&provider)));
    let jiho_core = core(&server, "jiho.lee", Some(settings(&provider)));
    let host = provider.endpoint().host().to_owned();
    let minji = phone(&server, "minji.kim", Some(&host)).await;
    let jiho = phone(&server, "jiho.lee", Some(&host)).await;
    let answer = capture::parse_tasks_routed(
        &minji.assistant,
        &minji.device.store,
        &note("민지의 보고서"),
        "note-1",
    )
    .await
    .unwrap();
    assert_eq!(drafts_of(&answer), ["보고서 내기"]);
    let minji_store = minji_core.core.core().store.clone();
    let jiho_store = jiho_core.core.core().store.clone();
    assert_eq!(
        number(&minji_store, "SELECT count(*) FROM agent_run"),
        1,
        "minji's core ran it"
    );
    assert_eq!(number(&jiho_store, "SELECT count(*) FROM agent_run"), 0);
    assert_eq!(number(&jiho_store, "SELECT count(*) FROM ai_job"), 0);
    assert_eq!(number(&jiho.device.store, "SELECT count(*) FROM ai_job"), 0);
    assert_eq!(
        number(&jiho.device.store, "SELECT count(*) FROM agent_run"),
        0
    );
    // Nothing of minji's note is in jiho's files.
    assert_not_in_files(jiho.device.directory.path(), "민지의 보고서");
    assert_not_in_files(jiho_core.directory.path(), "민지의 보고서");
}
