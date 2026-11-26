use super::notification::{self, DeliveryItem};
use crate::host::SharedHost;
use crate::runtime::JoinHandle;
use crate::{
    archive::{
        self,
        sync::{self, Controller},
    },
    operation_gate::AdmissionGate,
    storage::{
        proactive::{
            ProactiveClaim, ProactiveEventKey, ProactiveOutcome, ProactiveSettings, ProactiveTask,
            ProactiveTaskInput, SchedulerOutcome,
        },
        Settings, Store,
    },
};
use std::{
    future::Future,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::sync::{oneshot, watch};

const WAKE_INTERVAL: Duration = Duration::from_secs(15);

pub struct Scheduler {
    store: sync::SharedStore,
    archive: Arc<Controller>,
    feed: Arc<crate::feed::Controller>,
    root: PathBuf,
    app: SharedHost,
    operation_gate: Arc<AdmissionGate>,
    control: Mutex<Control>,
    pending_activation: Arc<Mutex<Option<notification::NotificationActivation>>>,
    /// The day of a clicked todo reminder, for a window that subscribes later.
    pending_reminder: Arc<Mutex<Option<String>>>,
    /// The block of a clicked block reminder, for a window that subscribes later.
    pending_block: Arc<Mutex<Option<String>>>,
    /// The proposal of a clicked 다시 맞추기 alert, for a window that subscribes later.
    pending_replan: Arc<Mutex<Option<String>>>,
    /// The week of a clicked 과부하 주 alert, for a window that subscribes later.
    pending_overload: Arc<Mutex<Option<String>>>,
    accepting_callbacks: Arc<AtomicBool>,
    callback_gate: Arc<Mutex<()>>,
    /// Seat checks' memory, which block reminders read and never drive.
    studium: Arc<crate::studium::controller::Controller>,
    /// 생활 정보's 받기 in flight, which the automatic 식단 받기 registers with.
    campus: Arc<crate::campus::Fetcher>,
    /// The transport the automatic 식단 받기 uses, the app's own.
    network: archive::Client,
    /// The notices of recent Android digests, by their tap token.
    #[cfg(target_os = "android")]
    digests: Arc<Mutex<Digests>>,
    /// Whether this device is a Rhythm 계정's, whose server runs the computed checks (B38).
    device_sync: Arc<crate::device_sync::DeviceSync>,
}

/// Where this device's computed checks run (PHASE8-PLAN §2.1, §2.6; B38), read at every wake.
/// Without a Rhythm 계정 (not logged in) everything runs here as before.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Placement {
    /// The account's server runs 다시 맞추기 detection and the 과부하 주 check: two places
    /// detecting make overlapping proposals. This device shows 서버가 확인합니다.
    pub(super) server_checks: bool,
    /// This phone takes the server's computed alerts as push (서버에서 휴대폰 알림 받기): its own
    /// new 사이버캠퍼스 notice and 다시 맞추기 alerts stay quiet, so none comes twice. Its OS-held
    /// reminders (블록, 할 일) and seat alerts stay.
    pub(super) phone_push: bool,
    /// The account keeps the eClass login on its server, as last heard (B35): the server fetches
    /// 사이버캠퍼스 and announces its new notices. A phone that fetches itself announces its own.
    pub(super) campus_on_server: bool,
    /// The account's server pushes the shared feed's new notices (`serve --feed`, E1), as its
    /// status said at the last round; `None` before the first since the app opened.
    pub(super) feed_on_server: Option<bool>,
}

impl Placement {
    /// This device runs 다시 맞추기 detection.
    pub(super) fn detects(self) -> bool {
        !self.server_checks
    }
    /// This device checks the overloaded week (and announces it): every device but a phone the
    /// account's server pushes to. A Rhythm 계정's device that takes no push (a desktop, a phone
    /// with 서버에서 휴대폰 알림 받기 off) checks under the account's switch, and so hears of the week
    /// the server pushes to phones (PHASE8-PLAN §2.6 "데스크톱"; F2a). No record comes of it: the
    /// check adds none, so the server's and a device's never meet.
    pub(super) fn checks_overload(self) -> bool {
        !(self.server_checks && self.phone_push)
    }
    /// Whose switch this device's 과부하 주 check follows.
    pub(super) fn overload_choice(self) -> crate::storage::proactive::OverloadChoice {
        if self.server_checks {
            crate::storage::proactive::OverloadChoice::Account
        } else {
            crate::storage::proactive::OverloadChoice::Device
        }
    }
    /// This device announces the 다시 맞추기 proposals it has.
    pub(super) fn announces_replans(self) -> bool {
        !self.phone_push
    }
    /// This device announces its new 사이버캠퍼스 notices: unless the server fetches them and
    /// pushes them to this phone.
    pub(super) fn announces_cybercampus(self) -> bool {
        !(self.phone_push && self.campus_on_server)
    }
    /// Who announces the feed's new notices here: a phone the server pushes to leaves them to a
    /// server that sends them, and holds them until it heard whether it does.
    pub(super) fn feed_notices(self) -> notification::FeedNotices {
        match (self.phone_push, self.feed_on_server) {
            (false, _) | (true, Some(false)) => notification::FeedNotices::Here,
            (true, Some(true)) => notification::FeedNotices::Server,
            (true, None) => notification::FeedNotices::Unheard,
        }
    }
    /// What the account's server pushes this device in its place.
    pub(super) fn server_pushes(self) -> notification::ServerPushes {
        notification::ServerPushes {
            cybercampus: !self.announces_cybercampus(),
            feed: self.feed_notices(),
        }
    }

    async fn of(device_sync: &crate::device_sync::DeviceSync) -> Self {
        if !device_sync.on_account() {
            return Self::default();
        }
        #[cfg(target_os = "android")]
        let phone_push = crate::device_sync::push_android::phone()
            .await
            .is_some_and(|phone| {
                phone.enabled && crate::device_sync::push::unavailable(Some(&phone)).is_none()
            });
        #[cfg(not(target_os = "android"))]
        let phone_push = false;
        Self {
            server_checks: true,
            phone_push,
            campus_on_server: device_sync.campus_on_server(),
            feed_on_server: device_sync.feed_on_server(),
        }
    }
}
/// Android shows a notice digest and forgets it; a tap brings back its token,
/// which finds the digest's notices while this process lives (a tap after the
/// process ended opens the app only, as a restart clears tokens elsewhere).
#[cfg(target_os = "android")]
pub(super) type Digests = std::collections::VecDeque<(String, Vec<DeliveryItem>)>;
struct Control {
    sender: watch::Sender<bool>,
    task: Option<JoinHandle<()>>,
    task_done: Option<oneshot::Receiver<()>>,
}

/// One tracked task waits for each delivered macOS alert's user response. Alerts
/// expire after 30 minutes while the rate limit allows three per ten minutes, so
/// this bound leaves headroom instead of stalling new deliveries.
const MAX_PENDING_RESPONSE_TASKS: usize = 12;

