//! The Rhythm app. It is a library so that Android can load it as a shared
//! library (Tauri mobile); the desktop binary (`main.rs`) only calls [`run`].
// Linux and Android lack some of the native senders macOS and Windows have,
// so their shared helpers are unused there. macOS and Windows keep the full
// lint set.
#![cfg_attr(
    not(any(target_os = "macos", windows)),
    allow(dead_code, unused_variables, clippy::never_loop)
)]
// Without `app` this is the core a server runs (PHASE8-PLAN §2.1): no Tauri,
// no windows, no commands. Servers are Linux; the other platforms' native
// paths assume the app.
#[cfg(all(not(feature = "app"), not(target_os = "linux")))]
compile_error!("A headless build (no `app` feature) is for Linux servers only.");
mod archive;
mod assistant;
// 백그라운드 계속 실행 on the phone (PHASE6-PLAN §2.4, B33); the desktop has its tray.
mod background;
#[cfg(target_os = "android")]
mod background_android;
mod backup;
mod calendar_export;
mod campus;
#[cfg(feature = "app")]
mod commands;
mod core;
// The Android credential store. Its reading of the store's answers is tested on
// the Linux host against keyring-core's mock store.
#[cfg(any(target_os = "android", all(test, target_os = "linux")))]
mod credential_store_android;
// Secret Service, where Linux keeps logins and keys (DECISIONS D78).
#[cfg(target_os = "linux")]
mod credential_store_linux;
mod device_sync;
mod extensions;
mod feed;
mod host;
// Files in and out of the phone app through the document picker; the desktop
// keeps its file dialogs (PHASE6-PLAN §2.6).
mod files;
#[cfg(target_os = "android")]
mod files_android;
#[cfg(feature = "headless")]
pub mod headless;
mod intelligence;
mod notification_permission;
pub(crate) mod operation_gate;
#[cfg(feature = "app")]
mod personalization;
mod planner;
mod platform_support;
mod proactive;
mod runtime;
// The slot a server's core keeps its secrets in (headless only).
#[cfg(any(test, feature = "headless"))]
mod secrets;
mod state;
mod storage;
mod studium;
#[cfg(feature = "app")]
mod updater;
pub(crate) use state::Core;
#[cfg(feature = "app")]
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};
pub(crate) use storage::storage_error;
#[cfg(feature = "app")]
use storage::{proactive::ProactiveSettings, Store};
#[cfg(feature = "app")]
use tauri::Manager;

/// The app's state: the windowless [`Core`] and what only the app has.
#[cfg(feature = "app")]
pub(crate) struct AppState {
    _instance_lock: core::DataDirLock,
    core: Arc<Core>,
    lifecycle: Arc<dyn core::lifecycle::LifecyclePreferences>,
    tray_available: bool,
    launch_at_login: Mutex<()>,
    pub(crate) studium_notifications: Arc<studium::notification::Notifications>,
    pub(crate) studium_views: Arc<studium::views::Views>,
    pub(crate) restore_outcome: Option<backup::RestoreOutcome>,
}

#[cfg(feature = "app")]
impl std::ops::Deref for AppState {
    type Target = Core;

    fn deref(&self) -> &Core {
        &self.core
    }
}

#[cfg(feature = "app")]
pub(crate) struct AppMaintenanceGuard {
    _gate: operation_gate::MaintenanceGuard,
    assistant_runs: Arc<assistant::Runs>,
    device_sync: Arc<device_sync::DeviceSync>,
    proactive: Arc<proactive::Scheduler>,
    studium_notifications: Arc<studium::notification::Notifications>,
    studium_views: Arc<studium::views::Views>,
    classifier_guard: Option<intelligence::classification::PauseGuard>,
}

#[cfg(feature = "app")]
impl AppMaintenanceGuard {
    /// Keeps maintenance closed and work stopped for the rest of the process.
    /// `RunEvent::Exit` stops the classifier by taking its batch guard, so an
    /// exit requested while this guard is held must release that guard first,
    /// or the main thread blocks forever and the window stops responding.
    pub(crate) fn hold_until_exit(mut self) {
        if let Some(classifier_guard) = self.classifier_guard.take() {
            classifier_guard.release_for_exit();
        }
        std::mem::forget(self);
    }
}

#[cfg(feature = "app")]
impl Drop for AppMaintenanceGuard {
    fn drop(&mut self) {
        drop(self.classifier_guard.take());
        self.assistant_runs.reopen();
        self.device_sync.reopen();
        if let Err(error) = self.proactive.start() {
            eprintln!("Proactive: 유지보수 후 스케줄러를 다시 시작하지 못했습니다: {error}");
        }
        if let Err(error) = self.studium_notifications.start() {
            eprintln!("Studium: 유지보수 후 알림 수신을 다시 시작하지 못했습니다: {error}");
        }
        if let Err(error) = self.studium_views.start() {
            eprintln!("Studium: 표시 재개 실패: {error}");
        }
    }
}

