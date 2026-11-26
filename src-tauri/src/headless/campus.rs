//! The server's 사이버캠퍼스 (PHASE8-PLAN §2.1 "어디서 도는가", §2.2, K3): a
//! server's core fetches the account's eClass with the login a device put
//! on the server, through the same connector, session, routes and pace as a
//! device (`archive/cybercampus`), each request after the supervisor's turn
//! (`school.rs`). It fetches on the account's interval
//! (`server_settings.cybercampus_interval_minutes`, none by default) and when
//! a device asks (`POST /v1/core/cybercampus/refresh`); it runs the reads a
//! person starts on a device and answers what they read, keeping none of it
//! (`POST /v1/core/cybercampus/read`, DECISIONS U35); and it gives the
//! account's devices the files of its course notices by hash
//! (`GET /v1/files/<sha256>`). Nothing is fetched while the account's
//! settings have 사이버캠퍼스 off, no device put the login, the key is not
//! here (열쇠 기다림), or eClass refused the login (until a device puts it
//! again); the status says which (`GET /v1/core/status`). The bodies are
//! `rhythm_device_sync::wire::core_jobs`'s.
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use rhythm_device_sync::wire::core_jobs::{
    CampusRead, CoreStatus, CybercampusJob, CybercampusState, MAX_FILE_BYTES,
};
use rhythm_device_sync::wire::{ErrorBody, ErrorCode};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::sync::Notify;

use super::alerts::{self, Alerts};
use super::school::School;
use super::{AccountSecrets, JobAnswer, Method, CYBERCAMPUS_SECRET, WAITING_FOR_KEY};
use crate::archive::cybercampus::{client, reads, SOURCE_ID};
use crate::archive::model::SourceInfo;
use crate::archive::sync::with_store;
use crate::state::Core;
use crate::storage::server_alerts::TaskKey;

/// How often the core looks whether a fetch is due.
const LOOK: Duration = Duration::from_secs(60);
/// How long a fetch's end is waited for between looks at its outcome.
const OUTCOME_LOOK: Duration = Duration::from_secs(1);
const OFF: &str = "계정 설정에서 사이버캠퍼스가 꺼져 있어 서버가 가져오지 않습니다.";
const NO_LOGIN: &str = "사이버캠퍼스 로그인을 서버에 맡기지 않았습니다.";

/// The core's 사이버캠퍼스.
pub(super) struct Campus {
    core: Arc<Core>,
    school: Arc<School>,
    secrets: Arc<AccountSecrets>,
    wake: Notify,
    /// Notified when a fetch ends: the classifier looks for new notices.
    fetched: Arc<Notify>,
    /// Told what a fetch brought: the account's phones hear of it.
    alerts: Arc<Alerts>,
}

/// The 과제·마감 items before a fetch; none before the first, which only
/// archives what is there.
type Before = Option<HashSet<TaskKey>>;

impl Campus {
    pub(super) fn new(
        core: Arc<Core>,
        school: Arc<School>,
        secrets: Arc<AccountSecrets>,
        fetched: Arc<Notify>,
        alerts: Arc<Alerts>,
    ) -> Self {
        Self {
            core,
            school,
            secrets,
            wake: Notify::new(),
            fetched,
            alerts,
        }
    }

    /// The key came: a fetch that is due runs now.
    pub(super) fn wake(&self) {
        self.wake.notify_one();
    }

    /// A device put the login again: eClass's earlier refusal no longer
    /// holds, and the session starts anew.
    pub(super) fn login_changed(self: &Arc<Self>) {
        let campus = self.clone();
        crate::runtime::spawn(async move {
            campus.core.archive.cybercampus.session.reset().await;
            campus.wake();
        });
    }

    /// The login or the key went: what runs stops, and the session's cookies
    /// go with it.
    pub(super) fn login_gone(self: &Arc<Self>) {
        self.core.archive.cancel();
        self.core.archive.cybercampus.session.reads.cancel();
        let campus = self.clone();
        crate::runtime::spawn(async move {
            campus.core.archive.cybercampus.session.reset().await;
        });
    }

    /// The 사이버캠퍼스 source as the account's settings have it.
    fn source(&self) -> Result<(bool, Option<SourceInfo>), String> {
        with_store(&self.core.store, |store| {
            Ok((
                store.enabled(crate::extensions::CYBERCAMPUS)?,
                store
                    .sources()?
                    .into_iter()
                    .find(|source| source.definition.id == SOURCE_ID),
            ))
        })
    }

