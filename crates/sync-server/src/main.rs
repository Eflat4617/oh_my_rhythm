//! `rhythm-sync-server`: device sync's server on the command line.
//!
//! `serve` listens on a loopback address until it is asked to stop: Ctrl+C
//! everywhere, SIGTERM on Unix and Ctrl+Break on Windows. While it runs it
//! makes a daily backup. The other commands work on the same data file, also
//! while `serve` runs, except `restore`, which needs the server stopped.

mod model_commands;

use std::fs::File;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rhythm_device_sync::wire::{DeviceInfo, is_uuid};
#[cfg(unix)]
use rhythm_sync_server::accounts::feed::{FeedHost, database as feed_database};
use rhythm_sync_server::accounts::{
    self, AccountState, Accounts, KeyHolder, MemoryKeys, Mode, Pepper, Supervisor, ops, space_dir,
};
#[cfg(unix)]
use rhythm_sync_server::accounts::{CoreSettings, Cores};
use rhythm_sync_server::ai;
#[cfg(unix)]
use rhythm_sync_server::embedding::{EmbedSettings, Embedder};
use rhythm_sync_server::maintenance::{self, BackupKind, LockError, MaintenanceError, Summary};
use rhythm_sync_server::push::fcm::{Fcm, ServiceAccount};
use rhythm_sync_server::system::{Clock as _, OsRandom, SystemClock};
use rhythm_sync_server::{Server, Store, StoreError};

const USAGE: &str = "\
rhythm-sync-server — Rhythm's device sync server

USAGE:
    rhythm-sync-server <COMMAND> [OPTIONS]

COMMANDS:
    init              Create the data directory and an empty sync space
    init --accounts   Create the data directory of a server with accounts and,
                      when it does not exist, the pepper file (--pepper)
    serve             Serve protocol v1 on a loopback address until stopped,
                      making a daily backup (the newest 14 are kept)
    pair-code         Make a pairing code for a new device (ten minutes, one use)
    devices           List the paired devices
    revoke <DEVICE>   Revoke a device by id: its token stops working at once
    backup [FILE]     Write a backup of the data, to FILE or into the data
                      directory's backups folder
    check             Check that the data file is consistent
    restore <FILE>    Replace the data with a backup under a new epoch: every
                      device stops until its user chooses. Stop serve first

ACCOUNT COMMANDS (a directory made with init --accounts; they need --pepper):
    account add <NAME>              Make an account and its invitation code
                                    (seven days, one use)
    account list                    List the accounts
    account invite <NAME> [--reset] A new invitation; --reset for an account
                                    that has a password (its owner sets a new one)
    account disable <NAME>          Turn an account off: no login, no request
    account enable <NAME>           Turn it on again
    account devices <NAME>          List an account's devices
    account revoke <NAME> <DEVICE>  Revoke one of its devices by id
    account adopt <NAME> --from <FILE>
                                    Make a one-space server's data file the
                                    space of an account no device has logged in
                                    to yet (same space and epoch). Stop serve first

MODEL COMMANDS (a directory made with init --accounts; the shared embedding):
    model status      Whether the pinned embedding model is installed and its
                      whole file matches its pin; without it notices are not
                      classified
    model install     Download the pinned model (Hugging Face, the pinned
                      revision, checked against its size and SHA-256) into
                      the data directory's embedding folder
    model check --llama <FILE>
                      Run the engine once on synthetic notices: the times it
                      took and its peak memory

OPTIONS:
    --data-dir <DIR>  Data directory [env: RHYTHM_SYNC_DATA_DIR]
    --listen <ADDR>   serve: loopback address and port [default: 127.0.0.1:7820]
    --pepper <FILE>   Account mode's pepper file, outside the data directory
                      [env: RHYTHM_SYNC_PEPPER]
    --core-host <FILE>
                      serve, account mode: the rhythm-core-host binary; one core
                      runs per account and holds its key (Linux)
                      [env: RHYTHM_CORE_HOST]
    --fcm <FILE>      serve, account mode: the Firebase service account's JSON
                      key, outside the data directory and readable by its owner
                      only; phones that register then get pushes through FCM
                      [env: RHYTHM_SYNC_FCM]
    --llama <FILE>    serve and model check, account mode: the llama-server of
                      the shared embedding the accounts' cores classify their
                      notices with (Linux) [env: RHYTHM_SYNC_LLAMA]
    --feed            serve, account mode with --core-host: keep Sogang's signed
                      public notice feed once for the server (<data>/feed) and
                      have the accounts' cores push each account's phones its
                      new notices (Linux)
    --ai-key <FILE>   serve, account mode with --core-host: the operator's AI
                      API key (one line), outside the data directory and
                      readable by its owner only; the accounts' cores run the
                      AI tasks their devices hand over with it, without a
                      daily limit [env: RHYTHM_SYNC_AI_KEY]
    --ai-address <URL>
                      serve, with --ai-key: the OpenAI-compatible address
                      [default: https://opencode.ai/inference/go/openai/v1]
    --ai-model <NAME> serve, with --ai-key [default: deepseek-v4.1-flash]
    --ai-effort <none|low|medium|high>
                      serve, with --ai-key: the reasoning effort the requests
                      carry [default: medium]
    --ai-prices <INPUT,OUTPUT,CACHED>
                      serve, with --ai-key: the model's prices in dollars per
                      million input, output and cached input tokens, which
                      the spend record counts with (no limit applies)
                      [default: 0.30,1.20,0.006, DeepSeek V4.1 Flash's]
    --help            Print this help
    --version         Print the version

The server speaks plain HTTP on loopback only. Publish it behind a TLS reverse
proxy (a server with accounts: Caddy, as crates/sync-server/deploy/Caddyfile
has it) or inside a tailnet with `tailscale serve` (HTTPS): devices accept
https:// origins only. In account mode a client's address for the login
limits is the last X-Forwarded-For entry of a request from loopback. Logs are JSON lines on stderr; RHYTHM_SYNC_LOG sets
their level (debug, info, warn, error).";

const DEFAULT_LISTEN: &str = "127.0.0.1:7820";
const DATA_DIR_VARIABLE: &str = "RHYTHM_SYNC_DATA_DIR";
const PEPPER_VARIABLE: &str = "RHYTHM_SYNC_PEPPER";
const CORE_HOST_VARIABLE: &str = "RHYTHM_CORE_HOST";
const FCM_VARIABLE: &str = "RHYTHM_SYNC_FCM";
const LLAMA_VARIABLE: &str = "RHYTHM_SYNC_LLAMA";
const AI_KEY_VARIABLE: &str = "RHYTHM_SYNC_AI_KEY";
/// The longest the push delivery loop sleeps between looks.
const PUSH_LOOK_INTERVAL: Duration = Duration::from_secs(60);
/// How often account mode's `serve` drops the keys of accounts the
/// operator turned off or rekeyed meanwhile.
const KEY_SWEEP_INTERVAL: Duration = Duration::from_secs(60);

/// How long requests in flight may run after a shutdown signal.
const DRAIN_DEADLINE: Duration = Duration::from_secs(10);
/// How long the accounts' cores may take to stop after a shutdown signal:
/// each gets `accounts::cores::STOP_DEADLINE` before it is killed.
#[cfg(unix)]
const CORES_DEADLINE: Duration = Duration::from_secs(25);
/// How long the shared embedding may take to stop its engine.
#[cfg(unix)]
const EMBEDDING_DEADLINE: Duration = Duration::from_secs(10);
/// How often `serve` looks whether a daily backup is due.
const BACKUP_CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);

const EXIT_FAILURE: u8 = 1;
const EXIT_USAGE: u8 = 2;
const EXIT_ALREADY_RUNNING: u8 = 3;

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Init,
    InitAccounts,
    Serve { listen: SocketAddr },
    Account(AccountCommand),
    PairCode,
    Devices,
    Revoke { device: String },
    Backup { to: Option<PathBuf> },
    Check,
    Restore { from: PathBuf },
    Model(ModelCommand),
    Help,
    Version,
}

/// The operator's commands of the shared embedding's model.
#[derive(Debug, PartialEq, Eq)]
enum ModelCommand {
    Status,
    Install,
    Check,
}

/// The operator's commands of account mode.
#[derive(Debug, PartialEq, Eq)]
enum AccountCommand {
    Add { name: String },
    List,
    Invite { name: String, reset: bool },
    Disable { name: String },
    Enable { name: String },
    Devices { name: String },
    Revoke { name: String, device: String },
    Adopt { name: String, from: PathBuf },
}

#[derive(Debug, PartialEq, Eq)]
struct Invocation {
    command: Command,
    data_dir: Option<PathBuf>,
    pepper: Option<PathBuf>,
    core_host: Option<PathBuf>,
    fcm: Option<PathBuf>,
    llama: Option<PathBuf>,
    /// `serve --feed`: the shared notice feed (E1).
    feed: bool,
    ai: AiOptions,
}

