//! The accounts' core processes (`accounts::cores`), with real processes:
//! the core is this test binary run again as a fake core
//! ([`fake_core_process`]) behind a small shell script, so the supervisor
//! starts, links, restarts and stops processes as it does
//! `rhythm-core-host`. The fake core speaks the link
//! (`wire::core_link`) and writes what it got to `fake.log` in its
//! profile; it writes its token there too, which only a test does.
#![cfg(unix)]
// Test code: a failed unwrap is a failed test.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use axum::body::Body as HttpBody;
use axum::http::Request;
use rhythm_device_sync::account::{AccountKey, Derived, Kdf, Salt, WrappedKey};
use rhythm_device_sync::push::{self, PushKey};
use rhythm_device_sync::wire::PushNotice;
use rhythm_device_sync::wire::core_link::{
    self, FromCore, MAX_ANSWER_BODY_BYTES, MAX_HEADER_BYTES, Method, ToCore,
};
use rhythm_device_sync::wire::{AccountStatus, BatchRequest, DeviceList, KeyState, LoggedIn};
use rhythm_device_sync::{Body, Record, RecordKey, RecordType, State};
use rhythm_sync_server::Store;
use rhythm_sync_server::accounts::{
    self, Accounts, CORE_PLATFORM, CoreSettings, Cores, Pepper, Supervisor, core_dir, space_dir,
};
use rhythm_sync_server::push::provider::Sending;
use rhythm_sync_server::push::{Delivery, Outgoing, Provider};
use rhythm_sync_server::system::{Clock as _, OsRandom, SystemClock};
use serde_json::{Value, json};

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

/// Every log line of this test binary, as the supervisor's JSON lines.
fn captured_logs() -> &'static Captured {
    static CAPTURED: OnceLock<Captured> = OnceLock::new();
    CAPTURED.get_or_init(|| {
        let captured = Captured::default();
        let writer = captured.clone();
        let subscriber = tracing_subscriber::fmt()
            .json()
            .with_max_level(tracing::Level::INFO)
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::set_global_default(subscriber).unwrap();
        captured
    })
}

/// The captured lines whose message is `message`, for `account`.
fn logged(message: &str, account: &str) -> Vec<Value> {
    let bytes = captured_logs().0.lock().unwrap().clone();
    String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|line| line["fields"]["message"] == message && line["fields"]["account"] == account)
        .collect()
}

/// Not a test: the fake core, when the supervisor runs this binary as one.
/// In an ordinary run it has nothing to do.
#[test]
fn fake_core_process() {
    let Some(profile) = std::env::var_os("RHYTHM_FAKE_CORE_PROFILE") else {
        return;
    };
    fake_core(&PathBuf::from(profile));
}

fn send(writer: &mut UnixStream, message: &FromCore, body: &[u8]) {
    writer
        .write_all(&core_link::encode(message, body).unwrap())
        .unwrap();
}

fn receive(reader: &mut UnixStream) -> Option<(ToCore, Vec<u8>)> {
    let mut length = [0_u8; 4];
    if reader.read_exact(&mut length).is_err() {
        return None;
    }
    let mut header = vec![0; core_link::length(length, MAX_HEADER_BYTES).unwrap()];
    reader.read_exact(&mut header).unwrap();
    reader.read_exact(&mut length).unwrap();
    let mut body = vec![0; core_link::length(length, MAX_ANSWER_BODY_BYTES).unwrap()];
    reader.read_exact(&mut body).unwrap();
    Some((core_link::header(&header).unwrap(), body))
}

