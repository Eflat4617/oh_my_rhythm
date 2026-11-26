//! The `rhythm-sync-server` binary on a temporary data directory and a
//! loopback port: init, pairing codes, serving over a real socket, device
//! list and revocation, the stop signal, file modes and what the logs hold;
//! the daily backup, `backup`, `check` and `restore`.

// Test code: a failed unwrap is a failed test.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use rhythm_device_sync::wire::{BatchAccepted, ChangeLine, Paired, Status};
use serde_json::{Value, json};

const BINARY: &str = env!("CARGO_BIN_EXE_rhythm-sync-server");

// The push test's fake RSA key, for a fake service account file.
#[allow(dead_code)]
#[path = "support/fake_rsa.rs"]
mod fake_rsa;

struct Directory(PathBuf);

impl Directory {
    fn new(name: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("rhythm-sync-cli-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        Self(path)
    }

    fn data(&self) -> PathBuf {
        self.0.join("data")
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(directory: &Path, args: &[&str]) -> Output {
    Command::new(BINARY)
        .args(args)
        .arg("--data-dir")
        .arg(directory)
        .env_remove("RHYTHM_SYNC_DATA_DIR")
        .env_remove("RHYTHM_SYNC_FCM")
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

/// The code a `pair-code` run printed.
fn printed_code(output: &Output) -> String {
    assert!(output.status.success(), "{}", stderr(output));
    let text = stdout(output);
    text.lines()
        .find_map(|line| line.strip_prefix("Pairing code: "))
        .unwrap_or_else(|| panic!("no code in {text}"))
        .to_owned()
}

struct Running {
    child: Child,
    address: SocketAddr,
    /// Log lines read before the server was listening.
    startup: Vec<String>,
    logs: mpsc::Receiver<String>,
    reader: thread::JoinHandle<()>,
}

impl Running {
    fn start(directory: &Path) -> Self {
        Self::start_with(directory, &[])
    }

    /// `serve` with more arguments (account mode's `--pepper`).
    fn start_with(directory: &Path, more: &[&str]) -> Self {
        let mut child = Command::new(BINARY)
            .args(["serve", "--listen", "127.0.0.1:0", "--data-dir"])
            .arg(directory)
            .args(more)
            .env_remove("RHYTHM_SYNC_PEPPER")
            .env_remove("RHYTHM_SYNC_FCM")
            .env_remove("RHYTHM_SYNC_AI_KEY")
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let (sender, logs) = mpsc::channel();
        let stderr = child.stderr.take().unwrap();
        let reader = thread::spawn(move || {
            for line in BufReader::new(stderr).lines() {
                let Ok(line) = line else { break };
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        let mut startup = Vec::new();
        let address = loop {
            let line = logs
                .recv_timeout(Duration::from_secs(30))
                .unwrap_or_else(|_| panic!("the server did not start: {startup:?}"));
            let value: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
            startup.push(line);
            if value["fields"]["message"] == "listening" {
                break value["fields"]["address"]
                    .as_str()
                    .unwrap()
                    .parse()
                    .unwrap();
            }
        };
        Self {
            child,
            address,
            startup,
            logs,
            reader,
        }
    }

    /// Asks the server to stop as a supervisor does; whether it stopped
    /// cleanly, and its whole log.
    fn stop(mut self) -> (bool, String) {
        #[cfg(unix)]
        {
            let pid = self.child.id().to_string();
            assert!(
                Command::new("kill")
                    .args(["-TERM", &pid])
                    .status()
                    .unwrap()
                    .success()
            );
        }
        #[cfg(not(unix))]
        {
            self.child.kill().unwrap();
        }
        let status = self.child.wait().unwrap();
        self.reader.join().unwrap();
        let mut logs = self.startup;
        logs.extend(self.logs.try_iter());
        (status.success(), logs.join("\n"))
    }
}

struct Reply {
    status: u16,
    body: String,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or(Value::Null)
    }
}

/// One HTTP/1.1 request on a new connection.
fn request(
    address: SocketAddr,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&str>,
) -> Reply {
    request_with(address, method, path, token, body, &[])
}

/// One HTTP/1.1 request on a new connection, with more headers.
fn request_with(
    address: SocketAddr,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&str>,
    headers: &[(&str, &str)],
) -> Reply {
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n");
    if let Some(token) = token {
        head.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(body) = body {
        head.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).unwrap();
    if let Some(body) = body {
        stream.write_all(body.as_bytes()).unwrap();
    }
    let mut response = Vec::new();
    stream.read_to_end(&mut response).unwrap();
    let response = String::from_utf8(response).unwrap();
    let (head, body) = response.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    let chunked = head
        .lines()
        .any(|line| line.eq_ignore_ascii_case("transfer-encoding: chunked"));
    let body = if chunked {
        dechunk(body)
    } else {
        body.to_owned()
    };
    Reply { status, body }
}

fn dechunk(mut text: &str) -> String {
    let mut body = String::new();
    loop {
        let (size, rest) = text.split_once("\r\n").unwrap();
        let size = usize::from_str_radix(size, 16).unwrap();
        if size == 0 {
            return body;
        }
        body.push_str(&rest[..size]);
        text = &rest[size + 2..];
    }
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn init_makes_one_owner_only_space() {
    let directory = Directory::new("init");
    let output = run(&directory.data(), &["init"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("space "), "{}", stdout(&output));
    #[cfg(unix)]
    {
        assert_eq!(mode(&directory.data()), 0o700);
        assert_eq!(mode(&directory.data().join("sync.sqlite3")), 0o600);
    }
    let again = run(&directory.data(), &["init"]);
    assert_eq!(again.status.code(), Some(1));
    assert!(
        stderr(&again).contains("already holds a sync space"),
        "{}",
        stderr(&again)
    );
    // Commands other than init need an initialized directory.
    let missing = run(&directory.0.join("elsewhere"), &["devices"]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(
        stderr(&missing).contains("rhythm-sync-server init"),
        "{}",
        stderr(&missing)
    );
    // No data directory, or a listen address off loopback: usage errors.
    let output = Command::new(BINARY)
        .arg("devices")
        .env_remove("RHYTHM_SYNC_DATA_DIR")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let output = run(&directory.data(), &["serve", "--listen", "0.0.0.0:7820"]);
    assert_eq!(output.status.code(), Some(2));
    // The environment variable names the directory too.
    let output = Command::new(BINARY)
        .arg("devices")
        .env("RHYTHM_SYNC_DATA_DIR", directory.data())
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("No devices are paired"));
}

#[test]
fn a_served_space_pairs_syncs_and_revokes_devices() {
    let directory = Directory::new("serve");
    let data = directory.data();
    assert!(run(&data, &["init"]).status.success());
    let first_code = printed_code(&run(&data, &["pair-code"]));

    let server = Running::start(&data);
    let address = server.address;
    // One server per directory.
    let second = run(&data, &["serve", "--listen", "127.0.0.1:0"]);
    assert_eq!(second.status.code(), Some(3), "{}", stderr(&second));

    assert_eq!(request(address, "GET", "/healthz", None, None).status, 200);
    let reply = request(
        address,
        "POST",
        "/v1/pair",
        None,
        Some(&json!({"code": first_code, "name": "NAME-SECRET-laptop"}).to_string()),
    );
    assert_eq!(reply.status, 200, "{}", reply.body);
    let laptop: Paired = serde_json::from_str(&reply.body).unwrap();

    // A code made on the command line while the server runs.
    let second_code = printed_code(&run(&data, &["pair-code"]));
    let reply = request(
        address,
        "POST",
        "/v1/pair",
        None,
        Some(&json!({"code": second_code, "name": "NAME-SECRET-phone"}).to_string()),
    );
    assert_eq!(reply.status, 200, "{}", reply.body);
    let phone: Paired = serde_json::from_str(&reply.body).unwrap();

    let batch = json!({
        "batch_id": "0190d5c5-1111-7222-8333-444455556666",
        "base": 0,
        "epoch": laptop.epoch,
        "schema": 1,
        "records": [
            {"type": "task", "key": "[\"KEY-SECRET\"]", "deleted": false, "body": {"title": "BODY-SECRET"}},
            {"type": "task_dependency", "key": "[\"a\",\"b\"]", "deleted": true}
        ]
    })
    .to_string();
    let reply = request(
        address,
        "POST",
        "/v1/batches",
        Some(&laptop.token),
        Some(&batch),
    );
    assert_eq!(reply.status, 200, "{}", reply.body);
    assert_eq!(
        serde_json::from_str::<BatchAccepted>(&reply.body)
            .unwrap()
            .rev,
        1
    );

    let reply = request(
        address,
        "GET",
        &format!("/v1/changes?after=0&epoch={}&schema=1", phone.epoch),
        Some(&phone.token),
        None,
    );
    assert_eq!(reply.status, 200, "{}", reply.body);
    let lines: Vec<ChangeLine> = reply
        .body
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[2], ChangeLine::End { head: 1 });
    let status: Status =
        serde_json::from_str(&request(address, "GET", "/v1/status", Some(&phone.token), None).body)
            .unwrap();
    assert_eq!((status.head, status.records, status.sync_schema), (1, 2, 1));

    let listed = run(&data, &["devices"]);
    assert!(listed.status.success());
    let listed = stdout(&listed);
    assert!(
        listed.contains(&laptop.device_id) && listed.contains("NAME-SECRET-phone"),
        "{listed}"
    );
    let revoked = run(&data, &["revoke", &phone.device_id]);
    assert!(revoked.status.success(), "{}", stderr(&revoked));
    let reply = request(address, "GET", "/v1/status", Some(&phone.token), None);
    assert_eq!(
        (reply.status, reply.json()["code"].as_str()),
        (401, Some("revoked"))
    );
    assert!(stdout(&run(&data, &["devices"])).contains("revoked "));
    let unknown = run(&data, &["revoke", "0190d5c3-7a3b-7cde-8f00-123456789abc"]);
    assert_eq!(unknown.status.code(), Some(1));

    let (stopped, logs) = server.stop();
    // SIGTERM drains and exits 0; elsewhere the test can only kill it.
    if cfg!(unix) {
        assert!(stopped, "{logs}");
        assert!(logs.contains("\"stopped\""), "{logs}");
    }
    for secret in [
        laptop.token.as_str(),
        phone.token.as_str(),
        first_code.as_str(),
        &first_code.replace('-', ""),
        second_code.as_str(),
        &second_code.replace('-', ""),
        "NAME-SECRET",
        "KEY-SECRET",
        "BODY-SECRET",
    ] {
        assert!(
            !logs.contains(secret),
            "the server's log holds {secret}: {logs}"
        );
    }
    assert!(
        logs.contains("batch accepted") && logs.contains("listening"),
        "{logs}"
    );
    #[cfg(unix)]
    for file in [
        "sync.sqlite3",
        "sync.sqlite3-wal",
        "sync.sqlite3-shm",
        "server.lock",
    ] {
        let path = data.join(file);
        if path.exists() {
            assert_eq!(mode(&path), 0o600, "{file}");
        }
    }
}

/// The backups folder's files whose names start with `prefix`.
fn backups_named(data: &Path, prefix: &str) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(data.join("backups"))
        .map(|entries| {
            entries
                .map(|entry| entry.unwrap().path())
                .filter(|path| {
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| name.starts_with(prefix) && name.ends_with(".sqlite3"))
                })
                .collect()
        })
        .unwrap_or_default();
    found.sort();
    found
}

/// The value of a `name value` line the binary printed.
fn printed(text: &str, name: &str) -> String {
    text.lines()
        .find_map(|line| line.strip_prefix(&format!("{name} ")))
        .unwrap_or_else(|| panic!("no {name} in {text}"))
        .to_owned()
}

#[test]
fn backups_checks_and_a_restore_on_the_command_line() {
    let directory = Directory::new("restore");
    let data = directory.data();
    assert!(run(&data, &["init"]).status.success());
    let code = printed_code(&run(&data, &["pair-code"]));
    let server = Running::start(&data);
    let address = server.address;

    // serve makes a daily backup as it starts.
    let mut waited = 0;
    while backups_named(&data, "daily-").is_empty() {
        assert!(waited < 300, "no daily backup: {:?}", server.startup);
        thread::sleep(Duration::from_millis(100));
        waited += 1;
    }

    let reply = request(
        address,
        "POST",
        "/v1/pair",
        None,
        Some(&json!({"code": code, "name": "NAME-SECRET-laptop"}).to_string()),
    );
    assert_eq!(reply.status, 200, "{}", reply.body);
    let laptop: Paired = serde_json::from_str(&reply.body).unwrap();
    let push = |base: u64, epoch: &str, id: &str| {
        let batch = json!({
            "batch_id": id,
            "base": base,
            "epoch": epoch,
            "schema": 1,
            "records": [{"type": "task", "key": format!("[\"KEY-SECRET-{base}\"]"), "deleted": false, "body": {"title": "BODY-SECRET"}}]
        })
        .to_string();
        request(
            address,
            "POST",
            "/v1/batches",
            Some(&laptop.token),
            Some(&batch),
        )
    };
    assert_eq!(
        push(0, &laptop.epoch, "0190d5c5-1111-7222-8333-444455556661").status,
        200
    );

    // A backup and a check while the server runs.
    let output = run(&data, &["backup"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    let backup = PathBuf::from(
        text.lines()
            .find_map(|line| line.strip_prefix("Backed up to "))
            .unwrap(),
    );
    assert!(backup.starts_with(data.join("backups")), "{text}");
    assert_eq!(
        printed(&text, "head"),
        "1, 1 records (0 tombstones), sync schema 1"
    );
    #[cfg(unix)]
    assert_eq!(mode(&backup), 0o600);
    let elsewhere = directory.0.join("offsite.sqlite3");
    let output = run(&data, &["backup", elsewhere.to_str().unwrap()]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(elsewhere.is_file());
    // Never over an existing file.
    assert_eq!(
        run(&data, &["backup", elsewhere.to_str().unwrap()])
            .status
            .code(),
        Some(1)
    );

    assert_eq!(
        push(1, &laptop.epoch, "0190d5c5-1111-7222-8333-444455556662").status,
        200
    );
    let checked = run(&data, &["check"]);
    assert!(checked.status.success(), "{}", stdout(&checked));
    assert!(stdout(&checked).contains("The data file is consistent."));
    assert_eq!(
        printed(&stdout(&checked), "head"),
        "2, 2 records (0 tombstones), sync schema 1"
    );

    // A restore needs the server stopped.
    let refused = run(&data, &["restore", backup.to_str().unwrap()]);
    assert_eq!(refused.status.code(), Some(3), "{}", stderr(&refused));
    assert!(
        stderr(&refused).contains("stop it first"),
        "{}",
        stderr(&refused)
    );
    let (stopped, logs) = server.stop();
    if cfg!(unix) {
        assert!(stopped, "{logs}");
    }
    assert!(logs.contains("\"backup made\""), "{logs}");

    let missing = run(
        &data,
        &["restore", directory.0.join("missing").to_str().unwrap()],
    );
    assert_eq!(missing.status.code(), Some(1));
    let restored = run(&data, &["restore", backup.to_str().unwrap()]);
    assert!(restored.status.success(), "{}", stderr(&restored));
    let text = stdout(&restored);
    let epoch = printed(&text, "epoch");
    assert_ne!(epoch, laptop.epoch);
    assert_eq!(
        printed(&text, "head"),
        "1, 1 records (0 tombstones), sync schema 1"
    );
    assert!(
        text.contains(&format!("(epoch {})", laptop.epoch)),
        "{text}"
    );
    assert_eq!(backups_named(&data, "pre-restore-").len(), 1);
    let checked = run(&data, &["check"]);
    assert!(checked.status.success(), "{}", stdout(&checked));
    assert_eq!(printed(&stdout(&checked), "epoch"), epoch);

    // Served again: the device's old epoch is refused until it chooses.
    let server = Running::start(&data);
    let address = server.address;
    let status: Status = serde_json::from_str(
        &request(address, "GET", "/v1/status", Some(&laptop.token), None).body,
    )
    .unwrap();
    assert_eq!((status.epoch.as_str(), status.head), (epoch.as_str(), 1));
    let reply = request(
        address,
        "GET",
        &format!("/v1/changes?after=2&epoch={}&schema=1", laptop.epoch),
        Some(&laptop.token),
        None,
    );
    assert_eq!(
        (reply.status, reply.json()["code"].as_str()),
        (409, Some("epoch_mismatch"))
    );
    let push = |base: u64, epoch: &str, id: &str| {
        let batch = json!({
            "batch_id": id, "base": base, "epoch": epoch, "schema": 1,
            "records": [{"type": "task", "key": "[\"KEY-SECRET-late\"]", "deleted": true}]
        })
        .to_string();
        request(
            address,
            "POST",
            "/v1/batches",
            Some(&laptop.token),
            Some(&batch),
        )
    };
    let reply = push(2, &laptop.epoch, "0190d5c5-1111-7222-8333-444455556663");
    assert_eq!(
        (reply.status, reply.json()["code"].as_str()),
        (409, Some("epoch_mismatch"))
    );
    assert_eq!(
        push(1, &epoch, "0190d5c5-1111-7222-8333-444455556664").status,
        200
    );
    let (_, logs) = server.stop();
    for secret in [
        laptop.token.as_str(),
        code.as_str(),
        "NAME-SECRET",
        "KEY-SECRET",
        "BODY-SECRET",
    ] {
        assert!(
            !logs.contains(secret),
            "the server's log holds {secret}: {logs}"
        );
    }
}

/// The binary as a server with accounts: `init --accounts` with its
/// owner-only pepper, `account add` while serving, a redemption and a login
/// over a real socket behind a forwarded address, the operator's commands,
/// a pepper others may read refused, one-space commands refused, and logs
/// without names, codes or addresses.
#[test]
fn a_server_with_accounts_runs_from_the_command_line() {
    use rhythm_device_sync::account::{AccountKey, Derived, Kdf, Salt, WrappedKey};
    use rhythm_device_sync::wire::{AccountStatus, KeyState, LoggedIn};

    let directory = Directory::new("accounts");
    let data = directory.data();
    let pepper = directory.0.join("pepper");
    let pepper_text = pepper.to_str().unwrap();
    // The pepper may not live in the data directory.
    let inside = run(
        &data,
        &[
            "init",
            "--accounts",
            "--pepper",
            data.join("pepper").to_str().unwrap(),
        ],
    );
    assert_eq!(inside.status.code(), Some(1), "{}", stderr(&inside));
    let made = run(&data, &["init", "--accounts", "--pepper", pepper_text]);
    assert!(made.status.success(), "{}", stderr(&made));
    #[cfg(unix)]
    {
        assert_eq!(mode(&pepper), 0o600);
        assert_eq!(mode(&data), 0o700);
        assert_eq!(mode(&data.join("accounts.sqlite3")), 0o600);
        assert_eq!(mode(&data.join("accounts")), 0o700);
    }
    assert_eq!(std::fs::metadata(&pepper).unwrap().len(), 32);
    let again = run(&data, &["init", "--accounts", "--pepper", pepper_text]);
    assert_eq!(again.status.code(), Some(1));
    // One-space commands are refused here, account commands elsewhere.
    for args in [vec!["pair-code"], vec!["devices"], vec!["init"]] {
        let refused = run(&data, &args);
        assert_eq!(
            refused.status.code(),
            Some(1),
            "{args:?}: {}",
            stderr(&refused)
        );
    }
    let space = directory.0.join("space");
    assert!(run(&space, &["init"]).status.success());
    let refused = run(&space, &["account", "list", "--pepper", pepper_text]);
    assert_eq!(refused.status.code(), Some(1), "{}", stderr(&refused));
    let no_pepper = run(&data, &["account", "list"]);
    assert_eq!(no_pepper.status.code(), Some(2), "{}", stderr(&no_pepper));

    let server = Running::start_with(&data, &["--pepper", pepper_text]);
    let address = server.address;
    let added = run(
        &data,
        &["account", "add", "Seo.Yun", "--pepper", pepper_text],
    );
    assert!(added.status.success(), "{}", stderr(&added));
    let text = stdout(&added);
    let code = text
        .lines()
        .find_map(|line| line.strip_prefix("Invitation code: "))
        .unwrap_or_else(|| panic!("no code in {text}"))
        .to_owned();
    assert!(text.contains("seo.yun"), "{text}");
    let forwarded = [("X-Forwarded-For", "203.0.113.77")];
    let password = Derived::from_master(&[0x42; 32]).unwrap();
    let key = AccountKey::from_bytes([0x24; 32]);
    let redeem = json!({
        "name": "seo.yun",
        "code": code,
        "salt": Salt::from_bytes([1; 16]),
        "kdf": Kdf::CURRENT,
        "auth": password.auth,
        "wrapped_key": WrappedKey::new(vec![9; 60]).unwrap(),
        "key_commit": key.commit(),
        "device_name": "NAME-SECRET-laptop",
        "platform": "linux",
    })
    .to_string();
    let reply = request_with(
        address,
        "POST",
        "/v1/invites/redeem",
        None,
        Some(&redeem),
        &forwarded,
    );
    assert_eq!(reply.status, 200, "{}", reply.body);
    let laptop: LoggedIn = serde_json::from_str(&reply.body).unwrap();
    let login = json!({"name": "seo.yun", "auth": password.auth, "device_name": "NAME-SECRET-phone", "platform": "android"}).to_string();
    let reply = request_with(address, "POST", "/v1/login", None, Some(&login), &forwarded);
    assert_eq!(reply.status, 200, "{}", reply.body);
    let phone: LoggedIn = serde_json::from_str(&reply.body).unwrap();
    let reply = request(
        address,
        "POST",
        "/v1/key",
        Some(&phone.token),
        Some(&json!({"key": key}).to_string()),
    );
    assert_eq!(reply.status, 200, "{}", reply.body);
    let status: AccountStatus = serde_json::from_str(
        &request(address, "GET", "/v1/status", Some(&laptop.token), None).body,
    )
    .unwrap();
    assert_eq!(status.key, KeyState::Held);
    // Twenty logins an address: the twenty-first from it is refused.
    let wrong = json!({"name": "seo.yun", "auth": Derived::from_master(&[0; 32]).unwrap().auth, "device_name": "x", "platform": "linux"}).to_string();
    for _ in 0..19 {
        request_with(address, "POST", "/v1/login", None, Some(&wrong), &forwarded);
    }
    let limited = request_with(address, "POST", "/v1/login", None, Some(&login), &forwarded);
    assert_eq!(limited.status, 429, "{}", limited.body);
    let elsewhere = request_with(
        address,
        "POST",
        "/v1/login",
        None,
        Some(&login),
        &[("X-Forwarded-For", "203.0.113.78")],
    );
    assert_eq!(
        elsewhere.status, 429,
        "the name is locked by the failures: {}",
        elsewhere.body
    );
    assert_eq!(elsewhere.json()["code"], "login_locked");

    // The operator's commands while serving.
    let listed = stdout(&run(&data, &["account", "list", "--pepper", pepper_text]));
    assert!(
        listed.contains("seo.yun") && listed.contains("active"),
        "{listed}"
    );
    let devices = stdout(&run(
        &data,
        &["account", "devices", "seo.yun", "--pepper", pepper_text],
    ));
    assert!(
        devices.contains("NAME-SECRET-phone") && devices.contains("android"),
        "{devices}"
    );
    let revoked = run(
        &data,
        &[
            "account",
            "revoke",
            "seo.yun",
            &phone.device_id,
            "--pepper",
            pepper_text,
        ],
    );
    assert!(revoked.status.success(), "{}", stderr(&revoked));
    let reply = request(address, "GET", "/v1/status", Some(&phone.token), None);
    assert_eq!(
        (reply.status, reply.json()["code"].as_str()),
        (401, Some("revoked"))
    );
    let invite = run(
        &data,
        &["account", "invite", "seo.yun", "--pepper", pepper_text],
    );
    assert_eq!(invite.status.code(), Some(1), "a password needs --reset");
    let reset = run(
        &data,
        &[
            "account",
            "invite",
            "seo.yun",
            "--reset",
            "--pepper",
            pepper_text,
        ],
    );
    assert!(reset.status.success(), "{}", stderr(&reset));
    let off = run(
        &data,
        &["account", "disable", "seo.yun", "--pepper", pepper_text],
    );
    assert!(off.status.success(), "{}", stderr(&off));
    let reply = request(address, "GET", "/v1/status", Some(&laptop.token), None);
    assert_eq!(
        (reply.status, reply.json()["code"].as_str()),
        (403, Some("account_disabled"))
    );
    assert!(
        run(
            &data,
            &["account", "enable", "seo.yun", "--pepper", pepper_text]
        )
        .status
        .success()
    );
    assert!(run(&data, &["check"]).status.success());
    let backup = run(&data, &["backup"]);
    assert!(backup.status.success(), "{}", stderr(&backup));
    assert_eq!(
        run(&data, &["backup", "elsewhere.sqlite3"]).status.code(),
        Some(2)
    );
    // Adopting needs the server stopped.
    let adopt = run(
        &data,
        &[
            "account",
            "adopt",
            "seo.yun",
            "--from",
            space.join("sync.sqlite3").to_str().unwrap(),
            "--pepper",
            pepper_text,
        ],
    );
    assert_eq!(adopt.status.code(), Some(3), "{}", stderr(&adopt));

    let (stopped, logs) = server.stop();
    if cfg!(unix) {
        assert!(stopped, "{logs}");
    }
    assert!(logs.contains(&laptop.account), "{logs}");
    for secret in [
        "seo.yun",
        "Seo.Yun",
        code.as_str(),
        &code.replace('-', ""),
        "203.0.113.77",
        "NAME-SECRET",
        laptop.token.as_str(),
        phone.token.as_str(),
        &password.auth.to_hex(),
        &key.to_hex(),
    ] {
        assert!(!logs.contains(secret), "the log holds {secret}: {logs}");
    }
    // A pepper others may read is refused.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&pepper, std::fs::Permissions::from_mode(0o644)).unwrap();
        let output = Command::new(BINARY)
            .args(["serve", "--listen", "127.0.0.1:0", "--data-dir"])
            .arg(&data)
            .env("RHYTHM_SYNC_PEPPER", &pepper)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
        assert!(
            stderr(&output).contains("permissions"),
            "{}",
            stderr(&output)
        );
        let refused = run(&data, &["account", "list", "--pepper", pepper_text]);
        assert_eq!(refused.status.code(), Some(1));
        assert!(stderr(&refused).contains("0644"), "{}", stderr(&refused));
    }
}

/// `serve` that is expected to stop by itself: its output, or a failure
/// after 30 seconds (the child is killed).
fn serve_briefly(directory: &Path, more: &[&str]) -> Output {
    let mut child = Command::new(BINARY)
        .args(["serve", "--listen", "127.0.0.1:0", "--data-dir"])
        .arg(directory)
        .args(more)
        .env_remove("RHYTHM_SYNC_PEPPER")
        .env_remove("RHYTHM_SYNC_FCM")
        .env_remove("RHYTHM_SYNC_AI_KEY")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    for _ in 0..300 {
        if child.try_wait().unwrap().is_some() {
            return child.wait_with_output().unwrap();
        }
        thread::sleep(Duration::from_millis(100));
    }
    child.kill().unwrap();
    panic!(
        "serve did not stop: {}",
        stderr(&child.wait_with_output().unwrap())
    );
}

/// `serve --fcm`: the push service account file is checked before anything
/// is served (its mode, where it lies), its key never reaches the log, and a
/// one-space server takes none.
#[test]
fn serve_reads_the_push_service_account_of_a_server_with_accounts() {
    let directory = Directory::new("push");
    let data = directory.data();
    let pepper = directory.0.join("pepper");
    let pepper_text = pepper.to_str().unwrap();
    let made = run(&data, &["init", "--accounts", "--pepper", pepper_text]);
    assert!(made.status.success(), "{}", stderr(&made));
    let json = fake_rsa::service_account_json(
        "rhythm-cli-test",
        "push@rhythm-cli-test.iam.gserviceaccount.com",
    );
    let key_lines: Vec<String> = fake_rsa::test_key()
        .pem
        .lines()
        .filter(|line| !line.starts_with("-----"))
        .map(|line| line[..24].to_owned())
        .collect();
    let fcm = directory.0.join("fcm.json");
    std::fs::write(&fcm, &json).unwrap();
    let fcm_text = fcm.to_str().unwrap();
    let quiet = |output: &Output| {
        let text = format!("{}{}", stdout(output), stderr(output));
        for line in &key_lines {
            assert!(!text.contains(line.as_str()), "the key in {text}");
        }
        assert!(!text.contains("PRIVATE KEY"), "{text}");
        text
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&fcm, std::fs::Permissions::from_mode(0o644)).unwrap();
        let open = serve_briefly(&data, &["--pepper", pepper_text, "--fcm", fcm_text]);
        assert_eq!(open.status.code(), Some(1), "{}", stderr(&open));
        assert!(quiet(&open).contains("permissions"));
        std::fs::set_permissions(&fcm, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let inside = data.join("fcm.json");
    std::fs::write(&inside, &json).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&inside, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let refused = serve_briefly(
        &data,
        &["--pepper", pepper_text, "--fcm", inside.to_str().unwrap()],
    );
    assert_eq!(refused.status.code(), Some(1), "{}", stderr(&refused));
    assert!(quiet(&refused).contains("inside the data directory"));
    std::fs::remove_file(&inside).unwrap();
    // Pushes are account mode's.
    let space = directory.0.join("space");
    assert!(run(&space, &["init"]).status.success());
    let one_space = serve_briefly(&space, &["--fcm", fcm_text]);
    assert_eq!(one_space.status.code(), Some(2), "{}", stderr(&one_space));
    quiet(&one_space);

    let server = Running::start_with(&data, &["--pepper", pepper_text, "--fcm", fcm_text]);
    let listening: Value = serde_json::from_str(server.startup.last().unwrap()).unwrap();
    assert_eq!(listening["fields"]["push"], "fcm");
    let health = request(server.address, "GET", "/healthz", None, None);
    assert_eq!(health.status, 200);
    let (clean, logs) = server.stop();
    assert!(clean, "{logs}");
    for line in &key_lines {
        assert!(!logs.contains(line.as_str()), "the key in {logs}");
    }
    assert!(!logs.contains("push@rhythm-cli-test"), "{logs}");
    // Without --fcm, a server with accounts sends no pushes.
    let plain = Running::start_with(&data, &["--pepper", pepper_text]);
    let listening: Value = serde_json::from_str(plain.startup.last().unwrap()).unwrap();
    assert_eq!(listening["fields"]["push"], "none");
    assert!(plain.stop().0);
}

/// `serve --ai-key` (B36): the operator's AI key file is checked before
/// anything is served (its mode, where it lies, what it holds), only a
/// server with accounts and cores takes it, the other AI options need it,
/// and the key never reaches the output or the log. Cores are Unix's.
#[cfg(unix)]
#[test]
fn serve_reads_the_ai_key_of_a_server_with_cores() {
    const KEY: &str = "sk-cli-shared-0123456789";
    let directory = Directory::new("ai");
    let data = directory.data();
    let pepper = directory.0.join("pepper");
    let pepper_text = pepper.to_str().unwrap();
    let made = run(&data, &["init", "--accounts", "--pepper", pepper_text]);
    assert!(made.status.success(), "{}", stderr(&made));
    let cores = directory.0.join("no-such-core-host");
    let cores_text = cores.to_str().unwrap();
    let file = directory.0.join("ai-key");
    std::fs::write(&file, format!("{KEY}\n")).unwrap();
    let file_text = file.to_str().unwrap();
    let quiet = |output: &Output| {
        let text = format!("{}{}", stdout(output), stderr(output));
        assert!(!text.contains(KEY), "the key in {text}");
        text
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        let open = serve_briefly(
            &data,
            &[
                "--pepper",
                pepper_text,
                "--core-host",
                cores_text,
                "--ai-key",
                file_text,
            ],
        );
        assert_eq!(open.status.code(), Some(1), "{}", stderr(&open));
        assert!(quiet(&open).contains("permissions"));
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o400)).unwrap();
    }
    let inside = data.join("ai-key");
    std::fs::write(&inside, KEY).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&inside, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let refused = serve_briefly(
        &data,
        &[
            "--pepper",
            pepper_text,
            "--core-host",
            cores_text,
            "--ai-key",
            inside.to_str().unwrap(),
        ],
    );
    assert_eq!(refused.status.code(), Some(1), "{}", stderr(&refused));
    assert!(quiet(&refused).contains("inside the data directory"));
    std::fs::remove_file(&inside).unwrap();
    // The cores run the AI tasks: without them there is nobody to.
    let no_cores = serve_briefly(&data, &["--pepper", pepper_text, "--ai-key", file_text]);
    assert_eq!(no_cores.status.code(), Some(2), "{}", stderr(&no_cores));
    assert!(quiet(&no_cores).contains("--core-host"));
    // The other options need the key, and are checked.
    let no_key = serve_briefly(
        &data,
        &[
            "--pepper",
            pepper_text,
            "--core-host",
            cores_text,
            "--ai-model",
            "m",
        ],
    );
    assert_eq!(no_key.status.code(), Some(2), "{}", stderr(&no_key));
    let effort = serve_briefly(
        &data,
        &[
            "--pepper",
            pepper_text,
            "--core-host",
            cores_text,
            "--ai-key",
            file_text,
            "--ai-effort",
            "max",
        ],
    );
    assert_eq!(effort.status.code(), Some(2), "{}", stderr(&effort));
    quiet(&effort);
    // The ledger's prices (F2b): checked too, and only with the key.
    let prices = serve_briefly(
        &data,
        &[
            "--pepper",
            pepper_text,
            "--core-host",
            cores_text,
            "--ai-key",
            file_text,
            "--ai-prices",
            "0.3,1.2",
        ],
    );
    assert_eq!(prices.status.code(), Some(2), "{}", stderr(&prices));
    assert!(quiet(&prices).contains("prices"));
    let prices_alone = serve_briefly(
        &data,
        &[
            "--pepper",
            pepper_text,
            "--core-host",
            cores_text,
            "--ai-prices",
            "0.27,1.1,0.07",
        ],
    );
    assert_eq!(
        prices_alone.status.code(),
        Some(2),
        "{}",
        stderr(&prices_alone)
    );
    assert!(quiet(&prices_alone).contains("--ai-prices need the AI key file"));
    let elsewhere = run(
        &data,
        &[
            "account",
            "list",
            "--pepper",
            pepper_text,
            "--ai-key",
            file_text,
        ],
    );
    assert_eq!(elsewhere.status.code(), Some(2), "{}", stderr(&elsewhere));
    // AI is account mode's.
    let space = directory.0.join("space");
    assert!(run(&space, &["init"]).status.success());
    let one_space = serve_briefly(&space, &["--ai-key", file_text]);
    assert_eq!(one_space.status.code(), Some(2), "{}", stderr(&one_space));
    quiet(&one_space);

    let server = Running::start_with(
        &data,
        &[
            "--pepper",
            pepper_text,
            "--core-host",
            cores_text,
            "--ai-key",
            file_text,
            "--ai-prices",
            "0.27,1.1,0.07",
        ],
    );
    let listening: Value = serde_json::from_str(server.startup.last().unwrap()).unwrap();
    assert_eq!(listening["fields"]["ai"], true);
    let (clean, logs) = server.stop();
    assert!(clean, "{logs}");
    assert!(!logs.contains(KEY), "the key in {logs}");
    let plain = Running::start_with(&data, &["--pepper", pepper_text]);
    let listening: Value = serde_json::from_str(plain.startup.last().unwrap()).unwrap();
    assert_eq!(listening["fields"]["ai"], false);
    assert!(plain.stop().0);
}

/// `serve --feed` (E1): account mode's with the cores only; it runs the core
/// host once more as the server's shared feed, in the data directory's
/// `feed` folder, and stops it when the server stops.
#[cfg(unix)]
#[test]
fn serve_keeps_the_shared_feed_in_account_mode_with_cores_only() {
    let directory = Directory::new("feed");
    let space = directory.0.join("space");
    assert!(run(&space, &["init"]).status.success());
    let one_space = serve_briefly(&space, &["--feed"]);
    assert_eq!(one_space.status.code(), Some(2), "{}", stderr(&one_space));
    assert!(stderr(&one_space).contains("--feed"));
    let data = directory.data();
    let pepper = directory.0.join("pepper");
    let pepper_text = pepper.to_str().unwrap();
    let made = run(&data, &["init", "--accounts", "--pepper", pepper_text]);
    assert!(made.status.success(), "{}", stderr(&made));
    let no_cores = serve_briefly(&data, &["--pepper", pepper_text, "--feed"]);
    assert_eq!(no_cores.status.code(), Some(2), "{}", stderr(&no_cores));
    assert!(stderr(&no_cores).contains("--core-host"));
    let elsewhere = run(
        &data,
        &["account", "list", "--pepper", pepper_text, "--feed"],
    );
    assert_eq!(elsewhere.status.code(), Some(2), "{}", stderr(&elsewhere));
    // A stand-in core host that notes how it was started and waits for its
    // socket to close.
    let args = directory.0.join("feed-args");
    let host = directory.0.join("core-host.sh");
    std::fs::write(
        &host,
        format!(
            "#!/bin/sh
echo \"$@\" >> '{}'
exec /bin/cat >/dev/null
",
            args.display()
        ),
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&host, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let host_text = host.to_str().unwrap();
    let server = Running::start_with(
        &data,
        &["--pepper", pepper_text, "--core-host", host_text, "--feed"],
    );
    let listening: Value = serde_json::from_str(server.startup.last().unwrap()).unwrap();
    assert_eq!(listening["fields"]["feed"], true);
    let mut waited = 0;
    while std::fs::read_to_string(&args).is_err() {
        assert!(waited < 100, "the shared feed did not start");
        thread::sleep(Duration::from_millis(100));
        waited += 1;
    }
    assert_eq!(
        std::fs::read_to_string(&args).unwrap().trim(),
        format!("--feed-mirror {}", data.join("feed").display())
    );
    let (clean, logs) = server.stop();
    assert!(clean, "{logs}");
    assert!(logs.contains("shared feed started"), "{logs}");
    assert!(!logs.contains("did not stop in time"), "{logs}");
    let plain = Running::start_with(&data, &["--pepper", pepper_text, "--core-host", host_text]);
    let listening: Value = serde_json::from_str(plain.startup.last().unwrap()).unwrap();
    assert_eq!(listening["fields"]["feed"], false);
    assert!(plain.stop().0);
    assert_eq!(
        std::fs::read_to_string(&args).unwrap().lines().count(),
        1,
        "no shared feed without --feed"
    );
}

/// `serve --core-host`: account mode's, and a server whose core host cannot
/// start still serves (each start is logged and tried again later).
#[test]
fn serve_takes_the_core_host_in_account_mode_only() {
    let directory = Directory::new("cores");
    let space = directory.0.join("space");
    assert!(run(&space, &["init"]).status.success());
    let missing = directory.0.join("no-such-core-host");
    let missing_text = missing.to_str().unwrap();
    let one_space = serve_briefly(&space, &["--core-host", missing_text]);
    assert_eq!(one_space.status.code(), Some(2), "{}", stderr(&one_space));
    assert!(stderr(&one_space).contains("--core-host"));

    let data = directory.data();
    let pepper = directory.0.join("pepper");
    let pepper_text = pepper.to_str().unwrap();
    let made = run(&data, &["init", "--accounts", "--pepper", pepper_text]);
    assert!(made.status.success(), "{}", stderr(&made));
    let server = Running::start_with(
        &data,
        &["--pepper", pepper_text, "--core-host", missing_text],
    );
    let listening: Value = serde_json::from_str(server.startup.last().unwrap()).unwrap();
    assert_eq!(listening["fields"]["cores"], true);
    let health = request(server.address, "GET", "/healthz", None, None);
    assert_eq!(health.status, 200);
    assert!(server.stop().0);
}
