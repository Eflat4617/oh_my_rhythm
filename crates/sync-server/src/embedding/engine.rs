//! One `llama-server` embedding process: the app's launch
//! (`src-tauri/src/intelligence/server.rs`, the same arguments and the CPU
//! build) with `-t <threads>`, under `nice`, on a Unix socket inside an
//! owner-only directory, with no environment.
//!
//! A request has a deadline and needs an exact `Content-Length`; a failed
//! one, a dropped one or a malformed answer is the caller's cue to stop the
//! process ([`Engine::stop`] kills and reaps it). A late answer is never
//! read by a later request: each request is its own connection and a
//! process that failed one is not used again.
//!
//! In `serve` the process's own log goes nowhere: at the app's level (4) it
//! includes the requests' bodies, which hold the accounts' notices.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::process::{Child, Command};
use tokio::time::{Instant, sleep, timeout};

use crate::files;

/// `nice`, which runs the engine at a lower priority than the server.
pub const NICE_PROGRAM: &str = "/usr/bin/nice";
/// The socket's name in the runtime directory.
pub const SOCKET: &str = "llama.sock";
/// `sockaddr_un.sun_path`, less its NUL, on the smaller of Linux and macOS.
const MAX_SOCKET_PATH: usize = 103;
const MAX_RESPONSE: usize = 4 * 1024 * 1024;
const MAX_DIMENSION: usize = 8192;
/// The context the app gives the pinned model (its trained context).
pub const CONTEXT: u32 = 8192;

/// How to start the engine.
#[derive(Clone, Debug)]
pub struct Launch {
    /// The `llama-server` executable.
    pub llama: PathBuf,
    pub pooling: String,
    /// `-t`: the CPU threads it may use.
    pub threads: u32,
    /// The niceness it runs at, through [`NICE_PROGRAM`]; none to run it as
    /// the server runs.
    pub nice: Option<u32>,
    pub load_deadline: Duration,
    /// Whether its log goes to this process's standard error (`model check`
    /// on an operator's terminal) or nowhere (`serve`).
    pub log: bool,
}

/// A running engine with its model loaded.
#[derive(Debug)]
pub struct Engine {
    child: Child,
    socket: PathBuf,
}

impl Engine {
    /// Starts the engine on `model` with its socket in `runtime` (made
    /// owner-only), and waits until it serves. Every failure kills and
    /// reaps the process.
    ///
    /// # Errors
    ///
    /// Why it did not start.
    pub async fn start(launch: &Launch, model: &Path, runtime: &Path) -> Result<Self, String> {
        files::create_private_dir(runtime)
            .and_then(|()| private(runtime))
            .map_err(|error| format!("cannot make the engine's directory: {}", error.kind()))?;
        let socket = runtime.join(SOCKET);
        let host = socket
            .to_str()
            .filter(|text| text.len() <= MAX_SOCKET_PATH)
            .ok_or("the engine's socket path is too long")?
            .to_owned();
        let _ = std::fs::remove_file(&socket);
        let mut command = match launch.nice {
            Some(nice) if Path::new(NICE_PROGRAM).is_file() => {
                let mut command = Command::new(NICE_PROGRAM);
                command.arg("-n").arg(nice.to_string()).arg(&launch.llama);
                command
            }
            _ => Command::new(&launch.llama),
        };
        let context = CONTEXT.to_string();
        let threads = launch.threads.to_string();
        command
            .arg("-m")
            .arg(model)
            .args(["--host", &host])
            .args([
                "--no-webui",
                "--no-slots",
                "-np",
                "1",
                "-c",
                &context,
                "-lv",
                "4",
                "--embedding",
                "--pooling",
                &launch.pooling,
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
                &threads,
            ])
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(if launch.log {
                Stdio::inherit()
            } else {
                Stdio::null()
            })
            .kill_on_drop(true);
        let child = command
            .spawn()
            .map_err(|error| format!("cannot start the engine: {}", error.kind()))?;
        let mut engine = Self { child, socket };
        if let Err(error) = engine.wait_until_ready(launch.load_deadline).await {
            engine.stop().await;
            return Err(error);
        }
        Ok(engine)
    }

