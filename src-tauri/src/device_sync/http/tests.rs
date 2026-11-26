//! The HTTP transport over real loopback sockets: the real sync server
//! served on 127.0.0.1 (plain HTTP is taken only for loopback, in a
//! development build), a redirect never followed, the HTTPS client sending
//! nothing over plain HTTP, an unreachable server read as offline, and an
//! answer over the limit dropped.
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::*;
use crate::device_sync::commands::{merge, new_pairing_code, now, pair};
use crate::device_sync::runner::{DeviceSync, DeviceSyncChanged, DeviceSyncStatus, Events};
use crate::device_sync::testing::LocalServer;
use crate::device_sync::token::TokenVault;
use crate::operation_gate::AdmissionGate;
use crate::planner::commands::create_task;
use crate::planner::model::PlannerTaskCreate;
use crate::planner::plan_tests::from;
use crate::storage::planner::PlannerPorts;
use crate::storage::Store;

struct Quiet;

impl Events for Quiet {
    fn status(&self, _status: &DeviceSyncStatus) {}
    fn changed(&self, _changed: &DeviceSyncChanged) {}
    fn extensions(&self, _store: &Store) -> Vec<(String, bool)> {
        Vec::new()
    }
    fn turned_off(&self, _store: &Store, _ids: &[String]) {}
}

/// A device that reaches its server over HTTP.
struct HttpDevice {
    sync: DeviceSync<Clients>,
    store: Arc<Mutex<Store>>,
    directory: tempfile::TempDir,
}

impl HttpDevice {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let (ports, _clock) = PlannerPorts::pinned("Asia/Seoul");
        let store =
            Store::open_with_ports(&directory.path().join("rhythm.sqlite3"), ports).unwrap();
        store.set_enabled("planner", true).unwrap();
        let store = Arc::new(Mutex::new(store));
        let sync = DeviceSync::new(
            Clients::new().unwrap(),
            TokenVault::memory(),
            store.clone(),
            directory.path().to_path_buf(),
            Arc::new(AdmissionGate::default()),
            Box::new(Quiet),
        );
        Self {
            sync,
            store,
            directory,
        }
    }

    fn task(&self, title: &str) -> String {
        let store = self.store.lock().unwrap();
        create_task(
            &store,
            &from::<PlannerTaskCreate>(json!({ "title": title })),
        )
        .unwrap()
        .id
    }

    fn has_task(&self, id: &str) -> bool {
        let store = self.store.lock().unwrap();
        crate::device_sync::records::tests::with_connection(&store, |connection| {
            connection
                .query_row("SELECT count(*) FROM task WHERE id=?1", [id], |row| {
                    row.get::<_, i64>(0)
                })
                .unwrap()
                == 1
        })
    }
}

/// The real server on a loopback port; it stops with the test's runtime.
async fn serve(server: &LocalServer) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(rhythm_sync_server::serve(
        listener,
        server.server.clone(),
        std::future::pending(),
    ));
    address
}

