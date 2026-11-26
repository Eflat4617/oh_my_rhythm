//! The Linux tray (DECISIONS D80): a StatusNotifierItem, which tray-icon
//! exports through libayatana-appindicator (or the older libappindicator) and
//! the desktop's StatusNotifierItem host shows: GNOME with its AppIndicator
//! extension (Ubuntu turns it on), KDE Plasma and the other panels that
//! implement the protocol.
//!
//! Two things decide whether closing the window may hide it, and either can be
//! missing without the app failing:
//!
//! - The library. tray-icon loads it at run time and panics when it is not
//!   there, so it is looked for first ([`LIBRARIES`]); without it the app runs
//!   with no tray and says why.
//! - A host. The item registers with `org.kde.StatusNotifierWatcher` on the
//!   session bus. Without a watcher, or with one whose
//!   `IsStatusNotifierHostRegistered` is false, the icon shows nowhere and a
//!   hidden window would have no way back. The watcher is watched for the whole
//!   run (its owner, its host signals and a slow poll): while no host is there
//!   closing the window quits, as without a tray, and a host that goes away
//!   while the window is hidden brings the window back.
//!
//! The menu and its actions are the other platforms' (`lifecycle::build_tray`).
//! A second launch also brings a hidden window back (the single-instance
//! plugin, over the same session bus).
//!
//! Before it sends a menu click the host offers the item an xdg-activation
//! token (`ProvideXdgActivationToken`, which GNOME's AppIndicator extension and
//! KDE call). libayatana-appindicator does not implement that method, so on
//! Wayland Rhythm 열기 could not bring a minimized window forward: GNOME only
//! said "앱이 준비되었습니다". The app answers the call itself on the session
//! connection the library exports the item on, and hands the token to GTK for
//! that click ([`take_activation_token`], `core::wayland_activation`).
use crate::platform_support::{
    LINUX_TRAY_FAILED, LINUX_TRAY_NO_BUS, LINUX_TRAY_NO_HOST, LINUX_TRAY_NO_LIBRARY,
};
use std::{
    ffi::{c_char, c_int, c_void, CString},
    future::Future,
    sync::{
        atomic::{AtomicU8, Ordering},
        Mutex, OnceLock,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager};

/// The libraries tray-icon's `libappindicator-sys` opens, in its order.
pub(crate) const LIBRARIES: [&str; 2] = ["libayatana-appindicator3.so.1", "libappindicator3.so.1"];
const WATCHER: &str = "org.kde.StatusNotifierWatcher";
/// How long the first look at the session bus may take at startup.
const FIRST_LOOK: Duration = Duration::from_secs(2);
/// How long one later call to the bus may take.
const CALL_TIMEOUT: Duration = Duration::from_secs(5);
/// How often the host is read again besides the signals that announce it.
const POLL: Duration = Duration::from_secs(20);
/// The host's call that offers an activation token for its next click.
const ITEM_INTERFACE: &str = "org.kde.StatusNotifierItem";
const PROVIDE_TOKEN: &str = "ProvideXdgActivationToken";
/// How long an offered token waits for its click (the host sends the click as
/// soon as the call returns).
const TOKEN_LIFETIME: Duration = Duration::from_secs(10);

/// What the session bus says about a place to show the icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Host {
    /// A watcher with a host registered: the icon shows.
    Registered,
    /// A watcher without a host.
    Unregistered,
    /// No watcher answers (none on the bus, or one that fails or hangs).
    NoWatcher,
    /// No session bus.
    NoBus,
}

impl Host {
    const ALL: [Self; 4] = [
        Self::Registered,
        Self::Unregistered,
        Self::NoWatcher,
        Self::NoBus,
    ];

    fn code(self) -> u8 {
        self as u8
    }

    fn of_code(code: u8) -> Self {
        Self::ALL
            .into_iter()
            .find(|host| host.code() == code)
            .unwrap_or(Self::NoBus)
    }

