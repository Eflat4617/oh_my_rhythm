//! `rhythm-core-host --feed-mirror <DIR>`: the server's shared notice feed
//! (PHASE8-PLAN E1; docs/SYNC.md "The shared feed"). `rhythm-sync-server
//! serve --feed` starts one for the whole server, with its standard input
//! the supervisor's end of a socket pair; it keeps the signed public feed in
//! `<DIR>` (`rhythm_lib::headless::feed::FeedMirror`), whose database the
//! accounts' cores read, and stops when that socket closes or on SIGTERM.
#![allow(clippy::print_stderr)]

use std::ffi::OsString;
use std::os::fd::AsFd as _;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use rhythm_lib::headless::feed::FeedMirror;
use tokio::io::AsyncReadExt as _;

const EXIT_FAILURE: u8 = 1;
const EXIT_USAGE: u8 = 2;

/// The feed's folder, the only argument after `--feed-mirror`.
fn folder(args: &[OsString]) -> Result<PathBuf, String> {
    match args {
        [flag, value] if flag == "--feed-mirror" => {
            let folder = PathBuf::from(value);
            if folder.is_absolute() {
                Ok(folder)
            } else {
                Err("--feed-mirror must be an absolute path".into())
            }
        }
        _ => Err("--feed-mirror takes one folder and nothing else".into()),
    }
}

pub fn main(args: &[OsString]) -> ExitCode {
    let folder = match folder(args) {
        Ok(folder) => folder,
        Err(message) => {
            eprintln!("error: {message}");
            return ExitCode::from(EXIT_USAGE);
        }
    };
    // The supervisor's end: it closing asks this host to stop.
    let Ok(supervisor) = std::io::stdin()
        .as_fd()
        .try_clone_to_owned()
        .map(std::os::unix::net::UnixStream::from)
    else {
        return ExitCode::from(EXIT_USAGE);
    };
    if supervisor.local_addr().is_err() || supervisor.set_nonblocking(true).is_err() {
        eprintln!("error: standard input is not the supervisor's socket");
        return ExitCode::from(EXIT_USAGE);
    }
    let Ok(runtime) = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
    else {
        return ExitCode::from(EXIT_FAILURE);
    };
    let code = runtime.block_on(async move {
        let mirror = match FeedMirror::open(&folder) {
            Ok(mirror) => mirror,
            Err(error) => {
                eprintln!("error: {error}");
                return ExitCode::from(EXIT_FAILURE);
            }
        };
        let Ok(mut supervisor) = tokio::net::UnixStream::from_std(supervisor) else {
            return ExitCode::from(EXIT_FAILURE);
        };
        let Ok(mut terminate) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        else {
            return ExitCode::from(EXIT_FAILURE);
        };
        eprintln!("rhythm-core-host: shared feed ready");
        mirror
            .run(async move {
                let mut byte = [0_u8; 64];
                tokio::select! {
                    // Nothing is sent this way: only the end matters.
                    _ = async {
                        while matches!(supervisor.read(&mut byte).await, Ok(n) if n > 0) {}
                    } => {}
                    _ = terminate.recv() => {}
                }
            })
            .await;
        eprintln!("rhythm-core-host: shared feed stopping");
        ExitCode::SUCCESS
    });
    runtime.shutdown_timeout(Duration::from_secs(5));
    code
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn the_folder_is_the_only_argument() {
        let parse = |list: &[&str]| folder(&list.iter().map(OsString::from).collect::<Vec<_>>());
        assert_eq!(
            parse(&["--feed-mirror", "/var/lib/rhythm/feed"]).unwrap(),
            PathBuf::from("/var/lib/rhythm/feed")
        );
        for list in [
            &["--feed-mirror"][..],
            &["--feed-mirror", "relative"],
            &["--feed-mirror", "/a", "--profile", "/b"],
            &["--profile", "/b"],
        ] {
            assert!(parse(list).is_err(), "{list:?}");
        }
    }
}
