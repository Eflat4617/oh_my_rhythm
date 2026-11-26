//! The AI decomposition of a planning intake (SERVER-SPEC §7.8, §7.10 "초안
//! 만들기", §7.12-4 and §7.16; PHASE3-PLAN §2.3): the reference's
//! `#generateDraft`, `#noteContext`, `#recordNoteUsage`,
//! `buildDecompositionLlmInput` and `intakeQueryText` in `intake-service.ts`,
//! and `recordHallucinatedRefs` of `pg-note-store.ts`.
//!
//! A session that reaches `decomposition` with a provider (an answer, a type
//! confirmation or a resume, [`crate::intake`]) has its draft written by the
//! AI in three steps, so the store lock is never held over the network
//! (PHASE3-PLAN §2.2), the shape of [`crate::capture`]:
//!
//! 1. Prepare, in the intake use-case's write transaction: the session's
//!    input is masked and fenced, the confirmed template joins it, the goal's
//!    notes that may be sent are reduced to ranked, masked, fenced sections
//!    (`decomposition@v4`; without one `@v3`), and the run is written
//!    pending. The use-case returns a [`PreparedDecomposition`]; the session
//!    waits for its draft (`decomposition`, not manual, no draft, no error).
//! 2. The caller runs [`ohmydate_llm::run_structured`] outside the lock with
//!    [`PreparedDecomposition::request`], the run registry's signal and a bound of
//!    [`PreparedDecomposition::total_timeout_ms`] (250 s by default).
//! 3. [`finish`], in a write transaction that commits whatever the outcome:
//!    completes the run, records the notes that were sent, and writes the
//!    draft (checked, with its issues, even when they block approval), or the
//!    manual draft, or what the failure leaves.
//!
//! Prompts, notes, titles and the model's answer are never logged; the run
//! keeps the counts of masked values, a note's usage its ids, hashes and
//! sizes, the audit log the counts of removed references by reason. The
//! cleaned draft is what the person is asked to approve, so it is stored.

#[cfg(test)]
mod reference_tests;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ohmydate_domain::{
    AuditActor, AuditEvent, AuditValue, DecompositionDraft, DecompositionEvidence,
    DecompositionStep, DomainError, EvidenceKind, EvidenceSection, INTAKE_CONFIG_VERSION, Id,
    Instant, IntakeInput, IntakeSession, IntakeValue, LinkTarget, LinkTargetKind, ProblemCode,
    StepEstimate, StepKind, TaskTemplate, Version, are_section_hashes, is_blank_js, is_body_hash,
    resolve_output_language, validate_decomposition,
};
use ohmydate_llm::{
    DEFAULT_NOTE_CONTEXT_LIMITS, GroundedDecomposition, GroundedStep, GroundedStepKind,
    GroundingIndex, LlmError, LlmErrorCode, LlmErrorKind, NoteContext, NoteContextRequest,
    NoteContextSection, NoteDocument, NoteDocumentUsage, PromptLimitOverrides, RedactionReport,
    StructuredRequest, StructuredResult, Unavailable, build_note_context, check_redact_input_size,
    redact_value, redacted_block, sanitize_grounded_decomposition,
};
use ohmydate_store::agents::{
    self, AgentRunStatus, DraftProposal, ProposalDecision, ProposalIssue,
};
use ohmydate_store::notes::{self, NoteAiUsageRecord};
use ohmydate_store::{audit, intake as rows, templates};
use serde_json::{Map, Value, json};

use crate::ai_runs::{self, Caller, RunStart};
use crate::intake::{self as intake_cases, IntakeSessionView};
use crate::{AppError, Unit, settings};

/// The prompt id, the run's purpose and the note usage's purpose.
pub const DECOMPOSITION_PURPOSE: &str = "decomposition";

/// The two decomposition prompts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DecompositionPrompt {
    /// `decomposition@v3` (schema `llm.decomposition.v1`): no note section is sent.
    Ungrounded,
    /// `decomposition@v4` (schema `llm.decomposition.v2`): note sections are sent
    /// and the answer cites them as evidence.
    Grounded,
}

