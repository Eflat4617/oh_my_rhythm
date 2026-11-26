//! Capture ("말로 적기"): a short note read by the AI into task or
//! appointment drafts (SERVER-SPEC §3.17 and §7.14, PHASE3-PLAN §2.4; the
//! reference's `nl-read/note-draft-reader.ts`, `task-parse/` and
//! `commitment-parse/` services and `packages/llm`'s `task-parse.ts` and
//! `commitment-parse.ts`).
//!
//! A read takes three steps, so the store lock is never held over the network
//! (PHASE3-PLAN §2.2):
//!
//! 1. [`prepare`], in a write transaction: checks the note and the zone,
//!    works out the local now and the coming 21 days, masks and fences the
//!    note and writes the pending `agent_run`.
//! 2. The caller runs [`ohmydate_llm::run_structured`] outside the lock with
//!    [`PreparedCapture::request`], the run registry's signal and a bound of
//!    [`PreparedCapture::total_timeout_ms`] (50 s by default).
//! 3. [`finish`], in a write transaction that commits whatever the outcome:
//!    completes the run and turns the answer into drafts ([`task_drafts`],
//!    [`commitment_drafts`]), or maps the failure to 503 `llm_unavailable`
//!    or `budget_exceeded`.
//!
//! Nothing else is written: the drafts are a proposal the person adds through
//! the ordinary create calls. The note, the titles and the prompt are never
//! logged or kept; the run keeps only the counts of masked values. The same
//! shape serves phase 4's reading of a notice (PHASE3-PLAN §2.5): its own
//! [`CaptureKind`], a [`calendar`] from the notice's date.

mod calendar;
mod convert;
#[cfg(test)]
mod reference_tests;
#[cfg(test)]
mod tests;

use std::fmt;

use ohmydate_domain::{
    DomainError, Id, ProblemCode, code_point_len, is_blank_js, resolve_output_language, trim_js,
};
use ohmydate_llm::{
    LlmError, PromptLimitOverrides, RedactionReport, StructuredRequest, StructuredResult,
    check_redact_input_size, redacted_block,
};
use ohmydate_store::StoreError;
use serde_json::{Value, json};

pub use calendar::{CALENDAR_DAYS, CalendarDay, LocalNow, Weekday, calendar, local_now};
pub use convert::{
    CommitmentCapture, CommitmentDraft, CommitmentDraftNote, CommitmentParseItem,
    CommitmentParseOutput, DraftContext, DraftTimes, MAX_DRAFT_TITLE_LENGTH, MAX_LEFTOVER_LENGTH,
    TaskCapture, TaskDraft, TaskDraftNote, TaskDue, TaskParseItem, TaskParseOutput,
    commitment_drafts, task_drafts,
};

use crate::ai_runs::{self, CallFailure, Caller, RunStart};
use crate::{AppError, Unit, availability, settings};

/// Longest note a capture reads (characters, before trimming).
pub const MAX_CAPTURE_TEXT_LENGTH: usize = 500;

/// What a note is read into.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CaptureKind {
    /// Task drafts (`task_parse@v1`, the reference's `parseTasks`).
    Tasks,
    /// Appointment drafts (`commitment_parse@v1`, `parseCommitments`).
    Commitments,
}

impl CaptureKind {
    /// The prompt id; also the run's `purpose`.
    #[must_use]
    pub const fn prompt_id(self) -> &'static str {
        match self {
            CaptureKind::Tasks => "task_parse",
            CaptureKind::Commitments => "commitment_parse",
        }
    }

    #[must_use]
    pub const fn prompt_version(self) -> &'static str {
        "v1"
    }

    /// The schema the answer must match.
    #[must_use]
    pub const fn schema_id(self) -> &'static str {
        match self {
            CaptureKind::Tasks => "llm.task_parse.v1",
            CaptureKind::Commitments => "llm.commitment_parse.v1",
        }
    }

    /// The input's `configVersion`.
    #[must_use]
    pub const fn config_version(self) -> &'static str {
        match self {
            CaptureKind::Tasks => "task-parse@1",
            CaptureKind::Commitments => "commitment-parse@1",
        }
    }

    /// The id of the fence the note travels in.
    #[must_use]
    pub const fn block_id(self) -> &'static str {
        match self {
            CaptureKind::Tasks => "task-text",
            CaptureKind::Commitments => "commitment-text",
        }
    }

    /// What the person enters by hand when the AI cannot read (messages only).
    const fn subject(self) -> &'static str {
        match self {
            CaptureKind::Tasks => "task",
            CaptureKind::Commitments => "commitment",
        }
    }
}

