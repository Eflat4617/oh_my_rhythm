//! The isolated check of the real Linux stores (DECISIONS D78), opt-in and
//! not part of any suite:
//!
//!   cargo test -p rhythm --locked secret_service_keeps -- --ignored
//!
//! It never reaches the user's keyring. Each phase is this test binary run
//! again under `dbus-run-session`: a private session bus, HOME, the XDG folders
//! and XDG_RUNTIME_DIR in a temporary folder, a `gnome-keyring-daemon` of its
//! own (its login keyring unlocked with a throwaway password, left locked, or
//! none at all) on a bus that activates nothing, and a new kernel session
//! keyring. Each phase is a new process and a new daemon over the same
//! keyring file, as the app started again after a reboot. The values are
//! synthetic; the keyutils items it makes are deleted when it ends. It needs
//! `dbus-run-session`, `gnome-keyring-daemon` and `python3`.
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use super::*;
use crate::archive::cybercampus::{
    self, client::Session, credentials::Credentials, credentials::Vault, Connector,
};
use crate::assistant::keys::{ApiKey, KeyError, KeyVault, KEY_SERVICE};
use crate::device_sync::token::{Token, TokenError, TokenVault, TOKEN_SERVICE};

const TEST: &str =
    "credential_store_linux::secret_service_tests::secret_service_keeps_secrets_across_restarts";
/// The throwaway password of the temporary login keyring.
const PASSWORD: &str = "rhythm-throwaway-keyring";
const KEY_ORIGIN: &str = "https://ai.rhythm-check.invalid";
const TOKEN_ORIGIN: &str = "https://sync.rhythm-check.invalid";
/// What an earlier build left in keyutils for this origin.
const MOVED: &str = "https://moved.rhythm-check.invalid";
const KEY: &str = "sk-synthetic-secret-service-check";
const MOVED_KEY: &str = "sk-synthetic-moved-from-keyutils";
const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const MOVED_TOKEN: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
/// keyctl(KEYCTL_JOIN_SESSION_KEYRING, NULL), then exec: a phase's keyutils
/// items go to a session keyring of its own.
const NEW_SESSION_KEYRING: &str = "import ctypes, os, platform, sys
nr = {'x86_64': 250, 'aarch64': 219}[platform.machine()]
libc = ctypes.CDLL(None, use_errno=True)
libc.syscall.restype = ctypes.c_long
if libc.syscall(ctypes.c_long(nr), ctypes.c_long(1), None) < 0: sys.exit('keyctl: ' + os.strerror(ctypes.get_errno()))
os.execvp(sys.argv[1], sys.argv[1:])";

#[derive(Clone, Copy)]
enum Keyring {
    Unlocked,
    Locked,
    /// No daemon, and none the bus could activate.
    None,
}

#[test]
#[ignore = "starts a private D-Bus session and gnome-keyring-daemon (docs/LINUX.md)"]
fn secret_service_keeps_secrets_across_restarts() {
    match std::env::var("RHYTHM_SECRET_SERVICE_PHASE") {
        Ok(phase) => {
            assert!(std::env::var_os(ISOLATED_CHECK).is_some());
            match phase.as_str() {
                "first" => first(),
                "again" => again(),
                "gone" => gone(),
                "locked" => locked(),
                "missing" => missing(),
                "forget" => forget_keyutils_items(),
                other => panic!("unknown phase {other}"),
            }
        }
        Err(_) => drive(),
    }
}

/// Runs each phase in its own isolated session, over one keyring folder.
fn drive() {
    // A short path: the bus and keyring sockets live under it.
    let folder = tempfile::Builder::new()
        .prefix("rss-")
        .tempdir_in("/tmp")
        .unwrap();
    let root = folder.path();
    for name in ["home", "data", "config", "cache", "services"] {
        std::fs::create_dir(root.join(name)).unwrap();
    }
    let outcome = std::panic::catch_unwind(|| {
        for (phase, keyring) in [
            ("first", Keyring::Unlocked),
            ("again", Keyring::Unlocked),
            ("gone", Keyring::Unlocked),
            ("locked", Keyring::Locked),
            ("missing", Keyring::None),
        ] {
            run_phase(root, phase, keyring);
        }
    });
    // Also after a failure: no synthetic item stays in the kernel's keyrings.
    let forgotten = std::panic::catch_unwind(|| run_phase(root, "forget", Keyring::None));
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
    if let Err(panic) = forgotten {
        std::panic::resume_unwind(panic);
    }
}