    /// The watcher's `IsStatusNotifierHostRegistered`; any failure to read it
    /// on a live bus means there is no watcher to rely on.
    fn of_answer<E>(answer: Result<bool, E>) -> Self {
        match answer {
            Ok(true) => Self::Registered,
            Ok(false) => Self::Unregistered,
            Err(_) => Self::NoWatcher,
        }
    }
}

/// Whether the tray can bring the window back now, and why not.
pub(crate) fn usable_with(
    installed: Result<(), &'static str>,
    host: Host,
) -> Result<(), &'static str> {
    installed?;
    match host {
        Host::Registered => Ok(()),
        Host::Unregistered | Host::NoWatcher => Err(LINUX_TRAY_NO_HOST),
        Host::NoBus => Err(LINUX_TRAY_NO_BUS),
    }
}

/// A host going away (the extension turned off, the shell or panel gone)
/// while the window may be hidden: the window has to come back.
pub(crate) fn lost(previous: Host, now: Host) -> bool {
    previous == Host::Registered && now != Host::Registered
}

extern "C" {
    // The C library's loader (glibc 2.34 and later keep it in libc itself).
    fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
}
const RTLD_LAZY: c_int = 0x0001;

/// The first of `names` the dynamic loader opens, as tray-icon will.
pub(crate) fn loadable<'a>(names: &[&'a str]) -> Option<&'a str> {
    names.iter().copied().find(|name| {
        let Ok(file) = CString::new(*name) else {
            return false;
        };
        // SAFETY: a NUL-terminated name. The handle is kept open on purpose:
        // tray-icon opens the same library right after, and unloading a GTK
        // library is not safe.
        !unsafe { dlopen(file.as_ptr(), RTLD_LAZY) }.is_null()
    })
}

#[zbus::proxy(
    interface = "org.kde.StatusNotifierWatcher",
    default_service = "org.kde.StatusNotifierWatcher",
    default_path = "/StatusNotifierWatcher",
    gen_blocking = false
)]
trait Watcher {
    #[zbus(property)]
    fn is_status_notifier_host_registered(&self) -> zbus::Result<bool>;
    #[zbus(signal)]
    fn status_notifier_host_registered(&self) -> zbus::Result<()>;
    #[zbus(signal)]
    fn status_notifier_host_unregistered(&self) -> zbus::Result<()>;
}

struct Tray {
    app: AppHandle,
    /// Whether the library loaded and the icon was made.
    installed: Result<(), &'static str>,
    /// The last [`Host`] read, as its code.
    host: AtomicU8,
}

static TRAY: OnceLock<Tray> = OnceLock::new();

/// The last activation token the host offered, until a click takes it.
static OFFERED: Mutex<Option<Offered>> = Mutex::new(None);

#[derive(Debug)]
struct Offered {
    token: String,
    at: Instant,
}

impl Offered {
    /// The token, while it is still fresh at `now`.
    fn fresh(self, now: Instant) -> Option<String> {
        (now.saturating_duration_since(self.at) <= TOKEN_LIFETIME).then_some(self.token)
    }
}

/// The token of a host's `ProvideXdgActivationToken` call, nothing for any
/// other message.
fn offered_token(message: &gio::DBusMessage) -> Option<String> {
    if message.message_type() != gio::DBusMessageType::MethodCall
        || message.interface().as_deref() != Some(ITEM_INTERFACE)
        || message.member().as_deref() != Some(PROVIDE_TOKEN)
    {
        return None;
    }
    let (token,) = message.body()?.get::<(String,)>()?;
    (!token.is_empty()).then_some(token)
}

fn offer(token: String, at: Instant) {
    if let Ok(mut offered) = OFFERED.lock() {
        *offered = Some(Offered { token, at });
    }
}

/// The token the host offered for the menu click being handled, once.
pub(crate) fn take_activation_token() -> Option<String> {
    let offered = OFFERED.lock().ok()?.take()?;
    offered.fresh(Instant::now())
}

