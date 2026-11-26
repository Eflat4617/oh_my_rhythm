//! The Android half of server push (PHASE8-PLAN §2.6, DECISIONS D88; docs/ANDROID.md "Server
//! push"): the Kotlin `PushPlugin` of the `:push` Gradle module, registered and driven from
//! Rust like the bridge (`files_android.rs`); no capability grants its JavaScript API. An APK
//! built without that module has no such class: the plugin then stays unregistered and push is
//! not available ([`super::push::NOT_IN_BUILD`]).
//!
//! At every start Rust gives the Kotlin half the words of push's notifications and listens for
//! the pushes a running app acts on (`sync`, `key`, a new token). Showing a `notify` push needs
//! neither: the Kotlin half opens it and shows it by itself, also with no app running, and a tap
//! comes back through the notification plugin as the kind `push`
//! (`proactive/notifier_android.rs`, [`opened`]).
use super::commands::push::PhonePush;
use super::push::{self, ChannelWords, Enabled, Phone, Wake};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicI64, Ordering},
    OnceLock,
};
use tauri::{
    ipc::{Channel as IpcChannel, InvokeResponseBody},
    plugin::{Builder, PluginHandle, TauriPlugin},
    AppHandle, Emitter, Manager, Wry,
};

/// The Kotlin class: the `:push` module's package.
const PLUGIN_IDENTIFIER: &str = "io.github.eflat4617.ohmyrhythm.push";
const PLUGIN_CLASS: &str = "PushPlugin";
/// The Kotlin half's event for a push a running app acts on.
const EVENT: &str = "push";
/// What the page hears when a push's notification was tapped: its target.
pub(crate) const OPENED_EVENT: &str = "device-sync://push-opened";

const UNAVAILABLE: &str = "휴대폰 앱이 서버 알림을 준비하지 못했습니다. 앱을 다시 열어 주세요.";
const NO_TOKEN: &str = "Firebase에서 이 휴대폰의 알림 토큰을 받지 못했습니다. 인터넷 연결을 확인한 뒤 다시 시도해 주세요.";
const NO_KEYS: &str = "휴대폰에 서버 알림 열쇠를 저장하지 못했습니다. 다시 시도해 주세요.";

static PUSH: OnceLock<PluginHandle<Wry>> = OnceLock::new();

/// The plugin that registers the Kotlin class, gives it the words of push's notifications and
/// listens for what a running app acts on. Added before the app's setup, like the bridge.
pub(crate) fn plugin(channels: Vec<ChannelWords>) -> TauriPlugin<Wry> {
    Builder::new("rhythm-push")
        .setup(move |app, api| {
            // A build without the :push module has no class: push is then not available.
            let Ok(handle) = api.register_android_plugin(PLUGIN_IDENTIFIER, PLUGIN_CLASS) else {
                return Ok(());
            };
            let words = push::words(&channels).to_string();
            if let Err(error) =
                handle.run_mobile_plugin::<Value>("configure", json!({ "words": words }))
            {
                eprintln!("서버 알림의 문구를 넘기지 못했습니다: {error}");
            }
            let app = app.clone();
            let listener: IpcChannel = IpcChannel::new(move |body| {
                if let InvokeResponseBody::Json(payload) = body {
                    if let Some(wake) = wake_of(&payload) {
                        woke(&app, wake);
                    }
                }
                Ok(())
            });
            if let Err(error) = handle.run_mobile_plugin::<Value>(
                "registerListener",
                json!({ "event": EVENT, "handler": listener }),
            ) {
                eprintln!("서버 알림을 받을 수 없습니다: {error}");
            }
            let _ = PUSH.set(handle);
            Ok(())
        })
        .build()
}

/// The event's `{"kind": …}`.
fn wake_of(payload: &str) -> Option<Wake> {
    let payload: Value = serde_json::from_str(payload).ok()?;
    Wake::of(payload.get("kind")?.as_str()?)
}

/// A push a running app acts on: `sync` and `key` wake the sync runner (its round sends the
/// account key when the server's core needs it); a new token registers again.
fn woke(app: &AppHandle, wake: Wake) {
    let Some(state) = app.try_state::<crate::AppState>() else {
        return;
    };
    match wake {
        Wake::Sync | Wake::Key => state.device_sync.wake(),
        Wake::Token => token_changed(app),
    }
}

/// Firebase gave a new token while the app runs: register it now.
fn token_changed(app: &AppHandle) {
    spawn_refresh(app, true);
}

/// The last refresh's start, Unix ms: coming to the front refreshes at most every
/// [`REFRESH_EVERY_MS`].
static LAST_REFRESH: AtomicI64 = AtomicI64::new(0);
const REFRESH_EVERY_MS: i64 = 15 * 60 * 1000;

