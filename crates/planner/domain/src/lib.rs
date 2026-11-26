//! Pure domain types and rules of the OhMyDate core.
//!
//! This crate mirrors `packages/domain` of the TypeScript core: it has no I/O
//! and no dependencies (not even `serde`). Wire formats live in the server
//! crate, storage in the store crate. Time and randomness are injected through
//! the [`Clock`] and [`RandomSource`] ports.

mod audit;
mod availability;
mod commitment;
mod dag;
mod entities;
mod error;
mod estimation;
mod exam;
mod id;
mod instant;
mod intake;
mod note;
mod plan;
mod planning;
mod ports;
mod problem;
mod replan;
mod replan_detection;
mod session;
mod term;
mod text;
mod today;
mod validation;
mod version;

pub use audit::{AuditActor, AuditEvent, AuditValue};
pub use availability::{
    Availability, AvailabilityException, AvailabilityKind, AvailabilityPrefs, AvailabilityPut,
    AvailabilityRule, CalendarDate, ExceptionKind, LocalTime, MAX_AVAILABILITY_EXCEPTIONS,
    MAX_AVAILABILITY_RULES, MAX_PREFERENCE_MINUTES, RiskLevel, validate_availability_put,
};
pub use commitment::{
    CalendarDayEvent, Commitment, CommitmentKind, CommitmentSource, ExternalEvent,
    MAX_COMMITMENT_LOCATION_LENGTH, MAX_COMMITMENT_TITLE_LENGTH, MAX_COURSE_KEY_LENGTH,
    validate_commitment_location, validate_commitment_title, validate_course_key,
};
pub use dag::{DependencyEdge, assert_acyclic, find_cycle};
pub use entities::{
    LlmBudget, LlmConsent, LlmSettings, MicroUsd, Owner, Project, ProjectKind, ReminderMinutes,
    SessionWindow, Task, TaskCreate, TaskOrigin, TaskOriginKind, TaskPatch, TaskPriority,
    TaskStatus,
};
pub use error::{DomainError, ValidationIssue};
pub use estimation::{
    ALL_GROUP_KEY, ClassifiedSample, ESTIMATION_PRIORS_VERSION, ESTIMATOR_VERSION,
    EstimationSample, GroupCorrection, GroupKey, LLM_COLD_START_FACTOR,
    LLM_COLD_START_MAX_CONFIDENCE, LOG_SPREAD_FLOOR, LogNormalPrior, MAX_ESTIMATE_CONFIDENCE,
    MIN_OUTLIER_REFERENCE, OUTLIER_Z_THRESHOLD, PersonalEstimate, SHRINKAGE_K, Z90,
    classify_samples, correction_for, grid_interval, grid_minutes, group_correction,
    group_corrections, kind_prior, log_normal_from_interval, personal_estimate, prior_estimate,
    prior_interval, profile_confidence, stated_estimate,
};
pub use exam::{
    DEFAULT_STUDY_LEAD_DAYS, ExamOutlineText, MAX_EXAMS_PER_PREPARATION, MAX_STUDY_MINUTES,
    MIN_STUDY_MINUTES, OUTLINE_SHARES, exam_outline, exam_title, split_study_minutes,
    validate_study_minutes,
};
pub use id::{Id, UuidV7Generator};
pub use instant::Instant;
pub use intake::*;
pub use note::{
    ContextDocument, DocumentLink, LinkTarget, LinkTargetKind, MAX_LINKS_PER_NOTE,
    MAX_NOTE_BODY_BYTES, MAX_NOTE_BODY_LENGTH, MAX_NOTE_TITLE_LENGTH, MAX_SECTION_HASHES,
    NoteSensitivity, NoteSource, PROMOTED_NOTE_FALLBACK_TITLE, are_section_hashes, code_point_len,
    ensure_note_content, is_body_hash, is_usage_purpose, promoted_note_title, truncate_code_points,
    validate_note_content,
};
pub use plan::{
    BlockStatus, CodeParam, CodedItem, MAX_PLAN_HORIZON_DAYS, MAX_SCOPE_TASKS, Plan, PlanBlock,
    PlanCandidate, PlanHorizon, PlanMetrics, PlanPolicy, PlanScope, PlanStatus, PlanVersion,
    PlanVersionAuthor, PlanViolation, ScheduleApproval, ScheduleBlock, parse_plan_horizon,
    validate_plan_request,
};
pub use planning::{
    ColdStartEstimate, ESTIMATE_GRID_MINUTES, Estimate, EstimateMethod, EstimateSource, Goal,
    GoalStatus, MAX_ESTIMATE_MINUTES, TaskGoal, TaskStep, cold_start_estimate, round_up_to_grid,
};
pub use ports::{Clock, IdGenerator, RandomSource};
pub use problem::ProblemCode;
pub use replan::{
    EARLY_COMPLETION_DAILY_CAP, MAX_REPLAN_AFFECTED_TASKS, MAX_REPLAN_EDITED_BLOCKS,
    MAX_REPLAN_EXPLANATION_LENGTH, MAX_REPLAN_EXPLANATION_LINES, MAX_REPLAN_REJECT_REASON_LENGTH,
    REPLAN_DAILY_CAP, REPLAN_PROPOSAL_TTL_MS, REPLAN_SUPPRESSION_MS, ReplanBefore,
    ReplanBeforeBlock, ReplanBeforeMetrics, ReplanCandidate, ReplanFlag, ReplanProposal,
    ReplanProposalState, ReplanReason, ReplanTaskSlack, ReplanTrigger, ReplanTriggerKind,
    SuppressionCause, retry_after_sec, validate_reject_reason,
};
pub use replan_detection::{
    DetectedTrigger, DetectionBlock, DetectionEstimate, DetectionInput, DetectionTask,
    EARLY_COMPLETION_MARGIN_MIN, P90Slack, detect_triggers, p90_slack,
};
pub use session::{
    CompletionReview, EstimationFeedback, FORWARD_CLOCK_TOLERANCE_MS, FeedbackQuality,
    MAX_CLIENT_ID_LENGTH, MAX_REASON_CHIPS, MAX_REVIEW_NOTE_LENGTH, ReasonChip, ReviewOutcome,
    STARTED_AT_LOOKBACK_MS, SessionAction, SessionReview, SessionState, WorkSession,
    clamp_session_start, estimate_quality, validate_client_id, validate_session_review,
};
pub use term::{
    MAX_TERM_DAYS, MAX_TERM_TITLE_LENGTH, MIN_TERM_DAYS, Term, normalize_term_title,
    validate_term_dates,
};
pub use text::{is_blank_js, trim_js, truncate_utf16, utf16_len};
pub use today::{
    MAX_RESCHEDULE_BLOCKS, MAX_SHRINK_TARGET_MIN, ProposedBlock, TODAY_PROPOSAL_TTL_MS,
    TodayProposal, TodayProposalKind, TodayProposalState,
};
pub use validation::{
    MAX_DESCRIPTION_LENGTH, MAX_ORIGIN_PART_LENGTH, MAX_TITLE_LENGTH, NormalizedTaskCreate,
    NormalizedTaskPatch, TaskDue, check_reminder, ensure_no_nul, validate_project_title,
    validate_task_create, validate_task_origin, validate_task_patch,
};
pub use version::Version;