fn fake_core(profile: &Path) {
    let log = |line: String| {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(profile.join("fake.log"))
            .unwrap();
        writeln!(file, "{line}").unwrap();
    };
    let link = UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned().unwrap());
    let mut reader = link.try_clone().unwrap();
    let mut writer = link;
    let Some((ToCore::Join(join), _)) = receive(&mut reader) else {
        panic!("the first frame is not a join");
    };
    log(format!(
        "join {} {} {} {}",
        join.device_id,
        join.space,
        join.epoch,
        join.key_commit
            .map_or_else(|| "-".to_owned(), |commit| commit.to_hex())
    ));
    std::fs::write(profile.join("token"), join.token.expose()).unwrap();
    // A request of protocol v1 over the link, before it says it is ready.
    send(
        &mut writer,
        &FromCore::Request {
            id: 1,
            method: Method::Get,
            path: "/v1/status".into(),
            token: join.token.clone(),
        },
        b"",
    );
    let Some((ToCore::Answer { id: 1, status }, body)) = receive(&mut reader) else {
        panic!("no answer");
    };
    let key = serde_json::from_slice::<Value>(&body).unwrap()["key"]
        .as_str()
        .unwrap_or("-")
        .to_owned();
    log(format!("status {status} {key}"));
    // A route the core may not use, and a wrong token.
    send(
        &mut writer,
        &FromCore::Request {
            id: 2,
            method: Method::Post,
            path: "/v1/pairing-codes".into(),
            token: join.token.clone(),
        },
        b"",
    );
    send(
        &mut writer,
        &FromCore::Request {
            id: 3,
            method: Method::Get,
            path: "/v1/status".into(),
            token: core_link::LinkToken::new("ab".repeat(32)),
        },
        b"",
    );
    let mut answers = Vec::new();
    for _ in 0..2 {
        let Some((ToCore::Answer { id, status }, _)) = receive(&mut reader) else {
            panic!("no answer");
        };
        answers.push(format!("{id}:{status}"));
    }
    answers.sort();
    log(format!("refused {}", answers.join(" ")));
    send(&mut writer, &FromCore::Ready, b"");
    loop {
        match receive(&mut reader) {
            None => {
                log("eof".into());
                return;
            }
            Some((ToCore::Key { key }, _)) => {
                log(format!("key {}", key.commit().to_hex()));
                send(
                    &mut writer,
                    &FromCore::KeyHeld {
                        commit: key.commit(),
                    },
                    b"",
                );
            }
            Some((ToCore::Forget, _)) => {
                log("forget".into());
                // A request after it: a revoked device's is refused, and
                // the supervisor starts the core again.
                send(
                    &mut writer,
                    &FromCore::Request {
                        id: 10,
                        method: Method::Get,
                        path: "/v1/status".into(),
                        token: join.token.clone(),
                    },
                    b"",
                );
            }
            // The answers to the notices it asked to push (`notify` jobs below).
            Some((ToCore::Answer { id, status }, body)) if id >= NOTIFY_IDS => log(format!(
                "notified {id}:{status} {}",
                String::from_utf8_lossy(&body)
            )),
            Some((ToCore::Answer { id, status }, _)) => log(format!("answer {id}:{status}")),
            Some((ToCore::Moved, _)) => {
                std::fs::write(profile.join("moved"), "").unwrap();
            }
            Some((
                ToCore::Secret {
                    name,
                    ciphertext,
                    key_version,
                },
                _,
            )) => log(format!(
                "secret {name} {key_version} {}",
                ciphertext.bytes().len()
            )),
            Some((ToCore::SecretGone { name }, _)) => log(format!("secret_gone {name}")),
            Some((ToCore::Turn { id }, _)) => {
                let at = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_millis();
                let mut turns = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(profile.join("turns"))
                    .unwrap();
                writeln!(turns, "{id} {at}").unwrap();
            }
            Some((
                ToCore::Job {
                    id,
                    method,
                    path,
                    device,
                },
                body,
            )) => {
                // `turns` asks for three school turns; `slow` answers late;
                // one file is here; any other job echoes what came.
                if path == "/v1/core/turns" {
                    for turn in 100..103 {
                        send(&mut writer, &FromCore::Turn { id: turn }, b"");
                    }
                } else if path == "/v1/core/notify" {
                    // The job's body is a notice to push, as the core's alerts ask.
                    send(
                        &mut writer,
                        &FromCore::Notify {
                            id: NOTIFY_IDS + id,
                        },
                        &body,
                    );
                } else if path == "/v1/core/slow" {
                    std::thread::sleep(Duration::from_millis(1500));
                }
                let (status, content_type, answer) =
                    if let Some(hash) = path.strip_prefix("/v1/files/") {
                        if hash == FAKE_FILE {
                            (
                                200,
                                Some("application/pdf".to_owned()),
                                b"%PDF-1.4 fake".to_vec(),
                            )
                        } else {
                            (
                                404,
                                None,
                                br#"{"code":"not_found","message":"no such file"}"#.to_vec(),
                            )
                        }
                    } else {
                        (
                            200,
                            None,
                            serde_json::to_vec(&json!({
                                "method": format!("{method:?}"),
                                "path": path,
                                "device": device,
                                "body": String::from_utf8_lossy(&body),
                            }))
                            .unwrap(),
                        )
                    };
                send(
                    &mut writer,
                    &FromCore::Done {
                        id,
                        status,
                        content_type,
                    },
                    &answer,
                );
            }
            Some((other, _)) => log(format!("unexpected {other:?}")),
        }
    }
}