#[derive(Default)]
pub(super) struct ResponseTasks(tokio::task::JoinSet<()>);

impl ResponseTasks {
    pub(super) fn is_full(&self) -> bool {
        self.0.len() >= MAX_PENDING_RESPONSE_TASKS
    }

    #[cfg(any(target_os = "macos", test))]
    pub(super) fn spawn(&mut self, task: impl Future<Output = ()> + Send + 'static) -> bool {
        if self.is_full() {
            return false;
        }
        self.0.spawn(task);
        true
    }

    pub(super) async fn drain(&mut self) {
        while self.0.join_next().await.is_some() {}
    }
}

pub(super) struct NotificationState {
    #[cfg(target_os = "macos")]
    pending_activation: Arc<Mutex<Option<notification::NotificationActivation>>>,
    #[cfg(target_os = "macos")]
    pub(super) pending_reminder: Arc<Mutex<Option<String>>>,
    #[cfg(target_os = "macos")]
    pub(super) pending_block: Arc<Mutex<Option<String>>>,
    #[cfg(target_os = "macos")]
    pub(super) pending_replan: Arc<Mutex<Option<String>>>,
    #[cfg(target_os = "macos")]
    pub(super) pending_overload: Arc<Mutex<Option<String>>>,
    #[cfg(target_os = "macos")]
    pub(super) accepting_callbacks: Arc<AtomicBool>,
    #[cfg(target_os = "macos")]
    pub(super) callback_gate: Arc<Mutex<()>>,
    pub(super) response_tasks: ResponseTasks,
    #[cfg(target_os = "macos")]
    pub(super) operation_gate: Arc<AdmissionGate>,
    /// Seat checks' memory, for the block reminder's seat line (DECISIONS D41).
    pub(super) studium: Arc<crate::studium::controller::Controller>,
    #[cfg(target_os = "android")]
    pub(super) digests: Arc<Mutex<Digests>>,
    /// Where the computed checks run, as the last wake read it.
    pub(super) placement: Placement,
}

