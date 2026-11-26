//! The error every `planner_*` command returns (PHASE2-PLAN §2.3):
//! `{ code, message, issues: [{ path, message }] }`. `code` is the core's
//! `ProblemCode` name (`version_conflict`, …) or `internal_error`; the
//! Korean `message` and issue messages are made here and nowhere else.
//! Messages never repeat user text, and a storage failure logs only its kind.
use ohmydate_app::capture::{CaptureError, CaptureFailure, CaptureKind};
use ohmydate_app::decomposition::DecompositionError;
use ohmydate_app::notice_intake::NoticeError;
use ohmydate_app::AppError;
use ohmydate_domain::{DomainError, IntakeField, ProblemCode, SuppressionCause, ValidationIssue};
use serde::Serialize;

use super::model::{field_name, PlannerViolation};
use crate::assistant::jobs::Waited;
use crate::assistant::{AbortCause, Manual};
use crate::storage::ai_jobs::JobError;

/// One field the request has to change. `path` names the field in the
/// command's snake_case payload (`title`, `/rules/0/end_local`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerIssue {
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerError {
    pub code: &'static str,
    pub message: String,
    pub issues: Vec<PlannerIssue>,
    /// The broken schedule rules of a `constraint_violation`; left out of
    /// every other error.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub violations: Vec<PlannerViolation>,
    /// Whole seconds until a held-back replan request may be made again (at
    /// least 1); only on a `replan_suppressed`, left out of every other error.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_sec: Option<u64>,
}

const STORE_FAILED: &str = "계획 데이터를 저장하지 못했습니다.";
const CHECK_INPUT: &str = "입력값을 확인해 주세요.";
const PROPOSAL_BREAKS_RULES: &str =
    "이렇게 바꾸면 다른 일정이나 시간 조건과 맞지 않습니다. 다른 길이나 날짜를 골라 주세요.";
const REPLAN_BREAKS_RULES: &str =
    "이 제안대로 바꾸면 다른 일정이나 시간 조건과 맞지 않습니다. 다시 맞추기를 다시 요청해 주세요.";

impl PlannerError {
    fn new(code: ProblemCode, message: impl Into<String>) -> Self {
        Self {
            code: code.as_str(),
            message: message.into(),
            issues: Vec::new(),
            violations: Vec::new(),
            retry_after_sec: None,
        }
    }

    /// A write while the `planner` extension is off.
    pub fn disabled() -> Self {
        Self::new(ProblemCode::Forbidden, "계획 확장 기능이 꺼져 있습니다.")
    }

    /// A term, timetable or 학기 settings write while the `semester`
    /// extension is off (`planner` is on).
    pub fn semester_disabled() -> Self {
        Self::new(ProblemCode::Forbidden, "학기 확장 기능이 꺼져 있습니다.")
    }

    /// A refused timetable: as any other error, but a row naming a class
    /// that is not in the timetable points back to the timetable.
    pub fn timetable(error: AppError) -> Self {
        match error {
            AppError::Domain(DomainError::NotFound {
                resource: "commitment",
                ..
            }) => Self::new(
                ProblemCode::NotFound,
                "시간표에 없는 수업이 들어 있습니다. 시간표를 다시 불러온 뒤 저장해 주세요.",
            ),
            error => error.into(),
        }
    }

    /// 시험 준비 while its switch in 설정 › 학기 is off (`planner` and
    /// `semester` are on).
    pub fn exam_prep_disabled() -> Self {
        Self::new(
            ProblemCode::Forbidden,
            "시험 준비가 꺼져 있습니다. 설정 › 학기에서 켜 주세요.",
        )
    }

    /// A refused 시험 준비: as any other error, but the only appointments it
    /// looks up are the exams, so a missing one is called an exam.
    pub fn exam_reviews(error: AppError) -> Self {
        match error {
            AppError::Domain(DomainError::NotFound {
                resource: "commitment",
                ..
            }) => Self::new(
                ProblemCode::NotFound,
                "고른 시험을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.",
            ),
            error => error.into(),
        }
    }

    /// A failure outside the planner whose message is already Korean (the
    /// operation gate, the store lock).
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ProblemCode::InternalError, message)
    }

    /// Rhythm's own storage failed (the extension flag); the detail is logged.
    pub fn storage(error: String) -> Self {
        Self::internal(crate::storage_error(error))
    }

    /// A refused template save (DECISIONS D30): as any other error, but the
    /// rules a draft is approved by, which the goal's tasks broke, are worded
    /// for the goal, and the first of them is the message.
    pub fn template_save(error: AppError) -> Self {
        let outline: Vec<Option<&'static str>> = match &error {
            AppError::Domain(DomainError::ValidationFailed(issues)) => issues
                .iter()
                .map(|issue| template_outline_message(&issue.path, &issue.message))
                .collect(),
            _ => Vec::new(),
        };
        let mut error = Self::from(error);
        if outline.iter().any(Option::is_some) {
            for (issue, message) in error.issues.iter_mut().zip(outline) {
                if let Some(message) = message {
                    issue.message = message.to_owned();
                }
            }
            if let Some(first) = error.issues.first() {
                error.message = first.message.clone();
            }
        }
        error
    }

    /// A refused today proposal or its approval: as any other error, but
    /// broken schedule rules ask for another change, not another candidate.
    pub fn today_proposal(error: AppError) -> Self {
        let mut error = Self::from(error);
        if error.code == ProblemCode::ConstraintViolation.as_str() {
            error.message = PROPOSAL_BREAKS_RULES.into();
        }
        error
    }

    /// A refused replan command: as any other error, but an edit of a
    /// proposal's blocks and broken schedule rules point back to the
    /// proposal (reload it, or ask again), not to the plan's candidates.
    pub fn replan(error: impl Into<AppError>) -> Self {
        match error.into() {
            AppError::Domain(DomainError::ValidationFailed(issues)) => {
                let issues: Vec<PlannerIssue> = issues.iter().map(replan_issue).collect();
                let message = match issues.as_slice() {
                    [only] => only.message.clone(),
                    _ => CHECK_INPUT.into(),
                };
                Self {
                    issues,
                    ..Self::new(ProblemCode::ValidationFailed, message)
                }
            }
            error => {
                let mut error = Self::from(error);
                if error.code == ProblemCode::ConstraintViolation.as_str() {
                    error.message = REPLAN_BREAKS_RULES.into();
                }
                error
            }
        }
    }
}

impl From<DomainError> for PlannerError {
    fn from(error: DomainError) -> Self {
        let code = error.code();
        match error {
            DomainError::NotFound { resource, .. } => Self::new(
                code,
                match resource {
                    "task" => "할 일을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.",
                    "project" => "폴더를 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.",
                    "intake session" => {
                        "계획 세우기 기록을 찾을 수 없습니다. 처음부터 다시 시작해 주세요."
                    }
                    "decomposition draft" => "아직 단계 초안이 없습니다. 질문에 먼저 답해 주세요.",
                    "goal" => "목표를 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.",
                    "plan" => "계획을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.",
                    "plan candidate" => {
                        "고른 일정안이 그사이 다시 만들어졌습니다. 일정안을 다시 불러와 주세요."
                    }
                    "schedule block" => "블록을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.",
                    "work session" => {
                        "집중 기록을 찾을 수 없습니다. 최신 상태를 불러온 뒤 다시 시도해 주세요."
                    }
                    "active plan" => "승인한 계획이 없습니다. 먼저 계획을 세워 주세요.",
                    "commitment" => "약속을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.",
                    "term" => "학기를 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.",
                    "today proposal" => {
                        "제안을 찾을 수 없습니다. 오늘을 다시 불러온 뒤 다시 제안해 주세요."
                    }
                    "document" => "노트를 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.",
                    "document link" => "연결을 찾을 수 없습니다. 노트를 다시 불러와 주세요.",
                    "estimation feedback" => {
                        "학습에 쓴 기록을 찾을 수 없습니다. 내 패턴을 다시 불러와 주세요."
                    }
                    "task template" => "고른 틀을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.",
                    "replan proposal" => {
                        "다시 맞추기 제안을 찾을 수 없습니다. 제안을 다시 불러와 주세요."
                    }
                    _ => "항목을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.",
                },
            ),
            DomainError::VersionConflict { .. } => Self::new(
                code,
                "그사이 다른 곳에서 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요.",
            ),
            DomainError::AvailabilityChanged { .. } => Self::new(
                code,
                "그사이 가용 시간이 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요.",
            ),
            DomainError::ValidationFailed(issues) => {
                let issues: Vec<PlannerIssue> = issues.iter().map(issue).collect();
                let message = match issues.as_slice() {
                    [only] => only.message.clone(),
                    _ => CHECK_INPUT.into(),
                };
                Self {
                    code: code.as_str(),
                    message,
                    issues,
                    violations: Vec::new(),
                    retry_after_sec: None,
                }
            }
            DomainError::DependencyCycle(_) => Self::new(
                code,
                "할 일끼리 서로를 기다리게 됩니다. 먼저 할 일을 다시 골라 주세요.",
            ),
            DomainError::IdempotencyMismatch => Self::new(code, CHECK_INPUT),
            DomainError::IllegalTransition(reason) => Self::new(code, transition_message(&reason)),
            DomainError::ConstraintViolation(violations) => Self {
                violations: violations.iter().map(PlannerViolation::from).collect(),
                ..Self::new(
                    code,
                    "일정이 다른 일정이나 시간 조건과 맞지 않습니다. 일정안을 다시 만들어 주세요.",
                )
            },
            DomainError::ActiveSessionExists => Self::new(
                code,
                "이미 집중 중인 세션이 있습니다. 그 세션을 먼저 멈추거나 끝내 주세요.",
            ),
            DomainError::SessionStateConflict(reason) => {
                Self::new(code, session_state_message(&reason))
            }
            DomainError::ProposalStateConflict(reason) => {
                Self::new(code, proposal_state_message(&reason))
            }
            DomainError::ReplanSuppressed {
                cause,
                retry_after_sec,
            } => Self {
                retry_after_sec: Some(retry_after_sec),
                ..Self::new(
                    code,
                    match cause {
                        SuppressionCause::Suppressed => {
                            "이 계획에서 같은 이유의 제안을 거절한 지 하루가 지나지 않았습니다. 나중에 다시 요청해 주세요."
                        }
                        SuppressionCause::DailyCap => {
                            "오늘은 다시 맞추기 제안을 더 받을 수 없습니다. 내일 다시 요청해 주세요."
                        }
                    },
                )
            },
        }
    }
}

