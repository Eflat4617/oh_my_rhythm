//! The real supervisor and two real cores (PHASE8-PLAN §3, K2's evidence):
//! `rhythm-sync-server serve --core-host` on loopback in a temporary folder,
//! two accounts with their cores, and devices that log in over HTTP and sync
//! with the app's own rounds. Two devices and the core converge (I6), each
//! core holds only its account's records, a key supplied reaches the core
//! and reads `needed` after the core or the supervisor restarts, and no
//! file, process environment or command line holds the account key.
//!
//! Ignored by default: it needs both binaries,
//! `cargo build -p rhythm-sync-server -p rhythm-core-host`, named by
//! `RHYTHM_SYNC_SERVER_BIN` and `RHYTHM_CORE_HOST_BIN`, and runs for about
//! a minute (a core that dies starts again after 30 seconds). Run it with
//! `cargo test -p rhythm --no-default-features --features headless
//! core_host_end_to_end -- --ignored --nocapture`. It prints the cores'
//! memory. Devices log in here by hand: the app's account mode (B34) is not
//! used.
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rhythm_device_sync::account::{AccountKey, Derived, Kdf, Salt, WrappedKey};
use rhythm_device_sync::wire::{AccountStatus, KeyState, LoggedIn};
use serde_json::{json, Value};

use crate::device_sync::commands::{check, merge, now};
use crate::device_sync::http::Clients;
use crate::device_sync::link::Link;
use crate::device_sync::origin::Origin;
use crate::device_sync::runner::{DeviceSync, DeviceSyncChanged, DeviceSyncStatus, Events};
use crate::device_sync::token::{Token, TokenVault};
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

/// A device that logged in to an account, syncing over HTTP.
struct HttpDevice {
    sync: Arc<DeviceSync<Link>>,
    store: Arc<Mutex<Store>>,
    _directory: tempfile::TempDir,
}

impl HttpDevice {
    async fn new(scratch: &Path, origin: &Origin, logged_in: &LoggedIn, name: &str) -> Self {
        let directory = tempfile::tempdir_in(scratch).unwrap();
        let (ports, _clock) = PlannerPorts::pinned("Asia/Seoul");
        let store =
            Store::open_with_ports(&directory.path().join("rhythm.sqlite3"), ports).unwrap();
        store.set_enabled(crate::extensions::PLANNER, true).unwrap();
        assert!(store
            .device_sync_pair(origin.as_str(), &logged_in.space, &logged_in.epoch, name)
            .unwrap());
        let store = Arc::new(Mutex::new(store));
        let sync = Arc::new(DeviceSync::new(
            Link::Https(Clients::new().unwrap()),
            TokenVault::memory(),
            store.clone(),
            directory.path().to_path_buf(),
            Arc::new(AdmissionGate::default()),
            Box::new(Quiet),
        ));
        sync.tokens
            .save(origin.as_str(), &Token::parse(&logged_in.token).unwrap())
            .unwrap();
        assert_eq!(merge(&sync).await.unwrap().state, "on");
        Self {
            sync,
            store,
            _directory: directory,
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

    async fn same(&self) -> bool {
        now(&self.sync).await.unwrap();
        check(&self.sync).await.unwrap().result == "same"
    }
}

fn binary(variable: &str) -> PathBuf {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("{variable} must name the binary (see this test's module)"))
}

/// One CLI command of the supervisor's; its standard output.
fn cli(program: &Path, args: &[&str]) -> String {
    let output = Command::new(program)
        .args(args)
        .env_clear()
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

struct Supervisor {
    child: Child,
    origin: Origin,
}

impl Supervisor {
    /// Serves on `port`, or a free one: a restart keeps the port, which
    /// the devices know as the server's address.
    async fn start(
        program: &Path,
        core: &Path,
        data: &Path,
        pepper: &Path,
        log: &Path,
        port: Option<u16>,
    ) -> Self {
        Self::start_with(program, core, data, pepper, log, port, &[], &[]).await
    }

    /// As [`Supervisor::start`], with more arguments and variables.
    #[allow(clippy::too_many_arguments)]
    async fn start_with(
        program: &Path,
        core: &Path,
        data: &Path,
        pepper: &Path,
        log: &Path,
        port: Option<u16>,
        args: &[&Path],
        envs: &[(&str, &Path)],
    ) -> Self {
        let port = port.unwrap_or_else(|| {
            std::net::TcpListener::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap()
                .port()
        });
        let listen = format!("127.0.0.1:{port}");
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .unwrap();
        let child = Command::new(program)
            .args(["serve", "--listen", &listen, "--data-dir"])
            .arg(data)
            .arg("--pepper")
            .arg(pepper)
            .arg("--core-host")
            .arg(core)
            .args(args)
            .env_clear()
            .env("RHYTHM_SYNC_LOG", "info")
            .envs(envs.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .unwrap();
        let origin = Origin::parse(&format!("http://{listen}")).unwrap();
        let supervisor = Self { child, origin };
        let started = &supervisor;
        until(
            "the supervisor",
            Duration::from_secs(20),
            move || async move { started.call("GET", "/healthz", None, None).await.0 == 200 },
        )
        .await;
        supervisor
    }

    async fn call(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (u16, Value) {
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let url = format!("{}{path}", self.origin.as_str());
        let mut request = match method {
            "GET" => client.get(url),
            _ => client.post(url),
        };
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        if let Some(body) = body {
            request = request
                .header("content-type", "application/json")
                .body(serde_json::to_vec(&body).unwrap());
        }
        match request.send().await {
            Ok(response) => {
                let status = response.status().as_u16();
                let bytes = response.bytes().await.unwrap_or_default();
                (
                    status,
                    serde_json::from_slice(&bytes).unwrap_or(Value::Null),
                )
            }
            Err(_) => (0, Value::Null),
        }
    }

    /// Supplies `key` as a device's runner does: a core that is starting
    /// answers 503, and the device tries again.
    async fn supply(&self, token: &str, key: &AccountKey) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let (status, body) = self
                .call("POST", "/v1/key", Some(token), Some(json!({"key": key})))
                .await;
            if status == 200 {
                assert_eq!(body["key"].as_str(), Some("held"));
                return;
            }
            assert_eq!(
                (status, body["code"].as_str()),
                (503, Some("unavailable")),
                "{body}"
            );
            assert!(Instant::now() < deadline, "the core never took the key");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    async fn key(&self, token: &str) -> KeyState {
        let (status, body) = self.call("GET", "/v1/status", Some(token), None).await;
        assert_eq!(status, 200, "{body}");
        serde_json::from_value::<AccountStatus>(body).unwrap().key
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn port(&self) -> u16 {
        url::Url::parse(self.origin.as_str())
            .unwrap()
            .port()
            .unwrap()
    }

    /// SIGTERM, as systemd stops it; its cores stop with it.
    fn stop(mut self) {
        let cores = children(self.pid());
        assert!(Command::new("kill")
            .args(["-TERM", &self.pid().to_string()])
            .status()
            .unwrap()
            .success());
        let deadline = Instant::now() + Duration::from_secs(40);
        loop {
            if self.child.try_wait().unwrap().is_some() {
                break;
            }
            assert!(Instant::now() < deadline, "the supervisor did not stop");
            std::thread::sleep(Duration::from_millis(50));
        }
        for pid in cores {
            assert!(!alive(pid), "core {pid} outlived its supervisor");
        }
    }
}

/// A test that fails stops its supervisor too (SIGTERM, so its cores and
/// engine go with it); one stopped already is left alone.
impl Drop for Supervisor {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(None)) {
            return;
        }
        let _ = Command::new("kill")
            .args(["-TERM", &self.child.id().to_string()])
            .status();
        let deadline = Instant::now() + Duration::from_secs(40);
        while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

async fn until<F: std::future::Future<Output = bool>>(
    what: &str,
    limit: Duration,
    mut done: impl FnMut() -> F,
) {
    let deadline = Instant::now() + limit;
    while !done().await {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The processes whose parent is `parent`.
fn children(parent: u32) -> Vec<u32> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir("/proc").unwrap() {
        let name = entry.unwrap().file_name();
        let Some(pid) = name.to_str().and_then(|name| name.parse::<u32>().ok()) else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        // "pid (comm) state ppid …": comm may hold spaces.
        let Some(rest) = stat.rsplit_once(')').map(|(_, rest)| rest) else {
            continue;
        };
        let fields: Vec<&str> = rest.split_whitespace().collect();
        if fields.get(1).and_then(|ppid| ppid.parse::<u32>().ok()) == Some(parent)
            && fields.first() != Some(&"Z")
        {
            found.push(pid);
        }
    }
    found.sort_unstable();
    found
}

fn alive(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(')')
            .is_some_and(|(_, rest)| !rest.trim_start().starts_with('Z'))
    })
}

fn rss_kib(pid: u32) -> u64 {
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))
        .and_then(|value| value.trim().trim_end_matches("kB").trim().parse().ok())
        .unwrap()
}

/// The files under `root` that hold any of `needles`.
fn files_holding(root: &Path, needles: &[&[u8]]) -> Vec<String> {
    let mut found = Vec::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                let bytes = std::fs::read(&path).unwrap_or_default();
                if needles
                    .iter()
                    .any(|needle| bytes.windows(needle.len()).any(|window| window == *needle))
                {
                    found.push(path.display().to_string());
                }
            }
        }
    }
    found
}