#[cfg(feature = "app")]
struct MaintenancePreparation {
    reservation: Option<operation_gate::MaintenanceReservation>,
    assistant_runs: Arc<assistant::Runs>,
    device_sync: Arc<device_sync::DeviceSync>,
    proactive: Arc<proactive::Scheduler>,
    studium_notifications: Arc<studium::notification::Notifications>,
    studium_views: Arc<studium::views::Views>,
    armed: bool,
}

#[cfg(feature = "app")]
impl Drop for MaintenancePreparation {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.assistant_runs.reopen();
        self.device_sync.reopen();
        let proactive = self.proactive.clone();
        let studium_notifications = self.studium_notifications.clone();
        let studium_views = self.studium_views.clone();
        tauri::async_runtime::spawn(async move {
            proactive.resume_after_quiesce().await;
            studium_notifications.resume_after_quiesce().await;
            studium_views.resume_after_quiesce().await;
        });
    }
}

#[cfg(feature = "app")]
impl AppState {
    pub(crate) async fn exclusive_maintenance(&self) -> Result<AppMaintenanceGuard, String> {
        let (reservation, studium_completion) = studium::commands::reserve_maintenance(
            &self.operation_gate,
            &self.store,
            &self.studium,
        )?;
        let mut preparation = MaintenancePreparation {
            reservation: Some(reservation),
            assistant_runs: self.assistant.runs().clone(),
            device_sync: self.device_sync.clone(),
            proactive: self.proactive.clone(),
            studium_notifications: self.studium_notifications.clone(),
            studium_views: self.studium_views.clone(),
            armed: true,
        };
        self.archive.cancel();
        self.archive.bodies.cancel();
        self.feed.cancel();
        // A 학사 일정 or 식단 받기 holds its lease until it ends (the automatic
        // one the scheduler's wake lease); it registers under the store lock
        // after checking the gate, which is closed by now.
        {
            let _store = self.store.lock();
            self.registry.campus().cancel();
            // A person's Cybercampus read registers the same way.
            self.archive.cybercampus.session.reads.cancel();
        }
        // An AI call holds its admission lease until it ends; stop every run,
        // and any a command admitted just before the gate closed would start.
        self.assistant.runs().close(assistant::AbortCause::Shutdown);
        // A sync round holds its admission lease until it ends; it stops at
        // its next request (a dropped round leaves the data as it was).
        self.device_sync.close();
        self.models.cancel();
        // A command admitted before the reservation may start a download
        // under the AI gate; cancel again once it has released the gate.
        let ai_gate = self.ai_gate.lock().await;
        self.models.cancel();
        drop(ai_gate);
        self.proactive.quiesce().await;
        self.studium_notifications.quiesce().await;
        self.studium_views.quiesce().await;
        self.archive.wait().await;
        self.archive.bodies.wait().await;
        self.feed.wait().await;
        if let Some(completion) = studium_completion {
            completion.wait().await;
        }
        self.models.wait().await;
        let gate = preparation
            .reservation
            .take()
            .expect("maintenance reservation remains until exclusive acquisition")
            .acquire()
            .await?;
        preparation.armed = false;
        // A classification batch writes SQLite; exclude it from backup/restore
        // snapshots and wait for one already in flight before returning.
        let classifier_guard = self.classifier.quiesce().await;
        Ok(AppMaintenanceGuard {
            _gate: gate,
            assistant_runs: self.assistant.runs().clone(),
            device_sync: self.device_sync.clone(),
            proactive: self.proactive.clone(),
            studium_notifications: self.studium_notifications.clone(),
            studium_views: self.studium_views.clone(),
            classifier_guard: Some(classifier_guard),
        })
    }
}

/// Reads lifecycle preferences directly from persisted settings. Reading on
/// demand avoids a cache that could go stale when another command saves the
/// full proactive settings object.
#[cfg(feature = "app")]
struct StoredLifecycle(Arc<Mutex<Store>>);

#[cfg(feature = "app")]
impl StoredLifecycle {
    fn settings(&self) -> Option<ProactiveSettings> {
        match self
            .0
            .lock()
            .map_err(|_| "저장소에 접근할 수 없습니다.".to_string())
            .and_then(|store| store.proactive_effective_settings().map_err(storage_error))
        {
            Ok(settings) => Some(settings),
            Err(error) => {
                eprintln!("Lifecycle: 백그라운드 설정을 읽지 못해 기본 동작을 사용합니다: {error}");
                None
            }
        }
    }
}

#[cfg(feature = "app")]
impl core::lifecycle::LifecyclePreferences for StoredLifecycle {
    fn close_to_background(&self) -> bool {
        self.settings()
            .is_some_and(|settings| settings.close_to_background)
    }

    fn start_hidden(&self) -> bool {
        self.settings()
            .is_some_and(|settings| settings.start_hidden)
    }
}