    /// Where it stands, and why it does not fetch.
    fn state(
        &self,
        enabled: bool,
        source: Option<&SourceInfo>,
    ) -> (CybercampusState, Option<String>) {
        if !enabled || !source.is_some_and(|source| source.subscribed) {
            return (CybercampusState::Off, Some(OFF.into()));
        }
        if !self.secrets.has(CYBERCAMPUS_SECRET) {
            return (CybercampusState::NoLogin, Some(NO_LOGIN.into()));
        }
        if self.secrets.key().is_none() {
            return (
                CybercampusState::WaitingForKey,
                Some(WAITING_FOR_KEY.into()),
            );
        }
        if self.core.archive.cybercampus.session.rejected() {
            return (CybercampusState::Rejected, Some(client::REJECTED.into()));
        }
        if self
            .core
            .archive
            .status()
            .is_ok_and(|status| status.running)
        {
            return (CybercampusState::Running, None);
        }
        let failed = source
            .filter(|source| source.status == "failed")
            .and_then(|source| source.last_error.clone());
        (CybercampusState::Idle, failed)
    }

    pub(super) fn status(&self) -> Result<CybercampusJob, String> {
        let (enabled, source) = self.source()?;
        let (state, problem) = self.state(enabled, source.as_ref());
        let interval = with_store(&self.core.store, |store| store.server_settings())?
            .cybercampus_interval_minutes;
        Ok(CybercampusJob {
            state,
            problem,
            message: (state == CybercampusState::Running)
                .then(|| self.core.archive.status().ok().map(|status| status.message))
                .flatten(),
            interval_minutes: interval,
            last_attempt_at: source
                .as_ref()
                .and_then(|source| source.last_attempt.clone()),
            last_success_at: source.and_then(|source| source.last_success),
        })
    }

    /// Whether the account's interval has passed since the last fetch began.
    fn due(&self) -> Result<bool, String> {
        let status = self.status()?;
        let (CybercampusState::Idle, Some(minutes)) = (status.state, status.interval_minutes)
        else {
            return Ok(false);
        };
        let Some(last) = status
            .last_attempt_at
            .and_then(|at| chrono::DateTime::parse_from_rfc3339(&at).ok())
        else {
            return Ok(true);
        };
        let elapsed = chrono::Utc::now().signed_duration_since(last);
        Ok(elapsed >= chrono::Duration::minutes(i64::from(minutes)))
    }

    /// Fetches when due, until the core stops.
    pub(super) async fn run(self: Arc<Self>) {
        loop {
            if self.due().unwrap_or(false) {
                match self.start() {
                    Ok((task, before)) => self.finish(task, before).await,
                    Err(error) => {
                        eprintln!("사이버캠퍼스: 가져오기를 시작하지 못했습니다: {error}")
                    }
                }
            }
            tokio::select! {
                () = self.wake.notified() => {}
                () = tokio::time::sleep(LOOK) => {}
            }
        }
    }

    /// Starts a fetch of the source through the archive's controller, as a
    /// device's 예약 does, with the 과제·마감 items before it.
    fn start(&self) -> Result<(u64, Before), String> {
        let before = with_store(&self.core.store, |store| {
            Ok(if store.seed_complete(SOURCE_ID)? {
                Some(store.server_task_keys()?)
            } else {
                None
            })
        })?;
        self.core
            .archive
            .start_tracked_with_transport(
                self.core.store.clone(),
                self.core.data_root.clone(),
                self.school.clone(),
                Some(vec![SOURCE_ID.to_owned()]),
                "incremental".into(),
            )
            .map(|(_, task)| (task, before))
    }

    /// Waits for the fetch `task` to end. Its words stay out of the log: a
    /// course's name is the account's.
    async fn finish(&self, task: u64, before: Before) {
        let outcome = loop {
            match self.core.archive.take_task_outcome(task) {
                Ok(Some(outcome)) => break Some(outcome),
                Ok(None) => {}
                Err(_) => break None,
            }
            tokio::select! {
                _ = self.core.archive.task_completion_notified(task) => {}
                () = tokio::time::sleep(OUTCOME_LOOK) => {}
            }
        };
        match outcome {
            Some(outcome) if outcome.result.is_ok() => eprintln!("사이버캠퍼스: 가져왔습니다"),
            Some(outcome) if outcome.cancelled => eprintln!("사이버캠퍼스: 가져오기를 멈췄습니다"),
            _ => eprintln!("사이버캠퍼스: 가져오지 못했습니다"),
        }
        // What it stored, even in part, waits for its class, and the
        // account's phones hear of what is new.
        self.fetched.notify_one();
        match with_store(&self.core.store, |store| {
            alerts::tasks_since(store, before.as_ref())
        }) {
            Ok(tasks) => self.alerts.tasks_arrived(tasks),
            Err(error) => eprintln!("사이버캠퍼스: 새 과제를 확인하지 못했습니다: {error}"),
        }
        self.alerts.wake();
    }

    /// 새로고침: starts a fetch when one can run, and says where it stands.
    fn refresh(self: &Arc<Self>) -> Result<CybercampusJob, String> {
        if self.status()?.state == CybercampusState::Idle {
            let (task, before) = self.start()?;
            let campus = self.clone();
            crate::runtime::spawn(async move { campus.finish(task, before).await });
        }
        self.status()
    }