/// `serve`'s AI options (`--ai-*`).
#[derive(Debug, Default, PartialEq, Eq)]
struct AiOptions {
    key: Option<PathBuf>,
    address: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    prices: Option<String>,
}

impl AiOptions {
    fn any(&self) -> bool {
        self.key.is_some() || self.settings()
    }

    /// Whether an option other than the key is given.
    fn settings(&self) -> bool {
        self.address.is_some()
            || self.model.is_some()
            || self.effort.is_some()
            || self.prices.is_some()
    }
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Invocation, String> {
    let mut args = args.into_iter();
    let mut name = None;
    let mut positional = Vec::new();
    let mut data_dir = None;
    let mut listen = None;
    let mut pepper = None;
    let mut core_host = None;
    let mut fcm = None;
    let mut llama = None;
    let mut feed = false;
    let mut ai = AiOptions::default();
    let mut from = None;
    let mut accounts = false;
    let mut reset = false;
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--help" | "-h" => {
                return Ok(Invocation {
                    command: Command::Help,
                    data_dir: None,
                    pepper: None,
                    core_host: None,
                    fcm: None,
                    llama: None,
                    feed: false,
                    ai: AiOptions::default(),
                });
            }
            "--version" | "-V" => {
                return Ok(Invocation {
                    command: Command::Version,
                    data_dir: None,
                    pepper: None,
                    core_host: None,
                    fcm: None,
                    llama: None,
                    feed: false,
                    ai: AiOptions::default(),
                });
            }
            "--data-dir" => data_dir = Some(PathBuf::from(value()?)),
            "--listen" => listen = Some(value()?),
            "--pepper" => pepper = Some(PathBuf::from(value()?)),
            "--core-host" => core_host = Some(PathBuf::from(value()?)),
            "--fcm" => fcm = Some(PathBuf::from(value()?)),
            "--llama" => llama = Some(PathBuf::from(value()?)),
            "--feed" => feed = true,
            "--ai-key" => ai.key = Some(PathBuf::from(value()?)),
            "--ai-address" => ai.address = Some(value()?),
            "--ai-model" => ai.model = Some(value()?),
            "--ai-effort" => ai.effort = Some(value()?),
            "--ai-prices" => ai.prices = Some(value()?),
            "--from" => from = Some(PathBuf::from(value()?)),
            "--accounts" => accounts = true,
            "--reset" => reset = true,
            flag if flag.starts_with('-') => return Err(format!("unknown option {flag}")),
            _ if name.is_none() => name = Some(arg),
            _ => positional.push(arg),
        }
    }
    let name = name.ok_or_else(|| "no command".to_owned())?;
    if listen.is_some() && name != "serve" {
        return Err("--listen is an option of serve".to_owned());
    }
    if accounts && name != "init" {
        return Err("--accounts is an option of init".to_owned());
    }
    if core_host.is_some() && name != "serve" {
        return Err("--core-host is an option of serve".to_owned());
    }
    if fcm.is_some() && name != "serve" {
        return Err("--fcm is an option of serve".to_owned());
    }
    if feed && name != "serve" {
        return Err("--feed is an option of serve".to_owned());
    }
    if ai.any() && name != "serve" {
        return Err(
            "--ai-key, --ai-address, --ai-model, --ai-effort and --ai-prices are options of serve"
                .to_owned(),
        );
    }
    if pepper.is_some() && !(name == "serve" || name == "account" || (name == "init" && accounts)) {
        return Err("--pepper is an option of init --accounts, serve and account".to_owned());
    }
    let mut positional = positional.into_iter();
    let command = match name.as_str() {
        "init" if accounts => Command::InitAccounts,
        "init" => Command::Init,
        "serve" => Command::Serve {
            listen: loopback(listen.as_deref().unwrap_or(DEFAULT_LISTEN))?,
        },
        "pair-code" => Command::PairCode,
        "devices" => Command::Devices,
        "revoke" => {
            let device = positional.next().ok_or("revoke needs a device id")?;
            if !is_uuid(&device) {
                return Err("revoke needs a device id as `devices` lists it".to_owned());
            }
            Command::Revoke { device }
        }
        "backup" => Command::Backup {
            to: positional.next().map(PathBuf::from),
        },
        "check" => Command::Check,
        "restore" => Command::Restore {
            from: positional
                .next()
                .map(PathBuf::from)
                .ok_or("restore needs the backup file to restore")?,
        },
        "account" => Command::Account(account_command(&mut positional, reset, from.take())?),
        "model" => Command::Model(model_command(&mut positional)?),
        other => return Err(format!("unknown command {other}")),
    };
    if llama.is_some()
        && !matches!(
            command,
            Command::Serve { .. } | Command::Model(ModelCommand::Check)
        )
    {
        return Err("--llama is an option of serve and model check".to_owned());
    }
    if reset && !matches!(command, Command::Account(AccountCommand::Invite { .. })) {
        return Err("--reset is an option of account invite".to_owned());
    }
    if from.is_some() {
        return Err("--from is an option of account adopt".to_owned());
    }
    if positional.next().is_some() {
        return Err(format!("{name} takes no more arguments"));
    }
    Ok(Invocation {
        command,
        data_dir,
        pepper,
        core_host,
        fcm,
        llama,
        feed,
        ai,
    })
}

/// The subcommand of `model`.
fn model_command(positional: &mut impl Iterator<Item = String>) -> Result<ModelCommand, String> {
    let subcommand = positional
        .next()
        .ok_or("model needs a subcommand: status, install, check")?;
    Ok(match subcommand.as_str() {
        "status" => ModelCommand::Status,
        "install" => ModelCommand::Install,
        "check" => ModelCommand::Check,
        other => return Err(format!("unknown model command {other}")),
    })
}

/// The subcommand of `account` and its arguments.
fn account_command(
    positional: &mut impl Iterator<Item = String>,
    reset: bool,
    from: Option<PathBuf>,
) -> Result<AccountCommand, String> {
    let subcommand = positional.next().ok_or(
        "account needs a subcommand: add, list, invite, disable, enable, devices, revoke, adopt",
    )?;
    let adopting = subcommand == "adopt";
    if !adopting && from.is_some() {
        return Err("--from is an option of account adopt".to_owned());
    }
    let mut name = || {
        positional
            .next()
            .ok_or_else(|| format!("account {subcommand} needs an account name"))
    };
    Ok(match subcommand.as_str() {
        "add" => AccountCommand::Add { name: name()? },
        "list" => AccountCommand::List,
        "invite" => AccountCommand::Invite {
            name: name()?,
            reset,
        },
        "disable" => AccountCommand::Disable { name: name()? },
        "enable" => AccountCommand::Enable { name: name()? },
        "devices" => AccountCommand::Devices { name: name()? },
        "revoke" => {
            let name = name()?;
            let device = positional
                .next()
                .ok_or("account revoke needs a device id")?;
            if !is_uuid(&device) {
                return Err(
                    "account revoke needs a device id as `account devices` lists it".to_owned(),
                );
            }
            AccountCommand::Revoke { name, device }
        }
        "adopt" => AccountCommand::Adopt {
            name: name()?,
            from: from.ok_or("account adopt needs --from <FILE>")?,
        },
        other => return Err(format!("unknown account command {other}")),
    })
}

/// A loopback address: the server speaks plain HTTP and must not be
/// reachable from the network without a TLS front (D54).
fn loopback(text: &str) -> Result<SocketAddr, String> {
    let address: SocketAddr = text
        .parse()
        .map_err(|_| "--listen must be an address and port such as 127.0.0.1:7820".to_owned())?;
    if !address.ip().is_loopback() {
        return Err(
            "--listen must be a loopback address (127.0.0.1 or [::1]): the server speaks plain \
             HTTP; publish it with `tailscale serve` or a TLS reverse proxy"
                .to_owned(),
        );
    }
    Ok(address)
}

fn data_dir(given: Option<PathBuf>) -> Result<PathBuf, String> {
    given
        .or_else(|| {
            std::env::var_os(DATA_DIR_VARIABLE)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        })
        .ok_or_else(|| format!("no data directory: pass --data-dir or set {DATA_DIR_VARIABLE}"))
}

fn init_logging() {
    let level = match std::env::var("RHYTHM_SYNC_LOG").as_deref() {
        Ok("debug") => tracing::Level::DEBUG,
        Ok("warn") => tracing::Level::WARN,
        Ok("error") => tracing::Level::ERROR,
        _ => tracing::Level::INFO,
    };
    // JSON lines on stderr. What appears in them is restricted at the call
    // sites: ids, codes, counts and durations only.
    tracing_subscriber::fmt()
        .json()
        .with_max_level(level)
        .with_writer(std::io::stderr)
        .init();
}