impl DecompositionPrompt {
    #[must_use]
    pub const fn version(self) -> &'static str {
        match self {
            DecompositionPrompt::Ungrounded => "v3",
            DecompositionPrompt::Grounded => "v4",
        }
    }

    /// The schema the answer must match.
    #[must_use]
    pub const fn schema_id(self) -> &'static str {
        match self {
            DecompositionPrompt::Ungrounded => "llm.decomposition.v1",
            DecompositionPrompt::Grounded => "llm.decomposition.v2",
        }
    }

    /// `decomposition@v3` or `decomposition@v4`: the run's `prompt_id_version`.
    #[must_use]
    pub fn prompt_id_version(self) -> String {
        format!("{DECOMPOSITION_PURPOSE}@{}", self.version())
    }
}

/// The ranking text of the goal's note sections (the reference's
/// `intakeQueryText`): the title, the description, the deliverable, the
/// progress and the prerequisites when they are text, one per line. It is
/// never sent.
#[must_use]
pub fn intake_query_text(input: &IntakeInput) -> String {
    let mut parts: Vec<&str> = vec![&input.title];
    parts.extend(input.description.as_deref());
    parts.extend(input.deliverable.as_deref());
    if let Some(ohmydate_domain::CurrentProgress::Text(progress)) = &input.current_progress {
        parts.push(progress);
    }
    match &input.prerequisites {
        Some(IntakeValue::Text(text)) => parts.push(text),
        Some(IntakeValue::List(items)) => parts.extend(items.iter().map(String::as_str)),
        _ => {}
    }
    parts.join("\n")
}

/// A JSON number that stays an integer when whole (as JavaScript writes it).
fn number(value: f64) -> Value {
    const EXACT: f64 = 9_007_199_254_740_992.0; // 2^53
    if value.fract() == 0.0 && value.abs() < EXACT {
        // Whole and within the exact range, so the conversion is exact.
        Value::from(value as i64)
    } else {
        serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
    }
}

fn too_long() -> AppError {
    DomainError::invalid("/input", "the intake text is too long to send").into()
}

/// Adds the masked, fenced block of `text` unless it is blank (the reference's
/// `untrustedBlock`).
fn push_block(
    documents: &mut Vec<Value>,
    id: &str,
    text: &str,
    report: &mut RedactionReport,
) -> Result<(), AppError> {
    if is_blank_js(text) {
        return Ok(());
    }
    check_redact_input_size(text).map_err(|_| too_long())?;
    let block = redacted_block(id, text, None, report)
        .map_err(|_| DomainError::invalid("/input", "the intake text cannot be fenced"))?
        .block;
    documents.push(Value::String(block));
    Ok(())
}