/// A note to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureRequest<'a> {
    /// 1 to 500 characters, not only spaces.
    pub text: &'a str,
    /// The IANA zone the note's dates and times are in. Absent: the owner's
    /// zone for tasks, the zone of the available hours for appointments.
    pub time_zone: Option<&'a str>,
}

/// Why a capture has no drafts to offer (503 `llm_unavailable`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CaptureFailure {
    /// No provider can be asked (the extension is off, or no key); no run.
    NoProvider,
    /// The person or the app cancelled the read before the answer came.
    Cancelled,
    /// The provider did not answer in time.
    TimedOut,
    /// The provider failed, refused (consent included) or answered outside
    /// the schema twice.
    Failed,
}

/// A capture that did not end in drafts.
#[derive(Debug)]
pub enum CaptureError {
    /// 503 `llm_unavailable`: the person enters it by hand, or tries again.
    Unavailable {
        kind: CaptureKind,
        failure: CaptureFailure,
    },
    /// 503 `budget_exceeded`: the owner's AI budget is used up.
    BudgetExceeded { kind: CaptureKind },
    /// The note or the zone was refused (422), or the data file failed.
    App(AppError),
}

impl CaptureError {
    /// The problem code.
    #[must_use]
    pub fn code(&self) -> ProblemCode {
        match self {
            CaptureError::Unavailable { .. } => ProblemCode::LlmUnavailable,
            CaptureError::BudgetExceeded { .. } => ProblemCode::BudgetExceeded,
            CaptureError::App(AppError::Domain(error)) => error.code(),
            CaptureError::App(AppError::IdempotencyInProgress) => {
                ProblemCode::IdempotencyInProgress
            }
            CaptureError::App(AppError::Store(_)) => ProblemCode::InternalError,
        }
    }
}

impl fmt::Display for CaptureError {
    /// The reference's details: never note text.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CaptureError::Unavailable { kind, failure } => match failure {
                CaptureFailure::NoProvider => write!(
                    formatter,
                    "no LLM provider is configured; enter the {} manually",
                    kind.subject()
                ),
                CaptureFailure::Cancelled => {
                    formatter.write_str("the read was cancelled before the answer arrived")
                }
                CaptureFailure::TimedOut => {
                    formatter.write_str("the AI did not answer in time; enter it manually")
                }
                CaptureFailure::Failed => {
                    formatter.write_str("the AI could not read the note; enter it manually")
                }
            },
            CaptureError::BudgetExceeded { kind } => write!(
                formatter,
                "the AI budget is used up; enter the {} manually",
                kind.subject()
            ),
            CaptureError::App(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for CaptureError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            CaptureError::App(error) => Some(error),
            CaptureError::Unavailable { .. } | CaptureError::BudgetExceeded { .. } => None,
        }
    }
}

impl From<AppError> for CaptureError {
    fn from(error: AppError) -> Self {
        CaptureError::App(error)
    }
}

impl From<DomainError> for CaptureError {
    fn from(error: DomainError) -> Self {
        CaptureError::App(error.into())
    }
}

impl From<StoreError> for CaptureError {
    fn from(error: StoreError) -> Self {
        CaptureError::App(error.into())
    }
}

/// A read whose run is pending: what the call sends and what the finish
/// needs. Its `Debug` output leaves the input out.
#[derive(Clone)]
pub struct PreparedCapture {
    kind: CaptureKind,
    run_id: Id,
    owner_id: Id,
    provider: String,
    input: Value,
    context: DraftContext,
}

impl PreparedCapture {
    #[must_use]
    pub fn kind(&self) -> CaptureKind {
        self.kind
    }

    /// The pending run; the ledger rows of every attempt link to it.
    #[must_use]
    pub fn run_id(&self) -> &Id {
        &self.run_id
    }