/// Takes the exclusive lock of the data directory, so two servers never
/// serve one file and no restore replaces it under a server. The operating
/// system releases it when the process ends.
fn lock_data_dir(directory: &Path) -> Result<File, u8> {
    maintenance::lock(directory).map_err(|error| match error {
        LockError::Held => {
            tracing::error!(target: "rhythm_sync::server", "another server is using this data directory");
            EXIT_ALREADY_RUNNING
        }
        LockError::Io(error) => {
            tracing::error!(target: "rhythm_sync::server", kind = ?error.kind(), "cannot lock the data directory");
            EXIT_FAILURE
        }
    })
}

/// Makes a daily backup whenever the newest one is a day old, looking every
/// hour (`maintenance::daily_backup`), until the task is aborted.
async fn daily_backups(directory: PathBuf) {
    loop {
        let folder = directory.clone();
        let started = Instant::now();
        let made = tokio::task::spawn_blocking(move || {
            maintenance::daily_backup(&folder, SystemClock.now_ms())
        })
        .await;
        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        match made {
            Ok(Ok(daily)) => {
                if let Some((_, summary)) = &daily.made {
                    tracing::info!(
                        target: "rhythm_sync::backup",
                        kind = "daily",
                        head = summary.head,
                        records = summary.records,
                        removed = daily.removed.len(),
                        duration_ms,
                        "backup made"
                    );
                }
            }
            Ok(Err(error)) => {
                tracing::error!(target: "rhythm_sync::backup", reason = error.label(), "daily backup failed");
            }
            Err(_) => {
                tracing::error!(target: "rhythm_sync::backup", "daily backup failed");
            }
        }
        tokio::time::sleep(BACKUP_CHECK_INTERVAL).await;
    }
}

/// Drops, every hour, the parts of batches that can never be committed
/// (`Store::prune_uploads`), until the task is aborted.
async fn prune_uploads(server: Arc<Server>) {
    loop {
        let pruning = Arc::clone(&server);
        let pruned = tokio::task::spawn_blocking(move || {
            pruning.store().prune_uploads(SystemClock.now_ms())
        })
        .await;
        match pruned {
            Ok(Ok(0)) => {}
            Ok(Ok(uploads)) => {
                tracing::info!(target: "rhythm_sync::batch", uploads, "unfinished uploads dropped");
            }
            Ok(Err(_)) | Err(_) => {
                tracing::error!(target: "rhythm_sync::batch", "dropping unfinished uploads failed");
            }
        }
        tokio::time::sleep(BACKUP_CHECK_INTERVAL).await;
    }
}

/// Resolves when the process is asked to stop: Ctrl+C, or the platform's
/// polite request from a supervisor (`terminated`).
async fn shutdown_signal() {
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        () = terminated() => {}
    }
}

/// SIGTERM, as systemd stops a service. Never resolves when the handler
/// cannot be installed.
#[cfg(unix)]
async fn terminated() {
    use tokio::signal::unix::{SignalKind, signal};
    match signal(SignalKind::terminate()) {
        Ok(mut stream) => {
            stream.recv().await;
        }
        Err(_) => std::future::pending().await,
    }
}

/// Ctrl+Break: Windows has no SIGTERM, and this is how a parent stops a
/// console child it started in a process group of its own. Never resolves
/// when the handler cannot be installed.
#[cfg(windows)]
async fn terminated() {
    match tokio::signal::windows::ctrl_break() {
        Ok(mut stream) => {
            stream.recv().await;
        }
        Err(_) => std::future::pending().await,
    }
}

async fn serve(directory: &Path, listen: SocketAddr) -> Result<(), u8> {
    let _lock = lock_data_dir(directory)?;
    let store = Store::open(directory).map_err(|error| {
        tracing::error!(target: "rhythm_sync::server", reason = %error, "cannot open the data file");
        EXIT_FAILURE
    })?;
    let space = store.space().map_err(|_| EXIT_FAILURE)?;
    let listener = tokio::net::TcpListener::bind(listen).await.map_err(|error| {
        tracing::error!(target: "rhythm_sync::server", kind = ?error.kind(), "cannot bind the address");
        EXIT_FAILURE
    })?;
    let address = listener.local_addr().map_err(|_| EXIT_FAILURE)?;
    tracing::info!(
        target: "rhythm_sync::server",
        address = %address,
        head = space.head,
        records = space.records,
        sync_schema = space.sync_schema,
        "listening"
    );
    let server = Arc::new(Server::new(
        store,
        Arc::new(SystemClock),
        Arc::new(OsRandom),
    ));
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let pruning = tokio::spawn(prune_uploads(Arc::clone(&server)));
    let serving = tokio::spawn(rhythm_sync_server::serve(listener, server, async {
        let _ = stopped.await;
    }));
    let backups = tokio::spawn(daily_backups(directory.to_owned()));
    shutdown_signal().await;
    tracing::info!(target: "rhythm_sync::server", "shutdown requested; draining");
    backups.abort();
    pruning.abort();
    let _ = stop.send(());
    match tokio::time::timeout(DRAIN_DEADLINE, serving).await {
        Ok(Ok(Ok(()))) => {
            tracing::info!(target: "rhythm_sync::server", "stopped");
            Ok(())
        }
        Ok(_) => Err(EXIT_FAILURE),
        Err(_) => {
            // A batch either committed or rolled back; a pull cut short is
            // discarded by its device.
            tracing::warn!(target: "rhythm_sync::server", "drain deadline reached; exiting");
            Ok(())
        }
    }
}

/// The pepper file's path: `--pepper`, or `RHYTHM_SYNC_PEPPER`.
fn pepper_path(given: Option<PathBuf>) -> Result<PathBuf, String> {
    given
        .or_else(|| {
            std::env::var_os(PEPPER_VARIABLE)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        })
        .ok_or_else(|| {
            format!("account mode needs the pepper file: pass --pepper or set {PEPPER_VARIABLE}")
        })
}

/// Reads the pepper for a command of the operator's.
#[allow(clippy::print_stderr)]
fn operator_pepper(given: Option<PathBuf>, directory: &Path) -> Result<Pepper, u8> {
    let path = pepper_path(given).map_err(|message| {
        eprintln!("error: {message}");
        EXIT_USAGE
    })?;
    Pepper::open(&path, directory).map_err(|error| {
        eprintln!("error: {error}");
        EXIT_FAILURE
    })
}

/// Makes the data directory of a server with accounts and, when it does not
/// exist yet, the pepper file.
#[allow(clippy::print_stdout, clippy::print_stderr)]
fn init_accounts(directory: &Path, pepper: Option<PathBuf>) -> Result<(), u8> {
    let path = pepper_path(pepper).map_err(|message| {
        eprintln!("error: {message}");
        EXIT_USAGE
    })?;
    if accounts::mode(directory) != Mode::Empty {
        eprintln!(
            "error: {} holds a server's data already",
            directory.display()
        );
        return Err(EXIT_FAILURE);
    }
    let now_ms = SystemClock.now_ms();
    let made_pepper = if path.exists() {
        false
    } else {
        rhythm_sync_server::files::create_private_dir(directory).map_err(|error| {
            eprintln!("error: cannot make the data directory: {}", error.kind());
            EXIT_FAILURE
        })?;
        Pepper::create(&path, directory, &OsRandom).map_err(|error| {
            eprintln!("error: {error}");
            EXIT_FAILURE
        })?;
        true
    };
    if let Err(error) = Pepper::open(&path, directory) {
        eprintln!("error: {error}");
        return Err(EXIT_FAILURE);
    }
    Accounts::create(directory, now_ms).map_err(|error| {
        eprintln!("error: {error}");
        EXIT_FAILURE
    })?;
    println!(
        "Created a server with accounts in {}\npepper {} ({})\n\nKeep a copy of the pepper apart from the data and its backups: without it no one can log in.\nNext: `rhythm-sync-server serve`, then `rhythm-sync-server account add <name>` for each person.",
        directory.display(),
        path.display(),
        if made_pepper {
            "made now"
        } else {
            "already there"
        }
    );
    Ok(())
}

fn state_name(state: AccountState) -> &'static str {
    match state {
        AccountState::Invited => "invited",
        AccountState::Active => "active",
        AccountState::Disabled => "off",
    }
}

