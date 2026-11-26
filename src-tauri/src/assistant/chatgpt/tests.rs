//! ChatGPT 연결 against the fake OpenAI on 127.0.0.1 (`testing`): the whole
//! sign-in as the guide has it, a read through `/v1/responses`, the
//! refusals (state, nonce, signature, audience, issuer, expiry, a declined
//! consent, an incomplete registration, a refused code), refreshes one at a
//! time with rotating refresh tokens, 끊기's revocation, and a scan for every
//! token the fake issued: only the credential store holds one.
use std::sync::Arc;
use std::time::Duration;

use ohmydate_llm::{GatewayClassification, LlmPort, LlmRequest, Unavailable};
use serde_json::{json, Value};

use super::testing::{stream, FakeOpenai, Reply, EMAIL, MODELS};
use super::{commands, SignInError, PLAN_SCOPE, RESOURCE, SCOPE};
use crate::assistant::tests::{fixture, Fixture};
use crate::assistant::transport::TransportOptions;
use crate::planner::capture;
use crate::planner::model::PlannerCaptureInput;

/// A `task_parse@v1` answer with one to-do.
pub(crate) fn tasks() -> Value {
    json!({
        "items": [{
            "title": "보고서 내기",
            "dueDate": null,
            "dueTime": null,
            "dateWasGuessed": false,
            "meridiemWasGuessed": false
        }],
        "leftover": ""
    })
}

pub(crate) fn note(text: &str) -> PlannerCaptureInput {
    PlannerCaptureInput {
        text: text.into(),
        time_zone: Some("Asia/Seoul".into()),
    }
}

/// A store with both extensions on, its AI 도우미 pointed at `fake`.
async fn setup() -> (FakeOpenai, Fixture) {
    let fake = FakeOpenai::start().await;
    let mut fixture = fixture(None);
    fixture.assistant = std::mem::replace(
        &mut fixture.assistant,
        crate::assistant::Assistant::for_tests(
            crate::assistant::runs::Runs::new(),
            None,
            TransportOptions::default(),
        ),
    )
    .with_chatgpt(fake.chatgpt());
    (fake, fixture)
}

async fn sign_in(fake: &FakeOpenai, fixture: &Fixture) -> Result<bool, SignInError> {
    fixture
        .assistant
        .chatgpt()
        .sign_in(false, fake.browser())
        .await
}

/// Every needle in no file under `root` and nowhere in `text`.
fn assert_absent(tokens: &[String], root: &std::path::Path, text: &str) {
    assert!(!tokens.is_empty());
    for token in tokens {
        crate::device_sync::testing::assert_not_in_files(root, token);
        assert!(
            !text.contains(token.as_str()),
            "a token leaked into {text:.80}"
        );
    }
}

