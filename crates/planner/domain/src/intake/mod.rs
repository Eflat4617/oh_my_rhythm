//! Planning intake: the interview that turns "I have to do X by Y" into a
//! goal and a set of estimated tasks (SERVER-SPEC §3.6, §7.9–7.12).
//!
//! Phase 2 of the fork ported the manual path (PHASE2-PLAN §2.8): the draft
//! is the fixed manual outline the user then edits. Phase 3 adds templates
//! and their deterministic detection, type confirmation, pause, resume and
//! manual mode (task A9), and the AI decomposition with its note evidence
//! (task A14), which writes to the same places.

mod decomposition;
mod fields;
mod manual;
mod questions;
mod state;
mod template;

pub use decomposition::{
    DecompositionDraft, DecompositionEvidence, DecompositionIssue, DecompositionIssueCode,
    DecompositionStep, DecompositionValidation, DraftPatch, EvidenceKind, EvidenceSection,
    MAX_ASSUMPTION_LENGTH, MAX_DECOMPOSITION_STEPS, MAX_QUESTION_REMAINING_LENGTH,
    MAX_QUESTIONS_REMAINING, MAX_STEP_P50_MINUTES, MAX_STEP_TEXT_LENGTH, MAX_STEP_TITLE_LENGTH,
    MIN_DECOMPOSITION_STEPS, StepEstimate, StepKind, approval_order, check_draft_shape,
    edited_estimate_keys, evidence_for_steps, step_number, validate_decomposition,
};
pub use fields::{
    AnswerAction, CurrentProgress, EstimatedScope, FALLBACK_OUTPUT_LANGUAGE, IntakeField,
    IntakeInput, IntakeValue, InvalidIntakeValue, MAX_FOCUS_MINUTES, MAX_INTAKE_DELIVERABLE_LENGTH,
    MAX_INTAKE_DESCRIPTION_LENGTH, MAX_INTAKE_TITLE_LENGTH, MIN_FOCUS_MINUTES, OutputLanguage,
    resolve_output_language, validate_intake_input,
};
pub use manual::{
    MAX_APPROVED_DESCRIPTION_LENGTH, ManualDraftText, approved_task_description, manual_draft,
    scope_estimate,
};
pub use questions::{
    AssumptionReason, IntakeAnswer, IntakeAssumption, MAX_QUESTION_ROUNDS, MAX_QUESTIONS_PER_ROUND,
    PlannedQuestion, QuestionPlan, QuestionPlanInput, conservative_assumptions, plan_questions,
};
pub use state::{
    Classification, IllegalIntakeTransition, IntakeEffect, IntakeEvent, IntakeState,
    IntakeTransition, can_transition, transition,
};
pub use template::{
    MAX_TEMPLATE_NAME_LENGTH, MAX_TEMPLATE_QUERY_LENGTH, SAVED_TEMPLATE_CONFIDENCE, TaskTemplate,
    TemplateSource, TemplateStats, TypeConfirmation, template_draft, validate_template_name,
};

use crate::{Id, Instant, TaskOrigin, Version};

/// Version of the detection rules (`intake-agent-config@1`): it is named in
/// every detection result's reasons.
pub const INTAKE_CONFIG_VERSION: &str = "intake-agent-config@1";

/// Most reasons a detection result keeps.
pub const MAX_DETECTION_REASONS: usize = 10;

/// Reason a session that left type detection through manual mode records.
pub const MANUAL_MODE_REASON: &str = "manual_mode";

/// Reason added when the user said the proposed template is not similar.
pub const USER_REJECTED_SIMILARITY_REASON: &str = "user_rejected_similarity";

/// What type detection concluded.
#[derive(Debug, Clone, PartialEq)]
pub struct DetectedType {
    pub classification: Classification,
    /// The proposed template of a `similar` result.
    pub template_id: Option<Id>,
    /// 0 to 1.
    pub confidence: f64,
    /// At most [`MAX_DETECTION_REASONS`], each at most 200 UTF-16 units.
    pub reasons: Vec<String>,
    pub missing_required: Vec<IntakeField>,
}

impl DetectedType {
    /// The deterministic result when no template is similar enough: `new`
    /// with confidence 1 (the confidence of a scored catalog is
    /// `1 − best score`, which the app sets).
    #[must_use]
    pub fn new_type(missing_required: Vec<IntakeField>) -> Self {
        Self {
            classification: Classification::New,
            template_id: None,
            confidence: 1.0,
            reasons: vec![
                "no_similar_template".to_owned(),
                format!("config:{INTAKE_CONFIG_VERSION}"),
            ],
            missing_required,
        }
    }