/// The operator's account commands.
#[allow(clippy::print_stdout, clippy::print_stderr, clippy::too_many_lines)]
fn run_account(
    command: AccountCommand,
    directory: &Path,
    pepper: Option<PathBuf>,
) -> Result<(), u8> {
    let now_ms = SystemClock.now_ms();
    let pepper = operator_pepper(pepper, directory)?;
    let accounts = Accounts::open(directory, pepper).map_err(|error| {
        eprintln!("error: {error}");
        EXIT_FAILURE
    })?;
    let failed = |error: rhythm_sync_server::ApiError| {
        eprintln!("error: {}", error.message);
        EXIT_FAILURE
    };
    let find = |name: &str| -> Result<accounts::Account, u8> {
        accounts.find(name).map_err(failed)?.ok_or_else(|| {
            eprintln!("error: no account has that name");
            EXIT_FAILURE
        })
    };
    let open_space = |account: &accounts::Account| {
        Store::open(&space_dir(directory, &account.id)).map_err(|error| {
            eprintln!("error: {error}");
            EXIT_FAILURE
        })
    };
    let disable = matches!(command, AccountCommand::Disable { .. });
    match command {
        AccountCommand::Add { name } => {
            let (account, invitation) = accounts.add(&name, now_ms, &OsRandom).map_err(failed)?;
            println!(
                "Account {} ({})\nInvitation code: {}\nIt works once, until {} (seven days). Give the person the server's address, the name {} and this code: the app's 초대 코드로 시작 sets the password on their device.",
                account.name,
                account.id,
                invitation.code.grouped(),
                time(invitation.expires_at_ms),
                account.name
            );
        }
        AccountCommand::List => {
            let list = accounts.list().map_err(failed)?;
            if list.is_empty() {
                println!("No accounts. Make one with `rhythm-sync-server account add <name>`.");
            }
            for account in list {
                let devices = accounts
                    .devices_of(&account.id)
                    .map_err(failed)?
                    .iter()
                    .filter(|device| device.revoked_at_ms.is_none())
                    .count();
                let key = account
                    .credentials
                    .as_ref()
                    .map_or_else(String::new, |credentials| {
                        format!(", key {}", credentials.key_version)
                    });
                println!(
                    "{}  {}\n    {}, made {}, {devices} device(s) logged in{key}",
                    account.name,
                    account.id,
                    state_name(account.state()),
                    time(account.created_at_ms)
                );
            }
        }
        AccountCommand::Invite { name, reset } => {
            let account = find(&name)?;
            let invitation = accounts
                .invite(&account.name, reset, now_ms, &OsRandom)
                .map_err(failed)?;
            println!(
                "Invitation code for {}: {}\nIt works once, until {} (seven days); it replaces an unused one.",
                account.name,
                invitation.code.grouped(),
                time(invitation.expires_at_ms)
            );
            if reset && account.credentials.is_some() {
                println!(
                    "It sets a new password. Redeemed on a device that is logged in, the account keeps its key and secrets; on another device the account gets a new key, its secrets are removed and its other devices are revoked."
                );
            }
        }
        AccountCommand::Disable { name } | AccountCommand::Enable { name } => {
            let account = accounts
                .set_disabled(&name, disable, now_ms)
                .map_err(failed)?;
            println!(
                "{} is {}.{}",
                account.name,
                if disable { "off" } else { "on" },
                if disable {
                    " Its devices are refused and a running server drops its key within a minute."
                } else {
                    ""
                }
            );
        }
        AccountCommand::Devices { name } => {
            let account = find(&name)?;
            let devices = open_space(&account)?.devices(None).map_err(failed)?;
            let platforms = accounts.devices_of(&account.id).map_err(failed)?;
            if devices.is_empty() {
                println!("No device has logged in to {}.", account.name);
            }
            for device in devices {
                let platform = platforms
                    .iter()
                    .find(|indexed| indexed.device == device.id)
                    .map_or("-", |indexed| indexed.platform.as_str());
                let state = device
                    .revoked_at_ms
                    .map_or_else(|| "active".to_owned(), |at| format!("revoked {}", time(at)));
                println!(
                    "{}  {}  {platform}\n    joined {}, last seen {}, {state}",
                    device.id,
                    device.name,
                    time(device.created_at_ms),
                    time(device.last_seen_at_ms)
                );
            }
        }
        AccountCommand::Revoke { name, device } => {
            let account = find(&name)?;
            let revoked = open_space(&account)?
                .revoke(&device, None, now_ms)
                .map_err(failed)?;
            accounts.drop_device(&device, now_ms).map_err(failed)?;
            println!(
                "Revoked {} ({}) of {}.",
                revoked.id, revoked.name, account.name
            );
        }
        AccountCommand::Adopt { name, from } => {
            let _lock = lock_data_dir(directory)?;
            let account = find(&name)?;
            match maintenance::adopt(&space_dir(directory, &account.id), &from, now_ms) {
                Ok(summary) => println!(
                    "Adopted {} as the space of {}.\n{}\nThe one-space server's devices are revoked here: each logs in to the account and merges from the base it kept.",
                    from.display(),
                    account.name,
                    describe(&summary)
                ),
                Err(error) => {
                    eprintln!("error: {error}\nNothing was changed.");
                    return Err(if matches!(error, MaintenanceError::ServerRunning) {
                        EXIT_ALREADY_RUNNING
                    } else {
                        EXIT_FAILURE
                    });
                }
            }
        }
    }
    Ok(())
}

/// `backup` and `check` on a server with accounts: the accounts file and
/// every space.
#[allow(clippy::print_stdout, clippy::print_stderr)]
fn run_accounts_maintenance(command: &Command, directory: &Path) -> Result<(), u8> {
    let now_ms = SystemClock.now_ms();
    match command {
        Command::Backup { to: Some(_) } => {
            eprintln!(
                "error: on a server with accounts, `backup` writes into each backups folder; it takes no FILE"
            );
            Err(EXIT_USAGE)
        }
        Command::Backup { to: None } => match ops::backup_all(directory, now_ms) {
            Ok(backups) => {
                println!(
                    "Backed up the accounts file to {}",
                    backups.accounts_file.display()
                );
                for (account, path, summary) in backups.spaces {
                    println!(
                        "Backed up the space of account {account} to {}\n    head {}, {} records",
                        path.display(),
                        summary.head,
                        summary.records
                    );
                }
                Ok(())
            }
            Err(error) => {
                eprintln!("error: {error}");
                Err(EXIT_FAILURE)
            }
        },
        Command::Check => match ops::check(directory) {
            Ok(report) => {
                for problem in &report.accounts_file {
                    println!("  - accounts file: {problem}");
                }
                for (account, space) in &report.spaces {
                    for problem in &space.problems {
                        println!("  - account {account}: {problem}");
                    }
                }
                if report.is_consistent() {
                    println!(
                        "The accounts file and the {} space(s) are consistent.",
                        report.spaces.len()
                    );
                    Ok(())
                } else {
                    println!("The data is NOT consistent (above).");
                    Err(EXIT_FAILURE)
                }
            }
            Err(error) => {
                eprintln!("error: {error}");
                Err(EXIT_FAILURE)
            }
        },
        _ => {
            eprintln!(
                "error: this directory holds accounts: pairing codes, devices, revoke and restore are `account …` commands here (see --help)"
            );
            Err(EXIT_FAILURE)
        }
    }
}

/// Account mode's daily backups (`ops::daily_backups`), looking every hour
/// until the task is aborted.
async fn account_daily_backups(directory: PathBuf) {
    loop {
        let folder = directory.clone();
        let made =
            tokio::task::spawn_blocking(move || ops::daily_backups(&folder, SystemClock.now_ms()))
                .await;
        match made {
            Ok(Ok(daily)) => {
                if daily.accounts_file.is_some() {
                    tracing::info!(target: "rhythm_sync::backup", kind = "daily", of = "accounts", "backup made");
                }
                for (account, made) in &daily.spaces {
                    if let Some((_, summary)) = made {
                        tracing::info!(
                            target: "rhythm_sync::backup",
                            kind = "daily",
                            account = %account,
                            head = summary.head,
                            records = summary.records,
                            "backup made"
                        );
                    }
                }
                for (account, reason) in &daily.failed {
                    tracing::error!(target: "rhythm_sync::backup", account = %account, reason, "daily backup failed");
                }
            }
            Ok(Err(error)) => {
                tracing::error!(target: "rhythm_sync::backup", reason = error.label(), "daily backup failed");
            }
            Err(_) => {
                tracing::error!(target: "rhythm_sync::backup", "daily backup failed");
            }
        }
        tokio::time::sleep(BACKUP_CHECK_INTERVAL).await;
    }
}

/// Every hour, the unfinished uploads of every open space; every minute,
/// the keys of accounts turned off or rekeyed (`Supervisor::sweep_keys`)
/// and the `key` pushes of accounts whose key has been missing for five
/// minutes (`Supervisor::request_keys`).
async fn account_upkeep(supervisor: Arc<Supervisor>) {
    let mut last_prune: Option<Instant> = None;
    loop {
        let sweeping = Arc::clone(&supervisor);
        let prune = last_prune.is_none_or(|at| at.elapsed() >= BACKUP_CHECK_INTERVAL);
        if prune {
            last_prune = Some(Instant::now());
        }
        let done = tokio::task::spawn_blocking(move || {
            let swept = sweeping.sweep_keys();
            let pruned = prune.then(|| sweeping.prune_uploads(SystemClock.now_ms()));
            let asked = sweeping.request_keys();
            (swept, pruned, asked)
        })
        .await;
        match done {
            Ok((swept, pruned, asked)) => {
                if swept.is_err() {
                    tracing::error!(target: "rhythm_sync::accounts", "dropping keys of accounts turned off failed");
                }
                if asked.is_err() {
                    tracing::error!(target: "rhythm_sync::push", "asking phones for missing keys failed");
                }
                match pruned {
                    Some(Ok(0)) | None => {}
                    Some(Ok(uploads)) => {
                        tracing::info!(target: "rhythm_sync::batch", uploads, "unfinished uploads dropped");
                    }
                    Some(Err(_)) => {
                        tracing::error!(target: "rhythm_sync::batch", "dropping unfinished uploads failed");
                    }
                }
            }
            Err(_) => tracing::error!(target: "rhythm_sync::accounts", "upkeep failed"),
        }
        tokio::time::sleep(KEY_SWEEP_INTERVAL).await;
    }
}