#[tokio::test]
async fn the_whole_sign_in_reads_a_note_and_keeps_tokens_in_the_credential_store_only() {
    let (fake, fixture) = setup().await;
    fake.answer_with(tasks());
    let status = commands::connect(&fixture.assistant, &fixture.store, false, fake.browser())
        .await
        .unwrap();
    assert_eq!(status.provider, "chatgpt");
    assert_eq!(status.host.as_deref(), Some("chatgpt"));
    assert_eq!(status.executor, "device");
    assert!(!status.account);
    // Outside an account it is this device's choice: no account row, no
    // record to send.
    {
        let store = fixture.store.lock().unwrap();
        assert_eq!(
            store.assistant_provider().unwrap(),
            crate::storage::assistant::Provider::Chatgpt
        );
        assert_eq!(
            store.server_ai_provider().unwrap(),
            crate::storage::assistant::Provider::ApiKey
        );
        let rows: i64 = store
            .planner_read(|unit| {
                Ok(unit
                    .connection
                    .query_row("SELECT count(*) FROM server_settings", [], |row| row.get(0))
                    .unwrap())
            })
            .unwrap();
        assert_eq!(rows, 0);
    }
    let chatgpt = &status.chatgpt;
    assert!(chatgpt.available && chatgpt.connected && chatgpt.plan_usage && !chatgpt.signing_in);
    assert_eq!(chatgpt.email.as_deref(), Some(EMAIL));
    // The first model the server lists, not the hidden one.
    assert_eq!(chatgpt.model.as_deref(), Some(MODELS[0]));
    assert_eq!(status.blocked, Some("no_consent"));

    // The authorization: dynamic registration with this app's name, this
    // host's id, a loopback callback, PKCE S256, fresh state and nonce.
    let opened = &fake.seen("/api/accounts/authorize")[0];
    assert_eq!(opened.method, "GET");
    let authorize = &opened.query;
    assert_eq!(authorize["client_id"], "dynamic_agent_client");
    assert_eq!(authorize["agent_name_hint"], "Rhythm");
    assert_eq!(authorize["scope"], SCOPE);
    assert_eq!(authorize["resource"], RESOURCE);
    assert_eq!(authorize["response_type"], "code");
    assert_eq!(authorize["code_challenge_method"], "S256");
    assert_eq!(authorize["code_challenge"].len(), 43);
    assert!(authorize["state"].len() >= 43 && authorize["nonce"].len() >= 43);
    assert_ne!(authorize["state"], authorize["nonce"]);
    let redirect = &authorize["redirect_uri"];
    assert!(redirect.starts_with("http://127.0.0.1:") && redirect.ends_with("/auth/callback"));
    assert!(!redirect.contains("localhost"));
    let host_id = authorize["ext_agent_host_id"].clone();
    assert!(host_id.starts_with("urn:uuid:"));
    assert!(!authorize.contains_key("id_token_hint") && !authorize.contains_key("login_hint"));
    assert_eq!(fake.callbacks(), [200]);
    // The exchange: the issued client id, the same callback and resource,
    // the verifier, no secret (the fake checks the verifier's challenge).
    let exchange = &fake.seen("/api/accounts/oauth/token")[0];
    assert_eq!(exchange.method, "POST");
    let token = &exchange.form;
    assert_eq!(token["grant_type"], "authorization_code");
    assert!(token["client_id"].starts_with("oaiapp_test_"));
    assert_eq!(&token["redirect_uri"], redirect);
    assert_eq!(token["resource"], RESOURCE);
    assert!(!token.contains_key("client_secret"));

    // Consent names `chatgpt`; then a 말로 적기 read goes through ChatGPT
    // here, with no account and no server.
    let status = crate::assistant::commands::set_consent(
        &fixture.assistant,
        &fixture.store,
        true,
        "chatgpt",
    )
    .await
    .unwrap();
    assert!(status.ready, "{:?}", status.blocked);
    let answer = capture::parse_tasks_routed(
        &fixture.assistant,
        &fixture.store,
        &note("금요일까지 보고서 내기"),
        "note-1",
    )
    .await
    .unwrap();
    let answer = serde_json::to_value(&answer).unwrap();
    assert_eq!(answer["drafts"][0]["title"], "보고서 내기");
    let calls = fake.seen("/v1/responses");
    assert_eq!(calls.len(), 1);
    let body: Value = serde_json::from_str(&calls[0].body).unwrap();
    assert_eq!(body["model"], MODELS[0]);
    assert_eq!(body["store"], false);
    assert_eq!(body["stream"], true);
    assert_eq!(body["text"]["format"]["type"], "json_object");
    assert!(body["instructions"].as_str().unwrap().len() > 100);
    let input = body["input"].as_array().unwrap();
    assert_eq!(input.len(), 1);
    assert_eq!(input[0]["role"], "user");
    for refused in [
        "max_output_tokens",
        "temperature",
        "top_p",
        "metadata",
        "user",
        "previous_response_id",
        "max_tokens",
        "messages",
    ] {
        assert!(body.get(refused).is_none(), "{refused}");
    }
    let bearer = calls[0].authorization.clone().unwrap();
    assert!(bearer.starts_with("Bearer at-"));
    // The spend: no cost, the tokens counted, provider `chatgpt`.
    let spends = fixture.spends();
    assert_eq!(spends.len(), 1);
    assert_eq!(spends[0].actual.map(|cost| cost.micros()), Some(0));
    assert_eq!(spends[0].input_tokens, 120);
    assert_eq!(spends[0].output_tokens, 30);
    let provider: String = {
        let store = fixture.store.lock().unwrap();
        store
            .planner_read(|unit| {
                Ok(unit
                    .connection
                    .query_row("SELECT provider FROM agent_run", [], |row| row.get(0))
                    .unwrap())
            })
            .unwrap()
    };
    assert_eq!(provider, "chatgpt");
    // 설정 › AI 도우미 shows ChatGPT's tokens beside a spend of nothing.
    let spend = crate::assistant::commands::spend(&fixture.store).unwrap();
    assert_eq!(spend.day_usd, 0.0);
    assert_eq!(
        (spend.chatgpt_day_tokens, spend.chatgpt_month_tokens),
        (150, 150)
    );

    // Every token is in the credential store and nowhere else: not the
    // profile, not a backup, not the status.
    let root = fixture.directory.path().to_path_buf();
    let backup = root.join("scan-backup.sqlite3");
    fixture.store.lock().unwrap().backup_to(&backup).unwrap();
    let status = crate::assistant::commands::status(&fixture.assistant, &fixture.store).unwrap();
    let shown = serde_json::to_string(&status).unwrap();
    assert_absent(&fake.tokens(), &root, &shown);
    let kept: String = fixture
        .assistant
        .chatgpt()
        .vault()
        .items()
        .into_iter()
        .map(|(_, value)| value)
        .collect();
    assert!(fake
        .tokens()
        .iter()
        .any(|token| kept.contains(token.as_str())));
    assert!(
        !shown.contains(&host_id),
        "the host id stays out of answers"
    );
}