impl From<AppError> for PlannerError {
    fn from(error: AppError) -> Self {
        match error {
            AppError::Domain(error) => error.into(),
            AppError::IdempotencyInProgress => Self::new(
                ProblemCode::IdempotencyInProgress,
                "앞선 요청을 처리하고 있습니다. 잠시 뒤 다시 시도해 주세요.",
            ),
            AppError::Store(error) => {
                eprintln!(
                    "Planner: 저장소 오류 {} {:?}",
                    error.kind(),
                    error.sqlite_code()
                );
                Self::internal(STORE_FAILED)
            }
        }
    }
}

/// The Korean message of a refused transition, by the core's (English,
/// user-text-free) reason.
fn transition_message(reason: &str) -> &'static str {
    let says = |text: &str| reason.contains(text);
    if says("read-only") {
        return "Google 캘린더에서 가져온 약속은 여기서 바꾸거나 지울 수 없습니다.";
    }
    if says("already promoted") {
        return "이 할 일의 설명은 이미 노트로 옮겼습니다. 그 노트를 고쳐 주세요.";
    }
    if says("already prepares") {
        return "이미 준비를 시작한 시험입니다. 만들어 둔 할 일로 계획을 세워 주세요.";
    }
    if says("no replan candidate") {
        return "지금 가용 시간으로는 다시 맞출 일정을 만들 수 없습니다. 가용 시간이나 계획 기간을 확인해 주세요.";
    }
    // A today proposal's reasons come first, before a block lock's.
    if says("already approved") {
        "이미 승인한 제안입니다. 오늘을 다시 불러와 주세요."
    } else if says("proposal has expired") {
        "만든 지 하루가 지난 제안입니다. 다시 제안해 주세요."
    } else if says("since the proposal") {
        "그사이 계획이 바뀌었습니다. 오늘을 다시 불러온 뒤 다시 제안해 주세요."
    } else if says("already started") {
        "이미 시작한 블록은 잠그거나 풀 수 없습니다."
    } else if says("active plan") {
        "승인한 계획의 블록만 잠그거나 풀 수 있습니다."
    } else if says("locked or unlocked") {
        "끝났거나 바뀐 블록은 잠그거나 풀 수 없습니다."
    } else if says("in scope") || says("scoped task") || says("no longer schedulable") {
        "계획에 넣은 할 일이 그사이 삭제되었거나 끝났습니다. 계획을 다시 세워 주세요."
    } else {
        "지금 상태에서는 할 수 없는 작업입니다."
    }
}

/// The Korean message of a refused replan proposal (409
/// `proposal_state_conflict`), by the core's (English, user-text-free)
/// reason.
fn proposal_state_message(reason: &str) -> &'static str {
    let says = |text: &str| reason.contains(text);
    // "the proposal is <state>, not pending" first: "approved" also appears
    // in "the plan has no approved version to replan".
    if says("is approved") {
        "이미 승인한 제안입니다. 제안을 다시 불러와 주세요."
    } else if says("is rejected") {
        "이미 거절한 제안입니다. 제안을 다시 불러와 주세요."
    } else if says("is superseded") {
        "새 제안으로 바뀐 제안입니다. 제안을 다시 불러와 주세요."
    } else if says("is expired") {
        "기한이 지났거나 그사이 계획이 바뀐 제안입니다. 다시 맞추기를 다시 요청해 주세요."
    } else if says("has expired") {
        "만든 지 하루가 지난 제안입니다. 다시 맞추기를 다시 요청해 주세요."
    } else if says("no approved version") {
        "승인한 일정이 없는 계획은 다시 맞출 수 없습니다. 먼저 일정을 승인해 주세요."
    } else if says("version changed") {
        "그사이 계획이 바뀌었습니다. 다시 맞추기를 다시 요청해 주세요."
    } else if says("already started") {
        "제안한 블록 가운데 이미 시작 시각이 지난 것이 있습니다. 다시 맞추기를 다시 요청해 주세요."
    } else if says("no longer schedulable") {
        "제안에 든 할 일이 그사이 끝났거나 삭제되었습니다. 다시 맞추기를 다시 요청해 주세요."
    } else if says("already exists") {
        "같은 이유로 기다리는 제안이 이미 있습니다. 그 제안을 먼저 확인해 주세요."
    } else {
        "이미 처리했거나 그사이 계획이 바뀐 제안입니다. 제안을 다시 불러와 주세요."
    }
}

/// The Korean message of a refused session event or review, by the core's
/// (English, user-text-free) reason.
fn session_state_message(reason: &str) -> &'static str {
    if reason.contains("already has a review") {
        "이미 회고를 남긴 집중입니다."
    } else if reason.contains("only a completed session") {
        "끝낸 집중만 회고할 수 있습니다."
    } else {
        "지금 세션 상태에서는 할 수 없는 작업입니다. 최신 상태를 불러온 뒤 다시 시도해 주세요."
    }
}

/// The core names fields as its HTTP contract spells them (`dueAt`,
/// `/prefs/maxDailyFocusMin`); the commands take snake_case.
fn wire_path(path: &str) -> String {
    if path == "origin.ref" {
        return "origin.reference".into();
    }
    let mut wire = String::with_capacity(path.len() + 4);
    for character in path.chars() {
        if character.is_ascii_uppercase() {
            wire.push('_');
            wire.push(character.to_ascii_lowercase());
        } else {
            wire.push(character);
        }
    }
    wire
}

fn issue(issue: &ValidationIssue) -> PlannerIssue {
    let path = wire_path(&issue.path);
    let message = issue_message(&path, &issue.message).into();
    PlannerIssue { path, message }
}

