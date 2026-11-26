//! The error every `assistant_*` command returns: `{ code, message, issues }`,
//! the shape of the planner commands' error, so the screen reads both alike.
//! `code` is a planner `ProblemCode` name. Messages are Korean, never repeat
//! what the user typed (an address, a model, a key) and never carry a
//! provider's answer; a storage failure logs only its kind.
use ohmydate_app::AppError;
use ohmydate_domain::ProblemCode;
use serde::Serialize;

/// One field the request has to change, named as in the command's payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct AssistantIssue {
    pub path: &'static str,
    pub message: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct AssistantError {
    pub code: &'static str,
    pub message: String,
    pub issues: Vec<AssistantIssue>,
}

const CHECK_INPUT: &str = "입력값을 확인해 주세요.";
const STORE_FAILED: &str = "AI 도우미 설정을 저장하지 못했습니다.";

impl AssistantError {
    fn new(code: ProblemCode, message: impl Into<String>) -> Self {
        Self {
            code: code.as_str(),
            message: message.into(),
            issues: Vec::new(),
        }
    }

    /// A change while the `assistant` extension is off.
    pub(crate) fn disabled() -> Self {
        Self::new(
            ProblemCode::Forbidden,
            "AI 도우미 확장 기능이 꺼져 있습니다.",
        )
    }

    /// Fields to change; the message is the only issue's, or a general one.
    pub(crate) fn invalid(issues: Vec<AssistantIssue>) -> Self {
        let message = match issues.as_slice() {
            [only] => only.message,
            _ => CHECK_INPUT,
        };
        Self {
            issues,
            ..Self::new(ProblemCode::ValidationFailed, message)
        }
    }

    /// One field to change.
    pub(crate) fn field(path: &'static str, message: &'static str) -> Self {
        Self::invalid(vec![AssistantIssue { path, message }])
    }

    /// The request no longer matches the saved state (the address changed
    /// while a consent dialog was open).
    pub(crate) fn conflict(message: &'static str) -> Self {
        Self::new(ProblemCode::IllegalTransition, message)
    }

    /// The OS credential store refused or is missing.
    pub(crate) fn key_store(message: &'static str) -> Self {
        Self::new(ProblemCode::InternalError, message)
    }

    /// ChatGPT 연결's own refusals (B37), with the problem they are.
    pub(crate) fn chatgpt(code: ProblemCode, message: &'static str) -> Self {
        Self::new(code, message)
    }

    /// A failure whose message is already Korean (the gate, the store lock).
    pub(crate) fn internal(message: impl Into<String>) -> Self {
        Self::new(ProblemCode::InternalError, message)
    }

    /// Rhythm's own storage failed; the detail is logged.
    pub(crate) fn storage(error: String) -> Self {
        Self::internal(crate::storage_error(error))
    }

    /// A planner use-case failed (the owner's consent or budget). Its
    /// validation issues are the command's own checks' and never reach here.
    pub(crate) fn planner(error: AppError) -> Self {
        match error {
            AppError::Store(error) => {
                eprintln!(
                    "Assistant: 저장소 오류 {} {:?}",
                    error.kind(),
                    error.sqlite_code()
                );
                Self::internal(STORE_FAILED)
            }
            AppError::Domain(error) => {
                let code = error.code();
                eprintln!("Assistant: 계획 데이터 오류 {}", code.as_str());
                Self::new(code, STORE_FAILED)
            }
            AppError::IdempotencyInProgress => Self::internal(STORE_FAILED),
        }
    }
}