/// The ids of the fake core's `notify` frames start here.
const NOTIFY_IDS: u64 = 1000;

/// The one file the fake core has.
const FAKE_FILE: &str = "1111111111111111111111111111111111111111111111111111111111111111";

fn now() -> i64 {
    SystemClock.now_ms()
}

fn temporary(name: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let path = std::env::temp_dir().join(format!(
        "rhythm-sync-cores-{name}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

struct Harness {
    root: PathBuf,
    supervisor: Arc<Supervisor>,
    cores: Arc<Cores>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    running: Option<tokio::task::JoinHandle<()>>,
}

impl Harness {
    fn new(name: &str) -> Self {
        Self::with_push(name, None)
    }

    /// With a push provider, as `serve --fcm` has one.
    fn with_push(name: &str, provider: Option<Arc<dyn Provider>>) -> Self {
        let root = temporary(name);
        let data = root.join("data");
        Accounts::create(&data, now()).unwrap();
        // The fake core: this binary, running only `fake_core_process`. The
        // supervisor clears the environment, so the script names the
        // profile itself.
        let script = root.join("fake-core.sh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nRHYTHM_FAKE_CORE_PROFILE=\"$2\" exec '{}' fake_core_process --exact --nocapture --test-threads=1\n",
                std::env::current_exe().unwrap().display()
            ),
        )
        .unwrap();
        std::process::Command::new("chmod")
            .arg("700")
            .arg(&script)
            .status()
            .unwrap();
        let mut settings = CoreSettings::new(script);
        settings.first_restart = Duration::from_millis(200);
        settings.longest_restart = Duration::from_secs(1);
        settings.stop_deadline = Duration::from_secs(5);
        let cores = Cores::new(settings);
        let mut supervisor = Supervisor::new(
            Accounts::open(&data, Pepper::from_bytes([0x5e; 32])).unwrap(),
            cores.clone(),
            Arc::new(SystemClock),
            Arc::new(OsRandom),
        )
        .with_events_wait(Duration::from_secs(2));
        if let Some(provider) = provider {
            supervisor = supervisor.with_push_provider(provider);
        }
        let supervisor = Arc::new(supervisor);
        cores.attach(&supervisor);
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let running = tokio::spawn(cores.clone().run(async {
            let _ = stopped.await;
        }));
        Self {
            root,
            supervisor,
            cores,
            stop: Some(stop),
            running: Some(running),
        }
    }

    fn data(&self) -> PathBuf {
        self.root.join("data")
    }

    async fn call(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (u16, Value) {
        let mut request = Request::builder().method(method).uri(path);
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
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// An account with a password: its id, the first device and the key.
    async fn account(&self, name: &str, seed: u8) -> (String, LoggedIn, AccountKey) {
        let (account, invitation) = self
            .supervisor
            .accounts()
            .add(name, now(), &OsRandom)
            .unwrap();
        let key = AccountKey::from_bytes([seed; 32]);
        let logged_in = self.redeem(name, &invitation.code, seed, &key).await;
        (account.id, logged_in, key)
    }

    async fn redeem(
        &self,
        name: &str,
        code: &rhythm_device_sync::PairingCode,
        seed: u8,
        key: &AccountKey,
    ) -> LoggedIn {
        let derived = Derived::from_master(&[seed; 32]).unwrap();
        let (status, body) = self
            .call(
                "POST",
                "/v1/invites/redeem",
                None,
                Some(json!({
                    "name": name,
                    "code": code.as_str(),
                    "salt": Salt::from_bytes([seed; 16]),
                    "kdf": Kdf::CURRENT,
                    "auth": derived.auth,
                    "wrapped_key": WrappedKey::new(vec![seed; 60]).unwrap(),
                    "key_commit": key.commit(),
                    "device_name": "laptop",
                    "platform": "linux",
                })),
            )
            .await;
        assert_eq!(status, 200, "{body}");
        serde_json::from_value(body).unwrap()
    }

    fn log(&self, account: &str) -> Vec<String> {
        std::fs::read_to_string(core_dir(&self.data(), account).join("fake.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    async fn status(&self, token: &str) -> AccountStatus {
        let (status, body) = self.call("GET", "/v1/status", Some(token), None).await;
        assert_eq!(status, 200, "{body}");
        serde_json::from_value(body).unwrap()
    }

    async fn stop(mut self) {
        let _ = self.stop.take().unwrap().send(());
        tokio::time::timeout(Duration::from_secs(30), self.running.take().unwrap())
            .await
            .unwrap()
            .unwrap();
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Waits until `done` holds, or fails after ten seconds.
async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
        && !std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .unwrap_or_default()
            .contains(") Z ")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_core_joins_its_space_holds_the_key_and_starts_again_after_it_dies() {
    let harness = Harness::new("join");
    let (account, laptop, key) = harness.account("minji", 1).await;
    until("the core", || harness.cores.ready(&account)).await;
    let log = harness.log(&account);
    let space = Store::open(&space_dir(&harness.data(), &account))
        .unwrap()
        .space()
        .unwrap();
    // It joined as its own device, which the index knows as the core's.
    let join: Vec<&str> = log[0].split(' ').collect();
    assert_eq!(
        join[2..],
        [
            space.id.as_str(),
            space.epoch.as_str(),
            key.commit().to_hex().as_str()
        ]
    );
    let core_device = join[1].to_owned();
    let indexed = harness.supervisor.accounts().devices_of(&account).unwrap();
    assert!(
        indexed
            .iter()
            .any(|device| device.device == core_device && device.platform == CORE_PLATFORM),
        "{indexed:?}"
    );
    let (_, devices) = harness
        .call("GET", "/v1/devices", Some(&laptop.token), None)
        .await;
    let devices: DeviceList = serde_json::from_value(devices).unwrap();
    assert!(
        devices
            .devices
            .iter()
            .any(|device| device.id == core_device && device.name == "Rhythm 서버")
    );
    // Its requests are answered on the space; other routes and other
    // tokens are refused; its token is unknown over HTTP.
    assert_eq!(log[1], "status 200 needed");
    assert_eq!(log[2], "refused 2:404 3:401");
    let token = std::fs::read_to_string(core_dir(&harness.data(), &account).join("token")).unwrap();
    let (status, body) = harness.call("GET", "/v1/status", Some(&token), None).await;
    assert_eq!((status, body["code"].as_str()), (401, Some("unauthorized")));
    // A login may not claim to be a core.
    let derived = Derived::from_master(&[1; 32]).unwrap();
    let (status, _) = harness
        .call(
            "POST",
            "/v1/login",
            None,
            Some(json!({"name": "minji", "auth": derived.auth, "device_name": "x", "platform": "core"})),
        )
        .await;
    assert_eq!(status, 400);

    // A supplied key goes to the core, which holds it.
    assert_eq!(harness.status(&laptop.token).await.key, KeyState::Needed);
    let (status, body) = harness
        .call(
            "POST",
            "/v1/key",
            Some(&laptop.token),
            Some(json!({"key": key})),
        )
        .await;
    assert_eq!((status, body["key"].as_str()), (200, Some("held")));
    until("the key at the core", || {
        harness
            .log(&account)
            .contains(&format!("key {}", key.commit().to_hex()))
    })
    .await;
    assert_eq!(harness.status(&laptop.token).await.key, KeyState::Held);
    // A batch of the account's devices tells the core to look (as
    // `GET /v1/events` tells a device).
    let moved = core_dir(&harness.data(), &account).join("moved");
    let _ = std::fs::remove_file(&moved);
    let (status, body) = harness
        .call(
            "POST",
            "/v1/batches",
            Some(&laptop.token),
            Some(
                serde_json::to_value(BatchRequest {
                    batch_id: rhythm_sync_server::system::uuid_v7(now(), &OsRandom).unwrap(),
                    base: 0,
                    epoch: laptop.epoch.clone(),
                    schema: 1,
                    records: vec![Record::new(
                        RecordType::new("task").unwrap(),
                        RecordKey::new(["a"]).unwrap(),
                        State::Live(Body::from_value(&json!({"id": "a"})).unwrap()),
                    )],
                })
                .unwrap(),
            ),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    until("the core to hear of it", || moved.exists()).await;

    // The core dies: the key is needed again, and the core starts again
    // with the same device and a new token.
    let pid = harness.cores.pid(&account).unwrap();
    std::process::Command::new("kill")
        .arg("-KILL")
        .arg(pid.to_string())
        .status()
        .unwrap();
    until("the core to go", || {
        harness.cores.pid(&account) != Some(pid)
    })
    .await;
    assert_eq!(harness.status(&laptop.token).await.key, KeyState::Needed);
    until("the core again", || harness.cores.ready(&account)).await;
    let again = harness.cores.pid(&account).unwrap();
    assert_ne!(again, pid);
    assert!(!alive(pid));
    let log = harness.log(&account);
    let joins: Vec<&String> = log
        .iter()
        .filter(|line| line.starts_with("join "))
        .collect();
    assert_eq!(joins.len(), 2, "{log:?}");
    assert_eq!(joins[0], joins[1]);
    let renewed =
        std::fs::read_to_string(core_dir(&harness.data(), &account).join("token")).unwrap();
    assert_ne!(renewed, token);
    assert_eq!(harness.status(&laptop.token).await.key, KeyState::Needed);

    // 서버에서 열쇠 지우기 reaches the core.
    harness
        .call(
            "POST",
            "/v1/key",
            Some(&laptop.token),
            Some(json!({"key": key})),
        )
        .await;
    let (status, _) = harness
        .call("POST", "/v1/key:forget", Some(&laptop.token), None)
        .await;
    assert_eq!(status, 200);
    until("the core to forget", || {
        harness.log(&account).contains(&"answer 10:200".to_owned())
    })
    .await;
    assert_eq!(harness.status(&laptop.token).await.key, KeyState::Needed);

    // Stopping the supervisor closes the link: the core stops on its own.
    harness.stop().await;
    assert!(!alive(again));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_account_turned_off_stops_its_core_and_a_new_key_keeps_the_core_device() {
    let harness = Harness::new("off");
    let (account, laptop, key) = harness.account("seoyeon", 2).await;
    // An invited account with no password has no core.
    let (other, _) = harness
        .supervisor
        .accounts()
        .add("jiwoo", now(), &OsRandom)
        .unwrap();
    until("the core", || harness.cores.ready(&account)).await;
    assert_eq!(harness.cores.pid(&other.id), None);
    let pid = harness.cores.pid(&account).unwrap();
    let core_device = harness
        .supervisor
        .accounts()
        .core_device(&account)
        .unwrap()
        .unwrap();

    // Turned off (by the operator, in another process): the next look stops
    // the core.
    harness
        .supervisor
        .accounts()
        .set_disabled("seoyeon", true, now())
        .unwrap();
    harness.supervisor.keys().account_changed(&account);
    until("the core to stop", || harness.cores.pid(&account).is_none()).await;
    until("the process to end", || !alive(pid)).await;
    assert_eq!(
        harness.log(&account).last().map(String::as_str),
        Some("eof")
    );
    harness
        .supervisor
        .accounts()
        .set_disabled("seoyeon", false, now())
        .unwrap();
    harness.supervisor.keys().account_changed(&account);
    until("the core again", || harness.cores.ready(&account)).await;
    harness
        .call(
            "POST",
            "/v1/key",
            Some(&laptop.token),
            Some(json!({"key": key})),
        )
        .await;
    until("the key at the core", || {
        harness
            .log(&account)
            .last()
            .is_some_and(|line| line.starts_with("key "))
    })
    .await;

    // A reset redeemed on a device without the key makes a new key: the
    // person's other devices go, the core stays and forgets the old key.
    let invitation = harness
        .supervisor
        .accounts()
        .invite("seoyeon", true, now(), &OsRandom)
        .unwrap();
    let new_key = AccountKey::from_bytes([0x33; 32]);
    let phone = harness
        .redeem("seoyeon", &invitation.code, 3, &new_key)
        .await;
    let (status, _) = harness
        .call("GET", "/v1/status", Some(&laptop.token), None)
        .await;
    assert_eq!(status, 401);
    assert_eq!(
        harness.supervisor.accounts().core_device(&account).unwrap(),
        Some(core_device.clone())
    );
    let space = Store::open(&space_dir(&harness.data(), &account)).unwrap();
    let devices = space.devices(None).unwrap();
    let core = devices
        .iter()
        .find(|device| device.id == core_device)
        .unwrap();
    assert_eq!(core.revoked_at_ms, None);
    until("the core to forget", || {
        harness.log(&account).contains(&"answer 10:200".to_owned())
    })
    .await;
    assert_eq!(harness.status(&phone.token).await.key, KeyState::Needed);
    assert!(harness.cores.ready(&account));
    harness.stop().await;
}

/// The operator revokes the core's device: the core starts again at once
/// with a new one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_core_whose_device_was_revoked_starts_again_with_a_new_device() {
    let harness = Harness::new("revoked");
    let (account, laptop, _) = harness.account("hayun", 4).await;
    until("the core", || harness.cores.ready(&account)).await;
    let first = harness
        .supervisor
        .accounts()
        .core_device(&account)
        .unwrap()
        .unwrap();
    let space = Store::open(&space_dir(&harness.data(), &account)).unwrap();
    space.revoke(&first, None, now()).unwrap();
    harness
        .supervisor
        .accounts()
        .drop_device(&first, now())
        .unwrap();
    // Its next request (the fake core makes one after a forget) is refused
    // as revoked, which starts it again at once, without a wait.
    let pid = harness.cores.pid(&account).unwrap();
    let (status, _) = harness
        .call("POST", "/v1/key:forget", Some(&laptop.token), None)
        .await;
    assert_eq!(status, 200);
    until("a new core device", || {
        harness
            .supervisor
            .accounts()
            .core_device(&account)
            .unwrap()
            .is_some_and(|device| device != first)
    })
    .await;
    until("the core again", || harness.cores.ready(&account)).await;
    assert_ne!(harness.cores.pid(&account), Some(pid));
    let log = harness.log(&account);
    assert_eq!(
        log.iter()
            .filter(|line| line.starts_with("status 200"))
            .count(),
        2,
        "{log:?}"
    );
    assert!(log.contains(&"eof".to_owned()), "{log:?}");
    assert!(log.contains(&"answer 10:401".to_owned()), "{log:?}");
    harness.stop().await;
}

/// A server job goes to the account's core and its answer back, one job of
/// an account at a time; a file too, with its type. The account's secrets
/// reach its core when it is ready and whenever a device puts or deletes
/// one; another account's core gets none of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn jobs_files_and_secrets_reach_the_accounts_core_only() {
    captured_logs();
    let harness = Harness::new("jobs");
    let (account, laptop, _) = harness.account("hayoon", 3).await;
    let (other, other_laptop, _) = harness.account("doyun", 4).await;
    until("the cores", || {
        harness.cores.ready(&account) && harness.cores.ready(&other)
    })
    .await;
    let ciphertext = rhythm_device_sync::account::Ciphertext::new(vec![0xee; 44]).unwrap();
    let (status, _) = harness
        .call(
            "POST",
            "/v1/secrets",
            Some(&laptop.token),
            Some(json!({"name": "cybercampus", "ciphertext": ciphertext})),
        )
        .await;
    assert_eq!(status, 200);
    until("the secret at the core", || {
        harness
            .log(&account)
            .contains(&"secret cybercampus 1 44".to_owned())
    })
    .await;

    let (status, body) = harness
        .call(
            "POST",
            "/v1/core/cybercampus/read",
            Some(&laptop.token),
            Some(json!({"read": "timetable"})),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["path"], "/v1/core/cybercampus/read");
    assert_eq!(body["method"], "Post");
    assert_eq!(body["device"], laptop.device_id.as_str());
    assert_eq!(body["body"], r#"{"read":"timetable"}"#);
    // A job's path is checked here, and a job needs a token.
    for path in [
        "/v1/core/",
        "/v1/core/Status",
        "/v1/core//x",
        "/v1/files/abc",
    ] {
        let (status, _) = harness.call("GET", path, Some(&laptop.token), None).await;
        assert_eq!(status, 404, "{path}");
    }
    let (status, _) = harness.call("GET", "/v1/core/status", None, None).await;
    assert_eq!(status, 401);
    // One job of an account at a time; another account's runs meanwhile.
    let slow = harness.call("POST", "/v1/core/slow", Some(&laptop.token), None);
    let busy = async {
        tokio::time::sleep(Duration::from_millis(400)).await;
        let busy = harness
            .call("GET", "/v1/core/status", Some(&laptop.token), None)
            .await;
        let elsewhere = harness
            .call("GET", "/v1/core/status", Some(&other_laptop.token), None)
            .await;
        (busy, elsewhere)
    };
    let ((slow, _), ((busy, body), (elsewhere, _))) = tokio::join!(slow, busy);
    assert_eq!((slow, busy, elsewhere), (200, 409, 200), "{body}");
    assert_eq!(body["code"], "busy");

    // A file: the core's answer with its type; a hash the core does not
    // have is its 404, and another account's core answers for its own only.
    let response = accounts::handle(
        &harness.supervisor,
        Request::builder()
            .uri(format!("/v1/files/{FAKE_FILE}"))
            .header("authorization", format!("Bearer {}", laptop.token))
            .body(HttpBody::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["content-type"], "application/pdf");
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&bytes[..], b"%PDF-1.4 fake");
    let (status, _) = harness
        .call(
            "GET",
            &format!("/v1/files/{}", "2".repeat(64)),
            Some(&laptop.token),
            None,
        )
        .await;
    assert_eq!(status, 404);

    // Deleted, the secret is gone at the core; the other core never had it.
    let (status, _) = harness
        .call(
            "POST",
            "/v1/secrets:delete",
            Some(&laptop.token),
            Some(json!({"name": "cybercampus"})),
        )
        .await;
    assert_eq!(status, 200);
    until("the secret gone at the core", || {
        harness
            .log(&account)
            .contains(&"secret_gone cybercampus".to_owned())
    })
    .await;
    assert!(
        !harness
            .log(&other)
            .iter()
            .any(|line| line.starts_with("secret")),
        "{:?}",
        harness.log(&other)
    );

    // Put again and the core started again: it gets the secret once ready.
    harness
        .call(
            "POST",
            "/v1/secrets",
            Some(&laptop.token),
            Some(json!({"name": "cybercampus", "ciphertext": ciphertext})),
        )
        .await;
    let pid = harness.cores.pid(&account).unwrap();
    std::process::Command::new("kill")
        .arg("-KILL")
        .arg(pid.to_string())
        .status()
        .unwrap();
    until("the core to go", || {
        harness.cores.pid(&account) != Some(pid)
    })
    .await;
    // Meanwhile a job has no core to run it.
    let (status, body) = harness
        .call("GET", "/v1/core/status", Some(&laptop.token), None)
        .await;
    assert_eq!((status, body["code"].as_str()), (503, Some("unavailable")));
    until("the core again", || harness.cores.ready(&account)).await;
    until("the secret at the new core", || {
        harness
            .log(&account)
            .iter()
            .filter(|line| *line == "secret cybercampus 1 44")
            .count()
            >= 3
    })
    .await;
    // The supervisor's log says the core waits for the key (R6 could read
    // that in a device's status only): a line with the account and the
    // number of secrets, no value. The other account keeps no secret, and
    // the first start of this one kept none yet.
    let waits = "core waits for the account's key";
    until("the wait in the log", || {
        !logged(waits, &account).is_empty()
    })
    .await;
    let line = &logged(waits, &account)[0];
    assert_eq!(line["fields"]["secrets"], 1, "{line}");
    assert_eq!(line["target"], "rhythm_sync::core");
    assert!(!line.to_string().contains("ciphertext"), "{line}");
    assert!(logged(waits, &other).is_empty());
    harness.stop().await;
}

/// The school's turns go to one core at a time, the gap apart, whichever
/// account asks: two accounts' cores asking at once together keep the pace
/// one device keeps.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn school_turns_go_one_at_a_time_across_the_accounts_cores() {
    let harness = Harness::new("turns");
    let (first, first_laptop, _) = harness.account("sua", 5).await;
    let (second, second_laptop, _) = harness.account("jun", 6).await;
    until("the cores", || {
        harness.cores.ready(&first) && harness.cores.ready(&second)
    })
    .await;
    let (one, two) = tokio::join!(
        harness.call("POST", "/v1/core/turns", Some(&first_laptop.token), None),
        harness.call("POST", "/v1/core/turns", Some(&second_laptop.token), None),
    );
    assert_eq!((one.0, two.0), (200, 200));
    let turns = |account: &str| -> Vec<u128> {
        std::fs::read_to_string(core_dir(&harness.data(), account).join("turns"))
            .unwrap_or_default()
            .lines()
            .map(|line| line.split(' ').nth(1).unwrap().parse().unwrap())
            .collect()
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    while turns(&first).len() + turns(&second).len() < 6 {
        assert!(Instant::now() < deadline, "the turns did not come");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mut all: Vec<u128> = turns(&first).into_iter().chain(turns(&second)).collect();
    all.sort_unstable();
    let gap = core_link::SCHOOL_GAP.as_millis();
    // Granted at least the gap apart; read here a few milliseconds later.
    for pair in all.windows(2) {
        assert!(pair[1] - pair[0] + 20 >= gap, "{all:?}");
    }
    assert!(all[5] - all[0] + 20 >= 5 * gap, "{all:?}");
    // Both accounts had turns: neither waited for the other's to end.
    assert_eq!((turns(&first).len(), turns(&second).len()), (3, 3));
    harness.stop().await;
}

/// A push provider that keeps each message: the phone's token and the sealed bytes.
#[derive(Debug, Default)]
struct Kept(std::sync::Mutex<Vec<(String, Vec<u8>)>>);

impl Provider for Kept {
    fn name(&self) -> &'static str {
        "fcm"
    }

    fn send<'a>(&'a self, message: Outgoing<'a>) -> Sending<'a> {
        self.0
            .lock()
            .unwrap()
            .push((message.token.to_owned(), message.sealed.to_vec()));
        Box::pin(async { Delivery::Sent })
    }
}

/// B38: a core's notice crosses the link to the push layer: queued for the account's phone that
/// registered its category and sealed for that phone, the outcome back to the core; a second
/// ask with the same dedupe key is a duplicate, a notice of a category nobody registered is
/// filtered, a malformed one is refused, and another account's phone gets nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cores_notice_reaches_its_accounts_registered_phone_only() {
    let kept = Arc::new(Kept::default());
    let harness = Harness::with_push("notify", Some(kept.clone()));
    let (account, laptop, _) = harness.account("jiwoo", 5).await;
    let (_, other_laptop, _) = harness.account("seoyeon", 6).await;
    until("the core", || harness.cores.ready(&account)).await;
    let key = PushKey::from_bytes([0x4b; 32]);
    for (device, token) in [(&laptop, "phone-token"), (&other_laptop, "other-token")] {
        let (status, body) = harness
            .call(
                "POST",
                "/v1/push/register",
                Some(&device.token),
                Some(json!({
                    "provider": "fcm",
                    "token": token,
                    "key": key,
                    "categories": ["cybercampus", "replan"],
                    "sensitivity": "all",
                })),
            )
            .await;
        assert_eq!(status, 200, "{body}");
    }
    let notice = PushNotice {
        category: "replan".into(),
        title: "다시 맞추기 제안".into(),
        body: "약속과 겹치는 블록이 있습니다.".into(),
        target: Some("replan/0190d5c8-4444-7555-8666-777788889999".into()),
        dedupe: Some("replan:0190d5c8-4444-7555-8666-777788889999".into()),
        admits: None,
        expires_at_ms: None,
    };
    let ask = |notice: &PushNotice| {
        let body = serde_json::to_value(notice).unwrap();
        harness.call("POST", "/v1/core/notify", Some(&laptop.token), Some(body))
    };
    let notified = |log: &[String], id: u64| {
        let prefix = format!("notified {}:", NOTIFY_IDS + id);
        log.iter().find(|line| line.starts_with(&prefix)).cloned()
    };
    let (status, _) = ask(&notice).await;
    assert_eq!(status, 200);
    until("the outcome at the core", || {
        notified(&harness.log(&account), 1).is_some()
    })
    .await;
    let line = notified(&harness.log(&account), 1).unwrap();
    let outcome: Value =
        serde_json::from_str(line.split_once(' ').unwrap().1.split_once(' ').unwrap().1).unwrap();
    assert_eq!(
        (outcome["devices"].as_u64(), outcome["queued"].as_u64()),
        (Some(1), Some(1)),
        "{line}"
    );
    harness.supervisor.deliver_pushes().await;
    let sent = std::mem::take(&mut *kept.0.lock().unwrap());
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, "phone-token");
    let payload = push::open(&key, &laptop.device_id, &sent[0].1).unwrap();
    assert_eq!(payload.title.as_deref(), Some("다시 맞추기 제안"));
    assert_eq!(payload.category.as_deref(), Some("replan"));
    assert_eq!(payload.target.as_deref(), notice.target.as_deref());

    // The same key again: a duplicate. Another category: filtered. Malformed: refused.
    let (status, _) = ask(&notice).await;
    assert_eq!(status, 200);
    let mut overload = notice.clone();
    overload.category = "overload".into();
    overload.dedupe = None;
    let (status, _) = ask(&overload).await;
    assert_eq!(status, 200);
    let mut empty = notice.clone();
    empty.title = String::new();
    let (status, _) = ask(&empty).await;
    assert_eq!(status, 200);
    until("three more outcomes", || {
        let log = harness.log(&account);
        (2..=4).all(|id| notified(&log, id).is_some())
    })
    .await;
    let log = harness.log(&account);
    assert!(
        notified(&log, 2).unwrap().contains(r#""duplicates":1"#),
        "{log:?}"
    );
    assert!(
        notified(&log, 3).unwrap().contains(r#""filtered":1"#),
        "{log:?}"
    );
    assert!(
        notified(&log, 4)
            .unwrap()
            .starts_with(&format!("notified {}:400 ", NOTIFY_IDS + 4)),
        "{log:?}"
    );
    harness.supervisor.deliver_pushes().await;
    assert!(kept.0.lock().unwrap().is_empty(), "nothing more went out");
    harness.stop().await;
}
