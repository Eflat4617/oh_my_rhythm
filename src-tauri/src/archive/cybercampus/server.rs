//! 사이버캠퍼스 on a device of a Rhythm 계정 whose eClass login is on the
//! account's server (PHASE8-PLAN §2.2, §2.8; DECISIONS D84, D85; B35).
//!
//! - **로그인을 서버에 맡기기** seals the login under the account key, hands
//!   the server the ciphertext (`POST /v1/secrets`, name [`SECRET`]) and
//!   deletes the login here: one account's login is in one place. **이
//!   기기로 되돌리기** deletes it from the server and, given the login again,
//!   checks it with eClass and keeps it here as before.
//! - **No fetch here.** While the account's login is on the server
//!   ([`ServerLogin`]), no device of the account fetches 사이버캠퍼스 itself:
//!   새로고침 asks the server's core (`POST /v1/core/cybercampus/refresh`),
//!   whose progress the status shows, the reads the person starts (U35) go
//!   to the core, which answers without keeping anything, and the notices
//!   come as `course_notice` records (`device_sync::records::course_notices`).
//!   A device that learns the login is on the server deletes its own.
//! - **Files** of those notices come from `GET /v1/files/<sha256>` when the
//!   notice is opened, and are kept only when their bytes have that hash.
//! - **Unreachable**: nothing is fetched; the person reads
//!   [`UNREACHABLE`].
//!
//! A device without a Rhythm 계정 (not logged in) never comes
//! here: its 사이버캠퍼스 is as it was.
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Mutex, MutexGuard, PoisonError};

use rhythm_device_sync::wire::core_jobs::{CampusRead, CybercampusJob, CybercampusState};
use rhythm_device_sync::wire::ErrorCode;
use serde::de::DeserializeOwned;
use serde::Serialize;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use super::client::{self, Http};
use super::credentials::Credentials;
use super::reads::{self, NotificationRow, SavedFile, SyllabusView};
use super::{pages, Connector, SOURCE_ID};
use crate::archive::model::ResourceRecord;
use crate::archive::sync::{self as archive_sync, with_store, SharedStore};
use crate::device_sync::commands::account::secrets;
use crate::device_sync::origin::Origin;
use crate::device_sync::runner::{Connect, DeviceSync};
use crate::device_sync::token::Token;
use crate::device_sync::transport::{JobError, Remote, RemoteError};
use crate::operation_gate::AdmissionLease;
use crate::storage::server_settings::ServerSettings;

/// The name of the account's secret that holds the eClass login: its
/// value is the login as [`Credentials`] write it (`{"id", "password"}`).
pub(crate) const SECRET: &str = "cybercampus";
/// 새로고침 while the server cannot be reached.
pub(crate) const UNREACHABLE: &str = "서버에 닿지 않아 사이버캠퍼스를 새로 가져오지 못했습니다.";
/// A fetch of this device while the server fetches.
pub(crate) const ON_SERVER: &str =
    "사이버캠퍼스 로그인을 서버에 맡겨 서버가 가져옵니다. 이 기기는 직접 가져오지 않습니다.";
const NOT_AN_ACCOUNT: &str = "Rhythm 계정으로 로그인한 기기에서만 할 수 있습니다.";
const NOT_ON_SERVER: &str = "사이버캠퍼스 로그인을 서버에 맡기지 않았습니다.";
const NOTHING_TO_HAND: &str = "서버에 맡길 로그인이 없습니다. 학번과 비밀번호를 넣어 주세요.";
const OFF: &str = "사이버캠퍼스 확장 기능을 먼저 켜 주세요.";
const BUSY_HERE: &str = "동기화가 끝난 뒤 다시 시도해 주세요.";

/// What this device knows of where its account keeps the eClass login, and
/// of the server's 사이버캠퍼스 at its last answer. Memory only: a device
/// asks again after it opens (a device sync round asks too), and a device
/// whose login moved has none to fetch with meanwhile.
#[derive(Default)]
pub struct ServerLogin(Mutex<Memory>);

