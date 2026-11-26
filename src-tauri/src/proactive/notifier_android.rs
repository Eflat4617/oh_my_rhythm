//! The OS side of Android notifications (PHASE6-PLAN §2.4, DECISIONS D59):
//! the Kotlin half of the official notification plugin
//! (`tauri-plugin-notification`, `app.tauri.notification.NotificationPlugin`),
//! registered and driven directly. The plugin's Rust API schedules through
//! `show`, which keeps a notification neither in the plugin's pending list nor
//! for its restore after a reboot, and it never sets the source JSON the
//! plugin puts on a tap, so a tap could not say which notification it was.
//! Its `batch` command with a source JSON of our own does all three. The
//! plugin's JavaScript API is not used: no capability grants it.
//!
//! A tap reaches the app through `actionPerformed`, also when it starts the
//! app: the listener is registered in plugin setup, before the window, and a
//! tap that arrives before the app's state exists waits for [`ready`].
use super::android::{self, Os, Planned};
use crate::archive::sync::SharedStore;
use serde_json::{json, Value};
use std::sync::{Mutex, OnceLock};
use tauri::{
    ipc::{Channel as IpcChannel, InvokeResponseBody},
    plugin::{Builder, PluginHandle, TauriPlugin},
    AppHandle, Manager, Wry,
};

// Linked for its Kotlin half, which its build script hands to Gradle; its
// Rust API is not called.
use tauri_plugin_notification as _;

const PLUGIN_IDENTIFIER: &str = "app.tauri.notification";
const PLUGIN_CLASS: &str = "NotificationPlugin";
/// Taps waiting for the app's state; one tap starts the app, so a few suffice.
const MAX_EARLY_TAPS: usize = 8;
const UNAVAILABLE: &str = "휴대폰 알림을 사용할 수 없습니다.";

static NOTIFIER: OnceLock<Notifier> = OnceLock::new();

/// The notification channels (Android 8+), each its own switch in the
/// phone's settings (PHASE6-PLAN §2.4).
#[derive(Clone, Copy, Debug)]
pub(crate) enum Channel {
    Notices,
    Planner,
    Proposals,
    Studium,
}
impl Channel {
    const ALL: [Self; 4] = [Self::Notices, Self::Planner, Self::Proposals, Self::Studium];
    const fn id(self) -> &'static str {
        match self {
            Self::Notices => "notices",
            Self::Planner => "planner",
            Self::Proposals => "proposals",
            Self::Studium => "studium",
        }
    }
    const fn name(self) -> &'static str {
        match self {
            Self::Notices => "공지",
            Self::Planner => "할 일·블록",
            Self::Proposals => "계획 제안",
            Self::Studium => "열람실",
        }
    }
    const fn description(self) -> &'static str {
        match self {
            Self::Notices => "새 공지 알림",
            Self::Planner => "할 일 알림과 블록 시작 전 알림",
            Self::Proposals => "다시 맞추기 제안과 과부하 주 알림",
            Self::Studium => "열람실 좌석 알림",
        }
    }
    /// Reminders and seats pop up; the rest wait in the shade.
    const fn importance(self) -> u8 {
        match self {
            Self::Planner | Self::Studium => 4,
            Self::Notices | Self::Proposals => 3,
        }
    }
}

/// The channels as server push's Kotlin half makes one when a push comes before Rust made it
/// (`device_sync/push_android.rs`): the same ids, words and importance.
pub(crate) fn channel_words() -> Vec<crate::device_sync::push::ChannelWords> {
    Channel::ALL
        .iter()
        .map(|channel| crate::device_sync::push::ChannelWords {
            id: channel.id(),
            name: channel.name(),
            description: channel.description(),
            importance: channel.importance(),
        })
        .collect()
}

/// A tap on one of the app's notifications: what it was for and its target
/// or one-use token.
#[derive(Clone, Debug)]
struct Tap {
    kind: String,
    value: String,
}

