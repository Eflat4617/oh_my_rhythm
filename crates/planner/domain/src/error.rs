use std::fmt;

use crate::{Id, PlanViolation, ProblemCode, SuppressionCause, Version};

/// One field-level finding of a failed validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationIssue {
    pub path: String,
    pub message: String,
}

impl ValidationIssue {
    pub fn new(path: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            message: message.into(),
        }
    }
}

/// A domain failure. Each variant maps to exactly one HTTP status and problem
/// code in the server crate; the mapping mirrors `domainErrorToProblem` in
/// `services/api/src/http/problem.ts`.
///
/// Messages name resource kinds and ids only. They never contain titles,
/// descriptions or other user text, so they are safe to return and to log.
///
/// Not `Eq`: a constraint violation carries numeric parameters.
#[derive(Debug, Clone, PartialEq)]
pub enum DomainError {
    /// The entity does not exist (or is soft-deleted). 404 `not_found`.
    NotFound {
        resource: &'static str,
        id: Option<Id>,
    },
    /// `If-Match` named a version that is not current. 412 `version_conflict`.
    VersionConflict {
        expected: Version,
        actual: Option<Version>,
    },
    /// `If-Match` named an availability version that is not current: the
    /// hours or an appointment changed since. 412 `availability_changed`.
    AvailabilityChanged { expected: Version, actual: Version },
    /// The request is well-formed but breaks a domain rule. 422
    /// `validation_failed`.
    ValidationFailed(Vec<ValidationIssue>),
    /// A dependency edge would close a cycle. 422 `dependency_cycle`.
    DependencyCycle(Vec<Id>),
    /// The same `Idempotency-Key` was reused with a different request. 422
    /// `idempotency_mismatch`.
    IdempotencyMismatch,
    /// The entity is in a state that does not allow the action. 409
    /// `illegal_transition`.
    IllegalTransition(String),
    /// The schedule would break a hard constraint (H1–H8): the validator's
    /// findings, or an overlap with a block in force. 422
    /// `constraint_violation`.
    ConstraintViolation(Vec<PlanViolation>),
    /// Another focus session is already active (one at a time). 409
    /// `active_session_exists`.
    ActiveSessionExists,
    /// The focus session's state does not allow the action, or it already
    /// has its review. 409 `session_state_conflict`.
    SessionStateConflict(String),
    /// The replan proposal is not pending (approved, rejected, expired,
    /// superseded), its plan's version moved on, or it can no longer be
    /// approved as it is. 409 `proposal_state_conflict`.
    ProposalStateConflict(String),
    /// A replan request is held back: its reason was rejected less than a
    /// day ago, or the local day's proposals are used up. 409
    /// `replan_suppressed` with `Retry-After` (at least 1 second).
    ReplanSuppressed {
        cause: SuppressionCause,
        retry_after_sec: u64,
    },
}

impl DomainError {
    #[must_use]
    pub fn not_found(resource: &'static str, id: &Id) -> Self {
        DomainError::NotFound {
            resource,
            id: Some(id.clone()),
        }
    }

    #[must_use]
    pub fn invalid(path: &str, message: &str) -> Self {
        DomainError::ValidationFailed(vec![ValidationIssue::new(path, message)])
    }

    #[must_use]
    pub fn code(&self) -> ProblemCode {
        match self {
            DomainError::NotFound { .. } => ProblemCode::NotFound,
            DomainError::VersionConflict { .. } => ProblemCode::VersionConflict,
            DomainError::AvailabilityChanged { .. } => ProblemCode::AvailabilityChanged,
            DomainError::ValidationFailed(_) => ProblemCode::ValidationFailed,
            DomainError::DependencyCycle(_) => ProblemCode::DependencyCycle,
            DomainError::IdempotencyMismatch => ProblemCode::IdempotencyMismatch,
            DomainError::IllegalTransition(_) => ProblemCode::IllegalTransition,
            DomainError::ConstraintViolation(_) => ProblemCode::ConstraintViolation,
            DomainError::ActiveSessionExists => ProblemCode::ActiveSessionExists,
            DomainError::SessionStateConflict(_) => ProblemCode::SessionStateConflict,
            DomainError::ProposalStateConflict(_) => ProblemCode::ProposalStateConflict,
            DomainError::ReplanSuppressed { .. } => ProblemCode::ReplanSuppressed,
        }
    }
}

impl fmt::Display for DomainError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DomainError::NotFound {
                resource,
                id: Some(id),
            } => {
                write!(formatter, "{resource} not found: {id}")
            }
            DomainError::NotFound { resource, id: None } => {
                write!(formatter, "{resource} not found")
            }
            DomainError::VersionConflict {
                expected,
                actual: Some(actual),
            } => {
                write!(formatter, "expected version {expected} but found {actual}")
            }
            DomainError::VersionConflict {
                expected,
                actual: None,
            } => {
                write!(formatter, "expected version {expected}")
            }
            DomainError::AvailabilityChanged { expected, actual } => {
                write!(
                    formatter,
                    "availability changed: expected {expected}, found {actual}"
                )
            }
            DomainError::ValidationFailed(issues) => {
                let paths: Vec<&str> = issues.iter().map(|issue| issue.path.as_str()).collect();
                write!(formatter, "validation failed: {}", paths.join(", "))
            }
            DomainError::DependencyCycle(cycle) => {
                let ids: Vec<&str> = cycle.iter().map(Id::as_str).collect();
                write!(formatter, "dependency cycle detected: {}", ids.join(" -> "))
            }
            DomainError::IdempotencyMismatch => {
                formatter.write_str("idempotency key reused with a different request body")
            }
            DomainError::IllegalTransition(message) => formatter.write_str(message),
            DomainError::ConstraintViolation(violations) => {
                let codes: Vec<&str> = violations
                    .iter()
                    .map(|violation| violation.message_code.as_str())
                    .collect();
                write!(formatter, "constraint violation: {}", codes.join(", "))
            }
            DomainError::ActiveSessionExists => {
                formatter.write_str("an owner can have at most one active focus session")
            }
            DomainError::SessionStateConflict(message)
            | DomainError::ProposalStateConflict(message) => formatter.write_str(message),
            DomainError::ReplanSuppressed {
                cause: SuppressionCause::Suppressed,
                ..
            } => formatter.write_str("this replan reason was rejected within the last 24 hours"),
            DomainError::ReplanSuppressed {
                cause: SuppressionCause::DailyCap,
                ..
            } => formatter.write_str("the daily replan proposal limit is reached"),
        }
    }
}