#[tokio::test]
async fn a_second_sign_in_reuses_the_issued_client_and_host_and_sign_out_revokes() {
    let (fake, fixture) = setup().await;
    assert!(sign_in(&fake, &fixture).await.unwrap());
    let first = fake.seen("/api/accounts/authorize")[0].query.clone();
    let issued = fake.seen("/api/accounts/oauth/token")[0].form["client_id"].clone();
    let refresh = fake.current_refresh().unwrap();

    let out = commands::disconnect(&fixture.assistant, &fixture.store)
        .await
        .unwrap();
    assert!(out.revoked);
    assert!(!out.status.chatgpt.connected);
    assert_eq!(out.status.chatgpt.email.as_deref(), Some(EMAIL), "kept");
    let revoke = &fake.seen("/api/accounts/oauth/revoke")[0].form;
    assert_eq!(revoke["token"], refresh);
    assert_eq!(fake.revoked(), std::slice::from_ref(&refresh));
    assert_eq!(revoke["token_type_hint"], "refresh_token");
    assert_eq!(revoke["client_id"], issued);
    // Signed out: no token is kept any more.
    let kept: String = fixture
        .assistant
        .chatgpt()
        .vault()
        .items()
        .into_iter()
        .map(|(_, value)| value)
        .collect();
    for token in fake.tokens() {
        assert!(!kept.contains(token.as_str()));
    }

    assert!(sign_in(&fake, &fixture).await.unwrap());
    let again = fake.seen("/api/accounts/authorize")[1].query.clone();
    assert_eq!(again["client_id"], issued);
    assert!(!again.contains_key("agent_name_hint"));
    assert_eq!(again["ext_agent_host_id"], first["ext_agent_host_id"]);
    assert_eq!(again["login_hint"], EMAIL);
    assert!(
        !again.contains_key("id_token_hint"),
        "none after signing out"
    );
    assert!(!again.contains_key("prompt"));
    assert_ne!(again["state"], first["state"]);
    assert_ne!(again["code_challenge"], first["code_challenge"]);
    let exchanged = &fake.seen("/api/accounts/oauth/token")[1].form;
    assert_eq!(exchanged["client_id"], issued);
    // While signed in, another account must wait for 끊기.
    assert_eq!(
        fixture
            .assistant
            .chatgpt()
            .sign_in(true, fake.browser())
            .await,
        Err(SignInError::Refused)
    );
}