/// The input's free text as blocks: `intake-title`, `intake-description`,
/// `intake-deliverable`, `intake-current-progress` (text only) and
/// `intake-prerequisites` (text) or `intake-prerequisites-<i>` (each item).
fn task_documents(
    input: &IntakeInput,
    documents: &mut Vec<Value>,
    report: &mut RedactionReport,
) -> Result<(), AppError> {
    push_block(documents, "intake-title", &input.title, report)?;
    if let Some(description) = &input.description {
        push_block(documents, "intake-description", description, report)?;
    }
    if let Some(deliverable) = &input.deliverable {
        push_block(documents, "intake-deliverable", deliverable, report)?;
    }
    if let Some(ohmydate_domain::CurrentProgress::Text(progress)) = &input.current_progress {
        push_block(documents, "intake-current-progress", progress, report)?;
    }
    match &input.prerequisites {
        Some(IntakeValue::Text(text)) => {
            push_block(documents, "intake-prerequisites", text, report)?;
        }
        Some(IntakeValue::List(items)) => {
            for (index, item) in items.iter().enumerate() {
                push_block(
                    documents,
                    &format!("intake-prerequisites-{index}"),
                    item,
                    report,
                )?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// The input's fields that are not free text (the reference's
/// `redactedStructuredTask`): every stored field but the title, the
/// description, the deliverable and the progress, and the prerequisites only
/// when they are neither text nor a list. A numeric progress goes nowhere.
fn structured_task(input: &IntakeInput) -> Value {
    let mut fields = match rows::input_to_json(input) {
        Value::Object(fields) => fields,
        _ => Map::new(),
    };
    for key in ["title", "description", "deliverable", "currentProgress"] {
        fields.remove(key);
    }
    if matches!(
        input.prerequisites,
        Some(IntakeValue::Text(_) | IntakeValue::List(_))
    ) {
        fields.remove("prerequisites");
    }
    Value::Object(fields)
}

/// A template's structure without its text (the reference's
/// `templateStructured`).
fn template_structured(template: &TaskTemplate) -> Value {
    let mut stats = Map::new();
    if let Some(count) = template.stats.sample_count {
        stats.insert("sampleCount".into(), Value::from(count));
    }
    if let Some(ratio) = template.stats.mean_ratio {
        stats.insert("meanRatio".into(), number(ratio));
    }
    if let Some(ratio) = template.stats.p90_ratio {
        stats.insert("p90Ratio".into(), number(ratio));
    }
    let step_keys: Vec<Value> = template
        .steps
        .iter()
        .map(|step| json!({ "key": step.key, "kind": step.kind.as_str() }))
        .collect();
    json!({
        "id": template.id.as_str(),
        "source": template.source.as_str(),
        "confidence": number(template.confidence),
        "stats": stats,
        "stepKeys": step_keys,
    })
}

/// A template's text as blocks: `template-<id>-name` and, per step `i`,
/// `-s<i>-title`, `-s<i>-deliverable` and `-s<i>-done`.
fn template_documents(
    template: &TaskTemplate,
    documents: &mut Vec<Value>,
    report: &mut RedactionReport,
) -> Result<(), AppError> {
    let prefix = format!("template-{}", template.id);
    push_block(documents, &format!("{prefix}-name"), &template.name, report)?;
    for (index, step) in template.steps.iter().enumerate() {
        push_block(
            documents,
            &format!("{prefix}-s{index}-title"),
            &step.title,
            report,
        )?;
        push_block(
            documents,
            &format!("{prefix}-s{index}-deliverable"),
            &step.deliverable,
            report,
        )?;
        push_block(
            documents,
            &format!("{prefix}-s{index}-done"),
            &step.done_criteria,
            report,
        )?;
    }
    Ok(())
}

/// The structured input of a decomposition (the reference's
/// `buildDecompositionLlmInput`): the config version, the owner's output
/// language, the input's fields that are not free text (masked), the
/// confirmed template's structure (or `null`), the input's and the template's
/// text as masked, fenced blocks and, for a grounded call, the notes'
/// blocks. Adds what was masked to `report`, the notes' counts included.
/// Nothing about availability, appointments or other tasks is sent.
///
/// # Errors
///
/// 422 `/input` for a text too long to mask (more than 1 MiB), which the
/// intake's own limits never allow.
pub fn build_input(
    input: &IntakeInput,
    template: Option<&TaskTemplate>,
    output_language: &str,
    notes: Option<&NoteContext>,
    report: &mut RedactionReport,
) -> Result<Value, AppError> {
    let mut documents = Vec::new();
    task_documents(input, &mut documents, report)?;
    if let Some(template) = template {
        template_documents(template, &mut documents, report)?;
    }
    if let Some(notes) = notes {
        report.merge(&notes.redaction_report);
    }
    let task = redact_value(&structured_task(input), report);
    let mut value = json!({
        "configVersion": INTAKE_CONFIG_VERSION,
        "outputLanguage": output_language,
        "task": task,
        "template": template.map_or(Value::Null, template_structured),
        "documents": documents,
    });
    if let Some(notes) = notes {
        value["notes"] = Value::Array(notes.blocks.iter().cloned().map(Value::String).collect());
    }
    Ok(value)
}

/// The goal's notes that may be sent, as the context of the call (the
/// reference's `#noteContext`): live notes with `llm_allowed` linked to the
/// goal, the ten most recently changed, ranked against the input's text.
/// `None` when no section is picked.
fn note_context(
    unit: &Unit<'_>,
    session: &IntakeSession,
    owner_id: &Id,
) -> Result<Option<NoteContext>, AppError> {
    let limits = DEFAULT_NOTE_CONTEXT_LIMITS;
    let linked = notes::linked_for_context(
        unit.connection,
        &[LinkTarget {
            kind: LinkTargetKind::Goal,
            id: session.goal_id.clone(),
        }],
        u32::try_from(limits.max_documents).unwrap_or(u32::MAX),
    )?;
    if linked.is_empty() {
        return Ok(None);
    }
    let documents: Vec<NoteDocument<'_>> = linked
        .iter()
        .map(|note| NoteDocument {
            id: note.id.as_str(),
            owner_id: owner_id.as_str(),
            title: &note.title,
            body_md: &note.body_md,
            llm_allowed: note.llm_allowed,
            version: note.version.get(),
            updated_at: note.updated_at.epoch_ms(),
            deleted_at: note.deleted_at.map(Instant::epoch_ms),
        })
        .collect();
    let query = intake_query_text(&session.input);
    let context = build_note_context(&NoteContextRequest {
        owner_id: owner_id.as_str(),
        query: &query,
        documents: &documents,
        limits,
    })
    .map_err(|_| DomainError::invalid("/notes", "the goal's notes cannot be sent"))?;
    Ok((!context.is_empty()).then_some(context))
}

/// What a grounded call sent: the finish checks the answer's citations
/// against the sections and records each note's usage.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Grounding {
    sections: Vec<NoteContextSection>,
    documents: Vec<NoteDocumentUsage>,
}

/// A decomposition whose run is pending: what the call sends and what the
/// finish needs. Its `Debug` output leaves the input out. Clones share the
/// "sent" flag the request's dispatch hook sets.
#[derive(Clone)]
pub struct PreparedDecomposition {
    session_id: Id,
    run_id: Id,
    owner_id: Id,
    provider: String,
    prompt: DecompositionPrompt,
    input: Value,
    grounding: Option<Grounding>,
    dispatched: Arc<AtomicBool>,
    hook: Arc<dyn Fn() + Send + Sync>,
}

impl PreparedDecomposition {
    /// The session the draft is for; the run registry's key.
    #[must_use]
    pub fn session_id(&self) -> &Id {
        &self.session_id
    }

    /// The pending run; the ledger rows of every attempt link to it.
    #[must_use]
    pub fn run_id(&self) -> &Id {
        &self.run_id
    }

    #[must_use]
    pub fn prompt(&self) -> DecompositionPrompt {
        self.prompt
    }

    /// The structured input ([`build_input`]).
    #[must_use]
    pub fn input(&self) -> &Value {
        &self.input
    }

    /// The notes whose sections the call sends (none for an ungrounded call).
    #[must_use]
    pub fn note_ids(&self) -> Vec<&str> {
        self.grounding.as_ref().map_or_else(Vec::new, |grounding| {
            grounding
                .documents
                .iter()
                .map(|usage| usage.doc_id.as_str())
                .collect()
        })
    }

    /// The structured call: the owner's consent and budget apply, the
    /// session is the conversation, the run the ledger's link, and the dispatch
    /// hook notes when the prompt leaves the process.
    #[must_use]
    pub fn request(&self) -> StructuredRequest<'_> {
        StructuredRequest {
            owner_id: Some(self.owner_id.as_str()),
            session_key: Some(self.session_id.as_str()),
            agent_run_id: Some(self.run_id.as_str()),
            on_dispatch: Some(&*self.hook),
            ..StructuredRequest::new(
                DECOMPOSITION_PURPOSE,
                self.prompt.version(),
                self.prompt.schema_id(),
                &self.input,
            )
        }
    }

    /// The bound of the whole call (one attempt, the repair and slack):
    /// [`ai_runs::call_timeout_ms`], 2 × 120 s + 10 s with the defaults (the
    /// reference's 270 s request bound covers it).
    #[must_use]
    pub fn total_timeout_ms(&self, limits: Option<&PromptLimitOverrides>) -> u64 {
        ai_runs::call_timeout_ms(DECOMPOSITION_PURPOSE, limits)
    }

    /// Whether the prompt left the process (an attempt reached the provider;
    /// a call the consent or budget gate refused never does).
    #[must_use]
    pub fn dispatched(&self) -> bool {
        self.dispatched.load(Ordering::SeqCst)
    }
}

impl fmt::Debug for PreparedDecomposition {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PreparedDecomposition")
            .field("session_id", &self.session_id)
            .field("run_id", &self.run_id)
            .field("provider", &self.provider)
            .field("prompt", &self.prompt)
            .field("input", &"<omitted>")
            .field("notes", &self.note_ids())
            .field("dispatched", &self.dispatched())
            .finish_non_exhaustive()
    }
}

/// Starts the decomposition of a session that reached `decomposition`:
/// builds the input (with the confirmed template, if it is still there, and
/// the goal's notes) and writes the pending run: `caller.device`'s, naming
/// the session it drafts for. Call it in the transaction that moved the
/// session; nothing else changes.
///
/// # Errors
///
/// 422 for an input that cannot be sent (never with the intake's limits);
/// storage failures.
pub(crate) fn prepare(
    unit: &Unit<'_>,
    session: &IntakeSession,
    caller: Caller<'_>,
) -> Result<PreparedDecomposition, AppError> {
    let owner = settings::owner(unit)?;
    let template = match &session.template_id {
        Some(template_id) => templates::get(unit.connection, template_id)?,
        None => None,
    };
    let context = note_context(unit, session, &owner.id)?;
    let prompt = if context.is_some() {
        DecompositionPrompt::Grounded
    } else {
        DecompositionPrompt::Ungrounded
    };
    let mut report = RedactionReport::new();
    let input = build_input(
        &session.input,
        template.as_ref(),
        &resolve_output_language(&owner.locale),
        context.as_ref(),
        &mut report,
    )?;
    let run = ai_runs::start(
        unit,
        &RunStart {
            purpose: DECOMPOSITION_PURPOSE.to_owned(),
            prompt_id_version: prompt.prompt_id_version(),
            provider: caller.provider.to_owned(),
            redaction_report: ai_runs::report_counts(&report),
            device: caller.device.to_owned(),
            intake_session_id: Some(session.id.clone()),
        },
    )?;
    let dispatched = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&dispatched);
    Ok(PreparedDecomposition {
        session_id: session.id.clone(),
        run_id: run.id,
        owner_id: owner.id,
        provider: caller.provider.to_owned(),
        prompt,
        input,
        grounding: context.map(|context| Grounding {
            sections: context.sections,
            documents: context.documents,
        }),
        dispatched,
        hook: Arc::new(move || flag.store(true, Ordering::SeqCst)),
    })
}

