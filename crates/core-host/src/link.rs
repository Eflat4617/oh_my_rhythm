//! The core's side of the link: frames from the supervisor to the core
//! (its join, the key, the account's sealed secrets, answers, school turns
//! and server jobs) and the core's requests, turn requests and job answers
//! back.
#![allow(clippy::print_stderr)]

use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::os::fd::AsFd as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rhythm_device_sync::wire::core_link::{
    self, EmbedAnswer, EmbedRequest, FromCore, MAX_ANSWER_BODY_BYTES, MAX_HEADER_BYTES, ToCore,
};
use rhythm_device_sync::wire::{PushNotice, PushOutcome};
use rhythm_lib::headless::{
    EmbedExchange, Exchange, KeyRefused, Notified, NotifyExchange, Relay, RelayError, RelayRequest,
    RelayResponse, School, ServerCore, TurnFuture, Turns,
};
use serde::de::DeserializeOwned;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{mpsc, oneshot};
use zeroize::Zeroizing;

const USAGE: &str = "\
rhythm-core-host — one account's Rhythm core on a server with accounts

USAGE:
    rhythm-core-host --profile <DIR> [--feed <FILE>]
    rhythm-core-host --feed-mirror <DIR>

rhythm-sync-server starts it, one per account, with the link to it as
standard input, and with serve --feed once more as the server's shared
notice feed (--feed-mirror), whose database each account's core reads
(--feed); it is not run by hand.";

/// How long a request waits for the supervisor's answer.
const ANSWER_DEADLINE: Duration = Duration::from_secs(10 * 60);
/// Frames waiting to go to the supervisor.
const LINK_FRAMES: usize = 16;

const EXIT_FAILURE: u8 = 1;
const EXIT_USAGE: u8 = 2;

/// What the command line says: the profile, the shared feed's database the
/// supervisor names (`serve --feed`), and (only in a build for the
/// end-to-end test) the loopback port of a scripted eClass.
#[derive(Debug, PartialEq, Eq)]
struct Invocation {
    profile: PathBuf,
    feed: Option<PathBuf>,
    eclass: Option<u16>,
}

#[cfg(test)]
fn profile(args: impl IntoIterator<Item = OsString>) -> Result<Option<PathBuf>, String> {
    invocation(args).map(|invocation| invocation.map(|invocation| invocation.profile))
}

fn invocation(args: impl IntoIterator<Item = OsString>) -> Result<Option<Invocation>, String> {
    let mut args = args.into_iter();
    let mut profile = None;
    let mut feed = None;
    #[cfg_attr(not(feature = "test-eclass"), allow(unused_mut))]
    let mut eclass = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--help" | "-h") => return Ok(None),
            Some("--version" | "-V") => {
                eprintln!("rhythm-core-host {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            Some("--profile") => {
                let value = args.next().ok_or("--profile needs a value")?;
                profile = Some(PathBuf::from(value));
            }
            Some("--feed") => {
                let value = PathBuf::from(args.next().ok_or("--feed needs a value")?);
                if !value.is_absolute() {
                    return Err("--feed must be an absolute path".into());
                }
                feed = Some(value);
            }
            // The end-to-end test's scripted eClass (`test-eclass`): never
            // in a release build, which knows no such argument.
            #[cfg(feature = "test-eclass")]
            Some("--test-eclass") => {
                let value = args.next().ok_or("--test-eclass needs a port")?;
                eclass = Some(
                    value
                        .to_str()
                        .and_then(|port| port.parse::<u16>().ok())
                        .ok_or("--test-eclass needs a port")?,
                );
            }
            _ => return Err(format!("unknown argument {}", arg.to_string_lossy())),
        }
    }
    let profile = profile.ok_or("--profile is required")?;
    if !profile.is_absolute() {
        return Err("--profile must be an absolute path".into());
    }
    Ok(Some(Invocation {
        profile,
        feed,
        eclass,
    }))
}

/// The link: standard input, which must be a socket.
fn link() -> io::Result<std::os::unix::net::UnixStream> {
    let stream =
        std::os::unix::net::UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned()?);
    // Anything but a socket (a terminal, a file) fails here.
    stream.local_addr()?;
    stream.set_nonblocking(true)?;
    Ok(stream)
}