/// The Korean message of one issue, by the field it names and the core's
/// (English, user-text-free) explanation.
fn issue_message(path: &str, english: &str) -> &'static str {
    let field = path
        .rsplit(['/', '.'])
        .next()
        .unwrap_or(path)
        .trim_start_matches('/');
    let says = |text: &str| english.contains(text);
    if path.starts_with("origin") {
        return "연결된 원문 정보가 올바르지 않습니다.";
    }
    if path.starts_with("session") {
        return if says("exceed") {
            "한 번에 작업할 최소 시간이 최대 시간보다 길 수 없습니다."
        } else {
            "한 번에 작업할 시간은 1분에서 1,440분 사이로 정해 주세요."
        };
    }
    if path.starts_with("/prefs") {
        return match field {
            "day_start_local" if says("before 24:00") => {
                "하루 시작 시각은 24:00보다 일러야 합니다."
            }
            "day_start_local" | "day_end_local" => "하루의 시작과 끝 시각을 확인해 주세요.",
            "risk_level" => "위험 수준을 확인해 주세요.",
            _ => "분 단위 값은 0에서 100,000 사이로 정해 주세요.",
        };
    }
    // Before the term paths: the first day of study shares `/start_date`
    // with a term's.
    if let Some(message) = exam_issue_message(path, english) {
        return message;
    }
    // Before the intake paths: saving a template shares `/goal_id` with them.
    if let Some(message) = template_issue_message(path, english) {
        return message;
    }
    if let Some(message) = intake_issue_message(path, field, english) {
        return message;
    }
    // Before the appointment paths: a timetable class's refusals share
    // `/start_at` and `/rrule` with them, a term's `/title` too.
    if let Some(message) = semester_issue_message(path, english) {
        return message;
    }
    // Before the plan paths: an appointment window shares `/to` with them.
    if let Some(message) = commitment_issue_message(path, english) {
        return message;
    }
    if let Some(message) = note_issue_message(path, english) {
        return message;
    }
    if let Some(message) = capture_issue_message(path, english) {
        return message;
    }
    if let Some(message) = replan_issue_message(path, english) {
        return message;
    }
    // Before the plan paths: a reset's scope shares `/scope` with them.
    if let Some(message) = estimation_issue_message(path, english) {
        return message;
    }
    if let Some(message) = plan_issue_message(path, english) {
        return message;
    }
    if let Some(message) = proposal_issue_message(path, english) {
        return message;
    }
    if let Some(message) = focus_issue_message(path, english) {
        return message;
    }
    if path.starts_with("/rules") || path.starts_with("/exceptions") {
        let list = if path.starts_with("/rules") {
            "주간 시간은 50개까지 정할 수 있습니다."
        } else {
            "날짜별 예외는 400개까지 정할 수 있습니다."
        };
        return match field {
            "rules" | "exceptions" => list,
            "weekday" => "요일을 확인해 주세요.",
            "date" => "날짜를 확인해 주세요.",
            "kind" => "종류를 확인해 주세요.",
            _ if says("before 24:00") => "시작 시각은 24:00보다 일러야 합니다.",
            _ if says("after startLocal") => "끝나는 시각은 시작 시각보다 늦어야 합니다.",
            _ if says("extra day") => "일하는 날을 더할 때는 시작과 끝 시각이 필요합니다.",
            _ => "시각을 확인해 주세요.",
        };
    }
    match field {
        "title" if says("archived project") => "보관한 폴더는 되살리면서 이름을 바꿀 수 있습니다.",
        "archived" => "기본 폴더는 보관할 수 없습니다.",
        "title" if says("empty") => "제목을 입력해 주세요.",
        "title" if says("at most") => "제목은 200자까지 쓸 수 있습니다.",
        "title" => "제목에 쓸 수 없는 문자가 있습니다.",
        "description" if says("at most") => "메모는 20,000자까지 쓸 수 있습니다.",
        "description" => "메모에 쓸 수 없는 문자가 있습니다.",
        "due_at" => "마감 시각을 확인해 주세요.",
        "due_date" if says("both") => "마감은 날짜나 시각 가운데 하나로만 정해 주세요.",
        "due_date" => "마감 날짜를 확인해 주세요.",
        "reminder_minutes" if says("needs a due") => "알림은 마감을 정한 뒤에 고를 수 있습니다.",
        "reminder_minutes" if says("all-day") => {
            "날짜만 정한 마감의 알림은 당일이나 하루 전만 고를 수 있습니다."
        }
        "reminder_minutes" => "알림 시점을 확인해 주세요.",
        "status" => "상태를 확인해 주세요.",
        "priority" => "우선순위는 1에서 4 사이로 골라 주세요.",
        "time_zone" => "시간대를 확인해 주세요.",
        "due_through" => "날짜를 확인해 주세요.",
        "expected_version" => "버전을 확인해 주세요.",
        "cursor" | "limit" => "목록을 이어서 불러오지 못했습니다. 처음부터 다시 불러와 주세요.",
        "id" | "project_id" | "depends_on" | "plan_id" | "candidate_id" => {
            "고른 항목을 찾을 수 없습니다. 다시 골라 주세요."
        }
        _ => CHECK_INPUT,
    }
}

/// Messages of the template commands' paths (DECISIONS D30): the name, and a
/// goal with nothing to save. `None` for any other path.
fn template_issue_message(path: &str, english: &str) -> Option<&'static str> {
    let says = |text: &str| english.contains(text);
    match path {
        "/name" if says("empty") => Some("틀 이름을 입력해 주세요."),
        "/name" if says("at most") => Some("틀 이름은 200자까지 쓸 수 있습니다."),
        "/name" => Some("틀 이름에 쓸 수 없는 문자가 있습니다."),
        "/goalId" | "/goal_id" if says("no tasks to save") => {
            Some("이 목표에는 틀로 저장할 할 일이 없습니다.")
        }
        _ => None,
    }
}

/// Messages of the rules a draft is approved by, as saving a goal's tasks as
/// a template breaks them (the core's paths and English reasons, before
/// `wire_path`). `None` for anything else.
fn template_outline_message(path: &str, english: &str) -> Option<&'static str> {
    let says = |text: &str| english.contains(text);
    if path == "/steps" || is_step_key(path) {
        return Some(if says("steps, got") {
            "틀에는 할 일이 3개에서 12개 있어야 합니다. 이 목표의 할 일 수를 확인해 주세요."
        } else if says("exceeds") {
            "예상 시간이 240분을 넘는 할 일이 있습니다. 할 일을 나누거나 예상 시간을 줄인 뒤 저장해 주세요."
        } else if says("below P50") {
            "넉넉하게 잡은 시간이 보통 걸리는 시간보다 짧은 할 일이 있습니다. 예상 시간을 고친 뒤 저장해 주세요."
        } else if says("review or buffer") {
            "검토나 여유 단계의 할 일이 없어 틀로 저장할 수 없습니다."
        } else if says("cycle") {
            "할 일끼리 서로를 기다리고 있어 틀로 저장할 수 없습니다. 먼저 할 일을 다시 골라 주세요."
        } else {
            return None;
        });
    }
    if path.starts_with("/steps/") && path.contains("/estimate/") {
        return Some(
            "예상 시간이 240분을 넘는 할 일이 있습니다. 할 일을 나누거나 예상 시간을 줄인 뒤 저장해 주세요.",
        );
    }
    None
}

/// What the core says of a change only the timetable and the term's dates
/// may make to a timetable class.
/// Messages of 시험 준비's paths (DECISIONS D43, A18): the exams, each exam's
/// study time, exam and template, and the first day of study. `None` for
/// any other path, and for `/start_date` unless the core said it of the
/// study (a term's first day shares the path).
fn exam_issue_message(path: &str, english: &str) -> Option<&'static str> {
    let says = |text: &str| english.contains(text);
    if let Some(rest) = path.strip_prefix("/exams") {
        return Some(match rest.rsplit('/').next().unwrap_or(rest) {
            "" if says("exams must hold") => "시험은 1개에서 12개까지 고를 수 있습니다.",
            "" if says("tasks") => {
                "한 번에 준비할 할 일이 100개를 넘습니다. 시험을 나눠서 준비해 주세요."
            }
            "" if says("before the first exam") => {
                "첫 시험이 너무 가까워 공부할 시간이 없습니다. 시험을 다시 골라 주세요."
            }
            "" if says("span") => {
                "첫 공부일부터 마지막 시험까지 366일을 넘습니다. 시험을 나눠서 준비해 주세요."
            }
            "study_minutes" if says("each step") => {
                "공부 시간이 짧아 단계마다 5분씩 나눌 수 없습니다. 공부 시간을 늘리거나 단계가 적은 틀을 골라 주세요."
            }
            "study_minutes" => "공부 시간은 30분에서 6,000분까지 5분 단위로 정해 주세요.",
            "exam_id" if says("twice") => "같은 시험을 두 번 골랐습니다.",
            "exam_id" if says("not an exam") => "시험이 아닌 약속은 준비할 수 없습니다.",
            "exam_id" if says("already started") => "이미 시작한 시험은 준비할 수 없습니다.",
            "exam_id" => "고른 시험을 찾을 수 없습니다. 다시 골라 주세요.",
            "template_id" if says("no steps") => "단계가 없는 틀입니다. 다른 틀을 골라 주세요.",
            "template_id" => "고른 틀을 찾을 수 없습니다. 다시 골라 주세요.",
            _ => "준비할 시험을 다시 골라 주세요.",
        });
    }
    if path != "/start_date" {
        return None;
    }
    if says("startDate must be") {
        Some("공부 시작일을 확인해 주세요.")
    } else if says("before the first exam") {
        Some("공부 시작일은 첫 시험 전이어야 합니다.")
    } else if says("span") {
        Some("공부 시작일부터 마지막 시험까지 366일을 넘을 수 없습니다. 시작일을 늦춰 주세요.")
    } else if says("first day of study") {
        Some("이 날은 가용 시간의 시간대에서 시작할 수 없습니다. 다른 날을 골라 주세요.")
    } else {
        None
    }
}