/// Sends the pushes due whenever something is queued or comes due, looking
/// at least every minute, until the task is aborted.
async fn push_delivery(supervisor: Arc<Supervisor>) {
    loop {
        let delivered = supervisor.deliver_pushes().await;
        if delivered.sent
            + delivered.retried
            + delivered.gone
            + delivered.dropped
            + delivered.expired
            > 0
        {
            tracing::info!(
                target: "rhythm_sync::push",
                sent = delivered.sent,
                held = delivered.held,
                retried = delivered.retried,
                gone = delivered.gone,
                dropped = delivered.dropped,
                expired = delivered.expired,
                "pushes delivered"
            );
        }
        let wait = delivered.next_due_ms.map_or(PUSH_LOOK_INTERVAL, |due| {
            Duration::from_millis(
                u64::try_from(due.saturating_sub(SystemClock.now_ms())).unwrap_or(0),
            )
            .min(PUSH_LOOK_INTERVAL)
        });
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = supervisor.push().woken() => {}
        }
    }
}

/// The push service account's path: `--fcm`, or `RHYTHM_SYNC_FCM`; none
/// when neither is set.
fn fcm_path(given: Option<PathBuf>) -> Option<PathBuf> {
    given.or_else(|| {
        std::env::var_os(FCM_VARIABLE)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    })
}

/// The AI key file's path: `--ai-key`, or `RHYTHM_SYNC_AI_KEY`; none when
/// neither is set.
fn ai_key_path(given: Option<PathBuf>) -> Option<PathBuf> {
    given.or_else(|| {
        std::env::var_os(AI_KEY_VARIABLE)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    })
}

/// The operator's AI for the accounts' cores (`crate::ai`): none without a
/// key file. Checked before anything listens.
fn ai_settings(
    options: AiOptions,
    directory: &Path,
    cores: bool,
) -> Result<Option<rhythm_device_sync::wire::core_link::AiSettings>, u8> {
    let settings_given = options.settings();
    let Some(path) = ai_key_path(options.key) else {
        if settings_given {
            tracing::error!(target: "rhythm_sync::server", "--ai-address, --ai-model, --ai-effort and --ai-prices need the AI key file (--ai-key or {AI_KEY_VARIABLE})");
            return Err(EXIT_USAGE);
        }
        return Ok(None);
    };
    if !cores {
        tracing::error!(target: "rhythm_sync::server", "the accounts' cores run the AI tasks: --ai-key needs --core-host");
        return Err(EXIT_USAGE);
    }
    let key = ai::read_key(&path, directory).map_err(|error| {
        tracing::error!(target: "rhythm_sync::server", reason = error.label(), "cannot read the AI key file");
        EXIT_FAILURE
    })?;
    ai::settings(
        key,
        options.address.as_deref(),
        options.model.as_deref(),
        options.effort.as_deref(),
        options.prices.as_deref(),
    )
    .map(Some)
    .map_err(|error| {
        tracing::error!(target: "rhythm_sync::server", reason = error.label(), "the AI settings are not valid");
        EXIT_USAGE
    })
}

/// The end-to-end test's stand-in model (feature `test-embedding`, never in
/// a release build): the file `RHYTHM_SYNC_TEST_MODEL` names gives the pin
/// its size and SHA-256, so a fake engine classifies without the weights.
#[cfg(all(unix, feature = "test-embedding"))]
fn test_model(settings: &mut EmbedSettings) {
    use sha2::Digest as _;
    let Some(bytes) =
        std::env::var_os("RHYTHM_SYNC_TEST_MODEL").and_then(|path| std::fs::read(path).ok())
    else {
        return;
    };
    settings.pin.sha256 = sha2::Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    settings.pin.bytes = bytes.len() as u64;
    tracing::warn!(target: "rhythm_sync::server", "the embedding runs a test's stand-in model");
}

/// `serve` on a server with accounts.
#[allow(clippy::too_many_lines, clippy::too_many_arguments)]
async fn serve_accounts(
    directory: &Path,
    listen: SocketAddr,
    pepper: Option<PathBuf>,
    core_host: Option<PathBuf>,
    fcm: Option<PathBuf>,
    llama: Option<PathBuf>,
    feed: bool,
    ai: AiOptions,
) -> Result<(), u8> {
    #[cfg(not(unix))]
    if core_host.is_some() || llama.is_some() || feed {
        tracing::error!(target: "rhythm_sync::server", "the accounts' cores, the shared embedding and the shared feed run on Linux only");
        return Err(EXIT_USAGE);
    }
    if feed && core_host.is_none() {
        tracing::error!(target: "rhythm_sync::server", "the accounts' cores push the shared feed's notices: --feed needs --core-host");
        return Err(EXIT_USAGE);
    }
    let embedding = llama.is_some();
    #[cfg(unix)]
    let embedder = match llama {
        Some(llama) => {
            #[cfg_attr(not(feature = "test-embedding"), allow(unused_mut))]
            let mut settings = EmbedSettings::new(llama, directory).map_err(|reason| {
                tracing::error!(target: "rhythm_sync::server", reason, "cannot read the embedding model's pin");
                EXIT_FAILURE
            })?;
            #[cfg(feature = "test-embedding")]
            test_model(&mut settings);
            Some(Embedder::new(settings))
        }
        None => None,
    };
    let _lock = lock_data_dir(directory)?;
    let Ok(path) = pepper_path(pepper) else {
        tracing::error!(target: "rhythm_sync::server", "account mode needs the pepper file (--pepper or RHYTHM_SYNC_PEPPER)");
        return Err(EXIT_USAGE);
    };
    let pepper = Pepper::open(&path, directory).map_err(|error| {
        tracing::error!(target: "rhythm_sync::server", reason = error.label(), "cannot read the pepper file");
        EXIT_FAILURE
    })?;
    let accounts = Accounts::open(directory, pepper).map_err(|error| {
        tracing::error!(target: "rhythm_sync::server", reason = %error, "cannot open the accounts file");
        EXIT_FAILURE
    })?;
    let count = accounts.list().map_err(|_| EXIT_FAILURE)?.len();
    let ai = ai_settings(ai, directory, core_host.is_some())?;
    let fcm = match fcm_path(fcm) {
        Some(path) => {
            let account = ServiceAccount::open(&path, directory).map_err(|error| {
                tracing::error!(target: "rhythm_sync::server", reason = error.label(), "cannot read the push service account file");
                EXIT_FAILURE
            })?;
            Some(Fcm::new(account, Arc::new(SystemClock)).map_err(|_| {
                tracing::error!(target: "rhythm_sync::server", "cannot make the push provider");
                EXIT_FAILURE
            })?)
        }
        None => None,
    };
    let listener = tokio::net::TcpListener::bind(listen).await.map_err(|error| {
        tracing::error!(target: "rhythm_sync::server", kind = ?error.kind(), "cannot bind the address");
        EXIT_FAILURE
    })?;
    let address = listener.local_addr().map_err(|_| EXIT_FAILURE)?;
    tracing::info!(
        target: "rhythm_sync::server",
        address = %address,
        mode = "accounts",
        accounts = count,
        cores = core_host.is_some(),
        push = if fcm.is_some() { "fcm" } else { "none" },
        embedding,
        ai = ai.is_some(),
        feed,
        "listening"
    );
    #[cfg(unix)]
    if let Some(embedder) = &embedder {
        let settings = embedder.settings();
        if !settings.pin.path(&settings.directory).is_file() {
            tracing::warn!(
                target: "rhythm_sync::embedding",
                state = "missing",
                "no model: notices are not classified (rhythm-sync-server model install)"
            );
        }
    }
    // Each account's core holds its key; without the core host the keys
    // stay in this process's memory.
    #[cfg(unix)]
    let feed_host = core_host
        .clone()
        .filter(|_| feed)
        .map(|program| FeedHost::new(program, directory));
    #[cfg(unix)]
    let cores = core_host.map(|program| {
        Cores::new(CoreSettings {
            ai: ai.clone(),
            feed: feed.then(|| feed_database(directory)),
            ..CoreSettings::new(program)
        })
    });
    #[cfg(unix)]
    let keys: Arc<dyn KeyHolder> = match &cores {
        Some(cores) => Arc::clone(cores) as Arc<dyn KeyHolder>,
        None => Arc::new(MemoryKeys::default()),
    };
    #[cfg(not(unix))]
    let keys: Arc<dyn KeyHolder> = Arc::new(MemoryKeys::default());
    let mut supervisor = Supervisor::new(accounts, keys, Arc::new(SystemClock), Arc::new(OsRandom));
    if let Some(fcm) = fcm {
        supervisor = supervisor.with_push_provider(Arc::new(fcm));
    }
    #[cfg(feature = "test-push")]
    if let Some(url) = std::env::var("RHYTHM_SYNC_TEST_PUSH")
        .ok()
        .filter(|url| !url.is_empty())
    {
        let provider = rhythm_sync_server::push::loopback::Loopback::new(&url).map_err(|reason| {
            tracing::error!(target: "rhythm_sync::server", reason, "cannot use the test's push endpoint");
            EXIT_USAGE
        })?;
        tracing::warn!(target: "rhythm_sync::server", "pushes go to a test's endpoint on loopback");
        supervisor = supervisor.with_push_provider(Arc::new(provider));
    }
    if let Some(ai) = &ai {
        supervisor = supervisor.with_ai(ai::advertised(ai));
    }
    if feed {
        supervisor = supervisor.with_feed_alerts();
    }
    let supervisor = Arc::new(supervisor);
    // One copy of the feed for the server (E1).
    #[cfg(unix)]
    let running_feed = feed_host.map(|host| {
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(host.run(async {
            let _ = stopped.await;
        }));
        (stop, task)
    });
    #[cfg(unix)]
    let running_embedder = embedder.map(|embedder| {
        if let Some(cores) = &cores {
            cores.use_embedder(Arc::clone(&embedder));
        }
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(embedder.run(async {
            let _ = stopped.await;
        }));
        (stop, task)
    });
    #[cfg(unix)]
    let running_cores = cores.map(|cores| {
        cores.attach(&supervisor);
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(cores.run(async {
            let _ = stopped.await;
        }));
        (stop, task)
    });
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let upkeep = tokio::spawn(account_upkeep(Arc::clone(&supervisor)));
    let delivery = tokio::spawn(push_delivery(Arc::clone(&supervisor)));
    let serving = tokio::spawn(accounts::serve(listener, supervisor, async {
        let _ = stopped.await;
    }));
    let backups = tokio::spawn(account_daily_backups(directory.to_owned()));
    shutdown_signal().await;
    tracing::info!(target: "rhythm_sync::server", "shutdown requested; draining");
    backups.abort();
    upkeep.abort();
    delivery.abort();
    let _ = stop.send(());
    // The cores finish their rounds over their links while the requests in
    // flight drain.
    #[cfg(unix)]
    let running_cores = running_cores.map(|(stop, task)| {
        let _ = stop.send(());
        task
    });
    let drained = tokio::time::timeout(DRAIN_DEADLINE, serving).await;
    #[cfg(unix)]
    if let Some(task) = running_cores
        && tokio::time::timeout(CORES_DEADLINE, task).await.is_err()
    {
        tracing::warn!(target: "rhythm_sync::server", "the cores did not stop in time; exiting");
    }
    #[cfg(unix)]
    if let Some((stop, task)) = running_feed {
        let _ = stop.send(());
        if tokio::time::timeout(CORES_DEADLINE, task).await.is_err() {
            tracing::warn!(target: "rhythm_sync::server", "the shared feed did not stop in time; exiting");
        }
    }
    // The engine is killed and reaped; batches still waiting are answered
    // `stopping`.
    #[cfg(unix)]
    if let Some((stop, task)) = running_embedder {
        let _ = stop.send(());
        if tokio::time::timeout(EMBEDDING_DEADLINE, task)
            .await
            .is_err()
        {
            tracing::warn!(target: "rhythm_sync::server", "the embedding did not stop in time; exiting");
        }
    }
    match drained {
        Ok(Ok(Ok(()))) => {
            tracing::info!(target: "rhythm_sync::server", "stopped");
            Ok(())
        }
        Ok(_) => Err(EXIT_FAILURE),
        Err(_) => {
            tracing::warn!(target: "rhythm_sync::server", "drain deadline reached; exiting");
            Ok(())
        }
    }
}