#[cfg(windows)]
#[derive(Default)]
struct NotificationLaunchQueue {
    ready: bool,
    pending: std::collections::VecDeque<String>,
}

#[cfg(windows)]
impl NotificationLaunchQueue {
    fn offer(&mut self, uri: String) -> Result<Option<String>, ()> {
        if self.ready {
            return Ok(Some(uri));
        }
        if self.pending.len() >= 64 {
            return Err(());
        }
        self.pending.push_back(uri);
        Ok(None)
    }

    fn mark_ready(&mut self) -> Vec<String> {
        self.ready = true;
        self.pending.drain(..).collect()
    }
}

#[cfg(windows)]
static NOTIFICATION_LAUNCHES: std::sync::OnceLock<Mutex<NotificationLaunchQueue>> =
    std::sync::OnceLock::new();

#[cfg(windows)]
fn notification_launches() -> &'static Mutex<NotificationLaunchQueue> {
    NOTIFICATION_LAUNCHES.get_or_init(|| Mutex::new(NotificationLaunchQueue::default()))
}

#[cfg(windows)]
fn spawn_notification_activation(app: &tauri::AppHandle, uri: String) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Some(state) = app.try_state::<AppState>() {
            let result = if studium::notification::token_from_uri(&uri).is_some() {
                state
                    .studium_notifications
                    .handle_windows_activation(&uri)
                    .await
            } else if uri.starts_with(proactive::reminder_prefix()) {
                state.proactive.handle_windows_reminder(&uri).await
            } else {
                state.proactive.handle_windows_activation(&uri).await
            };
            if let Err(error) = result {
                eprintln!("알림을 열지 못했습니다: {error}");
            }
        } else {
            eprintln!("알림을 처리할 앱 상태를 사용할 수 없습니다.");
        }
    });
}

#[cfg(feature = "app")]
fn dispatch_notification_arguments(app: &tauri::AppHandle, arguments: &[String]) -> bool {
    #[cfg(windows)]
    if let Some(uri) = {
        let identity = core::windows_identity::current();
        arguments.iter().find(|value| {
            value.starts_with(identity.notification_prefix.as_str())
                || value.starts_with(identity.studium_prefix.as_str())
                || value.starts_with(identity.reminder_prefix.as_str())
        })
    } {
        if proactive::windows_notification::token_from_uri(uri).is_none()
            && studium::notification::token_from_uri(uri).is_none()
            && proactive::reminder_token_from_uri(uri).is_none()
        {
            eprintln!("올바르지 않은 알림 연결을 거부했습니다.");
            return true;
        }
        // Readiness and enqueue are guarded together, preventing a notification
        // arriving at the end of setup from falling between the two paths.
        let action = notification_launches()
            .lock()
            .map(|mut queue| queue.offer(uri.clone()));
        match action {
            Ok(Ok(Some(uri))) => spawn_notification_activation(app, uri),
            Ok(Ok(None)) => {}
            _ => eprintln!("대기 중인 알림이 너무 많거나 상태를 확인할 수 없습니다."),
        }
        return true;
    }
    let _ = (app, arguments);
    false
}

#[cfg(windows)]
fn notification_launches_ready(app: &tauri::AppHandle) {
    let pending = match notification_launches().lock() {
        Ok(mut queue) => queue.mark_ready(),
        Err(_) => {
            eprintln!("대기 중인 알림을 확인할 수 없습니다.");
            return;
        }
    };
    // Before the WebView listener exists, the existing snapshot carries one
    // activation. Preserve the user's latest queued selection and leave older
    // tokens unconsumed; no lock crosses dispatch or an async boundary.
    if let Some(uri) = pending.into_iter().last() {
        spawn_notification_activation(app, uri);
    }
}

#[cfg(all(test, windows))]
mod notification_launch_queue_tests {
    use super::NotificationLaunchQueue;
    #[test]
    fn bounded_queue_drains_once_and_later_clicks_dispatch_immediately() {
        let mut queue = NotificationLaunchQueue::default();
        for i in 0..64 {
            assert_eq!(queue.offer(i.to_string()), Ok(None));
        }
        assert_eq!(queue.offer("overflow".into()), Err(()));
        let pending = queue.mark_ready();
        assert_eq!(pending, (0..64).map(|i| i.to_string()).collect::<Vec<_>>());
        assert!(queue.mark_ready().is_empty());
        assert_eq!(queue.offer("later".into()), Ok(Some("later".into())));
    }
}

/// Appended to a failed restore recovery error in its dialog.
#[cfg(feature = "app")]
const RESTORE_FAILED_NOTE: &str =
    "\n\n기존 파일은 보존했습니다. 오류 원인을 확인한 뒤 다시 실행해 주세요.";