/// Why the call was stopped before it answered (the app's run registry
/// knows). Any other stop (the assistant turned off, its address, key or
/// consent changed) is no cause here: the call failed, and the session
/// continues with the manual draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DecompositionAbort {
    /// The person switched to writing it themselves (`enterManualIntakeMode`)
    /// or cancelled the session: the session is left as it is for that call.
    UserCancelled,
    /// The app is closing (or a backup, restore or update stops it): the
    /// session records `ai_interrupted` and resume tries again.
    Shutdown,
}

/// A decomposition that ended in an error the person sees. The session
/// already has its manual draft.
#[derive(Debug, Clone, PartialEq)]
pub enum DecompositionError {
    /// 503 `budget_exceeded`: the owner's AI budget is used up.
    BudgetExceeded { session: Box<IntakeSessionView> },
}

impl DecompositionError {
    /// The problem code.
    #[must_use]
    pub fn code(&self) -> ProblemCode {
        match self {
            DecompositionError::BudgetExceeded { .. } => ProblemCode::BudgetExceeded,
        }
    }

    /// The session as it is now, with its manual draft.
    #[must_use]
    pub fn session(&self) -> &IntakeSessionView {
        match self {
            DecompositionError::BudgetExceeded { session } => session,
        }
    }
}

impl fmt::Display for DecompositionError {
    /// Never user text.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecompositionError::BudgetExceeded { .. } => {
                formatter.write_str("the AI budget is used up; the draft was written without AI")
            }
        }
    }
}