/// Keeps the registration current in the background (`commands::push::refresh`): at the
/// app's start, after a new token, after a save of the notification settings, and when it comes
/// to the front. Nothing is asked while push is off.
fn spawn_refresh(app: &AppHandle, now: bool) {
    let started = chrono::Utc::now().timestamp_millis();
    let last = LAST_REFRESH.load(Ordering::Relaxed);
    if !now && started - last < REFRESH_EVERY_MS {
        return;
    }
    LAST_REFRESH.store(started, Ordering::Relaxed);
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let Some(state) = app.try_state::<crate::AppState>() else {
            return;
        };
        if let Err(error) = super::commands::push::refresh(&state.device_sync, &AndroidPhone).await
        {
            eprintln!("서버 알림 등록을 맞추지 못했습니다: {}", error.message);
        }
    });
}

/// The app's state exists (its start).
pub(crate) fn ready(app: &AppHandle) {
    if PUSH.get().is_some() {
        spawn_refresh(app, true);
    }
}

/// 설정 › 알림·백그라운드 saved the notification settings (their switches, the sensitivity or the
/// quiet hours): the server hears of them now rather than at the next start or return.
pub(crate) fn settings_changed(app: &AppHandle) {
    if PUSH.get().is_some() {
        spawn_refresh(app, true);
    }
}

/// The app came to the front.
pub(crate) fn resumed(app: &AppHandle) {
    if PUSH.get().is_some() {
        spawn_refresh(app, false);
    }
}

/// 로그아웃 (이 기기 연결 끊기) left the account: this phone's token and keys go too; the server
/// already dropped the revoked device's registration.
pub(crate) async fn logged_out() {
    if matches!(phone().await, Some(state) if state.enabled) {
        if let Err(error) = disable().await {
            eprintln!("서버 알림을 끄지 못했습니다: {error}");
        }
    }
}

/// The Kotlin half as the commands use it.
pub(crate) struct AndroidPhone;

impl PhonePush for AndroidPhone {
    async fn phone(&self) -> Option<Phone> {
        phone().await
    }
    async fn enable(&self, device: &str) -> Result<Enabled, String> {
        enable(device).await
    }
    async fn disable(&self) -> Result<bool, String> {
        disable().await
    }
}

/// A tap on a push's notification: the app is in front; the page hears the push's target.
pub(crate) fn opened(app: &AppHandle, target: &str) {
    // Kept until the page takes it: a tap that started the app comes before the page listens.
    super::push_opened::OPENED.tapped(target);
    if let Err(error) = app.emit(OPENED_EVENT, target) {
        eprintln!("서버 알림 누르기: {error}");
    }
}

/// The Kotlin side's answer, or its refusal's code; `None` without the plugin.
async fn call<T: DeserializeOwned>(command: &str, payload: Value) -> Result<T, Option<String>> {
    let handle = PUSH.get().ok_or(None)?;
    handle
        .run_mobile_plugin_async::<T>(command, payload)
        .await
        .map_err(|error| match error {
            tauri::plugin::mobile::PluginInvokeError::InvokeRejected(response) => response.code,
            other => {
                eprintln!("서버 알림({command}): {other}");
                None
            }
        })
}

/// What the build and the phone allow and what this device keeps; `None` in a build without
/// push.
pub(crate) async fn phone() -> Option<Phone> {
    PUSH.get()?;
    call::<Phone>("state", Value::Null).await.ok()
}

/// Firebase's token and a new push key for this device's server-side id, once the person
/// turned push on (or to register again).
pub(crate) async fn enable(device: &str) -> Result<Enabled, String> {
    call::<Enabled>("enable", json!({ "device": device }))
        .await
        .map_err(|code| {
            match code.as_deref() {
                None => push::NOT_IN_BUILD,
                Some("configured") => push::NOT_CONFIGURED,
                Some("play_services") => push::NO_PLAY_SERVICES,
                Some("token") => NO_TOKEN,
                Some("keys") => NO_KEYS,
                Some(_) => UNAVAILABLE,
            }
            .to_owned()
        })
}

/// Push turned off: the keys and the choice go, and Firebase deletes the token (`true` when it
/// could).
pub(crate) async fn disable() -> Result<bool, String> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Disabled {
        token_deleted: bool,
    }
    if PUSH.get().is_none() {
        return Ok(false);
    }
    call::<Disabled>("disable", Value::Null)
        .await
        .map(|answer| answer.token_deleted)
        .map_err(|_| UNAVAILABLE.to_owned())
}