/// Whether `account`'s core profile holds exactly the space's records, read
/// from its file while the core runs.
async fn core_converged(supervisor: &Supervisor, data: &Path, account: &str, token: &str) -> bool {
    let (status, body) = supervisor
        .call("GET", "/v1/status", Some(token), None)
        .await;
    if status != 200 {
        return false;
    }
    let status: AccountStatus = serde_json::from_value(body).unwrap();
    let path = data
        .join("accounts")
        .join(account)
        .join("core")
        .join("rhythm.sqlite3");
    let Ok(connection) =
        rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
    else {
        return false;
    };
    let Ok((digest, _)) = crate::device_sync::records::local_digest(&connection) else {
        return false;
    };
    let cursor: i64 = connection
        .query_row(
            "SELECT cursor FROM device_sync_config WHERE id=1",
            [],
            |row| row.get(0),
        )
        .unwrap_or(-1);
    digest == status.status.digest && u64::try_from(cursor).ok() == Some(status.status.head)
}

fn task_ids(data: &Path, account: &str) -> Vec<String> {
    let path = data
        .join("accounts")
        .join(account)
        .join("core")
        .join("rhythm.sqlite3");
    let connection =
        rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let mut statement = connection
        .prepare("SELECT id FROM task ORDER BY id")
        .unwrap();
    let ids = statement
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    ids
}

struct Account {
    id: String,
    code: String,
}

fn add(server: &Path, data: &Path, pepper: &Path, name: &str) -> Account {
    let printed = cli(
        server,
        &[
            "account",
            "add",
            name,
            "--data-dir",
            data.to_str().unwrap(),
            "--pepper",
            pepper.to_str().unwrap(),
        ],
    );
    let first = printed.lines().next().unwrap();
    let id = first
        .rsplit_once('(')
        .and_then(|(_, rest)| rest.strip_suffix(')'))
        .unwrap()
        .to_owned();
    let code = printed
        .lines()
        .find_map(|line| line.strip_prefix("Invitation code: "))
        .unwrap()
        .to_owned();
    Account { id, code }
}

