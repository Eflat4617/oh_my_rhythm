//! The AI 도우미 against a fake OpenAI-compatible provider on this machine
//! (PHASE3-PLAN B10): the transport's retries, JSON-mode fallback, timers,
//! reply cap and refused redirects; the store lock free while a call waits;
//! keys that stay with their origin; consent, budget and spend commands; the
//! startup sweep; and migration 033 and restores leaving the keys alone.
//! Nothing here reaches a real provider or the real credential store.
use std::collections::{BTreeMap, VecDeque};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ohmydate_app::ai_runs::{self, RunStart};
use ohmydate_app::spend::{self, ReserveRequest};
use ohmydate_llm::testing::check_spend_ledger;
use ohmydate_llm::{
    run_structured, LlmErrorKind, LlmPort, LlmRequest, StructuredRequest, Unavailable,
    REFERENCE_DEEPSEEK_PRICING, STRICT_JSON_INSTRUCTION,
};
use ohmydate_store::agents::AgentRunStatus;
use ohmydate_store::spend::{SettleReason, SpendState};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;

use super::commands;
use super::gate::{StoreLedger, TokioTimer};
use super::keys::ApiKey;
use super::model::{AssistantBudgetInput, AssistantSettingsInput};
use super::runs::RunOutcome;
use super::transport::{HttpLlm, TransportOptions, MAX_RESPONSE_BYTES};
use super::*;
use crate::extensions::{self, Registry};
use crate::storage::planner::{temp_planner_store, PlannerPorts};

pub(crate) const KEY: &str = "sk-test-synthetic-assistant-key";
pub(crate) const MODEL: &str = "fake-model";

// ---- the fake provider -----------------------------------------------------

/// What the fake provider answers to one request.
#[derive(Clone)]
pub(crate) enum Answer {
    /// A reply with a `content-length`.
    Reply {
        status: u16,
        headers: Vec<(&'static str, String)>,
        body: Vec<u8>,
    },
    /// A 200 body without a length, ended by closing the connection.
    Unsized(Vec<u8>),
    /// Holds the request until the gate is opened, then answers.
    Held(Arc<Notify>, Box<Answer>),
}

/// One request as the provider saw it.
#[derive(Debug, Clone)]
pub(crate) struct Seen {
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) headers: BTreeMap<String, String>,
    pub(crate) body: String,
}

pub(crate) struct Provider {
    address: SocketAddr,
    seen: Arc<Mutex<Vec<Seen>>>,
    arrived: Arc<Notify>,
}

impl Provider {
    /// A provider that answers in order (500 once the list runs out).
    pub(crate) async fn start(answers: Vec<Answer>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let arrived = Arc::new(Notify::new());
        let answers = Arc::new(Mutex::new(VecDeque::from(answers)));
        let (task_seen, task_arrived) = (Arc::clone(&seen), Arc::clone(&arrived));
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let (seen, arrived, answers) = (
                    Arc::clone(&task_seen),
                    Arc::clone(&task_arrived),
                    Arc::clone(&answers),
                );
                tokio::spawn(async move {
                    let Some(request) = read_request(&mut socket).await else {
                        return;
                    };
                    seen.lock().unwrap().push(request);
                    arrived.notify_waiters();
                    let answer = answers
                        .lock()
                        .unwrap()
                        .pop_front()
                        .unwrap_or_else(|| reply(500, b"{}".to_vec()));
                    write_answer(&mut socket, answer).await;
                });
            }
        });
        Self {
            address,
            seen,
            arrived,
        }
    }

    pub(crate) fn endpoint(&self) -> Endpoint {
        Endpoint::local(self.address)
    }

    pub(crate) fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    /// Waits until `count` requests arrived.
    pub(crate) async fn wait_for(&self, count: usize) {
        loop {
            let arrived = self.arrived.notified();
            tokio::pin!(arrived);
            arrived.as_mut().enable();
            if self.seen.lock().unwrap().len() >= count {
                return;
            }
            tokio::time::timeout(Duration::from_secs(10), arrived)
                .await
                .expect("the provider got no request");
        }
    }
}