impl std::error::Error for DomainError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(last: char) -> Id {
        Id::parse(&format!("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c5{last}")).unwrap()
    }

    #[test]
    fn messages_match_the_typescript_core() {
        assert_eq!(
            DomainError::not_found("task", &id('5')).to_string(),
            "task not found: 0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55"
        );
        assert_eq!(
            DomainError::VersionConflict {
                expected: Version::INITIAL,
                actual: Version::new(3)
            }
            .to_string(),
            "expected version 1 but found 3"
        );
        assert_eq!(
            DomainError::AvailabilityChanged {
                expected: Version::INITIAL,
                actual: Version::INITIAL.next().next()
            }
            .to_string(),
            "availability changed: expected 1, found 3"
        );
        assert_eq!(
            DomainError::DependencyCycle(vec![id('5'), id('6'), id('5')]).to_string(),
            "dependency cycle detected: 0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55 -> \
             0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c56 -> 0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55"
        );
        assert_eq!(
            DomainError::invalid("title", "title must not be empty").to_string(),
            "validation failed: title"
        );
        assert_eq!(
            DomainError::ConstraintViolation(vec![PlanViolation::active_block_overlap()])
                .to_string(),
            "constraint violation: h1_active_block_overlap"
        );
        assert_eq!(
            DomainError::ActiveSessionExists.to_string(),
            "an owner can have at most one active focus session"
        );
        assert_eq!(
            DomainError::SessionStateConflict("paused cannot pause".into()).to_string(),
            "paused cannot pause"
        );
        assert_eq!(
            DomainError::ProposalStateConflict("the proposal has expired".into()).to_string(),
            "the proposal has expired"
        );
        // replan-errors.ts `ReplanSuppressedError`.
        assert_eq!(
            DomainError::ReplanSuppressed {
                cause: SuppressionCause::Suppressed,
                retry_after_sec: 86_400,
            }
            .to_string(),
            "this replan reason was rejected within the last 24 hours"
        );
        assert_eq!(
            DomainError::ReplanSuppressed {
                cause: SuppressionCause::DailyCap,
                retry_after_sec: 1,
            }
            .to_string(),
            "the daily replan proposal limit is reached"
        );
    }

    #[test]
    fn each_error_has_its_own_problem_code() {
        assert_eq!(
            DomainError::not_found("task", &id('5')).code(),
            ProblemCode::NotFound
        );
        assert_eq!(
            DomainError::IdempotencyMismatch.code(),
            ProblemCode::IdempotencyMismatch
        );
        assert_eq!(
            DomainError::DependencyCycle(vec![]).code(),
            ProblemCode::DependencyCycle
        );
        assert_ne!(
            DomainError::invalid("title", "x").code(),
            DomainError::IllegalTransition("x".into()).code()
        );
        assert_eq!(
            DomainError::ConstraintViolation(Vec::new()).code(),
            ProblemCode::ConstraintViolation
        );
        // Focus sessions have codes of their own, not illegal_transition.
        assert_eq!(
            DomainError::ActiveSessionExists.code(),
            ProblemCode::ActiveSessionExists
        );
        let conflict = DomainError::SessionStateConflict("x".into());
        assert_eq!(conflict.code(), ProblemCode::SessionStateConflict);
        assert_ne!(
            conflict.code(),
            DomainError::IllegalTransition("x".into()).code()
        );
        // Replanning has codes of its own (SERVER-SPEC §6.7.5: clients rely on
        // the difference from a Today approval's illegal_transition).
        let proposal = DomainError::ProposalStateConflict("x".into());
        assert_eq!(proposal.code(), ProblemCode::ProposalStateConflict);
        assert_ne!(
            proposal.code(),
            DomainError::IllegalTransition("x".into()).code()
        );
        assert_eq!(
            DomainError::ReplanSuppressed {
                cause: SuppressionCause::DailyCap,
                retry_after_sec: 5,
            }
            .code(),
            ProblemCode::ReplanSuppressed
        );
        // A stale availability tag is its own code, not a version conflict.
        let stale = DomainError::AvailabilityChanged {
            expected: Version::INITIAL,
            actual: Version::INITIAL.next(),
        };
        assert_eq!(stale.code(), ProblemCode::AvailabilityChanged);
        assert_ne!(
            stale.code(),
            DomainError::VersionConflict {
                expected: Version::INITIAL,
                actual: None
            }
            .code()
        );
    }
}