impl std::error::Error for DecompositionError {}

fn step_of(step: GroundedStep) -> DecompositionStep {
    DecompositionStep {
        key: step.key,
        title: step.title,
        deliverable: step.deliverable,
        done_criteria: step.done_criteria,
        kind: match step.kind {
            GroundedStepKind::Prep => StepKind::Prep,
            GroundedStepKind::Work => StepKind::Work,
            GroundedStepKind::Review => StepKind::Review,
            GroundedStepKind::Buffer => StepKind::Buffer,
        },
        estimate: StepEstimate {
            p50_minutes: step.estimate.p50_minutes,
            p90_minutes: step.estimate.p90_minutes,
        },
        depends_on: step.depends_on,
        splittable: step.splittable,
    }
}

/// A draft read from the answer, before the domain rules, with what the
/// grounding check removed.
struct Answer {
    draft: DecompositionDraft,
    issues: Vec<ProposalIssue>,
    hallucinated_refs: Vec<String>,
    /// Removed references by reason (the audit event).
    counts: BTreeMap<&'static str, i64>,
}

/// Reads an answer that passed its schema. An ungrounded answer has the same
/// steps as a grounded one and no evidence. A grounded one is cleaned
/// (SERVER-SPEC §7.8): evidence citing a note or section that was not sent
/// goes, step keys not in the draft go, links in every free text are
/// replaced; each removal is an issue (`hallucinated_ref`, `untrusted_link_removed`)
/// and a reference by ids. Evidence keeps the cited note's change time from
/// the context (else `now`).
fn read_answer(prepared: &PreparedDecomposition, output: &Value, now: Instant) -> Option<Answer> {
    let Some(grounding) = &prepared.grounding else {
        let mut fields = output.as_object()?.clone();
        if fields.contains_key("evidence") {
            return None;
        }
        fields.insert("evidence".into(), Value::Array(Vec::new()));
        let parsed = GroundedDecomposition::from_value(&Value::Object(fields)).ok()?;
        return Some(Answer {
            draft: DecompositionDraft {
                steps: parsed.steps.into_iter().map(step_of).collect(),
                assumptions: parsed.assumptions,
                questions_remaining: parsed.questions_remaining,
                evidence: None,
            },
            issues: Vec::new(),
            hallucinated_refs: Vec::new(),
            counts: BTreeMap::new(),
        });
    };
    let parsed = GroundedDecomposition::from_value(output).ok()?;
    let cleaned =
        sanitize_grounded_decomposition(parsed, &GroundingIndex::of(&grounding.sections, &[]));
    let changed: BTreeMap<&str, i64> = grounding
        .documents
        .iter()
        .map(|usage| (usage.doc_id.as_str(), usage.updated_at))
        .collect();
    // Where each sent section sits in its note, for the evidence citing it.
    let places: BTreeMap<(&str, &str), EvidenceSection> = grounding
        .sections
        .iter()
        .filter_map(|section| {
            Some((
                (section.doc_id.as_str(), section.section_hash.as_str()),
                EvidenceSection {
                    index: u32::try_from(section.index).ok()?,
                    heading: section.heading.clone(),
                },
            ))
        })
        .collect();
    let evidence = cleaned
        .output
        .evidence
        .into_iter()
        .filter_map(|item| {
            Some(DecompositionEvidence {
                kind: match item.kind {
                    ohmydate_llm::EvidenceKind::Fact => EvidenceKind::Fact,
                    ohmydate_llm::EvidenceKind::Inference => EvidenceKind::Inference,
                },
                updated_at: changed
                    .get(item.doc_id.as_str())
                    .and_then(|epoch_ms| Instant::from_epoch_ms(*epoch_ms))
                    .unwrap_or(now),
                section: places
                    .get(&(item.doc_id.as_str(), item.section_hash.as_str()))
                    .cloned(),
                document_id: Id::parse(&item.doc_id)?,
                statement: item.statement,
                section_hash: item.section_hash,
                step_keys: item.step_keys,
            })
        })
        .collect();
    let mut issues = Vec::new();
    let mut hallucinated_refs = Vec::new();
    let mut counts: BTreeMap<&'static str, i64> = BTreeMap::new();
    for removed in cleaned.hallucinated_refs {
        let reason = removed.reason.as_str();
        *counts.entry(reason).or_default() += 1;
        issues.push(ProposalIssue {
            code: "hallucinated_ref".to_owned(),
            message: format!(
                "evidence {} cites an {}; reference removed",
                removed.evidence_index,
                reason.replacen('_', " ", 1)
            ),
        });
        hallucinated_refs.push(removed.reference);
    }
    if cleaned.links_removed > 0 {
        issues.push(ProposalIssue {
            code: "untrusted_link_removed".to_owned(),
            message: format!(
                "{} link(s) removed from note-grounded output",
                cleaned.links_removed
            ),
        });
    }
    Some(Answer {
        draft: DecompositionDraft {
            steps: cleaned.output.steps.into_iter().map(step_of).collect(),
            assumptions: cleaned.output.assumptions,
            questions_remaining: cleaned.output.questions_remaining,
            evidence: Some(evidence),
        },
        issues,
        hallucinated_refs,
        counts,
    })
}

