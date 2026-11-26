//! `application/problem+json` responses (RFC 9457, 08 §1).

use ohmydate_app::AppError;
use ohmydate_domain::{CodeParam, DomainError, PlanViolation, ProblemCode};
use serde_json::{Map, Number, Value, json};

/// One entry of a problem's `errors` array.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldError {
    pub path: String,
    pub message: String,
}

/// An error response. `detail` and `errors[].message` name rules, ids and
/// resource kinds only — never titles, descriptions or other user text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub status: u16,
    pub code: ProblemCode,
    pub title: &'static str,
    pub detail: Option<String>,
    pub errors: Vec<FieldError>,
    /// The contract's `violations` of a `constraint_violation`.
    pub violations: Vec<Value>,
    /// Extra response headers, e.g. `Retry-After`.
    pub headers: Vec<(String, String)>,
}

impl Problem {
    fn new(status: u16, code: ProblemCode, title: &'static str, detail: impl Into<String>) -> Self {
        Self {
            status,
            code,
            title,
            detail: Some(detail.into()),
            errors: Vec::new(),
            violations: Vec::new(),
            headers: Vec::new(),
        }
    }

    /// 400: the request does not have the shape the contract requires.
    #[must_use]
    pub fn malformed(detail: impl Into<String>, errors: Vec<FieldError>) -> Self {
        Self {
            errors,
            ..Self::new(
                400,
                ProblemCode::ValidationFailed,
                "Malformed request",
                detail,
            )
        }
    }

    /// 401: the launch token is missing or wrong.
    #[must_use]
    pub fn unauthenticated() -> Self {
        Self::new(
            401,
            ProblemCode::Unauthenticated,
            "Unauthenticated",
            "this request does not carry the launch token of the running app",
        )
    }

    #[must_use]
    pub fn forbidden(detail: &'static str) -> Self {
        Self::new(403, ProblemCode::Forbidden, "Forbidden", detail)
    }

    #[must_use]
    pub fn not_found(detail: impl Into<String>) -> Self {
        Self::new(404, ProblemCode::NotFound, "Not found", detail)
    }

    /// 428: an existing-resource mutation came without `If-Match`. The code
    /// is `version_conflict`, as in the TypeScript core.
    #[must_use]
    pub fn if_match_required(detail: &'static str) -> Self {
        Self::new(
            428,
            ProblemCode::VersionConflict,
            "If-Match header required",
            detail,
        )
    }

    /// 500 without details; the cause goes to the log, not to the client.
    #[must_use]
    pub fn internal() -> Self {
        Self::new(
            500,
            ProblemCode::InternalError,
            "Internal error",
            "an unexpected error occurred",
        )
    }

    /// 501: the operation exists in the contract but this build of the core
    /// does not serve it yet. Disappears when the port reaches parity.
    #[must_use]
    pub fn not_implemented(operation_id: &str) -> Self {
        Self::new(
            501,
            ProblemCode::InternalError,
            "Not implemented",
            format!("operation {operation_id} is not available in this build of the core"),
        )
    }

    /// True for the results 08 §1 stores for idempotent replay: 409 and 422
    /// domain outcomes. `idempotency_in_progress` is transient and excluded.
    #[must_use]
    pub fn is_storable(&self) -> bool {
        matches!(self.status, 409 | 422) && self.code != ProblemCode::IdempotencyInProgress
    }

    /// The response body. `trace_id` ties it to the request log line.
    #[must_use]
    pub fn body(&self, trace_id: &str) -> Value {
        let mut body = Map::new();
        body.insert("type".into(), json!("about:blank"));
        body.insert("title".into(), json!(self.title));
        body.insert("status".into(), json!(self.status));
        if let Some(detail) = &self.detail {
            body.insert("detail".into(), json!(detail));
        }
        body.insert("code".into(), json!(self.code.as_str()));
        if !self.errors.is_empty() {
            let errors: Vec<Value> = self
                .errors
                .iter()
                .map(|error| json!({"path": error.path, "message": error.message}))
                .collect();
            body.insert("errors".into(), Value::Array(errors));
        }
        if !self.violations.is_empty() {
            body.insert("violations".into(), Value::Array(self.violations.clone()));
        }
        body.insert("traceId".into(), json!(trace_id));
        Value::Object(body)
    }
}

/// A parameter number as JavaScript writes it: `2`, not `2.0`.
fn param_number(value: f64) -> Value {
    const EXACT: f64 = 9_007_199_254_740_992.0; // 2^53
    if value.fract() == 0.0 && value.abs() < EXACT {
        // Whole and within the exact range, so the conversion is exact.
        #[allow(clippy::cast_possible_truncation)]
        Value::from(value as i64)
    } else {
        Number::from_f64(value).map_or(Value::Null, Value::Number)
    }
}

