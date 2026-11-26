//! The OS side of Linux notifications (DECISIONS D79): the desktop's
//! notification server, `org.freedesktop.Notifications` on the session
//! D-Bus (GNOME Shell, KDE Plasma and the other freedesktop desktops).
//!
//! Linux has no permission prompt. While the server answers
//! `GetServerInformation` notifications read as allowed (`authorized`);
//! without a session bus or a server they are `unavailable`, and the passes
//! then claim and reserve nothing, as on Windows. Nothing connects until
//! notifications are used (the settings asking for their state, or a pass
//! with notifications on); a broken connection is made again on the next use.
//!
//! Every notification carries what its click opens ([`Click`]). A click is the
//! server's `ActionInvoked` for the `default` action, on the connection that sent
//! the notification, so it comes back only while the app runs; it then goes
//! the way a click goes on the other platforms (one-use tokens, the digest's
//! notices). The `ActivationToken` the server sends just before it lets the
//! window come forward on Wayland (xdg-activation). A server without the
//! `actions` capability shows notifications nobody can click; the settings say
//! so. A notification about a target (a todo, a block, a proposal, a week, a
//! reading room) replaces the one about the same target still on screen
//! (`replaces_id`), the target Android's notification ids name; notice digests
//! never replace each other.
use super::notification::NotificationActivation;
use crate::core::wayland_activation::use_activation_token;
use std::{
    collections::VecDeque,
    future::Future,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tauri::{AppHandle, Manager};

/// How long one call to the bus or the server may take.
const CALL_TIMEOUT: Duration = Duration::from_secs(5);
/// How many shown notifications are remembered for their clicks and for
/// replacing (the rate limit allows three every ten minutes).
const REMEMBERED: usize = 64;
const UNAVAILABLE: &str = "데스크톱의 알림 서버를 사용할 수 없습니다.";

static NOTIFIER: OnceLock<Notifier> = OnceLock::new();

/// What a click on a notification opens.
#[derive(Clone, Debug)]
pub(crate) enum Click {
    /// A notice digest: its notices, marked delivered by the click (only a
    /// click marks them, as on macOS and Android).
    Notices(NotificationActivation),
    /// A todo reminder's one-use token.
    Todo(String),
    /// A block reminder's one-use token.
    Block(String),
    /// A 다시 맞추기 alert's one-use token.
    Replan(String),
    /// A 과부하 주 alert's one-use token.
    Overload(String),
    /// A seat alert's one-use token.
    Seat(String),
}

/// One notification: what it is about, what it says and what a click opens.
#[derive(Clone, Debug)]
pub(crate) struct Message {
    /// The target a newer notification about it replaces; none for notice
    /// digests.
    target: Option<String>,
    title: String,
    body: String,
    click: Click,
}

impl Message {
    pub(crate) fn notices(title: String, body: String, activation: NotificationActivation) -> Self {
        Self::new(None, title, body, Click::Notices(activation))
    }
    pub(crate) fn todo(todo_id: &str, title: String, body: String, token: String) -> Self {
        Self::new(
            Some(format!("todo:{todo_id}")),
            title,
            body,
            Click::Todo(token),
        )
    }
    pub(crate) fn block(block_id: &str, title: String, body: String, token: String) -> Self {
        Self::new(
            Some(format!("block:{block_id}")),
            title,
            body,
            Click::Block(token),
        )
    }
    pub(crate) fn replan(proposal_id: &str, title: String, body: String, token: String) -> Self {
        Self::new(
            Some(format!("replan:{proposal_id}")),
            title,
            body,
            Click::Replan(token),
        )
    }
    pub(crate) fn overload(week: &str, title: String, body: String, token: String) -> Self {
        Self::new(
            Some(format!("overload:{week}")),
            title,
            body,
            Click::Overload(token),
        )
    }
    pub(crate) fn seat(room_id: &str, title: String, body: String, token: String) -> Self {
        Self::new(
            Some(format!("seat:{room_id}")),
            title,
            body,
            Click::Seat(token),
        )
    }
    fn new(target: Option<String>, title: String, body: String, click: Click) -> Self {
        Self {
            target,
            title,
            body,
            click,
        }
    }
}

/// What the server can do (`GetCapabilities`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Capabilities {
    /// It shows actions; without them a notification cannot be clicked.
    pub(crate) actions: bool,
    /// It reads the body as markup, so `&`, `<` and `>` are escaped.
    body_markup: bool,
}