async fn redeem(
    supervisor: &Supervisor,
    name: &str,
    code: &str,
    seed: u8,
    key: &AccountKey,
) -> LoggedIn {
    let derived = Derived::from_master(&[seed; 32]).unwrap();
    let (status, body) = supervisor
        .call(
            "POST",
            "/v1/invites/redeem",
            None,
            Some(json!({
                "name": name,
                "code": code,
                "salt": Salt::from_bytes([seed; 16]),
                "kdf": Kdf::CURRENT,
                "auth": derived.auth,
                // A stand-in for the key sealed with `unlock`: not the key.
                "wrapped_key": WrappedKey::new(vec![0x5a; 60]).unwrap(),
                "key_commit": key.commit(),
                "device_name": "노트북",
                "platform": "linux",
            })),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    serde_json::from_value(body).unwrap()
}

async fn login(supervisor: &Supervisor, name: &str, seed: u8, device: &str) -> LoggedIn {
    let derived = Derived::from_master(&[seed; 32]).unwrap();
    let (status, body) = supervisor
        .call(
            "POST",
            "/v1/login",
            None,
            Some(json!({"name": name, "auth": derived.auth, "device_name": device, "platform": "android"})),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    serde_json::from_value(body).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs both binaries; see the module"]
#[allow(clippy::too_many_lines)]
async fn core_host_end_to_end() {
    let server = binary("RHYTHM_SYNC_SERVER_BIN");
    let core = binary("RHYTHM_CORE_HOST_BIN");
    let scratch_root = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(std::env::temp_dir, |target| {
            PathBuf::from(target).join("tmp")
        });
    std::fs::create_dir_all(&scratch_root).unwrap();
    let scratch = tempfile::tempdir_in(&scratch_root).unwrap();
    let root = scratch.path();
    let data = root.join("data");
    let pepper = root.join("pepper");
    let log = root.join("server.log");
    let path = |path: &Path| path.to_str().unwrap().to_owned();
    cli(
        &server,
        &[
            "init",
            "--accounts",
            "--data-dir",
            &path(&data),
            "--pepper",
            &path(&pepper),
        ],
    );
    let minji = add(&server, &data, &pepper, "minji");
    let seoyeon = add(&server, &data, &pepper, "seoyeon");
    let minji_key = AccountKey::from_bytes([0x4b; 32]);
    let seoyeon_key = AccountKey::from_bytes([0x5c; 32]);

    let supervisor = Supervisor::start(&server, &core, &data, &pepper, &log, None).await;
    let laptop_login = redeem(&supervisor, "minji", &minji.code, 1, &minji_key).await;
    let phone_login = login(&supervisor, "minji", 1, "휴대폰").await;
    let other_login = redeem(&supervisor, "seoyeon", &seoyeon.code, 2, &seoyeon_key).await;
    let pid = supervisor.pid();
    until("two cores", Duration::from_secs(30), move || async move {
        children(pid).len() == 2
    })
    .await;

    // Two devices and the core converge (I6), and the other account's core
    // holds its own records only.
    let laptop = HttpDevice::new(root, &supervisor.origin, &laptop_login, "노트북").await;
    let phone = HttpDevice::new(root, &supervisor.origin, &phone_login, "휴대폰").await;
    let other = HttpDevice::new(root, &supervisor.origin, &other_login, "노트북").await;
    let report = laptop.task("보고서 초안");
    laptop.task("발표 연습");
    now(&laptop.sync).await.unwrap();
    phone.task("과제 제출");
    now(&phone.sync).await.unwrap();
    let groceries = other.task("장보기");
    now(&other.sync).await.unwrap();
    until("minji's core", Duration::from_secs(60), || {
        core_converged(&supervisor, &data, &minji.id, &laptop_login.token)
    })
    .await;
    until("seoyeon's core", Duration::from_secs(60), || {
        core_converged(&supervisor, &data, &seoyeon.id, &other_login.token)
    })
    .await;
    assert!(laptop.same().await && phone.same().await && other.same().await);
    let minji_tasks = task_ids(&data, &minji.id);
    assert_eq!(minji_tasks.len(), 3, "{minji_tasks:?}");
    assert!(minji_tasks.contains(&report) && !minji_tasks.contains(&groceries));
    assert_eq!(task_ids(&data, &seoyeon.id), vec![groceries.clone()]);
    let cores = children(supervisor.pid());
    let memory: Vec<u64> = cores.iter().map(|pid| rss_kib(*pid)).collect();
    eprintln!(
        "memory after the first sync: supervisor {} KiB, cores {memory:?} KiB",
        rss_kib(supervisor.pid())
    );

    // A key supplied reaches minji's core; seoyeon's stays needed.
    assert_eq!(supervisor.key(&laptop_login.token).await, KeyState::Needed);
    supervisor.supply(&phone_login.token, &minji_key).await;
    assert_eq!(supervisor.key(&laptop_login.token).await, KeyState::Held);
    assert_eq!(supervisor.key(&other_login.token).await, KeyState::Needed);
    let (status, _) = supervisor
        .call(
            "POST",
            "/v1/key",
            Some(&other_login.token),
            Some(json!({"key": minji_key})),
        )
        .await;
    assert_eq!(status, 409);

    // Neither the key nor a device token is in any file, nor in a core's
    // environment or command line.
    let hex = minji_key.to_hex();
    let needles: [&[u8]; 4] = [
        hex.as_bytes(),
        minji_key.bytes(),
        laptop_login.token.as_bytes(),
        phone_login.token.as_bytes(),
    ];
    let scan = |when: &str, supervisor: u32| {
        let found = files_holding(root, &needles);
        assert!(found.is_empty(), "{when}: a secret is in {found:?}");
        for pid in children(supervisor).into_iter().chain([supervisor]) {
            for part in ["environ", "cmdline"] {
                let bytes = std::fs::read(format!("/proc/{pid}/{part}")).unwrap_or_default();
                assert!(
                    !needles
                        .iter()
                        .any(|needle| bytes.windows(needle.len()).any(|window| window == *needle)),
                    "{when}: a secret is in /proc/{pid}/{part}"
                );
            }
        }
    };
    scan("with the key held", supervisor.pid());

    // The core dies: the key is needed again, and the core starts again
    // after 30 seconds.
    let before = children(supervisor.pid());
    let minji_core = before
        .iter()
        .copied()
        .find(|pid| {
            std::fs::read(format!("/proc/{pid}/cmdline"))
                .unwrap_or_default()
                .windows(minji.id.len())
                .any(|window| window == minji.id.as_bytes())
        })
        .unwrap();
    assert!(Command::new("kill")
        .args(["-KILL", &minji_core.to_string()])
        .status()
        .unwrap()
        .success());
    let watched = &supervisor;
    let token = laptop_login.token.as_str();
    until(
        "the key to be needed",
        Duration::from_secs(10),
        move || async move { watched.key(token).await == KeyState::Needed },
    )
    .await;
    let killed_at = Instant::now();
    let pid = supervisor.pid();
    until(
        "the core again",
        Duration::from_secs(90),
        move || async move {
            let now = children(pid);
            now.len() == 2 && !now.contains(&minji_core)
        },
    )
    .await;
    eprintln!("the core started again after {:?}", killed_at.elapsed());
    assert!(killed_at.elapsed() >= Duration::from_secs(25));
    assert_eq!(supervisor.key(&laptop_login.token).await, KeyState::Needed);
    supervisor.supply(&laptop_login.token, &minji_key).await;
    assert_eq!(supervisor.key(&laptop_login.token).await, KeyState::Held);
    // It still follows the space.
    let practice = phone.task("발표 연습 2");
    now(&phone.sync).await.unwrap();
    until(
        "minji's core after its restart",
        Duration::from_secs(60),
        || core_converged(&supervisor, &data, &minji.id, &laptop_login.token),
    )
    .await;
    assert!(task_ids(&data, &minji.id).contains(&practice));

    // The supervisor restarts: every key is needed until a device supplies
    // it again, and nothing else is lost.
    let port = supervisor.port();
    supervisor.stop();
    let supervisor = Supervisor::start(&server, &core, &data, &pepper, &log, Some(port)).await;
    let pid = supervisor.pid();
    until("two cores", Duration::from_secs(30), move || async move {
        children(pid).len() == 2
    })
    .await;
    assert_eq!(supervisor.key(&laptop_login.token).await, KeyState::Needed);
    assert_eq!(supervisor.key(&other_login.token).await, KeyState::Needed);
    supervisor.supply(&other_login.token, &seoyeon_key).await;
    assert_eq!(supervisor.key(&other_login.token).await, KeyState::Held);
    assert_eq!(supervisor.key(&laptop_login.token).await, KeyState::Needed);
    laptop.task("마지막 확인");
    now(&laptop.sync).await.unwrap();
    until(
        "minji's core after the supervisor's restart",
        Duration::from_secs(60),
        || core_converged(&supervisor, &data, &minji.id, &laptop_login.token),
    )
    .await;
    assert!(laptop.same().await && phone.same().await);
    let memory: Vec<u64> = children(supervisor.pid())
        .iter()
        .map(|pid| rss_kib(*pid))
        .collect();
    eprintln!(
        "memory after the restart: supervisor {} KiB, cores {memory:?} KiB",
        rss_kib(supervisor.pid())
    );
    scan("after the restart", supervisor.pid());
    supervisor.stop();
    // The supervisor's log names no account, token or key either.
    let logged = std::fs::read(&log).unwrap();
    for needle in needles
        .iter()
        .chain([&b"minji"[..], &b"seoyeon"[..]].iter())
    {
        assert!(
            !logged.windows(needle.len()).any(|window| window == *needle),
            "the log holds a secret or a name"
        );
    }
    let lines = String::from_utf8_lossy(&logged).lines().count();
    eprintln!("the supervisor's log: {lines} lines, no secret or name");
}

/// A scripted eClass on loopback for the cores built with `test-eclass`:
/// each login (a request without a session of ours) gets its own scripted
/// fake (`archive::cybercampus::tests::Fake`), named by a cookie of ours, and
/// every request's time is kept.
#[derive(Default)]
struct LoopbackEclass {
    fakes: Mutex<Vec<Arc<crate::archive::cybercampus::tests::Fake>>>,
    times: Mutex<Vec<Instant>>,
    /// While set, the courses list no assignments and the TODO list is
    /// empty: a later fetch without it brings new 과제·마감 items.
    no_tasks: std::sync::atomic::AtomicBool,
}

const OURS: &str = "RHYTHMTEST";

impl LoopbackEclass {
    async fn serve(self: &Arc<Self>) -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let eclass = self.clone();
        let router = axum::Router::new().fallback(move |request: axum::extract::Request| {
            let eclass = eclass.clone();
            async move { eclass.answer(request).await }
        });
        tokio::spawn(async move { axum::serve(listener, router).await });
        port
    }

    async fn answer(&self, request: axum::extract::Request) -> axum::response::Response {
        use crate::archive::cybercampus::client::{Http as _, Method as EclassMethod};
        self.times.lock().unwrap().push(Instant::now());
        let (parts, body) = request.into_parts();
        let url = url::Url::parse(&format!(
            "https://eclass.sogang.ac.kr{}",
            parts.uri.path_and_query().map_or("/", |path| path.as_str())
        ))
        .unwrap();
        let bytes = axum::body::to_bytes(body, 1 << 20).await.unwrap();
        if self.no_tasks.load(std::sync::atomic::Ordering::Acquire)
            && matches!(
                url.path(),
                "/ilos/cls/st/activity/activity_list.acl" | "/ilos/mp/todo_list.acl"
            )
        {
            return axum::response::Response::builder()
                .status(200)
                .header("content-type", "text/html; charset=utf-8")
                .body(axum::body::Body::from(
                    "<div class=\"activity_list\"></div>",
                ))
                .unwrap();
        }
        let method = if parts.method == axum::http::Method::POST {
            EclassMethod::Post(url::form_urlencoded::parse(&bytes).into_owned().collect())
        } else {
            EclassMethod::Get
        };
        let cookies: Vec<String> = parts
            .headers
            .get("cookie")
            .and_then(|value| value.to_str().ok())
            .map(|value| value.split("; ").map(str::to_owned).collect())
            .unwrap_or_default();
        let ours = cookies.iter().find_map(|cookie| {
            cookie
                .strip_prefix(&format!("{OURS}="))
                .and_then(|n| n.parse::<usize>().ok())
        });
        let theirs: Vec<&String> = cookies
            .iter()
            .filter(|cookie| !cookie.starts_with(&format!("{OURS}=")))
            .collect();
        let (index, fake) = {
            let mut fakes = self.fakes.lock().unwrap();
            match ours.filter(|index| *index < fakes.len()) {
                Some(index) => (index, fakes[index].clone()),
                None => {
                    fakes.push(Arc::new(crate::archive::cybercampus::tests::Fake::default()));
                    (fakes.len() - 1, fakes.last().unwrap().clone())
                }
            }
        };
        let cookie = (!theirs.is_empty()).then(|| {
            theirs
                .iter()
                .map(|cookie| cookie.as_str())
                .collect::<Vec<_>>()
                .join("; ")
        });
        let answered = fake
            .send(
                &url,
                &method,
                cookie,
                64 << 20,
                &std::sync::atomic::AtomicBool::new(false),
            )
            .await
            .unwrap();
        let mut response = axum::response::Response::builder().status(answered.status);
        if let Some(location) = &answered.location {
            response = response.header("location", location);
        }
        if let Some(mime) = &answered.mime {
            response = response.header("content-type", mime);
        }
        for (name, value) in &answered.cookies {
            response = response.header("set-cookie", format!("{name}={value}"));
        }
        if ours != Some(index) {
            response = response.header("set-cookie", format!("{OURS}={index}"));
        }
        response
            .body(axum::body::Body::from(answered.bytes))
            .unwrap()
    }

    fn requests(&self) -> usize {
        self.times.lock().unwrap().len()
    }
}

/// The scripted eClass on loopback for `scripts/real-app-check.mjs
/// --scenario campus` (B35), the app's 사이버캠퍼스 with an account's real
/// supervisor and core: prints `eclass <port>` and serves until the check
/// kills it. Never part of a test run (ignored).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "serves until killed: scripts/real-app-check.mjs --scenario campus starts it"]
async fn loopback_eclass_for_the_real_app_check() {
    let eclass = Arc::new(LoopbackEclass::default());
    let port = eclass.serve().await;
    println!("eclass {port}");
    std::io::Write::flush(&mut std::io::stdout()).unwrap();
    std::future::pending::<()>().await;
}

/// The core process of the account `account`.
fn core_of(supervisor: &Supervisor, account: &str) -> Option<u32> {
    children(supervisor.pid()).into_iter().find(|pid| {
        std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|line| {
            line.windows(account.len())
                .any(|window| window == account.as_bytes())
        })
    })
}

async fn core_job(
    supervisor: &Supervisor,
    method: &str,
    path: &str,
    token: &str,
    body: Option<Value>,
) -> (u16, Value) {
    supervisor.call(method, path, Some(token), body).await
}

async fn campus_state(supervisor: &Supervisor, token: &str) -> String {
    let (status, body) = core_job(supervisor, "GET", "/v1/core/status", token, None).await;
    if status != 200 {
        return format!("http {status}");
    }
    body["cybercampus"]["state"]
        .as_str()
        .unwrap_or("-")
        .to_owned()
}

fn course_notices(device: &HttpDevice) -> Vec<(String, rhythm_device_sync::Body)> {
    let store = device.store.lock().unwrap();
    crate::device_sync::records::tests::projection(&store)
        .into_iter()
        .filter(|((kind, _), _)| kind == "course_notice")
        .map(|((_, key), body)| (key, body))
        .collect()
}

/// K3 with the real processes (PHASE8-PLAN §3, K3's evidence): devices seal
/// the eClass login and put it on the server, supply the key, and the
/// accounts' cores fetch from a scripted eClass on loopback, all their
/// requests a turn apart (700 ms between any two, both accounts together);
/// the account's other device gets the tasks and the course notices, and a
/// notice's file by its hash (another account's token gets 404); the core
/// started again waits for the key, and fetches once it is supplied again.
///
/// Ignored like `core_host_end_to_end`: the core host must be built with
/// the scripted eClass, `cargo build -p rhythm-sync-server -p rhythm-core-host
/// --features rhythm-core-host/test-eclass`, then `cargo test -p rhythm
/// --no-default-features --features headless cybercampus_end_to_end --
/// --ignored --nocapture` with the same two variables. About two minutes
/// (a core started again waits 30 seconds).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs both binaries, the core host with test-eclass; see the test"]
#[allow(clippy::too_many_lines)]
async fn cybercampus_end_to_end() {
    let server = binary("RHYTHM_SYNC_SERVER_BIN");
    let core = binary("RHYTHM_CORE_HOST_BIN");
    let scratch_root = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(std::env::temp_dir, |target| {
            PathBuf::from(target).join("tmp")
        });
    std::fs::create_dir_all(&scratch_root).unwrap();
    let scratch = tempfile::tempdir_in(&scratch_root).unwrap();
    let root = scratch.path();
    let data = root.join("data");
    let pepper = root.join("pepper");
    let log = root.join("server.log");
    let path = |path: &Path| path.to_str().unwrap().to_owned();
    let eclass = Arc::new(LoopbackEclass::default());
    let port = eclass.serve().await;
    // The supervisor runs the core host as it is told; the script adds the
    // scripted eClass's port.
    let wrapper = root.join("core-host.sh");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nexec '{}' --test-eclass {port} \"$@\"\n",
            core.display()
        ),
    )
    .unwrap();
    assert!(Command::new("chmod")
        .arg("700")
        .arg(&wrapper)
        .status()
        .unwrap()
        .success());
    cli(
        &server,
        &[
            "init",
            "--accounts",
            "--data-dir",
            &path(&data),
            "--pepper",
            &path(&pepper),
        ],
    );
    let minji = add(&server, &data, &pepper, "minji");
    let seoyeon = add(&server, &data, &pepper, "seoyeon");
    let minji_key = AccountKey::from_bytes([0x4b; 32]);
    let seoyeon_key = AccountKey::from_bytes([0x5c; 32]);
    let supervisor = Supervisor::start(&server, &wrapper, &data, &pepper, &log, None).await;
    let laptop_login = redeem(&supervisor, "minji", &minji.code, 1, &minji_key).await;
    let phone_login = login(&supervisor, "minji", 1, "휴대폰").await;
    let other_login = redeem(&supervisor, "seoyeon", &seoyeon.code, 2, &seoyeon_key).await;
    let laptop = HttpDevice::new(root, &supervisor.origin, &laptop_login, "노트북").await;
    let phone = HttpDevice::new(root, &supervisor.origin, &phone_login, "휴대폰").await;
    let other = HttpDevice::new(root, &supervisor.origin, &other_login, "노트북").await;

    // 사이버캠퍼스 on in both accounts' settings, and the login sealed and put
    // on the server (what B35's 로그인을 서버에 맡기기 will do).
    let login_json = br#"{"id":"20990001","password":"right"}"#;
    for (device, logged_in, key) in [
        (&laptop, &laptop_login, &minji_key),
        (&other, &other_login, &seoyeon_key),
    ] {
        {
            let store = device.store.lock().unwrap();
            store.catalog(&crate::archive::definitions()).unwrap();
            store
                .set_enabled(crate::extensions::CYBERCAMPUS, true)
                .unwrap();
            store
                .subscribe(crate::archive::cybercampus::SOURCE_ID, true)
                .unwrap();
        }
        now(&device.sync).await.unwrap();
        let sealed = crate::device_sync::account::secret::seal(
            key,
            &logged_in.account,
            logged_in.key_version,
            "cybercampus",
            login_json,
        )
        .unwrap();
        let (status, body) = supervisor
            .call(
                "POST",
                "/v1/secrets",
                Some(&logged_in.token),
                Some(json!({"name": "cybercampus", "ciphertext": sealed})),
            )
            .await;
        assert_eq!(status, 200, "{body}");
    }
    // The cores read the settings and hold the login, and wait for the key.
    for token in [&laptop_login.token, &other_login.token] {
        until(
            "the login waiting for the key",
            Duration::from_secs(60),
            || async { campus_state(&supervisor, token).await == "waiting_for_key" },
        )
        .await;
        let (status, body) = core_job(
            &supervisor,
            "POST",
            "/v1/core/cybercampus/refresh",
            token,
            None,
        )
        .await;
        assert_eq!(
            (status, body["state"].as_str()),
            (200, Some("waiting_for_key")),
            "{body}"
        );
    }
    assert_eq!(
        eclass.requests(),
        0,
        "nothing went to eClass without the key"
    );

    // The keys: both accounts fetch at once, a turn apart.
    supervisor.supply(&laptop_login.token, &minji_key).await;
    supervisor.supply(&other_login.token, &seoyeon_key).await;
    for token in [&laptop_login.token, &other_login.token] {
        until("the key at the core", Duration::from_secs(30), || async {
            campus_state(&supervisor, token).await == "idle"
        })
        .await;
    }
    let (one, two) = tokio::join!(
        core_job(
            &supervisor,
            "POST",
            "/v1/core/cybercampus/refresh",
            &laptop_login.token,
            None
        ),
        core_job(
            &supervisor,
            "POST",
            "/v1/core/cybercampus/refresh",
            &other_login.token,
            None
        ),
    );
    assert_eq!((one.0, two.0), (200, 200), "{} {}", one.1, two.1);
    for token in [&laptop_login.token, &other_login.token] {
        until("the fetch", Duration::from_secs(180), || async {
            campus_state(&supervisor, token).await == "idle"
        })
        .await;
    }
    let mut times = eclass.times.lock().unwrap().clone();
    times.sort_unstable();
    let gaps: Vec<Duration> = times.windows(2).map(|pair| pair[1] - pair[0]).collect();
    let shortest = gaps.iter().min().copied().unwrap();
    println!(
        "eClass: {} requests from two accounts' cores, the shortest gap {} ms",
        times.len(),
        shortest.as_millis()
    );
    assert!(times.len() > 10, "{}", times.len());
    // Granted 700 ms apart; measured here, a few milliseconds of transport.
    assert!(shortest >= Duration::from_millis(650), "{gaps:?}");
    let (_, status) = core_job(
        &supervisor,
        "GET",
        "/v1/core/status",
        &laptop_login.token,
        None,
    )
    .await;
    assert!(
        status["cybercampus"]["last_success_at"].is_string(),
        "{status}"
    );

    // The phone gets the tasks and the course notices; the other account
    // none of this one's.
    until(
        "the course notices on the phone",
        Duration::from_secs(60),
        || async {
            now(&phone.sync).await.unwrap();
            !course_notices(&phone).is_empty()
                && !phone
                    .store
                    .lock()
                    .unwrap()
                    .cybercampus_tasks()
                    .unwrap()
                    .is_empty()
        },
    )
    .await;
    let notices = course_notices(&phone);
    let files: Vec<Value> = notices
        .iter()
        .flat_map(|(_, body)| {
            serde_json::from_str::<Vec<Value>>(body.fields()["files"].as_str().unwrap()).unwrap()
        })
        .collect();
    let attachment = files
        .iter()
        .find(|file| file["kind"] == "attachment")
        .unwrap();
    let hash = attachment["sha256"].as_str().unwrap().to_owned();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let fetched = client
        .get(format!("{}/v1/files/{hash}", supervisor.origin.as_str()))
        .bearer_auth(&phone_login.token)
        .send()
        .await
        .unwrap();
    assert_eq!(fetched.status(), 200);
    assert_eq!(
        &fetched.bytes().await.unwrap()[..],
        crate::archive::cybercampus::tests::PDF
    );
    // A hash the core never downloaded is 404 (the supervisor's tests hold
    // a file to the account whose token asked, `tests/cores.rs`).
    let (status, _) = core_job(
        &supervisor,
        "GET",
        &format!("/v1/files/{}", "0".repeat(64)),
        &other_login.token,
        None,
    )
    .await;
    assert_eq!(status, 404);

    // The core started again: it waits for the key, then fetches again.
    let pid = core_of(&supervisor, &minji.id).unwrap();
    assert!(Command::new("kill")
        .args(["-KILL", &pid.to_string()])
        .status()
        .unwrap()
        .success());
    until("the core again", Duration::from_secs(60), || async {
        core_of(&supervisor, &minji.id).is_some_and(|again| again != pid)
            && campus_state(&supervisor, &laptop_login.token).await == "waiting_for_key"
    })
    .await;
    let before = eclass.requests();
    let (_, body) = core_job(
        &supervisor,
        "POST",
        "/v1/core/cybercampus/refresh",
        &laptop_login.token,
        None,
    )
    .await;
    assert_eq!(body["state"], "waiting_for_key", "{body}");
    assert_eq!(eclass.requests(), before);
    supervisor.supply(&laptop_login.token, &minji_key).await;
    until(
        "the key at the new core",
        Duration::from_secs(30),
        || async { campus_state(&supervisor, &laptop_login.token).await == "idle" },
    )
    .await;
    let (status, body) = core_job(
        &supervisor,
        "POST",
        "/v1/core/cybercampus/refresh",
        &laptop_login.token,
        None,
    )
    .await;
    assert_eq!(
        (status, body["state"].as_str()),
        (200, Some("running")),
        "{body}"
    );
    until(
        "the fetch after the restart",
        Duration::from_secs(120),
        || async { campus_state(&supervisor, &laptop_login.token).await == "idle" },
    )
    .await;
    assert!(eclass.requests() > before, "it fetched again");

    // No file, environment or command line of the server holds the login or
    // the keys.
    for key in [&minji_key, &seoyeon_key] {
        let found = files_holding(root, &[login_json, key.to_hex().as_bytes(), key.bytes()]);
        assert!(found.is_empty(), "{found:?}");
    }
    for pid in children(supervisor.pid())
        .into_iter()
        .chain([supervisor.pid()])
    {
        for part in ["environ", "cmdline"] {
            let bytes = std::fs::read(format!("/proc/{pid}/{part}")).unwrap_or_default();
            assert!(!bytes
                .windows(login_json.len())
                .any(|window| window == login_json));
        }
    }
    supervisor.stop();
}

