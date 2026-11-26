//! The app's state without its windows (PHASE8-PLAN §2.1): what a server's
//! core runs as well as the app. The app's own state (`AppState` in
//! `lib.rs`) holds a [`Core`] and adds the tray, the lifecycle preferences
//! and the 열람실's alerts and mini window; it derefs to the core, so a command
//! reads `state.store` either way. The loops take an `Arc<Core>` and a
//! [`Host`](crate::host::Host) instead of the app's handle.
use crate::{
    archive, assistant, device_sync, extensions::Registry, feed, host::SharedHost, intelligence,
    operation_gate, proactive, storage::Store, studium,
};
use std::{
    path::PathBuf,
    sync::{atomic::AtomicBool, Arc, Mutex},
};

/// Where a core keeps its secrets: the app in the OS credential store
/// (`native`), a server's core in the memory of its process (`held`, K2).
pub(crate) struct Vaults {
    pub(crate) login: archive::cybercampus::credentials::Vault,
    pub(crate) keys: assistant::keys::KeyVault,
    pub(crate) token: device_sync::token::TokenVault,
    /// ChatGPT 연결 (B37): a device's; a server's core keeps none (U42).
    pub(crate) chatgpt: assistant::chatgpt::vault::Vault,
}

impl Vaults {
    /// This device's OS credential store, as the app has always kept them.
    pub(crate) fn native() -> Self {
        Self {
            login: archive::cybercampus::credentials::Vault::native(),
            keys: assistant::keys::KeyVault::native(),
            token: device_sync::token::TokenVault::native(),
            chatgpt: assistant::chatgpt::vault::Vault::native(),
        }
    }

    /// Secrets a server's core holds ([`crate::secrets`]).
    #[cfg(any(test, feature = "headless"))]
    pub(crate) fn held(secrets: crate::secrets::SharedSecrets) -> Self {
        Self {
            login: archive::cybercampus::credentials::Vault::held(secrets.clone()),
            keys: assistant::keys::KeyVault::held(secrets.clone()),
            token: device_sync::token::TokenVault::held(secrets),
            chatgpt: assistant::chatgpt::vault::Vault::none(),
        }
    }
}

/// What a core is made from: the opened store and its folder, and what
/// differs between the app and a server's core.
pub(crate) struct Parts {
    pub(crate) store: Arc<Mutex<Store>>,
    pub(crate) data_root: PathBuf,
    /// The windows the loops reach, or none.
    pub(crate) host: SharedHost,
    /// The llama.cpp build the classifier starts (the app's bundled one).
    pub(crate) llama: PathBuf,
    /// Where the eClass login, the AI 도우미's keys and the sync token are kept.
    pub(crate) vaults: Vaults,
    /// What device sync's loop tells the rest of the process.
    pub(crate) sync_events: Box<dyn device_sync::runner::Events>,
}

pub(crate) struct Core {
    pub(crate) store: Arc<Mutex<Store>>,
    pub(crate) data_root: PathBuf,
    pub(crate) proactive: Arc<proactive::Scheduler>,
    pub(crate) archive: Arc<archive::sync::Controller>,
    pub(crate) feed: Arc<feed::Controller>,
    pub(crate) studium: Arc<studium::controller::Controller>,
    pub(crate) network: archive::Client,
    pub(crate) registry: Registry,
    pub(crate) classifier: Arc<intelligence::classification::Controller>,
    pub(crate) models: intelligence::models::Controller,
    pub(crate) hardware: intelligence::models::Hardware,
    pub(crate) ai_gate: tokio::sync::Mutex<()>,
    pub(crate) maintenance_shutdown: Arc<AtomicBool>,
    pub(crate) operation_gate: Arc<operation_gate::AdmissionGate>,
    /// The AI 도우미: keys, transport and the runs in flight.
    pub(crate) assistant: Arc<assistant::Assistant>,
    /// 기기 동기화: the loop, its rounds and the token.
    pub(crate) device_sync: Arc<device_sync::DeviceSync>,
}

impl Core {
    /// Makes the controllers over an opened store. Nothing runs until
    /// [`Core::start`]; the only side effect is stopping an embedding server
    /// a killed Rhythm left running for this profile.
    pub(crate) fn new(parts: Parts) -> Result<Self, String> {
        Self::with_link(parts, None)
    }

