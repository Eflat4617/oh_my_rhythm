//! The shared embedding (`embedding`), with real processes: the engine is
//! this test binary run again as a fake `llama-server`
//! ([`fake_llama_process`]) behind a small shell script, so the embedder
//! starts, uses, stops and replaces processes as it does the real one. The
//! fake listens on the socket it is given, answers `/health` and
//! `/v1/embeddings` with a vector made from each input's SHA-256, and takes
//! its orders from files in its directory (`hold`, `delay-ms`,
//! `crash-next`, `bad-next`, `fail-load`). It writes its arguments, its
//! niceness, each start and each request there. No model weights are used.
#![cfg(unix)]
// Test code: a failed unwrap is a failed test.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::os::fd::AsFd as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use axum::body::Body as HttpBody;
use axum::http::Request;
use rhythm_device_sync::account::{AccountKey, Derived, Kdf, Salt, WrappedKey};
use rhythm_device_sync::wire::core_link::{
    self, EmbedAnswer, EmbedNotice, EmbedRequest, EmbedUnavailable, FromCore,
    MAX_ANSWER_BODY_BYTES, MAX_HEADER_BYTES, ToCore,
};
use rhythm_sync_server::accounts::{
    self, Accounts, CoreSettings, Cores, Pepper, Supervisor, core_dir,
};
use rhythm_sync_server::embedding::model::{ModelPin, ModelState};
use rhythm_sync_server::embedding::{EmbedSettings, Embedder, prototypes};
use rhythm_sync_server::system::{Clock as _, OsRandom, SystemClock};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

/// Not a test: the fake engine, when the embedder runs this binary as one.
/// In an ordinary run it has nothing to do.
#[test]
fn fake_llama_process() {
    let Some(directory) = std::env::var_os("RHYTHM_FAKE_LLAMA_DIR") else {
        return;
    };
    fake_llama(&PathBuf::from(directory));
}

/// The fake engine's vector of an input: eight values from its SHA-256,
/// without trailing whitespace (so a notice titled as a prototype, with no
/// body, gets that prototype's vector).
fn fake_vector(text: &str) -> Vec<f32> {
    Sha256::digest(text.trim_end().as_bytes())[..8]
        .iter()
        .map(|&byte| f32::from(byte) - 127.5)
        .collect()
}

/// As the embedder normalizes an engine's vector.
#[allow(clippy::cast_possible_truncation)]
fn unit(vector: &[f32]) -> Vec<f32> {
    let norm = vector
        .iter()
        .map(|&value| f64::from(value) * f64::from(value))
        .sum::<f64>()
        .sqrt();
    vector
        .iter()
        .map(|&value| (f64::from(value) / norm) as f32)
        .collect()
}

fn append(path: &Path, line: &str) {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    writeln!(file, "{line}").unwrap();
}

fn own_nice() -> i64 {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
    // The fields after the command's closing parenthesis; nice is the 19th
    // field of the line, the 17th after it.
    let after = &stat[stat.rfind(')').unwrap() + 2..];
    after.split(' ').nth(16).unwrap().parse().unwrap()
}