/// The fake engine's vector of a classifier input: eight values from its
/// SHA-256, trailing whitespace aside (as `crates/sync-server/tests/
/// embedding.rs`'s), which the supervisor normalizes.
fn fake_vector(text: &str) -> Vec<f32> {
    use sha2::Digest as _;
    sha2::Sha256::digest(text.trim_end().as_bytes())[..8]
        .iter()
        .map(|&byte| f32::from(byte) - 127.5)
        .collect()
}

fn unit(vector: &[f32]) -> Vec<f32> {
    let norm = vector.iter().map(|value| value * value).sum::<f32>().sqrt();
    vector.iter().map(|value| value / norm).collect()
}

/// Not a test: the fake `llama-server` the supervisor runs for
/// `classification_end_to_end`, when it runs this binary as one (its script
/// names the folder: the supervisor clears the engine's environment). It
/// answers `/health` and `/v1/embeddings` on the socket of `--host`, and
/// keeps each request's input count. In an ordinary run it has nothing to
/// do.
#[test]
fn fake_llama_process() {
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    let Some(directory) = std::env::var_os("RHYTHM_FAKE_LLAMA_DIR").map(PathBuf::from) else {
        return;
    };
    let args: Vec<String> = std::fs::read_to_string(directory.join("args"))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    let host = &args[args.iter().position(|arg| arg == "--host").unwrap() + 1];
    let listener = std::os::unix::net::UnixListener::bind(host).unwrap();
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            continue;
        }
        let mut length = 0;
        loop {
            let mut header = String::new();
            if reader.read_line(&mut header).unwrap_or(0) == 0 || header == "\r\n" {
                break;
            }
            if let Some(value) = header.strip_prefix("Content-Length: ") {
                length = value.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        if reader.read_exact(&mut body).is_err() {
            continue;
        }
        let answer = if line.starts_with("GET /health") {
            json!({"status": "ok"})
        } else {
            let request: Value = serde_json::from_slice(&body).unwrap();
            let inputs: Vec<&str> = request["input"]
                .as_array()
                .unwrap()
                .iter()
                .map(|input| input.as_str().unwrap())
                .collect();
            let mut log = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(directory.join("requests"))
                .unwrap();
            writeln!(log, "{}", inputs.len()).unwrap();
            json!({"data": inputs
                .iter()
                .enumerate()
                .map(|(index, input)| json!({"index": index, "embedding": fake_vector(input)}))
                .collect::<Vec<_>>()})
        };
        let answer = answer.to_string();
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{answer}",
            answer.len()
        );
    }
}