fn run_phase(root: &Path, phase: &str, keyring: Keyring) {
    // A runtime folder per phase, so no daemon of an earlier phase is found.
    let runtime = root.join(format!("run-{phase}"));
    std::fs::create_dir(&runtime).unwrap();
    std::fs::set_permissions(
        &runtime,
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    let start = match keyring {
        Keyring::Unlocked => {
            "printf %s \"$RHYTHM_KEYRING_PASSWORD\" | gnome-keyring-daemon --unlock --components=secrets >/dev/null || exit 90"
        }
        Keyring::Locked => "gnome-keyring-daemon --start --components=secrets >/dev/null || exit 90",
        Keyring::None => ":",
    };
    let script = format!("{start}\nunset RHYTHM_KEYRING_PASSWORD\nexec \"$@\"");
    let binary = std::env::current_exe().unwrap();
    let mut command = Command::new("python3");
    command.args(["-I", "-c", NEW_SESSION_KEYRING, "dbus-run-session"]);
    // Every phase's bus activates nothing: only the daemon a phase starts is on it.
    let config = root.join("no-activation.conf");
    std::fs::write(&config, no_activation_config(root)).unwrap();
    command.arg(format!("--config-file={}", config.display()));
    command
        .args(["--", "sh", "-c", &script, "sh"])
        .arg(&binary)
        .args([
            "--exact",
            TEST,
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", root.join("home"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("RHYTHM_KEYRING_PASSWORD", PASSWORD)
        .env(ISOLATED_CHECK, "1")
        .env("RHYTHM_SECRET_SERVICE_PHASE", phase);
    let output = command.output().expect("python3 and dbus-run-session");
    let log = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && log.contains("1 passed"),
        "phase {phase} failed ({}):\n{log}",
        output.status
    );
    println!("phase {phase}: passed");
}

/// A session bus that can activate nothing, so a phase without a daemon has no
/// Secret Service at all and no phase starts a service of the desktop's.
fn no_activation_config(root: &Path) -> String {
    format!(
        r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig><type>session</type><keep_umask/><listen>unix:tmpdir={}</listen><auth>EXTERNAL</auth>
<servicedir>{}</servicedir>
<policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy></busconfig>
"#,
        root.display(),
        root.join("services").display()
    )
}

/// The keyutils items the first phase made for the move, should it have
/// failed before moving them (the user's persistent keyring links them).
fn forget_keyutils_items() {
    let store = linux_keyutils_keyring_store::Store::new().unwrap();
    for service in [KEY_SERVICE, TOKEN_SERVICE] {
        if let Ok(entry) = store.build(service, MOVED, None) {
            let _ = entry.delete_credential();
        }
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn credentials() -> Credentials {
    Credentials::new("20990001", "right").unwrap()
}

/// The items Secret Service holds for `service` and `account`: their labels.
fn items(service: &str, account: &str) -> Vec<String> {
    let secret_service =
        secret_service::blocking::SecretService::connect(secret_service::EncryptionType::Plain)
            .unwrap();
    let found = secret_service
        .search_items(std::collections::HashMap::from([
            ("service", service),
            ("username", account),
        ]))
        .unwrap();
    assert!(found.locked.is_empty());
    found
        .unlocked
        .iter()
        .map(|item| item.get_label().unwrap())
        .collect()
}

fn keyutils_value(service: &str, account: &str) -> Option<String> {
    let store = linux_keyutils_keyring_store::Store::new().unwrap();
    value(&*store, service, account).unwrap()
}

/// Unlocked and new: an eClass login saved after a (fake) eClass accepted it,
/// an AI key and a token saved, and an earlier build's keyutils items moved.
fn first() {
    assert_eq!(availability(), Ok(()));
    let connector = Connector {
        session: Session::unpaced(),
        vault: Vault::native(),
        server: std::sync::Arc::default(),
    };
    assert_eq!(connector.vault.availability(), Ok(()));
    let fake = cybercampus::tests::Fake::default();
    runtime()
        .block_on(cybercampus::save_login(&connector, &fake, &credentials()))
        .unwrap();
    assert!(!fake.requests().is_empty());
    assert_eq!(connector.vault.load().unwrap(), Some(credentials()));
    // The names every platform uses: the service and the account.
    assert_eq!(
        items("io.github.eflat4617.ohmyrhythm.cybercampus", "eclass"),
        ["keyring:eclass@io.github.eflat4617.ohmyrhythm.cybercampus"]
    );

    let keys = KeyVault::native();
    assert!(keys.available());
    keys.save(KEY_ORIGIN, &ApiKey::parse(KEY).unwrap()).unwrap();
    assert_eq!(items(KEY_SERVICE, KEY_ORIGIN).len(), 1);
    let tokens = TokenVault::native();
    assert!(tokens.available());
    tokens
        .save(TOKEN_ORIGIN, &Token::parse(TOKEN).unwrap())
        .unwrap();
    assert_eq!(items(TOKEN_SERVICE, TOKEN_ORIGIN).len(), 1);

    // An earlier build's keyutils items, as it wrote them.
    let keyutils = linux_keyutils_keyring_store::Store::new().unwrap();
    for (service, value) in [(KEY_SERVICE, MOVED_KEY), (TOKEN_SERVICE, MOVED_TOKEN)] {
        keyutils
            .build(service, MOVED, None)
            .unwrap()
            .set_password(value)
            .unwrap();
        assert_eq!(keyutils_value(service, MOVED).as_deref(), Some(value));
        assert!(items(service, MOVED).is_empty());
    }
    assert_eq!(
        keys.load(MOVED).unwrap(),
        Some(ApiKey::parse(MOVED_KEY).unwrap())
    );
    assert_eq!(
        tokens.load(MOVED).unwrap(),
        Some(Token::parse(MOVED_TOKEN).unwrap())
    );
    for service in [KEY_SERVICE, TOKEN_SERVICE] {
        assert_eq!(items(service, MOVED).len(), 1, "{service}");
        // Keyutils caches an invalidated key for a moment in this process.
        let until = Instant::now() + Duration::from_secs(5);
        while keyutils_value(service, MOVED).is_some() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(keyutils_value(service, MOVED), None, "{service}");
    }
}

/// A new process and a new daemon over the same keyring file: everything is
/// still there, and the saved eClass login opens a session.
fn again() {
    let connector = Connector {
        session: Session::unpaced(),
        vault: Vault::native(),
        server: std::sync::Arc::default(),
    };
    assert_eq!(connector.vault.load().unwrap(), Some(credentials()));
    let synced = runtime().block_on(cybercampus::tests::sync_saved_login(connector));
    synced.result.unwrap();
    assert_eq!(synced.logins, 1);
    assert!(synced.courses > 0);

    let keys = KeyVault::native();
    let tokens = TokenVault::native();
    assert_eq!(
        keys.load(KEY_ORIGIN).unwrap(),
        Some(ApiKey::parse(KEY).unwrap())
    );
    assert_eq!(
        keys.load(MOVED).unwrap(),
        Some(ApiKey::parse(MOVED_KEY).unwrap())
    );
    assert_eq!(
        tokens.load(TOKEN_ORIGIN).unwrap(),
        Some(Token::parse(TOKEN).unwrap())
    );
    assert_eq!(
        tokens.load(MOVED).unwrap(),
        Some(Token::parse(MOVED_TOKEN).unwrap())
    );
    for service in [KEY_SERVICE, TOKEN_SERVICE] {
        assert_eq!(keyutils_value(service, MOVED), None);
    }

    // 저장된 로그인 정보 삭제, 키 지우기, 이 기기 연결 끊기.
    Vault::native().clear().unwrap();
    keys.delete(KEY_ORIGIN).unwrap();
    keys.delete(MOVED).unwrap();
    tokens.delete(TOKEN_ORIGIN).unwrap();
    tokens.delete(MOVED).unwrap();
    assert_eq!(Vault::native().load().unwrap(), None);
}

/// After another restart, what was deleted stays deleted.
fn gone() {
    assert_eq!(Vault::native().load().unwrap(), None);
    let keys = KeyVault::native();
    let tokens = TokenVault::native();
    for origin in [KEY_ORIGIN, MOVED] {
        assert_eq!(keys.load(origin).unwrap(), None);
        assert!(items(KEY_SERVICE, origin).is_empty());
    }
    for origin in [TOKEN_ORIGIN, MOVED] {
        assert_eq!(tokens.load(origin).unwrap(), None);
        assert!(items(TOKEN_SERVICE, origin).is_empty());
    }
    assert!(items("io.github.eflat4617.ohmyrhythm.cybercampus", "eclass").is_empty());
}

/// The login keyring locked: closed with its reason, at once (no prompt), and
/// a login is refused before eClass sees anything.
fn locked() {
    closed(Closed::Locked);
}

/// No Secret Service on the bus.
fn missing() {
    closed(Closed::Missing);
}

fn closed(expected: Closed) {
    let started = Instant::now();
    assert_eq!(availability(), Err(expected));
    let vault = Vault::native();
    assert_eq!(vault.availability(), Err(expected.reason()));
    assert_eq!(vault.load(), Err(expected.reason().to_owned()));
    let connector = Connector {
        session: Session::unpaced(),
        vault,
        server: std::sync::Arc::default(),
    };
    let fake = cybercampus::tests::Fake::default();
    assert_eq!(
        runtime().block_on(cybercampus::save_login(&connector, &fake, &credentials())),
        Err(expected.reason().to_owned())
    );
    assert!(fake.requests().is_empty());

    let keys = KeyVault::native();
    assert!(!keys.available());
    assert_eq!(keys.closed_reason(), Some(expected.reason()));
    assert_eq!(keys.load(KEY_ORIGIN), Err(KeyError::Unavailable));
    assert_eq!(
        keys.save(KEY_ORIGIN, &ApiKey::parse(KEY).unwrap()),
        Err(KeyError::Unavailable)
    );
    let tokens = TokenVault::native();
    assert!(!tokens.available());
    assert_eq!(tokens.closed_reason(), Some(expected.reason()));
    assert_eq!(tokens.load(TOKEN_ORIGIN), Err(TokenError::Unavailable));
    assert_eq!(
        tokens.save(TOKEN_ORIGIN, &Token::parse(TOKEN).unwrap()),
        Err(TokenError::Unavailable)
    );
    // Nothing went to keyutils instead.
    assert_eq!(keyutils_value(KEY_SERVICE, KEY_ORIGIN), None);
    assert_eq!(keyutils_value(TOKEN_SERVICE, TOKEN_ORIGIN), None);
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{:?}",
        started.elapsed()
    );
}