/// Writes the AI draft: checked by the domain rules, saved with every issue
/// even when one blocks approval (the person fixes it first), the session's
/// version unchanged. Removed references are audited by reason.
fn save_answer(
    unit: &Unit<'_>,
    prepared: &PreparedDecomposition,
    answer: Answer,
) -> Result<(), AppError> {
    let now = unit.clock.now();
    let validation = validate_decomposition(&answer.draft);
    let mut issues = intake_cases::proposal_issues(&validation.issues);
    issues.extend(answer.issues);
    let mut hallucinated_refs = validation.hallucinated_refs.clone();
    hallucinated_refs.extend(answer.hallucinated_refs);
    agents::insert_draft(
        unit.connection,
        &DraftProposal {
            id: unit.ids.next_id(),
            run_id: prepared.run_id.clone(),
            session_id: prepared.session_id.clone(),
            issues,
            hallucinated_refs,
            edited_estimate_keys: Vec::new(),
            schema_ok: true,
            policy_ok: !validation.split_requested,
            constraint_ok: validation.issues.is_empty(),
            draft: validation.draft,
            decision: ProposalDecision::Pending,
            version: Version::INITIAL,
            created_at: now,
            updated_at: now,
        },
    )?;
    if !answer.counts.is_empty() {
        audit::insert(
            unit.connection,
            &AuditEvent {
                id: unit.ids.next_id(),
                actor: AuditActor::Agent,
                action: "hallucinated_ref".to_owned(),
                entity: "agent_run".to_owned(),
                entity_id: Some(prepared.run_id.clone()),
                summary: answer
                    .counts
                    .into_iter()
                    .map(|(reason, count)| (reason.to_owned(), AuditValue::Integer(count)))
                    .collect(),
                version: Version::INITIAL,
                created_at: now,
                updated_at: now,
            },
        )?;
    }
    Ok(())
}