/// K4 with the real processes (PHASE8-PLAN §3, K4's evidence): the
/// supervisor runs the shared embedding (a fake `llama-server` and a
/// stand-in model) and an account's core; the core fetches from a scripted
/// eClass, sends its notices to the embedding over its link, and the
/// account's phone gets each `course_notice` with the class the
/// supervisor's scoring gives it. No notice's text reaches the
/// supervisor's log.
///
/// Ignored like `cybercampus_end_to_end`: build both binaries with their
/// test features, `cargo build -p rhythm-sync-server -p rhythm-core-host
/// --features rhythm-sync-server/test-embedding,rhythm-core-host/test-eclass`,
/// then `cargo test -p rhythm --no-default-features --features headless
/// classification_end_to_end -- --ignored --nocapture` with the same two
/// variables. About half a minute.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs both binaries with their test features; see the test"]
#[allow(clippy::too_many_lines)]
async fn classification_end_to_end() {
    let server = binary("RHYTHM_SYNC_SERVER_BIN");
    let core = binary("RHYTHM_CORE_HOST_BIN");
    let scratch_root = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(std::env::temp_dir, |target| {
            PathBuf::from(target).join("tmp")
        });
    std::fs::create_dir_all(&scratch_root).unwrap();
    let scratch = tempfile::tempdir_in(&scratch_root).unwrap();
    let root = scratch.path();
    let data = root.join("data");
    let pepper = root.join("pepper");
    let log = root.join("server.log");
    let path = |path: &Path| path.to_str().unwrap().to_owned();
    let executable = |file: &Path, script: String| {
        std::fs::write(file, script).unwrap();
        assert!(Command::new("chmod")
            .arg("700")
            .arg(file)
            .status()
            .unwrap()
            .success());
    };
    let eclass = Arc::new(LoopbackEclass::default());
    let port = eclass.serve().await;
    let wrapper = root.join("core-host.sh");
    executable(
        &wrapper,
        format!(
            "#!/bin/sh\nexec '{}' --test-eclass {port} \"$@\"\n",
            core.display()
        ),
    );
    let fake = root.join("fake-llama");
    std::fs::create_dir_all(&fake).unwrap();
    let llama = root.join("llama-server.sh");
    executable(
        &llama,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{fake}/args'\nRHYTHM_FAKE_LLAMA_DIR='{fake}' exec '{test}' headless::e2e_tests::fake_llama_process --exact --nocapture --test-threads=1\n",
            fake = fake.display(),
            test = std::env::current_exe().unwrap().display()
        ),
    );
    cli(
        &server,
        &[
            "init",
            "--accounts",
            "--data-dir",
            &path(&data),
            "--pepper",
            &path(&pepper),
        ],
    );
    // The stand-in model where `model install` puts the pinned one.
    let model_bytes = b"GGUF the end-to-end test's stand-in embedding model";
    let model = {
        use sha2::Digest as _;
        sha2::Sha256::digest(model_bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    let stand_in = root.join("model.gguf");
    std::fs::write(&stand_in, model_bytes).unwrap();
    let models = data.join("embedding").join("models");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join(format!("{model}.gguf")), model_bytes).unwrap();
    let minji = add(&server, &data, &pepper, "minji");
    let key = AccountKey::from_bytes([0x6d; 32]);
    let supervisor = Supervisor::start_with(
        &server,
        &wrapper,
        &data,
        &pepper,
        &log,
        None,
        &[Path::new("--llama"), &llama],
        &[("RHYTHM_SYNC_TEST_MODEL", &stand_in)],
    )
    .await;
    let laptop_login = redeem(&supervisor, "minji", &minji.code, 1, &key).await;
    let phone_login = login(&supervisor, "minji", 1, "휴대폰").await;
    let laptop = HttpDevice::new(root, &supervisor.origin, &laptop_login, "노트북").await;
    let phone = HttpDevice::new(root, &supervisor.origin, &phone_login, "휴대폰").await;
    {
        let store = laptop.store.lock().unwrap();
        store.catalog(&crate::archive::definitions()).unwrap();
        store
            .set_enabled(crate::extensions::CYBERCAMPUS, true)
            .unwrap();
        store
            .subscribe(crate::archive::cybercampus::SOURCE_ID, true)
            .unwrap();
    }
    now(&laptop.sync).await.unwrap();
    let sealed = crate::device_sync::account::secret::seal(
        &key,
        &laptop_login.account,
        laptop_login.key_version,
        "cybercampus",
        br#"{"id":"20990001","password":"right"}"#,
    )
    .unwrap();
    let (status, body) = supervisor
        .call(
            "POST",
            "/v1/secrets",
            Some(&laptop_login.token),
            Some(json!({"name": "cybercampus", "ciphertext": sealed})),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    supervisor.supply(&laptop_login.token, &key).await;
    // Asked once a second: a device has 120 requests a minute.
    let idle = || async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        campus_state(&supervisor, &laptop_login.token).await == "idle"
    };
    until("the key at the core", Duration::from_secs(60), idle).await;
    let (status, body) = core_job(
        &supervisor,
        "POST",
        "/v1/core/cybercampus/refresh",
        &laptop_login.token,
        None,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    until("the fetch", Duration::from_secs(120), idle).await;

    // The phone gets every course notice with its class.
    until(
        "the classes on the phone",
        Duration::from_secs(120),
        || async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            now(&phone.sync).await.unwrap();
            let notices = course_notices(&phone);
            !notices.is_empty()
                && notices
                    .iter()
                    .all(|(_, body)| body.fields()["classification"].is_string())
        },
    )
    .await;
    let prototypes: Vec<(&'static str, Vec<f32>)> = rhythm_embed::prototype_inputs()
        .into_iter()
        .map(|(category, text)| (category, unit(&fake_vector(&text))))
        .collect();
    let notices = course_notices(&phone);
    for (record, body) in &notices {
        let fields = body.fields();
        let class: Value =
            serde_json::from_str(fields["classification"].as_str().unwrap()).unwrap();
        let input = rhythm_embed::input(
            fields["title"].as_str().unwrap(),
            fields["body_text"].as_str().unwrap(),
        );
        let expected = rhythm_embed::classify_with(&unit(&fake_vector(&input)), &prototypes);
        assert_eq!(class["category"], expected.category, "{record}");
        assert_eq!(class["low_confidence"], expected.low_confidence, "{record}");
        assert_eq!(class["model_sha256"], model.as_str());
        assert_eq!(
            class["config_hash"],
            crate::intelligence::classification::config_hash()
        );
    }
    let batches: Vec<usize> = std::fs::read_to_string(fake.join("requests"))
        .unwrap()
        .lines()
        .map(|line| line.parse().unwrap())
        .collect();
    let prototype_batches = rhythm_embed::prototype_inputs().len().div_ceil(32);
    let notice_batches = &batches[prototype_batches..];
    assert_eq!(
        notice_batches.iter().sum::<usize>(),
        notices.len(),
        "each notice embedded once: {batches:?}"
    );
    assert!(notice_batches.iter().all(|count| (1..=4).contains(count)));
    println!(
        "{} course notices classified in {} batches; categories {:?}",
        notices.len(),
        notice_batches.len(),
        notices
            .iter()
            .map(|(_, body)| serde_json::from_str::<Value>(
                body.fields()["classification"].as_str().unwrap()
            )
            .unwrap()["category"]
                .as_str()
                .unwrap()
                .to_owned())
            .collect::<Vec<_>>()
    );
    now(&laptop.sync).await.unwrap();
    assert!(laptop.same().await && phone.same().await);
    supervisor.stop();
    // The supervisor's log names the batches, never a notice's words.
    let logged = String::from_utf8_lossy(&std::fs::read(&log).unwrap()).into_owned();
    assert!(logged.contains("\"batch\""), "no batch in the log");
    for (_, body) in &notices {
        let title = body.fields()["title"].as_str().unwrap().to_owned();
        assert!(!logged.contains(&title), "the log holds a notice's title");
    }
}

/// What the test's push endpoint received: each message's token and sealed bytes.
#[derive(Default)]
struct PushSink(Mutex<Vec<(String, Vec<u8>)>>);

impl PushSink {
    /// Serves on loopback; the URL the supervisor sends to.
    async fn serve(self: &Arc<Self>) -> String {
        use base64::Engine as _;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let sink = self.clone();
        let router = axum::Router::new().route(
            "/send",
            axum::routing::post(move |body: axum::body::Bytes| {
                let sink = sink.clone();
                async move {
                    let message: Value = serde_json::from_slice(&body).unwrap();
                    let sealed = base64::engine::general_purpose::URL_SAFE_NO_PAD
                        .decode(message["sealed"].as_str().unwrap())
                        .unwrap();
                    sink.0
                        .lock()
                        .unwrap()
                        .push((message["token"].as_str().unwrap().to_owned(), sealed));
                    "{}"
                }
            }),
        );
        tokio::spawn(async move { axum::serve(listener, router).await });
        format!("http://127.0.0.1:{port}/send")
    }

    fn received(&self) -> Vec<(String, Vec<u8>)> {
        self.0.lock().unwrap().clone()
    }
}

/// A phone's registration for every category, with quiet hours around now
/// in Seoul when `quiet`.
fn registration(token: &str, key: &rhythm_device_sync::push::PushKey, quiet: bool) -> Value {
    let mut body = json!({
        "provider": "fcm",
        "token": token,
        "key": key,
        "categories": ["cybercampus", "notice", "replan", "overload"],
        "sensitivity": "all",
    });
    if quiet {
        let now_ms = i64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis(),
        )
        .unwrap();
        let minute = (now_ms / 60_000 + 9 * 60).rem_euclid(24 * 60);
        body["quiet"] = json!({
            "start_minute": (minute + 24 * 60 - 60) % (24 * 60),
            "end_minute": (minute + 60) % (24 * 60),
            "time_zone": "Asia/Seoul",
        });
    }
    body
}