    async fn wait_until_ready(&mut self, deadline: Duration) -> Result<(), String> {
        let until = Instant::now() + deadline;
        loop {
            if self.exited() {
                return Err("the engine stopped while loading the model".into());
            }
            // 503 while loading; 200 once the model serves requests.
            let healthy = timeout(
                Duration::from_secs(2),
                request(&self.socket, "GET", "/health", b""),
            )
            .await
            .is_ok_and(|answer| matches!(answer, Ok((200, _))));
            if healthy {
                return Ok(());
            }
            if Instant::now() >= until {
                return Err("the engine did not load the model in time".into());
            }
            sleep(Duration::from_millis(100)).await;
        }
    }

    /// The process id.
    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        self.child.id()
    }

    /// Whether the process ended.
    pub fn exited(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }

    /// One unit vector per input, in order, within `deadline`.
    ///
    /// # Errors
    ///
    /// For a failed, late or malformed answer: stop the engine then.
    pub async fn embed(
        &mut self,
        inputs: &[String],
        deadline: Duration,
    ) -> Result<Vec<Vec<f32>>, String> {
        let body = json!({"input": inputs, "model": "rhythm-embedding"}).to_string();
        let (status, answer) = timeout(
            deadline,
            request(&self.socket, "POST", "/v1/embeddings", body.as_bytes()),
        )
        .await
        .map_err(|_| "the engine did not answer in time".to_owned())??;
        if status != 200 {
            return Err(format!("the engine answered HTTP {status}"));
        }
        let value: Value = serde_json::from_slice(&answer)
            .map_err(|_| "the engine's answer is not JSON".to_owned())?;
        parse_embeddings(&value, inputs.len())
    }

    /// Kills and reaps the process: the boundary that frees the model's
    /// memory and abandons a request in flight.
    pub async fn stop(mut self) {
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
        let _ = std::fs::remove_file(&self.socket);
    }
}

/// An existing directory keeps its mode in `create_private_dir`.
fn private(directory: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))
}

/// The vectors of `/v1/embeddings`, in input order. A missing, repeated,
/// non-finite, empty or differently sized vector refuses the whole answer
/// rather than misaligning a class.
///
/// # Errors
///
/// What is wrong with the answer.
pub fn parse_embeddings(value: &Value, count: usize) -> Result<Vec<Vec<f32>>, String> {
    let data = value["data"]
        .as_array()
        .ok_or("the engine's answer has no data")?;
    if data.len() != count {
        return Err("the engine answered another number of vectors".into());
    }
    let mut ordered: Vec<Option<Vec<f32>>> = vec![None; count];
    let mut dimension = None;
    for item in data {
        let index = item["index"]
            .as_u64()
            .and_then(|index| usize::try_from(index).ok())
            .filter(|index| *index < count)
            .ok_or("a vector without its place")?;
        let raw = item["embedding"]
            .as_array()
            .filter(|values| !values.is_empty() && values.len() <= MAX_DIMENSION)
            .ok_or("a vector of no or too many values")?;
        if dimension.is_some_and(|dimension| dimension != raw.len()) {
            return Err("vectors of different sizes".into());
        }
        dimension = Some(raw.len());
        let mut vector = Vec::with_capacity(raw.len());
        let mut norm = 0_f64;
        for value in raw {
            let value = value
                .as_f64()
                .filter(|value| value.is_finite())
                .ok_or("a value that is not a finite number")?;
            norm += value * value;
            vector.push(value);
        }
        let norm = norm.sqrt();
        if norm <= 1e-12 {
            return Err("an empty vector".into());
        }
        #[allow(clippy::cast_possible_truncation)]
        let vector = vector
            .into_iter()
            .map(|value| (value / norm) as f32)
            .collect();
        if ordered[index].replace(vector).is_some() {
            return Err("a place with two vectors".into());
        }
    }
    ordered
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| "a place without a vector".to_owned())
}