const TIMETABLE_CLASS: &str = "a timetable class changes through its term's timetable";

/// Messages of the term commands' paths (DECISIONS D38, A17): a term's title
/// and days, a timetable's rows, and the fork's fields of an appointment (its
/// kind, term, course key and place) with the rules of a class or an exam.
/// `None` for any other path, and for `/title` unless the core said it of a
/// term.
fn semester_issue_message(path: &str, english: &str) -> Option<&'static str> {
    let says = |text: &str| english.contains(text);
    if says(TIMETABLE_CLASS) {
        return Some(
            "시간표 수업의 요일·시각과 학기는 바꿀 수 없습니다. 설정 › 학기의 시간표에서 바꿔 주세요.",
        );
    }
    if let Some(rest) = path.strip_prefix("/rows") {
        return Some(match rest.rsplit('/').next().unwrap_or(rest) {
            "" => "시간표에는 수업을 60줄까지 넣을 수 있습니다.",
            "title" if says("NUL") => "과목 이름에 쓸 수 없는 문자가 있습니다.",
            "title" => "과목 이름은 1자에서 200자까지 쓸 수 있습니다.",
            "weekdays" => "요일을 하나 이상, 겹치지 않게 골라 주세요.",
            "start" if says("first day") => {
                "시계가 바뀌는 날이라 첫 수업 날에 없는 시작 시각입니다. 시작 시각을 바꿔 주세요."
            }
            "start" => "수업 시작 시각을 확인해 주세요.",
            "end" if says("after start") => "수업이 끝나는 시각은 시작 시각보다 늦어야 합니다.",
            "end" => "수업이 끝나는 시각을 확인해 주세요.",
            "location" if says("NUL") => "장소에 쓸 수 없는 문자가 있습니다.",
            "location" => "장소는 1자에서 60자까지 쓸 수 있고 빈칸만 쓸 수는 없습니다.",
            "course_key" => "사이버캠퍼스 강좌 정보가 올바르지 않습니다. 강좌를 다시 골라 주세요.",
            "id" if says("twice") => {
                "같은 수업이 두 번 들어 있습니다. 시간표를 다시 불러와 주세요."
            }
            _ => "시간표가 그사이 바뀌었을 수 있습니다. 시간표를 다시 불러온 뒤 저장해 주세요.",
        });
    }
    Some(match path {
        "/title" if says("between 1 and 40") => "학기 이름은 1자에서 40자까지 쓸 수 있습니다.",
        "/start_date" if says("overlaps") => "다른 학기와 기간이 겹칩니다. 날짜를 바꿔 주세요.",
        "/start_date" if says("ten years") => "10년보다 더 전에 시작하는 학기는 만들 수 없습니다.",
        "/start_date" if says("first day") => {
            "새 개강일에 시계가 바뀌어 첫 수업 시각이 없는 수업이 있습니다. 개강일이나 그 수업의 시각을 바꿔 주세요."
        }
        "/start_date" => "개강일을 확인해 주세요.",
        "/end_date" if says("between 7 and 200") => "학기는 7일에서 200일 사이로 정해 주세요.",
        "/end_date" if says("on or after") => "종강일은 개강일보다 늦어야 합니다.",
        "/end_date" if says("ten years") => "10년보다 더 뒤에 끝나는 학기는 만들 수 없습니다.",
        "/end_date" => "종강일을 확인해 주세요.",
        "/kind" => "약속의 종류를 확인해 주세요.",
        "/term_id" | "term_id" if says("only a class") => "학기는 수업이나 시험에만 정할 수 있습니다.",
        "/term_id" if says("belongs to a term") => "수업은 학기를 골라야 합니다.",
        "/term_id" | "term_id" => "고른 학기를 찾을 수 없습니다. 다시 골라 주세요.",
        "/course_key" if says("only a class") => "강좌는 수업이나 시험에만 연결할 수 있습니다.",
        "/course_key" => "사이버캠퍼스 강좌 정보가 올바르지 않습니다. 강좌를 다시 골라 주세요.",
        "/location" if says("NUL") => "장소에 쓸 수 없는 문자가 있습니다.",
        "/location" => "장소는 1자에서 60자까지 쓸 수 있고 빈칸만 쓸 수는 없습니다.",
        "/rrule" if says("weekly class") => {
            "매주 반복하는 수업은 설정 › 학기의 시간표에 넣어 주세요."
        }
        "/rrule" if says("exam happens once") => "시험은 반복할 수 없습니다.",
        _ => return None,
    })
}

/// Messages of the appointment commands' paths: the title, the times, the
/// rule, the source and a window with too many occurrences. `None` for any
/// other path, and for `/title` unless the core said it of an appointment.
fn commitment_issue_message(path: &str, english: &str) -> Option<&'static str> {
    let says = |text: &str| english.contains(text);
    Some(match path {
        "/title" if says("between 1 and 200") => "제목은 1자에서 200자까지 쓸 수 있습니다.",
        "/start_at" if says("ten years") => "10년보다 더 전에 시작하는 약속은 만들 수 없습니다.",
        "/start_at" => "시작 시각을 확인해 주세요.",
        "/end_at" if says("after startAt") => "끝나는 시각은 시작 시각보다 늦어야 합니다.",
        "/end_at" => "끝나는 시각을 확인해 주세요.",
        "/rrule" if says("COUNT must be at most") => "반복 횟수는 1,000번까지 정할 수 있습니다.",
        // A window that does not run forward, noticed only by the expansion.
        "/rrule" if says("occurrence range") => "기간의 끝은 시작보다 늦어야 합니다.",
        "/rrule" | "/to" if says("2000 occurrences") => {
            "기간 안의 약속이 너무 많습니다. 기간을 줄여 주세요."
        }
        "/rrule" => "반복 규칙을 확인해 주세요.",
        "/source" => "약속의 출처를 확인해 주세요.",
        "/commitment_ids" => "약속은 한 번에 500개까지 확인할 수 있습니다.",
        _ if path.starts_with("/commitment_ids/") => "확인할 약속을 다시 골라 주세요.",
        _ => return None,
    })
}

/// Messages of the note commands' paths: the title and the body, the links
/// and their targets, the search query, a task description to promote and a
/// link id. `None` for any other path, and for `/title` unless the core
/// said it of a blank or long note title (a NUL is the general message).
fn note_issue_message(path: &str, english: &str) -> Option<&'static str> {
    let says = |text: &str| english.contains(text);
    if path.ends_with("/target_kind") {
        return Some("연결할 항목의 종류를 확인해 주세요.");
    }
    if path.starts_with("/links/") && path.ends_with("/target_id") {
        return Some("연결할 항목을 찾을 수 없습니다. 다시 골라 주세요.");
    }
    Some(match path {
        "/title" if says("blank") => "제목을 입력해 주세요.",
        "/title" if says("at most") => "제목은 200자까지 쓸 수 있습니다.",
        "/body_md" if says("NUL") => "본문에 쓸 수 없는 문자가 있습니다.",
        "/body_md" => "본문은 65,536자까지 쓸 수 있습니다.",
        "/links" | "/target_id" if says("at most") => "노트 하나에는 50개까지 연결할 수 있습니다.",
        "/links" => "같은 항목을 두 번 연결할 수 없습니다.",
        "/target_id" if says("already linked") => "이미 연결한 항목입니다.",
        "/target_id" if says("together") => "연결 대상의 종류와 항목을 함께 골라 주세요.",
        "/target_id" => "연결할 항목을 찾을 수 없습니다. 다시 골라 주세요.",
        "/q" => "검색어는 1자에서 200자까지 쓸 수 있습니다.",
        "/description" => "옮길 설명이 없습니다. 할 일에 설명을 먼저 적어 주세요.",
        "/sensitivity" => "민감도 표시를 확인해 주세요.",
        "link_id" => "고른 연결을 찾을 수 없습니다. 노트를 다시 불러와 주세요.",
        _ => return None,
    })
}

