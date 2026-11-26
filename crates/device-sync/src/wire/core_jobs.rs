//! Server jobs (PHASE8-PLAN §2.2 "서버 작업 요청", DECISIONS D84): what a
//! device of an account asks the account's core, and the core's answers. The
//! supervisor carries them over the core's link (`super::core_link`) without
//! reading them, one job of an account at a time, a request body of at most
//! [`MAX_JOB_BODY_BYTES`], and an answer within [`JOB_DEADLINE`].
//!
//! * `GET /v1/core/status`: [`CoreStatus`], what the core's jobs do now.
//! * `POST /v1/core/cybercampus/refresh`: no body. Starts a fetch from
//!   eClass and answers [`CybercampusJob`] at once; progress is in the
//!   status. It starts nothing while the key, the login or the switches are
//!   missing, and the answer says which.
//! * `POST /v1/core/cybercampus/read`: [`CampusRead`], one of the reads the
//!   person starts (DECISIONS U35). The core reads and answers what the app's
//!   read answers, as JSON, or a file's bytes; it keeps none of it.
//! * `GET /v1/files/<sha256>`: the bytes of a file of the account's course
//!   notices (`course_notice`'s `files`), as the core downloaded it. Any
//!   other hash is 404.
//!
//! A job that ran and failed answers 502 `job_failed` with the core's
//! sentence for the person (Korean) as the message.

// A length of time only: the crate reads no clock (`tests/purity.rs`).
use core::time::Duration;

use serde::{Deserialize, Serialize};

/// The largest request body of a server job.
pub const MAX_JOB_BODY_BYTES: usize = 64 * 1024;
/// How long the supervisor waits for a job's answer.
pub const JOB_DEADLINE: Duration = Duration::from_secs(60);
/// The largest file `GET /v1/files/<sha256>` answers: the largest file a
/// device downloads itself.
pub const MAX_FILE_BYTES: usize = 64 << 20;

/// Where the core's 사이버캠퍼스 stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CybercampusState {
    /// The 사이버캠퍼스 extension is off, or its source not subscribed, in the
    /// account's settings.
    Off,
    /// No device has put the eClass login on the server.
    NoLogin,
    /// The login is here, sealed, and no device has supplied the account
    /// key since the core started (열쇠를 기다리는 중).
    WaitingForKey,
    /// eClass refused the login: nothing is tried again until a device puts
    /// it again.
    Rejected,
    /// Ready; it fetches on its interval ([`CybercampusJob::interval_minutes`])
    /// or when a device asks.
    Idle,
    /// Fetching now.
    Running,
}

/// The core's 사이버캠퍼스 job: the answer to a refresh, and part of
/// [`CoreStatus`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CybercampusJob {
    pub state: CybercampusState,
    /// Why it does not fetch, or why the last fetch failed: the sentence the
    /// device shows (Korean).
    pub problem: Option<String>,
    /// What it does now, while running (Korean).
    pub message: Option<String>,
    /// How often it fetches by itself (the account's `server_settings`);
    /// none when only a device's refresh starts it.
    pub interval_minutes: Option<u32>,
    /// When the last fetch started and when one last succeeded (RFC 3339).
    pub last_attempt_at: Option<String>,
    pub last_success_at: Option<String>,
}

/// The answer to `GET /v1/core/status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreStatus {
    /// Whether the core holds the account key.
    pub key_held: bool,
    pub cybercampus: CybercampusJob,
}

/// The body of `POST /v1/core/cybercampus/read`: a read the person started
/// on a device (DECISIONS U35). Course keys are eClass's (`KJKEY`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "read", rename_all = "snake_case")]
pub enum CampusRead {
    /// Every current course's lecture time, as the app's timetable read.
    Timetable,
    /// A course's 강의자료.
    Materials { course: String },
    /// The notification list of all courses.
    Notifications,
    /// A course's 강의계획서.
    Syllabus { course: String },
    /// One file of a course's 강의자료 or 강의계획서: its bytes.
    File { course: String, url: String },
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn job_bodies_read_and_write_as_named() {
        for (read, text) in [
            (CampusRead::Timetable, r#"{"read":"timetable"}"#),
            (
                CampusRead::Materials {
                    course: "A2026".into(),
                },
                r#"{"read":"materials","course":"A2026"}"#,
            ),
            (CampusRead::Notifications, r#"{"read":"notifications"}"#),
            (
                CampusRead::File {
                    course: "A2026".into(),
                    url: "https://eclass.sogang.ac.kr/ilos/co/efile_download.acl?X=1".into(),
                },
                r#"{"read":"file","course":"A2026","url":"https://eclass.sogang.ac.kr/ilos/co/efile_download.acl?X=1"}"#,
            ),
        ] {
            assert_eq!(serde_json::to_string(&read).unwrap(), text);
            assert_eq!(serde_json::from_str::<CampusRead>(text).unwrap(), read);
        }
        assert!(serde_json::from_str::<CampusRead>(r#"{"read":"submit"}"#).is_err());
        let status = CoreStatus {
            key_held: false,
            cybercampus: CybercampusJob {
                state: CybercampusState::WaitingForKey,
                problem: Some("열쇠를 기다리는 중입니다.".into()),
                message: None,
                interval_minutes: Some(60),
                last_attempt_at: None,
                last_success_at: Some("2026-11-26T01:00:00Z".into()),
            },
        };
        let text = serde_json::to_string(&status).unwrap();
        assert!(text.contains(r#""state":"waiting_for_key""#), "{text}");
        assert_eq!(serde_json::from_str::<CoreStatus>(&text).unwrap(), status);
    }
}