/// Answers the host's `ProvideXdgActivationToken` before the library sees it,
/// on GIO's shared session connection, the one libayatana-appindicator exports
/// the item on. Every other message goes on untouched.
fn accept_activation_tokens() {
    let connection = match gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
        Ok(connection) => connection,
        Err(error) => {
            eprintln!("Lifecycle: 트레이의 창 활성화 토큰을 받을 세션 버스가 없습니다: {error}");
            return;
        }
    };
    let _ = connection.add_filter(|connection, message, incoming| {
        let Some(token) = incoming.then(|| offered_token(message)).flatten() else {
            return Some(message.clone());
        };
        offer(token, Instant::now());
        if let Err(error) =
            connection.send_message(&message.new_method_reply(), gio::DBusSendMessageFlags::NONE)
        {
            eprintln!("Lifecycle: 트레이의 창 활성화 토큰에 답하지 못했습니다: {error}");
        }
        None
    });
}

/// Makes the icon with `build` when the library is there, reads the host
/// once and keeps watching it. An error means the app runs without a tray.
pub(crate) fn install(
    app: &AppHandle,
    build: fn(&AppHandle) -> tauri::Result<()>,
) -> tauri::Result<()> {
    let installed = match loadable(&LIBRARIES) {
        None => {
            eprintln!(
                "Lifecycle: {} 라이브러리를 찾지 못해 트레이 없이 실행합니다.",
                LIBRARIES.join(", ")
            );
            Err(LINUX_TRAY_NO_LIBRARY)
        }
        Some(_) => build(app).map_err(|error| {
            eprintln!("Lifecycle: 트레이 아이콘을 만들지 못했습니다: {error}");
            LINUX_TRAY_FAILED
        }),
    };
    let (host, bus) = match installed {
        Ok(()) => {
            accept_activation_tokens();
            tauri::async_runtime::block_on(first_look())
        }
        Err(_) => (Host::NoBus, None),
    };
    let _ = TRAY.set(Tray {
        app: app.clone(),
        installed,
        host: AtomicU8::new(host.code()),
    });
    if let Some(connection) = bus {
        tauri::async_runtime::spawn(watch(connection));
    }
    installed.map_err(|reason| {
        tauri::Error::Io(std::io::Error::new(std::io::ErrorKind::Unsupported, reason))
    })
}

/// Whether the tray can bring the window back now, and why not.
pub(crate) fn usable() -> Result<(), &'static str> {
    match TRAY.get() {
        Some(tray) => usable_with(
            tray.installed,
            Host::of_code(tray.host.load(Ordering::SeqCst)),
        ),
        None => Err(LINUX_TRAY_FAILED),
    }
}

/// Waits up to `limit` for a host, for a login launch that would start
/// hidden: at login the panel can come up after the app.
pub(crate) fn wait_for_host(limit: Duration) -> bool {
    let until = Instant::now() + limit;
    loop {
        match usable() {
            Ok(()) => return true,
            Err(LINUX_TRAY_NO_HOST) if Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(200))
            }
            Err(_) => return false,
        }
    }
}

async fn timed<T, E>(limit: Duration, call: impl Future<Output = Result<T, E>>) -> Option<T> {
    tokio::time::timeout(limit, call).await.ok()?.ok()
}

/// Connects to the session bus and reads the host once.
async fn first_look() -> (Host, Option<zbus::Connection>) {
    let Some(connection) = timed(FIRST_LOOK, zbus::Connection::session()).await else {
        eprintln!(
            "Lifecycle: 세션 D-Bus에 연결하지 못해 트레이 아이콘을 보여 줄 곳을 찾을 수 없습니다."
        );
        return (Host::NoBus, None);
    };
    let host = read(&connection, FIRST_LOOK).await;
    (host, Some(connection))
}

async fn read(connection: &zbus::Connection, limit: Duration) -> Host {
    let answer = tokio::time::timeout(limit, async {
        let watcher = WatcherProxy::builder(connection)
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await?;
        watcher.is_status_notifier_host_registered().await
    })
    .await;
    match answer {
        Ok(answer) => Host::of_answer(answer),
        Err(_) => Host::NoWatcher,
    }
}