/// A server that answers every request with `answer`, whatever it asks.
async fn canned(answer: Vec<u8>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let answer = answer.clone();
            tokio::spawn(async move {
                let mut buffer = vec![0_u8; 16 * 1024];
                let _ = socket.read(&mut buffer).await;
                let _ = socket.write_all(&answer).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    address
}

fn origin(address: SocketAddr) -> String {
    format!("http://{address}")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_devices_pair_and_sync_over_loopback_http() {
    let server = LocalServer::new();
    let address = serve(&server).await;
    let a = HttpDevice::new();
    pair(&a.sync, &origin(address), &server.code(), "노트북")
        .await
        .unwrap();
    merge(&a.sync).await.unwrap();
    let id = a.task("소켓 너머로 갈 일");
    assert_eq!(now(&a.sync).await.unwrap().problem, None);

    let code = new_pairing_code(&a.sync).await.unwrap();
    let b = HttpDevice::new();
    pair(&b.sync, &origin(address), &code.code, "데스크톱")
        .await
        .unwrap();
    let status = merge(&b.sync).await.unwrap();
    assert_eq!((status.state, status.problem), ("on", None));
    assert!(b.has_task(&id));
    assert!(server.server.requests() >= 8);

    for device in [&a, &b] {
        let stored = device.sync.tokens.stored();
        crate::device_sync::testing::assert_not_in_files(device.directory.path(), &stored[0].1);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_redirect_is_never_followed() {
    let server = LocalServer::new();
    let real = serve(&server).await;
    let redirect = format!(
        "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{real}/v1/pair\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let redirector = canned(redirect.into_bytes()).await;
    let a = HttpDevice::new();
    let error = pair(&a.sync, &origin(redirector), &server.code(), "노트북")
        .await
        .unwrap_err();
    assert_eq!(error.code, "not_a_server");
    assert_eq!(server.server.requests(), 0);
    assert!(a.sync.tokens.stored().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_https_client_sends_nothing_over_plain_http() {
    let server = LocalServer::new();
    let address = serve(&server).await;
    let transport = Clients::new().unwrap().https_to(&Origin::local(address));
    let sent = transport
        .send(Request {
            method: Method::Get,
            path: "/healthz".into(),
            token: None,
            body: None,
        })
        .await;
    assert_eq!(sent.unwrap_err(), TransportError::Unreachable);
    assert_eq!(server.server.requests(), 0);
    // The plain client reaches it: the refusal was the scheme's.
    let reached = Clients::new()
        .unwrap()
        .to(&Origin::local(address))
        .send(Request {
            method: Method::Get,
            path: "/healthz".into(),
            token: None,
            body: None,
        })
        .await
        .unwrap();
    assert_eq!(reached.status, 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unreachable_server_reads_as_offline() {
    let closed = {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap()
    };
    let transport = Clients::new().unwrap().to(&Origin::local(closed));
    let sent = transport
        .send(Request {
            method: Method::Post,
            path: "/v1/batches".into(),
            token: Some("0".repeat(64).as_str()),
            body: Some(b"{}".to_vec()),
        })
        .await;
    assert_eq!(sent.unwrap_err(), TransportError::Unreachable);
    let a = HttpDevice::new();
    let error = pair(&a.sync, &origin(closed), "ABCDE-FGHJK", "노트북")
        .await
        .unwrap_err();
    assert_eq!(error.code, "offline");
    assert!(error.message.contains("연결하지 못했습니다"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_over_the_limit_is_dropped() {
    let body = "x".repeat(2048);
    let sized = canned(
        format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .into_bytes(),
    )
    .await;
    let streamed =
        canned(format!("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{body}").into_bytes()).await;
    for address in [sized, streamed] {
        let request = || Request {
            method: Method::Get,
            path: "/v1/status".into(),
            token: None,
            body: None,
        };
        let clients = Clients::new().unwrap();
        let limited = clients.to(&Origin::local(address)).with_limit(1024);
        assert_eq!(
            limited.send(request()).await.unwrap_err(),
            TransportError::Interrupted
        );
        let whole = clients.to(&Origin::local(address)).send(request()).await;
        assert_eq!(whole.unwrap().body.len(), 2048);
    }
}

/// A server that answers after `wait`, as `GET /v1/events` does when nothing moves.
async fn late(wait: std::time::Duration, answer: Vec<u8>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let answer = answer.clone();
            tokio::spawn(async move {
                let mut buffer = vec![0_u8; 16 * 1024];
                let _ = socket.read(&mut buffer).await;
                tokio::time::sleep(wait).await;
                let _ = socket.write_all(&answer).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    address
}

/// F2a: an answer the account server holds back for its minute (and a little
/// more, as a proxy may) reaches the held client, while the ordinary client
/// cuts an answer that stalls as long. Real time, over a minute: run it alone
/// with `cargo test --locked -p rhythm held_answers -- --ignored`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "waits over a minute on the real clock"]
async fn held_answers_outlast_the_ordinary_stall_limit() {
    let body = br#"{"head":3,"key":"held"}"#;
    let answer = [
        format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            body.len()
        )
        .into_bytes(),
        body.to_vec(),
    ]
    .concat();
    let address = late(std::time::Duration::from_secs(65), answer).await;
    let transport = Clients::new().unwrap().to(&Origin::local(address));
    let request = || Request {
        method: Method::Get,
        path: "/v1/events?after=3".into(),
        token: Some("t"),
        body: None,
    };
    let (held, ordinary) = tokio::join!(transport.send_held(request()), transport.send(request()));
    let held = held.unwrap();
    assert_eq!((held.status, held.body.as_slice()), (200, &body[..]));
    assert_eq!(ordinary.unwrap_err(), TransportError::Interrupted);
}