pub fn main() -> ExitCode {
    let invocation = match invocation(std::env::args_os().skip(1)) {
        Ok(Some(invocation)) => invocation,
        Ok(None) => {
            eprintln!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(message) => {
            eprintln!("error: {message}\n\n{USAGE}");
            return ExitCode::from(EXIT_USAGE);
        }
    };
    let link = match link() {
        Ok(link) => link,
        Err(_) => {
            eprintln!("error: standard input is not the supervisor's link\n\n{USAGE}");
            return ExitCode::from(EXIT_USAGE);
        }
    };
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(_) => return ExitCode::from(EXIT_FAILURE),
    };
    let code = runtime.block_on(run(invocation, link));
    runtime.shutdown_timeout(Duration::from_secs(5));
    code
}

/// The requests waiting for their answers, by id.
type Waiting = HashMap<u64, oneshot::Sender<(u16, Vec<u8>)>>;
type Answers = Arc<Mutex<Waiting>>;

fn answers(answers: &Answers) -> std::sync::MutexGuard<'_, Waiting> {
    answers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Carries the core's requests over the link.
struct LinkRelay {
    frames: mpsc::Sender<Zeroizing<Vec<u8>>>,
    answers: Answers,
    next: AtomicU64,
}

/// A frame's answer: its status and body.
type Asked =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<(u16, Vec<u8>), RelayError>> + Send>>;

impl LinkRelay {
    /// Sends the frame `header` makes of a new id, with `body`, and waits
    /// for the answer with that id.
    fn ask(
        &self,
        header: impl FnOnce(u64) -> FromCore,
        body: Result<Vec<u8>, rhythm_device_sync::Error>,
    ) -> Asked {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (answer, answered) = oneshot::channel();
        answers(&self.answers).insert(id, answer);
        let frame = body.and_then(|body| core_link::encode(&header(id), &body));
        let frames = self.frames.clone();
        let pending = self.answers.clone();
        Box::pin(async move {
            let unanswered = |error| {
                answers(&pending).remove(&id);
                error
            };
            let frame = frame.map_err(|_| unanswered(RelayError::Unreachable))?;
            if frames.send(Zeroizing::new(frame)).await.is_err() {
                return Err(unanswered(RelayError::Unreachable));
            }
            match tokio::time::timeout(ANSWER_DEADLINE, answered).await {
                Ok(Ok(answer)) => Ok(answer),
                _ => Err(unanswered(RelayError::Interrupted)),
            }
        })
    }
}

impl Relay for LinkRelay {
    fn exchange(&self, request: RelayRequest) -> Exchange {
        let asked = self.ask(
            |id| FromCore::Request {
                id,
                method: request.method,
                path: request.path,
                token: request.token,
            },
            Ok(request.body),
        );
        Box::pin(async move {
            let (status, body) = asked.await?;
            Ok(RelayResponse { status, body })
        })
    }

    /// The batch goes to the supervisor's shared embedding; an answer that
    /// does not read is one that never came.
    fn embed(&self, request: EmbedRequest) -> EmbedExchange {
        let asked = self.ask(|id| FromCore::Embed { id }, request.to_body());
        Box::pin(async move {
            match asked.await? {
                (200, body) => EmbedAnswer::parse(&body).map_err(|_| RelayError::Interrupted),
                _ => Err(RelayError::Interrupted),
            }
        })
    }

    /// The notice goes to the supervisor's push; its outcome comes back. A
    /// refusal the supervisor answered (a 4xx) is for good; a 5xx, or an
    /// answer that does not read, is one that never came.
    fn notify(&self, notice: PushNotice) -> NotifyExchange {
        let asked = self.ask(|id| FromCore::Notify { id }, notice.to_body());
        Box::pin(async move {
            match asked.await? {
                (200, body) => PushOutcome::parse(&body)
                    .map(Notified::Queued)
                    .map_err(|_| RelayError::Interrupted),
                (status @ 400..=499, _) => Ok(Notified::Refused(status)),
                _ => Err(RelayError::Interrupted),
            }
        })
    }
}

/// The turns waiting for the supervisor, by id.
type TurnsWaiting = Arc<Mutex<HashMap<u64, oneshot::Sender<()>>>>;