fn fake_llama(directory: &Path) {
    let args: Vec<String> = std::fs::read_to_string(directory.join("args"))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    let pid = std::process::id();
    append(&directory.join("starts"), &pid.to_string());
    std::fs::write(directory.join("nice"), own_nice().to_string()).unwrap();
    if directory.join("fail-load").exists() {
        std::process::exit(1);
    }
    let host = args[args.iter().position(|arg| arg == "--host").unwrap() + 1].clone();
    let listener = UnixListener::bind(&host).unwrap();
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let Ok(reading) = stream.try_clone() else {
            continue;
        };
        let mut reader = BufReader::new(reading);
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
        let (status, answer) = if line.starts_with("GET /health") {
            (200, "{\"status\":\"ok\"}".to_owned())
        } else if line.starts_with("POST /v1/embeddings") {
            let request: Value = serde_json::from_slice(&body).unwrap();
            let inputs: Vec<String> = request["input"]
                .as_array()
                .unwrap()
                .iter()
                .map(|input| input.as_str().unwrap().to_owned())
                .collect();
            append(
                &directory.join("requests"),
                &json!({"pid": pid, "inputs": inputs}).to_string(),
            );
            let hold = directory.join("hold");
            if hold.exists() {
                std::fs::write(directory.join("entered"), "").unwrap();
                while hold.exists() {
                    std::thread::sleep(Duration::from_millis(10));
                }
            }
            if let Ok(delay) = std::fs::read_to_string(directory.join("delay-ms")) {
                std::thread::sleep(Duration::from_millis(delay.trim().parse().unwrap()));
            }
            if std::fs::remove_file(directory.join("crash-next")).is_ok() {
                std::process::exit(1);
            }
            if std::fs::remove_file(directory.join("bad-next")).is_ok() {
                (200, "not json".to_owned())
            } else {
                let data: Vec<Value> = inputs
                    .iter()
                    .enumerate()
                    .map(|(index, input)| json!({"index": index, "embedding": fake_vector(input)}))
                    .collect();
                (200, json!({"data": data}).to_string())
            }
        } else {
            (404, "{}".to_owned())
        };
        let _ = write!(
            stream,
            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{answer}",
            answer.len()
        );
    }
}

