//! End-to-end tests of the HTTP surface, driven through `handle` without a
//! socket. The black-box parity harness (`tests-core/`) repeats the contract
//! checks against the real binary; these tests pin the behaviour close to
//! the code and run with `cargo test`.

// Test code: a failed unwrap is a failed test.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use axum::body::Body;
use axum::http::{HeaderMap, Request};
use ohmydate_app::{App, OwnerDefaults};
use ohmydate_domain::UuidV7Generator;
use ohmydate_server::security::Guard;
use ohmydate_server::{ServerState, handle};
use ohmydate_store::Store;
use ohmydate_store::system::{OsRandom, SystemClock};
use serde_json::{Value, json};

const TOKEN: &str = "5f3c9a1e5f3c9a1e5f3c9a1e5f3c9a1e5f3c9a1e5f3c9a1e5f3c9a1e5f3c9a1e";
const HOST: &str = "127.0.0.1:4310";
const UNKNOWN_ID: &str = "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55";

struct TestServer {
    state: Arc<ServerState>,
    /// The application behind `state`, for the few tests that prepare data
    /// no request can create.
    app: Arc<App>,
    directory: PathBuf,
    keys: AtomicU32,
}

struct Answer {
    status: u16,
    headers: HeaderMap,
    body: Value,
}

impl Answer {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }

    fn code(&self) -> &str {
        self.body["code"].as_str().unwrap_or("")
    }
}