impl Capabilities {
    fn of(names: &[String]) -> Self {
        let has = |wanted: &str| names.iter().any(|name| name == wanted);
        Self {
            actions: has("actions"),
            body_markup: has("body-markup"),
        }
    }
}

/// What the app tells the server about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Identity {
    /// The name the server shows (the product name, Rhythm).
    app_name: String,
    /// The installed app's desktop entry, without `.desktop`: the identifier
    /// (the `.deb` installs `<identifier>.desktop`), which gives the server the
    /// app's name and icon and its own notification settings.
    desktop_entry: String,
}

/// The arguments of one `Notify` call. The icon is left empty: the desktop
/// entry names it, and a development build without one shows the server's.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Request {
    app_name: String,
    replaces_id: u32,
    summary: String,
    body: String,
    /// `default` (a click on the notification) when the server shows actions.
    actions: Vec<String>,
    desktop_entry: String,
}

fn request(
    identity: &Identity,
    capabilities: Capabilities,
    replaces_id: u32,
    message: &Message,
) -> Request {
    Request {
        app_name: identity.app_name.clone(),
        replaces_id,
        summary: message.title.clone(),
        body: if capabilities.body_markup {
            escape(&message.body)
        } else {
            message.body.clone()
        },
        actions: if capabilities.actions {
            vec!["default".into(), "열기".into()]
        } else {
            Vec::new()
        },
        desktop_entry: identity.desktop_entry.clone(),
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The notification server, behind a trait so that the sending rules are
/// tested without D-Bus. Its futures are `Send`: the scheduler's passes run
/// on the async runtime's threads.
trait Server: Sync {
    /// What the server can do, once it answered `GetServerInformation`.
    fn capabilities(&self) -> impl Future<Output = Result<Capabilities, String>> + Send;
    /// Shows a notification; the server's id for it.
    fn show(&self, request: &Request) -> impl Future<Output = Result<u32, String>> + Send;
}

/// The notifications on screen that the app remembers: what each is about,
/// what its click opens and the activation token the server gave for it.
#[derive(Default)]
struct Ledger {
    shown: VecDeque<Shown>,
}

struct Shown {
    id: u32,
    target: Option<String>,
    /// None when the server cannot report a click.
    click: Option<Click>,
    activation_token: Option<String>,
}

impl Ledger {
    /// The server's id of the notification about `target` still on screen, or 0.
    fn shown_for(&self, target: Option<&str>) -> u32 {
        let Some(target) = target else {
            return 0;
        };
        self.shown
            .iter()
            .rev()
            .find(|shown| shown.target.as_deref() == Some(target))
            .map_or(0, |shown| shown.id)
    }

    fn record(&mut self, id: u32, target: Option<String>, click: Option<Click>) {
        self.shown
            .retain(|shown| shown.id != id && (target.is_none() || shown.target != target));
        self.shown.push_back(Shown {
            id,
            target,
            click,
            activation_token: None,
        });
        while self.shown.len() > REMEMBERED {
            self.shown.pop_front();
        }
    }

    fn activation_token(&mut self, id: u32, token: &str) {
        if let Some(shown) = self.shown.iter_mut().find(|shown| shown.id == id) {
            shown.activation_token = Some(token.to_owned());
        }
    }

    /// A click on notification `id`: what it opens, once, and the activation
    /// token the server sent before it. Other actions open nothing.
    fn invoked(&mut self, id: u32, action: &str) -> Option<(Click, Option<String>)> {
        if action != "default" {
            return None;
        }
        let index = self.shown.iter().position(|shown| shown.id == id)?;
        let shown = self.shown.remove(index)?;
        Some((shown.click?, shown.activation_token))
    }

    fn closed(&mut self, id: u32) {
        self.shown.retain(|shown| shown.id != id);
    }
}

fn lock(ledger: &Mutex<Ledger>) -> Result<std::sync::MutexGuard<'_, Ledger>, String> {
    ledger
        .lock()
        .map_err(|_| "알림 이동 정보를 확인할 수 없습니다.".to_string())
}

/// Shows `message` through `server`: the request follows what the server can do,
/// replaces the notification about the same target still on screen, and is
/// remembered for its click.
async fn send<S: Server>(
    server: &S,
    capabilities: Capabilities,
    identity: &Identity,
    ledger: &Mutex<Ledger>,
    message: Message,
) -> Result<u32, String> {
    let replaces_id = lock(ledger)?.shown_for(message.target.as_deref());
    let id = server
        .show(&request(identity, capabilities, replaces_id, &message))
        .await?;
    let click = capabilities.actions.then_some(message.click);
    lock(ledger)?.record(id, message.target, click);
    Ok(id)
}

/// What `notification_authorization` answers for the server's state.
fn authorization_of(state: &Result<Capabilities, String>) -> &'static str {
    if state.is_ok() {
        "authorized"
    } else {
        "unavailable"
    }
}