/// Messages of the replan commands' paths: the plan, the reason of a
/// request or a rejection, the affected tasks and the list's state. `None`
/// for any other path.
fn replan_issue_message(path: &str, english: &str) -> Option<&'static str> {
    let says = |text: &str| english.contains(text);
    if path.starts_with("/affected_task_ids/") {
        return Some("이 계획에서 아직 끝나지 않은 할 일만 고를 수 있습니다. 다시 골라 주세요.");
    }
    Some(match path {
        "/plan_id" => "다시 맞출 계획을 찾을 수 없습니다. 다시 골라 주세요.",
        "/affected_task_ids" => "다시 맞출 할 일은 1개에서 500개까지 고를 수 있습니다.",
        // A rejection's own text.
        "/reason" if says("at most") => "거절 이유는 500자까지 쓸 수 있습니다.",
        "/reason" if says("NUL") => "거절 이유에 쓸 수 없는 문자가 있습니다.",
        // A request's suppression key.
        "/reason" => "다시 맞추는 이유를 확인해 주세요.",
        "/state" => "제안 상태를 확인해 주세요.",
        _ => return None,
    })
}

/// An issue of a replan command, the edited blocks of an approval worded
/// for the proposal; any other issue as everywhere else.
fn replan_issue(item: &ValidationIssue) -> PlannerIssue {
    let path = wire_path(&item.path);
    match replan_edit_message(&path, &item.message) {
        Some(message) => PlannerIssue {
            path,
            message: message.into(),
        },
        None => issue(item),
    }
}

/// Messages of a replan approval's `/edited_blocks` the plan messages would
/// word for the plan's candidates. `None` for any other path, and for a
/// block's times, which read as a plan edit's.
fn replan_edit_message(path: &str, english: &str) -> Option<&'static str> {
    let rest = path.strip_prefix("/edited_blocks")?;
    let says = |text: &str| english.contains(text);
    Some(if rest.is_empty() {
        if says("at most") {
            "블록은 5,000개까지 보낼 수 있습니다."
        } else {
            // The validator's H0 over the current state.
            "제안에 든 할 일이 그사이 끝났거나 삭제되었습니다. 제안을 다시 불러와 주세요."
        }
    } else if rest.ends_with("/task_id") || says("not in the plan scope") {
        "이 계획에서 아직 끝나지 않은 할 일의 블록만 둘 수 있습니다. 제안을 다시 불러와 주세요."
    } else if says("start in the future") {
        "지난 시각에는 블록을 둘 수 없습니다. 지금 이후로 옮겨 주세요."
    } else {
        return None;
    })
}

/// Messages of the estimation commands' paths: a stated estimate's minutes
/// and a reset's scope and template. `None` for any other path, and for
/// `/scope` unless it is a reset's.
fn estimation_issue_message(path: &str, english: &str) -> Option<&'static str> {
    let says = |text: &str| english.contains(text);
    Some(match path {
        "/p50_minutes" => "예상 시간은 1분에서 100,000분 사이로 정해 주세요.",
        "/p90_minutes" => "넉넉하게 잡은 시간은 예상 시간 이상, 100,000분 이하로 정해 주세요.",
        "/scope" if says("template or all") => "초기화할 범위를 확인해 주세요.",
        "/template_id" if says("required") => "초기화할 틀을 골라 주세요.",
        "/template_id" => "고른 틀을 찾을 수 없습니다. 다시 골라 주세요.",
        _ => return None,
    })
}

/// Messages of the plan commands' paths: the scope, the policies, the
/// horizon, appointments, edited blocks and the block list's range. `None`
/// for any other path.
fn plan_issue_message(path: &str, english: &str) -> Option<&'static str> {
    let says = |text: &str| english.contains(text);
    if path == "/scope" {
        return Some("계획할 목표나 할 일 가운데 하나만 골라 주세요.");
    }
    if path.starts_with("/scope/task_ids") {
        return Some(if path == "/scope/task_ids" {
            "계획할 할 일은 1개에서 100개까지 고를 수 있습니다."
        } else {
            "고른 할 일을 찾을 수 없습니다. 다시 골라 주세요."
        });
    }
    if path == "/scope/goal_id" {
        return Some(if says("no tasks") {
            "이 목표에는 계획할 할 일이 없습니다."
        } else {
            "고른 목표를 찾을 수 없습니다. 다시 골라 주세요."
        });
    }
    if path.starts_with("/scope/") {
        // `/scope/<task id>`: a task of the plan or one it depends on.
        return Some(if says("missing_estimate") {
            "예상 시간이 없는 할 일은 계획할 수 없습니다. 할 일의 수정에서 예상 시간을 넣어 주세요."
        } else {
            "계획할 할 일을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다."
        });
    }
    if path.starts_with("/policies") {
        return Some("일정 방식은 서로 다른 것으로 1개에서 3개까지 골라 주세요.");
    }
    if path.starts_with("/horizon") {
        return Some(if says("minute precision") {
            "계획 기간은 분 단위로 정해 주세요."
        } else if says("after horizon start") {
            "계획 기간의 끝은 시작보다 늦어야 합니다."
        } else if says("366 days") {
            "계획 기간은 366일까지 정할 수 있습니다."
        } else if path == "/horizon" {
            "이 기간은 가용 시간의 시간대로 계획할 수 없습니다. 기간을 바꿔 주세요."
        } else {
            "계획 기간을 확인해 주세요."
        });
    }
    if path == "/commitments" {
        return Some(
            "기간 안의 약속을 펼치지 못했습니다. 기간을 줄이거나 약속의 반복을 확인해 주세요.",
        );
    }
    if let Some(rest) = path
        .strip_prefix("/blocks")
        .or_else(|| path.strip_prefix("/edited_blocks"))
    {
        return Some(if rest.is_empty() {
            if says("at most") {
                "블록은 5,000개까지 보낼 수 있습니다."
            } else {
                "계획에 없는 할 일이나 기간 밖의 시간이 들어 있습니다. 일정안을 다시 불러와 주세요."
            }
        } else if rest.ends_with("/task_id") || says("not in the plan scope") {
            "이 계획에 없는 할 일의 블록입니다. 일정안을 다시 불러와 주세요."
        } else if says("ends before") {
            "블록이 끝나는 시각은 시작 시각보다 늦어야 합니다."
        } else if says("outside the persisted plan horizon") {
            "블록이 계획 기간 밖에 있습니다."
        } else if says("minute precision") {
            "블록 시각은 분 단위로 정해 주세요."
        } else {
            "블록 시각을 확인해 주세요."
        });
    }
    match path {
        "/from" | "/to" if says("366 days") => Some("기간은 366일까지 볼 수 있습니다."),
        "/to" if says("after from") => Some("기간의 끝은 시작보다 늦어야 합니다."),
        "/from" | "/to" => Some("기간을 확인해 주세요."),
        _ => None,
    }
}

/// Messages of the today proposal commands' paths: the blocks to change,
/// the new length and the day to move to. `None` for any other path,
/// and for `/block_id` unless the core said it of a proposal (a session's
/// block is the focus messages').
fn proposal_issue_message(path: &str, english: &str) -> Option<&'static str> {
    let says = |text: &str| english.contains(text);
    if path == "/block_id" || path.starts_with("/block_ids") {
        return if says("one plan") {
            Some("한 번에 한 계획의 블록만 옮길 수 있습니다. 계획마다 따로 골라 주세요.")
        } else if says("active-plan") || says("active plan") {
            Some("승인한 계획의 블록이 아닙니다. 오늘을 다시 불러와 주세요.")
        } else if says("unstarted") {
            Some("이미 시작한 블록은 바꿀 수 없습니다.")
        } else if says("finished") {
            Some("끝낸 블록은 바꿀 수 없습니다.")
        } else if says("locked") {
            Some("잠근 블록은 바꿀 수 없습니다. 먼저 잠금을 풀어 주세요.")
        } else if says("no later slot") {
            Some("계획 기간 안에 이 블록을 옮길 빈 시간이 없습니다.")
        } else if path == "/block_ids" {
            Some("옮길 블록은 1개에서 50개까지 고를 수 있습니다.")
        } else {
            None
        };
    }
    match path {
        "/target_min" if says("the current") => {
            Some("줄인 길이는 지금 블록 길이보다 길 수 없습니다.")
        }
        "/target_min" => Some("줄일 길이는 1분에서 100,000분 사이로 정해 주세요."),
        "/to_date" if says("horizon") => Some("옮길 날짜는 계획 기간 안에서 골라 주세요."),
        "/to_date" => Some("옮길 날짜를 확인해 주세요."),
        _ => None,
    }
}