impl TestServer {
    fn new() -> Self {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        captured_logs();
        let directory = std::env::temp_dir().join(format!(
            "ohmydate-server-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&directory).unwrap();
        Self::open(directory)
    }

    /// Closes the data file and serves it again, as an app restart does.
    fn reopen(mut self) -> Self {
        let directory = std::mem::take(&mut self.directory);
        // Dropping the old server closes its connection; with an empty path
        // its `Drop` removes nothing.
        drop(self);
        Self::open(directory)
    }

    fn open(directory: PathBuf) -> Self {
        let store = Store::open(&directory.join("ohmydate.db")).unwrap();
        let app = App::open(
            store,
            Arc::new(SystemClock),
            Arc::new(UuidV7Generator::new(SystemClock, OsRandom)),
            &OwnerDefaults {
                email: "owner@ohmydate.local".into(),
                time_zone: "Asia/Seoul".into(),
                locale: "ko-KR".into(),
            },
        )
        .unwrap();
        let guard = Guard::new(TOKEN.to_owned(), 4310, &[]);
        let app = Arc::new(app);
        Self {
            state: Arc::new(ServerState::new(app.clone(), guard)),
            app,
            directory,
            keys: AtomicU32::new(0),
        }
    }

    /// A fresh `Idempotency-Key`.
    fn key(&self) -> String {
        format!(
            "0193a8f2-6c1e-4b41-9a2e-{:012x}",
            self.keys.fetch_add(1, Ordering::SeqCst)
        )
    }

    async fn send(&self, request: Request<Body>) -> Answer {
        let response = handle(&self.state, request).await;
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        Answer {
            status,
            headers,
            body,
        }
    }

    /// An authenticated request; `headers` are added on top.
    async fn call(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Answer {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header("host", HOST)
            .header("authorization", format!("Bearer {TOKEN}"));
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let request = match body {
            Some(body) => builder
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
            None => builder.body(Body::empty()).unwrap(),
        };
        self.send(request).await
    }

    async fn get(&self, path: &str) -> Answer {
        self.call("GET", path, &[], None).await
    }

    async fn create_task(&self, body: Value) -> Answer {
        self.call(
            "POST",
            "/api/v1/tasks",
            &[("idempotency-key", &self.key())],
            Some(body),
        )
        .await
    }

    async fn mutate(&self, method: &str, path: &str, version: u32, body: Option<Value>) -> Answer {
        let if_match = format!("W/\"{version}\"");
        self.call(
            method,
            path,
            &[("if-match", &if_match), ("idempotency-key", &self.key())],
            body,
        )
        .await
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if !self.directory.as_os_str().is_empty() {
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }
}

fn assert_problem(answer: &Answer, status: u16, code: &str) {
    assert_eq!(
        (answer.status, answer.code()),
        (status, code),
        "{}",
        answer.body
    );
    assert!(
        answer
            .header("content-type")
            .unwrap()
            .starts_with("application/problem+json")
    );
    assert_eq!(answer.body["type"], "about:blank");
    assert_eq!(answer.body["status"], status);
    assert!(answer.body["title"].is_string());
    assert_eq!(answer.body["traceId"].as_str(), answer.header("x-trace-id"));
}

#[tokio::test]
async fn health_and_readiness_need_no_token() {
    let server = TestServer::new();
    for (path, expected) in [
        ("/healthz", json!({"status": "ok"})),
        (
            "/readyz",
            json!({"status": "ok", "checks": {"database": "ok"}}),
        ),
    ] {
        let request = Request::builder().uri(path).body(Body::empty()).unwrap();
        let answer = server.send(request).await;
        assert_eq!((answer.status, &answer.body), (200, &expected));
    }
    let post = Request::builder()
        .method("POST")
        .uri("/healthz")
        .header("host", HOST)
        .body(Body::empty())
        .unwrap();
    assert_problem(&server.send(post).await, 404, "not_found");
}

#[tokio::test]
async fn the_api_requires_the_launch_token_and_the_loopback_host() {
    let server = TestServer::new();
    let no_token = Request::builder()
        .uri("/api/v1/me")
        .header("host", HOST)
        .body(Body::empty())
        .unwrap();
    assert_problem(&server.send(no_token).await, 401, "unauthenticated");

    let wrong_token = Request::builder()
        .uri("/api/v1/tasks")
        .header("host", HOST)
        .header("authorization", "Bearer wrong")
        .body(Body::empty())
        .unwrap();
    assert_problem(&server.send(wrong_token).await, 401, "unauthenticated");

    let rebinding = Request::builder()
        .uri("/api/v1/me")
        .header("host", "attacker.example:4310")
        .header("authorization", format!("Bearer {TOKEN}"))
        .body(Body::empty())
        .unwrap();
    assert_problem(&server.send(rebinding).await, 403, "forbidden");

    let cross_origin = server
        .call(
            "POST",
            "/api/v1/projects",
            &[
                ("origin", "https://evil.example"),
                ("idempotency-key", &server.key()),
            ],
            Some(json!({"title": "x"})),
        )
        .await;
    assert_problem(&cross_origin, 403, "forbidden");
    assert_eq!(
        server.get("/api/v1/projects").await.body["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn boot_exchanges_the_token_for_a_cookie_that_authenticates() {
    let server = TestServer::new();
    let boot = Request::builder()
        .uri(format!("/__boot?token={TOKEN}"))
        .header("host", HOST)
        .body(Body::empty())
        .unwrap();
    let answer = server.send(boot).await;
    assert_eq!(answer.status, 303);
    assert_eq!(answer.header("location"), Some("/"));
    let cookie = answer
        .header("set-cookie")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();

    let with_cookie = Request::builder()
        .uri("/api/v1/me")
        .header("host", HOST)
        .header("cookie", &cookie)
        .body(Body::empty())
        .unwrap();
    assert_eq!(server.send(with_cookie).await.status, 200);

    let wrong = Request::builder()
        .uri("/__boot?token=nope")
        .header("host", HOST)
        .body(Body::empty())
        .unwrap();
    let refused = server.send(wrong).await;
    assert_problem(&refused, 401, "unauthenticated");
    assert!(refused.header("set-cookie").is_none());
}

#[tokio::test]
async fn unknown_routes_and_unported_operations_are_distinguished() {
    let server = TestServer::new();
    assert_problem(
        &server.get("/api/v1/does-not-exist").await,
        404,
        "not_found",
    );
    assert_problem(&server.get("/somewhere-else").await, 404, "not_found");
    assert_problem(&server.get("/api/v1x/me").await, 404, "not_found");
    // A known path with a method the contract does not define is not a route.
    assert_problem(
        &server.call("PUT", "/api/v1/tasks", &[], None).await,
        404,
        "not_found",
    );

    // In the contract, but dropped for the desktop: no accounts, no Web Push.
    let login = server
        .call(
            "POST",
            "/api/v1/auth/login",
            &[],
            Some(json!({"email": "a@b.co", "password": "x"})),
        )
        .await;
    assert_problem(&login, 404, "not_found");
    assert_problem(
        &server.call("POST", "/api/v1/auth/logout", &[], None).await,
        404,
        "not_found",
    );

    // In the contract, not yet served by this build.
    let unported = server.get("/api/v1/today?date=2026-11-16").await;
    assert_eq!((unported.status, unported.code()), (501, "internal_error"));
    assert!(
        unported.body["detail"]
            .as_str()
            .unwrap()
            .contains("getToday")
    );
}

#[tokio::test]
async fn me_is_the_local_owner_with_a_conditional_etag() {
    let server = TestServer::new();
    let me = server.get("/api/v1/me").await;
    assert_eq!(me.status, 200);
    assert_eq!(me.body["email"], "owner@ohmydate.local");
    assert_eq!(me.body["timeZone"], "Asia/Seoul");
    assert_eq!(me.body["locale"], "ko-KR");
    assert_eq!(me.body["version"], 1);
    let etag = me.header("etag").unwrap().to_owned();
    assert_eq!(etag, format!("W/\"{}:1\"", me.body["id"].as_str().unwrap()));
    assert_eq!(me.header("cache-control"), Some("private, no-store"));

    let cached = server
        .call("GET", "/api/v1/me", &[("if-none-match", &etag)], None)
        .await;
    assert_eq!((cached.status, &cached.body), (304, &Value::Null));
    assert_eq!(cached.header("etag"), Some(etag.as_str()));
    let stale = server
        .call(
            "GET",
            "/api/v1/me",
            &[("if-none-match", "W/\"other\"")],
            None,
        )
        .await;
    assert_eq!(stale.status, 200);
}

#[tokio::test]
async fn settings_change_the_owner_and_every_change_is_a_new_version() {
    let server = TestServer::new();
    let path = "/api/v1/me/settings";
    let me = server.get("/api/v1/me").await;
    let id = me.body["id"].as_str().unwrap().to_owned();

    let moved = server
        .mutate(
            "PATCH",
            path,
            1,
            Some(json!({"timeZone": "Europe/Berlin", "locale": "de-DE"})),
        )
        .await;
    assert_eq!(moved.status, 200, "{}", moved.body);
    assert_eq!(moved.body["timeZone"], "Europe/Berlin");
    assert_eq!(moved.body["locale"], "de-DE");
    assert_eq!(moved.body["version"], 2);
    assert_eq!(moved.body["createdAt"], me.body["createdAt"]);
    // The answer is tagged with the version the next If-Match names.
    assert_eq!(moved.header("etag"), Some("W/\"2\""));
    assert!(moved.body.get("llm").is_none() && moved.body.get("llmProvider").is_none());

    // GET /me reads the same owner: nothing is cached across the change.
    let after = server.get("/api/v1/me").await;
    assert_eq!(after.body, moved.body);
    assert_eq!(after.header("etag"), Some(format!("W/\"{id}:2\"").as_str()));
    let old_tag = me.header("etag").unwrap();
    let revalidated = server
        .call("GET", "/api/v1/me", &[("if-none-match", old_tag)], None)
        .await;
    assert_eq!(revalidated.status, 200, "the old tag no longer matches");

    // Consent, then a budget, then a refusal: the reference's sequence.
    let granted = server
        .mutate(
            "PATCH",
            path,
            2,
            Some(json!({"llm": {"consent": {"granted": true}}})),
        )
        .await;
    assert_eq!(granted.status, 200, "{}", granted.body);
    let consent = &granted.body["llm"]["consent"];
    assert_eq!(consent["granted"], true);
    assert_eq!(consent["provider"], "deepseek");
    assert_eq!(consent["at"], granted.body["updatedAt"]);
    assert!(granted.body["llm"].get("budget").is_none());

    let budgeted = server
        .mutate(
            "PATCH",
            path,
            3,
            Some(json!({"llm": {"budget": {"dailyUsd": 1.5, "monthlyUsd": 20}}})),
        )
        .await;
    assert_eq!(
        budgeted.body["llm"]["budget"],
        json!({"dailyUsd": 1.5, "monthlyUsd": 20})
    );
    assert_eq!(budgeted.body["llm"]["consent"], *consent);

    let revoked = server
        .mutate(
            "PATCH",
            path,
            4,
            Some(json!({"llm": {"consent": {"granted": false}}})),
        )
        .await;
    assert_eq!(revoked.body["llm"]["consent"]["granted"], false);
    assert_eq!(
        revoked.body["llm"]["budget"],
        budgeted.body["llm"]["budget"]
    );
    assert_eq!(revoked.body["version"], 5);

    // An empty patch is accepted and is a version too (reference behaviour).
    let empty = server.mutate("PATCH", path, 5, Some(json!({}))).await;
    assert_eq!((empty.status, &empty.body["version"]), (200, &json!(6)));
    assert_eq!(empty.body["llm"], revoked.body["llm"]);
    assert_eq!(server.get("/api/v1/me").await.body, empty.body);
}

#[tokio::test]
async fn settings_are_refused_by_the_contract_the_version_and_the_amount_rule() {
    let server = TestServer::new();
    let path = "/api/v1/me/settings";
    let before = server.get("/api/v1/me").await.body;

    // The contract: a zone the tz database does not spell this way, a locale
    // outside 2..35 characters, fields that are not settings.
    for body in [
        json!({"timeZone": "Mars/Olympus_Mons"}),
        json!({"timeZone": "asia/seoul"}),
        json!({"timeZone": ""}),
        json!({"timeZone": 9}),
        json!({"locale": "k"}),
        json!({"locale": "x".repeat(36)}),
        json!({"email": "someone@example.com"}),
        json!({"llm": {"consent": {}}}),
        json!({"llm": {"consent": {"granted": "yes"}}}),
        json!({"llm": {"consent": {"granted": true, "provider": "other"}}}),
        json!({"llm": {"budget": {"dailyUsd": -0.01}}}),
        json!({"llm": {"budget": {"dailyUsd": "1"}}}),
        json!({"llm": {"budget": {"weeklyUsd": 1}}}),
        json!({"llm": {"provider": "other"}}),
    ] {
        let refused = server.mutate("PATCH", path, 1, Some(body.clone())).await;
        assert_problem(&refused, 400, "validation_failed");
        assert!(
            !refused.body["errors"].as_array().unwrap().is_empty(),
            "{body}"
        );
    }
    let no_body = server.mutate("PATCH", path, 1, None).await;
    assert_problem(&no_body, 400, "validation_failed");

    // The header table.
    let key = server.key();
    let body = Some(json!({"locale": "en-GB"}));
    let missing = server
        .call("PATCH", path, &[("idempotency-key", &key)], body.clone())
        .await;
    assert_problem(&missing, 428, "version_conflict");
    let stale = server.mutate("PATCH", path, 7, body.clone()).await;
    assert_problem(&stale, 412, "version_conflict");
    let no_key = server
        .call("PATCH", path, &[("if-match", "W/\"1\"")], body.clone())
        .await;
    assert_problem(&no_key, 400, "validation_failed");

    // The core's amount rule is a domain result: 422, stored for its key.
    let headers = [("if-match", "W/\"1\""), ("idempotency-key", key.as_str())];
    let huge = Some(json!({"locale": "en-GB", "llm": {"budget": {"dailyUsd": 1e300}}}));
    let refused = server.call("PATCH", path, &headers, huge.clone()).await;
    assert_problem(&refused, 422, "validation_failed");
    assert_eq!(
        refused.body["errors"],
        json!([{
            "path": "llm.budget.dailyUsd",
            "message": "llm.budget.dailyUsd must be between 0 and 1000000000",
        }])
    );
    let replayed = server.call("PATCH", path, &headers, huge).await;
    assert_eq!((replayed.status, &replayed.body), (422, &refused.body));

    assert_eq!(
        server.get("/api/v1/me").await.body,
        before,
        "no refused request changed the owner"
    );

    // Without the launch token there is no owner to change.
    let anonymous = Request::builder()
        .method("PATCH")
        .uri(path)
        .header("host", HOST)
        .header("if-match", "W/\"1\"")
        .header("idempotency-key", server.key())
        .header("content-type", "application/json")
        .body(Body::from(json!({"locale": "en-GB"}).to_string()))
        .unwrap();
    assert_problem(&server.send(anonymous).await, 401, "unauthenticated");
}

#[tokio::test]
async fn a_settings_change_is_replayed_for_its_key_and_survives_a_reopen() {
    let server = TestServer::new();
    let path = "/api/v1/me/settings";
    let key = server.key();
    let headers = [("if-match", "W/\"1\""), ("idempotency-key", key.as_str())];
    let body = Some(json!({"timeZone": "America/New_York", "llm": {"budget": {"dailyUsd": 0.5}}}));
    let first = server.call("PATCH", path, &headers, body.clone()).await;
    assert_eq!(first.status, 200, "{}", first.body);
    assert_eq!(
        first.body["llm"]["budget"],
        json!({"dailyUsd": 0.5, "monthlyUsd": 5}),
        "the limit that was not named takes the default"
    );
    // The replay carries the old If-Match and still answers the first result.
    let replay = server.call("PATCH", path, &headers, body).await;
    assert_eq!((replay.status, &replay.body), (200, &first.body));
    assert_eq!(replay.header("etag"), first.header("etag"));
    assert_eq!(server.get("/api/v1/me").await.body["version"], 2);
    let other = server
        .call("PATCH", path, &headers, Some(json!({"locale": "en-GB"})))
        .await;
    assert_problem(&other, 422, "idempotency_mismatch");

    // The same file, opened again: what was answered is what is stored.
    let reopened = server.reopen();
    assert_eq!(reopened.get("/api/v1/me").await.body, first.body);
}

#[tokio::test]
async fn a_task_goes_through_its_whole_life() {
    let server = TestServer::new();
    let created = server
        .create_task(json!({"title": "Read papers", "dueAt": "2026-11-20T23:59:00+09:00"}))
        .await;
    assert_eq!(created.status, 201, "{}", created.body);
    assert_eq!(created.header("etag"), Some("W/\"1\""));
    assert_eq!(
        created.header("content-type"),
        Some("application/json; charset=utf-8")
    );
    assert_eq!(created.body["dueAt"], "2026-11-20T14:59:00.000Z");
    assert_eq!(created.body["status"], "todo");
    assert_eq!(created.body["external"], json!([]));
    let id = created.body["id"].as_str().unwrap().to_owned();
    let path = format!("/api/v1/tasks/{id}");

    let inbox = &server.get("/api/v1/projects").await.body["items"][0];
    assert_eq!(inbox["kind"], "inbox");
    assert_eq!(created.body["projectId"], inbox["id"]);
    assert_eq!(
        created.body["ownerId"],
        server.get("/api/v1/me").await.body["id"]
    );

    let read = server.get(&path).await;
    assert_eq!((read.status, read.header("etag")), (200, Some("W/\"1\"")));
    assert_eq!(read.body, created.body);
    assert_eq!(
        server
            .call("GET", &path, &[("if-none-match", "W/\"1\"")], None)
            .await
            .status,
        304
    );

    let patched = server
        .mutate(
            "PATCH",
            &path,
            1,
            Some(json!({"title": "Read five papers", "dueAt": null})),
        )
        .await;
    assert_eq!(
        (patched.status, patched.header("etag")),
        (200, Some("W/\"2\""))
    );
    assert_eq!(patched.body["title"], "Read five papers");
    assert!(patched.body.get("dueAt").is_none());

    let stale = server
        .mutate("PATCH", &path, 1, Some(json!({"title": "Lost update"})))
        .await;
    assert_problem(&stale, 412, "version_conflict");

    let done = server
        .mutate("POST", &format!("{path}:complete"), 2, None)
        .await;
    assert_eq!((done.status, done.header("etag")), (200, Some("W/\"3\"")));
    assert_eq!(done.body["status"], "done");

    let deleted = server.mutate("DELETE", &path, 3, None).await;
    assert_eq!((deleted.status, &deleted.body), (204, &Value::Null));
    assert!(deleted.header("content-type").is_none());
    assert_problem(&server.get(&path).await, 404, "not_found");
    assert_eq!(server.get("/api/v1/tasks").await.body["items"], json!([]));
}

#[tokio::test]
async fn mutations_follow_the_header_table() {
    let server = TestServer::new();
    let id = server.create_task(json!({"title": "x"})).await.body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let path = format!("/api/v1/tasks/{id}");
    let key = server.key();

    let no_key = server
        .call("POST", "/api/v1/tasks", &[], Some(json!({"title": "x"})))
        .await;
    assert_problem(&no_key, 400, "validation_failed");
    let bad_key = server
        .call(
            "POST",
            "/api/v1/tasks",
            &[("idempotency-key", "not-a-uuid")],
            Some(json!({"title": "x"})),
        )
        .await;
    assert_problem(&bad_key, 400, "validation_failed");

    // Missing If-Match wins over a malformed body and a missing key.
    let no_if_match = server
        .call("PATCH", &path, &[], Some(json!({"unexpectedField": true})))
        .await;
    assert_problem(&no_if_match, 428, "version_conflict");
    let bad_if_match = server
        .call(
            "PATCH",
            &path,
            &[("if-match", "\"1\""), ("idempotency-key", &key)],
            Some(json!({"title": "y"})),
        )
        .await;
    assert_problem(&bad_if_match, 400, "validation_failed");
    let no_key_on_patch = server
        .call(
            "PATCH",
            &path,
            &[("if-match", "W/\"1\"")],
            Some(json!({"title": "y"})),
        )
        .await;
    assert_problem(&no_key_on_patch, 400, "validation_failed");
    for action in ["", ":complete", "/dependencies"] {
        let method = if action.is_empty() { "DELETE" } else { "POST" };
        let answer = server
            .call(
                method,
                &format!("{path}{action}"),
                &[("idempotency-key", &server.key())],
                None,
            )
            .await;
        assert_problem(&answer, 428, "version_conflict");
    }
    // Nothing above changed the task.
    assert_eq!(server.get(&path).await.body["version"], 1);
}

#[tokio::test]
async fn a_nul_character_in_text_is_a_domain_refusal_not_a_storage_failure() {
    // The schemas accept U+0000 (in both validators). SQLite's text
    // functions stop at it, so before this rule a title of one NUL ended
    // as a failed CHECK: 500.
    let server = TestServer::new();
    for title in ["\u{0}", "a\u{0}b"] {
        let task = server.create_task(json!({"title": title})).await;
        assert_problem(&task, 422, "validation_failed");
        assert_eq!(
            task.body["errors"],
            json!([{"path": "title", "message": "title must not contain the NUL character"}])
        );
        let project = server
            .call(
                "POST",
                "/api/v1/projects",
                &[("idempotency-key", &server.key())],
                Some(json!({"title": title})),
            )
            .await;
        assert_problem(&project, 422, "validation_failed");
    }
    let described = server
        .create_task(json!({"title": "x", "description": "a\u{0}b"}))
        .await;
    assert_problem(&described, 422, "validation_failed");
    let locale = server
        .mutate(
            "PATCH",
            "/api/v1/me/settings",
            1,
            Some(json!({"locale": "\u{0}\u{0}"})),
        )
        .await;
    assert_problem(&locale, 422, "validation_failed");
    assert_eq!(locale.body["errors"][0]["path"], "locale");

    // Nothing was stored, and the data file still answers.
    assert_eq!(server.get("/api/v1/tasks").await.body["items"], json!([]));
    assert_eq!(server.get("/api/v1/me").await.body["version"], 1);
    let fine = server.create_task(json!({"title": "tab\there"})).await;
    assert_eq!(fine.status, 201);
}

#[tokio::test]
async fn header_edges_the_schema_comparison_found_follow_the_contract() {
    let server = TestServer::new();
    let task = server.create_task(json!({"title": "edge"})).await;
    let path = format!("/api/v1/tasks/{}", task.body["id"].as_str().unwrap());

    // A version tag with more digits than a version can have is well formed
    // (the contract's pattern has no limit): stale, 412 — not malformed, 400.
    for tag in ["W/\"4294967296\"", "W/\"99999999999999999999\""] {
        let stale = server
            .call(
                "PATCH",
                &path,
                &[("if-match", tag), ("idempotency-key", &server.key())],
                Some(json!({"title": "never applied"})),
            )
            .await;
        assert_problem(&stale, 412, "version_conflict");
    }
    assert_eq!(server.get(&path).await.body["title"], "edge");

    // An If-None-Match that is sent names a tag (minLength 1): empty is 400
    // on every read that declares the header.
    for read in [
        path.as_str(),
        "/api/v1/tasks",
        "/api/v1/projects",
        "/api/v1/me",
    ] {
        for empty in ["", "  "] {
            let refused = server
                .call("GET", read, &[("if-none-match", empty)], None)
                .await;
            assert_problem(&refused, 400, "validation_failed");
        }
        let unknown_tag = server
            .call("GET", read, &[("if-none-match", "W/\"no-such-tag\"")], None)
            .await;
        assert_eq!(unknown_tag.status, 200, "{read}");
    }
    // A write does not declare the header and does not read it.
    let created = server
        .call(
            "POST",
            "/api/v1/tasks",
            &[("idempotency-key", &server.key()), ("if-none-match", "")],
            Some(json!({"title": "unconditional"})),
        )
        .await;
    assert_eq!(created.status, 201);
}

#[tokio::test]
async fn requests_are_validated_against_the_contract() {
    let server = TestServer::new();
    let unexpected = server
        .create_task(json!({"title": "x", "unexpectedField": true}))
        .await;
    assert_problem(&unexpected, 400, "validation_failed");
    assert_eq!(unexpected.body["errors"].as_array().unwrap().len(), 1);

    let wrong_type = server.create_task(json!({"title": 7})).await;
    assert_problem(&wrong_type, 400, "validation_failed");
    assert_eq!(wrong_type.body["errors"][0]["path"], "/title");

    let no_body = server
        .call(
            "POST",
            "/api/v1/tasks",
            &[("idempotency-key", &server.key())],
            None,
        )
        .await;
    assert_problem(&no_body, 400, "validation_failed");

    let not_json = Request::builder()
        .method("POST")
        .uri("/api/v1/tasks")
        .header("host", HOST)
        .header("authorization", format!("Bearer {TOKEN}"))
        .header("idempotency-key", server.key())
        .header("content-type", "application/json")
        .body(Body::from("{\"title\": "))
        .unwrap();
    assert_problem(&server.send(not_json).await, 400, "validation_failed");

    let not_json_type = Request::builder()
        .method("POST")
        .uri("/api/v1/tasks")
        .header("host", HOST)
        .header("authorization", format!("Bearer {TOKEN}"))
        .header("idempotency-key", server.key())
        .header("content-type", "text/plain")
        .body(Body::from("{\"title\":\"x\"}"))
        .unwrap();
    assert_problem(&server.send(not_json_type).await, 400, "validation_failed");

    assert_problem(
        &server.get("/api/v1/tasks?limit=0").await,
        400,
        "validation_failed",
    );
    assert_problem(
        &server.get("/api/v1/tasks?unknown=1").await,
        400,
        "validation_failed",
    );
    assert_problem(
        &server.get("/api/v1/tasks/not-a-uuid").await,
        400,
        "validation_failed",
    );
    assert_problem(
        &server.get("/api/v1/tasks?cursor=garbage").await,
        422,
        "validation_failed",
    );
    assert_eq!(
        server.get("/api/v1/tasks").await.body["items"],
        json!([]),
        "nothing was created"
    );
}

#[tokio::test]
async fn domain_rules_answer_404_and_422() {
    let server = TestServer::new();
    let unknown_project = server
        .create_task(json!({"title": "x", "projectId": UNKNOWN_ID}))
        .await;
    assert_problem(&unknown_project, 404, "not_found");

    let blank = server.create_task(json!({"title": "   "})).await;
    assert_problem(&blank, 422, "validation_failed");
    assert_eq!(
        blank.body["errors"],
        json!([{"path": "title", "message": "title must not be empty"}])
    );

    let inverted = server
        .create_task(json!({"title": "x", "session": {"minMinutes": 90, "maxMinutes": 30}}))
        .await;
    assert_problem(&inverted, 422, "validation_failed");

    let missing = server
        .mutate(
            "PATCH",
            &format!("/api/v1/tasks/{UNKNOWN_ID}"),
            1,
            Some(json!({"title": "y"})),
        )
        .await;
    assert_problem(&missing, 404, "not_found");

    let blank_project = server
        .call(
            "POST",
            "/api/v1/projects",
            &[("idempotency-key", &server.key())],
            Some(json!({"title": " "})),
        )
        .await;
    assert_problem(&blank_project, 422, "validation_failed");
}

#[tokio::test]
async fn a_project_is_renamed_and_archived_and_the_inbox_only_renamed() {
    let server = TestServer::new();
    let created = server
        .call(
            "POST",
            "/api/v1/projects",
            &[("idempotency-key", &server.key())],
            Some(json!({"title": "Thesiss"})),
        )
        .await;
    assert_eq!(created.status, 201);
    let id = created.body["id"].as_str().unwrap().to_owned();
    let path = format!("/api/v1/projects/{id}");

    let renamed = server
        .mutate("PATCH", &path, 1, Some(json!({"title": "Thesis"})))
        .await;
    assert_eq!(
        (renamed.status, renamed.header("etag")),
        (200, Some("W/\"2\""))
    );
    assert_eq!(
        (&renamed.body["title"], &renamed.body["version"]),
        (&json!("Thesis"), &json!(2))
    );
    for field in ["id", "ownerId", "kind", "archived", "createdAt"] {
        assert_eq!(renamed.body[field], created.body[field], "{field}");
    }

    // An empty patch answers the current project and its current ETag.
    let same = server.mutate("PATCH", &path, 2, Some(json!({}))).await;
    assert_eq!((same.status, same.header("etag")), (200, Some("W/\"2\"")));
    assert_eq!(same.body, renamed.body);

    let stale = server
        .mutate("PATCH", &path, 1, Some(json!({"archived": true})))
        .await;
    assert_problem(&stale, 412, "version_conflict");

    let archived = server
        .mutate("PATCH", &path, 2, Some(json!({"archived": true})))
        .await;
    assert_eq!(
        (
            archived.status,
            &archived.body["archived"],
            &archived.body["version"]
        ),
        (200, &json!(true), &json!(3))
    );
    // Still listed, with its flag.
    let listed = server.get("/api/v1/projects").await;
    assert_eq!(listed.body["items"][1], archived.body);

    let rename_archived = server
        .mutate("PATCH", &path, 3, Some(json!({"title": "Renamed"})))
        .await;
    assert_problem(&rename_archived, 422, "validation_failed");
    assert_eq!(
        rename_archived.body["errors"],
        json!([{
            "path": "title",
            "message": "an archived project cannot be renamed; bring it back first"
        }])
    );
    let back = server
        .mutate(
            "PATCH",
            &path,
            3,
            Some(json!({"title": "Renamed", "archived": false})),
        )
        .await;
    assert_eq!(
        (back.status, &back.body["title"], &back.body["archived"]),
        (200, &json!("Renamed"), &json!(false))
    );

    // The Inbox: never archived, renamed and still the Inbox.
    let inbox = listed.body["items"][0].clone();
    assert_eq!(inbox["kind"], "inbox");
    let inbox_path = format!("/api/v1/projects/{}", inbox["id"].as_str().unwrap());
    let refused = server
        .mutate("PATCH", &inbox_path, 1, Some(json!({"archived": true})))
        .await;
    assert_problem(&refused, 422, "validation_failed");
    assert_eq!(
        refused.body["errors"],
        json!([{
            "path": "archived",
            "message": "the inbox project cannot be archived or deleted"
        }])
    );
    let outside = server
        .mutate("PATCH", &inbox_path, 1, Some(json!({"title": "바깥"})))
        .await;
    assert_eq!(
        (
            outside.status,
            &outside.body["kind"],
            &outside.body["title"]
        ),
        (200, &json!("inbox"), &json!("바깥"))
    );

    // Unknown id, blank title, a field outside the contract, and no delete.
    let unknown = server
        .mutate(
            "PATCH",
            &format!("/api/v1/projects/{UNKNOWN_ID}"),
            1,
            Some(json!({"title": "x"})),
        )
        .await;
    assert_problem(&unknown, 404, "not_found");
    let blank = server
        .mutate("PATCH", &path, 4, Some(json!({"title": "   "})))
        .await;
    assert_problem(&blank, 422, "validation_failed");
    let stray = server
        .mutate("PATCH", &path, 4, Some(json!({"kind": "inbox"})))
        .await;
    assert_problem(&stray, 400, "validation_failed");
    let delete = server.mutate("DELETE", &path, 4, None).await;
    assert_problem(&delete, 404, "not_found");
    assert_eq!(
        server.get("/api/v1/projects").await.body["items"][1],
        back.body
    );
}

#[tokio::test]
async fn dependencies_are_added_and_cycles_refused() {
    let server = TestServer::new();
    let mut ids = Vec::new();
    for title in ["a", "b"] {
        ids.push(
            server.create_task(json!({"title": title})).await.body["id"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
    }
    let (a, b) = (&ids[0], &ids[1]);

    let added = server
        .mutate(
            "POST",
            &format!("/api/v1/tasks/{b}/dependencies"),
            1,
            Some(json!({"dependsOnTaskId": a})),
        )
        .await;
    assert_eq!(added.status, 201, "{}", added.body);
    assert_eq!(added.body, json!({"taskId": b, "dependsOnTaskId": a}));
    assert_eq!(added.header("etag"), Some("W/\"2\""));
    assert_eq!(
        server.get(&format!("/api/v1/tasks/{b}")).await.body["dependsOn"],
        json!([a])
    );

    let cycle = server
        .mutate(
            "POST",
            &format!("/api/v1/tasks/{a}/dependencies"),
            1,
            Some(json!({"dependsOnTaskId": b})),
        )
        .await;
    assert_problem(&cycle, 422, "dependency_cycle");
    let unknown = server
        .mutate(
            "POST",
            &format!("/api/v1/tasks/{a}/dependencies"),
            1,
            Some(json!({"dependsOnTaskId": UNKNOWN_ID})),
        )
        .await;
    assert_problem(&unknown, 404, "not_found");
    assert_eq!(
        server.get(&format!("/api/v1/tasks/{a}")).await.body["version"],
        1
    );
}

#[tokio::test]
async fn an_idempotency_key_replays_the_first_response() {
    let server = TestServer::new();
    let key = server.key();
    let headers = [("idempotency-key", key.as_str())];
    let body = json!({"title": "Once"});
    let first = server
        .call("POST", "/api/v1/tasks", &headers, Some(body.clone()))
        .await;
    let replay = server
        .call("POST", "/api/v1/tasks", &headers, Some(body))
        .await;
    assert_eq!((first.status, replay.status), (201, 201));
    assert_eq!(replay.body, first.body);
    assert_eq!(replay.header("etag"), first.header("etag"));
    assert_eq!(
        server.get("/api/v1/tasks").await.body["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let different = server
        .call(
            "POST",
            "/api/v1/tasks",
            &headers,
            Some(json!({"title": "Twice"})),
        )
        .await;
    assert_problem(&different, 422, "idempotency_mismatch");
    let other_route = server
        .call(
            "POST",
            "/api/v1/projects",
            &headers,
            Some(json!({"title": "Once"})),
        )
        .await;
    assert_problem(&other_route, 422, "idempotency_mismatch");
}

#[tokio::test]
async fn stored_and_unstored_failures_follow_the_storage_rule() {
    let server = TestServer::new();
    let id = server.create_task(json!({"title": "x"})).await.body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let path = format!("/api/v1/tasks/{id}");

    // 422 is a stored domain result: the same key replays it, trace id included.
    let key = server.key();
    let headers = [("idempotency-key", key.as_str()), ("if-match", "W/\"1\"")];
    let first = server
        .call("PATCH", &path, &headers, Some(json!({"title": "  "})))
        .await;
    let replay = server
        .call("PATCH", &path, &headers, Some(json!({"title": "  "})))
        .await;
    assert_problem(&first, 422, "validation_failed");
    assert_eq!((replay.status, replay.code()), (422, "validation_failed"));
    assert_eq!(replay.body, first.body);
    assert!(
        replay
            .header("content-type")
            .unwrap()
            .starts_with("application/problem+json")
    );

    // 412 is not stored: the same key works once If-Match is corrected,
    // because If-Match is not part of the request hash.
    let key = server.key();
    let stale = server
        .call(
            "PATCH",
            &path,
            &[("idempotency-key", &key), ("if-match", "W/\"9\"")],
            Some(json!({"title": "y"})),
        )
        .await;
    assert_problem(&stale, 412, "version_conflict");
    let retried = server
        .call(
            "PATCH",
            &path,
            &[("idempotency-key", &key), ("if-match", "W/\"1\"")],
            Some(json!({"title": "y"})),
        )
        .await;
    assert_eq!((retried.status, &retried.body["title"]), (200, &json!("y")));

    // A replayed completion does not complete twice.
    let key = server.key();
    let headers = [("idempotency-key", key.as_str()), ("if-match", "W/\"2\"")];
    let done = server
        .call("POST", &format!("{path}:complete"), &headers, None)
        .await;
    let again = server
        .call("POST", &format!("{path}:complete"), &headers, None)
        .await;
    assert_eq!((done.status, again.status), (200, 200));
    assert_eq!(again.body["version"], 3);
    assert_eq!(server.get(&path).await.body["version"], 3);
}

#[tokio::test]
async fn lists_page_with_cursors_and_carry_content_etags() {
    let server = TestServer::new();
    let project = server
        .call(
            "POST",
            "/api/v1/projects",
            &[("idempotency-key", &server.key())],
            Some(json!({"title": "Thesis"})),
        )
        .await;
    assert_eq!(
        (project.status, project.header("etag")),
        (201, Some("W/\"1\""))
    );
    let project_id = project.body["id"].as_str().unwrap();
    for index in 0..3 {
        let body = if index == 0 {
            json!({"title": "t0", "projectId": project_id})
        } else {
            json!({"title": format!("t{index}")})
        };
        assert_eq!(server.create_task(body).await.status, 201);
    }

    let first = server.get("/api/v1/tasks?limit=2").await;
    assert_eq!(first.body["items"].as_array().unwrap().len(), 2);
    let cursor = first.body["nextCursor"].as_str().unwrap();
    let second = server
        .get(&format!("/api/v1/tasks?limit=2&cursor={cursor}"))
        .await;
    assert_eq!(second.body["items"].as_array().unwrap().len(), 1);
    assert_eq!(second.body["nextCursor"], Value::Null);
    assert_eq!(second.body["items"][0]["title"], "t2");

    let filtered = server
        .get(&format!("/api/v1/tasks?projectId={project_id}"))
        .await;
    assert_eq!(filtered.body["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        server.get("/api/v1/tasks?status=done").await.body["items"],
        json!([])
    );

    let etag = first.header("etag").unwrap().to_owned();
    assert_eq!(
        server
            .call(
                "GET",
                "/api/v1/tasks?limit=2",
                &[("if-none-match", &etag)],
                None
            )
            .await
            .status,
        304
    );
    server.create_task(json!({"title": "t3"})).await;
    let all = server.get("/api/v1/tasks").await;
    assert_ne!(all.header("etag"), Some(etag.as_str()));

    let projects = server.get("/api/v1/projects").await;
    let kinds: Vec<&str> = projects.body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["inbox", "normal"]);
}

/// Log output of the whole test binary. A process-wide subscriber is used
/// (not a scoped one) so that lines written from any thread are captured.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn captured_logs() -> &'static Captured {
    static CAPTURED: OnceLock<Captured> = OnceLock::new();
    CAPTURED.get_or_init(|| {
        let captured = Captured::default();
        let writer = captured.clone();
        let subscriber = tracing_subscriber::fmt()
            .json()
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::set_global_default(subscriber).unwrap();
        captured
    })
}

#[tokio::test]
async fn request_logs_hold_ids_and_codes_but_no_user_text_or_secrets() {
    let server = TestServer::new();
    let created = server
        .create_task(json!({"title": "SECRET-TITLE-7f3a", "description": "SECRET-BODY-91bc"}))
        .await;
    assert_eq!(created.status, 201);
    let rejected = server
        .create_task(json!({"title": "SECRET-TITLE-7f3a", "priority": "SECRET-VALUE-55"}))
        .await;
    assert_eq!(rejected.status, 400);
    assert!(
        !rejected.body.to_string().contains("SECRET-VALUE-55"),
        "{}",
        rejected.body
    );
    server.get("/api/v1/tasks?cursor=SECRET-QUERY-0c2d").await;
    server.get("/api/v1/SECRET-PATH-44aa").await;
    // FOLD-01: a folder's name is user text too, accepted or refused.
    let folder = server
        .call(
            "POST",
            "/api/v1/projects",
            &[("idempotency-key", &server.key())],
            Some(json!({"title": "SECRET-FOLDER-2b7e"})),
        )
        .await;
    let folder_path = format!("/api/v1/projects/{}", folder.body["id"].as_str().unwrap());
    let renamed = server
        .mutate(
            "PATCH",
            &folder_path,
            1,
            Some(json!({"title": "SECRET-FOLDER-renamed-6c1d", "archived": true})),
        )
        .await;
    assert_eq!(renamed.status, 200);
    let refused = server
        .mutate(
            "PATCH",
            &folder_path,
            2,
            Some(json!({"title": "SECRET-FOLDER-refused-08fe"})),
        )
        .await;
    assert_eq!(refused.status, 422);
    assert!(
        !refused.body.to_string().contains("SECRET-FOLDER"),
        "{}",
        refused.body
    );

    // RC-10A: what is typed into settings — accepted or refused.
    let settings = server
        .mutate(
            "PATCH",
            "/api/v1/me/settings",
            1,
            Some(json!({"locale": "SECRET-LOCALE-3d9a", "timeZone": "Pacific/Chatham"})),
        )
        .await;
    assert_eq!(settings.status, 200, "{}", settings.body);
    let bad_zone = server
        .mutate(
            "PATCH",
            "/api/v1/me/settings",
            2,
            Some(json!({"timeZone": "SECRET-ZONE-71e0"})),
        )
        .await;
    assert_eq!(bad_zone.status, 400);
    assert!(
        !bad_zone.body.to_string().contains("SECRET-ZONE"),
        "{}",
        bad_zone.body
    );

    // RC-10A: the boot hand-off carries the launch token in its address.
    // Accepted or refused, what was sent stays out of the log.
    for (query, status) in [
        (format!("token={TOKEN}"), 303),
        ("token=SECRET-BOOT-GUESS-4e1f".to_owned(), 401),
        (format!("token={}", &TOKEN[..40]), 401),
    ] {
        let boot = Request::builder()
            .uri(format!("/__boot?{query}"))
            .header("host", HOST)
            .body(Body::empty())
            .unwrap();
        assert_eq!(server.send(boot).await.status, status, "{query}");
    }

    let logs = String::from_utf8(captured_logs().0.lock().unwrap().clone()).unwrap();
    for status in [303, 401] {
        assert!(
            logs.lines().any(|line| {
                line.contains("\"operation\":\"boot\"")
                    && line.contains(&format!("\"status\":{status}"))
            }),
            "no boot line with status {status} in: {logs}"
        );
    }
    assert!(
        logs.lines().any(|line| {
            line.contains("\"operation\":\"updateMySettings\"") && line.contains("\"status\":200")
        }),
        "{logs}"
    );
    let line = logs
        .lines()
        .find(|line| {
            line.contains("\"operation\":\"createTask\"") && line.contains("\"status\":201")
        })
        .unwrap_or_else(|| panic!("no request line for createTask in: {logs}"));
    assert!(line.contains("\"trace_id\":\"req-"), "{line}");
    assert!(
        line.contains("\"method\":\"POST\"") && line.contains("\"duration_ms\":"),
        "{line}"
    );
    assert!(
        logs.contains("\"status\":400") && logs.contains("\"status\":404"),
        "{logs}"
    );
    let update_line = logs
        .lines()
        .find(|line| {
            line.contains("\"operation\":\"updateProject\"") && line.contains("\"status\":200")
        })
        .unwrap_or_else(|| panic!("no request line for updateProject in: {logs}"));
    assert!(
        update_line.contains("\"method\":\"PATCH\""),
        "{update_line}"
    );
    assert!(
        logs.lines().any(|line| {
            line.contains("\"operation\":\"updateProject\"") && line.contains("\"status\":422")
        }),
        "{logs}"
    );
    for secret in [
        "SECRET-TITLE",
        "SECRET-BODY",
        "SECRET-VALUE",
        "SECRET-QUERY",
        "SECRET-PATH",
        "SECRET-FOLDER",
        "SECRET-LOCALE",
        "SECRET-ZONE",
        "Pacific/Chatham",
        "SECRET-BOOT",
        "token=",
        "__boot",
        // Not even the first part of it.
        &TOKEN[..40],
        &TOKEN[..16],
        TOKEN,
    ] {
        assert!(
            !logs.contains(secret),
            "{secret} leaked into the logs: {logs}"
        );
    }
}

fn hours_body() -> Value {
    json!({
        "timeZone": "Europe/Berlin",
        "rules": [
            {"weekday": 3, "startLocal": "13:00", "endLocal": "18:00", "kind": "work"},
            {"weekday": 1, "startLocal": "09:00", "endLocal": "12:00", "kind": "focus"},
        ],
        "exceptions": [
            {"date": "2026-12-25", "kind": "off"},
            {"date": "2026-11-21", "kind": "extra", "startLocal": "10:00", "endLocal": "14:00"},
        ],
        "prefs": {
            "maxDailyFocusMin": 300, "breakAfterMin": 50, "breakMin": 10,
            "dayStartLocal": "07:00", "dayEndLocal": "22:00", "riskLevel": "p90",
        },
    })
}

#[tokio::test]
async fn the_hours_are_read_and_replaced_under_the_availability_tag() {
    let server = TestServer::new();
    // Nothing set yet: version 1, the owner's zone, the default limits.
    let first = server.get("/api/v1/availability").await;
    assert_eq!(first.status, 200);
    assert_eq!(first.header("etag"), Some("W/\"availability:1\""));
    assert_eq!(
        first.body,
        json!({
            "version": 1,
            "timeZone": "Asia/Seoul",
            "rules": [],
            "exceptions": [],
            "prefs": {
                "maxDailyFocusMin": 240, "breakAfterMin": 60, "breakMin": 15,
                "dayStartLocal": "08:00", "dayEndLocal": "18:00", "riskLevel": "p50",
            },
        })
    );
    let cached = server
        .call(
            "GET",
            "/api/v1/availability",
            &[("if-none-match", "W/\"availability:1\"")],
            None,
        )
        .await;
    assert_eq!((cached.status, cached.body.clone()), (304, Value::Null));

    let key = server.key();
    let put = server
        .call(
            "PUT",
            "/api/v1/availability",
            &[
                ("if-match", "W/\"availability:1\""),
                ("idempotency-key", &key),
            ],
            Some(hours_body()),
        )
        .await;
    assert_eq!(put.status, 200, "{}", put.body);
    assert_eq!(put.header("etag"), Some("W/\"availability:2\""));
    // The answer repeats the request, in its order, with the new version.
    let mut expected = hours_body();
    expected["version"] = json!(2);
    assert_eq!(put.body, expected);

    // A read orders windows by weekday and exceptions by date.
    let read = server.get("/api/v1/availability").await;
    assert_eq!(read.header("etag"), Some("W/\"availability:2\""));
    assert_eq!(read.body["rules"][0]["weekday"], 1);
    assert_eq!(read.body["rules"][1]["weekday"], 3);
    assert_eq!(read.body["exceptions"][0]["date"], "2026-11-21");
    assert_eq!(
        read.body["exceptions"][1],
        json!({"date": "2026-12-25", "kind": "off"})
    );
    assert_eq!(read.body["prefs"], hours_body()["prefs"]);
    assert_eq!(read.body["timeZone"], "Europe/Berlin");

    // The same key replays the stored answer although its tag is now old.
    let replay = server
        .call(
            "PUT",
            "/api/v1/availability",
            &[
                ("if-match", "W/\"availability:1\""),
                ("idempotency-key", &key),
            ],
            Some(hours_body()),
        )
        .await;
    assert_eq!((replay.status, &replay.body), (200, &expected));
    assert_eq!(server.get("/api/v1/availability").await.body["version"], 2);

    // The hours survive a restart.
    let reopened = server.reopen();
    assert_eq!(reopened.get("/api/v1/availability").await.body, read.body);
}

#[tokio::test]
async fn the_hours_are_refused_by_the_tag_the_contract_and_the_window_rules() {
    let server = TestServer::new();
    let put = |tag: &'static str, body: Value| {
        let key = server.key();
        let server = &server;
        async move {
            server
                .call(
                    "PUT",
                    "/api/v1/availability",
                    &[("if-match", tag), ("idempotency-key", &key)],
                    Some(body),
                )
                .await
        }
    };
    // A stale tag is its own code, and no entity version stands in for it.
    let stale = put("W/\"availability:2\"", hours_body()).await;
    assert_problem(&stale, 412, "availability_changed");
    assert_eq!(
        stale.body["detail"],
        "availability changed: expected 2, found 1"
    );
    assert_problem(
        &put("W/\"1\"", hours_body()).await,
        400,
        "validation_failed",
    );
    assert_problem(
        &put("W/\"availability:0\"", hours_body()).await,
        400,
        "validation_failed",
    );
    let missing = server
        .call(
            "PUT",
            "/api/v1/availability",
            &[("idempotency-key", &server.key())],
            Some(hours_body()),
        )
        .await;
    assert_problem(&missing, 428, "version_conflict");

    // The contract: shapes and ranges (400).
    for (pointer, value) in [
        ("/rules/0/weekday", json!(8)),
        ("/rules/0/startLocal", json!("24:00")),
        ("/rules/0/endLocal", json!("24:30")),
        ("/rules/0/kind", json!("rest")),
        ("/exceptions/0/date", json!("2026-02-30")),
        ("/exceptions/0/kind", json!("holiday")),
        ("/prefs/breakMin", json!(100001)),
        ("/prefs/riskLevel", json!("p95")),
        ("/timeZone", json!("Mars/Olympus_Mons")),
    ] {
        let mut body = hours_body();
        *body.pointer_mut(pointer).unwrap() = value;
        let answer = put("W/\"availability:1\"", body).await;
        assert_problem(&answer, 400, "validation_failed");
    }

    // The rules between values (422): the reference's database refuses
    // these with a failed CHECK, which its API answers as 500.
    let mut inverted = hours_body();
    inverted["rules"][1]["endLocal"] = json!("09:00");
    let answer = put("W/\"availability:1\"", inverted).await;
    assert_problem(&answer, 422, "validation_failed");
    assert_eq!(
        answer.body["errors"],
        json!([{"path": "/rules/1/endLocal", "message": "endLocal must be after startLocal"}])
    );
    let mut windowless = hours_body();
    windowless["exceptions"][1] = json!({"date": "2026-11-21", "kind": "extra"});
    let answer = put("W/\"availability:1\"", windowless).await;
    assert_problem(&answer, 422, "validation_failed");
    assert_eq!(answer.body["errors"][0]["path"], "/exceptions/1/startLocal");

    // Nothing of any refused request was kept.
    let read = server.get("/api/v1/availability").await;
    assert_eq!(read.body["version"], 1);
    assert_eq!(read.body["rules"], json!([]));
}

fn seminar_body() -> Value {
    json!({
        "title": "Weekly seminar",
        "startAt": "2026-11-17T05:00:00Z",
        "endAt": "2026-11-17T07:00:00Z",
        "timeZone": "Asia/Seoul",
        "rrule": "FREQ=WEEKLY;BYDAY=TU",
    })
}

impl TestServer {
    async fn create_commitment(&self, body: Value) -> Answer {
        self.call(
            "POST",
            "/api/v1/commitments",
            &[("idempotency-key", &self.key())],
            Some(body),
        )
        .await
    }

    async fn availability_version(&self) -> u64 {
        self.get("/api/v1/availability").await.body["version"]
            .as_u64()
            .unwrap()
    }

    /// Stores an appointment as the calendar sync will: no request can give
    /// an appointment the source `google`.
    fn import_commitment(&self, title: &str) -> String {
        use ohmydate_domain::{
            Commitment, CommitmentSource, ExternalEvent, IdGenerator, Instant, Version,
        };
        let ids = UuidV7Generator::new(SystemClock, OsRandom);
        let at = |text: &str| Instant::parse_rfc3339(text).unwrap();
        let commitment = Commitment {
            id: ids.next_id(),
            title: title.to_owned(),
            start_at: at("2026-11-18T01:00:00Z"),
            end_at: at("2026-11-18T02:00:00Z"),
            time_zone: "Asia/Seoul".into(),
            rrule: None,
            source: CommitmentSource::Google,
            external: Some(ExternalEvent {
                calendar_id: "primary".into(),
                event_id: "event-1".into(),
                etag: None,
            }),
            kind: ohmydate_domain::CommitmentKind::Appointment,
            term_id: None,
            course_key: None,
            location: None,
            version: Version::INITIAL,
            created_at: at("2026-11-16T00:00:00Z"),
            updated_at: at("2026-11-16T00:00:00Z"),
        };
        self.app
            .store()
            .write(|transaction| ohmydate_store::commitments::insert(transaction, &commitment))
            .unwrap();
        commitment.id.as_str().to_owned()
    }
}

#[tokio::test]
async fn an_appointment_goes_through_its_whole_life() {
    let server = TestServer::new();
    assert_eq!(server.availability_version().await, 1);

    let created = server.create_commitment(seminar_body()).await;
    assert_eq!(created.status, 201, "{}", created.body);
    assert_eq!(created.header("etag"), Some("W/\"1\""));
    let id = created.body["id"].as_str().unwrap().to_owned();
    let owner = server.get("/api/v1/me").await.body["id"].clone();
    assert_eq!(
        created.body,
        json!({
            "id": id,
            "ownerId": owner,
            "title": "Weekly seminar",
            "startAt": "2026-11-17T05:00:00.000Z",
            "endAt": "2026-11-17T07:00:00.000Z",
            "timeZone": "Asia/Seoul",
            "rrule": "FREQ=WEEKLY;BYDAY=TU",
            "source": "manual",
            "version": 1,
            "createdAt": created.body["createdAt"],
            "updatedAt": created.body["updatedAt"],
        })
    );
    // An appointment changes what time a plan may use.
    assert_eq!(server.availability_version().await, 2);

    let window = "/api/v1/commitments?from=2026-11-11T00:00:00Z&to=2026-11-25T00:00:00Z";
    let list = server.get(window).await;
    assert_eq!(list.status, 200, "{}", list.body);
    assert_eq!(list.body["nextCursor"], Value::Null);
    let mut expected = created.body.clone();
    // Instants a rule gave are printed without a zero fraction, as the
    // reference prints them.
    expected["occurrences"] = json!([
        {"commitmentId": id, "startAt": "2026-11-17T05:00:00Z", "endAt": "2026-11-17T07:00:00Z"},
        {"commitmentId": id, "startAt": "2026-11-24T05:00:00Z", "endAt": "2026-11-24T07:00:00Z"},
    ]);
    assert_eq!(list.body["items"], json!([expected]));
    let etag = list.header("etag").unwrap().to_owned();
    let cached = server
        .call("GET", window, &[("if-none-match", &etag)], None)
        .await;
    assert_eq!(cached.status, 304);

    let path = format!("/api/v1/commitments/{id}");
    let patched = server
        .mutate(
            "PATCH",
            &path,
            1,
            Some(json!({"title": "Renamed seminar", "rrule": null})),
        )
        .await;
    assert_eq!(patched.status, 200, "{}", patched.body);
    assert_eq!(patched.header("etag"), Some("W/\"2\""));
    assert_eq!(patched.body["title"], "Renamed seminar");
    assert_eq!(patched.body["version"], 2);
    assert!(patched.body.get("rrule").is_none(), "{}", patched.body);
    assert!(patched.body.get("occurrences").is_none());
    assert_eq!(server.availability_version().await, 3);
    // Without its rule it happens once, and its own instants are printed as
    // they are stored.
    let list = server.get(window).await;
    assert_ne!(list.header("etag"), Some(etag.as_str()));
    assert_eq!(
        list.body["items"][0]["occurrences"],
        json!([{
            "commitmentId": id,
            "startAt": "2026-11-17T05:00:00.000Z",
            "endAt": "2026-11-17T07:00:00.000Z",
        }])
    );

    let stale = server.mutate("DELETE", &path, 1, None).await;
    assert_problem(&stale, 412, "version_conflict");
    let deleted = server.mutate("DELETE", &path, 2, None).await;
    assert_eq!((deleted.status, deleted.body.clone()), (204, Value::Null));
    assert_eq!(deleted.header("etag"), None);
    assert_eq!(server.availability_version().await, 4);
    assert_eq!(server.get(window).await.body["items"], json!([]));
    assert_problem(
        &server.mutate("DELETE", &path, 3, None).await,
        404,
        "not_found",
    );
    assert_problem(
        &server.mutate("PATCH", &path, 3, Some(json!({}))).await,
        404,
        "not_found",
    );
    assert_eq!(server.availability_version().await, 4);
}

#[tokio::test]
async fn appointments_are_refused_by_the_contract_and_by_their_rules() {
    let server = TestServer::new();
    // The contract (400).
    for (pointer, value) in [
        ("/title", json!("")),
        ("/startAt", json!("tomorrow")),
        ("/timeZone", json!("Mars/Olympus_Mons")),
        ("/rrule", json!("COUNT=3;FREQ=DAILY")),
        ("/rrule", json!("FREQ")),
        ("/source", json!("google")),
    ] {
        let mut body = seminar_body();
        body[pointer.trim_start_matches('/')] = value;
        assert_problem(
            &server.create_commitment(body).await,
            400,
            "validation_failed",
        );
    }
    // The rules (422), each under the pointer of its field.
    for (pointer, value, path) in [
        ("/rrule", json!("FREQ=HOURLY"), "/rrule"),
        ("/rrule", json!("FREQ=DAILY;COUNT=1001"), "/rrule"),
        ("/endAt", json!("2026-11-17T05:00:00Z"), "/endAt"),
        ("/startAt", json!("2001-01-01T00:00:00Z"), "/startAt"),
        ("/startAt", json!("2026-11-17T23:59:60Z"), "/startAt"),
        ("/title", json!("a\u{0}b"), "/title"),
    ] {
        let mut body = seminar_body();
        body[pointer.trim_start_matches('/')] = value;
        let answer = server.create_commitment(body).await;
        assert_problem(&answer, 422, "validation_failed");
        assert_eq!(answer.body["errors"][0]["path"], path);
    }
    // A refused rule is named by its fault, never repeated.
    let mut body = seminar_body();
    body["rrule"] = json!("FREQ=DAILY;SECRETPART=hunter2");
    let answer = server.create_commitment(body).await;
    assert_eq!(
        answer.body["errors"],
        json!([{"path": "/rrule", "message": "Unsupported RRULE part"}])
    );
    assert!(!answer.body.to_string().contains("hunter2"));
    assert_eq!(
        server.availability_version().await,
        1,
        "nothing was accepted"
    );

    // The window of a list.
    for (query, status) in [
        ("from=2026-11-11T00:00:00Z", 400),
        ("from=2026-11-11T00:00:00Z&to=later", 400),
        (
            "from=2026-11-11T00:00:00Z&to=2026-11-25T00:00:00Z&limit=0",
            400,
        ),
        (
            "from=2026-11-11T00:00:00Z&to=2026-11-25T00:00:00Z&limit=101",
            400,
        ),
        (
            "from=2026-11-11T00:00:00Z&to=2026-11-25T00:00:00Z&order=desc",
            400,
        ),
        ("from=2026-11-11T00:00:30Z&to=2026-11-25T00:00:00Z", 422),
        ("from=2026-01-01T00:00:00Z&to=2027-02-01T00:00:00Z", 422),
        (
            "from=2026-11-11T00:00:00Z&to=2026-11-25T00:00:00Z&cursor=nonsense",
            422,
        ),
    ] {
        let answer = server.get(&format!("/api/v1/commitments?{query}")).await;
        assert_problem(&answer, status, "validation_failed");
    }
}

#[tokio::test]
async fn an_imported_appointment_is_listed_and_can_be_neither_changed_nor_deleted() {
    let server = TestServer::new();
    let id = server.import_commitment("Dentist");
    let window = "/api/v1/commitments?from=2026-11-18T00:00:00Z&to=2026-11-19T00:00:00Z";
    let list = server.get(window).await;
    assert_eq!(list.body["items"][0]["id"], id.as_str());
    assert_eq!(list.body["items"][0]["source"], "google");
    assert_eq!(
        list.body["items"][0]["occurrences"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // The event it mirrors is not part of the contract.
    assert!(!list.body.to_string().contains("event-1"));

    let path = format!("/api/v1/commitments/{id}");
    let key = server.key();
    let headers = [("if-match", "W/\"1\""), ("idempotency-key", key.as_str())];
    let patch = server
        .call("PATCH", &path, &headers, Some(json!({"title": "Moved"})))
        .await;
    assert_problem(&patch, 409, "illegal_transition");
    assert!(
        patch.body["detail"]
            .as_str()
            .unwrap()
            .contains("imported from Google Calendar"),
        "{}",
        patch.body
    );
    // A 409 is a domain result: stored for its key and replayed.
    let replay = server
        .call("PATCH", &path, &headers, Some(json!({"title": "Moved"})))
        .await;
    assert_eq!((replay.status, &replay.body), (409, &patch.body));
    // With a stale version too: it is edited in Google, whatever the tag.
    assert_problem(
        &server
            .mutate("PATCH", &path, 7, Some(json!({"title": "Moved"})))
            .await,
        409,
        "illegal_transition",
    );
    assert_problem(
        &server.mutate("DELETE", &path, 1, None).await,
        409,
        "illegal_transition",
    );
    assert_problem(
        &server.mutate("DELETE", &path, 7, None).await,
        409,
        "illegal_transition",
    );
    // Nothing changed, the availability version included.
    let after = server.get(window).await;
    assert_eq!(after.body, list.body);
    assert_eq!(server.availability_version().await, 1);
}

#[tokio::test]
async fn day_events_are_an_empty_list_with_the_final_range_rules() {
    let server = TestServer::new();
    let path = "/api/v1/calendar-day-events?from=2026-11-01&to=2026-11-30";
    let list = server.get(path).await;
    assert_eq!(list.status, 200, "{}", list.body);
    assert_eq!(list.body, json!({"items": []}));
    let etag = list.header("etag").unwrap().to_owned();
    let cached = server
        .call("GET", path, &[("if-none-match", &etag)], None)
        .await;
    assert_eq!(cached.status, 304);
    // One day is a range; 92 days between the ends is the longest.
    for query in [
        "from=2026-11-16&to=2026-11-16",
        "from=2026-01-01&to=2026-04-03",
    ] {
        let answer = server
            .get(&format!("/api/v1/calendar-day-events?{query}"))
            .await;
        assert_eq!(answer.status, 200, "{query}: {}", answer.body);
    }
    for (query, status) in [
        ("from=2026-11-02&to=2026-11-01", 422),
        ("from=2026-01-01&to=2026-04-04", 422),
        ("from=2026-11-01", 400),
        ("from=2026-02-30&to=2026-03-01", 400),
        ("from=2026-11-01T00:00:00Z&to=2026-11-30", 400),
        ("from=2026-11-01&to=2026-11-30&calendar=all", 400),
    ] {
        let answer = server
            .get(&format!("/api/v1/calendar-day-events?{query}"))
            .await;
        assert_problem(&answer, status, "validation_failed");
    }
    let backwards = server
        .get("/api/v1/calendar-day-events?from=2026-11-02&to=2026-11-01")
        .await;
    assert_eq!(
        backwards.body["errors"],
        json!([{"path": "/to", "message": "to must not be before from"}])
    );
}

#[tokio::test]
async fn appointment_and_hours_requests_leave_no_user_text_in_the_log() {
    let server = TestServer::new();
    // Accepted: a title and a rule the owner wrote.
    let created = server
        .create_commitment(json!({
            "title": "SECRET-APPOINTMENT-5d1c",
            "startAt": "2026-11-17T05:00:00Z",
            "endAt": "2026-11-17T07:00:00Z",
            "timeZone": "Pacific/Kiritimati",
            "rrule": "FREQ=WEEKLY;BYDAY=TU;COUNT=77",
        }))
        .await;
    assert_eq!(created.status, 201, "{}", created.body);
    let path = format!(
        "/api/v1/commitments/{}",
        created.body["id"].as_str().unwrap()
    );
    // Refused by a rule, and refused by the contract.
    let refused = server
        .mutate(
            "PATCH",
            &path,
            1,
            Some(json!({"title": "SECRET-RENAMED-0b6f", "rrule": "FREQ=DAILY;SECRET-PART=1"})),
        )
        .await;
    assert_eq!(refused.status, 422);
    assert!(
        !refused.body.to_string().contains("SECRET"),
        "{}",
        refused.body
    );
    let malformed = server
        .create_commitment(json!({"title": "SECRET-APPOINTMENT-malformed", "rrule": "SECRET-RULE"}))
        .await;
    assert_eq!(malformed.status, 400);
    assert!(
        !malformed.body.to_string().contains("SECRET"),
        "{}",
        malformed.body
    );
    let renamed = server
        .mutate(
            "PATCH",
            &path,
            1,
            Some(json!({"title": "SECRET-RENAMED-0b6f"})),
        )
        .await;
    assert_eq!(renamed.status, 200);
    server
        .get("/api/v1/commitments?from=2026-11-11T00:00:00Z&to=2026-11-25T00:00:00Z&cursor=SECRET-CURSOR-91")
        .await;
    assert_eq!(server.mutate("DELETE", &path, 2, None).await.status, 204);
    // The hours: a zone is the only text in them.
    let mut hours = hours_body();
    hours["timeZone"] = json!("Antarctica/Troll");
    let put = server
        .call(
            "PUT",
            "/api/v1/availability",
            &[
                ("if-match", "W/\"availability:4\""),
                ("idempotency-key", &server.key()),
            ],
            Some(hours),
        )
        .await;
    assert_eq!(put.status, 200, "{}", put.body);
    server
        .get("/api/v1/calendar-day-events?from=2026-11-01&to=SECRET-DATE-3a")
        .await;

    let logs = String::from_utf8(captured_logs().0.lock().unwrap().clone()).unwrap();
    for (operation, status) in [
        ("createCommitment", 201),
        ("createCommitment", 400),
        ("updateCommitment", 422),
        ("updateCommitment", 200),
        ("listCommitments", 422),
        ("deleteCommitment", 204),
        ("putAvailability", 200),
        ("listCalendarDayEvents", 400),
    ] {
        assert!(
            logs.lines().any(|line| {
                line.contains(&format!("\"operation\":\"{operation}\""))
                    && line.contains(&format!("\"status\":{status}"))
            }),
            "no request line for {operation} {status}"
        );
    }
    for secret in [
        "SECRET-APPOINTMENT",
        "SECRET-RENAMED",
        "SECRET-PART",
        "SECRET-RULE",
        "SECRET-CURSOR",
        "SECRET-DATE",
        "COUNT=77",
        "Pacific/Kiritimati",
        "Antarctica/Troll",
    ] {
        assert!(!logs.contains(secret), "{secret} reached the log");
    }
}