/// Asks the supervisor for the school's turns over the link.
struct LinkTurns {
    frames: mpsc::Sender<Zeroizing<Vec<u8>>>,
    waiting: TurnsWaiting,
    next: AtomicU64,
}

impl Turns for LinkTurns {
    fn turn(&self) -> TurnFuture<'_> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (granted, turn) = oneshot::channel();
        self.waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id, granted);
        let frame = core_link::encode(&FromCore::Turn { id }, b"");
        Box::pin(async move {
            let frame = frame.map_err(|_| "a turn's frame did not encode".to_owned())?;
            self.frames
                .send(Zeroizing::new(frame))
                .await
                .map_err(|_| "the link closed".to_owned())?;
            turn.await.map_err(|_| "the link closed".to_owned())
        })
    }
}

/// Reads one frame: its header as `T` and its body; `None` at the end.
async fn read_frame<T: DeserializeOwned, R: AsyncRead + Unpin>(
    reader: &mut R,
) -> io::Result<Option<(T, Vec<u8>)>> {
    let invalid = |error: rhythm_device_sync::Error| {
        io::Error::new(io::ErrorKind::InvalidData, error.to_string())
    };
    let mut length = [0_u8; core_link::LENGTH_BYTES];
    match reader.read_exact(&mut length).await {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    // A key's frame holds the key: its header is cleared once read.
    let mut header = Zeroizing::new(vec![
        0;
        core_link::length(length, MAX_HEADER_BYTES)
            .map_err(invalid)?
    ]);
    reader.read_exact(&mut header).await?;
    reader.read_exact(&mut length).await?;
    let mut body = vec![0; core_link::length(length, MAX_ANSWER_BODY_BYTES).map_err(invalid)?];
    reader.read_exact(&mut body).await?;
    Ok(Some((core_link::header(&header).map_err(invalid)?, body)))
}

async fn write_frames(mut writer: OwnedWriteHalf, mut frames: mpsc::Receiver<Zeroizing<Vec<u8>>>) {
    while let Some(frame) = frames.recv().await {
        if writer.write_all(&frame).await.is_err() {
            break;
        }
    }
}

/// Answers go to their requests and turns to who waits for them; the rest
/// to the core, with its body (a job's). At the link's end every request
/// and turn waiting is answered with nothing.
async fn read_frames(
    mut reader: OwnedReadHalf,
    pending: Answers,
    turns: TurnsWaiting,
    control: mpsc::Sender<(ToCore, Vec<u8>)>,
) {
    loop {
        match read_frame::<ToCore, _>(&mut reader).await {
            Ok(Some((ToCore::Answer { id, status }, body))) => {
                if let Some(answer) = answers(&pending).remove(&id) {
                    let _ = answer.send((status, body));
                }
            }
            Ok(Some((ToCore::Turn { id }, _))) => {
                if let Some(granted) = turns
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&id)
                {
                    let _ = granted.send(());
                }
            }
            Ok(Some(message)) => {
                if control.send(message).await.is_err() {
                    break;
                }
            }
            Ok(None) => break,
            Err(error) => {
                eprintln!("error: the link broke: {}", error.kind());
                break;
            }
        }
    }
    answers(&pending).clear();
    turns
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
}

fn send(frames: &mpsc::Sender<Zeroizing<Vec<u8>>>, message: &FromCore) {
    if let Ok(frame) = core_link::encode(message, b"") {
        let _ = frames.try_send(Zeroizing::new(frame));
    }
}