    /// As [`Core::new`], with device sync's requests going over `link` (a
    /// server's core reaches its supervisor so, `crate::headless`), or over
    /// HTTPS to the paired origin when it is `None`.
    pub(crate) fn with_link(
        parts: Parts,
        link: Option<device_sync::link::Link>,
    ) -> Result<Self, String> {
        let Parts {
            store,
            data_root,
            host,
            llama,
            vaults,
            sync_events,
        } = parts;
        let operation_gate = Arc::new(operation_gate::AdmissionGate::default());
        let archive = archive::sync::Controller::with_connector(
            archive::cybercampus::Connector::with_vault(vaults.login),
        );
        let studium = studium::controller::Controller::new();
        let network = archive::client()?;
        let feed = Arc::new(feed::Controller::default());
        let registry = Registry::new(archive.clone(), studium.clone(), feed.clone());
        // The private runtime directory holds the embedding server's socket
        // or per-launch access key.
        let runtime = data_root.join("run").join("embedding");
        // A server that a killed or crashed Rhythm left running still holds
        // its model in memory (#273).
        #[cfg(unix)]
        intelligence::stop_orphan(&runtime);
        let classifier = Arc::new(intelligence::classification::Controller::new(
            &llama, &runtime,
        ));
        let hardware = intelligence::models::hardware(&data_root);
        let assistant = Arc::new(assistant::Assistant::with_keys(
            registry.assistant_runs().clone(),
            vaults.keys,
            vaults.chatgpt,
        )?);
        let link = match link {
            Some(link) => link,
            None => device_sync::link::Link::Https(device_sync::http::Clients::new()?),
        };
        let device_sync = Arc::new(device_sync::DeviceSync::new(
            link,
            vaults.token,
            store.clone(),
            data_root.clone(),
            operation_gate.clone(),
            sync_events,
        ));
        // An account's rounds learn whether its eClass login is on the server.
        device_sync.follow_campus(archive.cybercampus.server.clone());
        // The scheduler asks device sync whether the account's server runs
        // the computed checks (B38).
        let proactive = proactive::Scheduler::new(
            store.clone(),
            archive.clone(),
            feed.clone(),
            data_root.clone(),
            host,
            operation_gate.clone(),
            studium.clone(),
            registry.campus().clone(),
            network.clone(),
            device_sync.clone(),
        );
        // In a Rhythm 계정 the AI 도우미's tasks go to the account's server
        // through device sync (B36).
        let reach: Arc<dyn assistant::jobs::Reach> = device_sync.clone();
        let reach = Arc::downgrade(&reach);
        assistant.attach_reach(reach);
        Ok(Self {
            store,
            data_root,
            proactive: Arc::new(proactive),
            archive,
            feed,
            studium,
            network,
            registry,
            classifier,
            models: intelligence::models::Controller::default(),
            hardware,
            ai_gate: tokio::sync::Mutex::new(()),
            maintenance_shutdown: Arc::new(AtomicBool::new(false)),
            operation_gate,
            assistant,
            device_sync,
        })
    }

    /// Starts the core's loops: classification, 휴지통's age rule, notice
    /// dates, device sync (which, off, only reads its state, I1) and the
    /// scheduler. They stop at `maintenance_shutdown` or their own shutdown.
    pub(crate) fn start(self: &Arc<Self>) {
        crate::runtime::spawn(intelligence::classification::run(
            self.clone(),
            self.maintenance_shutdown.clone(),
        ));
        crate::runtime::spawn(archive::run_auto_trash(
            self.clone(),
            self.maintenance_shutdown.clone(),
        ));
        crate::runtime::spawn(archive::run_notice_dates(
            self.clone(),
            self.maintenance_shutdown.clone(),
        ));
        // Device sync's loop: with sync off it reads the state once and
        // sleeps until a 기기 동기화 command wakes it (I1). A profile left
        // paired with a code reads as not connected first (DECISIONS U48).
        let sync = self.device_sync.clone();
        crate::runtime::spawn(async move {
            sync.leave_pairing().await;
            sync.run().await;
        });
        // A Rhythm 계정's `GET /v1/events` (빨리 받기); any other device only
        // reads its state and sleeps until a command wakes it.
        crate::runtime::spawn(self.device_sync.clone().listen());
        // A Rhythm 계정's ChatGPT jobs, on a device where ChatGPT is
        // connected; outside one it only looks (B37).
        crate::runtime::spawn(assistant::chatgpt::commands::serve(
            self.clone(),
            self.maintenance_shutdown.clone(),
        ));
        if let Err(error) = self.proactive.start() {
            // Proactive operation is optional. A scheduler start failure must
            // not take away archive, AI or settings access.
            eprintln!("Proactive: 스케줄러를 시작하지 못했습니다: {error}");
        }
    }

    /// What a server's core runs (PHASE8-PLAN §2.1, `crate::headless`):
    /// device sync's loop only. The feed, 열람실, 학사 일정·식단, model
    /// downloads, notifications and the scheduler's passes stay with the
    /// account's devices; the server's own work (사이버캠퍼스, classification,
    /// alerts) adds its loops here as it comes.
    #[cfg(feature = "headless")]
    pub(crate) fn start_server(self: &Arc<Self>) {
        crate::runtime::spawn(self.device_sync.clone().run());
    }

    /// The core's part of the app's exit (`RunEvent::Exit` in `lib.rs`), in
    /// its order, for a server's core: the windows' parts (집중, 열람실's
    /// mini window and alerts) are not there.
    #[cfg(feature = "headless")]
    pub(crate) async fn shutdown_server(&self) {
        self.maintenance_shutdown
            .store(true, std::sync::atomic::Ordering::Release);
        self.registry.stop_all();
        self.device_sync.shutdown();
        self.models.cancel();
        self.assistant
            .runs()
            .wait_idle(assistant::runs::CANCEL_SETTLE_WAIT)
            .await;
        self.device_sync
            .wait_idle(std::time::Duration::from_secs(5))
            .await;
        self.proactive.shutdown().await;
        self.archive.wait().await;
        self.archive.bodies.wait().await;
        self.feed.wait().await;
        self.studium.wait().await;
        self.models.wait().await;
        self.classifier.shutdown().await;
    }
}

#[cfg(test)]
mod tests;