/// Messages of the day and session commands' paths. `None` for any other
/// path.
fn focus_issue_message(path: &str, english: &str) -> Option<&'static str> {
    let says = |text: &str| english.contains(text);
    Some(match path {
        "/date" => "날짜를 확인해 주세요.",
        "/task_id" => "집중할 할 일을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.",
        "/block_id" => "고른 블록을 찾을 수 없거나 이 할 일의 블록이 아닙니다. 다시 골라 주세요.",
        "/outcome" => "어떻게 되었는지 골라 주세요.",
        "/reason_chips" if says("repeat") => "같은 이유를 두 번 고를 수 없습니다.",
        "/reason_chips" => "이유는 10개까지 고를 수 있습니다.",
        "/note" if says("at most") => "메모는 2,000자까지 쓸 수 있습니다.",
        "/note" => "메모에 쓸 수 없는 문자가 있습니다.",
        _ if path.starts_with("/reason_chips/") => "이유를 확인해 주세요.",
        _ => return None,
    })
}

/// A draft rule about one step names the step by its key (`s2`).
fn is_step_key(path: &str) -> bool {
    let bytes = path.as_bytes();
    (2..=3).contains(&bytes.len()) && bytes[0] == b's' && bytes[1..].iter().all(u8::is_ascii_digit)
}

/// The Korean message of an interview field (`/input/<field>`, or an
/// answer's value).
fn intake_field_message(field: &str, says: impl Fn(&str) -> bool) -> &'static str {
    match field {
        "title" if says("empty") => "제목을 입력해 주세요.",
        "title" if says("at most") => "제목은 200자까지 쓸 수 있습니다.",
        "title" => "제목에 쓸 수 없는 문자가 있습니다.",
        "description" if says("at most") => "설명은 4,000자까지 쓸 수 있습니다.",
        "description" => "설명에 쓸 수 없는 문자가 있습니다.",
        "deliverable" if says("NUL") => "결과물에 쓸 수 없는 문자가 있습니다.",
        "deliverable" => "결과물은 2,000자까지 쓸 수 있습니다.",
        "due_at" => "마감 시각을 확인해 주세요.",
        "due_date" if says("both") => "마감은 날짜나 시각 가운데 하나로만 정해 주세요.",
        "due_date" => "마감 날짜를 확인해 주세요.",
        "estimated_scope" => "일의 크기는 작음, 보통, 큼 가운데 골라 주세요.",
        "current_progress" => "진행 정도는 0에서 1 사이의 비율이나 100자 안의 글로 적어 주세요.",
        "availability_confirmed" => "쓸 시간을 정해 두었는지 골라 주세요.",
        "prerequisites" => {
            "먼저 필요한 것은 2,000자까지, 목록이면 한 줄에 200자씩 20줄까지 쓸 수 있습니다."
        }
        "priority" => "우선순위는 1에서 4 사이로 골라 주세요.",
        "max_focus_minutes" => "한 번에 집중할 시간은 5분에서 1,440분 사이로 정해 주세요.",
        "review_needed" => "검토 단계가 필요한지 골라 주세요.",
        _ => CHECK_INPUT,
    }
}

/// Messages of the intake commands' paths: the input, answers, the draft
/// and its steps, the goal. `None` for any other path.
fn intake_issue_message(path: &str, field: &str, english: &str) -> Option<&'static str> {
    let says = |text: &str| english.contains(text);
    if let Some(field) = path.strip_prefix("/input/") {
        return Some(intake_field_message(field, says));
    }
    if path == "/goal_id" {
        return Some("고른 목표를 찾을 수 없습니다. 다시 골라 주세요.");
    }
    // A type confirmation's template (a malformed id is the estimation
    // messages' "not found").
    if path == "/template_id" && says("names its template") {
        return Some("비슷하다고 한 틀을 골라 주세요.");
    }
    if path == "/template_id" && says("names no template") {
        return Some("비슷하지 않다고 답할 때는 틀을 고르지 않습니다.");
    }
    if path == "/query" {
        return Some("틀 검색어는 200자까지 쓸 수 있습니다.");
    }
    if path.starts_with("/answers") {
        return Some(match field {
            "answers" => "답은 한 번에 1개에서 5개까지 보낼 수 있습니다.",
            "question_key" => "답할 질문을 확인해 주세요.",
            "action" => "답하는 방식을 확인해 주세요.",
            // "invalid value for <field>", the field as the contract names it.
            _ => english
                .rsplit(' ')
                .next()
                .and_then(IntakeField::parse)
                .map_or("답을 확인해 주세요.", |field| {
                    intake_field_message(field_name(field), |_| false)
                }),
        });
    }
    if path == "/steps" || is_step_key(path) {
        // A rule over the whole draft, or over one step named by its key.
        return Some(if says("must have 1 to") {
            "단계는 1개에서 12개까지 둘 수 있습니다."
        } else if says("steps, got") {
            "단계는 3개에서 12개 사이로 나눠 주세요."
        } else if says("duplicate") {
            "같은 번호의 단계가 둘 이상 있습니다."
        } else if says("exceeds") {
            "한 단계가 240분을 넘지 않게 나눠 주세요."
        } else if says("below P50") {
            "넉넉하게 잡은 시간이 보통 걸리는 시간보다 짧을 수 없습니다."
        } else if says("review or buffer") {
            "마감 전에 검토나 여유 단계를 하나 이상 넣어 주세요."
        } else if says("cycle") {
            "단계끼리 서로를 기다리게 됩니다. 먼저 할 단계를 다시 골라 주세요."
        } else {
            CHECK_INPUT
        });
    }
    if path.starts_with("/steps/") {
        if path.contains("/depends_on") {
            return Some("먼저 할 단계를 다시 골라 주세요.");
        }
        return Some(match field {
            "key" => "단계 번호는 s와 숫자 한두 자리로 정해 주세요.",
            "title" if says("empty") => "단계 제목을 입력해 주세요.",
            "title" if says("at most") => "단계 제목은 120자까지 쓸 수 있습니다.",
            "title" => "단계 제목에 쓸 수 없는 문자가 있습니다.",
            "deliverable" if says("at most") => "단계의 결과물은 300자까지 쓸 수 있습니다.",
            "done_criteria" if says("at most") => "완료 기준은 300자까지 쓸 수 있습니다.",
            "deliverable" | "done_criteria" => "단계 내용에 쓸 수 없는 문자가 있습니다.",
            "kind" => "단계 종류를 확인해 주세요.",
            "p50_minutes" => "예상 시간은 5분에서 2,400분 사이로 정해 주세요.",
            "p90_minutes" => "넉넉하게 잡은 시간은 5분에서 4,800분 사이로 정해 주세요.",
            _ => CHECK_INPUT,
        });
    }
    if path.starts_with("/assumptions") {
        return Some(if says("at most") {
            "가정은 한 줄에 200자까지 쓸 수 있습니다."
        } else {
            "가정에 쓸 수 없는 문자가 있습니다."
        });
    }
    if path.starts_with("/questions_remaining") {
        return Some(if path == "/questions_remaining" {
            "남은 질문은 5개까지 둘 수 있습니다."
        } else if says("at most") {
            "남은 질문은 300자까지 쓸 수 있습니다."
        } else {
            "남은 질문에 쓸 수 없는 문자가 있습니다."
        });
    }
    None
}

// ---- 계획 세우기 with the AI 도우미 (PHASE3-PLAN B15) -----------------------

impl PlannerError {
    /// A decomposition that used up the AI budget: 503 `budget_exceeded`.
    /// The session already has its manual draft, so the screen reads it
    /// again and goes on with that draft.
    pub(crate) fn intake_budget(error: &DecompositionError) -> Self {
        match error {
            DecompositionError::BudgetExceeded { .. } => Self::new(
                ProblemCode::BudgetExceeded,
                "오늘이나 이번 달의 AI 예산을 다 써서 기본 단계 초안을 만들었습니다. 초안을 직접 고치거나 설정 › AI 도우미에서 예산을 늘려 주세요.",
            ),
        }
    }
}

// ---- 말로 적기 (PHASE3-PLAN B14) -------------------------------------------