impl Scheduler {
    // The loop's shared parts, each owned elsewhere and passed in once.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        store: sync::SharedStore,
        archive: Arc<Controller>,
        feed: Arc<crate::feed::Controller>,
        root: PathBuf,
        app: SharedHost,
        operation_gate: Arc<AdmissionGate>,
        studium: Arc<crate::studium::controller::Controller>,
        campus: Arc<crate::campus::Fetcher>,
        network: archive::Client,
        device_sync: Arc<crate::device_sync::DeviceSync>,
    ) -> Self {
        let (sender, _) = watch::channel(false);
        let callback_gate = Arc::new(Mutex::new(()));
        let pending_activation = Arc::new(Mutex::new(None));
        let accepting_callbacks = Arc::new(AtomicBool::new(true));
        Self {
            store,
            archive,
            feed,
            root,
            app,
            operation_gate,
            control: Mutex::new(Control {
                sender,
                task: None,
                task_done: None,
            }),
            pending_activation,
            pending_reminder: Arc::new(Mutex::new(None)),
            pending_block: Arc::new(Mutex::new(None)),
            pending_replan: Arc::new(Mutex::new(None)),
            pending_overload: Arc::new(Mutex::new(None)),
            accepting_callbacks,
            callback_gate,
            studium,
            campus,
            network,
            #[cfg(target_os = "android")]
            digests: Arc::default(),
            device_sync,
        }
    }

    pub fn start(&self) -> Result<(), String> {
        let mut control = self
            .control
            .lock()
            .map_err(|_| "스케줄러를 시작할 수 없습니다.")?;
        if control
            .task_done
            .as_mut()
            .is_some_and(|done| matches!(done.try_recv(), Err(oneshot::error::TryRecvError::Empty)))
        {
            return Ok(());
        }
        let _ = control.sender.send(false);
        let mut stop = control.sender.subscribe();
        let store = self.store.clone();
        let archive = self.archive.clone();
        let feed = self.feed.clone();
        let root = self.root.clone();
        let app = self.app.clone();
        let operation_gate = self.operation_gate.clone();
        let campus = self.campus.clone();
        let network = self.network.clone();
        let mut notification_state = NotificationState {
            #[cfg(target_os = "macos")]
            pending_activation: self.pending_activation.clone(),
            #[cfg(target_os = "macos")]
            pending_reminder: self.pending_reminder.clone(),
            #[cfg(target_os = "macos")]
            pending_block: self.pending_block.clone(),
            #[cfg(target_os = "macos")]
            pending_replan: self.pending_replan.clone(),
            #[cfg(target_os = "macos")]
            pending_overload: self.pending_overload.clone(),
            #[cfg(target_os = "macos")]
            accepting_callbacks: self.accepting_callbacks.clone(),
            #[cfg(target_os = "macos")]
            callback_gate: self.callback_gate.clone(),
            response_tasks: ResponseTasks::default(),
            #[cfg(target_os = "macos")]
            operation_gate: operation_gate.clone(),
            studium: self.studium.clone(),
            #[cfg(target_os = "android")]
            digests: self.digests.clone(),
            placement: Placement::default(),
        };
        let device_sync = self.device_sync.clone();
        let (done_sender, done_receiver) = oneshot::channel();
        control.task = Some(crate::runtime::spawn(async move {
            let mut interval = tokio::time::interval(WAKE_INTERVAL);
            let mut detection = super::replan::Detection::default();
            loop {
                tokio::select! {
                    _ = interval.tick() => {
                        if let Ok(_lease) = operation_gate.shared().await {
                            notification_state.placement = Placement::of(&device_sync).await;
                            run_feed(&store, &feed, &root).await;
                            run_cafeteria(&store, &operation_gate, &campus, &network).await;
                            if let Err(error) = cycle(
                                &store,
                                &archive,
                                &root,
                                &app,
                                &mut notification_state,
                                &mut detection,
                                &mut stop,
                            ).await {
                                eprintln!("Proactive scheduler: {error}");
                            }
                        }
                    }
                    _ = notification_state.response_tasks.0.join_next(), if !notification_state.response_tasks.0.is_empty() => {},
                    changed = stop.changed() => if changed.is_err() || *stop.borrow() { break; },
                }
            }
            notification_state.response_tasks.drain().await;
            let _ = done_sender.send(());
        }));
        control.task_done = Some(done_receiver);
        Ok(())
    }

    pub async fn shutdown(&self) {
        let _callback_gate = self.callback_gate.lock();
        self.accepting_callbacks.store(false, Ordering::Release);
        drop(_callback_gate);
        self.quiesce().await;
    }

    pub async fn quiesce(&self) {
        let task = if let Ok(mut control) = self.control.lock() {
            let _ = control.sender.send(true);
            self.archive.cancel();
            self.feed.cancel();
            control.task.take()
        } else {
            None
        };
        if let Some(task) = task {
            let _ = task.await;
        }
        self.archive.wait().await;
    }

    pub async fn resume_after_quiesce(&self) {
        loop {
            let stopped = match self.control.lock() {
                Ok(mut control) => match control.task_done.as_mut() {
                    Some(done) => {
                        !matches!(done.try_recv(), Err(oneshot::error::TryRecvError::Empty))
                    }
                    None => true,
                },
                Err(_) => {
                    eprintln!("Proactive: 유지보수 취소 후 스케줄러 상태를 복구하지 못했습니다.");
                    return;
                }
            };
            if stopped {
                self.archive.wait().await;
                if let Err(error) = self.start() {
                    eprintln!(
                        "Proactive: 유지보수 취소 후 스케줄러를 다시 시작하지 못했습니다: {error}"
                    );
                }
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }

    pub fn take_activation(&self) -> Result<Option<notification::NotificationActivation>, String> {
        self.pending_activation
            .lock()
            .map(|mut activation| activation.take())
            .map_err(|_| "알림 이동 정보를 확인할 수 없습니다.".into())
    }

    pub fn take_reminder_activation(&self) -> Result<Option<String>, String> {
        self.pending_reminder
            .lock()
            .map(|mut day| day.take())
            .map_err(|_| "할 일 알림 이동 정보를 확인할 수 없습니다.".into())
    }

    pub fn take_block_activation(&self) -> Result<Option<String>, String> {
        self.pending_block
            .lock()
            .map(|mut block| block.take())
            .map_err(|_| "블록 알림 이동 정보를 확인할 수 없습니다.".into())
    }

    pub fn take_replan_activation(&self) -> Result<Option<String>, String> {
        self.pending_replan
            .lock()
            .map(|mut proposal| proposal.take())
            .map_err(|_| "다시 맞추기 알림 이동 정보를 확인할 수 없습니다.".into())
    }

    pub fn take_overload_activation(&self) -> Result<Option<String>, String> {
        self.pending_overload
            .lock()
            .map(|mut week| week.take())
            .map_err(|_| "과부하 주 알림 이동 정보를 확인할 수 없습니다.".into())
    }

    /// A clicked Windows reminder toast, from startup or second-instance argv.
    /// Todo reminders, block reminders, 다시 맞추기 and 과부하 주 alerts share
    /// the link; the token says which it was.
    #[cfg(windows)]
    pub async fn handle_windows_reminder(&self, uri: &str) -> Result<bool, String> {
        let Some(token) = super::reminders::token_from_uri(uri) else {
            return Ok(false);
        };
        let _lease = self.operation_gate.shared().await?;
        let _callback_guard = self
            .callback_gate
            .lock()
            .map_err(|_| "알림 처리 상태를 확인할 수 없습니다.")?;
        if !self.accepting_callbacks.load(Ordering::Acquire) {
            return Ok(false);
        }
        if super::reminders::activate(&self.store, &self.app, &self.pending_reminder, token)? {
            return Ok(true);
        }
        if super::blocks::activate(&self.store, &self.app, &self.pending_block, token)? {
            return Ok(true);
        }
        if super::replan::activate(&self.store, &self.app, &self.pending_replan, token)? {
            return Ok(true);
        }
        super::overload::activate(&self.store, &self.app, &self.pending_overload, token)
    }

    /// A tap on an Android notification (`notifier_android`): a scheduled
    /// reminder names its block or todo, everything shown at once carries a
    /// one-use token, as on the desktop.
    #[cfg(target_os = "android")]
    pub async fn handle_android_action(&self, kind: &str, value: &str) -> Result<bool, String> {
        let _lease = self.operation_gate.shared().await?;
        let _callback_guard = self
            .callback_gate
            .lock()
            .map_err(|_| "알림 처리 상태를 확인할 수 없습니다.")?;
        if !self.accepting_callbacks.load(Ordering::Acquire) {
            return Ok(false);
        }
        let (store, app) = (&self.store, &self.app);
        match kind {
            "block" => match lock_store(store)?.planner_block_reminder_target(value)? {
                Some(block) => open(app, &self.pending_block, block, super::blocks::CLICKED),
                None => Ok(false),
            },
            "todo" => match lock_store(store)?.calendar_reminder_day(value)? {
                Some(day) => open(
                    app,
                    &self.pending_reminder,
                    day,
                    "calendar://reminder-clicked",
                ),
                None => Ok(false),
            },
            "todo-token" => super::reminders::activate(store, app, &self.pending_reminder, value),
            "block-token" => super::blocks::activate(store, app, &self.pending_block, value),
            "replan" => super::replan::activate(store, app, &self.pending_replan, value),
            "overload" => super::overload::activate(store, app, &self.pending_overload, value),
            "notice" => {
                let items = {
                    let mut digests = self
                        .digests
                        .lock()
                        .map_err(|_| "알림 이동 정보를 확인할 수 없습니다.")?;
                    // One use, like the desktop's response.
                    let found = digests.iter().position(|(token, _)| token == value);
                    found
                        .and_then(|index| digests.remove(index))
                        .map(|(_, items)| items)
                };
                let Some(activation) = items
                    .as_deref()
                    .and_then(notification::activation_for_items)
                else {
                    return Ok(false);
                };
                with_store(store, |store| {
                    store
                        .proactive_mark_delivered_batch(&activation.event_attempts)
                        .map(|_| ())
                })?;
                *self
                    .pending_activation
                    .lock()
                    .map_err(|_| "알림 이동 정보를 저장할 수 없습니다.")? =
                    Some(activation.clone());
                notification::emit_activation(app, activation);
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// A click on a Linux notification (`notifier_linux`): a digest's
    /// notices, or the one-use token of a reminder or an alert. The window
    /// comes forward and goes to the target, as a click does elsewhere.
    #[cfg(all(target_os = "linux", feature = "app"))]
    pub(crate) async fn handle_linux_click(
        &self,
        click: super::notifier_linux::Click,
    ) -> Result<bool, String> {
        use super::notifier_linux::Click;
        let _lease = self.operation_gate.shared().await?;
        let _callback_guard = self
            .callback_gate
            .lock()
            .map_err(|_| "알림 처리 상태를 확인할 수 없습니다.")?;
        if !self.accepting_callbacks.load(Ordering::Acquire) {
            return Ok(false);
        }
        let (store, app) = (&self.store, &self.app);
        match click {
            Click::Todo(token) => {
                super::reminders::activate(store, app, &self.pending_reminder, &token)
            }
            Click::Block(token) => super::blocks::activate(store, app, &self.pending_block, &token),
            Click::Replan(token) => {
                super::replan::activate(store, app, &self.pending_replan, &token)
            }
            Click::Overload(token) => {
                super::overload::activate(store, app, &self.pending_overload, &token)
            }
            Click::Notices(activation) => {
                with_store(store, |store| {
                    store
                        .proactive_mark_delivered_batch(&activation.event_attempts)
                        .map(|_| ())
                })?;
                *self
                    .pending_activation
                    .lock()
                    .map_err(|_| "알림 이동 정보를 저장할 수 없습니다.")? =
                    Some(activation.clone());
                let handle = app.clone();
                app.run_on_main_thread(move || {
                    if let Err(error) = handle.show_main_window() {
                        eprintln!("Lifecycle: 알림 창 복원 실패: {error}");
                    }
                })
                .map_err(|e| e.to_string())?;
                notification::emit_activation(app, activation);
                Ok(true)
            }
            // Seat alerts are the 열람실's own (`studium::notification`).
            Click::Seat(_) => Ok(false),
        }
    }

    /// Consume a Windows protocol activation after the store is initialized.
    /// Both startup argv and second-instance argv must call this same method.
    #[cfg(windows)]
    pub async fn handle_windows_activation(&self, uri: &str) -> Result<bool, String> {
        let Some(token) = super::windows_notification::token_from_uri(uri) else {
            return Ok(false);
        };
        let _lease = self.operation_gate.shared().await?;
        let activation = {
            // Like the macOS response task, a click racing shutdown must not
            // consume its token or mark the batch delivered.
            let _callback_guard = self
                .callback_gate
                .lock()
                .map_err(|_| "알림 처리 상태를 확인할 수 없습니다.")?;
            if !self.accepting_callbacks.load(Ordering::Acquire) {
                return Ok(false);
            }
            let batch = with_store(&self.store, |store| store.notification_token_consume(token))?;
            let Some(batch) = batch else {
                return Ok(false);
            };
            let (event_id, attempt_count) = batch.attempts[0];
            let activation = notification::NotificationActivation {
                event_id,
                document_id: batch.document_id,
                revision_id: batch.revision_id,
                attempt_count,
                event_ids: batch.attempts.iter().map(|(id, _)| *id).collect(),
                event_attempts: batch.attempts,
            };
            *self
                .pending_activation
                .lock()
                .map_err(|_| "알림 이동 정보를 저장할 수 없습니다.")? = Some(activation.clone());
            activation
        };
        let app = self.app.clone();
        self.app
            .run_on_main_thread(move || {
                if let Err(error) = app.show_main_window() {
                    eprintln!("Lifecycle: 알림 창 복원 실패: {error}");
                }
            })
            .map_err(|e| e.to_string())?;
        notification::emit_activation(&self.app, activation);
        Ok(true)
    }
}

pub(super) fn profile_interval(profile: &str) -> u32 {
    match profile {
        "eco" => 60,
        "performance" => 15,
        _ => 30,
    }
}

pub(super) fn resolved_interval(requested: u32, profile: &str) -> u32 {
    if requested == 0 {
        profile_interval(profile)
    } else {
        requested
    }
}

pub(super) fn lock_store(
    store: &sync::SharedStore,
) -> Result<std::sync::MutexGuard<'_, Store>, String> {
    store
        .lock()
        .map_err(|_| "로컬 저장소에 접근할 수 없습니다.".to_string())
}

fn with_store<T>(
    store: &sync::SharedStore,
    operation: impl FnOnce(&Store) -> Result<T, String>,
) -> Result<T, String> {
    let guard = lock_store(store)?;
    operation(&guard)
}

fn settings(store: &sync::SharedStore) -> Result<(ProactiveSettings, Settings), String> {
    with_store(store, |store| {
        Ok((store.proactive_effective_settings()?, store.settings()?))
    })
}

pub(super) fn reconcile_tasks(
    store: &sync::SharedStore,
    prefs: &ProactiveSettings,
    energy: &Settings,
) -> Result<(), String> {
    let (sources, extension_enabled) = with_store(store, |store| {
        let sources = store.sources()?;
        let mut enabled = std::collections::HashSet::new();
        for source in &sources {
            if store.source_extension_enabled(&source.definition.id)? {
                enabled.insert(source.definition.id.clone());
            }
        }
        Ok((sources, enabled))
    })?;
    let interval = resolved_interval(prefs.scheduler_interval_minutes, &energy.energy_profile);
    let active = sources
        .iter()
        .filter(|source| source.definition.supported && source.subscribed)
        .map(|source| source.definition.id.clone())
        .collect::<std::collections::HashSet<_>>();
    let current = with_store(store, |store| store.proactive_tasks())?
        .into_iter()
        .map(|task| (task.task_id.clone(), task))
        .collect::<std::collections::HashMap<_, _>>();
    // Only sources the app collects itself have tasks; public boards come
    // from the feed, whose sync runs on every wake.
    for source in sources.into_iter().filter(|source| {
        source.definition.supported && archive::app_collected(&source.definition.id)
    }) {
        let task_id = format!("source:{}", source.definition.id);
        let enabled = prefs.scheduler_enabled
            && extension_enabled.contains(&source.definition.id)
            && active.contains(&source.definition.id);
        if current
            .get(&task_id)
            .is_none_or(|task| task.enabled != enabled || task.interval_minutes != interval)
        {
            with_store(store, |store| {
                store
                    .proactive_save_task(&ProactiveTaskInput {
                        task_id,
                        interval_minutes: interval,
                        enabled,
                    })
                    .map(|_| ())
            })?;
        }
    }
    Ok(())
}

fn stop_requested(stop: &watch::Receiver<bool>) -> bool {
    *stop.borrow()
}

fn task_is_active(prefs: &ProactiveSettings, extension_enabled: bool, subscribed: bool) -> bool {
    prefs.scheduler_enabled && !prefs.scheduler_paused && extension_enabled && subscribed
}

fn task_inputs(
    store: &sync::SharedStore,
    source_id: &str,
) -> Result<(ProactiveSettings, bool, bool), String> {
    with_store(store, |store| {
        let prefs = store.proactive_effective_settings()?;
        let extension_enabled = store.source_extension_enabled(source_id)?;
        let subscribed = store
            .sources()?
            .into_iter()
            .any(|source| source.definition.id == source_id && source.subscribed);
        Ok((prefs, extension_enabled, subscribed))
    })
}

pub(super) fn task_currently_active(
    store: &sync::SharedStore,
    source_id: &str,
) -> Result<bool, String> {
    let (prefs, extension_enabled, subscribed) = task_inputs(store, source_id)?;
    Ok(task_is_active(&prefs, extension_enabled, subscribed))
}

pub(super) fn can_admit_task(
    stop: &watch::Receiver<bool>,
    prefs: &ProactiveSettings,
    extension_enabled: bool,
    subscribed: bool,
) -> bool {
    !stop_requested(stop) && task_is_active(prefs, extension_enabled, subscribed)
}
pub(super) async fn cancel_or_take_scheduled_outcome(
    archive: &Arc<Controller>,
    task_id: u64,
) -> Result<Option<sync::TaskOutcome>, String> {
    if archive.cancel_task(task_id)? {
        archive.task_completion_notified(task_id).await?;
    }
    archive.take_task_outcome(task_id)
}

async fn wait_scheduled_job(
    store: &sync::SharedStore,
    archive: &Arc<Controller>,
    task_id: u64,
    source_id: &str,
    stop: &mut watch::Receiver<bool>,
) -> Result<Option<sync::TaskOutcome>, String> {
    let mut recheck = tokio::time::interval(Duration::from_secs(1));
    loop {
        if let Some(outcome) = archive.take_task_outcome(task_id)? {
            return Ok(Some(outcome));
        }
        if stop_requested(stop) {
            return cancel_or_take_scheduled_outcome(archive, task_id).await;
        }
        tokio::select! {
            changed = stop.changed() => {
                if changed.is_err() || *stop.borrow() {
                    return cancel_or_take_scheduled_outcome(archive, task_id).await;
                }
            }
            _ = recheck.tick() => {
                if !task_currently_active(store, source_id)? {
                    return cancel_or_take_scheduled_outcome(archive, task_id).await;
                }
            }
            _ = archive.task_completion_notified(task_id) => {}
        }
    }
}

pub(super) async fn run_scheduled_task<H: archive::cybercampus::client::Http + 'static>(
    store: &sync::SharedStore,
    archive: &Arc<Controller>,
    root: &Path,
    http: &Arc<H>,
    task: &ProactiveTask,
    stop: &mut watch::Receiver<bool>,
) -> Result<ProactiveOutcome, String> {
    let source_id = task.task_id.strip_prefix("source:").unwrap_or("");
    let (prefs, enabled, subscribed) = task_inputs(store, source_id)?;
    let outcome = if stop_requested(stop) || !task_is_active(&prefs, enabled, subscribed) {
        ProactiveOutcome::Cancelled
    } else if source_id == archive::cybercampus::SOURCE_ID
        && archive::cybercampus::server::fetched_by_server(&archive.cybercampus)
    {
        // The account's server fetches it (PHASE8-PLAN §2.2): not this device.
        ProactiveOutcome::Skipped
    } else {
        match archive.start_tracked_with_transport(
            store.clone(),
            root.to_path_buf(),
            http.clone(),
            Some(vec![source_id.to_string()]),
            "incremental".into(),
        ) {
            Ok((_, task_id)) => {
                match wait_scheduled_job(store, archive, task_id, source_id, stop).await? {
                    None => ProactiveOutcome::Cancelled,
                    Some(result) if result.cancelled => ProactiveOutcome::Cancelled,
                    Some(result) if result.result.is_ok() => ProactiveOutcome::Success,
                    Some(_) => ProactiveOutcome::Failure,
                }
            }
            Err(error) if error.contains("다른 동기화") => ProactiveOutcome::Skipped,
            Err(_) => {
                if task_currently_active(store, source_id)? {
                    ProactiveOutcome::Failure
                } else {
                    ProactiveOutcome::Cancelled
                }
            }
        }
    };
    let error = (outcome == ProactiveOutcome::Failure).then_some("정보원 동기화에 실패했습니다.");
    with_store(store, |store| {
        store
            .proactive_record_task_outcome(&task.task_id, outcome, error)
            .map(|_| ())
    })?;
    Ok(outcome)
}

/// The feed sync (#177 P2): at launch and then on the feed controller's
/// schedule while the notices extension is on, whether or not the opt-in
/// scheduler is. Maintenance and exit cancel it through `quiesce`.
async fn run_feed(store: &sync::SharedStore, feed: &crate::feed::Controller, root: &Path) {
    if !feed.due() || !with_store(store, |s| s.enabled(crate::extensions::NOTICES)).unwrap_or(false)
    {
        return;
    }
    if let Err(error) = feed
        .run(store, root, &crate::feed::transport::HttpsTransport)
        .await
    {
        eprintln!("Feed: {error}");
    }
}

/// 학생식당 식단's 하루 한 번 자동으로 받기 (B23): looked at every wake while
/// the app is open, whether or not the opt-in scheduler is, like the feed
/// sync; it requests only once a day and only while 생활 정보, 학생식당 식단
/// and the switch are on (`campus::commands::daily_cafeteria`, three requests
/// to the school homepage). Maintenance and exit cancel it through the
/// registry, as they do the person's 받기.
async fn run_cafeteria(
    store: &sync::SharedStore,
    gate: &AdmissionGate,
    campus: &Arc<crate::campus::Fetcher>,
    network: &archive::Client,
) {
    let today = chrono::Local::now().date_naive();
    if let Err(error) =
        crate::campus::commands::daily_cafeteria(store, gate, campus, network, today).await
    {
        eprintln!("학생식당 식단: {error}");
    }
}

/// What a tapped scheduled Android reminder opens: the activity is already in
/// front, so only the window's fallback and the event are set.
#[cfg(target_os = "android")]
fn open(
    app: &SharedHost,
    pending: &Mutex<Option<String>>,
    value: String,
    event: &str,
) -> Result<bool, String> {
    *pending
        .lock()
        .map_err(|_| "알림 이동 정보를 저장할 수 없습니다.")? = Some(value.clone());
    let _ = app.emit(event, value);
    Ok(true)
}

/// Android's scheduled reminders follow every change within a wake
/// (`proactive::android`); a failure is logged and the next wake tries again.
#[cfg(target_os = "android")]
async fn reconcile_android(store: &sync::SharedStore) {
    if let Err(error) = super::notifier_android::reconcile(store, false).await {
        eprintln!("Android 알림 예약: {error}");
    }
}

async fn cycle(
    store: &sync::SharedStore,
    archive: &Arc<Controller>,
    root: &Path,
    app: &SharedHost,
    notifications: &mut NotificationState,
    detection: &mut super::replan::Detection,
    stop: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    let (prefs, energy) = settings(store)?;
    with_store(store, |store| {
        store.proactive_finalize_expired_claims().map(|_| ())
    })?;
    reconcile_tasks(store, &prefs, &energy)?;
    if prefs.scheduler_enabled && !prefs.scheduler_paused {
        let due = with_store(store, |store| store.proactive_due_tasks())?;
        let http = Arc::new(archive::cybercampus::client::Reqwest);
        let mut failures = 0;
        let mut successes = 0;
        let mut cancelled = 0;
        let mut notification_error = None;
        let mut skipped = 0;
        for task in &due {
            if stop_requested(stop) {
                break;
            }
            let source_id = task
                .task_id
                .strip_prefix("source:")
                .unwrap_or("")
                .to_string();
            let mut task_stop = stop.clone();
            let (outcome, discovery_error) = wait_for_scheduled_task_and_notifications(
                run_scheduled_task(store, archive, root, &http, task, &mut task_stop),
                store,
                app,
                notifications,
                stop,
            )
            .await?;
            if notification_error.is_none() {
                notification_error = discovery_error;
            }
            match outcome {
                ProactiveOutcome::Failure => failures += 1,
                ProactiveOutcome::Success => successes += 1,
                ProactiveOutcome::Cancelled => cancelled += 1,
                ProactiveOutcome::Skipped => skipped += 1,
            }
            if stop_requested(stop) {
                break;
            }
            let (updated, extension, subscribed) = task_inputs(store, &source_id)?;
            if can_admit_task(stop, &updated, extension, subscribed) {
                discover_and_deliver(store, &updated, app, notifications, stop).await?;
            }
        }
        if !due.is_empty() {
            let outcome = if failures == due.len() {
                SchedulerOutcome::Failure
            } else if failures > 0 || (successes > 0 && (cancelled > 0 || skipped > 0)) {
                SchedulerOutcome::Partial
            } else if successes > 0 {
                SchedulerOutcome::Success
            } else if cancelled == due.len() {
                SchedulerOutcome::Cancelled
            } else {
                SchedulerOutcome::Skipped
            };
            with_store(store, |store| {
                store
                    .proactive_record_scheduler_run(
                        outcome,
                        failures
                            .gt(&0)
                            .then_some("일부 정보원 동기화가 실패했습니다."),
                    )
                    .map(|_| ())
            })?;
        }
        if let Some(error) = notification_error {
            return Err(error);
        }
    }
    if !stop_requested(stop) {
        // 다시 맞추기 detection does not notify, so it runs whether or not
        // notifications are on; its alerts follow with the others. A Rhythm
        // 계정's server detects instead (B38).
        if notifications.placement.detects() {
            super::replan::detect(store, detection);
        } else {
            *detection = super::replan::Detection::default();
        }
        // Before the passes below, so a reminder the OS now holds is latched
        // and they leave it alone; with notifications off it cancels them.
        #[cfg(target_os = "android")]
        reconcile_android(store).await;
        let (current, _) = settings(store)?;
        if should_discover_notifications(&current) {
            discover_and_deliver(store, &current, app, notifications, stop).await?;
            super::reminders::deliver(store, app, notifications, stop).await?;
            super::blocks::deliver(store, app, notifications, stop).await?;
            // The account's server pushes a phone these, and alone checks
            // the overloaded week (B38).
            if notifications.placement.announces_replans() {
                super::replan::deliver(store, app, notifications, stop).await?;
            }
            if notifications.placement.checks_overload() {
                super::overload::deliver(store, app, notifications, stop).await?;
            }
        }
    }
    Ok(())
}

async fn wait_for_scheduled_task_and_notifications<F>(
    task: F,
    store: &sync::SharedStore,
    app: &SharedHost,
    notifications: &mut NotificationState,
    stop: &mut watch::Receiver<bool>,
) -> Result<(ProactiveOutcome, Option<String>), String>
where
    F: Future<Output = Result<ProactiveOutcome, String>>,
{
    tokio::pin!(task);
    let mut notification_error = None;
    let mut notification_tick =
        tokio::time::interval_at(tokio::time::Instant::now() + WAKE_INTERVAL, WAKE_INTERVAL);
    loop {
        tokio::select! {
            result = &mut task => {
                return result.map(|outcome| (outcome, notification_error));
            }
            _ = notification_tick.tick() => {
                #[cfg(target_os = "android")]
                reconcile_android(store).await;
                match settings(store) {
                    Ok((prefs, _)) if should_discover_notifications(&prefs) => {
                        if let Err(error) =
                            discover_and_deliver(store, &prefs, app, notifications, stop).await
                        {
                            notification_error.get_or_insert(error);
                        }
                        // A long sync must not hold a reminder past its moment.
                        if let Err(error) =
                            super::reminders::deliver(store, app, notifications, stop).await
                        {
                            notification_error.get_or_insert(error);
                        }
                        if let Err(error) =
                            super::blocks::deliver(store, app, notifications, stop).await
                        {
                            notification_error.get_or_insert(error);
                        }
                    }
                    Ok(_) => {}
                    Err(error) => {
                        notification_error.get_or_insert(error);
                    }
                }
            }
        }
    }
}

pub(super) fn quiet_end_delay_minutes(
    quiet: &crate::storage::proactive::QuietHours,
    local_minutes: u16,
) -> Option<u32> {
    if !quiet.contains(local_minutes) {
        return None;
    }
    let (_, end) = quiet.window()?;
    let remaining = (u32::from(end) + 24 * 60 - u32::from(local_minutes)) % (24 * 60);
    Some(remaining.max(1))
}

pub(super) fn should_discover_notifications(prefs: &ProactiveSettings) -> bool {
    prefs.notifications_enabled
}

/// Whether discovery may claim events for the current OS authorization.
/// macOS proceeds unless the user denied or has not yet granted permission
/// (quiet hours still defer). Windows WinRT requires a verified installed
/// identity and protocol owner; otherwise nothing is claimed, even in quiet
/// hours, because no sender could ever display it. Linux likewise needs the
/// desktop's notification server to answer (DECISIONS D79).
pub(super) fn notification_authorization_permits(authorization: &str, quiet: bool) -> bool {
    authorization_permits_on(
        crate::platform_support::Platform::CURRENT,
        authorization,
        quiet,
    )
}

/// [`notification_authorization_permits`] for `platform`, so that every
/// platform's rule is tested on any host.
pub(super) fn authorization_permits_on(
    platform: crate::platform_support::Platform,
    authorization: &str,
    quiet: bool,
) -> bool {
    use crate::platform_support::Platform;
    match platform {
        Platform::Windows | Platform::Linux => authorization == "authorized",
        Platform::MacOs | Platform::Android => {
            quiet || !matches!(authorization, "denied" | "not_determined")
        }
    }
}

pub(super) fn available_notification_slots(recent_attempts: u32) -> usize {
    notification::RATE_LIMIT.saturating_sub(recent_attempts) as usize
}

/// Re-reads the complete delivery policy and current source/document state.
/// Deferred or suppressed items are recorded and dropped; the caller holds the
/// store lock through the following reservation.
pub(super) fn revalidate_delivery_batch(
    store: &Store,
    items: Vec<DeliveryItem>,
) -> Result<Vec<DeliveryItem>, String> {
    let prefs = store.proactive_effective_settings()?;
    let local_minutes = store.proactive_local_minutes()?;
    let quiet_delay = quiet_end_delay_minutes(&prefs.quiet_hours, local_minutes);
    if !prefs.notifications_enabled || quiet_delay.is_some() {
        let minutes = quiet_delay.unwrap_or(1);
        for item in items {
            store.proactive_defer_event(
                item.event_id,
                item.attempt_count,
                minutes,
                Some(if prefs.notifications_enabled {
                    "조용한 시간에는 알림을 보내지 않습니다."
                } else {
                    "알림이 꺼져 있어 나중에 다시 확인합니다."
                }),
            )?;
        }
        return Ok(Vec::new());
    }
    let mut eligible = Vec::with_capacity(items.len());
    for mut item in items {
        let candidate = store.proactive_event_candidate(item.event_id)?;
        let score = store.personalization_notification_score(item.document_id)?;
        if let Some(reason) = notification::suppression_reason(
            candidate.source_active,
            prefs.notification_sensitivity,
            score.as_ref(),
        ) {
            store.proactive_suppress_event(
                item.event_id,
                Some(item.attempt_count),
                Some(&reason),
            )?;
            continue;
        }
        item.source_id = candidate.source_id;
        item.source_name = candidate.source_name;
        item.title = candidate.title;
        eligible.push(item);
    }
    Ok(eligible)
}

/// macOS hands off asynchronously, so revalidation and attempt reservation
/// share one lock and the send happens after it is released.
#[cfg(any(not(windows), test))]
pub(super) fn reserve_delivery_batch(
    shared: &sync::SharedStore,
    items: Vec<DeliveryItem>,
) -> Result<Vec<DeliveryItem>, String> {
    let store = lock_store(shared)?;
    let eligible = revalidate_delivery_batch(&store, items)?;
    if eligible.is_empty() {
        return Ok(eligible);
    }
    let attempts = eligible
        .iter()
        .map(|item| (item.event_id, item.attempt_count))
        .collect::<Vec<_>>();
    if !store.proactive_reserve_delivery_attempts(&attempts)? {
        for item in &eligible {
            store.proactive_defer_event(
                item.event_id,
                item.attempt_count,
                1,
                Some("알림 전송 한도에 도달해 나중에 다시 확인합니다."),
            )?;
        }
        return Ok(Vec::new());
    }
    Ok(eligible)
}

/// Windows: the final policy check, token creation, durable reservation and
/// synchronous WinRT handoff share one store lock, so settings or
/// subscriptions cannot change between them.
#[cfg(any(windows, test))]
pub(super) fn handoff_validated<P>(
    shared: &sync::SharedStore,
    items: Vec<DeliveryItem>,
    token: &str,
    prepare: impl FnOnce(&Store, &[DeliveryItem]) -> Result<P, String>,
    send: impl FnOnce(P) -> Result<(), String>,
) -> Result<(), String> {
    let store = lock_store(shared)?;
    let items = revalidate_delivery_batch(&store, items)?;
    if items.is_empty() {
        return Ok(());
    }
    let attempts = items
        .iter()
        .map(|item| (item.event_id, item.attempt_count))
        .collect::<Vec<_>>();
    let defer = |reason: &str| -> Result<(), String> {
        for (id, attempt) in &attempts {
            store.proactive_defer_event(*id, *attempt, 1, Some(reason))?;
        }
        Ok(())
    };
    let prepared = match prepare(&store, &items) {
        Ok(prepared) => prepared,
        Err(error) => {
            defer("알림을 준비할 수 없어 나중에 다시 확인합니다.")?;
            return Err(error);
        }
    };
    if let Err(error) = store.notification_token_create(token, &attempts) {
        defer("알림을 준비할 수 없어 나중에 다시 확인합니다.")?;
        return Err(error);
    }
    match store.proactive_reserve_delivery_attempts(&attempts) {
        Ok(true) => {}
        Ok(false) => {
            store.notification_token_revoke(token)?;
            defer("알림 전송 한도에 도달해 나중에 다시 확인합니다.")?;
            return Ok(());
        }
        Err(error) => {
            store.notification_token_revoke(token)?;
            defer("알림을 준비할 수 없어 나중에 다시 확인합니다.")?;
            return Err(error);
        }
    }
    match send(prepared) {
        Ok(()) => {
            store.proactive_mark_attempted_batch(&attempts)?;
            Ok(())
        }
        Err(error) => {
            store.notification_token_revoke(token)?;
            for (id, attempt) in &attempts {
                store.proactive_fail_delivery(*id, *attempt, &error)?;
            }
            Err(error)
        }
    }
}

async fn discover_and_deliver(
    store: &sync::SharedStore,
    prefs: &ProactiveSettings,
    app: &SharedHost,
    notifications: &mut NotificationState,
    stop: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    if !should_discover_notifications(prefs) || notifications.response_tasks.is_full() {
        return Ok(());
    }
    let (local_minutes, quiet) = with_store(store, |store| {
        Ok((
            store.proactive_local_minutes()?,
            notification::local_quiet(store, prefs)?,
        ))
    })?;
    let quiet_delay = if quiet {
        quiet_end_delay_minutes(&prefs.quiet_hours, local_minutes).or(Some(1))
    } else {
        None
    };
    let authorization = crate::notification_permission::notification_authorization_status().await;
    if !notification_authorization_permits(&authorization, quiet) {
        return Ok(());
    }
    #[cfg(windows)]
    let windows_token = super::windows_notification::new_token()?;
    let recent = with_store(store, |store| {
        store.proactive_recent_delivery_attempts(notification::RATE_WINDOW_SECS)
    })?;
    let slots = if quiet {
        notification::CANDIDATE_LIMIT
    } else {
        available_notification_slots(recent)
    };
    if slots == 0 {
        return Ok(());
    }
    let mut deliver = Vec::new();
    for event in with_store(store, notification::due_events)?
        .into_iter()
        .take(slots)
    {
        let item = {
            let store = lock_store(store)?;
            let candidate = store.proactive_event_candidate(event.id)?;
            let score = store.personalization_notification_score(event.document_id)?;
            let rejection_reason = notification::suppression_reason(
                candidate.source_active,
                prefs.notification_sensitivity,
                score.as_ref(),
            );
            if let Some(reason) = rejection_reason {
                store.proactive_suppress_event(
                    event.id,
                    (event.attempt_count > 0).then_some(event.attempt_count),
                    Some(&reason),
                )?;
                None
            } else if let Some(minutes) = quiet_delay {
                if event.state == crate::storage::proactive::ProactiveEventState::Claimed {
                    store.proactive_defer_event(
                        event.id,
                        event.attempt_count,
                        minutes,
                        Some("조용한 시간에는 알림을 보내지 않습니다."),
                    )?;
                } else {
                    store.proactive_defer_pending_event(
                        event.id,
                        event.attempt_count,
                        minutes,
                        Some("조용한 시간에는 알림을 보내지 않습니다."),
                    )?;
                }
                None
            } else {
                let claimed = store.proactive_claim_due_event(event.id)?;
                Some(DeliveryItem {
                    event_id: claimed.id,
                    document_id: claimed.document_id,
                    revision_id: claimed.revision_id,
                    source_id: candidate.source_id,
                    source_name: candidate.source_name,
                    kind: claimed.event_type,
                    title: candidate.title,
                    attempt_count: claimed.attempt_count,
                })
            }
        };
        if let Some(item) = item {
            deliver.push(item);
        }
    }
    if deliver.len() < slots {
        let store = lock_store(store)?;
        let fresh = notification::consider_candidates_with(
            &store,
            prefs,
            notifications.placement.server_pushes(),
        )?;
        for candidate in fresh.into_iter().take(slots - deliver.len()) {
            let claim = store.proactive_claim_event(&ProactiveEventKey {
                document_id: candidate.document_id,
                revision_id: candidate.revision_id,
                event_type: candidate.kind,
            })?;
            if let ProactiveClaim::Claimed {
                event_id,
                attempt_count: 0,
            } = claim
            {
                if let Some(minutes) = quiet_delay {
                    store.proactive_defer_pending_event(
                        event_id,
                        0,
                        minutes,
                        Some("조용한 시간에는 알림을 보내지 않습니다."),
                    )?;
                } else {
                    let claimed = store.proactive_claim_due_event(event_id)?;
                    let mut item = candidate;
                    item.event_id = event_id;
                    item.attempt_count = claimed.attempt_count;
                    deliver.push(item);
                }
            }
        }
    }
    if deliver.is_empty() {
        return Ok(());
    }
    // Re-read the complete delivery policy and current source/document state under
    // one lock immediately before handing the digest to the operating system.
    #[cfg(windows)]
    {
        let _ = (app, stop);
        handoff_validated(
            store,
            deliver,
            &windows_token,
            |_, deliver| {
                let (title, body) =
                    notification::digest_text(deliver).ok_or("알림 내용을 만들지 못했습니다.")?;
                super::windows_notification::prepare(&title, &body, &windows_token)
            },
            super::windows_notification::show,
        )?;
    }
    #[cfg(not(windows))]
    let deliver = reserve_delivery_batch(store, deliver)?;
    #[cfg(not(windows))]
    if deliver.is_empty() {
        return Ok(());
    }
    // Like macOS: the handoff is an attempt, and only a tap marks the
    // digest delivered.
    #[cfg(target_os = "android")]
    {
        let _ = (app, stop);
        let token = super::notifier_android::token()?;
        let (title, body) =
            notification::digest_text(&deliver).ok_or("알림 내용을 만들지 못했습니다.")?;
        let attempts = deliver
            .iter()
            .map(|item| (item.event_id, item.attempt_count))
            .collect::<Vec<_>>();
        match super::notifier_android::show(
            super::notifier_android::Channel::Notices,
            &title,
            &body,
            "notice",
            &token,
        )
        .await
        {
            Ok(()) => {
                with_store(store, |store| {
                    store.proactive_mark_attempted_batch(&attempts).map(|_| ())
                })?;
                let mut digests = notifications
                    .digests
                    .lock()
                    .map_err(|_| "알림 이동 정보를 저장할 수 없습니다.")?;
                if digests.len() == MAX_PENDING_RESPONSE_TASKS {
                    digests.pop_front();
                }
                digests.push_back((token, deliver));
            }
            Err(error) => {
                for item in deliver {
                    with_store(store, |store| {
                        store
                            .proactive_fail_delivery(item.event_id, item.attempt_count, &error)
                            .map(|_| ())
                    })?;
                }
            }
        }
    }
    // Like macOS: the handoff is an attempt, and only a click marks the
    // digest delivered (`handle_linux_click`).
    #[cfg(all(target_os = "linux", feature = "app"))]
    {
        let _ = (app, stop);
        let (title, body) =
            notification::digest_text(&deliver).ok_or("알림 내용을 만들지 못했습니다.")?;
        let activation =
            notification::activation_for_items(&deliver).ok_or("알림 내용을 만들지 못했습니다.")?;
        let attempts = activation.event_attempts.clone();
        match super::notifier_linux::show(super::notifier_linux::Message::notices(
            title, body, activation,
        ))
        .await
        {
            Ok(()) => with_store(store, |store| {
                store.proactive_mark_attempted_batch(&attempts).map(|_| ())
            })?,
            Err(error) => {
                for (event_id, attempt_count) in attempts {
                    with_store(store, |store| {
                        store
                            .proactive_fail_delivery(event_id, attempt_count, &error)
                            .map(|_| ())
                    })?;
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    match notification::show_digest(app, &deliver).await {
        Ok(Some(handle)) => {
            let attempts = deliver
                .iter()
                .map(|item| (item.event_id, item.attempt_count))
                .collect::<Vec<_>>();
            with_store(store, |store| {
                store.proactive_mark_attempted_batch(&attempts).map(|_| ())
            })?;
            let store = store.clone();
            let app = app.clone();
            let pending_activation = notifications.pending_activation.clone();
            let accepting_callbacks = notifications.accepting_callbacks.clone();
            let callback_gate = notifications.callback_gate.clone();
            let operation_gate = notifications.operation_gate.clone();
            let mut stop = stop.clone();
            notifications.response_tasks.spawn(async move {
                let response = tokio::select! {
                    _ = stop.changed() => return,
                    response = handle.response() => response,
                };
                let Ok(_lease) = operation_gate.shared().await else {
                    return;
                };
                let Ok(_callback_guard) = callback_gate.lock() else {
                    return;
                };
                if !accepting_callbacks.load(Ordering::Acquire) {
                    return;
                }
                match response {
                    Ok(response) => {
                        use mac_usernotifications::response::CloseReason;
                        if response.is_default_action()
                            && response.close_reason != Some(CloseReason::Dismissed)
                            && response.close_reason != Some(CloseReason::Expired)
                        {
                            if let Some(activation) = notification::activation_for_items(&deliver) {
                                if !accepting_callbacks.load(Ordering::Acquire) {
                                    return;
                                }
                                let attempts = activation.event_attempts.to_vec();
                                if let Err(error) = with_store(&store, |store| {
                                    store.proactive_mark_delivered_batch(&attempts).map(|_| ())
                                }) {
                                    eprintln!("Proactive notification activation: {error}");
                                    return;
                                }
                                if !accepting_callbacks.load(Ordering::Acquire) {
                                    return;
                                }
                                if let Ok(mut pending) = pending_activation.lock() {
                                    *pending = Some(activation.clone());
                                }
                                drop(_lease);
                                let handle = app.clone();
                                let main_thread_gate = callback_gate.clone();
                                let main_thread_accepting = accepting_callbacks.clone();
                                if let Err(error) = app.run_on_main_thread(move || {
                                    let Ok(_main_thread_guard) = main_thread_gate.lock() else {
                                        return;
                                    };
                                    if !main_thread_accepting.load(Ordering::Acquire) {
                                        return;
                                    }
                                    if let Err(error) = handle.show_main_window() {
                                        eprintln!("Lifecycle: 알림 창 복원 실패: {error}");
                                    }
                                }) {
                                    eprintln!("Lifecycle: 알림 창 복원 예약 실패: {error}");
                                    return;
                                }
                                notification::emit_activation(&app, activation);
                            }
                        }
                    }
                    Err(error) => {
                        eprintln!("Proactive notification response error: {error}");
                    }
                }
            });
        }
        Ok(None) => {}
        Err(error) => {
            for item in deliver {
                with_store(store, |store| {
                    store
                        .proactive_fail_delivery(item.event_id, item.attempt_count, &error)
                        .map(|_| ())
                })?;
            }
        }
    }
    Ok(())
}
