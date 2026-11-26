//! AI 작업의 자리 with the real supervisor and real cores (B36):
//! `rhythm-sync-server serve --core-host … --ai-key …` on loopback in a
//! temporary folder, two accounts, a phone of each that logs in with the
//! app's own account commands and syncs over HTTP, and a fake
//! OpenAI-compatible provider on 127.0.0.1 standing for the operator's AI.
//! A phone's 말로 적기 goes to its core, which reads it with the shared key;
//! the core is killed in the middle of the next one and, started again by
//! the supervisor 30 seconds later, runs it again; the other account's core
//! runs nothing; and the key is in no file but its own, no log, no process
//! environment or command line.
//!
//! Ignored by default, as `core_host_end_to_end`: it needs both binaries,
//! `cargo build -p rhythm-sync-server -p rhythm-core-host`, named by
//! `RHYTHM_SYNC_SERVER_BIN` and `RHYTHM_CORE_HOST_BIN`, and runs for about
//! a minute. Run it with `cargo test -p rhythm --no-default-features
//! --features headless ai_jobs_end_to_end -- --ignored --nocapture`.
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::Notify;

use super::ai_tests::{drafts_of, note, phone_at, tasks};
use crate::assistant::tests::{Answer, Provider, KEY, MODEL};
use crate::planner::capture;

fn binary(variable: &str) -> PathBuf {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("{variable} must name the binary (see this test's module)"))
}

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

/// `account add <name>`: the account's id and its invitation code.
fn add(server: &Path, data: &Path, pepper: &Path, name: &str) -> (String, String) {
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
    let id = printed
        .lines()
        .next()
        .and_then(|line| line.rsplit_once('('))
        .and_then(|(_, rest)| rest.strip_suffix(')'))
        .unwrap()
        .to_owned();
    let code = printed
        .lines()
        .find_map(|line| line.strip_prefix("Invitation code: "))
        .unwrap()
        .to_owned();
    (id, code)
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
    found
}

/// The running core of the account `id`, by its profile in its command line.
fn core_of(supervisor: u32, id: &str) -> Option<u32> {
    children(supervisor).into_iter().find(|pid| {
        std::fs::read(format!("/proc/{pid}/cmdline"))
            .is_ok_and(|line| String::from_utf8_lossy(&line).contains(id))
    })
}

/// The files under `root` that hold `needle`.
fn files_holding(root: &Path, needle: &[u8]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if std::fs::read(&path)
                .is_ok_and(|bytes| bytes.windows(needle.len()).any(|window| window == needle))
            {
                found.push(path);
            }
        }
    }
    found
}

