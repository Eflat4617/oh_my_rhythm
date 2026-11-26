//! `rhythm-core-host`: one account's Rhythm core on a server with accounts
//! (PHASE8-PLAN §2.1, DECISIONS D83; docs/SYNC.md "The accounts' cores").
//!
//! `rhythm-sync-server serve --core-host <this binary>` starts one per
//! account, as `rhythm-core-host --profile <accounts/<id>/core>` with its
//! standard input the supervisor's end of a socket pair: the link
//! (`rhythm_device_sync::wire::core_link`). Nothing else starts it. The
//! core opens the profile (`rhythm_lib::headless`), joins the account's
//! space as its own device, runs device sync's rounds over the link, and
//! holds the account key a device supplies, in memory only. It stops when
//! the link closes or on SIGTERM.
//!
//! With `serve --feed` the supervisor also starts one as the server's shared
//! notice feed, `rhythm-core-host --feed-mirror <data>/feed` (`feed.rs`),
//! and names its database to every account's core (`--feed`).

#[cfg(target_os = "linux")]
mod feed;
#[cfg(target_os = "linux")]
mod link;

fn main() -> std::process::ExitCode {
    #[cfg(target_os = "linux")]
    {
        let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
        if args.first().is_some_and(|first| first == "--feed-mirror") {
            return feed::main(&args);
        }
        link::main()
    }
    #[cfg(not(target_os = "linux"))]
    {
        #[allow(clippy::print_stderr)]
        {
            eprintln!("rhythm-core-host runs on Linux servers only.");
        }
        std::process::ExitCode::from(2)
    }
}