    /// The structured input: the masked, fenced note and the computed dates.
    #[must_use]
    pub fn input(&self) -> &Value {
        &self.input
    }

    /// The zone and instant the answer is read in.
    #[must_use]
    pub fn context(&self) -> &DraftContext {
        &self.context
    }

    /// The structured call: the owner's consent and budget apply, the run is
    /// the session and the ledger's link.
    #[must_use]
    pub fn request(&self) -> StructuredRequest<'_> {
        StructuredRequest {
            owner_id: Some(self.owner_id.as_str()),
            session_key: Some(self.run_id.as_str()),
            agent_run_id: Some(self.run_id.as_str()),
            ..StructuredRequest::new(
                self.kind.prompt_id(),
                self.kind.prompt_version(),
                self.kind.schema_id(),
                &self.input,
            )
        }
    }

    /// The bound of the whole call (one attempt, the repair and slack):
    /// [`ai_runs::call_timeout_ms`].
    #[must_use]
    pub fn total_timeout_ms(&self, limits: Option<&PromptLimitOverrides>) -> u64 {
        ai_runs::call_timeout_ms(self.kind.prompt_id(), limits)
    }
}

impl fmt::Debug for PreparedCapture {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PreparedCapture")
            .field("kind", &self.kind)
            .field("run_id", &self.run_id)
            .field("provider", &self.provider)
            .field("input", &"<omitted>")
            .field("context", &self.context)
            .finish_non_exhaustive()
    }
}

fn invalid(path: &str, message: &str) -> CaptureError {
    DomainError::invalid(path, message).into()
}

/// The structured input of a read (the reference's `buildNoteReadInput`):
/// the note masked and fenced in the kind's one block; everything else is
/// computed (the local now, the calendar of the coming 21 days from it, the
/// zone) or the owner's output language, never note text. Adds what was
/// masked to `report`.
///
/// # Errors
///
/// 422 `/text` for a note too long to mask (more than 1 MiB).
pub fn build_input(
    kind: CaptureKind,
    text: &str,
    context: &DraftContext,
    output_language: &str,
    report: &mut RedactionReport,
) -> Result<Value, CaptureError> {
    let now = local_now(context.zone(), context.now())
        .ok_or_else(|| invalid("/timeZone", "now has no local date in this time zone"))?;
    check_redact_input_size(text).map_err(|_| invalid("/text", "text is too long to read"))?;
    let block = redacted_block(kind.block_id(), text, None, report)
        .map_err(|_| invalid("/text", "text cannot be fenced"))?
        .block;
    Ok(json!({
        "configVersion": kind.config_version(),
        "outputLanguage": output_language,
        "timeZone": context.time_zone(),
        "now": now.to_json(),
        "calendar": calendar(now.date, CALENDAR_DAYS)
            .iter()
            .map(CalendarDay::to_json)
            .collect::<Vec<_>>(),
        "text": block,
    }))
}