#[zbus::proxy(
    interface = "org.freedesktop.Notifications",
    default_service = "org.freedesktop.Notifications",
    default_path = "/org/freedesktop/Notifications"
)]
trait Notifications {
    // `Notify` goes through `call` with owned arguments (`Server::show`).
    fn get_capabilities(&self) -> zbus::Result<Vec<String>>;
    fn get_server_information(&self) -> zbus::Result<(String, String, String, String)>;
    #[zbus(signal)]
    fn action_invoked(&self, id: u32, action_key: String) -> zbus::Result<()>;
    #[zbus(signal)]
    fn notification_closed(&self, id: u32, reason: u32) -> zbus::Result<()>;
    #[zbus(signal)]
    fn activation_token(&self, id: u32, activation_token: String) -> zbus::Result<()>;
}

async fn timed<T>(call: impl Future<Output = zbus::Result<T>>) -> Result<T, String> {
    match tokio::time::timeout(CALL_TIMEOUT, call).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err("응답 시간이 지났습니다".into()),
    }
}

impl Server for NotificationsProxy<'_> {
    async fn capabilities(&self) -> Result<Capabilities, String> {
        timed(self.get_server_information()).await?;
        Ok(Capabilities::of(&timed(self.get_capabilities()).await?))
    }

    async fn show(&self, request: &Request) -> Result<u32, String> {
        use zbus::zvariant::Value;
        let hints = std::collections::HashMap::from([
            (
                "desktop-entry".to_owned(),
                Value::from(request.desktop_entry.clone()),
            ),
            // Normal: reminders are not emergencies that stay over full screens.
            ("urgency".to_owned(), Value::from(1_u8)),
        ]);
        // Notify(app_name, replaces_id, app_icon, summary, body, actions,
        // hints, expire_timeout): the server's default timeout.
        let body = (
            request.app_name.clone(),
            request.replaces_id,
            String::new(),
            request.summary.clone(),
            request.body.clone(),
            request.actions.clone(),
            hints,
            -1_i32,
        );
        timed(self.inner().call::<_, _, u32>("Notify", &body)).await
    }
}

/// The connection to the session bus, with the task that listens for the
/// server's signals on it.
struct Bus {
    proxy: NotificationsProxy<'static>,
    listener: tauri::async_runtime::JoinHandle<()>,
}

impl Drop for Bus {
    fn drop(&mut self) {
        self.listener.abort();
    }
}

struct Notifier {
    app: AppHandle,
    identity: Identity,
    bus: tokio::sync::Mutex<Option<Bus>>,
    ledger: Arc<Mutex<Ledger>>,
    /// The last reason the server was unavailable, logged once per change.
    reported: Mutex<Option<String>>,
}

impl Notifier {
    /// What the server can do, connecting first when there is no connection.
    /// A failure drops the connection, so the next use connects again.
    async fn check(&self, bus: &mut Option<Bus>) -> Result<Capabilities, String> {
        if bus.is_none() {
            *bus = Some(connect(&self.app, &self.ledger).await?);
        }
        let result = match bus.as_ref() {
            Some(live) => live.proxy.capabilities().await,
            None => Err(UNAVAILABLE.into()),
        };
        if result.is_err() {
            *bus = None;
        }
        self.report(&result);
        result
    }

    async fn state(&self) -> Result<Capabilities, String> {
        let mut bus = self.bus.lock().await;
        self.check(&mut bus).await
    }

    async fn show(&self, message: Message) -> Result<(), String> {
        let mut bus = self.bus.lock().await;
        let capabilities = self.check(&mut bus).await?;
        let Some(live) = bus.as_ref() else {
            return Err(UNAVAILABLE.into());
        };
        let result = send(
            &live.proxy,
            capabilities,
            &self.identity,
            &self.ledger,
            message,
        )
        .await;
        if result.is_err() {
            *bus = None;
        }
        result.map(|_| ())
    }