/// Routes SIGTERM, SIGINT and SIGHUP (`kill`, Ctrl-C, logout) through the
/// normal exit, so `RunEvent::Exit` stops jobs and reaps the embedding server
/// (#273). SIGKILL and crashes are left to `intelligence::stop_orphan` at the
/// next launch.
#[cfg(all(unix, feature = "app"))]
async fn quit_on_signal(app: tauri::AppHandle) {
    use tokio::signal::unix::{signal, SignalKind};
    let (Ok(mut term), Ok(mut interrupt), Ok(mut hangup)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
        signal(SignalKind::hangup()),
    ) else {
        eprintln!("종료 신호 처리를 설정하지 못했습니다.");
        return;
    };
    tokio::select! {
        _ = term.recv() => {}
        _ = interrupt.recv() => {}
        _ = hangup.recv() => {}
    }
    app.exit(0);
}

/// Starts the app: the desktop binary's `main` and Android's entry point.
#[cfg(feature = "app")]
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let context = tauri::generate_context!();
    #[cfg(windows)]
    {
        core::windows_identity::init(
            &context.config().identifier,
            context.config().product_name.as_deref(),
        );
        if let Err(error) = proactive::windows_notification::initialize_process_identity() {
            eprintln!("Windows 알림 프로세스 식별자를 설정하지 못했습니다: {error}");
        }
    }
    let builder = tauri::Builder::default();
    // The single-instance check runs before windows, the data lock and every
    // store/worker initialization. A second process exits in plugin setup.
    // Android runs one activity (`singleTask`) in one process instead.
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_single_instance::init(
        |app, arguments, _cwd| {
            if dispatch_notification_arguments(app, &arguments) {
                return;
            }
            core::lifecycle::handle_second_instance(
                app,
                core::lifecycle::LaunchMode::from_args(arguments),
            );
        },
    ));
    let mut builder = builder.plugin(tauri_plugin_dialog::init());
    // Android's OS notifications (PHASE6-PLAN §2.4): registered before the
    // window, so a tap that starts the app reaches its listener.
    #[cfg(target_os = "android")]
    {
        builder = builder.plugin(proactive::android_plugin());
        // The document picker and the attachment viewer (PHASE6-PLAN §2.6).
        builder = builder.plugin(files_android::plugin());
        // Server push's Kotlin half, in an APK built with it (PHASE8-PLAN §2.6).
        builder = builder.plugin(device_sync::push_android::plugin(
            proactive::android_channel_words(),
        ));
    }
    // Windows registers login startup directly in the per-user Run key
    // (`core::windows_autostart`); macOS keeps the LaunchAgent plugin. Both
    // name the entry after the bundle identifier, so a validation build never
    // writes or deletes the installed app's login registration. Linux writes
    // its XDG autostart entry itself (`core::autostart_linux`).
    #[cfg(target_os = "macos")]
    {
        builder = builder.plugin(
            tauri_plugin_autostart::Builder::new()
                .app_name(core::lifecycle::autostart_name(
                    &context.config().identifier,
                ))
                .arg(core::lifecycle::AUTOSTART_ARG)
                .build(),
        );
    }
    // Linux never updates in the app (DECISIONS D82), key or not.
    if let Some(key) = option_env!("RHYTHM_UPDATER_PUBKEY")
        .filter(|key| updater::IN_APP_UPDATES && !key.trim().is_empty())
    {
        builder = builder.plugin(tauri_plugin_updater::Builder::new().pubkey(key).build());
    }
    let app = builder
        .setup(|app| {
            core::install_menu(app.handle())?;
            // Windows keeps the archive and model weights in the non-roaming
            // profile; on macOS both resolve to Application Support.
            #[cfg(windows)]
            let default_root = app.path().app_local_data_dir()?;
            #[cfg(not(windows))]
            let default_root = app.path().app_data_dir()?;
            let data_root = if app.config().identifier.ends_with(".validation") {
                std::env::var_os("RHYTHM_VALIDATION_DATA_DIR")
                    .map(PathBuf::from)
                    .filter(|path| path.is_absolute())
                    .unwrap_or(default_root)
            } else {
                default_root
            };
            let instance_lock = match core::lock_data_dir(&data_root) {
                Ok(lock) => lock,
                Err(error) => {
                    // Tauri panics for an Err returned from setup. An already-owned
                    // data directory is an ordinary rejected launch, not a crash.
                    eprintln!("{error}");
                    app.handle().exit(1);
                    return Ok(());
                }
            };
            let restore_outcome = match backup::recover_pending_restore(&data_root) {
                Ok(outcome) => outcome,
                Err(error) => {
                    // The journal and every previous file stay in place, so a later
                    // launch retries. Explain instead of panicking out of setup.
                    use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
                    let handle = app.handle().clone();
                    app.dialog()
                        .message(format!("{error}{RESTORE_FAILED_NOTE}"))
                        .title("백업 복원을 마무리하지 못했습니다")
                        .kind(MessageDialogKind::Error)
                        .show(move |_| handle.exit(1));
                    return Ok(());
                }
            };
            backup::remove_stale_backup_snapshots(&data_root);
            let store =
                Store::open(&data_root.join("rhythm.sqlite3")).map_err(std::io::Error::other)?;
            store
                .catalog(&archive::definitions())
                .map_err(std::io::Error::other)?;
            // A phone shows no app folder: what a restore replaced goes a week
            // after it, once the store has opened (`backup/previous.rs`).
            #[cfg(target_os = "android")]
            backup::remove_expired_previous_data(data_root.clone());
            // A restored backup from before device sync had no table to keep
            // this device's sync identity in (`backup::keep_device_sync`).
            if let Some(kept) = restore_outcome
                .as_ref()
                .and_then(|outcome| outcome.device_sync.as_ref())
            {
                if let Err(error) = store.device_sync_restored(kept) {
                    // Sync stays off: nothing is sent, and the person logs in again.
                    eprintln!(
                        "Device sync: 복원 뒤 기기 동기화 설정을 되살리지 못했습니다: {error}"
                    );
                }
            }
            let store = Arc::new(Mutex::new(store));
            let tray_available = match core::lifecycle::install_tray(app.handle()) {
                Ok(()) => true,
                Err(error) => {
                    // Close-to-background stays unavailable rather than hiding the
                    // only window with no way to restore it.
                    eprintln!("Lifecycle: 시스템 트레이를 만들지 못했습니다: {error}");
                    false
                }
            };
            let lifecycle: Arc<dyn core::lifecycle::LifecyclePreferences> =
                Arc::new(StoredLifecycle(store.clone()));
            let launch = core::lifecycle::LaunchMode::current();
            // A hidden login launch requires the tray as its restore path.
            // Without it reveal the window without taking focus; manual
            // `--hidden` launches retain their explicit behavior.
            let tray_usable = core::lifecycle::tray_usable_at_launch(
                tray_available,
                launch.autostart && lifecycle.start_hidden(),
            );
            if !launch.start_hidden(lifecycle.start_hidden(), tray_usable) {
                if launch.autostart {
                    core::lifecycle::reveal_main_window(app.handle())?;
                } else {
                    core::lifecycle::show_main_window(app.handle())?;
                }
            }
            // Bundled llama.cpp builds.
            let llama = app
                .path()
                .resource_dir()
                .map_err(std::io::Error::other)?
                .join("llama");
            #[cfg(target_os = "linux")]
            let llama = intelligence::runtime_linux::bundle(llama);
            let core = Arc::new(
                Core::new(state::Parts {
                    store,
                    data_root,
                    // The windows the core's loops reach.
                    host: host::AppHost::shared(app.handle()),
                    llama,
                    vaults: state::Vaults::native(),
                    sync_events: Box::new(device_sync::commands::AppEvents(app.handle().clone())),
                })
                .map_err(std::io::Error::other)?,
            );
            let studium_notifications = studium::notification::Notifications::new(
                core.store.clone(),
                Arc::downgrade(&core.studium),
                core.operation_gate.clone(),
                host::AppHost::shared(app.handle()),
            );
            core.studium.attach_notifications(&studium_notifications);
            let studium_views = studium::views::Views::new(
                core.store.clone(),
                Arc::downgrade(&core.studium),
                core.operation_gate.clone(),
                app.handle().clone(),
            );
            core.studium.attach_views(&studium_views);
            app.manage(updater::State::default());
            app.manage(AppState {
                launch_at_login: Mutex::new(()),
                _instance_lock: instance_lock,
                core: core.clone(),
                lifecycle,
                tray_available,
                studium_notifications: studium_notifications.clone(),
                studium_views: studium_views.clone(),
                restore_outcome,
            });
            if let Err(error) = studium_notifications.start() {
                eprintln!("Studium: 알림 수신을 시작하지 못했습니다: {error}");
            }
            if let Err(error) = studium_views.start() {
                eprintln!("Studium: 표시 수신 시작 실패: {error}");
            }
            dispatch_notification_arguments(
                app.handle(),
                &std::env::args_os()
                    .map(|arg| arg.to_string_lossy().into_owned())
                    .collect::<Vec<_>>(),
            );
            #[cfg(windows)]
            notification_launches_ready(app.handle());
            // Taps that started the app, and the first scheduling pass.
            #[cfg(target_os = "android")]
            proactive::android_ready(app.handle());
            // Server push's registration, kept current while push is on.
            #[cfg(target_os = "android")]
            device_sync::push_android::ready(app.handle());
            // The desktop's notification server (DECISIONS D79), reached on
            // first use; clicks need the app's state above.
            #[cfg(target_os = "linux")]
            proactive::linux_init(app.handle());
            tauri::async_runtime::spawn(updater::run_auto_check(
                app.handle().clone(),
                core.maintenance_shutdown.clone(),
            ));
            core.start();
            #[cfg(unix)]
            tauri::async_runtime::spawn(quit_on_signal(app.handle().clone()));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            studium::commands::studium_snapshot,
            studium::commands::studium_status,
            studium::commands::studium_save_preferences,
            studium::commands::studium_set_view_room,
            studium::commands::studium_start,
            studium::commands::studium_cancel,
            studium::commands::studium_save_interval,
            studium::commands::studium_save_favorites,
            studium::commands::studium_save_alert,
            studium::commands::studium_save_focus,
            studium::commands::studium_notification_activation,
            studium::views::studium_open_mini,
            studium::views::studium_close_mini,
            studium::views::studium_mini_status,
            studium::views::studium_mini_set_on_top,
            studium::views::studium_mini_show_main,
            studium::commands::studium_automatic_start,
            studium::commands::studium_automatic_pause,
            backup::backup_create,
            backup::backup_inspect,
            backup::backup_restore,
            backup::backup_cancel,
            backup::backup_restore_outcome,
            backup::backup_restore_support,
            backup::backup_previous_data,
            backup::backup_remove_previous_data,
            files::files_export_target,
            files::files_export,
            files::files_import,
            files::files_view_resource,
            files::files_save_resource,
            background::background_status,
            background::background_set,
            background::android_open_settings,
            platform_support::platform_capabilities,
            updater::updater_configured,
            updater::updater_check,
            updater::updater_install,
            updater::updater_restart,
            updater::updater_auto_check,
            updater::updater_set_auto_check,
            personalization::personalization_get,
            personalization::personalization_save_profile,
            personalization::personalization_save_interest,
            personalization::personalization_remove_interest,
            personalization::personalization_set_learning,
            personalization::personalization_reset,
            personalization::personalization_get_feedback,
            personalization::personalization_set_feedback,
            personalization::personalization_recommendations,
            notification_permission::notification_authorization,
            notification_permission::notification_request_permission,
            notification_permission::notification_schedule_status,
            commands::get_snapshot,
            commands::save_settings,
            commands::complete_onboarding,
            commands::lifecycle_status,
            commands::lifecycle_set_close_to_background,
            commands::lifecycle_set_start_hidden,
            commands::lifecycle_set_launch_at_login,
            proactive::proactive_snapshot,
            proactive::proactive_save,
            proactive::proactive_history,
            proactive::proactive_clear_history,
            commands::set_extension,
            commands::calendar_todos,
            commands::calendar_notice_dates,
            commands::calendar_set_all_deadlines,
            commands::notice_dates,
            commands::calendar_create_todo,
            commands::calendar_update_todo,
            commands::calendar_set_todo_done,
            commands::calendar_delete_todo,
            calendar_export::calendar_export,
            proactive::calendar_reminder_activation,
            proactive::planner_block_reminder_activation,
            proactive::planner_replan_alert_activation,
            proactive::planner_overload_alert_activation,
            planner::commands::planner_list_tasks,
            planner::commands::planner_list_open_tasks,
            planner::commands::planner_create_task,
            planner::commands::planner_update_task,
            planner::commands::planner_complete_task,
            planner::commands::planner_delete_task,
            planner::commands::planner_get_availability,
            planner::commands::planner_put_availability,
            planner::commands::planner_list_projects,
            planner::commands::planner_create_project,
            planner::commands::planner_update_project,
            planner::commands::planner_list_commitments,
            planner::commands::planner_create_commitment,
            planner::commands::planner_update_commitment,
            planner::commands::planner_delete_commitment,
            planner::commands::planner_list_block_conflicts,
            planner::commands::planner_list_terms,
            planner::commands::planner_create_term,
            planner::commands::planner_update_term,
            planner::commands::planner_delete_term,
            planner::commands::planner_get_timetable,
            planner::commands::planner_put_timetable,
            planner::commands::planner_list_term_commitments,
            planner::commands::planner_get_semester_settings,
            planner::commands::planner_save_semester_settings,
            planner::commands::planner_prepare_exam_reviews,
            planner::commands::planner_term_overview,
            planner::commands::planner_list_notes,
            planner::commands::planner_get_note,
            planner::commands::planner_create_note,
            planner::commands::planner_update_note,
            planner::commands::planner_delete_note,
            planner::commands::planner_add_note_link,
            planner::commands::planner_remove_note_link,
            planner::commands::planner_list_note_ai_usage,
            planner::commands::planner_promote_task_description,
            planner::commands::planner_save_template,
            planner::commands::planner_rename_template,
            planner::commands::planner_delete_template,
            planner::commands::planner_get_estimation_profile,
            planner::commands::planner_update_estimation_feedback,
            planner::commands::planner_reset_estimation,
            planner::commands::planner_set_task_estimate,
            planner::commands::planner_start_intake,
            planner::commands::planner_get_intake,
            planner::commands::planner_answer_intake,
            planner::commands::planner_cancel_intake,
            planner::commands::planner_get_draft,
            planner::commands::planner_update_draft,
            planner::commands::planner_approve_draft,
            planner::commands::planner_list_goals,
            planner::commands::planner_confirm_intake_type,
            planner::commands::planner_pause_intake,
            planner::commands::planner_resume_intake,
            planner::commands::planner_manual_intake,
            planner::commands::planner_list_templates,
            planner::commands::planner_get_template,
            planner::commands::planner_create_plan,
            planner::commands::planner_get_plan,
            planner::commands::planner_regenerate_plan,
            planner::commands::planner_preview_candidate,
            planner::commands::planner_approve_candidate,
            planner::commands::planner_list_blocks,
            planner::commands::planner_set_block_lock,
            planner::commands::planner_today,
            planner::commands::planner_shrink_today,
            planner::commands::planner_reschedule_today,
            planner::commands::planner_approve_today_proposal,
            planner::commands::planner_list_replan_proposals,
            planner::commands::planner_get_replan_proposal,
            planner::commands::planner_request_replan_proposal,
            planner::commands::planner_approve_replan_proposal,
            planner::commands::planner_reject_replan_proposal,
            planner::commands::planner_start_session,
            planner::commands::planner_pause_session,
            planner::commands::planner_resume_session,
            planner::commands::planner_complete_session,
            planner::commands::planner_review_session,
            planner::commands::planner_active_session,
            planner::commands::planner_parse_tasks,
            planner::commands::planner_parse_commitments,
            planner::commands::planner_read_notice,
            planner::commands::planner_cancel_parse,
            assistant::commands::assistant_status,
            assistant::commands::assistant_spend,
            assistant::commands::assistant_save_settings,
            assistant::commands::assistant_save_key,
            assistant::commands::assistant_forget_key,
            assistant::commands::assistant_set_consent,
            assistant::commands::assistant_save_budget,
            assistant::commands::assistant_save_notice_requirements,
            assistant::chatgpt::commands::assistant_chatgpt_connect,
            assistant::chatgpt::commands::assistant_chatgpt_cancel,
            assistant::chatgpt::commands::assistant_chatgpt_disconnect,
            assistant::chatgpt::commands::assistant_chatgpt_models,
            assistant::chatgpt::commands::assistant_chatgpt_select_model,
            assistant::chatgpt::commands::assistant_save_provider,
            device_sync::commands::device_sync_status,
            device_sync::commands::device_sync_merge,
            device_sync::commands::device_sync_preview,
            device_sync::commands::device_sync_start_from_server,
            device_sync::commands::device_sync_match_server,
            device_sync::commands::device_sync_upload_restored,
            device_sync::commands::device_sync_check,
            device_sync::commands::device_sync_now,
            device_sync::commands::device_sync_pause,
            device_sync::commands::device_sync_conflicts,
            device_sync::commands::device_sync_revert_conflict,
            device_sync::commands::device_sync_devices,
            device_sync::commands::device_sync_revoke_device,
            device_sync::commands::device_sync_disconnect,
            device_sync::commands::account::device_sync_account_login,
            device_sync::commands::account::device_sync_account_redeem,
            device_sync::commands::account::device_sync_account_change_password,
            device_sync::commands::account::device_sync_account_forget_key,
            device_sync::commands::account::device_sync_account_supply_key,
            device_sync::commands::push::device_sync_push_status,
            device_sync::commands::push::device_sync_push_set,
            device_sync::push_opened::device_sync_push_opened,
            device_sync::commands::server_alerts::device_sync_server_checks,
            device_sync::commands::server_alerts::device_sync_server_checks_set,
            intelligence::commands::ai_snapshot,
            intelligence::commands::ai_choose_model_directory,
            intelligence::commands::ai_reset_model_directory,
            intelligence::commands::ai_install,
            intelligence::commands::ai_cancel_download,
            intelligence::commands::ai_remove,
            intelligence::commands::ai_classifications,
            intelligence::commands::ai_classification,
            intelligence::commands::ai_similar_notices,
            intelligence::commands::ai_duplicate_notices,
            intelligence::commands::ai_classification_preferences,
            archive::archive_sources,
            archive::archive_subscribe,
            archive::archive_source_groups,
            archive::archive_set_group,
            archive::archive_summary,
            archive::archive_query,
            archive::archive_ranked_query,
            archive::archive_document,
            archive::archive_fetch_body,
            archive::archive_fetch_resources,
            archive::archive_state,
            archive::archive_trash,
            archive::archive_restore,
            archive::archive_purge,
            archive::archive_start,
            archive::archive_cancel,
            archive::archive_status,
            feed::feed_status,
            feed::feed_sync,
            archive::archive_retry_resource,
            archive::archive_resource_image,
            archive::archive_reveal_resource,
            archive::archive_open_original,
            archive::cybercampus::cybercampus_status,
            archive::cybercampus::cybercampus_save_login,
            archive::cybercampus::cybercampus_forget_login,
            archive::cybercampus::cybercampus_tasks,
            archive::cybercampus::cybercampus_server_status,
            archive::cybercampus::cybercampus_server_hand_over,
            archive::cybercampus::cybercampus_server_take_back,
            archive::cybercampus::cybercampus_server_refresh,
            archive::cybercampus::cybercampus_server_interval,
            archive::cybercampus::reads::cybercampus_read_timetable,
            archive::cybercampus::reads::cybercampus_materials,
            archive::cybercampus::reads::cybercampus_notifications,
            archive::cybercampus::reads::cybercampus_syllabus,
            archive::cybercampus::reads::cybercampus_save_file,
            archive::cybercampus::reads::cybercampus_cancel_read,
            campus::commands::campus_status,
            campus::commands::campus_save_settings,
            campus::commands::campus_events,
            campus::commands::campus_dorm_menu,
            campus::commands::campus_fetch_calendar,
            campus::commands::campus_cancel_fetch,
            campus::commands::campus_cafeteria,
            campus::commands::campus_fetch_cafeteria,
            campus::commands::campus_cancel_cafeteria
        ])
        .build(context)
        .expect("Rhythm을 시작하지 못했습니다. 로컬 저장소와 시스템 환경을 확인해 주세요.");
    app.run(|handle, event| match event {
        tauri::RunEvent::WindowEvent {
            label,
            event: tauri::WindowEvent::CloseRequested { api, .. },
            ..
        } => {
            let Some(state) = handle.try_state::<AppState>() else {
                return;
            };
            let close_to_background = core::lifecycle::tray_usable(state.tray_available)
                && state.lifecycle.close_to_background();
            core::lifecycle::handle_main_close(handle, &label, &api, close_to_background);
        }
        #[cfg(target_os = "macos")]
        tauri::RunEvent::Reopen { .. } => core::lifecycle::handle_reopen(handle),
        // Back in the foreground: the OS's scheduled notifications are read
        // again (PHASE6-PLAN §2.4).
        #[cfg(target_os = "android")]
        tauri::RunEvent::Resumed => {
            proactive::android_resumed(handle);
            device_sync::push_android::resumed(handle);
            if let Some(state) = handle.try_state::<AppState>() {
                state.device_sync.set_front(true);
            }
        }
        // A phone keeps a Rhythm 계정's `GET /v1/events` open only while the
        // app is in front (PHASE8-PLAN §2.2).
        #[cfg(target_os = "android")]
        tauri::RunEvent::WindowEvent {
            event: event @ (tauri::WindowEvent::Suspended | tauri::WindowEvent::Resumed),
            ..
        } => {
            if let Some(state) = handle.try_state::<AppState>() {
                state
                    .device_sync
                    .set_front(matches!(event, tauri::WindowEvent::Resumed));
            }
        }
        tauri::RunEvent::Exit => {
            // Android: the process ends right after this work, never through
            // the C library's exit (`core/exit_android.rs`).
            #[cfg(target_os = "android")]
            let _end = core::exit_android::EndOnDrop;
            let Some(state) = handle.try_state::<AppState>() else {
                return; // A rejected second launch never opened the store or worker.
            };
            state.studium_views.save_exit_geometry();
            // First, so the focus time stops at the moment of quitting.
            planner::commands::pause_focus_at_exit(
                &state.operation_gate,
                &state.store,
                |session| planner::commands::announce_session(handle, session),
            );
            state
                .maintenance_shutdown
                .store(true, std::sync::atomic::Ordering::Release);
            // Serialize cancellation against a start already admitted by the
            // gate but not yet registered. Starts recheck shutdown under Store.
            let studium_completion =
                studium::commands::cancel_at_boundary(&state.store, &state.studium)
                    .ok()
                    .flatten();
            state.registry.stop_all();
            state.device_sync.shutdown();
            state.models.cancel();
            tauri::async_runtime::block_on(async {
                // `stop_all` aborted the AI runs; let them record how they
                // ended (cancelled runs, interrupted sessions) before exit.
                state
                    .assistant
                    .runs()
                    .wait_idle(assistant::runs::CANCEL_SETTLE_WAIT)
                    .await;
                state
                    .device_sync
                    .wait_idle(std::time::Duration::from_secs(5))
                    .await;
                state.studium_views.shutdown().await;
                state.studium_notifications.shutdown().await;
                state.proactive.shutdown().await;
                state.archive.wait().await;
                state.archive.bodies.wait().await;
                state.feed.wait().await;
                if let Some(completion) = studium_completion {
                    completion.wait().await;
                } else {
                    // A poisoned Store prevented capture, but Registry still
                    // signalled cancellation; exit must join that job as well.
                    state.studium.wait().await;
                }
                state.models.wait().await;
                state.classifier.shutdown().await;
            });
        }
        _ => {}
    });
}