#[derive(Default)]
struct Memory {
    /// The login is on the server: none until this device has asked.
    on_server: Option<bool>,
    job: Option<CybercampusJob>,
}

impl ServerLogin {
    fn memory(&self) -> MutexGuard<'_, Memory> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the account's login is on the server, as last heard.
    pub(crate) fn on_server(&self) -> Option<bool> {
        self.memory().on_server
    }

    /// Notes what the server said; none forgets it (a logout, another
    /// account).
    pub(crate) fn note(&self, on_server: Option<bool>) {
        let mut memory = self.memory();
        memory.on_server = on_server;
        if on_server != Some(true) {
            memory.job = None;
        }
    }

    pub(crate) fn note_job(&self, job: &CybercampusJob) {
        self.memory().job = Some(job.clone());
    }

    fn job(&self) -> Option<CybercampusJob> {
        self.memory().job.clone()
    }

    /// When the server's last fetch went through, as last heard; none
    /// before it has, or before this device asked.
    pub(crate) fn last_success(&self) -> Option<String> {
        self.memory()
            .job
            .as_ref()
            .and_then(|job| job.last_success_at.clone())
    }
}

/// The server's side of 사이버캠퍼스 for the settings: no request is made.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ServerView {
    /// The login is on the account's server: none until this device has
    /// asked since it opened.
    pub on_server: Option<bool>,
    /// How often the server fetches by itself (`server_settings`); none
    /// when only 새로고침 starts it.
    pub interval_minutes: Option<u32>,
}

/// The server's side of 사이버캠퍼스, as the server answered just now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ServerStatus {
    pub on_server: Option<bool>,
    /// The server answered (false: 서버에 닿지 않음; the rest is what it
    /// said last).
    pub reachable: bool,
    /// The core's 사이버캠퍼스: its state, why it does not fetch, the last
    /// fetch.
    pub job: Option<CybercampusJob>,
    pub interval_minutes: Option<u32>,
}

/// A failed request in the person's words; `offline` for one that went
/// nowhere.
fn job_error(error: JobError, offline: &str) -> String {
    match error {
        JobError::Failed(sentence) if !sentence.trim().is_empty() => sentence,
        JobError::Failed(_) => "서버가 사이버캠퍼스 작업을 끝내지 못했습니다.".into(),
        JobError::Remote(error) => remote_error(error, offline),
    }
}

fn remote_error(error: RemoteError, offline: &str) -> String {
    match error {
        RemoteError::Transport(_) => offline.into(),
        RemoteError::Refused(ErrorCode::Busy) => {
            "서버가 다른 사이버캠퍼스 작업을 하는 중입니다. 잠시 뒤 다시 시도해 주세요.".into()
        }
        RemoteError::Refused(ErrorCode::Unavailable) => {
            "서버가 지금은 사이버캠퍼스 작업을 할 수 없습니다. 잠시 뒤 다시 시도해 주세요.".into()
        }
        RemoteError::Refused(ErrorCode::NotFound) => {
            "서버에 이 파일이 없습니다. 서버가 다시 가져온 뒤 열어 주세요.".into()
        }
        RemoteError::Refused(ErrorCode::RateLimited) => {
            "요청이 너무 많습니다. 잠시 뒤에 다시 시도해 주세요.".into()
        }
        RemoteError::Refused(ErrorCode::Unauthorized | ErrorCode::Revoked) => {
            "이 기기의 로그인이 끝났습니다. 설정 › 기기 동기화에서 다시 로그인해 주세요.".into()
        }
        RemoteError::Refused(ErrorCode::UpgradeRequired) => {
            "앱을 업데이트해야 서버 작업을 쓸 수 있습니다.".into()
        }
        _ => "서버가 요청을 처리하지 못했습니다. 잠시 뒤 다시 시도해 주세요.".into(),
    }
}

/// A device's 사이버캠퍼스 with its account's server.
pub(crate) struct Here<'a, C: Connect> {
    pub(crate) sync: &'a DeviceSync<C>,
    pub(crate) connector: &'a Connector,
    pub(crate) root: &'a Path,
}