async fn read_request(socket: &mut tokio::net::TcpStream) -> Option<Seen> {
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 4096];
    let head_end = loop {
        if let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break end;
        }
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (method, path) = (first.next()?.to_owned(), first.next()?.to_owned());
    let headers: BTreeMap<String, String> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    let length: usize = headers
        .get("content-length")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let mut body = buffer[head_end + 4..].to_vec();
    while body.len() < length {
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    Some(Seen {
        method,
        path,
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}

async fn write_answer(socket: &mut tokio::net::TcpStream, answer: Answer) {
    let answer = match answer {
        Answer::Held(gate, answer) => {
            gate.notified().await;
            *answer
        }
        other => other,
    };
    let bytes = match answer {
        Answer::Reply {
            status,
            headers,
            body,
        } => {
            let mut head = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n",
                body.len()
            );
            for (name, value) in headers {
                head.push_str(&format!("{name}: {value}\r\n"));
            }
            head.push_str("\r\n");
            [head.into_bytes(), body].concat()
        }
        Answer::Unsized(body) => [
            b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n"
                .to_vec(),
            body,
        ]
        .concat(),
        Answer::Held(..) => unreachable!(),
    };
    let _ = socket.write_all(&bytes).await;
    let _ = socket.shutdown().await;
}

pub(crate) fn reply(status: u16, body: Vec<u8>) -> Answer {
    Answer::Reply {
        status,
        headers: Vec::new(),
        body,
    }
}

/// A valid `llm.task_parse.v1` answer.
fn parsed() -> Value {
    json!({
        "items": [{
            "title": "보고서",
            "dueDate": "2026-11-30",
            "dueTime": null,
            "dateWasGuessed": false,
            "meridiemWasGuessed": false
        }],
        "leftover": ""
    })
}

pub(crate) fn completion(output: &Value) -> Vec<u8> {
    json!({
        "model": MODEL,
        "choices": [{ "message": { "content": output.to_string() } }],
        "usage": { "prompt_tokens": 1_000, "completion_tokens": 100 }
    })
    .to_string()
    .into_bytes()
}

fn ok() -> Answer {
    reply(200, completion(&parsed()))
}

fn refusing_json_mode() -> Answer {
    reply(
        400,
        br#"{"error":{"message":"response_format json_object is not supported"}}"#.to_vec(),
    )
}

fn options() -> TransportOptions {
    TransportOptions {
        attempt_timeout_ms: 10_000,
        retry_base_ms: 1,
        ..TransportOptions::default()
    }
}

fn transport(endpoint: &Endpoint) -> HttpLlm {
    HttpLlm::new(
        transport::local_client(),
        endpoint,
        MODEL,
        None,
        REFERENCE_DEEPSEEK_PRICING,
        ApiKey::parse(KEY).unwrap(),
        None,
        Arc::new(TokioTimer::new()),
        options(),
    )
}

fn input() -> Value {
    json!({ "text": "내일까지 보고서 내기", "today": "2026-11-24" })
}

fn unavailable(error: &ohmydate_llm::LlmError) -> &Unavailable {
    match &error.kind {
        LlmErrorKind::Unavailable(unavailable) => unavailable,
        other => panic!("not unavailable: {other:?}"),
    }
}

/// Sends one request through the transport alone and counts its dispatches.
async fn send(
    transport: &HttpLlm,
    timeout_ms: Option<u64>,
    signal: Option<&ohmydate_llm::AbortSignal>,
) -> (
    Result<ohmydate_llm::LlmResponse, ohmydate_llm::LlmError>,
    usize,
) {
    let input = input();
    let dispatched = AtomicUsize::new(0);
    let hook = || {
        dispatched.fetch_add(1, Ordering::SeqCst);
    };
    let request = LlmRequest {
        timeout_ms,
        signal,
        on_dispatch: Some(&hook),
        ..LlmRequest::new("task_parse", "v1", "llm.task_parse.v1", &input)
    };
    let result = transport.complete(request).await;
    (result, dispatched.load(Ordering::SeqCst))
}

// ---- the transport ---------------------------------------------------------

#[tokio::test]
async fn a_reply_carries_its_cost_and_the_key_goes_only_in_its_header() {
    let provider = Provider::start(vec![ok()]).await;
    let base = Endpoint::local(provider.address);
    let (result, dispatched) = send(&transport(&base), None, None).await;
    let response = result.unwrap();
    assert_eq!(response.output, parsed());
    assert_eq!(response.model, MODEL);
    assert_eq!(response.provider.as_deref(), Some("127.0.0.1"));
    assert_eq!(response.usage.input_tokens, 1_000);
    assert_eq!(response.usage.output_tokens, 100);
    let cost = response.usage.cost_usd.unwrap();
    assert!((cost - (1_000.0 * 0.15 + 100.0 * 0.6) / 1e6).abs() < 1e-15);
    assert_eq!(dispatched, 1);

    let seen = provider.seen();
    assert_eq!(seen.len(), 1);
    let request = &seen[0];
    assert_eq!(
        (request.method.as_str(), request.path.as_str()),
        ("POST", "/chat/completions")
    );
    assert_eq!(request.headers["authorization"], format!("Bearer {KEY}"));
    assert_eq!(request.headers["content-type"], "application/json");
    assert_eq!(request.headers["accept"], "application/json");
    // The key is in that header only: not in the body, another header or
    // the URL.
    assert!(!request.body.contains(KEY) && !request.path.contains(KEY));
    let others = seen[0]
        .headers
        .iter()
        .filter(|(name, value)| *name != "authorization" && value.contains(KEY))
        .count();
    assert_eq!(others, 0);
    let body: Value = serde_json::from_str(&request.body).unwrap();
    assert_eq!(body["model"], MODEL);
    assert_eq!(body["response_format"], json!({ "type": "json_object" }));
    assert_eq!(body["max_tokens"], 2_000);
    assert_eq!(body["messages"].as_array().unwrap().len(), 2);
    assert!(body.get("reasoning_effort").is_none());
    assert!(!request.headers.contains_key("x-opencode-session"));
    // The error and debug output of the port never show the key.
    assert!(!format!("{:?}", transport(&base)).contains(KEY));
}

#[tokio::test]
async fn a_429_or_5xx_is_retried_twice_and_nothing_else_is() {
    let provider = Provider::start(vec![
        reply(429, b"{}".to_vec()),
        reply(503, b"{}".to_vec()),
        ok(),
    ])
    .await;
    let (result, dispatched) = send(&transport(&provider.endpoint()), None, None).await;
    assert!(result.is_ok());
    assert_eq!((dispatched, provider.seen().len()), (3, 3));

    let provider = Provider::start(vec![
        reply(500, b"{}".to_vec()),
        reply(502, b"{}".to_vec()),
        reply(503, br#"{"error":"provider-body-never-kept"}"#.to_vec()),
        ok(),
    ])
    .await;
    let (result, dispatched) = send(&transport(&provider.endpoint()), None, None).await;
    let error = result.unwrap_err();
    assert_eq!(
        unavailable(&error),
        &Unavailable::Gateway {
            status: 503,
            classification: ohmydate_llm::GatewayClassification::Server,
            retryable: false
        }
    );
    assert!(!format!("{error:?}").contains("provider-body"));
    assert_eq!(
        (dispatched, provider.seen().len()),
        (3, 3),
        "two retries, then the error"
    );

    for (answer, expected) in [
        (reply(401, b"{}".to_vec()), "auth"),
        (reply(404, b"{}".to_vec()), "invalid_request"),
        (reply(200, b"not json".to_vec()), "provider"),
        (reply(200, br#"{"choices":[]}"#.to_vec()), "provider"),
    ] {
        let provider = Provider::start(vec![answer, ok()]).await;
        let (result, dispatched) = send(&transport(&provider.endpoint()), None, None).await;
        let error = result.unwrap_err();
        let class = match unavailable(&error) {
            Unavailable::Gateway { classification, .. } => classification.as_str(),
            Unavailable::Provider { retryable, .. } => {
                assert!(!retryable);
                "provider"
            }
            other => panic!("{other:?}"),
        };
        assert_eq!(class, expected);
        assert_eq!(
            (dispatched, provider.seen().len()),
            (1, 1),
            "{expected} is not retried"
        );
    }

    // Nobody listening: one attempt, a transport failure, no retry.
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap()
    };
    let (result, dispatched) = send(&transport(&Endpoint::local(closed)), None, None).await;
    assert!(matches!(
        unavailable(&result.unwrap_err()),
        Unavailable::Provider {
            retryable: false,
            ..
        }
    ));
    assert_eq!(dispatched, 1);
}

#[tokio::test]
async fn a_redirect_is_never_followed_so_the_key_stays_with_its_origin() {
    let elsewhere = Provider::start(vec![ok(), ok()]).await;
    for status in [301, 302, 307, 308] {
        let provider = Provider::start(vec![Answer::Reply {
            status,
            headers: vec![(
                "location",
                format!("http://{}/chat/completions", elsewhere.address),
            )],
            body: b"{}".to_vec(),
        }])
        .await;
        let (result, dispatched) = send(&transport(&provider.endpoint()), None, None).await;
        let error = result.unwrap_err();
        assert!(
            matches!(unavailable(&error), Unavailable::Gateway { status: got, retryable: false, .. } if *got == status),
            "{status}: {error:?}"
        );
        assert_eq!((dispatched, provider.seen().len()), (1, 1));
    }
    assert!(elsewhere.seen().is_empty(), "the other origin got nothing");
}

#[tokio::test]
async fn a_refused_json_mode_gets_exactly_one_fallback_with_its_own_retries() {
    let provider = Provider::start(vec![refusing_json_mode(), ok()]).await;
    let (result, dispatched) = send(&transport(&provider.endpoint()), None, None).await;
    assert_eq!(result.unwrap().output, parsed());
    assert_eq!(dispatched, 2);
    let seen = provider.seen();
    let fallback: Value = serde_json::from_str(&seen[1].body).unwrap();
    assert!(fallback.get("response_format").is_none());
    let system = fallback["messages"][0]["content"].as_str().unwrap();
    assert!(system.ends_with(STRICT_JSON_INSTRUCTION));
    assert_eq!(seen[1].headers["authorization"], format!("Bearer {KEY}"));

    // The fallback chain retries a 429 of its own.
    let provider =
        Provider::start(vec![refusing_json_mode(), reply(429, b"{}".to_vec()), ok()]).await;
    let (result, dispatched) = send(&transport(&provider.endpoint()), None, None).await;
    assert!(result.is_ok());
    assert_eq!(dispatched, 3);

    // A second refusal ends the call: never a third body.
    let provider = Provider::start(vec![refusing_json_mode(), refusing_json_mode(), ok()]).await;
    let (result, dispatched) = send(&transport(&provider.endpoint()), None, None).await;
    assert_eq!(
        unavailable(&result.unwrap_err()),
        &Unavailable::ResponseFormatUnsupported
    );
    assert_eq!((dispatched, provider.seen().len()), (2, 2));
}

#[tokio::test]
async fn an_attempt_times_out_and_is_not_retried() {
    let never = Arc::new(Notify::new());
    let provider = Provider::start(vec![Answer::Held(never, Box::new(ok())), ok()]).await;
    let started = std::time::Instant::now();
    let (result, dispatched) = send(&transport(&provider.endpoint()), Some(200), None).await;
    assert_eq!(
        unavailable(&result.unwrap_err()),
        &Unavailable::Timeout { timeout_ms: 200 }
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!((dispatched, provider.seen().len()), (1, 1));
}

#[tokio::test]
async fn a_reply_over_one_mebibyte_is_dropped() {
    let big = completion(&json!({ "items": [], "leftover": "x".repeat(MAX_RESPONSE_BYTES) }));
    assert!(big.len() > MAX_RESPONSE_BYTES);
    // Announced by its length, or only found while reading.
    for answer in [reply(200, big.clone()), Answer::Unsized(big)] {
        let provider = Provider::start(vec![answer, ok()]).await;
        let (result, dispatched) = send(&transport(&provider.endpoint()), None, None).await;
        match unavailable(&result.unwrap_err()) {
            Unavailable::Provider { message, retryable } => {
                assert_eq!(message, "llm provider response too large");
                assert!(!retryable);
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(dispatched, 1);
    }
    // Just under the cap is read.
    let mut fits = completion(&parsed());
    fits.resize(MAX_RESPONSE_BYTES, b' ');
    let provider = Provider::start(vec![Answer::Unsized(fits)]).await;
    assert!(send(&transport(&provider.endpoint()), None, None)
        .await
        .0
        .is_ok());
}

#[tokio::test]
async fn the_callers_abort_stops_an_attempt_and_a_backoff_at_once() {
    let never = Arc::new(Notify::new());
    let provider = Provider::start(vec![Answer::Held(never, Box::new(ok()))]).await;
    let signal = ohmydate_llm::AbortSignal::new();
    let port = transport(&provider.endpoint());
    let call = send(&port, None, Some(&signal));
    tokio::pin!(call);
    tokio::select! {
        _ = &mut call => panic!("the held call ended"),
        () = provider.wait_for(1) => {}
    }
    signal.abort();
    let (result, dispatched) = tokio::time::timeout(Duration::from_secs(2), call)
        .await
        .expect("the abort stops the attempt");
    assert_eq!(unavailable(&result.unwrap_err()), &Unavailable::Aborted);
    assert_eq!(dispatched, 1);

    // During the wait before a retry.
    let provider = Provider::start(vec![reply(503, b"{}".to_vec()), ok()]).await;
    let slow = HttpLlm::new(
        transport::local_client(),
        &provider.endpoint(),
        MODEL,
        None,
        REFERENCE_DEEPSEEK_PRICING,
        ApiKey::parse(KEY).unwrap(),
        None,
        Arc::new(TokioTimer::new()),
        TransportOptions {
            retry_base_ms: 60_000,
            ..options()
        },
    );
    let signal = ohmydate_llm::AbortSignal::new();
    let call = send(&slow, None, Some(&signal));
    tokio::pin!(call);
    tokio::select! {
        _ = &mut call => panic!("the call ended before its retry"),
        () = provider.wait_for(1) => {}
    }
    signal.abort();
    let (result, _) = tokio::time::timeout(Duration::from_secs(2), call)
        .await
        .unwrap();
    assert_eq!(unavailable(&result.unwrap_err()), &Unavailable::Aborted);
    assert_eq!(provider.seen().len(), 1, "no retry after the abort");
}

// ---- the gate over the store -----------------------------------------------

type Shared = Arc<Mutex<crate::storage::Store>>;

pub(crate) struct Fixture {
    pub(crate) directory: tempfile::TempDir,
    pub(crate) store: Shared,
    pub(crate) assistant: Assistant,
    pub(crate) registry: Registry,
    /// The planner clock, at `TestClock::START_MS` until a test moves it.
    pub(crate) clock: Arc<crate::storage::planner::TestClock>,
}

/// A planner store with both extensions on, the DeepSeek address and a
/// model saved. `local` redirects the transport to a fake provider; the
/// address, its origin (the key's account) and its host (the consent's
/// provider) stay DeepSeek's.
pub(crate) fn fixture(local: Option<Endpoint>) -> Fixture {
    let (directory, store, clock) = temp_planner_store();
    store.set_enabled(extensions::PLANNER, true).unwrap();
    store.set_enabled(extensions::ASSISTANT, true).unwrap();
    let registry = Registry::new(
        crate::archive::sync::Controller::new(),
        crate::studium::controller::Controller::new(),
        Default::default(),
    );
    let assistant = Assistant::for_tests(registry.assistant_runs().clone(), local, options());
    let store = Arc::new(Mutex::new(store));
    Fixture {
        directory,
        store,
        assistant,
        registry,
        clock,
    }
}

pub(crate) fn settings_input(base_url: &str, model: &str) -> AssistantSettingsInput {
    AssistantSettingsInput {
        base_url: base_url.into(),
        model: model.into(),
        input_usd_per_m: 0.15,
        output_usd_per_m: 0.6,
        cached_input_usd_per_m: 0.003,
        reasoning_effort: None,
    }
}

impl Fixture {
    /// Model, key and consent for the saved address: AI is ready.
    pub(crate) async fn ready(&self) {
        commands::save_settings(
            &self.assistant,
            &self.store,
            &settings_input("https://api.deepseek.com", MODEL),
        )
        .await
        .unwrap();
        commands::save_key(&self.assistant, &self.store, KEY)
            .await
            .unwrap();
        let status = commands::set_consent(&self.assistant, &self.store, true, "api.deepseek.com")
            .await
            .unwrap();
        assert!(status.ready, "{:?}", status.blocked);
    }

    pub(crate) fn spends(&self) -> Vec<ohmydate_store::spend::SpendRow> {
        self.store
            .lock()
            .unwrap()
            .planner_read(|unit| Ok(ohmydate_store::spend::list(unit.connection)?))
            .unwrap()
    }
}

fn structured(input: &Value) -> StructuredRequest<'_> {
    StructuredRequest::new("task_parse", "v1", "llm.task_parse.v1", input)
}

#[tokio::test]
async fn the_store_lock_is_free_while_a_call_waits_on_the_provider() {
    let gate = Arc::new(Notify::new());
    let provider = Provider::start(vec![Answer::Held(Arc::clone(&gate), Box::new(ok()))]).await;
    let fixture = fixture(Some(provider.endpoint()));
    fixture.ready().await;
    let connected = fixture.assistant.connect(&fixture.store).unwrap();
    assert_eq!(connected.provider, "api.deepseek.com");
    assert_eq!(connected.model, MODEL);
    let ticket = fixture.assistant.runs().register("run-1");
    let input = input();
    let request = StructuredRequest {
        owner_id: Some(&connected.owner_id),
        ..structured(&input)
    };
    let result = {
        let call = run_structured(
            &connected.port,
            request,
            fixture.assistant.run_options(&ticket, 60_000),
        );
        tokio::pin!(call);
        tokio::select! {
            _ = &mut call => panic!("the held call ended"),
            () = provider.wait_for(1) => {}
        }
        // The request is on the wire: the store is not locked, and other
        // commands read and write it.
        {
            let store = fixture.store.try_lock().expect("the store lock is free");
            assert!(store.enabled(extensions::PLANNER).unwrap());
        }
        let status = commands::status(&fixture.assistant, &fixture.store).unwrap();
        assert!(status.spend.day_usd > 0.0, "the reservation counts already");
        let open = fixture.spends();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].state, SpendState::Reserved);
        assert_eq!(open[0].purpose, "task_parse@v1");

        gate.notify_one();
        call.await.unwrap()
    };
    assert_eq!(result.output, parsed());
    assert_eq!(result.provider.as_deref(), Some("api.deepseek.com"));
    let settled = fixture.spends();
    assert_eq!(settled[0].state, SpendState::Settled);
    assert_eq!(settled[0].settle_reason, Some(SettleReason::Actual));
    // $0.00015 + $0.00006, rounded up to the micro-dollar.
    assert_eq!(settled[0].actual.unwrap().micros(), 210);
    assert_eq!(
        (settled[0].input_tokens, settled[0].output_tokens),
        (1_000, 100)
    );
    ticket.finish(RunOutcome::Completed);
    let spend = commands::spend(&fixture.store).unwrap();
    assert_eq!(spend.day_usd, 0.00021);
    assert_eq!((spend.daily_limit_usd, spend.monthly_limit_usd), (0.2, 5.0));
}

#[tokio::test]
async fn nothing_is_sent_until_every_condition_holds() {
    let provider = Provider::start(vec![ok(), ok(), ok()]).await;
    let fixture = fixture(Some(provider.endpoint()));
    let blocked = |fixture: &Fixture| fixture.assistant.connect(&fixture.store).unwrap_err();
    assert_eq!(
        blocked(&fixture),
        Manual::NoModel,
        "the model starts empty (D25)"
    );
    commands::save_settings(
        &fixture.assistant,
        &fixture.store,
        &settings_input("https://api.deepseek.com", MODEL),
    )
    .await
    .unwrap();
    assert_eq!(blocked(&fixture), Manual::NoKey);
    commands::save_key(&fixture.assistant, &fixture.store, KEY)
        .await
        .unwrap();
    assert_eq!(blocked(&fixture), Manual::NoConsent);
    commands::set_consent(
        &fixture.assistant,
        &fixture.store,
        false,
        "api.deepseek.com",
    )
    .await
    .unwrap();
    assert_eq!(
        blocked(&fixture),
        Manual::NoConsent,
        "a refusal is no consent"
    );
    commands::set_consent(&fixture.assistant, &fixture.store, true, "api.deepseek.com")
        .await
        .unwrap();
    assert!(fixture.assistant.connect(&fixture.store).is_ok());
    commands::save_budget(
        &fixture.assistant,
        &fixture.store,
        &AssistantBudgetInput {
            daily_usd: 0.0,
            monthly_usd: 5.0,
        },
    )
    .await
    .unwrap();
    assert_eq!(blocked(&fixture), Manual::BudgetOff);
    commands::save_budget(
        &fixture.assistant,
        &fixture.store,
        &AssistantBudgetInput {
            daily_usd: 1.0,
            monthly_usd: 5.0,
        },
    )
    .await
    .unwrap();
    let connected = fixture.assistant.connect(&fixture.store).unwrap();
    // Off after connecting: the gate finds the extension off at the attempt
    // and refuses before reserving or sending.
    fixture
        .registry
        .set(&fixture.store.lock().unwrap(), extensions::PLANNER, false)
        .unwrap();
    assert_eq!(blocked(&fixture), Manual::PlannerOff);
    let input = input();
    let error = run_structured(
        &connected.port,
        StructuredRequest {
            owner_id: Some(&connected.owner_id),
            ..structured(&input)
        },
        ohmydate_llm::RunOptions::new(fixture.assistant.timer()),
    )
    .await
    .unwrap_err();
    assert!(matches!(
        unavailable(&error),
        Unavailable::Provider {
            retryable: false,
            ..
        }
    ));
    fixture
        .store
        .lock()
        .unwrap()
        .set_enabled(extensions::PLANNER, true)
        .unwrap();
    fixture
        .registry
        .set(&fixture.store.lock().unwrap(), extensions::ASSISTANT, false)
        .unwrap();
    assert_eq!(blocked(&fixture), Manual::ExtensionOff);
    assert!(provider.seen().is_empty(), "nothing left the process");
    assert!(fixture.spends().is_empty(), "nothing was reserved");
}

/// 추론 강도: the saved effort goes on every request of the gated provider,
/// the JSON-mode body and its one fallback alike, where oh_my_date's adapter
/// puts it; 보내지 않음 leaves the request as it was.
#[tokio::test]
async fn a_picked_reasoning_effort_goes_on_every_request_and_none_sends_none() {
    let provider = Provider::start(vec![refusing_json_mode(), ok(), ok()]).await;
    let fixture = fixture(Some(provider.endpoint()));
    fixture.ready().await;
    let status = commands::save_settings(
        &fixture.assistant,
        &fixture.store,
        &AssistantSettingsInput {
            reasoning_effort: Some("medium".into()),
            ..settings_input("https://api.deepseek.com", MODEL)
        },
    )
    .await
    .unwrap();
    assert!(status.ready, "the same address keeps its key and consent");
    let input = input();
    for _ in 0..2 {
        let connected = fixture.assistant.connect(&fixture.store).unwrap();
        run_structured(
            &connected.port,
            StructuredRequest {
                owner_id: Some(&connected.owner_id),
                ..structured(&input)
            },
            ohmydate_llm::RunOptions::new(fixture.assistant.timer()),
        )
        .await
        .unwrap();
        // 보내지 않음 for the second call.
        commands::save_settings(
            &fixture.assistant,
            &fixture.store,
            &settings_input("https://api.deepseek.com", MODEL),
        )
        .await
        .unwrap();
    }
    let seen = provider.seen();
    assert_eq!(
        seen.len(),
        3,
        "a refused JSON mode, its fallback, then one plain call"
    );
    let bodies: Vec<Value> = seen
        .iter()
        .map(|request| serde_json::from_str(&request.body).unwrap())
        .collect();
    assert_eq!(bodies[0]["reasoning_effort"], "medium");
    assert_eq!(
        bodies[0]["response_format"],
        json!({ "type": "json_object" })
    );
    assert_eq!(bodies[1]["reasoning_effort"], "medium", "the fallback too");
    assert!(bodies[1].get("response_format").is_none());
    assert!(bodies[2].get("reasoning_effort").is_none());
    assert!(
        seen[0].body.contains(r#""messages":["#)
            && seen[0]
                .body
                .contains(r#"],"reasoning_effort":"medium","response_format":"#)
    );
    assert!(seen.iter().all(|request| !request.body.contains(KEY)));
}

/// OpenCode Go refuses a request without the reference's session header
/// (HTTP 400 `MissingSessionID`, seen on the real gateway, U29): an
/// `opencode.ai` address sends it on every attempt (the first, its retry and
/// the JSON-mode fallback), the same for one conversation and naming neither
/// the owner nor the conversation; another address never sends it.
#[tokio::test]
async fn an_opencode_address_sends_the_session_header_on_every_attempt() {
    const OPENCODE: &str = "https://opencode.ai/inference/go/openai/v1";
    let provider = Provider::start(vec![
        reply(503, br#"{"error":"busy"}"#.to_vec()),
        refusing_json_mode(),
        ok(),
        ok(),
        ok(),
    ])
    .await;
    let fixture = fixture(Some(provider.endpoint()));
    commands::save_settings(
        &fixture.assistant,
        &fixture.store,
        &AssistantSettingsInput {
            reasoning_effort: Some("medium".into()),
            ..settings_input(OPENCODE, "deepseek-v4.1-flash")
        },
    )
    .await
    .unwrap();
    commands::save_key(&fixture.assistant, &fixture.store, KEY)
        .await
        .unwrap();
    let status = commands::set_consent(&fixture.assistant, &fixture.store, true, "opencode.ai")
        .await
        .unwrap();
    assert!(status.ready, "{:?}", status.blocked);
    let input = input();
    // The third call names no conversation: there is nothing to name, so no header.
    for session in [Some("session-1"), Some("session-2"), None] {
        let connected = fixture.assistant.connect(&fixture.store).unwrap();
        run_structured(
            &connected.port,
            StructuredRequest {
                owner_id: Some(&connected.owner_id),
                session_key: session,
                ..structured(&input)
            },
            ohmydate_llm::RunOptions::new(fixture.assistant.timer()),
        )
        .await
        .unwrap();
    }
    let owner = fixture.assistant.connect(&fixture.store).unwrap().owner_id;
    let secret = fixture.assistant.session_secret();
    let expected = |session: &str| {
        ohmydate_llm::opencode_session_id(secret, Some(&owner), Some(session)).unwrap()
    };
    let seen = provider.seen();
    assert_eq!(
        seen.len(),
        5,
        "503, its retry refused JSON mode, the fallback, two more calls"
    );
    assert!(!seen[4].headers.contains_key("x-opencode-session"));
    let headers: Vec<String> = seen[..4]
        .iter()
        .map(|request| request.headers["x-opencode-session"].clone())
        .collect();
    assert_eq!(
        headers,
        [
            expected("session-1"),
            expected("session-1"),
            expected("session-1"),
            expected("session-2")
        ]
    );
    for header in &headers {
        assert_eq!(header.len(), 32);
        assert!(header
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')));
        assert!(!header.contains(&owner) && !header.contains("session") && !header.contains(KEY));
    }
    assert_ne!(headers[0], headers[3], "one header per conversation");
    assert!(seen
        .iter()
        .all(|request| request.headers["authorization"] == format!("Bearer {KEY}")));
}

#[tokio::test]
async fn turning_either_extension_off_cancels_the_runs_in_flight() {
    for extension in [extensions::ASSISTANT, extensions::PLANNER] {
        let never = Arc::new(Notify::new());
        let provider = Provider::start(vec![Answer::Held(never, Box::new(ok()))]).await;
        let fixture = fixture(Some(provider.endpoint()));
        fixture.ready().await;
        let connected = fixture.assistant.connect(&fixture.store).unwrap();
        let ticket = fixture.assistant.runs().register("session-1");
        let input = input();
        let error = {
            let call = run_structured(
                &connected.port,
                StructuredRequest {
                    owner_id: Some(&connected.owner_id),
                    ..structured(&input)
                },
                fixture.assistant.run_options(&ticket, 60_000),
            );
            tokio::pin!(call);
            tokio::select! {
                _ = &mut call => panic!("the held call ended"),
                () = provider.wait_for(1) => {}
            }
            fixture
                .registry
                .set(&fixture.store.lock().unwrap(), extension, false)
                .unwrap();
            tokio::time::timeout(Duration::from_secs(3), call)
                .await
                .expect("the run stops at once")
                .unwrap_err()
        };
        assert_eq!(unavailable(&error), &Unavailable::Aborted, "{extension}");
        assert_eq!(ticket.abort_cause(), Some(AbortCause::ExtensionOff));
        // The attempt may have been billed: it settles at its reservation.
        let spends = fixture.spends();
        assert_eq!(spends[0].state, SpendState::Settled);
        assert_eq!(
            spends[0].settle_reason,
            Some(SettleReason::ReservedFallback)
        );
        drop(ticket);
        assert!(fixture.assistant.runs().wait_idle(Duration::ZERO).await);
    }
}

// ---- keys, address and consent ---------------------------------------------

#[tokio::test]
async fn a_new_address_deletes_the_old_key_and_never_gets_it() {
    let fixture = fixture(None);
    fixture.ready().await;
    let keys = || fixture.assistant.keys().origins();
    assert_eq!(keys(), ["https://api.deepseek.com"]);
    let running = fixture.assistant.runs().register("session-1");

    // The same origin with another path keeps the key and the consent.
    let status = commands::save_settings(
        &fixture.assistant,
        &fixture.store,
        &settings_input("https://api.deepseek.com/v1/", MODEL),
    )
    .await
    .unwrap();
    assert_eq!(
        status.base_url.as_deref(),
        Some("https://api.deepseek.com/v1")
    );
    assert!(status.ready && status.key_saved);
    assert!(!running.signal().is_aborted());

    // Another origin: the old key is deleted first, runs stop, and the new
    // origin has neither a key nor a consent.
    let status = commands::save_settings(
        &fixture.assistant,
        &fixture.store,
        &settings_input("https://gateway.example/v1", MODEL),
    )
    .await
    .unwrap();
    assert!(keys().is_empty());
    assert!(running.signal().is_aborted());
    assert_eq!(running.abort_cause(), Some(AbortCause::SettingsChanged));
    assert_eq!(
        (status.host.as_deref(), status.key_saved, status.blocked),
        (Some("gateway.example"), false, Some("no_key"))
    );
    assert_eq!(
        fixture.assistant.connect(&fixture.store).unwrap_err(),
        Manual::NoKey
    );
    commands::save_key(&fixture.assistant, &fixture.store, "sk-test-gateway")
        .await
        .unwrap();
    assert_eq!(keys(), ["https://gateway.example"]);
    let status = commands::status(&fixture.assistant, &fixture.store).unwrap();
    assert_eq!(
        status.blocked,
        Some("no_consent"),
        "consent names the old host"
    );
    assert_eq!(status.consent.unwrap().host, "api.deepseek.com");

    // Clearing the address deletes its key too.
    let status = commands::save_settings(
        &fixture.assistant,
        &fixture.store,
        &settings_input("", MODEL),
    )
    .await
    .unwrap();
    assert!(keys().is_empty());
    assert_eq!(
        (status.base_url, status.blocked),
        (None, Some("no_address"))
    );
    assert_eq!(
        commands::save_key(&fixture.assistant, &fixture.store, KEY)
            .await
            .unwrap_err()
            .issues[0]
            .path,
        "base_url"
    );
}

#[tokio::test]
async fn consent_names_the_host_the_dialog_showed() {
    let fixture = fixture(None);
    fixture.ready().await;
    let error = commands::set_consent(&fixture.assistant, &fixture.store, true, "other.example")
        .await
        .unwrap_err();
    assert_eq!(error.code, "illegal_transition");
    let owner = fixture
        .store
        .lock()
        .unwrap()
        .planner_read(ohmydate_app::settings::owner)
        .unwrap();
    let consent = owner.llm.consent.unwrap();
    assert_eq!(
        (consent.granted, consent.provider.as_str()),
        (true, "api.deepseek.com")
    );
    let running = fixture.assistant.runs().register("session-1");
    let status = commands::set_consent(
        &fixture.assistant,
        &fixture.store,
        false,
        "api.deepseek.com",
    )
    .await
    .unwrap();
    assert_eq!(status.blocked, Some("no_consent"));
    assert!(!status.consent.unwrap().granted);
    assert_eq!(running.abort_cause(), Some(AbortCause::SettingsChanged));
}

#[tokio::test]
async fn settings_are_checked_normalized_and_never_echo_the_key() {
    let fixture = fixture(None);
    let status = commands::status(&fixture.assistant, &fixture.store).unwrap();
    assert_eq!(
        status.base_url.as_deref(),
        Some("https://api.deepseek.com"),
        "D25"
    );
    assert_eq!(status.model, "");
    assert_eq!(
        (
            status.prices.input_usd_per_m,
            status.prices.output_usd_per_m,
            status.prices.cached_input_usd_per_m
        ),
        (0.15, 0.6, 0.003)
    );
    assert!(status.key_storage && !status.key_saved);
    assert_eq!(status.consent, None);
    assert_eq!(
        (
            status.budget.daily_usd,
            status.budget.monthly_usd,
            status.budget.saved
        ),
        (0.2, 5.0, false)
    );
    assert_eq!(status.blocked, Some("no_model"));

    let bad = AssistantSettingsInput {
        base_url: "http://api.deepseek.com".into(),
        model: "m".repeat(201),
        input_usd_per_m: -1.0,
        output_usd_per_m: f64::NAN,
        cached_input_usd_per_m: 1_000.000_001,
        reasoning_effort: Some("max".into()),
    };
    let error = commands::save_settings(&fixture.assistant, &fixture.store, &bad)
        .await
        .unwrap_err();
    assert_eq!(error.code, "validation_failed");
    let paths: Vec<_> = error.issues.iter().map(|issue| issue.path).collect();
    assert_eq!(
        paths,
        [
            "base_url",
            "model",
            "input_usd_per_m",
            "output_usd_per_m",
            "cached_input_usd_per_m",
            "reasoning_effort"
        ]
    );
    let status = commands::save_settings(
        &fixture.assistant,
        &fixture.store,
        &AssistantSettingsInput {
            base_url: " HTTPS://Gateway.Example:8443/Inference/v1/ ".into(),
            model: "  deepseek-chat ".into(),
            input_usd_per_m: 0.27,
            output_usd_per_m: 1.1,
            cached_input_usd_per_m: 0.0,
            reasoning_effort: Some("medium".into()),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        (
            status.base_url.as_deref(),
            status.host.as_deref(),
            status.model.as_str()
        ),
        (
            Some("https://gateway.example:8443/Inference/v1"),
            Some("gateway.example"),
            "deepseek-chat"
        )
    );
    assert_eq!(status.prices.output_usd_per_m, 1.1);
    assert_eq!(status.reasoning_effort, Some("medium"));
    // Unset again (the screen's 보내지 않음), and a name the app does not
    // send refused before anything is saved.
    let mut unset = settings_input("https://gateway.example:8443/Inference/v1", "deepseek-chat");
    unset.input_usd_per_m = 0.27;
    unset.output_usd_per_m = 1.1;
    unset.cached_input_usd_per_m = 0.0;
    let status = commands::save_settings(&fixture.assistant, &fixture.store, &unset)
        .await
        .unwrap();
    assert_eq!(status.reasoning_effort, None);
    for name in ["", "Medium", "minimal", "max"] {
        let error = commands::save_settings(
            &fixture.assistant,
            &fixture.store,
            &AssistantSettingsInput {
                reasoning_effort: Some(name.into()),
                ..settings_input("https://api.deepseek.com", "other-model")
            },
        )
        .await
        .unwrap_err();
        let paths: Vec<_> = error.issues.iter().map(|issue| issue.path).collect();
        assert_eq!(paths, ["reasoning_effort"], "{name:?}");
        assert_eq!(
            error.issues[0].message,
            "추론 강도는 목록에 있는 값으로 골라 주세요."
        );
    }
    let status = commands::status(&fixture.assistant, &fixture.store).unwrap();
    assert_eq!(
        (status.model.as_str(), status.reasoning_effort),
        ("deepseek-chat", None)
    );
    // A payload from before the field reads as none.
    let old: AssistantSettingsInput = serde_json::from_value(json!({
        "base_url": "https://api.deepseek.com", "model": "m",
        "input_usd_per_m": 0.15, "output_usd_per_m": 0.6, "cached_input_usd_per_m": 0.003
    }))
    .unwrap();
    assert_eq!(old.reasoning_effort, None);

    for text in ["", "sk test", "키"] {
        let error = commands::save_key(&fixture.assistant, &fixture.store, text)
            .await
            .unwrap_err();
        assert_eq!(error.issues[0].path, "key");
    }
    let status = commands::save_key(&fixture.assistant, &fixture.store, KEY)
        .await
        .unwrap();
    assert!(status.key_saved);
    let answer = serde_json::to_string(&status).unwrap();
    assert!(!answer.contains(KEY), "no answer carries the key");
    // Nor the database file.
    let path = {
        let store = fixture.store.lock().unwrap();
        store.info().unwrap().path
    };
    let bytes = std::fs::read(&path).unwrap();
    assert!(!bytes
        .windows(KEY.len())
        .any(|window| window == KEY.as_bytes()));
}

#[tokio::test]
async fn changes_wait_for_the_extension_but_a_key_can_always_be_forgotten() {
    let fixture = fixture(None);
    fixture.ready().await;
    fixture
        .registry
        .set(&fixture.store.lock().unwrap(), extensions::ASSISTANT, false)
        .unwrap();
    let refused = [
        commands::save_settings(
            &fixture.assistant,
            &fixture.store,
            &settings_input("https://x.example", MODEL),
        )
        .await
        .unwrap_err(),
        commands::save_key(&fixture.assistant, &fixture.store, KEY)
            .await
            .unwrap_err(),
        commands::set_consent(&fixture.assistant, &fixture.store, true, "api.deepseek.com")
            .await
            .unwrap_err(),
        commands::save_budget(
            &fixture.assistant,
            &fixture.store,
            &AssistantBudgetInput {
                daily_usd: 1.0,
                monthly_usd: 2.0,
            },
        )
        .await
        .unwrap_err(),
    ];
    for error in refused {
        assert_eq!(
            (error.code, error.message.as_str()),
            ("forbidden", "AI 도우미 확장 기능이 꺼져 있습니다.")
        );
    }
    let status = commands::forget_key(&fixture.assistant, &fixture.store)
        .await
        .unwrap();
    assert!(!status.key_saved);
    assert!(fixture.assistant.keys().origins().is_empty());
    assert_eq!(status.blocked, Some("extension_off"));
}

#[tokio::test]
async fn a_budget_is_checked_and_saved_for_the_owner() {
    let fixture = fixture(None);
    for (daily, monthly, paths) in [
        (-0.01, 5.0, vec!["daily_usd"]),
        (1.0, f64::INFINITY, vec!["monthly_usd"]),
        (1_000.01, 2_000.0, vec!["daily_usd", "monthly_usd"]),
    ] {
        let error = commands::save_budget(
            &fixture.assistant,
            &fixture.store,
            &AssistantBudgetInput {
                daily_usd: daily,
                monthly_usd: monthly,
            },
        )
        .await
        .unwrap_err();
        assert_eq!(
            error
                .issues
                .iter()
                .map(|issue| issue.path)
                .collect::<Vec<_>>(),
            paths
        );
    }
    let status = commands::save_budget(
        &fixture.assistant,
        &fixture.store,
        &AssistantBudgetInput {
            daily_usd: 0.5,
            monthly_usd: 12.34,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        (
            status.budget.daily_usd,
            status.budget.monthly_usd,
            status.budget.saved
        ),
        (0.5, 12.34, true)
    );
    assert_eq!(
        (status.spend.daily_limit_usd, status.spend.monthly_limit_usd),
        (0.5, 12.34)
    );
    let owner = fixture
        .store
        .lock()
        .unwrap()
        .planner_read(ohmydate_app::settings::owner)
        .unwrap();
    let budget = owner.llm.budget.unwrap();
    assert_eq!(
        (budget.daily.micros(), budget.monthly.micros()),
        (500_000, 12_340_000)
    );
}

// ---- the ledger, the sweep and the retired key -----------------------------

/// The ledger contract runs with two owners; the app's file has one, so each
/// owner gets its own store here.
#[derive(Default)]
struct PerOwner {
    owners: Mutex<Vec<(String, tempfile::TempDir, StoreLedger)>>,
}

impl PerOwner {
    fn ledger(&self, owner: &str) -> usize {
        let mut owners = self.owners.lock().unwrap();
        if let Some(index) = owners.iter().position(|(id, ..)| id == owner) {
            return index;
        }
        let (directory, store, _clock) = temp_planner_store();
        owners.push((
            owner.to_owned(),
            directory,
            StoreLedger::new(Arc::new(Mutex::new(store))),
        ));
        owners.len() - 1
    }
}

impl ohmydate_llm::SpendLedger for PerOwner {
    fn reserve(
        &self,
        input: &ohmydate_llm::ReserveInput<'_>,
    ) -> Result<String, ohmydate_llm::LedgerError> {
        let index = self.ledger(input.owner_id);
        let owners = self.owners.lock().unwrap();
        owners[index]
            .2
            .reserve(input)
            .map(|id| format!("{index}:{id}"))
    }

    fn settle(
        &self,
        input: &ohmydate_llm::SettleInput<'_>,
    ) -> Result<ohmydate_llm::SpendTotals, ohmydate_llm::LedgerError> {
        let owners = self.owners.lock().unwrap();
        let Some((index, id)) = input.id.split_once(':') else {
            return Ok(ohmydate_llm::SpendTotals::default());
        };
        let Some((_, _, ledger)) = index
            .parse::<usize>()
            .ok()
            .and_then(|index| owners.get(index))
        else {
            return Ok(ohmydate_llm::SpendTotals::default());
        };
        ledger.settle(&ohmydate_llm::SettleInput { id, ..*input })
    }
}

#[test]
fn the_store_ledger_keeps_the_spend_ledger_contract() {
    check_spend_ledger(PerOwner::default).unwrap();
}

#[test]
fn opening_the_store_sweeps_what_a_previous_process_left() {
    let (directory, store, _clock) = temp_planner_store();
    let path = store.info().unwrap().path;
    let (run, reservation) = store
        .planner_write(|unit| {
            let run = ai_runs::start(
                unit,
                &RunStart {
                    purpose: "task_parse".into(),
                    prompt_id_version: "task_parse@v1".into(),
                    provider: "api.deepseek.com".into(),
                    redaction_report: BTreeMap::new(),
                    // This device's, as the reopening store's sweep names it.
                    device: crate::planner::model::DESKTOP_CLIENT.into(),
                    intake_session_id: None,
                },
            )?;
            let window = spend::window(unit)?;
            let reserved = spend::reserve(
                unit,
                &ReserveRequest {
                    purpose: "task_parse@v1",
                    agent_run_id: Some(&run.id),
                    estimate_micro_usd: 1_234,
                    daily_limit_micro_usd: 200_000,
                    monthly_limit_micro_usd: 5_000_000,
                    window,
                    stale_after_ms: 780_000,
                },
            )?;
            Ok((run.id, reserved))
        })
        .unwrap();
    assert!(matches!(reservation, spend::Reservation::Reserved(_)));
    drop(store);
    let reopened = crate::storage::Store::open_with_ports(
        std::path::Path::new(&path),
        PlannerPorts::pinned("Asia/Seoul").0,
    )
    .unwrap();
    let (swept, rows) = reopened
        .planner_read(|unit| {
            Ok((
                ohmydate_store::agents::get_run(unit.connection, &run)?.unwrap(),
                ohmydate_store::spend::list(unit.connection)?,
            ))
        })
        .unwrap();
    assert_eq!(swept.status, AgentRunStatus::Cancelled);
    assert_eq!(
        swept.cost.micros(),
        1_234,
        "the run costs what its row holds"
    );
    assert_eq!(rows[0].state, SpendState::Settled);
    assert_eq!(rows[0].settle_reason, Some(SettleReason::Recovered));
    assert_eq!(rows[0].actual.unwrap().micros(), 1_234);
    drop(directory);
}

/// Migration 033 deletes the retired remote engine's key, and an older
/// backup's restore runs 033 again: both name only the `.remote-ai` service,
/// and no restore or migration path touches the assistant's keys.
#[tokio::test]
async fn migration_thirty_three_and_restores_never_delete_the_assistants_key() {
    let intelligence = include_str!("../storage/intelligence.rs");
    assert!(intelligence.contains("\"io.github.eflat4617.ohmyrhythm.remote-ai\""));
    assert_ne!(
        keys::KEY_SERVICE,
        "io.github.eflat4617.ohmyrhythm.remote-ai"
    );
    for (name, source) in [
        ("storage/intelligence.rs", intelligence),
        ("storage/mod.rs", include_str!("../storage/mod.rs")),
        ("backup.rs", include_str!("../backup.rs")),
        ("backup/restore.rs", include_str!("../backup/restore.rs")),
    ] {
        assert!(!source.contains(".assistant\""), "{name}");
        assert!(!source.contains("assistant::keys"), "{name}");
        assert!(!source.contains("KeyVault"), "{name}");
    }

    // A key saved for an origin, then an older backup restored whose
    // retired engine used the same origin: its 033 deletes the retired item
    // of that origin, and the assistant's key is still there afterwards.
    let fixture = fixture(None);
    fixture.ready().await;
    let directory = tempfile::tempdir().unwrap();
    let restored = directory.path().join("rhythm.sqlite3");
    crate::storage::assistant::schema_thirty_two_with_remote_origin(
        &restored,
        "https://api.deepseek.com/v1",
    );
    let reopened =
        crate::storage::Store::open_with_ports(&restored, PlannerPorts::pinned("Asia/Seoul").0)
            .unwrap();
    assert_eq!(
        crate::storage::assistant::deleted_remote_keys(),
        ["https://api.deepseek.com"]
    );
    assert_eq!(
        fixture.assistant.keys().origins(),
        ["https://api.deepseek.com"]
    );
    reopened.set_enabled(extensions::PLANNER, true).unwrap();
    reopened.set_enabled(extensions::ASSISTANT, true).unwrap();
    *fixture.store.lock().unwrap() = reopened;
    let status = commands::status(&fixture.assistant, &fixture.store).unwrap();
    assert_eq!(status.base_url.as_deref(), Some("https://api.deepseek.com"));
    assert!(status.key_saved, "the restored address finds its key");
}