/// Counts rows in a core's profile, read-only beside the running core.
fn count(profile: &Path, sql: &str) -> i64 {
    let connection = rusqlite::Connection::open_with_flags(
        profile.join("rhythm.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    connection.query_row(sql, [], |row| row.get(0)).unwrap()
}

struct Supervisor(Child);

impl Drop for Supervisor {
    fn drop(&mut self) {
        let _ = Command::new("kill")
            .args(["-TERM", &self.0.id().to_string()])
            .status();
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            if self.0.try_wait().ok().flatten().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs both binaries; see the module"]
#[allow(clippy::too_many_lines)]
async fn ai_jobs_end_to_end() {
    let server = binary("RHYTHM_SYNC_SERVER_BIN");
    let core = binary("RHYTHM_CORE_HOST_BIN");
    let gate = Arc::new(Notify::new());
    let provider = Provider::start(vec![
        tasks(),
        Answer::Held(Arc::clone(&gate), Box::new(tasks())),
        tasks(),
    ])
    .await;
    let scratch = tempfile::tempdir().unwrap();
    let data = scratch.path().join("data");
    let pepper = scratch.path().join("pepper");
    let key_file = scratch.path().join("ai-key");
    std::fs::write(&key_file, format!("{KEY}\n")).unwrap();
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&key_file, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    cli(
        &server,
        &[
            "init",
            "--accounts",
            "--data-dir",
            data.to_str().unwrap(),
            "--pepper",
            pepper.to_str().unwrap(),
        ],
    );
    let (minji, minji_code) = add(&server, &data, &pepper, "minji.kim");
    let (jiho, jiho_code) = add(&server, &data, &pepper, "jiho.lee");
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let origin = format!("http://127.0.0.1:{port}");
    let log_path = scratch.path().join("supervisor.log");
    let log = std::fs::File::create(&log_path).unwrap();
    let address = provider.endpoint().base_url().to_owned();
    let child = Command::new(&server)
        .args([
            "serve",
            "--listen",
            &format!("127.0.0.1:{port}"),
            "--data-dir",
        ])
        .arg(&data)
        .arg("--pepper")
        .arg(&pepper)
        .arg("--core-host")
        .arg(&core)
        .arg("--ai-key")
        .arg(&key_file)
        .args([
            "--ai-address",
            &address,
            "--ai-model",
            MODEL,
            "--ai-effort",
            "none",
        ])
        .env_clear()
        .env("RHYTHM_SYNC_LOG", "info")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .spawn()
        .unwrap();
    let supervisor = Supervisor(child);
    let pid = supervisor.0.id();
    let deadline = Instant::now() + Duration::from_secs(20);
    while reqwest::get(format!("{origin}/healthz")).await.is_err() {
        assert!(Instant::now() < deadline, "the supervisor did not start");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let host = provider.endpoint().host().to_owned();
    let phone = phone_at(&origin, "minji.kim", &minji_code, Some(&host)).await;
    let other = phone_at(&origin, "jiho.lee", &jiho_code, Some(&host)).await;

    // 1. A note goes to minji's core and comes back as drafts.
    let started = Instant::now();
    let answer = capture::parse_tasks_routed(
        &phone.assistant,
        &phone.device.store,
        &note("금요일까지 보고서 내기"),
        "note-1",
    )
    .await
    .unwrap();
    assert_eq!(drafts_of(&answer), ["보고서 내기"]);
    println!("a read through the server: {:?}", started.elapsed());
    let seen = provider.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].headers["authorization"], format!("Bearer {KEY}"));

    // 2. The core dies in the middle of the next read; the supervisor
    // starts it again and the job runs again.
    let killed = core_of(pid, &minji).expect("minji's core runs");
    let reading = tokio::spawn({
        let phone = Arc::new(phone);
        let held = Arc::clone(&phone);
        async move {
            let answer = capture::parse_tasks_routed(
                &held.assistant,
                &held.device.store,
                &note("다음 주 발표 준비"),
                "note-2",
            )
            .await;
            (answer, held)
        }
    });
    provider.wait_for(2).await;
    let status = Command::new("kill")
        .args(["-KILL", &killed.to_string()])
        .status()
        .unwrap();
    assert!(status.success());
    let restarted = Instant::now();
    let (answer, phone) = reading.await.unwrap();
    let answer = answer.unwrap();
    assert_eq!(drafts_of(&answer), ["보고서 내기"]);
    println!("the job ran again {:?} after the kill", restarted.elapsed());
    assert_eq!(
        provider.seen().len(),
        3,
        "the job ran again on the new core"
    );
    let again = core_of(pid, &minji).expect("minji's core runs again");
    assert_ne!(again, killed);
    gate.notify_waiters();

    // 3. The other account's core ran nothing and holds no job.
    let minji_core = data.join("accounts").join(&minji).join("core");
    let jiho_core = data.join("accounts").join(&jiho).join("core");
    assert!(count(&minji_core, "SELECT count(*) FROM agent_run") >= 2);
    assert_eq!(count(&jiho_core, "SELECT count(*) FROM agent_run"), 0);
    assert_eq!(count(&jiho_core, "SELECT count(*) FROM ai_job"), 0);
    assert_eq!(
        super::ai_tests::number(&other.device.store, "SELECT count(*) FROM ai_job"),
        0
    );

    // 4. The key: only in its own file; in no log, no core's environment or
    // command line, no profile.
    let holding = files_holding(scratch.path(), KEY.as_bytes());
    assert_eq!(holding, std::slice::from_ref(&key_file), "{holding:?}");
    for core in [core_of(pid, &minji), core_of(pid, &jiho)]
        .into_iter()
        .flatten()
    {
        for part in ["environ", "cmdline"] {
            let bytes = std::fs::read(format!("/proc/{core}/{part}")).unwrap();
            assert!(!String::from_utf8_lossy(&bytes).contains(KEY), "{part}");
        }
    }
    for device in [&phone.device, &other.device] {
        assert!(files_holding(device.directory.path(), KEY.as_bytes()).is_empty());
    }
    drop(supervisor);
    let log = std::fs::read_to_string(&log_path).unwrap();
    assert!(!log.contains(KEY));
    assert!(log.contains("\"ai\":true"), "{log}");
}