async fn run(invocation: Invocation, link: std::os::unix::net::UnixStream) -> ExitCode {
    let profile = invocation.profile;
    let Ok(stream) = tokio::net::UnixStream::from_std(link) else {
        return ExitCode::from(EXIT_FAILURE);
    };
    let (mut reader, writer) = stream.into_split();
    let (frames, outgoing) = mpsc::channel(LINK_FRAMES);
    let writing = tokio::spawn(write_frames(writer, outgoing));
    let join = match read_frame::<ToCore, _>(&mut reader).await {
        Ok(Some((ToCore::Join(join), _))) => join,
        _ => {
            eprintln!("error: the supervisor sent no join");
            return ExitCode::from(EXIT_FAILURE);
        }
    };
    let pending = Answers::default();
    let relay = Arc::new(LinkRelay {
        frames: frames.clone(),
        answers: pending.clone(),
        next: AtomicU64::new(1),
    });
    let (control, mut received) = mpsc::channel(LINK_FRAMES);
    let waiting_turns = TurnsWaiting::default();
    let reading = tokio::spawn(read_frames(reader, pending, waiting_turns.clone(), control));
    let turns = Arc::new(LinkTurns {
        frames: frames.clone(),
        waiting: waiting_turns,
        next: AtomicU64::new(1),
    });
    let school = match invocation.eclass {
        #[cfg(feature = "test-eclass")]
        Some(port) => School::loopback(port, turns),
        _ => School::sogang(turns),
    };
    let core = match ServerCore::open(&profile, relay, school) {
        Ok(core) => core,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(EXIT_FAILURE);
        }
    };
    if let Err(message) = core.join(&join) {
        eprintln!("error: cannot join the account's space: {message}");
        core.shutdown().await;
        return ExitCode::from(EXIT_FAILURE);
    }
    drop(join);
    if let Some(feed) = invocation.feed {
        core.read_feed(feed);
    }
    core.start();
    send(&frames, &FromCore::Ready);
    eprintln!("rhythm-core-host: ready");
    let Ok(mut terminate) =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    else {
        core.shutdown().await;
        return ExitCode::from(EXIT_FAILURE);
    };
    let mut jobs = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            message = received.recv() => match message {
                // The link closed: the supervisor stops this core.
                None => break,
                Some((ToCore::Key { key }, _)) => match core.hold_key(key) {
                    Ok(commit) => send(&frames, &FromCore::KeyHeld { commit }),
                    Err(KeyRefused) => send(&frames, &FromCore::KeyRefused),
                },
                Some((ToCore::Forget, _)) => core.forget_key(),
                Some((ToCore::Moved, _)) => core.space_moved(),
                // The operator's AI: the account's AI jobs run with it (B36).
                Some((ToCore::Ai(settings), _)) => core.hold_ai(settings),
                Some((ToCore::Secret { name, ciphertext, key_version }, _)) => {
                    core.hold_secret(&name, ciphertext, key_version);
                }
                Some((ToCore::SecretGone { name }, _)) => core.drop_secret(&name),
                Some((ToCore::Job { id, method, path, .. }, body)) => {
                    let job = core.job(method, &path, body);
                    let frames = frames.clone();
                    jobs.spawn(async move {
                        let answer = job.await;
                        if let Ok(frame) = core_link::encode(
                            &FromCore::Done {
                                id,
                                status: answer.status,
                                content_type: answer.content_type,
                            },
                            &answer.body,
                        ) {
                            let _ = frames.send(Zeroizing::new(frame)).await;
                        }
                    });
                }
                Some((ToCore::Join(_) | ToCore::Answer { .. } | ToCore::Turn { .. }, _)) => {}
            },
            Some(_) = jobs.join_next(), if !jobs.is_empty() => {}
            _ = terminate.recv() => break,
        }
    }
    jobs.shutdown().await;
    eprintln!("rhythm-core-host: stopping");
    core.shutdown().await;
    reading.abort();
    drop(frames);
    let _ = tokio::time::timeout(Duration::from_secs(5), writing).await;
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn the_profile_is_the_only_argument() {
        let parse = |list: &[&str]| profile(list.iter().map(OsString::from));
        assert_eq!(
            parse(&["--profile", "/var/lib/rhythm/accounts/a/core"]).unwrap(),
            Some(PathBuf::from("/var/lib/rhythm/accounts/a/core"))
        );
        assert_eq!(parse(&["--help"]).unwrap(), None);
        for list in [
            &[][..],
            &["--profile"],
            &["--profile", "relative"],
            &["serve"],
        ] {
            assert!(parse(list).is_err(), "{list:?}");
        }
    }

    /// The relay's requests and the school's turns reach the other end of
    /// the link as frames, and the answers and turns come back to who asked;
    /// at the link's end a request or a turn waiting gets nothing.
    #[tokio::test]
    async fn requests_answers_and_turns_cross_the_link() {
        let (here, there) = tokio::net::UnixStream::pair().unwrap();
        let (reader, writer) = here.into_split();
        let (frames, outgoing) = mpsc::channel(LINK_FRAMES);
        tokio::spawn(write_frames(writer, outgoing));
        let pending = Answers::default();
        let (control, mut received) = mpsc::channel(LINK_FRAMES);
        let turns = TurnsWaiting::default();
        tokio::spawn(read_frames(reader, pending.clone(), turns.clone(), control));
        let link_turns = LinkTurns {
            frames: frames.clone(),
            waiting: turns,
            next: AtomicU64::new(1),
        };
        let relay = LinkRelay {
            frames,
            answers: pending,
            next: AtomicU64::new(1),
        };
        let (mut supervisor_reads, mut supervisor_writes) = there.into_split();
        let asked = relay.exchange(RelayRequest {
            method: core_link::Method::Post,
            path: "/v1/batches".into(),
            token: core_link::LinkToken::new("0f".repeat(32)),
            body: b"{}".to_vec(),
        });
        let supervisor = tokio::spawn(async move {
            let (mut request, mut turn) = (None, None);
            for _ in 0..2 {
                let (frame, body) = read_frame::<FromCore, _>(&mut supervisor_reads)
                    .await
                    .unwrap()
                    .unwrap();
                match frame {
                    FromCore::Request { id, path, .. } => {
                        assert_eq!(
                            (path.as_str(), body.as_slice()),
                            ("/v1/batches", &b"{}"[..])
                        );
                        request = Some(id);
                    }
                    FromCore::Turn { id } => turn = Some(id),
                    other => panic!("{other:?}"),
                }
            }
            for message in [
                ToCore::Moved,
                ToCore::Answer {
                    id: request.unwrap(),
                    status: 200,
                },
                ToCore::Turn { id: turn.unwrap() },
            ] {
                supervisor_writes
                    .write_all(&core_link::encode(&message, b"{\"rev\":3}").unwrap())
                    .await
                    .unwrap();
            }
            (supervisor_reads, supervisor_writes)
        });
        let (answer, turn) = tokio::join!(asked, link_turns.turn());
        let answer = answer.unwrap();
        assert_eq!(
            (answer.status, answer.body.as_slice()),
            (200, &b"{\"rev\":3}"[..])
        );
        assert_eq!(turn, Ok(()));
        assert_eq!(
            received.recv().await.map(|(message, _)| message),
            Some(ToCore::Moved)
        );
        let (reads, writes) = supervisor.await.unwrap();
        // The supervisor goes: a request or a turn waiting gets nothing.
        let waiting = relay.exchange(RelayRequest {
            method: core_link::Method::Get,
            path: "/v1/status".into(),
            token: core_link::LinkToken::new("0f".repeat(32)),
            body: Vec::new(),
        });
        let turn = link_turns.turn();
        drop((reads, writes));
        assert!(matches!(
            waiting.await,
            Err(RelayError::Interrupted | RelayError::Unreachable)
        ));
        assert!(turn.await.is_err());
        assert_eq!(received.recv().await, None);
    }

    /// A batch for the shared embedding goes as an `embed` frame and its
    /// answer comes back to it; an answer that does not read is none.
    #[tokio::test]
    async fn embedding_batches_cross_the_link() {
        use rhythm_device_sync::wire::core_link::{EmbedNotice, EmbedUnavailable};
        let (here, there) = tokio::net::UnixStream::pair().unwrap();
        let (reader, writer) = here.into_split();
        let (frames, outgoing) = mpsc::channel(LINK_FRAMES);
        tokio::spawn(write_frames(writer, outgoing));
        let pending = Answers::default();
        let (control, _received) = mpsc::channel(LINK_FRAMES);
        tokio::spawn(read_frames(
            reader,
            pending.clone(),
            TurnsWaiting::default(),
            control,
        ));
        let relay = LinkRelay {
            frames,
            answers: pending,
            next: AtomicU64::new(1),
        };
        let request = EmbedRequest {
            config_hash: "ab".repeat(32),
            notices: vec![EmbedNotice {
                title: "장학금 안내".into(),
                body: "본문".into(),
            }],
        };
        let (mut supervisor_reads, mut supervisor_writes) = there.into_split();
        let first = relay.embed(request.clone());
        let second = relay.embed(request.clone());
        let busy = EmbedAnswer::unavailable(EmbedUnavailable::Busy);
        let answer = busy.to_body().unwrap();
        let supervisor = tokio::spawn(async move {
            let mut ids = Vec::new();
            for _ in 0..2 {
                let (message, body) = read_frame::<FromCore, _>(&mut supervisor_reads)
                    .await
                    .unwrap()
                    .unwrap();
                let FromCore::Embed { id } = message else {
                    panic!("{message:?}");
                };
                assert_eq!(EmbedRequest::parse(&body).unwrap(), request);
                ids.push(id);
            }
            for (id, body) in [(ids[0], answer.as_slice()), (ids[1], b"not json")] {
                supervisor_writes
                    .write_all(
                        &core_link::encode(&ToCore::Answer { id, status: 200 }, body).unwrap(),
                    )
                    .await
                    .unwrap();
            }
            (supervisor_reads, supervisor_writes)
        });
        // A frame leaves when its future is first polled: both wait at once.
        let (first, second) = tokio::join!(first, second);
        assert_eq!(first.unwrap(), busy);
        assert_eq!(second.unwrap_err(), RelayError::Interrupted);
        drop(supervisor.await.unwrap());
    }

    /// A notice goes as a `notify` frame with the notice as its body; the
    /// outcome comes back, a 4xx is a refusal for good and a 5xx none.
    #[tokio::test]
    async fn notices_cross_the_link() {
        let (here, there) = tokio::net::UnixStream::pair().unwrap();
        let (reader, writer) = here.into_split();
        let (frames, outgoing) = mpsc::channel(LINK_FRAMES);
        tokio::spawn(write_frames(writer, outgoing));
        let pending = Answers::default();
        let (control, _received) = mpsc::channel(LINK_FRAMES);
        tokio::spawn(read_frames(
            reader,
            pending.clone(),
            TurnsWaiting::default(),
            control,
        ));
        let relay = LinkRelay {
            frames,
            answers: pending,
            next: AtomicU64::new(1),
        };
        let notice = PushNotice {
            category: "replan".into(),
            title: "다시 맞추기 제안".into(),
            body: "약속과 겹칩니다.".into(),
            target: Some("replan/0190d5c8-4444-7555-8666-777788889999".into()),
            dedupe: Some("replan:0190d5c8-4444-7555-8666-777788889999".into()),
            admits: None,
            expires_at_ms: Some(1_800_000_000_000),
        };
        let outcome = PushOutcome {
            devices: 2,
            queued: 1,
            filtered: 1,
            ..PushOutcome::default()
        };
        let (mut supervisor_reads, mut supervisor_writes) = there.into_split();
        let asked = [
            relay.notify(notice.clone()),
            relay.notify(notice.clone()),
            relay.notify(notice.clone()),
        ];
        let answer = outcome.to_body().unwrap();
        let expected = notice.clone();
        let supervisor = tokio::spawn(async move {
            let mut ids = Vec::new();
            for _ in 0..3 {
                let (message, body) = read_frame::<FromCore, _>(&mut supervisor_reads)
                    .await
                    .unwrap()
                    .unwrap();
                let FromCore::Notify { id } = message else {
                    panic!("{message:?}");
                };
                assert_eq!(PushNotice::parse(&body).unwrap(), expected);
                ids.push(id);
            }
            ids.sort_unstable();
            for (id, status, body) in [
                (ids[0], 200, answer.as_slice()),
                (
                    ids[1],
                    403,
                    br#"{"code":"forbidden","message":"off"}"#.as_slice(),
                ),
                (ids[2], 500, b"".as_slice()),
            ] {
                supervisor_writes
                    .write_all(&core_link::encode(&ToCore::Answer { id, status }, body).unwrap())
                    .await
                    .unwrap();
            }
            (supervisor_reads, supervisor_writes)
        });
        let [first, second, third] = asked;
        let (first, second, third) = tokio::join!(first, second, third);
        assert_eq!(first.unwrap(), Notified::Queued(outcome));
        assert_eq!(second.unwrap(), Notified::Refused(403));
        assert_eq!(third.unwrap_err(), RelayError::Interrupted);
        drop(supervisor.await.unwrap());
    }
}