/// One entry of the contract's `violations`.
fn violation_json(violation: &PlanViolation) -> Value {
    let mut params = Map::new();
    for (name, value) in &violation.params {
        params.insert(
            name.clone(),
            match value {
                CodeParam::Number(number) => param_number(*number),
                CodeParam::Text(text) => Value::String(text.clone()),
            },
        );
    }
    let mut object = Map::new();
    object.insert("code".into(), json!(violation.code));
    if let Some(task_id) = &violation.task_id {
        object.insert("taskId".into(), json!(task_id.as_str()));
    }
    object.insert("message".into(), json!(violation.message));
    object.insert("messageCode".into(), json!(violation.message_code));
    object.insert("params".into(), Value::Object(params));
    Value::Object(object)
}

impl From<DomainError> for Problem {
    /// The mapping of `domainErrorToProblem` (`services/api/src/http/problem.ts`).
    fn from(error: DomainError) -> Self {
        let detail = error.to_string();
        match error {
            DomainError::NotFound { .. } => Self::not_found(detail),
            DomainError::VersionConflict { .. } => Self::new(
                412,
                ProblemCode::VersionConflict,
                "Version precondition failed",
                detail,
            ),
            DomainError::AvailabilityChanged { .. } => Self::new(
                412,
                ProblemCode::AvailabilityChanged,
                "Availability changed",
                detail,
            ),
            DomainError::ValidationFailed(issues) => Self {
                errors: issues
                    .into_iter()
                    .map(|issue| FieldError {
                        path: issue.path,
                        message: issue.message,
                    })
                    .collect(),
                ..Self::new(
                    422,
                    ProblemCode::ValidationFailed,
                    "Domain validation failed",
                    detail,
                )
            },
            DomainError::DependencyCycle(_) => Self::new(
                422,
                ProblemCode::DependencyCycle,
                "Dependency cycle detected",
                detail,
            ),
            DomainError::IdempotencyMismatch => Self::new(
                422,
                ProblemCode::IdempotencyMismatch,
                "Idempotency key reuse",
                "the same Idempotency-Key was used with a different request",
            ),
            DomainError::IllegalTransition(_) => Self::new(
                409,
                ProblemCode::IllegalTransition,
                "State conflict",
                detail,
            ),
            DomainError::ConstraintViolation(violations) => Self {
                violations: violations.iter().map(violation_json).collect(),
                ..Self::new(
                    422,
                    ProblemCode::ConstraintViolation,
                    "Constraint violation",
                    detail,
                )
            },
            DomainError::ActiveSessionExists => Self::new(
                409,
                ProblemCode::ActiveSessionExists,
                "Active session exists",
                detail,
            ),
            DomainError::SessionStateConflict(_) => Self::new(
                409,
                ProblemCode::SessionStateConflict,
                "Session state conflict",
                detail,
            ),
            DomainError::ProposalStateConflict(_) => Self::new(
                409,
                ProblemCode::ProposalStateConflict,
                "Proposal state conflict",
                detail,
            ),
            DomainError::ReplanSuppressed {
                retry_after_sec, ..
            } => Self {
                headers: vec![("Retry-After".to_owned(), retry_after_sec.to_string())],
                ..Self::new(
                    409,
                    ProblemCode::ReplanSuppressed,
                    "Replan suppressed",
                    detail,
                )
            },
        }
    }
}

impl From<&AppError> for Problem {
    fn from(error: &AppError) -> Self {
        match error {
            AppError::Domain(error) => error.clone().into(),
            AppError::IdempotencyInProgress => Self {
                headers: vec![("Retry-After".to_owned(), "1".to_owned())],
                ..Self::new(
                    409,
                    ProblemCode::IdempotencyInProgress,
                    "Idempotency key in progress",
                    "another request with this Idempotency-Key is still pending",
                )
            },
            AppError::Store(_) => Self::internal(),
        }
    }
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::{Id, ValidationIssue, Version};
    use ohmydate_store::StoreError;

    use super::*;

    fn id() -> Id {
        Id::parse("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55").unwrap()
    }

    #[test]
    fn domain_errors_map_to_the_statuses_of_the_typescript_core() {
        let cases: Vec<(DomainError, u16, &str)> = vec![
            (DomainError::not_found("task", &id()), 404, "not_found"),
            (
                DomainError::VersionConflict {
                    expected: Version::INITIAL,
                    actual: None,
                },
                412,
                "version_conflict",
            ),
            (
                DomainError::AvailabilityChanged {
                    expected: Version::INITIAL,
                    actual: Version::INITIAL.next(),
                },
                412,
                "availability_changed",
            ),
            (DomainError::invalid("title", "x"), 422, "validation_failed"),
            (
                DomainError::DependencyCycle(vec![id(), id()]),
                422,
                "dependency_cycle",
            ),
            (
                DomainError::IdempotencyMismatch,
                422,
                "idempotency_mismatch",
            ),
            (
                DomainError::IllegalTransition("no".into()),
                409,
                "illegal_transition",
            ),
            (
                DomainError::ConstraintViolation(vec![PlanViolation::active_block_overlap()]),
                422,
                "constraint_violation",
            ),
            (
                DomainError::ActiveSessionExists,
                409,
                "active_session_exists",
            ),
            (
                DomainError::SessionStateConflict("paused cannot pause".into()),
                409,
                "session_state_conflict",
            ),
            (
                DomainError::ProposalStateConflict("the proposal has expired".into()),
                409,
                "proposal_state_conflict",
            ),
            (
                DomainError::ReplanSuppressed {
                    cause: ohmydate_domain::SuppressionCause::Suppressed,
                    retry_after_sec: 60,
                },
                409,
                "replan_suppressed",
            ),
        ];
        for (error, status, code) in cases {
            let problem = Problem::from(error);
            assert_eq!((problem.status, problem.code.as_str()), (status, code));
        }
    }