    /// What manual mode records for a session that was waiting in type
    /// detection: `new`, confidence 1, reason `manual_mode`.
    #[must_use]
    pub fn manual_mode(missing_required: Vec<IntakeField>) -> Self {
        Self {
            classification: Classification::New,
            template_id: None,
            confidence: 1.0,
            reasons: vec![MANUAL_MODE_REASON.to_owned()],
            missing_required,
        }
    }

    /// The result after the user turned the proposed template down: `new`,
    /// confidence 1, the earlier reasons and `user_rejected_similarity`, at
    /// most [`MAX_DETECTION_REASONS`] (the reference's `slice(0, 10)`, so a
    /// full list drops the new reason).
    #[must_use]
    pub fn rejected(&self, missing_required: Vec<IntakeField>) -> Self {
        let mut reasons = self.reasons.clone();
        reasons.push(USER_REJECTED_SIMILARITY_REASON.to_owned());
        reasons.truncate(MAX_DETECTION_REASONS);
        Self {
            classification: Classification::New,
            template_id: None,
            confidence: 1.0,
            reasons,
            missing_required,
        }
    }
}

/// `session.error.code` of an AI run a restart (or a crash) cut off: resume
/// retries it (SERVER-SPEC §7.11).
pub const AI_INTERRUPTED_CODE: &str = "ai_interrupted";

/// `session.error.code` of an AI run the user cancelled by switching to
/// manual mode.
pub const AI_CANCELLED_CODE: &str = "ai_cancelled";

/// Why an AI step did not run or finish (`IntakeError`): a code such as
/// `llm_unavailable` and a diagnostic message (never user text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntakeErrorInfo {
    pub code: String,
    pub message: String,
}

impl IntakeErrorInfo {
    /// What a session records when no AI provider is set up: it continues
    /// in manual mode.
    #[must_use]
    pub fn llm_unavailable() -> Self {
        Self {
            code: "llm_unavailable".to_owned(),
            message: "no LLM provider configured; manual mode".to_owned(),
        }
    }

    /// An AI run that ended with the process (the reference's
    /// `AI_INTERRUPTED_ERROR`).
    #[must_use]
    pub fn ai_interrupted() -> Self {
        Self {
            code: AI_INTERRUPTED_CODE.to_owned(),
            message: "the AI run was interrupted (server restart); retry with :resume or \
                      continue manually"
                .to_owned(),
        }
    }

    /// An AI run the user cancelled (the reference's `AI_CANCELLED_ERROR`).
    #[must_use]
    pub fn ai_cancelled() -> Self {
        Self {
            code: AI_CANCELLED_CODE.to_owned(),
            message: "the AI run was cancelled by the user; manual mode".to_owned(),
        }
    }
}

/// One planning interview.
#[derive(Debug, Clone, PartialEq)]
pub struct IntakeSession {
    pub id: Id,
    /// The goal the approved tasks will belong to.
    pub goal_id: Id,
    pub state: IntakeState,
    pub input: IntakeInput,
    /// What the work was made from (a notice or a Cybercampus task); copied
    /// onto every task the approval creates (PHASE2-PLAN §2.6).
    pub origin: Option<TaskOrigin>,
    pub detected_type: Option<DetectedType>,
    /// The template the user confirmed as similar.
    pub template_id: Option<Id>,
    /// The interview round, 1 or 2.
    pub round: u32,
    /// True when the draft is written without AI.
    pub manual: bool,
    pub error: Option<IntakeErrorInfo>,
    pub version: Version,
    pub created_at: Instant,
    pub updated_at: Instant,
}

impl IntakeSession {
    /// True when the session waits for an AI result (the reference's
    /// `#looksInFlight`, SERVER-SPEC §7.11): no error, and either type
    /// detection without a result or an AI decomposition without a draft.
    /// `has_draft` says whether the session has a draft.
    #[must_use]
    pub fn looks_in_flight(&self, has_draft: bool) -> bool {
        if self.error.is_some() {
            return false;
        }
        match self.state {
            IntakeState::TypeDetection => self.detected_type.is_none(),
            IntakeState::Decomposition => !self.manual && !has_draft,
            _ => false,
        }
    }

    /// True for an AI decomposition a restart cut off, which resume runs
    /// again (the reference's `#isInterruptedDecomposition` without the
    /// in-process registry, which the app's caller checks).
    #[must_use]
    pub fn is_interrupted_decomposition(&self, has_draft: bool) -> bool {
        self.state == IntakeState::Decomposition
            && !self.manual
            && !has_draft
            && self
                .error
                .as_ref()
                .is_some_and(|error| error.code == AI_INTERRUPTED_CODE)
    }
}