async fn request(
    socket: &Path,
    method: &str,
    path: &str,
    body: &[u8],
) -> Result<(u16, Vec<u8>), String> {
    let mut stream = tokio::net::UnixStream::connect(socket)
        .await
        .map_err(|_| "cannot reach the engine".to_owned())?;
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    stream
        .write_all(head.as_bytes())
        .await
        .map_err(|_| "cannot send to the engine".to_owned())?;
    stream
        .write_all(body)
        .await
        .map_err(|_| "cannot send to the engine".to_owned())?;
    stream
        .flush()
        .await
        .map_err(|_| "the engine's connection broke".to_owned())?;
    let mut answer = Vec::new();
    (&mut stream)
        .take(MAX_RESPONSE as u64 + 1)
        .read_to_end(&mut answer)
        .await
        .map_err(|_| "cannot read the engine's answer".to_owned())?;
    parse_response(&answer)
}

/// An HTTP/1.1 answer with an exact `Content-Length` and no chunking:
/// anything else is refused rather than guessed.
///
/// # Errors
///
/// For an answer that is too large, incomplete or of another form.
pub fn parse_response(answer: &[u8]) -> Result<(u16, Vec<u8>), String> {
    let invalid = || "the engine's answer is too large or incomplete".to_owned();
    if answer.len() > MAX_RESPONSE {
        return Err(invalid());
    }
    let split = answer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(invalid)?;
    let head = std::str::from_utf8(&answer[..split]).map_err(|_| invalid())?;
    let body = &answer[split + 4..];
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.strip_prefix("HTTP/1.1 "))
        .and_then(|rest| rest.get(..3)?.parse().ok())
        .ok_or_else(invalid)?;
    let mut length = None;
    for line in lines {
        let (name, value) = line.split_once(':').ok_or_else(invalid)?;
        if name.eq_ignore_ascii_case("content-length") {
            length = Some(value.trim().parse::<usize>().map_err(|_| invalid())?);
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            return Err(invalid());
        }
    }
    (length == Some(body.len()))
        .then(|| (status, body.to_vec()))
        .ok_or_else(invalid)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn answers_need_an_exact_length_and_no_chunking() {
        assert_eq!(
            parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}").unwrap(),
            (200, b"{}".to_vec())
        );
        for answer in [
            &b"HTTP/1.1 200 OK\r\n\r\n{}"[..],
            b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\n{}",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 2\r\n\r\n{}",
            b"HTTP/1.0 200 OK\r\nContent-Length: 2\r\n\r\n{}",
            b"not http",
        ] {
            assert!(
                parse_response(answer).is_err(),
                "{}",
                String::from_utf8_lossy(answer)
            );
        }
        let mut oversized = b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n".to_vec();
        oversized.resize(MAX_RESPONSE + 1, b'x');
        assert!(parse_response(&oversized).is_err());
    }

    #[test]
    fn vectors_are_ordered_normalized_and_checked() {
        let valid =
            json!({"data":[{"index":1,"embedding":[0.0,5.0]},{"index":0,"embedding":[3.0,4.0]}]});
        let vectors = parse_embeddings(&valid, 2).unwrap();
        assert!((vectors[0][0] - 0.6).abs() < 1e-6 && (vectors[0][1] - 0.8).abs() < 1e-6);
        assert!((vectors[1][1] - 1.0).abs() < 1e-6);
        for invalid in [
            json!({"data":[]}),
            json!({"data":[{"index":0,"embedding":[1.0,0.0]}]}),
            json!({"data":[{"index":1,"embedding":[1.0,0.0]},{"index":1,"embedding":[1.0,0.0]}]}),
            json!({"data":[{"index":0,"embedding":[1.0]},{"index":1,"embedding":[1.0,0.0]}]}),
            json!({"data":[{"index":0,"embedding":[0.0,0.0]},{"index":1,"embedding":[1.0,0.0]}]}),
            json!({"data":[{"index":0,"embedding":["x"]},{"index":1,"embedding":[1.0]}]}),
            json!({"data":[{"index":2,"embedding":[1.0]},{"index":1,"embedding":[1.0]}]}),
        ] {
            assert!(parse_embeddings(&invalid, 2).is_err(), "{invalid}");
        }
    }
}