struct Notifier {
    handle: PluginHandle<Wry>,
    channels: tokio::sync::OnceCell<()>,
    /// Taps that came before the app's state; `None` once it exists.
    early: Mutex<Option<Vec<Tap>>>,
    memory: tokio::sync::Mutex<android::Memory>,
}

/// The plugin that registers the Kotlin notification plugin and listens for
/// taps. Android only; added before the app's setup.
pub(crate) fn plugin() -> TauriPlugin<Wry> {
    Builder::new("rhythm-notifications")
        .setup(|app, api| {
            let handle = api.register_android_plugin(PLUGIN_IDENTIFIER, PLUGIN_CLASS)?;
            let notifier = NOTIFIER.get_or_init(|| Notifier {
                handle,
                channels: tokio::sync::OnceCell::new(),
                early: Mutex::new(Some(Vec::new())),
                memory: tokio::sync::Mutex::default(),
            });
            let app = app.clone();
            let channel: IpcChannel = IpcChannel::new(move |body| {
                if let InvokeResponseBody::Json(payload) = body {
                    if let Some(tap) = tap_of(&payload) {
                        notifier.tapped(&app, tap);
                    }
                }
                Ok(())
            });
            notifier
                .handle
                .run_mobile_plugin::<Value>(
                    "registerListener",
                    json!({ "event": "actionPerformed", "handler": channel }),
                )
                .map_err(|error| format!("알림 누르기를 받을 수 없습니다: {error}"))?;
            Ok(())
        })
        .build()
}

/// The app's state exists: taps go straight to their handler now, and those
/// that waited for it are handled.
pub(crate) fn ready(app: &AppHandle) {
    let Some(notifier) = NOTIFIER.get() else {
        return;
    };
    let waiting = match notifier.early.lock() {
        Ok(mut early) => early.take().unwrap_or_default(),
        Err(_) => return,
    };
    for tap in waiting {
        tauri::async_runtime::spawn(dispatch(app.clone(), tap));
    }
    // The first pass reads the OS whatever it held before this launch.
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Some(state) = app.try_state::<crate::AppState>() {
            if let Err(error) = reconcile(&state.store, true).await {
                eprintln!("Android 알림 예약: {error}");
            }
        }
    });
}

/// The app came back to the foreground: the OS is read again, since what it
/// holds may have changed while the app was stopped.
pub(crate) fn resumed(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Some(state) = app.try_state::<crate::AppState>() {
            if let Err(error) = reconcile(&state.store, true).await {
                eprintln!("Android 알림 예약: {error}");
            }
        }
    });
}

/// One pass of `android::reconcile` with the device's zone for quiet hours.
pub(crate) async fn reconcile(store: &SharedStore, force: bool) -> Result<usize, String> {
    let notifier = NOTIFIER.get().ok_or(UNAVAILABLE)?;
    android::reconcile(store, notifier, &notifier.memory, &chrono::Local, force).await
}

impl Notifier {
    fn tapped(&self, app: &AppHandle, tap: Tap) {
        if let Ok(mut early) = self.early.lock() {
            if let Some(waiting) = early.as_mut() {
                if waiting.len() < MAX_EARLY_TAPS {
                    waiting.push(tap);
                }
                return;
            }
        }
        tauri::async_runtime::spawn(dispatch(app.clone(), tap));
    }

    async fn call(&self, command: &str, payload: Value) -> Result<Value, String> {
        self.handle
            .run_mobile_plugin_async::<Value>(command, payload)
            .await
            .map_err(|error| format!("{UNAVAILABLE} ({command}: {error})"))
    }

    async fn ensure_channels(&self) -> Result<(), String> {
        self.channels
            .get_or_try_init(|| async {
                for channel in Channel::ALL {
                    self.call(
                        "createChannel",
                        json!({
                            "id": channel.id(),
                            "name": channel.name(),
                            "description": channel.description(),
                            "importance": channel.importance(),
                            // The lock screen shows that one came, not what it says.
                            "visibility": 0,
                            "vibration": true,
                        }),
                    )
                    .await?;
                }
                Ok::<(), String>(())
            })
            .await
            .map(|_| ())
    }
}