    /// One server job.
    pub(super) async fn job(
        self: &Arc<Self>,
        method: Method,
        path: &str,
        body: &[u8],
    ) -> JobAnswer {
        let answered = match (method, path) {
            (Method::Get, "/v1/core/status") => self.status().map(|cybercampus| {
                json(
                    200,
                    &CoreStatus {
                        key_held: self.secrets.key().is_some(),
                        cybercampus,
                    },
                )
            }),
            (Method::Post, "/v1/core/cybercampus/refresh") => {
                self.refresh().map(|status| json(200, &status))
            }
            (Method::Post, "/v1/core/cybercampus/read") => Ok(self.read(body).await),
            (Method::Get, path) if path.starts_with("/v1/files/") => {
                Ok(self.file(&path["/v1/files/".len()..]))
            }
            _ => Ok(error(ErrorCode::NotFound, "no such server job")),
        };
        answered.unwrap_or_else(|reason| error(ErrorCode::JobFailed, &reason))
    }

    /// A read the person started on a device: what the device's read would
    /// answer, as JSON, or a file's bytes.
    async fn read(&self, body: &[u8]) -> JobAnswer {
        let Ok(read) = serde_json::from_slice::<CampusRead>(body) else {
            return error(ErrorCode::InvalidRequest, "the body is not a read");
        };
        let (enabled, source) = match self.source() {
            Ok(found) => found,
            Err(reason) => return error(ErrorCode::JobFailed, &reason),
        };
        match self.state(enabled, source.as_ref()) {
            (CybercampusState::Idle, _) => {}
            (CybercampusState::Running, _) => return error(ErrorCode::JobFailed, reads::BUSY),
            (_, problem) => return error(ErrorCode::JobFailed, &problem.unwrap_or_default()),
        }
        let core = &self.core;
        let (running, _turn) = match reads::admit(core).await {
            Ok(admitted) => admitted,
            Err(reason) => return error(ErrorCode::JobFailed, &reason),
        };
        let connector = &core.archive.cybercampus;
        let school = &*self.school;
        let flag = running.flag();
        let answered = match read {
            CampusRead::Timetable => reads::timetable(connector, school, flag)
                .await
                .map(|value| json(200, &value)),
            CampusRead::Materials { course } => reads::materials(connector, school, flag, &course)
                .await
                .map(|value| json(200, &value)),
            CampusRead::Notifications => {
                // The day in Korea, where eClass's times are.
                let today = (chrono::Utc::now() + chrono::Duration::hours(9)).date_naive();
                reads::notifications(connector, school, flag, &core.store, today)
                    .await
                    .map(|value| json(200, &value))
            }
            CampusRead::Syllabus { course } => reads::syllabus(connector, school, flag, &course)
                .await
                .map(|value| json(200, &value)),
            CampusRead::File { course, url } => {
                reads::file_bytes(connector, school, flag, &course, &url)
                    .await
                    .map(|bytes| JobAnswer {
                        status: 200,
                        content_type: Some("application/octet-stream".into()),
                        body: bytes,
                    })
            }
        };
        answered.unwrap_or_else(|reason| error(ErrorCode::JobFailed, &reason))
    }

    /// A file of the account's course notices, by its SHA-256: only one the
    /// core downloaded for a notice of 사이버캠퍼스 outside 휴지통, whose bytes
    /// still have that hash, and no larger than a device downloads.
    fn file(&self, hash: &str) -> JobAnswer {
        let missing = || error(ErrorCode::NotFound, "no such file");
        if hash.len() != 64
            || !hash
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return missing();
        }
        let Ok(Some((path, mime))) =
            with_store(&self.core.store, |store| store.cybercampus_file(hash))
        else {
            return missing();
        };
        let path = self.core.data_root.join(path);
        let small = std::fs::metadata(&path)
            .is_ok_and(|metadata| metadata.is_file() && metadata.len() <= MAX_FILE_BYTES as u64);
        let Some(bytes) = small.then(|| std::fs::read(&path).ok()).flatten() else {
            return missing();
        };
        if format!("{:x}", Sha256::digest(&bytes)) != hash {
            return missing();
        }
        JobAnswer {
            status: 200,
            content_type: Some(mime.unwrap_or_else(|| "application/octet-stream".into())),
            body: bytes,
        }
    }
}

fn json<T: Serialize>(status: u16, value: &T) -> JobAnswer {
    match serde_json::to_vec(value) {
        Ok(body) => JobAnswer {
            status,
            content_type: None,
            body,
        },
        Err(_) => error(ErrorCode::Internal, "the answer did not encode"),
    }
}

/// An error answer as the server words its own: the code and a message
/// (for a failed job, the core's sentence for the person).
fn error(code: ErrorCode, message: &str) -> JobAnswer {
    JobAnswer {
        status: code.status(),
        content_type: None,
        body: serde_json::to_vec(&ErrorBody {
            code,
            message: message.to_owned(),
        })
        .unwrap_or_default(),
    }
}