/// The close of 말로 적기's "write it yourself" sentences, by what was read.
pub(crate) const fn by_hand(kind: CaptureKind) -> &'static str {
    match kind {
        CaptureKind::Tasks => "할 일을 직접 적어 주세요",
        CaptureKind::Commitments => "약속을 직접 적어 주세요",
    }
}

/// Why an AI read cannot be made now (`Assistant::connect` refused), for a
/// read that sends `sent` ("메모를", "공지를") and goes on `by_hand`
/// without it. `None` for the planner off, which is `forbidden`.
fn manual_message(manual: Manual, sent: &str, by_hand: &str) -> Option<String> {
    Some(match manual {
        Manual::PlannerOff => return None,
        Manual::ExtensionOff => format!("AI 도우미가 꺼져 있습니다. {by_hand}."),
        Manual::NoAddress | Manual::NoModel => {
            format!("AI 도우미의 주소와 모델을 먼저 저장해 주세요. 지금은 {by_hand}.")
        }
        Manual::NoKeyStore => format!(
            "이 기기에는 API 키를 둘 보안 저장소가 없어 AI 도우미를 쓸 수 없습니다. {by_hand}."
        ),
        Manual::NoKey => {
            format!("AI 도우미의 API 키를 먼저 저장해 주세요. 지금은 {by_hand}.")
        }
        Manual::NoConsent => format!(
            "AI 도우미로 {sent} 보내는 데 아직 동의하지 않았습니다. 설정 › AI 도우미에서 동의하거나 {by_hand}."
        ),
        Manual::BudgetOff => format!(
            "AI 예산이 0달러로 정해져 있어 AI 도우미를 쓰지 않습니다. {by_hand}."
        ),
        Manual::Unavailable => format!(
            "AI 도우미 설정을 읽지 못했습니다. 잠시 뒤 다시 시도하거나 {by_hand}."
        ),
        Manual::SyncOff => format!(
            "Rhythm 계정의 AI는 기기 동기화가 켜져 있을 때 씁니다. 설정 › 기기 동기화를 마치거나 {by_hand}."
        ),
        Manual::ServerNoAi => {
            format!("계정 서버에 AI가 준비되어 있지 않습니다. 지금은 {by_hand}.")
        }
        Manual::ServerOffline => format!(
            "계정 서버에 닿지 않아 AI를 쓸 수 없습니다. 연결을 확인한 뒤 다시 시도하거나 {by_hand}."
        ),
        Manual::ChatgptNotConnected => format!(
            "이 기기에 ChatGPT가 연결되어 있지 않습니다. 설정 › AI 도우미에서 ChatGPT로 계속하거나 {by_hand}."
        ),
        Manual::ChatgptPlanOff => format!(
            "ChatGPT 요금제 사용이 허용되지 않았습니다. 설정 › AI 도우미에서 다시 허용하거나 {by_hand}."
        ),
    })
}

impl PlannerError {
    /// An AI job's error as the account's server wrote it: its code and its
    /// Korean sentence (B36).
    pub(crate) fn from_job(error: &JobError) -> Self {
        let code = ProblemCode::parse(&error.code).unwrap_or(ProblemCode::LlmUnavailable);
        let message = if error.message.trim().is_empty() {
            "서버에서 AI 작업을 마치지 못했습니다. 다시 시도해 주세요.".to_owned()
        } else {
            error.message.clone()
        };
        Self::new(code, message)
    }

    /// This error as an AI job keeps it, for the device that asked.
    pub(crate) fn to_job(&self) -> JobError {
        JobError {
            code: self.code.to_owned(),
            message: self.message.clone(),
        }
    }

    /// What a read another place ran answers (the account's server, B36, or
    /// a device with ChatGPT, B37): its answer, or why there is none, going
    /// on `by_hand` without it.
    pub(crate) fn server_read(
        by_hand: &str,
        executor: crate::storage::ai_jobs::Executor,
        waited: Waited,
    ) -> Result<serde_json::Value, Self> {
        use crate::storage::ai_jobs::Executor;
        let unavailable = |message: String| Self::new(ProblemCode::LlmUnavailable, message);
        match (waited, executor) {
            (Waited::Done(value), _) => Ok(value),
            (Waited::Failed(error), _) => Err(Self::from_job(&error)),
            (Waited::Expired, Executor::Server) => Err(unavailable(format!(
                "계정 서버가 AI 작업을 제때 맡지 않았습니다. 잠시 뒤 다시 시도하거나 {by_hand}."
            ))),
            (Waited::TimedOut, Executor::Server) => Err(unavailable(format!(
                "계정 서버에서 AI의 답이 제때 오지 않았습니다. 다시 시도하거나 {by_hand}."
            ))),
            (Waited::Expired | Waited::TimedOut, Executor::Chatgpt) => Err(unavailable(format!(
                "ChatGPT가 연결된 기기에서 답이 제때 오지 않았습니다. 그 기기에서 Rhythm을 연 뒤 다시 시도하거나 {by_hand}."
            ))),
            (Waited::Stopped(cause), _) => Err(unavailable(
                read_failure_message(CaptureFailure::Cancelled, cause, "", by_hand)
                    .unwrap_or_else(|| "읽기를 취소했습니다.".to_owned()),
            )),
        }
    }
}

/// A read that used up the AI budget: 503 `budget_exceeded`.
fn read_budget(by_hand: &str) -> PlannerError {
    PlannerError::new(
        ProblemCode::BudgetExceeded,
        format!(
            "오늘이나 이번 달의 AI 예산을 다 썼습니다. 설정 › AI 도우미에서 예산을 늘리거나 {by_hand}."
        ),
    )
}

/// How a sent read failed, for a read of `what` ("메모를", "공지를"): a
/// cancelled one says why it stopped (`cause` is the run's abort cause).
/// `None` for `NoProvider`, which never sends.
fn read_failure_message(
    failure: CaptureFailure,
    cause: Option<AbortCause>,
    what: &str,
    by_hand: &str,
) -> Option<String> {
    Some(match failure {
        CaptureFailure::NoProvider => return None,
        CaptureFailure::Cancelled => match cause {
            None | Some(AbortCause::UserCancelled) => "읽기를 취소했습니다.".to_owned(),
            Some(AbortCause::ExtensionOff) => {
                format!("AI 도우미나 계획 확장 기능이 꺼져 읽기를 멈췄습니다. {by_hand}.")
            }
            Some(AbortCause::SettingsChanged) => {
                "AI 도우미 설정이 바뀌어 읽기를 멈췄습니다. 다시 시도해 주세요.".to_owned()
            }
            Some(AbortCause::Shutdown) => {
                "백업, 복원 또는 업데이트를 하느라 읽기를 멈췄습니다. 끝난 뒤 다시 시도해 주세요."
                    .to_owned()
            }
        },
        CaptureFailure::TimedOut => {
            format!("AI가 제시간에 답하지 않았습니다. 다시 시도하거나 {by_hand}.")
        }
        CaptureFailure::Failed => {
            format!("AI가 {what} 읽지 못했습니다. 다시 시도하거나 {by_hand}.")
        }
    })
}

impl PlannerError {
    /// A 말로 적기 read the AI 도우미 cannot make now (`Assistant::connect`
    /// refused): 503 `llm_unavailable` naming what to set, and nothing was
    /// sent. The planner extension off is `forbidden`, as for every write.
    pub(crate) fn capture_manual(kind: CaptureKind, manual: Manual) -> Self {
        match manual_message(manual, "메모를", by_hand(kind)) {
            Some(message) => Self::new(ProblemCode::LlmUnavailable, message),
            None => Self::disabled(),
        }
    }

    /// A 말로 적기 read that ended without drafts: 503 `budget_exceeded` or
    /// `llm_unavailable` (a cancelled read says why it stopped: `cause` is
    /// the run's abort cause), or the note's own 422 and storage failures.
    pub(crate) fn capture(
        kind: CaptureKind,
        error: CaptureError,
        cause: Option<AbortCause>,
    ) -> Self {
        let by_hand = by_hand(kind);
        let failure = match error {
            CaptureError::App(error) => return error.into(),
            CaptureError::BudgetExceeded { .. } => return read_budget(by_hand),
            CaptureError::Unavailable { failure, .. } => failure,
        };
        match read_failure_message(failure, cause, "메모를", by_hand) {
            Some(message) => Self::new(ProblemCode::LlmUnavailable, message),
            None => Self::capture_manual(kind, Manual::Unavailable),
        }
    }
}