impl Os for Notifier {
    async fn authorization(&self) -> String {
        android::authorization(&permission_state_of(self).await).into()
    }
    async fn pending(&self) -> Result<Vec<i32>, String> {
        Ok(ids_of(&self.call("getPending", Value::Null).await?))
    }
    async fn cancel(&self, ids: &[i32]) -> Result<(), String> {
        self.call("cancel", json!({ "notifications": ids }))
            .await
            .map(|_| ())
    }
    async fn schedule(&self, planned: &[Planned]) -> Result<(), String> {
        self.ensure_channels().await?;
        let notifications = planned
            .iter()
            .map(|planned| {
                notification(
                    planned.id,
                    Channel::Planner,
                    &planned.candidate.title,
                    &planned.candidate.body,
                    Some(planned.at),
                    planned.candidate.kind.name(),
                    &planned.candidate.target,
                )
            })
            .collect::<Vec<_>>();
        self.call("batch", json!({ "notifications": notifications }))
            .await
            .map(|_| ())
    }
}

/// Shows a notification now. `kind` and `value` (no `:` in `kind`) come back on a tap
/// (`Scheduler::handle_android_action`): a one-use token for everything but
/// a scheduled reminder.
pub(crate) async fn show(
    channel: Channel,
    title: &str,
    body: &str,
    kind: &str,
    value: &str,
) -> Result<(), String> {
    let notifier = NOTIFIER.get().ok_or(UNAVAILABLE)?;
    notifier.ensure_channels().await?;
    notifier
        .call(
            "show",
            notification(immediate_id(value), channel, title, body, None, kind, value),
        )
        .await
        .map(|_| ())
}

/// The plugin's permission state: `granted`, `denied`, `prompt` or
/// `prompt-with-rationale`, or empty when it cannot be read.
pub(crate) async fn permission_state() -> String {
    match NOTIFIER.get() {
        Some(notifier) => permission_state_of(notifier).await,
        None => String::new(),
    }
}
async fn permission_state_of(notifier: &Notifier) -> String {
    match notifier.call("checkPermissions", Value::Null).await {
        Ok(value) => state_of(&value),
        Err(error) => {
            eprintln!("{error}");
            String::new()
        }
    }
}

/// Asks for `POST_NOTIFICATIONS` (Android 13+), only after the person
/// pressed the button; earlier versions answer at once.
pub(crate) async fn request_permission() -> String {
    let Some(notifier) = NOTIFIER.get() else {
        return String::new();
    };
    match notifier.call("requestPermissions", Value::Null).await {
        Ok(value) => state_of(&value),
        Err(error) => {
            eprintln!("{error}");
            String::new()
        }
    }
}

/// How many notifications the OS holds for this app.
pub(crate) async fn scheduled() -> Result<usize, String> {
    let notifier = NOTIFIER.get().ok_or(UNAVAILABLE)?;
    notifier.pending().await.map(|ids| ids.len())
}

/// Whether the OS fires scheduled notifications on time (Android 12+ can
/// refuse exact alarms; they then come a few minutes late). `None` when it
/// cannot be read.
pub(crate) fn exact_alarms() -> Option<bool> {
    let context = ndk_context::android_context();
    // SAFETY: tao initializes ndk-context in `onCreate` with the process's
    // JavaVM and the application context, which live as long as the process.
    let vm = unsafe { jni::JavaVM::from_raw(context.vm().cast()) }.ok()?;
    let mut env = vm.attach_current_thread().ok()?;
    env.with_local_frame(8, |env| -> jni::errors::Result<Option<bool>> {
        let sdk = env
            .get_static_field("android/os/Build$VERSION", "SDK_INT", "I")?
            .i()?;
        if sdk < 31 {
            return Ok(Some(true));
        }
        // SAFETY: a global reference held by ndk-context for the process.
        let application = unsafe { jni::objects::JObject::from_raw(context.context().cast()) };
        let name = env.new_string("alarm")?;
        let manager = env
            .call_method(
                &application,
                "getSystemService",
                "(Ljava/lang/String;)Ljava/lang/Object;",
                &[(&name).into()],
            )?
            .l()?;
        if manager.is_null() {
            return Ok(None);
        }
        Ok(Some(
            env.call_method(&manager, "canScheduleExactAlarms", "()Z", &[])?
                .z()?,
        ))
    })
    .ok()
    .flatten()
}