/// B38 with the real processes (PHASE8-PLAN §3, B38's evidence): an
/// account's core fetches a scripted eClass for the account, and the new
/// 과제·마감 items of a later fetch reach the account's registered phone as
/// one `notify`, sealed for that phone (its key and device id) and carrying
/// a device's words and the tap's target; the first fetch, which only
/// archives what is there, announces nothing; a fetch that finds nothing
/// new sends nothing again; a phone in its quiet hours gets nothing yet,
/// and the supervisor keeps its message waiting.
///
/// Ignored like the others: build the supervisor with the test's push
/// endpoint and the core host with the scripted eClass, `cargo build -p
/// rhythm-sync-server -p rhythm-core-host --features
/// rhythm-sync-server/test-push,rhythm-core-host/test-eclass`, then `cargo test -p rhythm --no-default-features
/// --features headless server_alerts_end_to_end -- --ignored --nocapture`
/// with `RHYTHM_SYNC_SERVER_BIN` and `RHYTHM_CORE_HOST_BIN`. About a minute.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs both binaries with their test features; see the test"]
#[allow(clippy::too_many_lines)]
async fn server_alerts_end_to_end() {
    use rhythm_device_sync::push::{open, PushKey};
    use rhythm_device_sync::wire::PushKind;
    let server = binary("RHYTHM_SYNC_SERVER_BIN");
    let core = binary("RHYTHM_CORE_HOST_BIN");
    let scratch_root = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(std::env::temp_dir, |target| {
            PathBuf::from(target).join("tmp")
        });
    std::fs::create_dir_all(&scratch_root).unwrap();
    let scratch = tempfile::tempdir_in(&scratch_root).unwrap();
    let root = scratch.path();
    let data = root.join("data");
    let pepper = root.join("pepper");
    let log = root.join("server.log");
    let path = |path: &Path| path.to_str().unwrap().to_owned();
    let eclass = Arc::new(LoopbackEclass::default());
    eclass
        .no_tasks
        .store(true, std::sync::atomic::Ordering::Release);
    let port = eclass.serve().await;
    let sink = Arc::new(PushSink::default());
    let push_url = sink.serve().await;
    let wrapper = root.join("core-host.sh");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nexec '{}' --test-eclass {port} \"$@\"\n",
            core.display()
        ),
    )
    .unwrap();
    assert!(Command::new("chmod")
        .arg("700")
        .arg(&wrapper)
        .status()
        .unwrap()
        .success());
    cli(
        &server,
        &[
            "init",
            "--accounts",
            "--data-dir",
            &path(&data),
            "--pepper",
            &path(&pepper),
        ],
    );
    let minji = add(&server, &data, &pepper, "minji");
    let key = AccountKey::from_bytes([0x4b; 32]);
    let supervisor = Supervisor::start_with(
        &server,
        &wrapper,
        &data,
        &pepper,
        &log,
        None,
        &[],
        &[("RHYTHM_SYNC_TEST_PUSH", Path::new(&push_url))],
    )
    .await;
    let laptop_login = redeem(&supervisor, "minji", &minji.code, 1, &key).await;
    let phone_login = login(&supervisor, "minji", 1, "휴대폰").await;
    let tablet_login = login(&supervisor, "minji", 1, "태블릿").await;
    let laptop = HttpDevice::new(root, &supervisor.origin, &laptop_login, "노트북").await;

    // 사이버캠퍼스 and the account's server alerts on, the login on the
    // server, the key supplied.
    {
        let store = laptop.store.lock().unwrap();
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
    }
    now(&laptop.sync).await.unwrap();
    let sealed = crate::device_sync::account::secret::seal(
        &key,
        &laptop_login.account,
        laptop_login.key_version,
        "cybercampus",
        br#"{"id":"20990001","password":"right"}"#,
    )
    .unwrap();
    let (status, body) = supervisor
        .call(
            "POST",
            "/v1/secrets",
            Some(&laptop_login.token),
            Some(json!({"name": "cybercampus", "ciphertext": sealed})),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    until(
        "the login waiting for the key",
        Duration::from_secs(60),
        || async { campus_state(&supervisor, &laptop_login.token).await == "waiting_for_key" },
    )
    .await;
    supervisor.supply(&laptop_login.token, &key).await;
    until("the key at the core", Duration::from_secs(30), || async {
        campus_state(&supervisor, &laptop_login.token).await == "idle"
    })
    .await;

    // Two phones register: one now, one in its quiet hours.
    let phone_key = PushKey::from_bytes([0x61; 32]);
    let tablet_key = PushKey::from_bytes([0x62; 32]);
    for (logged_in, token, key, quiet) in [
        (&phone_login, "phone-token", &phone_key, false),
        (&tablet_login, "tablet-token", &tablet_key, true),
    ] {
        let (status, body) = supervisor
            .call(
                "POST",
                "/v1/push/register",
                Some(&logged_in.token),
                Some(registration(token, key, quiet)),
            )
            .await;
        assert_eq!(status, 200, "{body}");
    }
    let refresh = || async {
        let (status, body) = core_job(
            &supervisor,
            "POST",
            "/v1/core/cybercampus/refresh",
            &laptop_login.token,
            None,
        )
        .await;
        assert_eq!(status, 200, "{body}");
        until("the fetch", Duration::from_secs(180), || async {
            campus_state(&supervisor, &laptop_login.token).await == "idle"
        })
        .await;
    };

    // The first fetch archives what is there: nothing announced.
    refresh().await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(sink.received().is_empty(), "the first fetch announced");

    // New 과제·마감 items: one notify, to the phone out of its quiet hours.
    eclass
        .no_tasks
        .store(false, std::sync::atomic::Ordering::Release);
    refresh().await;
    until("the phone's notify", Duration::from_secs(60), || async {
        !sink.received().is_empty()
    })
    .await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let received = sink.received();
    assert_eq!(received.len(), 1, "one notify");
    assert_eq!(received[0].0, "phone-token");
    let payload = open(&phone_key, &phone_login.device_id, &received[0].1).unwrap();
    assert!(open(&tablet_key, &tablet_login.device_id, &received[0].1).is_err());
    assert_eq!(payload.kind, PushKind::Notify);
    assert_eq!(payload.category.as_deref(), Some("cybercampus"));
    let title = payload.title.clone().unwrap();
    assert!(title.starts_with("새 과제"), "{title}");
    assert!(
        payload
            .target
            .as_deref()
            .is_some_and(|target| target.starts_with("task/")),
        "{payload:?}"
    );
    println!(
        "server alerts: {title} · {} · {}",
        payload.body.as_deref().unwrap_or(""),
        payload.target.as_deref().unwrap_or("")
    );

    // The same items again: nothing more.
    refresh().await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    assert_eq!(sink.received().len(), 1, "sent twice");

    // The tablet's waits for its quiet hours to end.
    let accounts = rusqlite::Connection::open_with_flags(
        data.join("accounts.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let waiting: Vec<(String, i64)> = accounts
        .prepare(
            "SELECT device_id,due_at_ms FROM push_message WHERE state='queued' AND kind='notify'",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(waiting.len(), 1, "{waiting:?}");
    assert_eq!(waiting[0].0, tablet_login.device_id);
    let now_ms = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap();
    assert!(waiting[0].1 > now_ms + 30 * 60_000, "{waiting:?}");
    drop(accounts);
    let logged = std::fs::read_to_string(&log).unwrap();
    assert!(
        logged.contains("core notice"),
        "the supervisor logged the notice"
    );
    assert!(!logged.contains(&title), "a notice's words in the log");
    supervisor.stop();
}

/// The committed development feed (`scripts/fixtures/check-feed`, signed with
/// RFC 8032's first test key, which a debug build's feed takes on loopback):
/// `v1` holds one notice of `sogang-academic`, `v2` one more.
#[derive(Default)]
struct CheckFeed {
    newer: std::sync::atomic::AtomicBool,
    manifests: std::sync::atomic::AtomicUsize,
}

impl CheckFeed {
    /// Serves on loopback; the port.
    async fn serve(self: &Arc<Self>) -> u16 {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let feed = self.clone();
        let router = axum::Router::new().fallback(move |uri: axum::http::Uri| {
            let feed = feed.clone();
            async move {
                use std::sync::atomic::Ordering;
                let version = if feed.newer.load(Ordering::Acquire) {
                    "v2"
                } else {
                    "v1"
                };
                let path = uri.path().trim_start_matches('/');
                if path == "manifest.json" {
                    feed.manifests.fetch_add(1, Ordering::AcqRel);
                }
                let known = [
                    "manifest.json",
                    "manifest.json.sig",
                    "snapshots/1.jsonl.zst",
                    "segments/run-2-2.jsonl.zst",
                ];
                let file = Path::new(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../scripts/fixtures/check-feed"
                ))
                .join(version)
                .join(path);
                match std::fs::read(&file) {
                    Ok(bytes) if known.contains(&path) => (axum::http::StatusCode::OK, bytes),
                    _ => (axum::http::StatusCode::NOT_FOUND, Vec::new()),
                }
            }
        });
        tokio::spawn(async move { axum::serve(listener, router).await });
        port
    }
}

/// A value of an account's core profile, read without writing.
fn core_value<T: rusqlite::types::FromSql>(data: &Path, account: &str, sql: &str) -> Option<T> {
    let path = data
        .join("accounts")
        .join(account)
        .join("core")
        .join("rhythm.sqlite3");
    let connection =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .ok()?;
    connection.query_row(sql, [], |row| row.get(0)).ok()
}

/// E1 with the real processes (PHASE8-PLAN §3, E1's evidence): `serve
/// --feed` keeps the signed feed once for the server (one `rhythm-core-host
/// --feed-mirror`, a debug build here, which takes the committed check feed
/// from loopback), and a notice a later sync of it brings reaches, as one
/// sealed `notify` of category `notice` in a device's words with the tap's
/// target, the registered phone of the account that subscribed to its board,
/// and not the phone of an account that did not; the feed's first sync
/// announces nothing; nothing goes twice; the feed is asked for no more often
/// than one copy's schedule, whatever the number of accounts; no notice's
/// words reach the supervisor's log.
///
/// Ignored like the others: build the supervisor with the test's push
/// endpoint and a debug core host, `cargo build -p rhythm-sync-server -p
/// rhythm-core-host --features rhythm-sync-server/test-push`, then `cargo
/// test -p rhythm --no-default-features --features headless
/// feed_alerts_end_to_end -- --ignored --nocapture` with
/// `RHYTHM_SYNC_SERVER_BIN` and `RHYTHM_CORE_HOST_BIN`. About two minutes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs both binaries with their test features; see the test"]
#[allow(clippy::too_many_lines)]
async fn feed_alerts_end_to_end() {
    use rhythm_device_sync::push::{open, PushKey};
    use rhythm_device_sync::wire::PushKind;
    use std::os::unix::fs::DirBuilderExt as _;
    use std::sync::atomic::Ordering;
    const BOARD: &str = "sogang-academic";
    let server = binary("RHYTHM_SYNC_SERVER_BIN");
    let core = binary("RHYTHM_CORE_HOST_BIN");
    let scratch_root = std::env::var_os("CARGO_TARGET_DIR")
        .map_or_else(std::env::temp_dir, |target| {
            PathBuf::from(target).join("tmp")
        });
    std::fs::create_dir_all(&scratch_root).unwrap();
    let scratch = tempfile::tempdir_in(&scratch_root).unwrap();
    let root = scratch.path();
    let data = root.join("data");
    let pepper = root.join("pepper");
    let log = root.join("server.log");
    let path = |path: &Path| path.to_str().unwrap().to_owned();
    let feed = Arc::new(CheckFeed::default());
    let feed_port = feed.serve().await;
    let sink = Arc::new(PushSink::default());
    let push_url = sink.serve().await;
    cli(
        &server,
        &[
            "init",
            "--accounts",
            "--data-dir",
            &path(&data),
            "--pepper",
            &path(&pepper),
        ],
    );
    let minji = add(&server, &data, &pepper, "minji");
    let jiho = add(&server, &data, &pepper, "jiho");
    // The shared feed's folder names the loopback feed (a debug build only).
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(data.join("feed"))
        .unwrap();
    std::fs::write(
        data.join("feed").join("check-feed.json"),
        format!(r#"{{"port": {feed_port}, "interval_seconds": 15}}"#),
    )
    .unwrap();
    let started = Instant::now();
    let supervisor = Supervisor::start_with(
        &server,
        &core,
        &data,
        &pepper,
        &log,
        None,
        &[Path::new("--feed")],
        &[("RHYTHM_SYNC_TEST_PUSH", Path::new(&push_url))],
    )
    .await;
    until(
        "the shared feed's first sync",
        Duration::from_secs(60),
        || async {
            std::fs::read_to_string(&log)
                .unwrap_or_default()
                .contains("공용 피드: ok")
        },
    )
    .await;

    // Two accounts, each with a laptop and a phone; 공지 and the account's
    // server alerts on for both, the board subscribed by minji only.
    let mut phones = Vec::new();
    for (account, seed, subscribes) in [(&minji, 1_u8, true), (&jiho, 2_u8, false)] {
        let name = if subscribes { "minji" } else { "jiho" };
        let key = AccountKey::from_bytes([seed; 32]);
        let laptop_login = redeem(&supervisor, name, &account.code, seed, &key).await;
        let phone_login = login(&supervisor, name, seed, "휴대폰").await;
        let laptop = HttpDevice::new(root, &supervisor.origin, &laptop_login, "노트북").await;
        {
            let store = laptop.store.lock().unwrap();
            store.catalog(&crate::archive::definitions()).unwrap();
            store.set_enabled(crate::extensions::NOTICES, true).unwrap();
            store.subscribe(BOARD, subscribes).unwrap();
            store
                .server_save_settings(&crate::storage::server_settings::ServerSettings {
                    server_alerts: true,
                    ..crate::storage::server_settings::ServerSettings::default()
                })
                .unwrap();
        }
        now(&laptop.sync).await.unwrap();
        let (status, body) = supervisor
            .call("GET", "/v1/status", Some(&phone_login.token), None)
            .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["feed_alerts"], json!(true), "{body}");
        let push_key = PushKey::from_bytes([0x60 + seed; 32]);
        let token = format!("{name}-phone");
        let (status, body) = supervisor
            .call(
                "POST",
                "/v1/push/register",
                Some(&phone_login.token),
                Some(registration(&token, &push_key, false)),
            )
            .await;
        assert_eq!(status, 200, "{body}");
        let id = account.id.clone();
        until(
            "the core's settings and first look",
            Duration::from_secs(120),
            || {
                let data = data.clone();
                let id = id.clone();
                async move {
                    core_value::<i64>(&data, &id, "SELECT server_alerts FROM server_settings")
                        == Some(1)
                        && core_value::<i64>(
                            &data,
                            &id,
                            &format!("SELECT subscribed FROM sources WHERE id='{BOARD}'"),
                        ) == Some(i64::from(subscribes))
                        && core_value::<i64>(
                            &data,
                            &id,
                            "SELECT revision_id FROM server_feed_cursor",
                        )
                        .is_some()
                }
            },
        )
        .await;
        phones.push((token, push_key, phone_login, laptop));
    }
    assert!(
        sink.received().is_empty(),
        "the feed's first sync announced"
    );

    // The feed's next sync brings a new notice of the board.
    feed.newer.store(true, Ordering::Release);
    until(
        "minji's phone's notify",
        Duration::from_secs(150),
        || async { !sink.received().is_empty() },
    )
    .await;
    let received = sink.received();
    assert_eq!(received.len(), 1, "one notify");
    let (token, push_key, phone_login, _) = &phones[0];
    assert_eq!(&received[0].0, token);
    let payload = open(push_key, &phone_login.device_id, &received[0].1).unwrap();
    assert!(open(&phones[1].1, &phones[1].2.device_id, &received[0].1).is_err());
    assert_eq!(payload.kind, PushKind::Notify);
    assert_eq!(payload.category.as_deref(), Some("notice"));
    assert_eq!(payload.title.as_deref(), Some("새 소식이 도착했습니다"));
    let body = payload.body.clone().unwrap();
    assert!(body.ends_with(" · 백그라운드 확인 — 새 공지"), "{body}");
    assert_eq!(
        payload.target.as_deref(),
        Some("notice/sogang-academic/check-2")
    );
    println!(
        "feed alerts: {} · {body} · {}",
        payload.title.as_deref().unwrap_or(""),
        payload.target.as_deref().unwrap_or("")
    );

    // Another sync of the same feed and another pass of every core: nothing more.
    tokio::time::sleep(Duration::from_secs(75)).await;
    assert_eq!(sink.received().len(), 1, "sent twice, or to jiho");
    // One copy's schedule: a sync at start and every 15 seconds, for two
    // accounts as for one.
    let manifests = feed.manifests.load(Ordering::Acquire);
    let syncs = started.elapsed().as_secs() / 15 + 2;
    println!(
        "feed alerts: {manifests} manifest requests in {} s",
        started.elapsed().as_secs()
    );
    assert!(
        manifests as u64 <= syncs,
        "{manifests} manifests for at most {syncs} syncs"
    );
    let mirrors: Vec<u32> = children(supervisor.pid())
        .into_iter()
        .filter(|pid| {
            std::fs::read(format!("/proc/{pid}/cmdline"))
                .is_ok_and(|line| line.windows(13).any(|part| part == b"--feed-mirror"))
        })
        .collect();
    assert_eq!(mirrors.len(), 1, "one shared feed");
    let logged = std::fs::read_to_string(&log).unwrap();
    assert!(
        logged.contains("core notice"),
        "the supervisor logged the notice"
    );
    assert!(!logged.contains("새 공지"), "a notice's words in the log");
    supervisor.stop();
}