    #[test]
    fn only_409_and_422_domain_results_are_storable() {
        assert!(Problem::from(DomainError::invalid("title", "x")).is_storable());
        assert!(Problem::from(DomainError::IllegalTransition("no".into())).is_storable());
        assert!(Problem::from(DomainError::ActiveSessionExists).is_storable());
        assert!(Problem::from(DomainError::SessionStateConflict("no".into())).is_storable());
        assert!(Problem::from(DomainError::ProposalStateConflict("no".into())).is_storable());
        // 08 §1: a held-back replan request is stored, so a replay repeats its
        // Retry-After (replanning-locks-races M1).
        let held = Problem::from(DomainError::ReplanSuppressed {
            cause: ohmydate_domain::SuppressionCause::DailyCap,
            retry_after_sec: 57_600,
        });
        assert!(held.is_storable());
        assert_eq!(
            held.headers,
            vec![("Retry-After".to_owned(), "57600".to_owned())]
        );
        assert_eq!(held.title, "Replan suppressed");
        assert!(!Problem::from(DomainError::not_found("task", &id())).is_storable());
        // A stale availability tag can be retried with the same key.
        let stale = DomainError::AvailabilityChanged {
            expected: Version::INITIAL,
            actual: Version::INITIAL.next(),
        };
        assert!(!Problem::from(stale).is_storable());
        assert!(!Problem::from(&AppError::IdempotencyInProgress).is_storable());
        assert!(!Problem::internal().is_storable());
        assert!(!Problem::malformed("x", Vec::new()).is_storable());
    }

    #[test]
    fn the_body_has_the_contract_fields_and_the_trace_id() {
        let problem = Problem::from(DomainError::ValidationFailed(vec![ValidationIssue::new(
            "title",
            "title must not be empty",
        )]));
        assert_eq!(
            problem.body("req-1"),
            json!({
                "type": "about:blank",
                "title": "Domain validation failed",
                "status": 422,
                "detail": "validation failed: title",
                "code": "validation_failed",
                "errors": [{"path": "title", "message": "title must not be empty"}],
                "traceId": "req-1",
            })
        );
        assert!(
            Problem::unauthenticated()
                .body("req-2")
                .get("errors")
                .is_none()
        );
    }

    #[test]
    fn a_constraint_violation_lists_the_violations_in_the_contract_shape() {
        let problem = Problem::from(DomainError::ConstraintViolation(vec![
            PlanViolation {
                code: "H7".into(),
                task_id: Some(id()),
                message: "Task is short by 30 minutes.".into(),
                message_code: "h7_deficit".into(),
                params: vec![
                    ("shortMin".into(), CodeParam::Number(30.0)),
                    ("taskId".into(), CodeParam::Text(id().to_string())),
                ],
            },
            PlanViolation::active_block_overlap(),
        ]));
        assert!(problem.is_storable());
        let body = problem.body("req-3");
        assert_eq!(body["status"], json!(422));
        assert_eq!(body["code"], json!("constraint_violation"));
        assert_eq!(
            body["violations"],
            json!([
                {
                    "code": "H7",
                    "taskId": id().as_str(),
                    "message": "Task is short by 30 minutes.",
                    "messageCode": "h7_deficit",
                    "params": {"shortMin": 30, "taskId": id().as_str()},
                },
                {
                    "code": "H1",
                    "message": "an approved block overlaps an active schedule block",
                    "messageCode": "h1_active_block_overlap",
                    "params": {},
                },
            ])
        );
        assert!(
            Problem::from(DomainError::invalid("title", "x"))
                .body("req-4")
                .get("violations")
                .is_none()
        );
    }

    #[test]
    fn storage_failures_are_reported_without_details() {
        let error = AppError::Store(StoreError::Corrupt {
            table: "task",
            column: "status",
        });
        let problem = Problem::from(&error);
        assert_eq!(problem.status, 500);
        assert_eq!(
            problem.detail.as_deref(),
            Some("an unexpected error occurred")
        );
        let in_progress = Problem::from(&AppError::IdempotencyInProgress);
        assert_eq!(
            in_progress.headers,
            vec![("Retry-After".to_owned(), "1".to_owned())]
        );
    }
}