impl<'a> Here<'a, crate::device_sync::link::Link> {
    pub(crate) fn of(core: &'a crate::Core) -> Self {
        Self {
            sync: &core.device_sync,
            connector: &core.archive.cybercampus,
            root: &core.data_root,
        }
    }
}

impl<C: Connect> Here<'_, C> {
    fn store(&self) -> &SharedStore {
        &self.sync.store
    }

    fn known(&self) -> &ServerLogin {
        &self.connector.server
    }

    /// The account server's origin and this device's token: none for a
    /// device without a Rhythm 계정.
    fn account(&self) -> Option<(Origin, Token)> {
        let config = self
            .sync
            .with_store(|store| store.device_sync_config())
            .ok()?;
        let origin = Origin::stored(config.origin.as_deref()?)?;
        let token = self.sync.token(&origin).ok()??;
        self.sync.login(&origin).ok()??;
        Some((origin, token))
    }

    fn interval(&self) -> Result<Option<u32>, String> {
        with_store(self.store(), |store| {
            Ok(store.server_settings()?.cybercampus_interval_minutes)
        })
    }

    /// For the settings, without a request: none for a device without a
    /// Rhythm 계정.
    pub(crate) fn view(&self) -> Result<Option<ServerView>, String> {
        if self.account().is_none() {
            return Ok(None);
        }
        Ok(Some(ServerView {
            on_server: self.known().on_server(),
            interval_minutes: self.interval()?,
        }))
    }

    /// Once the login is on the server, this device keeps none of its own.
    async fn settle(&self) -> Result<(), String> {
        if self.known().on_server() == Some(true) && self.connector.vault.load()?.is_some() {
            self.connector.vault.clear()?;
            self.connector.session.reset().await;
        }
        Ok(())
    }

    /// Asks the server whether the account's login is on it.
    async fn learn(&self, origin: &Origin, token: &Token) -> Result<bool, RemoteError> {
        let transport = self.sync.connect(origin);
        let remote = Remote {
            transport: &transport,
            token: token.expose(),
        };
        let on_server = remote
            .secrets()
            .await?
            .iter()
            .any(|secret| secret.name == SECRET);
        self.known().note(Some(on_server));
        Ok(on_server)
    }

    /// Whether this device's 사이버캠퍼스 goes through the server: a device
    /// of an account whose login is on it. A device that has not heard yet
    /// asks; when the server cannot say, a device with a login of its own
    /// fetches as before, and one without has nothing to fetch with.
    pub(crate) async fn through_server(&self) -> Result<bool, String> {
        let Some((origin, token)) = self.account() else {
            return Ok(false);
        };
        let on_server = match self.known().on_server() {
            Some(known) => known,
            None => match self.learn(&origin, &token).await {
                Ok(known) => known,
                Err(_) if self.connector.vault.load()?.is_some() => false,
                Err(error) => return Err(remote_error(error, UNREACHABLE)),
            },
        };
        if on_server {
            self.settle().await?;
        }
        Ok(on_server)
    }

    /// The server's side as it answers now: whether the login is on it,
    /// and the core's 사이버캠퍼스. One request while the login is known to
    /// be there (the core says when it has none: another device took it
    /// back); the secrets' list otherwise. A round of device sync follows a
    /// fetch that has just ended, so its notices come at once.
    pub(crate) async fn status(&self) -> Result<ServerStatus, String> {
        let (origin, token) = self.account().ok_or(NOT_AN_ACCOUNT)?;
        let mut reachable = true;
        if self.known().on_server() != Some(true) {
            reachable = self.learn(&origin, &token).await.is_ok();
        }
        if self.known().on_server() == Some(true) {
            self.settle().await?;
            if reachable {
                let transport = self.sync.connect(&origin);
                let remote = Remote {
                    transport: &transport,
                    token: token.expose(),
                };
                match remote.core_status().await {
                    Ok(status) if status.cybercampus.state == CybercampusState::NoLogin => {
                        self.known().note(Some(false));
                    }
                    Ok(status) => self.noted(status.cybercampus),
                    // A job of another device holds the core: what it said last.
                    Err(JobError::Remote(RemoteError::Refused(
                        ErrorCode::Busy | ErrorCode::Unavailable,
                    ))) => {}
                    Err(_) => reachable = false,
                }
            }
        }
        Ok(ServerStatus {
            on_server: self.known().on_server(),
            reachable,
            job: self.known().job(),
            interval_minutes: self.interval()?,
        })
    }

    /// Keeps the core's answer, and pulls once a fetch has ended since the
    /// last answer.
    fn noted(&self, job: CybercampusJob) {
        let before = self.known().job();
        let ended = job.last_success_at.is_some()
            && before.is_none_or(|before| {
                before.last_success_at != job.last_success_at
                    || before.last_attempt_at != job.last_attempt_at
            });
        self.known().note_job(&job);
        if ended {
            self.sync.wake();
        }
    }

    /// 로그인을 서버에 맡기기: `login`, or else the one kept here, sealed for
    /// the server; then deleted here.
    pub(crate) async fn hand_over(
        &self,
        lease: &AdmissionLease,
        login: Option<Credentials>,
        running: bool,
    ) -> Result<ServerStatus, String> {
        self.account().ok_or(NOT_AN_ACCOUNT)?;
        self.enabled()?;
        if running {
            return Err(BUSY_HERE.into());
        }
        let login = match login {
            Some(login) => login,
            None => self.connector.vault.load()?.ok_or(NOTHING_TO_HAND)?,
        };
        let value = Zeroizing::new(
            serde_json::to_vec(&login).map_err(|_| "로그인을 잠그지 못했습니다.".to_string())?,
        );
        secrets::put(self.sync, lease, SECRET, &value)
            .await
            .map_err(|error| match error.code {
                "offline" => "서버에 닿지 않아 로그인을 맡기지 못했습니다.".to_string(),
                _ => error.message,
            })?;
        self.known().note(Some(true));
        self.settle().await.map_err(|reason| {
            format!("로그인을 서버에 맡겼지만 이 기기의 로그인을 지우지 못했습니다. {reason}")
        })?;
        self.status().await
    }

    /// 이 기기로 되돌리기: with `login`, checked with eClass first and kept
    /// here once the server has deleted its own; without, the server's is
    /// deleted only (서버에서 로그인 지우기).
    pub(crate) async fn take_back<H: Http>(
        &self,
        lease: &AdmissionLease,
        http: &H,
        login: Option<Credentials>,
    ) -> Result<ServerStatus, String> {
        self.account().ok_or(NOT_AN_ACCOUNT)?;
        if let Some(login) = &login {
            self.connector.vault.availability()?;
            self.connector
                .session
                .login(http, login, &AtomicBool::new(false))
                .await?;
        }
        secrets::delete(self.sync, lease, SECRET)
            .await
            .map_err(|error| match error.code {
                "offline" => "서버에 닿지 않아 로그인을 되돌리지 못했습니다.".to_string(),
                _ => error.message,
            })?;
        self.known().note(Some(false));
        if let Some(login) = &login {
            self.connector.vault.save(login).map_err(|reason| {
                format!("서버의 로그인을 지웠지만 이 기기에 저장하지 못했습니다. {reason}")
            })?;
        }
        Ok(ServerStatus {
            on_server: Some(false),
            reachable: true,
            job: None,
            interval_minutes: self.interval()?,
        })
    }

    fn enabled(&self) -> Result<(), String> {
        if with_store(self.store(), |store| {
            store.enabled(crate::extensions::CYBERCAMPUS)
        })? {
            Ok(())
        } else {
            Err(OFF.into())
        }
    }

    fn remote_parts(&self) -> Result<(Origin, Token), String> {
        self.account().ok_or_else(|| NOT_AN_ACCOUNT.to_string())
    }

    /// 새로고침 on the server: starts its fetch when it can, and says where it
    /// stands (the key it waits for, the login eClass refused).
    pub(crate) async fn refresh(&self) -> Result<CybercampusJob, String> {
        if !self.through_server().await? {
            return Err(NOT_ON_SERVER.into());
        }
        let (origin, token) = self.remote_parts()?;
        let transport = self.sync.connect(&origin);
        let remote = Remote {
            transport: &transport,
            token: token.expose(),
        };
        let job = remote
            .core_refresh()
            .await
            .map_err(|error| job_error(error, UNREACHABLE))?;
        self.known().note_job(&job);
        Ok(job)
    }

    /// The server's automatic interval: none (only 새로고침), or 30 minutes
    /// to a day. The account's row goes to the server with the next round.
    pub(crate) fn set_interval(&self, minutes: Option<u32>) -> Result<Option<u32>, String> {
        self.account().ok_or(NOT_AN_ACCOUNT)?;
        with_store(self.store(), |store| {
            let settings = store.server_settings()?;
            store.server_save_settings(&ServerSettings {
                cybercampus_interval_minutes: minutes,
                ..settings
            })
        })?;
        self.sync.wake();
        self.interval()
    }

    /// One read on the server, its answer's bytes. `cancel` stops waiting.
    async fn read_bytes(&self, read: &CampusRead, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
        let (origin, token) = self.remote_parts()?;
        let transport = self.sync.connect(&origin);
        let remote = Remote {
            transport: &transport,
            token: token.expose(),
        };
        tokio::select! {
            answer = remote.core_read(read) => answer.map_err(|error| {
                job_error(error, "서버에 닿지 않아 사이버캠퍼스를 읽지 못했습니다.")
            }),
            _ = client::wait_cancelled(cancel) => Err(reads::CANCELLED.into()),
        }
    }

    async fn read_json<T: DeserializeOwned>(
        &self,
        read: &CampusRead,
        cancel: &AtomicBool,
    ) -> Result<T, String> {
        let bytes = self.read_bytes(read, cancel).await?;
        serde_json::from_slice(&bytes)
            .map_err(|_| "서버의 답을 읽지 못했습니다. 앱과 서버의 판을 확인해 주세요.".into())
    }

    pub(crate) async fn timetable(&self, cancel: &AtomicBool) -> Result<reads::Timetable, String> {
        self.read_json(&CampusRead::Timetable, cancel).await
    }

    pub(crate) async fn materials(
        &self,
        cancel: &AtomicBool,
        course: &str,
    ) -> Result<Vec<pages::MaterialPost>, String> {
        self.read_json(
            &CampusRead::Materials {
                course: course.to_owned(),
            },
            cancel,
        )
        .await
    }

    /// The notifications, each leading where it leads in this device's
    /// archive (the server's notice ids are not this device's).
    pub(crate) async fn notifications(
        &self,
        cancel: &AtomicBool,
    ) -> Result<Vec<NotificationRow>, String> {
        let rows: Vec<NotificationRow> = self.read_json(&CampusRead::Notifications, cancel).await?;
        with_store(self.store(), |store| {
            rows.into_iter()
                .map(|mut row| {
                    row.target = reads::target(
                        store,
                        &pages::Notification {
                            course_key: row.course_key.clone(),
                            item: String::new(),
                            kind: row.kind.clone(),
                            title: row.title.clone(),
                            course: row.course.clone(),
                            posted: row.posted.clone(),
                            read: row.read,
                        },
                    )?;
                    Ok(row)
                })
                .collect()
        })
    }

    /// The syllabus, its page sanitized here again.
    pub(crate) async fn syllabus(
        &self,
        cancel: &AtomicBool,
        course: &str,
    ) -> Result<SyllabusView, String> {
        let mut view: SyllabusView = self
            .read_json(
                &CampusRead::Syllabus {
                    course: course.to_owned(),
                },
                cancel,
            )
            .await?;
        let (html, text, _) = crate::archive::parser::sanitize(
            &view.html,
            &format!("{}/ilos/", super::parser::ORIGIN),
        )?;
        view.html = reads::without_images(&html);
        view.text = text;
        Ok(view)
    }

    /// A file of a course, read on the server, written where the person
    /// picked: what this device's own read writes.
    pub(crate) async fn save_file(
        &self,
        cancel: &AtomicBool,
        course: &str,
        url: &str,
        destination: &Path,
    ) -> Result<SavedFile, String> {
        reads::check_file(course, url, destination)?;
        let file = self
            .read_bytes(
                &CampusRead::File {
                    course: course.to_owned(),
                    url: url.to_owned(),
                },
                cancel,
            )
            .await?;
        reads::write_file(file, destination, cancel).await
    }

    /// This device's files of a course notice that wait on the server:
    /// not downloaded here, named by the server's hash.
    fn waiting(&self, document: i64) -> Result<Vec<ResourceRecord>, String> {
        with_store(self.store(), |store| {
            let waiting: Vec<ResourceRecord> = store
                .pending_resources(document)?
                .into_iter()
                .filter(on_server)
                .collect();
            match waiting.first() {
                Some(first) if store.resource_source(first.id)? == SOURCE_ID => Ok(waiting),
                _ => Ok(Vec::new()),
            }
        })
    }

    /// Downloads one file from the server and keeps it when its bytes have
    /// the hash the server named.
    pub(crate) async fn download(
        &self,
        resource: &ResourceRecord,
        cancel: &AtomicBool,
        total: &AtomicU64,
    ) -> Result<(), String> {
        let hash = resource
            .sha256
            .as_deref()
            .filter(|hash| on_server(resource) && !hash.is_empty())
            .ok_or("서버에 없는 파일입니다.")?;
        self.enabled()?;
        let (origin, token) = self.remote_parts()?;
        let transport = self.sync.connect(&origin);
        let remote = Remote {
            transport: &transport,
            token: token.expose(),
        };
        let mut bound = false;
        let limit = archive_sync::resource_limit(
            resource,
            total.load(std::sync::atomic::Ordering::Acquire),
            &mut bound,
        )?;
        let bytes = tokio::select! {
            answer = remote.file(hash) => answer.map_err(|error| {
                job_error(error, "서버에 닿지 않아 파일을 받지 못했습니다.")
            })?,
            _ = client::wait_cancelled(cancel) => return Err(client::CANCELLED.into()),
        };
        if format!("{:x}", Sha256::digest(&bytes)) != hash {
            return Err("서버가 보낸 파일이 공지에 적힌 것과 달라 저장하지 않았습니다.".into());
        }
        let mime = resource
            .mime
            .clone()
            .or_else(|| Some("application/octet-stream".into()));
        archive_sync::install_resource(
            self.store(),
            self.root,
            cancel,
            resource,
            bytes,
            mime,
            limit,
            total,
        )
        .await
    }

    /// The files of an opened course notice that wait on the server, one at
    /// a time; whether there were any. A failure leaves the file waiting.
    pub(crate) async fn download_waiting(
        &self,
        document: i64,
        cancel: &AtomicBool,
    ) -> Result<bool, String> {
        let waiting = self.waiting(document)?;
        if waiting.is_empty() {
            return Ok(false);
        }
        self.enabled()?;
        let total = AtomicU64::new(0);
        let mut failed = None;
        for resource in &waiting {
            archive_sync::active(cancel)?;
            if let Err(error) = self.download(resource, cancel, &total).await {
                failed.get_or_insert(error);
            }
        }
        failed.map_or(Ok(true), Err)
    }
}

/// A file a course notice's record named and this device has not
/// downloaded yet (`records::course_notices`'s hint).
pub(crate) fn on_server(resource: &ResourceRecord) -> bool {
    matches!(resource.status.as_str(), "pending" | "failed")
        && resource
            .sha256
            .as_deref()
            .is_some_and(crate::device_sync::records::is_sha256)
}

/// The scheduler's question before it fetches the source: the account's
/// login is on the server (as last heard), so this device does not.
pub(crate) fn fetched_by_server(connector: &Connector) -> bool {
    connector.server.on_server() == Some(true)
}

#[cfg(test)]
#[path = "server_tests.rs"]
mod tests;