/// A Unix time in milliseconds as RFC 3339 UTC, to the second.
fn time(ms: i64) -> String {
    jiff::Timestamp::from_second(ms.div_euclid(1000))
        .map_or_else(|_| ms.to_string(), |time| time.to_string())
}

#[allow(clippy::print_stdout)]
fn print_devices(devices: &[DeviceInfo]) {
    if devices.is_empty() {
        println!("No devices are paired. Make a code with `rhythm-sync-server pair-code`.");
        return;
    }
    for device in devices {
        let state = device
            .revoked_at_ms
            .map_or_else(|| "active".to_owned(), |at| format!("revoked {}", time(at)));
        println!(
            "{}  {}\n    paired {}, last seen {}, {state}",
            device.id,
            device.name,
            time(device.created_at_ms),
            time(device.last_seen_at_ms)
        );
    }
}

/// What a data file holds, for the operator.
fn describe(summary: &Summary) -> String {
    format!(
        "space {}\nepoch {}\nhead {}, {} records ({} tombstones), sync schema {}\n{} devices ({} revoked)\ndigest {}",
        summary.space,
        summary.epoch,
        summary.head,
        summary.records,
        summary.tombstones,
        summary.sync_schema,
        summary.devices,
        summary.revoked,
        summary.digest
    )
}

#[allow(clippy::print_stdout, clippy::print_stderr)]
fn restore(directory: &Path, from: &Path, now_ms: i64) -> Result<(), u8> {
    match maintenance::restore(directory, from, now_ms, &OsRandom) {
        Ok(restored) => {
            println!(
                "Restored {} into {}.\n{}",
                from.display(),
                directory.display(),
                describe(&restored.summary)
            );
            match (&restored.saved, &restored.previous_epoch) {
                (Some(saved), Some(previous)) => println!(
                    "\nThe data it replaced (epoch {previous}) was saved as {}.",
                    saved.display()
                ),
                _ => println!("\nThe directory held no data before."),
            }
            println!(
                "The epoch is new: every device stops syncing until its user chooses between \
                 matching the server and uploading the device's data. Start the server again."
            );
            Ok(())
        }
        Err(MaintenanceError::ServerRunning) => {
            eprintln!(
                "error: {}\nNothing was changed.",
                MaintenanceError::ServerRunning
            );
            Err(EXIT_ALREADY_RUNNING)
        }
        Err(MaintenanceError::Inconsistent(problems)) => {
            eprintln!("error: the backup is not consistent:");
            for problem in problems {
                eprintln!("  - {problem}");
            }
            eprintln!("Nothing was changed.");
            Err(EXIT_FAILURE)
        }
        Err(error) => {
            eprintln!("error: {error}\nNothing was changed.");
            Err(EXIT_FAILURE)
        }
    }
}

#[allow(clippy::print_stdout, clippy::print_stderr)]
fn run(command: Command, directory: &Path) -> Result<(), u8> {
    let now_ms = SystemClock.now_ms();
    let open = || {
        Store::open(directory).map_err(|error| {
            eprintln!("error: {error}");
            EXIT_FAILURE
        })
    };
    let failed = |error: rhythm_sync_server::ApiError| {
        eprintln!("error: {}", error.message);
        EXIT_FAILURE
    };
    match command {
        Command::Init => match Store::create(directory, now_ms, &OsRandom) {
            Ok(space) => {
                println!(
                    "Created a sync space in {}\nspace {}\nepoch {}\n\nNext: `rhythm-sync-server serve`, then `rhythm-sync-server pair-code` for the first device.",
                    directory.display(),
                    space.id,
                    space.epoch
                );
                Ok(())
            }
            Err(StoreError::Exists(path)) => {
                eprintln!("error: {} already holds a sync space", path.display());
                Err(EXIT_FAILURE)
            }
            Err(error) => {
                eprintln!("error: {error}");
                Err(EXIT_FAILURE)
            }
        },
        Command::PairCode => {
            let (code, expires_at_ms) = open()?
                .new_pairing_code(None, now_ms, &OsRandom)
                .map_err(failed)?;
            println!(
                "Pairing code: {}\nIt pairs one device until {} (ten minutes). A new code replaces it.",
                code.grouped(),
                time(expires_at_ms)
            );
            Ok(())
        }
        Command::Devices => {
            print_devices(&open()?.devices(None).map_err(failed)?);
            Ok(())
        }
        Command::Revoke { device } => {
            let revoked = open()?.revoke(&device, None, now_ms).map_err(failed)?;
            println!("Revoked {} ({}).", revoked.id, revoked.name);
            Ok(())
        }
        Command::Backup { to } => {
            let written = match to {
                Some(path) => maintenance::backup(directory, &path).map(|summary| (path, summary)),
                None => maintenance::backup_into_dir(directory, BackupKind::Manual, now_ms),
            };
            match written {
                Ok((path, summary)) => {
                    println!("Backed up to {}\n{}", path.display(), describe(&summary));
                    Ok(())
                }
                Err(error) => {
                    eprintln!("error: {error}");
                    Err(EXIT_FAILURE)
                }
            }
        }
        Command::Check => match maintenance::check(directory) {
            Ok(report) => {
                if let Some(summary) = &report.summary {
                    println!("{}", describe(summary));
                }
                if report.is_consistent() {
                    println!("The data file is consistent.");
                    Ok(())
                } else {
                    println!("The data file is NOT consistent:");
                    for problem in &report.problems {
                        println!("  - {problem}");
                    }
                    Err(EXIT_FAILURE)
                }
            }
            Err(error) => {
                eprintln!("error: {error}");
                Err(EXIT_FAILURE)
            }
        },
        Command::Restore { from } => restore(directory, &from, now_ms),
        Command::Serve { .. }
        | Command::InitAccounts
        | Command::Account(_)
        | Command::Model(_)
        | Command::Help
        | Command::Version => Ok(()),
    }
}