/// Messages of the note 말로 적기 reads (`/text`); its zone is `/time_zone`
/// as elsewhere.
fn capture_issue_message(path: &str, english: &str) -> Option<&'static str> {
    if path != "/text" {
        return None;
    }
    Some(if english.contains("more than spaces") {
        "메모에 내용을 적어 주세요."
    } else if english.contains("1 to 500") {
        "메모는 1자에서 500자까지 적어 주세요."
    } else {
        "이 메모는 읽을 수 없습니다. 내용을 줄여 다시 시도해 주세요."
    })
}

// ---- 공지 요건 읽기 (PHASE4-PLAN B18) --------------------------------------

/// How 공지 요건 읽기's sentences end: 계획 세우기 goes on with Rhythm's own
/// prefill (the title and the nearest deadline ahead).
pub(crate) const NOTICE_BY_HAND: &str = "계획 내용을 직접 채워 주세요";

impl PlannerError {
    /// A notice read the AI 도우미 cannot make now: 503 `llm_unavailable`
    /// naming what to set; nothing was sent. The planner off is `forbidden`.
    pub(crate) fn notice_manual(manual: Manual) -> Self {
        match manual_message(manual, "공지를", NOTICE_BY_HAND) {
            Some(message) => Self::new(ProblemCode::LlmUnavailable, message),
            None => Self::disabled(),
        }
    }

    /// "공지에서 요건 읽기" is off: 503 `llm_unavailable`, nothing sent.
    pub(crate) fn notice_switched_off() -> Self {
        Self::new(
            ProblemCode::LlmUnavailable,
            format!(
                "공지에서 요건 읽기가 꺼져 있습니다. 설정 › AI 도우미에서 켜거나 {NOTICE_BY_HAND}."
            ),
        )
    }

    /// No notice has the id: 404.
    pub(crate) fn notice_missing() -> Self {
        Self::new(
            ProblemCode::NotFound,
            "공지를 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.",
        )
    }

    /// The notice is in 휴지통: 409 `illegal_transition`.
    pub(crate) fn notice_trashed() -> Self {
        Self::new(
            ProblemCode::IllegalTransition,
            "휴지통에 있는 공지는 읽을 수 없습니다. 공지를 되살린 뒤 다시 시도해 주세요.",
        )
    }

    /// A Cybercampus course notice is never sent (DECISIONS D44): 403.
    pub(crate) fn notice_private() -> Self {
        Self::new(
            ProblemCode::Forbidden,
            format!("사이버캠퍼스 강의 공지는 AI 도우미로 보내지 않습니다. {NOTICE_BY_HAND}."),
        )
    }

    /// The notice has no text to read (only images or files): 422 at
    /// `document_id`.
    pub(crate) fn notice_empty() -> Self {
        Self::notice_unreadable(format!(
            "이 공지에는 AI가 읽을 본문 글이 없습니다. {NOTICE_BY_HAND}."
        ))
    }

    fn notice_unreadable(message: String) -> Self {
        Self {
            issues: vec![PlannerIssue {
                path: "document_id".into(),
                message: message.clone(),
            }],
            ..Self::new(ProblemCode::ValidationFailed, message)
        }
    }

    /// A notice read that ended without a reading: 503 `budget_exceeded` or
    /// `llm_unavailable` (a cancelled read says why it stopped), the
    /// notice's own 422 at `document_id` (a title, text or date the core
    /// cannot read), or a storage failure.
    pub(crate) fn notice(error: NoticeError, cause: Option<AbortCause>) -> Self {
        let failure = match error {
            NoticeError::App(AppError::Domain(DomainError::ValidationFailed(issues))) => {
                let path = issues.first().map_or("", |issue| issue.path.as_str());
                let too_long = issues
                    .first()
                    .is_some_and(|issue| issue.message.contains("too long"));
                return Self::notice_unreadable(if path == "/title" {
                    format!("제목을 읽을 수 없는 공지입니다. {NOTICE_BY_HAND}.")
                } else if path == "/body" && too_long {
                    format!("공지 본문이 너무 길어 AI 도우미로 읽을 수 없습니다. {NOTICE_BY_HAND}.")
                } else if path == "/body" {
                    format!("이 공지에는 AI가 읽을 본문 글이 없습니다. {NOTICE_BY_HAND}.")
                } else {
                    format!("공지에서 찾은 날짜를 읽지 못했습니다. {NOTICE_BY_HAND}.")
                });
            }
            NoticeError::App(error) => return error.into(),
            NoticeError::BudgetExceeded => return read_budget(NOTICE_BY_HAND),
            NoticeError::Unavailable { failure } => failure,
        };
        match read_failure_message(failure, cause, "공지를", NOTICE_BY_HAND) {
            Some(message) => Self::new(ProblemCode::LlmUnavailable, message),
            None => Self::notice_manual(Manual::Unavailable),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ohmydate_domain::{Id, Version};
    use ohmydate_store::StoreError;

    #[test]
    fn domain_errors_keep_their_code_and_speak_korean() {
        let id = Id::parse("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55").unwrap();
        let missing = PlannerError::from(DomainError::not_found("task", &id));
        assert_eq!(missing.code, "not_found");
        assert_eq!(
            missing.message,
            "할 일을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다."
        );
        assert!(missing.issues.is_empty());
        assert!(!missing.message.contains(id.as_str()));
        let stale = PlannerError::from(DomainError::VersionConflict {
            expected: Version::INITIAL,
            actual: Version::new(3),
        });
        assert_eq!(stale.code, "version_conflict");
        let hours = PlannerError::from(DomainError::AvailabilityChanged {
            expected: Version::INITIAL,
            actual: Version::INITIAL.next(),
        });
        assert_eq!(hours.code, "availability_changed");
        assert_ne!(hours.message, stale.message);
        assert_eq!(
            PlannerError::from(DomainError::DependencyCycle(vec![])).code,
            "dependency_cycle"
        );
        assert_eq!(
            PlannerError::from(DomainError::IllegalTransition("x".into())).code,
            "illegal_transition"
        );
    }

    #[test]
    fn validation_issues_name_snake_case_fields_in_korean() {
        let one = PlannerError::from(DomainError::invalid("title", "title must not be empty"));
        assert_eq!(one.code, "validation_failed");
        assert_eq!(one.message, "제목을 입력해 주세요.");
        assert_eq!(
            one.issues,
            [PlannerIssue {
                path: "title".into(),
                message: "제목을 입력해 주세요.".into()
            }]
        );
        let many = PlannerError::from(DomainError::ValidationFailed(vec![
            ValidationIssue::new("/rules/0/endLocal", "endLocal must be after startLocal"),
            ValidationIssue::new(
                "/prefs/maxDailyFocusMin",
                "a minutes preference must not exceed 100000",
            ),
            ValidationIssue::new(
                "origin.ref",
                "origin.ref must have 2 parts for a notice origin",
            ),
            ValidationIssue::new(
                "reminderMinutes",
                "reminderMinutes must be 0 or 1440 for an all-day due",
            ),
        ]));
        assert_eq!(many.message, "입력값을 확인해 주세요.");
        let paths: Vec<&str> = many
            .issues
            .iter()
            .map(|issue| issue.path.as_str())
            .collect();
        assert_eq!(
            paths,
            [
                "/rules/0/end_local",
                "/prefs/max_daily_focus_min",
                "origin.reference",
                "reminder_minutes"
            ]
        );
        assert_eq!(
            many.issues[0].message,
            "끝나는 시각은 시작 시각보다 늦어야 합니다."
        );
        // Every message is Korean: none repeats the core's English text.
        for issue in &many.issues {
            assert!(!issue.message.is_ascii(), "{issue:?}");
        }
    }

    #[test]
    fn a_storage_failure_is_internal_and_names_nothing_stored() {
        let error = PlannerError::from(AppError::Store(StoreError::Corrupt {
            table: "task",
            column: "title",
        }));
        assert_eq!(error.code, "internal_error");
        assert_eq!(error.message, "계획 데이터를 저장하지 못했습니다.");
        assert_eq!(PlannerError::disabled().code, "forbidden");
        assert_eq!(
            PlannerError::disabled().message,
            "계획 확장 기능이 꺼져 있습니다."
        );
    }

    #[test]
    fn the_error_serializes_to_the_shape_the_frontend_reads() {
        let value = serde_json::to_value(PlannerError::from(DomainError::invalid(
            "dueDate",
            "dueDate must be a calendar date (YYYY-MM-DD)",
        )))
        .unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "code": "validation_failed",
                "message": "마감 날짜를 확인해 주세요.",
                "issues": [{ "path": "due_date", "message": "마감 날짜를 확인해 주세요." }]
            })
        );
    }
}