/// Records each note the call sent, once the prompt left the process
/// (SERVER-SPEC §7.8 "기록"): whatever the outcome, since a failed call can
/// have sent it too. Ids, version, hashes and size only.
fn record_note_usage(unit: &Unit<'_>, prepared: &PreparedDecomposition) -> Result<(), AppError> {
    let Some(grounding) = &prepared.grounding else {
        return Ok(());
    };
    if !prepared.dispatched() {
        return Ok(());
    }
    let now = unit.clock.now();
    for usage in &grounding.documents {
        let (Some(document_id), Some(document_version), Ok(sent_bytes)) = (
            Id::parse(&usage.doc_id),
            Version::new(usage.version),
            u32::try_from(usage.sent_bytes),
        ) else {
            continue;
        };
        if !is_body_hash(&usage.body_hash) || !are_section_hashes(&usage.section_hashes) {
            continue;
        }
        notes::insert_usage(
            unit.connection,
            &NoteAiUsageRecord {
                id: unit.ids.next_id(),
                document_id,
                agent_run_id: prepared.run_id.clone(),
                purpose: DECOMPOSITION_PURPOSE.to_owned(),
                document_version,
                body_hash: usage.body_hash.clone(),
                section_hashes: usage.section_hashes.clone(),
                sent_bytes,
                created_at: now,
            },
        )?;
    }
    Ok(())
}