#[tokio::test]
async fn a_wrong_state_waits_on_and_wrong_tokens_or_answers_are_refused_keeping_nothing() {
    // A callback with another state is answered 400 and the sign-in keeps
    // waiting: no code is exchanged.
    let (fake, fixture) = setup().await;
    fake.behave(|behavior| behavior.wrong_state = true);
    let chatgpt = Arc::clone(fixture.assistant.chatgpt());
    let attempt = tokio::spawn({
        let chatgpt = Arc::clone(&chatgpt);
        let browser = fake.browser();
        async move { chatgpt.sign_in(false, browser).await }
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while fake.callbacks().is_empty() {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(fake.callbacks(), [400]);
    assert!(chatgpt.state().signing_in);
    commands::cancel(&fixture.assistant);
    assert_eq!(attempt.await.unwrap(), Err(SignInError::Cancelled));
    assert!(fake.seen("/api/accounts/oauth/token").is_empty());
    assert!(!chatgpt.state().connected && !chatgpt.state().signing_in);

    type Change = fn(&mut super::testing::Behavior);
    let cases: [(&str, Change, SignInError); 8] = [
        (
            "nonce",
            |b| b.nonce = Some("another".into()),
            SignInError::Refused,
        ),
        (
            "signature",
            |b| b.corrupt_signature = true,
            SignInError::Refused,
        ),
        (
            "audience",
            |b| b.audience = Some("oaiapp_other".into()),
            SignInError::Refused,
        ),
        (
            "issuer",
            |b| b.issuer = Some("https://evil.example".into()),
            SignInError::Refused,
        ),
        ("expired", |b| b.id_lifetime_s = -60, SignInError::Refused),
        ("declined", |b| b.deny = true, SignInError::Denied),
        (
            "no client id",
            |b| b.omit_client_id = true,
            SignInError::Refused,
        ),
        (
            "refused code",
            |b| b.invalid_grant = true,
            SignInError::Again,
        ),
    ];
    for (case, change, expected) in cases {
        let (fake, fixture) = setup().await;
        fake.behave(change);
        assert_eq!(sign_in(&fake, &fixture).await, Err(expected), "{case}");
        let chatgpt = fixture.assistant.chatgpt();
        assert!(!chatgpt.state().connected, "{case}");
        // Only the host id is kept.
        let items = chatgpt.vault().items();
        assert_eq!(items.len(), 1, "{case}");
        assert_eq!(items[0].0, "host", "{case}");
    }
}

#[tokio::test]
async fn without_the_plan_permission_it_stays_manual_and_asks_consent_again() {
    let (fake, fixture) = setup().await;
    fake.behave(|behavior| behavior.plan_usage = false);
    assert!(!sign_in(&fake, &fixture).await.unwrap());
    let state = fixture.assistant.chatgpt().state();
    assert!(state.connected && !state.plan_usage);
    assert!(fake.seen("/v1/models").is_empty(), "no inference path");
    crate::assistant::commands::save_budget(
        &fixture.assistant,
        &fixture.store,
        &crate::planner::plan_tests::from(json!({ "daily_usd": 1.0, "monthly_usd": 1.0 })),
    )
    .await
    .unwrap();
    commands::save_provider(&fixture.assistant, &fixture.store, "chatgpt")
        .await
        .unwrap();
    let status = crate::assistant::commands::status(&fixture.assistant, &fixture.store).unwrap();
    assert_eq!(status.blocked, Some("chatgpt_plan_off"));
    // Pressing it again asks for consent with the saved client.
    fake.behave(|behavior| behavior.plan_usage = true);
    assert!(sign_in(&fake, &fixture).await.unwrap());
    let again = &fake.seen("/api/accounts/authorize")[1].query;
    assert_eq!(again["prompt"], "consent");
    assert!(again.contains_key("id_token_hint"));
    assert!(again["scope"].contains(PLAN_SCOPE));
}

#[tokio::test]
async fn refreshes_run_one_at_a_time_and_a_dropped_waiter_keeps_the_new_token() {
    let (fake, fixture) = setup().await;
    // An access token that is already due for a refresh.
    fake.behave(|behavior| behavior.expires_in = 60);
    assert!(sign_in(&fake, &fixture).await.unwrap());
    let refreshes_after_sign_in = fake.refreshes().0;
    fake.behave(|behavior| behavior.refresh_delay = Duration::from_millis(300));
    let chatgpt = Arc::clone(fixture.assistant.chatgpt());
    let calls: Vec<_> = (0..6)
        .map(|_| {
            let chatgpt = Arc::clone(&chatgpt);
            tokio::spawn(async move { chatgpt.access().await })
        })
        .collect();
    let mut tokens = Vec::new();
    for call in calls {
        tokens.push(call.await.unwrap().unwrap().to_string());
    }
    // Five of six waited for the first one's refresh (the new token is due
    // again at once, so each later caller in line refreshes in turn): never
    // two at a time, never a refresh token twice.
    let (refreshes, reused) = fake.refreshes();
    assert_eq!(reused, 0);
    assert!(refreshes - refreshes_after_sign_in >= 1);
    assert!(tokens.iter().all(|token| token.starts_with("at-")));

    // Last-minute tokens with a refresh the caller stops waiting for: the
    // refresh still finishes and its replacement is what is kept.
    fake.behave(|behavior| behavior.expires_in = 3_600);
    let waited = tokio::time::timeout(Duration::from_millis(50), chatgpt.access()).await;
    assert!(waited.is_err(), "the caller gave up");
    tokio::time::sleep(Duration::from_millis(600)).await;
    let current = fake.current_refresh().unwrap();
    let kept: String = chatgpt
        .vault()
        .items()
        .into_iter()
        .map(|(_, value)| value)
        .collect();
    assert!(kept.contains(current.as_str()), "the rotated token is kept");
    // Now fresh: no further refresh.
    let before = fake.refreshes().0;
    chatgpt.access().await.unwrap();
    assert_eq!(fake.refreshes(), (before, 0));
}

#[tokio::test]
async fn an_unusable_refresh_token_signs_out_and_a_passing_failure_does_not() {
    let (fake, fixture) = setup().await;
    fake.behave(|behavior| behavior.expires_in = 60);
    assert!(sign_in(&fake, &fixture).await.unwrap());
    let chatgpt = Arc::clone(fixture.assistant.chatgpt());
    fake.behave(|behavior| behavior.refresh_error = Some("refresh_token_expired".into()));
    assert_eq!(
        chatgpt.access().await.map(|_| ()),
        Err(super::AccessError::NotConnected)
    );
    let state = chatgpt.state();
    assert!(
        !state.connected && state.email.is_some(),
        "the registration stays"
    );
    let status = commands::models(&fixture.assistant, &fixture.store)
        .await
        .unwrap_err();
    assert_eq!(status.code, "unauthenticated");
}

fn request(input: &Value) -> LlmRequest<'_> {
    LlmRequest::new("task_parse", "v1", "llm.task_parse.v1", input)
}

fn class(error: &ohmydate_llm::LlmError) -> Option<(u16, GatewayClassification)> {
    match error.unavailable_kind() {
        Some(Unavailable::Gateway {
            status,
            classification,
            ..
        }) => Some((*status, *classification)),
        _ => None,
    }
}

#[tokio::test]
async fn the_stream_is_read_to_completed_and_failures_are_not_completions() {
    let (fake, fixture) = setup().await;
    assert!(sign_in(&fake, &fixture).await.unwrap());
    let options = TransportOptions {
        attempt_timeout_ms: 10_000,
        retry_base_ms: 1,
        ..TransportOptions::default()
    };
    let port = super::responses::ChatgptLlm::new(
        Arc::clone(fixture.assistant.chatgpt()),
        MODELS[1],
        Arc::new(crate::assistant::gate::TokioTimer::new()),
        options,
    );
    let input = json!({ "text": "보고서", "timeZone": "Asia/Seoul", "today": "2026-11-26" });
    // Deltas through `response.completed`, with the tokens and no cost.
    fake.reply(stream(&tasks()));
    let answer = port.complete(request(&input)).await.unwrap();
    assert_eq!(answer.output, tasks());
    assert_eq!(answer.usage.cost_usd, Some(0.0));
    assert_eq!(answer.usage.cached_input_tokens, Some(20));
    assert_eq!(answer.provider.as_deref(), Some("chatgpt"));
    // No delta: the completed response's message text.
    fake.reply(Reply::Stream(vec![json!({
        "type": "response.completed",
        "response": { "output": [{ "type": "message", "content": [
            { "type": "output_text", "text": tasks().to_string() }
        ] }], "usage": { "input_tokens": 1, "output_tokens": 1 } }
    })]));
    assert_eq!(
        port.complete(request(&input)).await.unwrap().output,
        tasks()
    );
    // A stream that ends early, an incomplete or failed response: errors.
    for events in [
        vec![json!({ "type": "response.output_text.delta", "delta": "{\"items\"" })],
        vec![json!({ "type": "response.incomplete", "response": {} })],
        vec![
            json!({ "type": "response.failed", "response": { "error": { "code": "server_error" } } }),
        ],
        vec![json!({ "type": "error", "code": "x" })],
    ] {
        let before = fake.seen("/v1/responses").len();
        fake.reply(Reply::Stream(events));
        assert!(port.complete(request(&input)).await.is_err());
        assert_eq!(fake.seen("/v1/responses").len(), before + 1, "not retried");
    }
    // A usage limit pauses (no retry), mid-stream or before it.
    for reply in [
        Reply::Stream(vec![
            json!({ "type": "response.failed", "response": { "error": {
            "code": "subscription_sharing_usage_limit_exceeded" } } }),
        ]),
        Reply::Refused(
            429,
            json!({ "error": { "code": "subscription_sharing_usage_limit_exceeded" } }),
        ),
    ] {
        let before = fake.seen("/v1/responses").len();
        fake.reply(reply);
        let error = port.complete(request(&input)).await.unwrap_err();
        assert_eq!(
            class(&error),
            Some((429, GatewayClassification::RateLimited))
        );
        assert_eq!(fake.seen("/v1/responses").len(), before + 1);
    }
    // A 503 is retried twice.
    let before = fake.seen("/v1/responses").len();
    for _ in 0..3 {
        fake.reply(Reply::Refused(503, json!({ "detail": "unavailable" })));
    }
    let error = port.complete(request(&input)).await.unwrap_err();
    assert_eq!(class(&error), Some((503, GatewayClassification::Server)));
    assert_eq!(fake.seen("/v1/responses").len(), before + 3);
    // JSON mode refused as an unsupported capability: one fallback without
    // it, with the strict-JSON instruction.
    fake.reply(Reply::Refused(
        400,
        json!({ "error": { "code": "subscription_sharing_unsupported_capability", "param": "text.format" } }),
    ));
    fake.reply(stream(&tasks()));
    assert_eq!(
        port.complete(request(&input)).await.unwrap().output,
        tasks()
    );
    let calls = fake.seen("/v1/responses");
    let first: Value = serde_json::from_str(&calls[calls.len() - 2].body).unwrap();
    let fallback: Value = serde_json::from_str(&calls[calls.len() - 1].body).unwrap();
    assert!(first.get("text").is_some() && fallback.get("text").is_none());
    assert!(fallback["instructions"]
        .as_str()
        .unwrap()
        .ends_with(ohmydate_llm::STRICT_JSON_INSTRUCTION));
    // No call ever names a system item.
    for call in fake.seen("/v1/responses") {
        assert!(!call.body.contains("\"role\":\"system\""));
    }
}

#[tokio::test]
async fn sign_out_unconfirmed_still_clears_and_says_so() {
    let (fake, fixture) = setup().await;
    assert!(sign_in(&fake, &fixture).await.unwrap());
    fake.behave(|behavior| behavior.revoke_status = 503);
    let out = commands::disconnect(&fixture.assistant, &fixture.store)
        .await
        .unwrap();
    assert!(!out.revoked);
    assert!(!out.status.chatgpt.connected);
    assert_eq!(fake.seen("/api/accounts/oauth/revoke").len(), 3, "retried");
}

#[tokio::test]
async fn the_provider_and_model_are_checked_and_changes_wait_for_the_extension() {
    let (fake, fixture) = setup().await;
    assert!(sign_in(&fake, &fixture).await.unwrap());
    let refused = commands::save_provider(&fixture.assistant, &fixture.store, "openai")
        .await
        .unwrap_err();
    assert_eq!(refused.issues[0].path, "provider");
    let models = commands::models(&fixture.assistant, &fixture.store)
        .await
        .unwrap();
    assert_eq!(
        models
            .iter()
            .map(|model| model.slug.as_str())
            .collect::<Vec<_>>(),
        MODELS
    );
    let status = commands::select_model(&fixture.assistant, &fixture.store, MODELS[1])
        .await
        .unwrap();
    assert_eq!(status.chatgpt.model.as_deref(), Some(MODELS[1]));
    assert!(
        commands::select_model(&fixture.assistant, &fixture.store, "bad model")
            .await
            .is_err()
    );
    fixture
        .store
        .lock()
        .unwrap()
        .set_enabled(crate::extensions::ASSISTANT, false)
        .unwrap();
    for refused in [
        commands::connect(&fixture.assistant, &fixture.store, false, fake.browser())
            .await
            .unwrap_err(),
        commands::models(&fixture.assistant, &fixture.store)
            .await
            .unwrap_err(),
        commands::save_provider(&fixture.assistant, &fixture.store, "api_key")
            .await
            .unwrap_err(),
    ] {
        assert_eq!(refused.code, "forbidden");
    }
    // 끊기 works while the extension is off.
    assert!(
        commands::disconnect(&fixture.assistant, &fixture.store)
            .await
            .unwrap()
            .revoked
    );
}