    fn report(&self, result: &Result<Capabilities, String>) {
        let Ok(mut reported) = self.reported.lock() else {
            return;
        };
        let now = result.as_ref().err().cloned();
        if *reported != now {
            if let Some(reason) = &now {
                eprintln!("Linux 알림: {UNAVAILABLE} ({reason})");
            }
            *reported = now;
        }
    }
}

/// Connects to the session bus and listens for the server's signals before
/// anything is shown, so that no click is missed.
async fn connect(app: &AppHandle, ledger: &Arc<Mutex<Ledger>>) -> Result<Bus, String> {
    let connection = timed(zbus::Connection::session()).await?;
    let proxy = timed(NotificationsProxy::new(&connection)).await?;
    let tokens = timed(proxy.receive_activation_token()).await?;
    let invoked = timed(proxy.receive_action_invoked()).await?;
    let closed = timed(proxy.receive_notification_closed()).await?;
    let listener =
        tauri::async_runtime::spawn(listen(app.clone(), ledger.clone(), tokens, invoked, closed));
    Ok(Bus { proxy, listener })
}

/// The server's signals while the connection lives. The activation token
/// comes just before its click: the token stream is read first.
async fn listen(
    app: AppHandle,
    ledger: Arc<Mutex<Ledger>>,
    mut tokens: ActivationTokenStream,
    mut invoked: ActionInvokedStream,
    mut closed: NotificationClosedStream,
) {
    use futures_util::StreamExt;
    loop {
        tokio::select! {
            biased;
            Some(signal) = tokens.next() => {
                if let (Ok(args), Ok(mut ledger)) = (signal.args(), ledger.lock()) {
                    ledger.activation_token(*args.id(), args.activation_token());
                }
            }
            Some(signal) = invoked.next() => {
                let clicked = match (signal.args(), ledger.lock()) {
                    (Ok(args), Ok(mut ledger)) => ledger.invoked(*args.id(), args.action_key()),
                    _ => None,
                };
                if let Some((click, token)) = clicked {
                    tauri::async_runtime::spawn(dispatch(app.clone(), click, token));
                }
            }
            Some(signal) = closed.next() => {
                if let (Ok(args), Ok(mut ledger)) = (signal.args(), ledger.lock()) {
                    ledger.closed(*args.id());
                }
            }
            else => break,
        }
    }
}

/// A click goes where it goes on the other platforms: the seat alerts' own
/// handler or the scheduler's.
async fn dispatch(app: AppHandle, click: Click, activation_token: Option<String>) {
    let Some(state) = app.try_state::<crate::AppState>() else {
        return;
    };
    if let Some(token) = activation_token {
        use_activation_token(&app, token);
    }
    let result = match click {
        Click::Seat(token) => {
            state
                .studium_notifications
                .handle_linux_activation(&token)
                .await
        }
        click => state.proactive.handle_linux_click(click).await,
    };
    if let Err(error) = result {
        eprintln!("Linux 알림 누르기: {error}");
    }
}

/// Sets up the notifier once the app's state exists; nothing connects yet.
pub(crate) fn init(app: &AppHandle) {
    let identity = Identity {
        app_name: app.package_info().name.clone(),
        desktop_entry: app.config().identifier.clone(),
    };
    let _ = NOTIFIER.set(Notifier {
        app: app.clone(),
        identity,
        bus: tokio::sync::Mutex::new(None),
        ledger: Arc::default(),
        reported: Mutex::new(None),
    });
}

/// `authorized` while the desktop's notification server answers,
/// `unavailable` without one (and without the notifier: the tests).
pub(crate) async fn authorization() -> &'static str {
    match NOTIFIER.get() {
        Some(notifier) => authorization_of(&notifier.state().await),
        None => "unavailable",
    }
}

/// The authorization and whether a click can come back (the server shows
/// actions), for the settings.
pub(crate) async fn state() -> (&'static str, bool) {
    match NOTIFIER.get() {
        Some(notifier) => {
            let state = notifier.state().await;
            (
                authorization_of(&state),
                state.is_ok_and(|capabilities| capabilities.actions),
            )
        }
        None => ("unavailable", false),
    }
}

/// Shows `message` now. An error means the server did not take it.
pub(crate) async fn show(message: Message) -> Result<(), String> {
    NOTIFIER.get().ok_or(UNAVAILABLE)?.show(message).await
}

#[cfg(test)]
mod tests;