/// Checks a note and starts its read: the pending run and the input to send
/// (§7.14 steps 1 to 5).
///
/// In order: 422 `/text` for an empty, too long (over 500 characters) or
/// all-space note; 422 `/timeZone` for a zone the tz database lacks; then,
/// with `caller` absent, 503 `llm_unavailable` (`NoProvider`) without a
/// run. `caller` names the provider consent names (the base URL's host) and
/// this device, whose run it is; the caller passes none when the assistant
/// is off or has no key.
///
/// # Errors
///
/// As above, and storage failures.
pub fn prepare(
    unit: &Unit<'_>,
    kind: CaptureKind,
    request: &CaptureRequest<'_>,
    caller: Option<Caller<'_>>,
) -> Result<PreparedCapture, CaptureError> {
    let length = code_point_len(request.text);
    if length == 0 || length > MAX_CAPTURE_TEXT_LENGTH {
        return Err(invalid("/text", "text must be 1 to 500 characters"));
    }
    if is_blank_js(request.text) {
        return Err(invalid("/text", "text must contain more than spaces"));
    }
    let text = trim_js(request.text);
    let owner = settings::owner(unit)?;
    let (time_zone, stored) = match request.time_zone {
        Some(zone) => (zone.to_owned(), None),
        None => match kind {
            CaptureKind::Tasks => (owner.time_zone.clone(), Some(("owner", "time_zone"))),
            CaptureKind::Commitments => (
                availability::get(unit)?.time_zone,
                Some(("availability_state", "time_zone")),
            ),
        },
    };
    let context = DraftContext::new(&time_zone, unit.clock.now()).ok_or_else(|| match stored {
        None => invalid("/timeZone", "timeZone must be an IANA time zone name"),
        Some((table, column)) => StoreError::Corrupt { table, column }.into(),
    })?;
    let Some(caller) = caller else {
        return Err(CaptureError::Unavailable {
            kind,
            failure: CaptureFailure::NoProvider,
        });
    };
    let mut report = RedactionReport::new();
    let input = build_input(
        kind,
        text,
        &context,
        &resolve_output_language(&owner.locale),
        &mut report,
    )?;
    let run = ai_runs::start(
        unit,
        &RunStart {
            purpose: kind.prompt_id().to_owned(),
            prompt_id_version: format!("{}@{}", kind.prompt_id(), kind.prompt_version()),
            provider: caller.provider.to_owned(),
            redaction_report: ai_runs::report_counts(&report),
            device: caller.device.to_owned(),
            intake_session_id: None,
        },
    )?;
    Ok(PreparedCapture {
        kind,
        run_id: run.id,
        owner_id: owner.id,
        provider: caller.provider.to_owned(),
        input,
        context,
    })
}

/// What a capture offers, by kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Drafts {
    Tasks(TaskCapture),
    Commitments(CommitmentCapture),
}

fn drafts_of(prepared: &PreparedCapture, output: &Value) -> Option<Drafts> {
    Some(match prepared.kind {
        CaptureKind::Tasks => Drafts::Tasks(task_drafts(
            &TaskParseOutput::from_value(output)?,
            &prepared.context,
        )),
        CaptureKind::Commitments => Drafts::Commitments(commitment_drafts(
            &CommitmentParseOutput::from_value(output)?,
            &prepared.context,
        )),
    })
}

/// Ends a read (§7.14 step 7): completes its run and returns the drafts, or
/// maps the failure. `cancelled` is whether the caller's signal fired; an
/// aborted call is a cancelled one either way.
///
/// The run ends `succeeded` with the answer's model, provider, tokens and
/// latency; `cancelled`, `budget_exceeded` or `failed` with model
/// `unknown` and the tokens billed before the failure. Its cost is its
/// ledger rows' when it has any.
///
/// The run's completion is written whatever the outcome, so the transaction
/// must commit: the read's own failure is the inner `Err`, returned in an
/// `Ok` (as the spend ledger's refusal is); only a storage failure is the
/// outer one, which rolls back.
///
/// # Errors
///
/// Outer: storage failures. Inner: 503 `llm_unavailable` (`Cancelled`,
/// `TimedOut`, `Failed`) or `budget_exceeded`.
pub fn finish(
    unit: &Unit<'_>,
    prepared: &PreparedCapture,
    outcome: Result<StructuredResult, LlmError>,
    cancelled: bool,
) -> Result<Result<Drafts, CaptureError>, AppError> {
    let kind = prepared.kind;
    match outcome {
        Ok(result) => {
            ai_runs::complete(
                unit,
                &prepared.run_id,
                &ai_runs::answered(&result, &prepared.provider),
            )?;
            Ok(
                drafts_of(prepared, &result.output).ok_or(CaptureError::Unavailable {
                    kind,
                    failure: CaptureFailure::Failed,
                }),
            )
        }
        Err(error) => {
            let failure = match ai_runs::complete_failed(
                unit,
                &prepared.run_id,
                &prepared.provider,
                &error,
                cancelled,
            )? {
                CallFailure::BudgetExceeded => {
                    return Ok(Err(CaptureError::BudgetExceeded { kind }));
                }
                CallFailure::Cancelled => CaptureFailure::Cancelled,
                CallFailure::TimedOut => CaptureFailure::TimedOut,
                CallFailure::Failed => CaptureFailure::Failed,
            };
            Ok(Err(CaptureError::Unavailable { kind, failure }))
        }
    }
}