/// A one-use token for a notification shown now (the desktop's 32 random
/// bytes in hex).
pub(crate) fn token() -> Result<String, String> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| "알림 보안 토큰을 만들지 못했습니다.")?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// A notification for the plugin's `show` or `batch`. Its source JSON is
/// the notification itself, which is what the plugin stores for its pending
/// list and its restore after a reboot and puts on a tap. One level is
/// nested so that a notification restored from storage still carries itself
/// to a tap.
///
/// The plugin's alarm and boot receivers read the stored JSON with a plain
/// Jackson mapper, which fails on any property its `Notification` class
/// cannot take, `extra` (an org.json object) included: the receiver then
/// dies before it posts (seen on the emulator). So only plain fields go in,
/// and what a tap needs rides in `actionTypeId` as `rhythm:<kind>:<value>`
/// (no action type of that name is registered, so the plugin adds no
/// buttons).
fn notification(
    id: i32,
    channel: Channel,
    title: &str,
    body: &str,
    at: Option<i64>,
    kind: &str,
    value: &str,
) -> Value {
    let mut source = json!({
        "id": id,
        "channelId": channel.id(),
        "title": title,
        // One line in the shade, every line when expanded.
        "body": body.replace('\n', " · "),
        "largeBody": body,
        "actionTypeId": format!("{TAP_PREFIX}{kind}:{value}"),
    });
    if let Some(at) = at.and_then(chrono::DateTime::from_timestamp_millis) {
        source["schedule"] = json!({ "at": {
            "date": at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
            "repeating": false,
            "allowWhileIdle": true,
        }});
    }
    let inner = source.to_string();
    source["sourceJson"] = Value::String(inner);
    let outer = source.to_string();
    source["sourceJson"] = Value::String(outer);
    source
}

/// Notifications shown now take negative ids from their token, apart from
/// the scheduled ones (`android::plan`).
fn immediate_id(token: &str) -> i32 {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(token.as_bytes());
    let value = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) & 0x3fff_ffff;
    -(value as i32) - 1
}

fn ids_of(pending: &Value) -> Vec<i32> {
    pending
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.get("id")?.as_i64())
        .filter_map(|id| i32::try_from(id).ok())
        .collect()
}

fn state_of(value: &Value) -> String {
    value
        .get("permissionState")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// What a tap carries back, in the notification's `actionTypeId`.
const TAP_PREFIX: &str = "rhythm:";

/// The app's part of a tap's payload: `{"actionId": "tap", "notification":
/// {"actionTypeId": "rhythm:<kind>:<value>", …}}`.
fn tap_of(payload: &str) -> Option<Tap> {
    let payload: Value = serde_json::from_str(payload).ok()?;
    if payload.get("actionId").and_then(Value::as_str) != Some("tap") {
        return None;
    }
    let carried = payload
        .get("notification")?
        .get("actionTypeId")?
        .as_str()?
        .strip_prefix(TAP_PREFIX)?;
    let (kind, value) = carried.split_once(':')?;
    Some(Tap {
        kind: kind.to_owned(),
        value: value.to_owned(),
    })
}

async fn dispatch(app: AppHandle, tap: Tap) {
    // A server push's notification, which push's Kotlin half showed with its target.
    if tap.kind == "push" {
        crate::device_sync::push_android::opened(&app, &tap.value);
        return;
    }
    let Some(state) = app.try_state::<crate::AppState>() else {
        return;
    };
    let result = if tap.kind == "seat" {
        state
            .studium_notifications
            .handle_android_activation(&tap.value)
            .await
    } else {
        state
            .proactive
            .handle_android_action(&tap.kind, &tap.value)
            .await
    };
    if let Err(error) = result {
        eprintln!("Android 알림 누르기: {error}");
    }
}