/// A stored answer, as a session lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct IntakeAnswerRecord {
    pub id: Id,
    pub session_id: Id,
    pub answer: IntakeAnswer,
    /// The question as it was shown (in the session's language).
    pub question_text: String,
    /// True for `skip` and `idk`.
    pub skipped: bool,
    pub version: Version,
    pub created_at: Instant,
    pub updated_at: Instant,
}

/// The `agent_proposal.kind` of a session's decomposition draft.
#[must_use]
pub fn draft_kind(session_id: &Id) -> String {
    format!("intake.decomposition:{session_id}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(epoch_ms: i64) -> Instant {
        Instant::from_epoch_ms(epoch_ms).unwrap()
    }

    fn id(suffix: u8) -> Id {
        Id::parse(&format!("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c{suffix:02x}")).unwrap()
    }

    fn session(state: IntakeState) -> IntakeSession {
        IntakeSession {
            id: id(1),
            goal_id: id(2),
            state,
            input: IntakeInput::titled("과제"),
            origin: None,
            detected_type: None,
            template_id: None,
            round: 1,
            manual: false,
            error: None,
            version: Version::INITIAL,
            created_at: at(1),
            updated_at: at(1),
        }
    }

    #[test]
    fn a_session_waits_for_ai_without_a_result_an_error_or_manual_mode() {
        let detecting = session(IntakeState::TypeDetection);
        assert!(detecting.looks_in_flight(false));
        let detected = IntakeSession {
            detected_type: Some(DetectedType::new_type(Vec::new())),
            ..detecting.clone()
        };
        assert!(!detected.looks_in_flight(false));
        let decomposing = session(IntakeState::Decomposition);
        assert!(decomposing.looks_in_flight(false));
        assert!(!decomposing.looks_in_flight(true), "a draft arrived");
        let manual = IntakeSession {
            manual: true,
            ..decomposing.clone()
        };
        assert!(!manual.looks_in_flight(false));
        let failed = IntakeSession {
            error: Some(IntakeErrorInfo::llm_unavailable()),
            ..decomposing.clone()
        };
        assert!(!failed.looks_in_flight(false));
        for state in [
            IntakeState::Created,
            IntakeState::Clarification,
            IntakeState::NeedsInput,
            IntakeState::FeasibilityCheck,
            IntakeState::Cancelled,
        ] {
            assert!(!session(state).looks_in_flight(false), "{state}");
        }
    }

    #[test]
    fn only_an_ai_decomposition_without_a_draft_is_an_interrupted_one() {
        let interrupted = IntakeSession {
            error: Some(IntakeErrorInfo::ai_interrupted()),
            ..session(IntakeState::Decomposition)
        };
        assert!(interrupted.is_interrupted_decomposition(false));
        assert!(!interrupted.is_interrupted_decomposition(true));
        assert!(
            !IntakeSession {
                manual: true,
                ..interrupted.clone()
            }
            .is_interrupted_decomposition(false)
        );
        assert!(
            !IntakeSession {
                error: Some(IntakeErrorInfo::ai_cancelled()),
                ..interrupted.clone()
            }
            .is_interrupted_decomposition(false)
        );
        assert!(
            !IntakeSession {
                state: IntakeState::TypeDetection,
                ..interrupted
            }
            .is_interrupted_decomposition(false)
        );
        assert_eq!(IntakeErrorInfo::ai_interrupted().code, AI_INTERRUPTED_CODE);
        assert_eq!(IntakeErrorInfo::ai_cancelled().code, AI_CANCELLED_CODE);
    }

    #[test]
    fn a_rejection_keeps_ten_reasons_at_most() {
        let similar = DetectedType {
            classification: Classification::Similar,
            template_id: Some(id(3)),
            confidence: 0.8,
            reasons: vec!["config:intake-agent-config@1".into(), "template=x".into()],
            missing_required: Vec::new(),
        };
        let rejected = similar.rejected(vec![IntakeField::DueAt]);
        assert_eq!(rejected.classification, Classification::New);
        assert_eq!(rejected.template_id, None);
        assert!((rejected.confidence - 1.0).abs() < f64::EPSILON);
        assert_eq!(
            rejected.reasons,
            [
                "config:intake-agent-config@1",
                "template=x",
                "user_rejected_similarity"
            ]
        );
        assert_eq!(rejected.missing_required, [IntakeField::DueAt]);
        // A full list drops the new reason, as the reference's slice(0, 10).
        let full = DetectedType {
            reasons: (0..10).map(|index| format!("r{index}")).collect(),
            ..similar
        };
        let rejected = full.rejected(Vec::new());
        assert_eq!(rejected.reasons, full.reasons);
        let manual = DetectedType::manual_mode(vec![IntakeField::Deliverable]);
        assert_eq!(
            (manual.classification, manual.reasons.as_slice()),
            (Classification::New, ["manual_mode".to_owned()].as_slice())
        );
    }
}