#[allow(clippy::print_stdout, clippy::print_stderr)]
fn main() -> ExitCode {
    let invocation = match parse_args(std::env::args().skip(1)) {
        Ok(invocation) => invocation,
        Err(message) => {
            eprintln!("error: {message}\n\n{USAGE}");
            return ExitCode::from(EXIT_USAGE);
        }
    };
    match invocation.command {
        Command::Help => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Command::Version => {
            println!("rhythm-sync-server {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    let directory = match data_dir(invocation.data_dir) {
        Ok(directory) => directory,
        Err(message) => {
            eprintln!("error: {message}\n\n{USAGE}");
            return ExitCode::from(EXIT_USAGE);
        }
    };
    init_logging();
    let mode = accounts::mode(&directory);
    if mode == Mode::Both {
        eprintln!(
            "error: {} holds both a one-space data file and an accounts file; move one away",
            directory.display()
        );
        return ExitCode::from(EXIT_FAILURE);
    }
    let pepper = invocation.pepper;
    let core_host = invocation.core_host.or_else(|| {
        std::env::var_os(CORE_HOST_VARIABLE)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    });
    let fcm = invocation.fcm;
    let llama = invocation.llama.or_else(|| {
        std::env::var_os(LLAMA_VARIABLE)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    });
    let ai = invocation.ai;
    let feed = invocation.feed;
    let result = match invocation.command {
        Command::Serve { listen } => {
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(_) => return ExitCode::from(EXIT_FAILURE),
            };
            let served = if mode == Mode::Accounts {
                runtime.block_on(serve_accounts(
                    &directory, listen, pepper, core_host, fcm, llama, feed, ai,
                ))
            } else if ai_key_path(ai.key).is_some() {
                eprintln!(
                    "error: the AI runs on a server with accounts only (--ai-key, {AI_KEY_VARIABLE})"
                );
                Err(EXIT_USAGE)
            } else if fcm_path(fcm).is_some() {
                eprintln!(
                    "error: pushes are sent by a server with accounts only (--fcm, {FCM_VARIABLE})"
                );
                Err(EXIT_USAGE)
            } else if core_host.is_some() {
                eprintln!(
                    "error: the accounts' cores run on a server with accounts only (--core-host, {CORE_HOST_VARIABLE})"
                );
                Err(EXIT_USAGE)
            } else if llama.is_some() {
                eprintln!(
                    "error: the shared embedding runs on a server with accounts only (--llama, {LLAMA_VARIABLE})"
                );
                Err(EXIT_USAGE)
            } else if feed {
                eprintln!("error: the shared feed runs on a server with accounts only (--feed)");
                Err(EXIT_USAGE)
            } else {
                runtime.block_on(serve(&directory, listen))
            };
            // A daily backup still being written gets the drain deadline; one
            // cut short stays a partial file the next daily run removes.
            runtime.shutdown_timeout(DRAIN_DEADLINE);
            served
        }
        Command::InitAccounts => init_accounts(&directory, pepper),
        Command::Init if mode == Mode::Accounts => {
            eprintln!("error: {} holds an accounts file", directory.display());
            Err(EXIT_FAILURE)
        }
        Command::Account(command) if mode == Mode::Accounts => {
            run_account(command, &directory, pepper)
        }
        Command::Account(_) | Command::Model(_) if mode != Mode::Accounts => {
            eprintln!(
                "error: {} is not a server with accounts: make one with `init --accounts` in a new directory",
                directory.display()
            );
            Err(EXIT_FAILURE)
        }
        Command::Model(command) => model_commands::run(command, &directory, llama),
        command if mode == Mode::Accounts => run_accounts_maintenance(&command, &directory),
        command => run(command, &directory),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => ExitCode::from(code),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICE: &str = "0190d5c3-7a3b-7cde-8f00-123456789abc";

    fn parse(list: &[&str]) -> Result<Invocation, String> {
        parse_args(list.iter().map(|&arg| arg.to_owned()))
    }

    fn invocation(command: Command, data_dir: Option<&str>) -> Invocation {
        Invocation {
            command,
            data_dir: data_dir.map(PathBuf::from),
            pepper: None,
            core_host: None,
            fcm: None,
            llama: None,
            feed: false,
            ai: AiOptions::default(),
        }
    }

    fn account(command: AccountCommand, pepper: Option<&str>) -> Invocation {
        Invocation {
            command: Command::Account(command),
            data_dir: Some(PathBuf::from("d")),
            pepper: pepper.map(PathBuf::from),
            core_host: None,
            fcm: None,
            llama: None,
            feed: false,
            ai: AiOptions::default(),
        }
    }

    #[test]
    fn account_commands_are_parsed() {
        assert_eq!(
            parse(&[
                "init",
                "--accounts",
                "--pepper",
                "/etc/p",
                "--data-dir",
                "d"
            ]),
            Ok(Invocation {
                command: Command::InitAccounts,
                data_dir: Some(PathBuf::from("d")),
                pepper: Some(PathBuf::from("/etc/p")),
                core_host: None,
                fcm: None,
                llama: None,
                feed: false,
                ai: AiOptions::default(),
            })
        );
        assert_eq!(
            parse(&["serve", "--pepper", "/etc/p"]).unwrap().pepper,
            Some(PathBuf::from("/etc/p"))
        );
        assert_eq!(
            parse(&[
                "serve",
                "--core-host",
                "/usr/lib/rhythm-server/rhythm-core-host"
            ])
            .unwrap()
            .core_host,
            Some(PathBuf::from("/usr/lib/rhythm-server/rhythm-core-host"))
        );
        for list in [
            &["init", "--accounts", "--core-host", "x"][..],
            &["account", "list", "--core-host", "x"],
            &["serve", "--core-host"],
        ] {
            assert!(parse(list).is_err(), "{list:?}");
        }
        let serving = parse(&[
            "serve",
            "--pepper",
            "/etc/p",
            "--fcm",
            "/run/credentials/fcm.json",
        ])
        .unwrap();
        assert_eq!(
            serving.fcm,
            Some(PathBuf::from("/run/credentials/fcm.json"))
        );
        for list in [
            vec!["account", "list", "--fcm", "f"],
            vec!["init", "--accounts", "--pepper", "p", "--fcm", "f"],
            vec!["backup", "--fcm", "f"],
        ] {
            assert_eq!(
                parse(&list),
                Err("--fcm is an option of serve".to_owned()),
                "{list:?}"
            );
        }
        assert!(parse(&["serve", "--fcm"]).is_err());
        // The shared notice feed (E1): a switch of serve's only.
        assert!(
            parse(&["serve", "--core-host", "x", "--feed"])
                .unwrap()
                .feed
        );
        assert!(!parse(&["serve", "--core-host", "x"]).unwrap().feed);
        for list in [
            vec!["account", "list", "--feed"],
            vec!["init", "--accounts", "--feed"],
            vec!["backup", "--feed"],
        ] {
            assert_eq!(
                parse(&list),
                Err("--feed is an option of serve".to_owned()),
                "{list:?}"
            );
        }
        for (list, command, pepper) in [
            (
                vec![
                    "account",
                    "add",
                    "minji",
                    "--data-dir",
                    "d",
                    "--pepper",
                    "p",
                ],
                AccountCommand::Add {
                    name: "minji".to_owned(),
                },
                Some("p"),
            ),
            (
                vec!["account", "list", "--data-dir", "d"],
                AccountCommand::List,
                None,
            ),
            (
                vec!["account", "invite", "minji", "--reset", "--data-dir", "d"],
                AccountCommand::Invite {
                    name: "minji".to_owned(),
                    reset: true,
                },
                None,
            ),
            (
                vec!["account", "invite", "minji", "--data-dir", "d"],
                AccountCommand::Invite {
                    name: "minji".to_owned(),
                    reset: false,
                },
                None,
            ),
            (
                vec!["account", "disable", "minji", "--data-dir", "d"],
                AccountCommand::Disable {
                    name: "minji".to_owned(),
                },
                None,
            ),
            (
                vec!["account", "enable", "minji", "--data-dir", "d"],
                AccountCommand::Enable {
                    name: "minji".to_owned(),
                },
                None,
            ),
            (
                vec!["account", "devices", "minji", "--data-dir", "d"],
                AccountCommand::Devices {
                    name: "minji".to_owned(),
                },
                None,
            ),
            (
                vec!["account", "revoke", "minji", DEVICE, "--data-dir", "d"],
                AccountCommand::Revoke {
                    name: "minji".to_owned(),
                    device: DEVICE.to_owned(),
                },
                None,
            ),
            (
                vec![
                    "account",
                    "adopt",
                    "minji",
                    "--from",
                    "/old/sync.sqlite3",
                    "--data-dir",
                    "d",
                ],
                AccountCommand::Adopt {
                    name: "minji".to_owned(),
                    from: PathBuf::from("/old/sync.sqlite3"),
                },
                None,
            ),
        ] {
            assert_eq!(parse(&list), Ok(account(command, pepper)), "{list:?}");
        }
        for list in [
            vec!["account"],
            vec!["account", "frobnicate"],
            vec!["account", "add"],
            vec!["account", "add", "a", "b"],
            vec!["account", "revoke", "minji"],
            vec!["account", "revoke", "minji", "laptop"],
            vec!["account", "adopt", "minji"],
            vec!["account", "add", "minji", "--reset"],
            vec!["account", "add", "minji", "--from", "f"],
            vec!["init", "--reset"],
            vec!["serve", "--accounts"],
            vec!["pair-code", "--pepper", "p"],
            vec!["init", "--pepper", "p"],
            vec!["account", "list", "--listen", "127.0.0.1:7820"],
        ] {
            assert!(parse(&list).is_err(), "{list:?}");
        }
    }

    #[test]
    fn commands_and_options_are_parsed() {
        assert_eq!(
            parse(&["init", "--data-dir", "/srv/sync"]),
            Ok(invocation(Command::Init, Some("/srv/sync")))
        );
        assert_eq!(
            parse(&["serve"]),
            Ok(invocation(
                Command::Serve {
                    listen: DEFAULT_LISTEN.parse().unwrap()
                },
                None
            ))
        );
        assert_eq!(
            parse(&["--data-dir", "d", "serve", "--listen", "[::1]:9000"]),
            Ok(invocation(
                Command::Serve {
                    listen: "[::1]:9000".parse().unwrap()
                },
                Some("d")
            ))
        );
        assert_eq!(
            parse(&["serve", "--listen", "127.0.0.1:0"]),
            Ok(invocation(
                Command::Serve {
                    listen: "127.0.0.1:0".parse().unwrap()
                },
                None
            ))
        );
        assert_eq!(
            parse(&["pair-code"]),
            Ok(invocation(Command::PairCode, None))
        );
        assert_eq!(parse(&["devices"]), Ok(invocation(Command::Devices, None)));
        assert_eq!(
            parse(&["revoke", DEVICE, "--data-dir", "d"]),
            Ok(invocation(
                Command::Revoke {
                    device: DEVICE.to_owned()
                },
                Some("d")
            ))
        );
        assert_eq!(
            parse(&["backup"]),
            Ok(invocation(Command::Backup { to: None }, None))
        );
        assert_eq!(
            parse(&["backup", "/backups/sync.sqlite3", "--data-dir", "d"]),
            Ok(invocation(
                Command::Backup {
                    to: Some(PathBuf::from("/backups/sync.sqlite3"))
                },
                Some("d")
            ))
        );
        assert_eq!(parse(&["check"]), Ok(invocation(Command::Check, None)));
        assert_eq!(
            parse(&["restore", "daily-20261124T094100Z.sqlite3"]),
            Ok(invocation(
                Command::Restore {
                    from: PathBuf::from("daily-20261124T094100Z.sqlite3")
                },
                None
            ))
        );
        assert_eq!(parse(&["--help"]), Ok(invocation(Command::Help, None)));
        assert_eq!(
            parse(&["serve", "--version"]),
            Ok(invocation(Command::Version, None))
        );
    }

    #[test]
    fn bad_invocations_are_usage_errors() {
        for list in [
            vec![],
            vec!["frobnicate"],
            vec!["init", "extra"],
            vec!["serve", "--listen"],
            vec!["serve", "--listen", "0.0.0.0:7820"],
            vec!["serve", "--listen", "192.168.0.2:7820"],
            vec!["serve", "--listen", "[::]:7820"],
            vec!["serve", "--listen", "localhost:7820"],
            vec!["serve", "--listen", "127.0.0.1"],
            vec!["init", "--listen", "127.0.0.1:7820"],
            vec!["revoke"],
            vec!["revoke", "laptop"],
            vec!["revoke", DEVICE, DEVICE],
            vec!["devices", "--data-dir"],
            vec!["devices", "--verbose"],
            vec!["backup", "a", "b"],
            vec!["check", "extra"],
            vec!["restore"],
            vec!["restore", "a", "b"],
            vec!["restore", "a", "--listen", "127.0.0.1:7820"],
        ] {
            assert!(parse(&list).is_err(), "{list:?}");
        }
        let refused = parse(&["serve", "--listen", "0.0.0.0:7820"]).unwrap_err();
        assert!(refused.contains("loopback"), "{refused}");
    }

    /// The systemd unit in `deploy/` that docs/SYNC.md tells the operator to
    /// install: its command line is one this binary takes, on loopback, with
    /// the data directory systemd makes, and systemd waits out the drain.
    #[test]
    fn the_systemd_unit_runs_serve_on_loopback() {
        let unit = include_str!("../deploy/rhythm-sync-server.service");
        let setting = |name: &str| {
            let prefix = format!("{name}=");
            let values: Vec<&str> = unit
                .lines()
                .filter_map(|line| line.strip_prefix(prefix.as_str()))
                .collect();
            assert_eq!(values.len(), 1, "{name}: {values:?}");
            values[0]
        };
        let mut command = setting("ExecStart").split_whitespace();
        assert_eq!(command.next(), Some("/usr/local/bin/rhythm-sync-server"));
        let parsed = parse_args(command.map(str::to_owned)).unwrap();
        let Command::Serve { listen } = parsed.command else {
            panic!("{parsed:?}");
        };
        assert!(listen.ip().is_loopback());
        assert_eq!(parsed.data_dir, None);
        let directory = setting("Environment")
            .strip_prefix("RHYTHM_SYNC_DATA_DIR=")
            .unwrap();
        assert_eq!(directory, format!("/var/lib/{}", setting("StateDirectory")));
        assert_eq!(setting("StateDirectoryMode"), "0700");
        assert_eq!(setting("User"), "rhythm-sync");
        assert_eq!(setting("IPAddressDeny"), "any");
        let stop: u64 = setting("TimeoutStopSec").parse().unwrap();
        assert!(Duration::from_secs(stop) > DRAIN_DEADLINE);
        let kept: Vec<&str> = setting("RestartPreventExitStatus").split(' ').collect();
        assert_eq!(
            kept,
            [EXIT_USAGE.to_string(), EXIT_ALREADY_RUNNING.to_string()]
        );
    }

    #[test]
    fn model_commands_and_the_engine_are_parsed() {
        for (subcommand, command) in [
            ("status", ModelCommand::Status),
            ("install", ModelCommand::Install),
            ("check", ModelCommand::Check),
        ] {
            assert_eq!(
                parse(&["model", subcommand, "--data-dir", "d"]),
                Ok(invocation(Command::Model(command), Some("d")))
            );
        }
        let llama = Some(PathBuf::from("/usr/lib/rhythm-server/llama/llama-server"));
        for list in [
            vec![
                "model",
                "check",
                "--llama",
                "/usr/lib/rhythm-server/llama/llama-server",
            ],
            vec![
                "serve",
                "--llama",
                "/usr/lib/rhythm-server/llama/llama-server",
            ],
        ] {
            assert_eq!(parse(&list).unwrap().llama, llama, "{list:?}");
        }
        for list in [
            vec!["model", "install", "--llama", "l"],
            vec!["model", "status", "--llama", "l"],
            vec!["account", "list", "--llama", "l"],
            vec!["init", "--accounts", "--llama", "l"],
        ] {
            assert_eq!(
                parse(&list),
                Err("--llama is an option of serve and model check".to_owned()),
                "{list:?}"
            );
        }
        for list in [
            vec!["model"],
            vec!["model", "remove"],
            vec!["model", "status", "extra"],
            vec!["serve", "--llama"],
        ] {
            assert!(parse(&list).is_err(), "{list:?}");
        }
    }

    #[test]
    fn times_print_as_utc_seconds() {
        assert_eq!(time(1_763_973_900_123), "2025-11-24T08:45:00Z");
        assert_eq!(time(0), "1970-01-01T00:00:00Z");
    }
}