fn is_aborted(error: &LlmError) -> bool {
    matches!(error.kind, LlmErrorKind::Unavailable(Unavailable::Aborted))
}

/// Ends a decomposition (the rest of the reference's `#generateDraft`): completes
/// its run, records the notes that were sent, then, while the session still
/// waits for this draft:
///
/// - an answer: the draft, cleaned and checked, saved with its issues; the
///   session is unchanged (its version too);
/// - `UserCancelled`: nothing more (manual mode or the cancel takes over);
/// - `Shutdown`: the session records `ai_interrupted` (version + 1), and
///   resume runs the decomposition again;
/// - any other failure (schema twice, provider, timeout, consent, an abort
///   with no cause): the manual draft, the session manual (version + 1) with
///   no error; a used-up budget the same, then the inner
///   [`DecompositionError::BudgetExceeded`].
///
/// A session that no longer waits (it went manual, was cancelled, or has a
/// draft) is left as it is, and so is everything when the run was already
/// completed. The run ends `succeeded`, `cancelled` (any abort),
/// `budget_exceeded` or `failed`; its cost is its ledger rows'.
///
/// Whatever happened is written, so the transaction must commit: the
/// person's error is the inner `Err`, in an `Ok` (as the capture's is); only
/// a storage failure is the outer one.
///
/// # Errors
///
/// Outer: 404 `intake session`, storage failures. Inner: the budget.
pub fn finish(
    unit: &Unit<'_>,
    prepared: &PreparedDecomposition,
    outcome: Result<StructuredResult, LlmError>,
    abort: Option<DecompositionAbort>,
) -> Result<Result<IntakeSessionView, DecompositionError>, AppError> {
    let completion = match &outcome {
        Ok(result) => ai_runs::answered(result, &prepared.provider),
        Err(error) => {
            let status = if abort.is_some() || is_aborted(error) {
                AgentRunStatus::Cancelled
            } else if error.code() == LlmErrorCode::BudgetExceeded {
                AgentRunStatus::BudgetExceeded
            } else {
                AgentRunStatus::Failed
            };
            ai_runs::failed(error, &prepared.provider, status)
        }
    };
    let completed = ai_runs::complete(unit, &prepared.run_id, &completion)?;
    let language = intake_cases::language(unit)?;
    let session = intake_cases::require_session(unit, &prepared.session_id)?;
    if !completed {
        return Ok(Ok(intake_cases::view(unit, session, language)?));
    }
    record_note_usage(unit, prepared)?;
    let has_draft = agents::latest_draft(unit.connection, &session.id)?.is_some();
    if !session.looks_in_flight(has_draft) {
        return Ok(Ok(intake_cases::view(unit, session, language)?));
    }
    let budget = match outcome {
        Ok(result) => {
            if let Some(answer) = read_answer(prepared, &result.output, unit.clock.now()) {
                save_answer(unit, prepared, answer)?;
                return Ok(Ok(intake_cases::view(unit, session, language)?));
            }
            // A valid answer the draft cannot be read from: a failed call.
            false
        }
        Err(error) => match abort {
            Some(DecompositionAbort::UserCancelled) => {
                return Ok(Ok(intake_cases::view(unit, session, language)?));
            }
            Some(DecompositionAbort::Shutdown) => {
                let next = IntakeSession {
                    error: Some(ohmydate_domain::IntakeErrorInfo::ai_interrupted()),
                    version: session.version.next(),
                    updated_at: unit.clock.now(),
                    ..session
                };
                rows::update_session(unit.connection, &next)?;
                return Ok(Ok(intake_cases::view(unit, next, language)?));
            }
            None => error.code() == LlmErrorCode::BudgetExceeded,
        },
    };
    let mut session = session;
    let answers = intake_cases::answers_of(unit, &session.id)?;
    intake_cases::save_manual_draft(unit, &mut session, &answers, language)?;
    let view = intake_cases::view(unit, session, language)?;
    Ok(if budget {
        Err(DecompositionError::BudgetExceeded {
            session: Box::new(view),
        })
    } else {
        Ok(view)
    })
}