fn temporary(name: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let path = std::env::temp_dir().join(format!(
        "rhythm-embed-{name}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn executable(path: &Path, script: &str) {
    std::fs::write(path, script).unwrap();
    std::process::Command::new("chmod")
        .arg("700")
        .arg(path)
        .status()
        .unwrap();
}

const MODEL: &[u8] = b"GGUF a stand-in model for the shared embedding's tests";

struct Harness {
    root: PathBuf,
    settings: EmbedSettings,
}

impl Harness {
    fn new(name: &str) -> Self {
        let root = temporary(name);
        let fake = root.join("fake");
        std::fs::create_dir_all(&fake).unwrap();
        // The embedder clears the engine's environment: the script names
        // the fake's directory itself.
        let script = root.join("llama-server.sh");
        executable(
            &script,
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{fake}/args'\nRHYTHM_FAKE_LLAMA_DIR='{fake}' exec '{test}' fake_llama_process --exact --nocapture --test-threads=1\n",
                fake = fake.display(),
                test = std::env::current_exe().unwrap().display()
            ),
        );
        let mut settings = EmbedSettings::new(script, &root.join("data")).unwrap();
        settings.pin = ModelPin {
            sha256: Sha256::digest(MODEL)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
            bytes: MODEL.len() as u64,
            ..settings.pin
        };
        settings.idle = Duration::from_millis(400);
        settings.load_deadline = Duration::from_secs(20);
        settings.request_deadline = Duration::from_millis(1500);
        settings.first_retry = Duration::from_millis(400);
        settings.longest_retry = Duration::from_secs(2);
        let harness = Self { root, settings };
        harness.install_model(MODEL);
        harness
    }

    fn fake(&self) -> PathBuf {
        self.root.join("fake")
    }

    fn model_path(&self) -> PathBuf {
        self.settings.pin.path(&self.settings.directory)
    }

    fn install_model(&self, bytes: &[u8]) {
        let path = self.model_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn control(&self, name: &str, value: &str) {
        std::fs::write(self.fake().join(name), value).unwrap();
    }

    fn clear(&self, name: &str) {
        let _ = std::fs::remove_file(self.fake().join(name));
    }

    /// The engine's starts, by process id.
    fn starts(&self) -> Vec<u32> {
        std::fs::read_to_string(self.fake().join("starts"))
            .unwrap_or_default()
            .lines()
            .map(|line| line.parse().unwrap())
            .collect()
    }

    /// Each request to the engine: its process and its inputs.
    fn requests(&self) -> Vec<(u32, Vec<String>)> {
        std::fs::read_to_string(self.fake().join("requests"))
            .unwrap_or_default()
            .lines()
            .map(|line| {
                let value: Value = serde_json::from_str(line).unwrap();
                (
                    u32::try_from(value["pid"].as_u64().unwrap()).unwrap(),
                    serde_json::from_value(value["inputs"].clone()).unwrap(),
                )
            })
            .collect()
    }

    /// The requests of notices (not of prototypes), by their first title.
    fn notice_requests(&self) -> Vec<String> {
        let prototypes: Vec<String> = rhythm_embed::prototype_inputs()
            .into_iter()
            .map(|(_, text)| text)
            .collect();
        self.requests()
            .into_iter()
            .filter(|(_, inputs)| !prototypes.contains(&inputs[0]))
            .map(|(_, inputs)| {
                inputs[0]
                    .strip_prefix(rhythm_embed::INSTRUCTION)
                    .unwrap()
                    .trim_end()
                    .to_owned()
            })
            .collect()
    }

    fn prototype_requests(&self, pid: u32) -> usize {
        let first = rhythm_embed::prototype_inputs()[0].1.clone();
        self.requests()
            .into_iter()
            .filter(|(by, inputs)| *by == pid && inputs[0] == first)
            .count()
    }

    fn start(&self) -> (Arc<Embedder>, Running) {
        let embedder = Embedder::new(self.settings.clone());
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(embedder.clone().run(async {
            let _ = stopped.await;
        }));
        (embedder, Running { stop, task })
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

struct Running {
    stop: tokio::sync::oneshot::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}

impl Running {
    async fn stop(self) {
        let _ = self.stop.send(());
        tokio::time::timeout(Duration::from_secs(20), self.task)
            .await
            .unwrap()
            .unwrap();
    }
}

fn body(titles: &[&str]) -> Vec<u8> {
    serde_json::to_vec(&EmbedRequest {
        config_hash: rhythm_embed::config_hash().to_owned(),
        notices: titles
            .iter()
            .map(|title| EmbedNotice {
                title: (*title).to_owned(),
                body: String::new(),
            })
            .collect(),
    })
    .unwrap()
}

async fn ask(embedder: &Embedder, account: &str, titles: &[&str]) -> EmbedAnswer {
    embedder.embed(account, &body(titles)).await
}

fn embedded(answer: &EmbedAnswer) -> bool {
    matches!(answer, EmbedAnswer::Embedded { .. })
}

fn failed_after(answer: &EmbedAnswer) -> Option<u64> {
    match answer {
        EmbedAnswer::Unavailable {
            reason: EmbedUnavailable::Failed,
            retry_after_ms,
        } => *retry_after_ms,
        _ => None,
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

/// The prototypes as the embedder makes them from the fake's vectors.
fn expected_prototypes() -> Vec<(&'static str, Vec<f32>)> {
    rhythm_embed::prototype_inputs()
        .into_iter()
        .map(|(category, text)| (category, unit(&fake_vector(&text))))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_batch_is_classified_by_an_engine_run_as_the_app_runs_it() {
    let harness = Harness::new("classify");
    let (embedder, running) = harness.start();
    let titles = [
        "2026년 장학생 모집 공고와 지원 자격",
        "중간고사 일정과 시험 장소 안내",
        "다음 주 동아리방 정리 안내",
    ];
    let answer = ask(&embedder, "a", &titles).await;
    let EmbedAnswer::Embedded {
        model,
        config_hash,
        notices,
    } = answer
    else {
        panic!("{answer:?}");
    };
    assert_eq!(model, harness.settings.pin.sha256);
    assert_eq!(config_hash, rhythm_embed::config_hash());
    assert_eq!(notices.len(), 3);
    // A notice titled as a prototype is that prototype's category.
    assert_eq!(notices[0].category, "장학");
    assert_eq!(notices[1].category, "수업");
    for notice in &notices[..2] {
        assert!((notice.score - 1.0).abs() < 1e-5, "{notice:?}");
        assert!(!notice.low_confidence);
    }
    // Every class is the contract's scoring of the engine's vector.
    let prototypes = expected_prototypes();
    for (title, notice) in titles.iter().zip(&notices) {
        let vector = unit(&fake_vector(&rhythm_embed::input(title, "")));
        assert_eq!(notice.vector, vector);
        let classified = rhythm_embed::classify_with(&vector, &prototypes);
        assert_eq!(notice.category, classified.category);
        assert_eq!(notice.score, classified.score);
        assert_eq!(notice.margin, classified.margin);
        assert_eq!(notice.low_confidence, classified.low_confidence);
    }
    // The app's arguments with two threads, at niceness 10, on a socket in
    // an owner-only directory.
    let args: Vec<String> = std::fs::read_to_string(harness.fake().join("args"))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    let socket = harness.settings.runtime.join("llama.sock");
    let model_path = harness.model_path();
    let expected: Vec<&str> = vec![
        "-m",
        model_path.to_str().unwrap(),
        "--host",
        socket.to_str().unwrap(),
        "--no-webui",
        "--no-slots",
        "-np",
        "1",
        "-c",
        "8192",
        "-lv",
        "4",
        "--embedding",
        "--pooling",
        "last",
        "--embd-normalize",
        "2",
        "--batch-size",
        "2048",
        "--ubatch-size",
        "2048",
        "-ngl",
        "0",
        "--device",
        "none",
        "-t",
        "2",
    ];
    assert_eq!(args, expected);
    let nice: i64 = std::fs::read_to_string(harness.fake().join("nice"))
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(nice, (own_nice() + 10).min(19));
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&harness.settings.runtime)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }
    // The prototypes went in batches of 32 and are kept for the model and
    // the contract.
    let pid = harness.starts()[0];
    let sizes: Vec<usize> = harness
        .requests()
        .iter()
        .map(|(_, inputs)| inputs.len())
        .collect();
    let count = rhythm_embed::prototype_inputs().len();
    assert_eq!(
        sizes[..sizes.len() - 1].iter().sum::<usize>(),
        count,
        "{sizes:?}"
    );
    assert!(sizes.iter().all(|size| *size <= 32), "{sizes:?}");
    assert_eq!(sizes.last(), Some(&3));
    let kept = prototypes::load(
        &harness.settings.directory,
        &harness.settings.pin.sha256,
        rhythm_embed::config_hash(),
    )
    .unwrap();
    assert_eq!(*kept, prototypes);
    let status = embedder.status();
    assert_eq!(status.engine, Some(pid));
    assert_eq!(status.model, Some(ModelState::Ready));
    assert_eq!(status.starts, 1);
    // The next batch uses the same engine and the prototypes it holds.
    assert!(embedded(&ask(&embedder, "a", &["또 다른 공지"]).await));
    assert_eq!(harness.starts(), [pid]);
    assert_eq!(harness.prototype_requests(pid), 1);
    // Stopping the embedding reaps the engine and removes its socket.
    running.stop().await;
    assert!(!alive(pid));
    assert!(!socket.exists());
    assert_eq!(
        ask(&embedder, "a", &["늦은 공지"]).await,
        EmbedAnswer::unavailable(EmbedUnavailable::Stopping)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accounts_take_turns_and_one_cannot_hold_the_line() {
    let harness = Harness::new("turns");
    let (embedder, running) = harness.start();
    assert!(embedded(&ask(&embedder, "w", &["W1"]).await));
    // A1 holds the engine while the others come.
    harness.control("hold", "");
    let spawn = |account: &'static str, title: &'static str| {
        let embedder = embedder.clone();
        tokio::spawn(async move { ask(&embedder, account, &[title]).await })
    };
    let a1 = spawn("a", "A1");
    until("A1 at the engine", || {
        harness.fake().join("entered").exists()
    })
    .await;
    // One at a time, so the account's own batches queue in a known order.
    let a2 = spawn("a", "A2");
    until("A2 waiting", || embedder.status().waiting == 1).await;
    let a3 = spawn("a", "A3");
    until("A2 and A3 waiting", || embedder.status().waiting == 2).await;
    // The account has the most waiting: one more is refused at once.
    assert_eq!(
        ask(&embedder, "a", &["A4"]).await,
        EmbedAnswer::unavailable(EmbedUnavailable::Busy)
    );
    let b1 = spawn("b", "B1");
    until("B1 waiting", || embedder.status().waiting == 3).await;
    harness.clear("hold");
    for task in [a1, a2, a3, b1] {
        assert!(embedded(&task.await.unwrap()));
    }
    // B's batch went before A's third, not after it.
    assert_eq!(harness.notice_requests(), ["W1", "A1", "A2", "B1", "A3"]);
    // A batch dropped while it waits is never embedded.
    harness.control("hold", "");
    harness.clear("entered");
    let c1 = spawn("c", "C1");
    until("C1 at the engine", || {
        harness.fake().join("entered").exists()
    })
    .await;
    let dropped = spawn("d", "D1");
    until("D1 waiting", || embedder.status().waiting == 1).await;
    dropped.abort();
    let _ = dropped.await;
    harness.clear("hold");
    assert!(embedded(&c1.await.unwrap()));
    assert!(embedded(&ask(&embedder, "c", &["C2"]).await));
    assert_eq!(
        harness.notice_requests(),
        ["W1", "A1", "A2", "B1", "A3", "C1", "C2"]
    );
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_engine_stops_when_idle_and_the_next_batch_starts_it_again() {
    let harness = Harness::new("idle");
    let (embedder, running) = harness.start();
    assert!(embedded(&ask(&embedder, "a", &["첫 공지"]).await));
    let first = harness.starts()[0];
    assert!(alive(first));
    until("the idle engine to stop", || {
        embedder.status().engine.is_none()
    })
    .await;
    until("its process to be reaped", || !alive(first)).await;
    assert!(!harness.settings.runtime.join("llama.sock").exists());
    // The next batch starts a new engine; the prototypes are held.
    assert!(embedded(&ask(&embedder, "a", &["둘째 공지"]).await));
    let starts = harness.starts();
    assert_eq!(starts.len(), 2);
    assert_eq!(harness.prototype_requests(starts[1]), 0);
    assert_eq!(embedder.status().starts, 2);
    running.stop().await;
    // A restarted server reads the prototypes it kept.
    let (embedder, running) = harness.start();
    assert!(embedded(&ask(&embedder, "a", &["셋째 공지"]).await));
    let starts = harness.starts();
    assert_eq!(starts.len(), 3);
    assert_eq!(harness.prototype_requests(starts[2]), 0);
    // Kept prototypes that do not read are embedded again.
    running.stop().await;
    std::fs::write(
        prototypes::path(
            &harness.settings.directory,
            &harness.settings.pin.sha256,
            rhythm_embed::config_hash(),
        ),
        "{}",
    )
    .unwrap();
    let (embedder, running) = harness.start();
    assert!(embedded(&ask(&embedder, "a", &["넷째 공지"]).await));
    let starts = harness.starts();
    assert_eq!(harness.prototype_requests(starts[3]), 1);
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_request_stops_the_engine_and_a_fresh_one_serves_later() {
    let harness = Harness::new("failure");
    let (embedder, running) = harness.start();
    assert!(embedded(&ask(&embedder, "a", &["처음"]).await));
    let first = harness.starts()[0];
    // The engine dies during a request: its batch fails, the process is
    // reaped, and the next batch starts a fresh one at once.
    harness.control("crash-next", "");
    let answer = ask(&embedder, "a", &["죽는 요청"]).await;
    assert_eq!(failed_after(&answer), Some(0), "{answer:?}");
    assert_eq!(embedder.status().engine, None);
    assert!(!alive(first));
    assert!(embedded(&ask(&embedder, "b", &["다시"]).await));
    let second = harness.starts()[1];
    assert_ne!(second, first);
    // A late answer abandons the request: that engine is never used again.
    harness.control("delay-ms", "4000");
    let answer = ask(&embedder, "a", &["늦는 요청"]).await;
    harness.clear("delay-ms");
    assert_eq!(failed_after(&answer), Some(0), "{answer:?}");
    until("the late engine to be reaped", || !alive(second)).await;
    // A malformed answer, then a second failure in a row: batches wait.
    harness.control("bad-next", "");
    let answer = ask(&embedder, "a", &["깨진 답"]).await;
    assert_eq!(failed_after(&answer), Some(400), "{answer:?}");
    let starts = harness.starts().len();
    let refused = ask(&embedder, "b", &["기다리는 동안"]).await;
    assert!(
        failed_after(&refused).is_some_and(|wait| wait > 0 && wait <= 400),
        "{refused:?}"
    );
    assert_eq!(
        harness.starts().len(),
        starts,
        "no engine started meanwhile"
    );
    assert_eq!(embedder.status().failures, 2);
    tokio::time::sleep(Duration::from_millis(450)).await;
    assert!(embedded(&ask(&embedder, "b", &["기다린 뒤"]).await));
    assert_eq!(embedder.status().failures, 0);
    assert_eq!(harness.starts().len(), starts + 1);
    // An engine that cannot load fails the batch; it is tried again.
    running.stop().await;
    harness.control("fail-load", "");
    let (embedder, running) = harness.start();
    let answer = ask(&embedder, "a", &["못 띄움"]).await;
    assert_eq!(failed_after(&answer), Some(0), "{answer:?}");
    harness.clear("fail-load");
    assert!(embedded(&ask(&embedder, "a", &["띄움"]).await));
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_the_pinned_model_nothing_is_classified() {
    let harness = Harness::new("model");
    let (embedder, running) = harness.start();
    let no_model = EmbedAnswer::unavailable(EmbedUnavailable::NoModel);
    std::fs::remove_file(harness.model_path()).unwrap();
    assert_eq!(ask(&embedder, "a", &["공지"]).await, no_model);
    // A file of the pin's size but not its bytes is no model either.
    let mut wrong = MODEL.to_vec();
    wrong[0] ^= 1;
    harness.install_model(&wrong);
    assert_eq!(ask(&embedder, "a", &["공지"]).await, no_model);
    assert_eq!(embedder.status().model, Some(ModelState::Mismatch));
    // Requests of another contract or that do not read.
    let other = serde_json::to_vec(&json!({
        "config_hash": "ab".repeat(32),
        "notices": [{"title": "공지", "body": ""}],
    }))
    .unwrap();
    assert_eq!(
        embedder.embed("a", &other).await,
        EmbedAnswer::unavailable(EmbedUnavailable::ConfigMismatch)
    );
    for invalid in [
        b"not json".to_vec(),
        body(&[]),
        body(&["1", "2", "3", "4", "5"]),
    ] {
        assert_eq!(
            embedder.embed("a", &invalid).await,
            EmbedAnswer::unavailable(EmbedUnavailable::Invalid)
        );
    }
    assert!(harness.starts().is_empty(), "no engine started");
    // Installed, it classifies.
    harness.install_model(MODEL);
    assert!(embedded(&ask(&embedder, "a", &["공지"]).await));
    assert_eq!(embedder.status().model, Some(ModelState::Ready));
    running.stop().await;
}

// The link: a core's batch reaches the shared embedding and comes back.

/// Not a test: the fake core, when the supervisor runs this binary as one.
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
    let link = UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned().unwrap());
    let mut reader = link.try_clone().unwrap();
    let mut writer = link;
    let Some((ToCore::Join(_), _)) = receive(&mut reader) else {
        panic!("the first frame is not a join");
    };
    send(
        &mut writer,
        &FromCore::Embed { id: 1 },
        &body(&["2026년 장학생 모집 공고와 지원 자격"]),
    );
    send(&mut writer, &FromCore::Embed { id: 2 }, b"not json");
    let mut lines = Vec::new();
    for _ in 0..2 {
        // Other frames (Moved) may come between.
        let (id, status, body) = loop {
            match receive(&mut reader) {
                Some((ToCore::Answer { id, status }, body)) => break (id, status, body),
                Some(_) => {}
                None => panic!("the link closed"),
            }
        };
        let answer: EmbedAnswer = serde_json::from_slice(&body).unwrap();
        let category = match &answer {
            EmbedAnswer::Embedded { notices, .. } => notices[0].category.clone(),
            EmbedAnswer::Unavailable { .. } => "-".to_owned(),
        };
        lines.push(format!("{id} {status} {} {category}", answer.outcome()));
    }
    lines.sort();
    std::fs::write(profile.join("embedded"), lines.join("\n")).unwrap();
    send(&mut writer, &FromCore::Ready, b"");
    while receive(&mut reader).is_some() {}
}

async fn call(supervisor: &Arc<Supervisor>, path: &str, body: Value) -> (u16, Value) {
    let request = Request::builder()
        .method("POST")
        .uri(path)
        .body(HttpBody::from(body.to_string()))
        .unwrap();
    let response = accounts::handle(supervisor, request).await;
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// The cores of a server with accounts in `root/<name>`, one account with
/// a password, and the shared embedding when `embedder` is given: what the
/// account's core wrote of its answers.
async fn core_answers(root: &Path, name: &str, embedder: Option<Arc<Embedder>>) -> String {
    let data = root.join(name);
    Accounts::create(&data, SystemClock.now_ms()).unwrap();
    let script = root.join("fake-core.sh");
    executable(
        &script,
        &format!(
            "#!/bin/sh\nRHYTHM_FAKE_CORE_PROFILE=\"$2\" exec '{}' fake_core_process --exact --nocapture --test-threads=1\n",
            std::env::current_exe().unwrap().display()
        ),
    );
    let mut settings = CoreSettings::new(script);
    settings.stop_deadline = Duration::from_secs(5);
    let cores = Cores::new(settings);
    let supervisor = Arc::new(Supervisor::new(
        Accounts::open(&data, Pepper::from_bytes([0x5e; 32])).unwrap(),
        cores.clone(),
        Arc::new(SystemClock),
        Arc::new(OsRandom),
    ));
    cores.attach(&supervisor);
    if let Some(embedder) = embedder {
        cores.use_embedder(embedder);
    }
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let running = tokio::spawn(cores.clone().run(async {
        let _ = stopped.await;
    }));
    let (record, invitation) = supervisor
        .accounts()
        .add("minji", SystemClock.now_ms(), &OsRandom)
        .unwrap();
    let key = AccountKey::from_bytes([1; 32]);
    let (status, answer) = call(
        &supervisor,
        "/v1/invites/redeem",
        json!({
            "name": "minji",
            "code": invitation.code.as_str(),
            "salt": Salt::from_bytes([1; 16]),
            "kdf": Kdf::CURRENT,
            "auth": Derived::from_master(&[1; 32]).unwrap().auth,
            "wrapped_key": WrappedKey::new(vec![1; 60]).unwrap(),
            "key_commit": key.commit(),
            "device_name": "laptop",
            "platform": "linux",
        }),
    )
    .await;
    assert_eq!(status, 200, "{answer}");
    let account = record.id;
    until("the core", || cores.ready(&account)).await;
    let answers = std::fs::read_to_string(core_dir(&data, &account).join("embedded")).unwrap();
    let _ = stop.send(());
    tokio::time::timeout(Duration::from_secs(30), running)
        .await
        .unwrap()
        .unwrap();
    answers
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cores_batch_crosses_its_link_to_the_shared_embedding() {
    let harness = Harness::new("link");
    let (embedder, running) = harness.start();
    assert_eq!(
        core_answers(&harness.root, "with", Some(embedder.clone())).await,
        "1 200 embedded 장학\n2 200 invalid -"
    );
    assert_eq!(
        harness.notice_requests(),
        ["2026년 장학생 모집 공고와 지원 자격"]
    );
    running.stop().await;
    // A server without the shared embedding says so.
    assert_eq!(
        core_answers(&harness.root, "without", None).await,
        "1 200 no_engine -\n2 200 no_engine -"
    );
}