/// Reads the host again whenever the watcher's owner changes or it announces
/// a host, and every [`POLL`] in case a signal never comes.
async fn watch(connection: zbus::Connection) {
    use futures_util::StreamExt;
    let streams = timed(CALL_TIMEOUT, async {
        let bus = zbus::fdo::DBusProxy::new(&connection).await?;
        let owners = bus
            .receive_name_owner_changed_with_args(&[(0, WATCHER)])
            .await?;
        let watcher = WatcherProxy::builder(&connection)
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await?;
        let registered = watcher.receive_status_notifier_host_registered().await?;
        let unregistered = watcher.receive_status_notifier_host_unregistered().await?;
        zbus::Result::Ok((owners, registered, unregistered))
    })
    .await;
    let mut tick = tokio::time::interval(POLL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tick.tick().await;
    match streams {
        Some((mut owners, mut registered, mut unregistered)) => loop {
            tokio::select! {
                Some(_) = owners.next() => {}
                Some(_) = registered.next() => {}
                Some(_) = unregistered.next() => {}
                _ = tick.tick() => {}
            }
            update(read(&connection, CALL_TIMEOUT).await);
        },
        None => {
            eprintln!(
                "Lifecycle: 트레이 호스트의 신호를 받지 못해 {}초마다 다시 읽습니다.",
                POLL.as_secs()
            );
            loop {
                tick.tick().await;
                update(read(&connection, CALL_TIMEOUT).await);
            }
        }
    }
}

fn update(host: Host) {
    let Some(tray) = TRAY.get() else {
        return;
    };
    let previous = Host::of_code(tray.host.swap(host.code(), Ordering::SeqCst));
    if previous == host {
        return;
    }
    eprintln!("Lifecycle: 트레이 호스트 {previous:?} → {host:?}");
    if lost(previous, host) {
        bring_back(&tray.app);
    }
}

/// Shows the main window again if it is hidden, without taking focus: the
/// tray it was hidden to is gone.
fn bring_back(app: &AppHandle) {
    let handle = app.clone();
    let shown = app.run_on_main_thread(move || {
        let hidden = handle
            .get_webview_window(super::lifecycle::MAIN_WINDOW)
            .and_then(|window| window.is_visible().ok())
            .is_some_and(|visible| !visible);
        if hidden {
            eprintln!("Lifecycle: 트레이 아이콘을 보여 줄 곳이 사라져 숨긴 창을 다시 표시합니다.");
            if let Err(error) = super::lifecycle::reveal_main_window(&handle) {
                eprintln!("Lifecycle: 창을 다시 표시하지 못했습니다: {error}");
            }
        }
    });
    if let Err(error) = shown {
        eprintln!("Lifecycle: 창을 다시 표시하지 못했습니다: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_library_the_loader_opens_is_used() {
        assert_eq!(loadable(&["librhythm-no-such-library.so.1"]), None);
        assert_eq!(
            loadable(&["librhythm-no-such-library.so.1", "libc.so.6"]),
            Some("libc.so.6")
        );
        assert_eq!(loadable(&["bad\0name", "libc.so.6"]), Some("libc.so.6"));
        // tray-icon's own order: Ayatana first, then the older library.
        assert_eq!(LIBRARIES[0], "libayatana-appindicator3.so.1");
        assert_eq!(LIBRARIES[1], "libappindicator3.so.1");
    }

    #[test]
    fn the_watchers_answer_names_the_host() {
        assert_eq!(Host::of_answer::<()>(Ok(true)), Host::Registered);
        assert_eq!(Host::of_answer::<()>(Ok(false)), Host::Unregistered);
        assert_eq!(Host::of_answer(Err(())), Host::NoWatcher);
        for host in Host::ALL {
            assert_eq!(Host::of_code(host.code()), host);
        }
        assert_eq!(Host::of_code(200), Host::NoBus);
    }

    #[test]
    fn only_an_installed_icon_with_a_host_can_hide_the_window() {
        assert_eq!(usable_with(Ok(()), Host::Registered), Ok(()));
        // Without a host the icon shows nowhere.
        assert_eq!(
            usable_with(Ok(()), Host::Unregistered),
            Err(LINUX_TRAY_NO_HOST)
        );
        assert_eq!(
            usable_with(Ok(()), Host::NoWatcher),
            Err(LINUX_TRAY_NO_HOST)
        );
        assert_eq!(usable_with(Ok(()), Host::NoBus), Err(LINUX_TRAY_NO_BUS));
        // Without the library (or the icon) the host does not matter.
        for host in Host::ALL {
            assert_eq!(
                usable_with(Err(LINUX_TRAY_NO_LIBRARY), host),
                Err(LINUX_TRAY_NO_LIBRARY)
            );
            assert_eq!(
                usable_with(Err(LINUX_TRAY_FAILED), host),
                Err(LINUX_TRAY_FAILED)
            );
        }
    }

    #[test]
    fn the_window_comes_back_only_when_a_host_goes_away() {
        for now in [Host::Unregistered, Host::NoWatcher, Host::NoBus] {
            assert!(lost(Host::Registered, now), "{now:?}");
            assert!(!lost(now, Host::Registered), "{now:?}");
            for previous in [Host::Unregistered, Host::NoWatcher, Host::NoBus] {
                assert!(!lost(previous, now), "{previous:?} → {now:?}");
            }
        }
        assert!(!lost(Host::Registered, Host::Registered));
    }

    fn item_call(interface: &str, member: &str) -> gio::DBusMessage {
        gio::DBusMessage::new_method_call(
            Some(":1.12"),
            "/org/ayatana/NotificationItem/tray_icon_tray_app_rhythm_status",
            Some(interface),
            member,
        )
    }

    #[test]
    fn only_the_hosts_token_offer_is_answered() {
        use gio::glib::ToVariant;
        let offer = item_call(ITEM_INTERFACE, PROVIDE_TOKEN);
        offer.set_body(&("panel-token-1",).to_variant());
        assert_eq!(offered_token(&offer).as_deref(), Some("panel-token-1"));
        // The item's other methods and every other message reach the library.
        let activate = item_call(ITEM_INTERFACE, "XAyatanaSecondaryActivate");
        activate.set_body(&(7u32,).to_variant());
        assert_eq!(offered_token(&activate), None);
        let elsewhere = item_call("org.freedesktop.DBus.Properties", PROVIDE_TOKEN);
        elsewhere.set_body(&("panel-token-1",).to_variant());
        assert_eq!(offered_token(&elsewhere), None);
        let signal = gio::DBusMessage::new_signal(
            "/org/ayatana/NotificationItem/tray_icon_tray_app_rhythm_status",
            ITEM_INTERFACE,
            PROVIDE_TOKEN,
        );
        signal.set_body(&("panel-token-1",).to_variant());
        assert_eq!(offered_token(&signal), None);
        for body in [(7u32,).to_variant(), ("",).to_variant()] {
            let odd = item_call(ITEM_INTERFACE, PROVIDE_TOKEN);
            odd.set_body(&body);
            assert_eq!(offered_token(&odd), None, "{body}");
        }
        assert_eq!(
            offered_token(&item_call(ITEM_INTERFACE, PROVIDE_TOKEN)),
            None
        );
    }

    #[test]
    fn an_offered_token_serves_one_click_while_fresh() {
        let at = Instant::now();
        let offered = |token: &str| Offered {
            token: token.into(),
            at,
        };
        assert_eq!(
            offered("t").fresh(at + TOKEN_LIFETIME).as_deref(),
            Some("t")
        );
        assert_eq!(
            offered("t").fresh(at + TOKEN_LIFETIME + Duration::from_millis(1)),
            None
        );
        offer("panel-token-2".into(), Instant::now());
        assert_eq!(take_activation_token().as_deref(), Some("panel-token-2"));
        assert_eq!(take_activation_token(), None);
    }

    #[test]
    fn without_the_installed_tray_nothing_is_usable() {
        // The tests never install a tray: nothing reads as usable, and a login
        // launch does not wait.
        assert!(usable().is_err());
        assert!(!wait_for_host(Duration::from_secs(5)));
    }
}
