//! Agent runs and the proposals they make. Phase 2 records only the manual
//! (deterministic) run behind each manual draft; the AI path of phase 3 uses
//! the same rows (`status = pending` while a call is in flight, then
//! [`complete_run`]). A run's cost and token counts follow its `llm_spend`
//! rows ([`set_run_usage`], SERVER-SPEC §7.7).

use std::collections::BTreeMap;

use ohmydate_domain::{
    DecompositionDraft, DecompositionEvidence, DecompositionStep, EvidenceKind, EvidenceSection,
    Id, Instant, MicroUsd, StepEstimate, StepKind, Version, draft_kind,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::json::{self, Document, Fields};
use crate::{StoreError, row};

fn corrupt(table: &'static str, column: &'static str) -> StoreError {
    StoreError::Corrupt { table, column }
}

/// How a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AgentRunStatus {
    Pending,
    Succeeded,
    Failed,
    BudgetExceeded,
    Cancelled,
}

impl AgentRunStatus {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            AgentRunStatus::Pending => "pending",
            AgentRunStatus::Succeeded => "succeeded",
            AgentRunStatus::Failed => "failed",
            AgentRunStatus::BudgetExceeded => "budget_exceeded",
            AgentRunStatus::Cancelled => "cancelled",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "pending" => Some(AgentRunStatus::Pending),
            "succeeded" => Some(AgentRunStatus::Succeeded),
            "failed" => Some(AgentRunStatus::Failed),
            "budget_exceeded" => Some(AgentRunStatus::BudgetExceeded),
            "cancelled" => Some(AgentRunStatus::Cancelled),
            _ => None,
        }
    }
}

/// The metadata of one run: never prompt or response text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRun {
    pub id: Id,
    pub purpose: String,
    pub prompt_id_version: String,
    pub model: String,
    pub provider: String,
    pub tokens_in: u32,
    pub tokens_out: u32,
    pub cost: MicroUsd,
    pub latency_ms: u32,
    pub status: AgentRunStatus,
    /// What redaction replaced in the input, as counts by kind (never the
    /// replaced text).
    pub redaction_report: BTreeMap<String, u64>,
    /// The device whose process makes the call: the name the app gives its
    /// device (as a focus session's `client_id`). `None` on a deterministic
    /// run and on runs from before devices were told apart (schema 16), which
    /// any device may clean up.
    pub device_id: Option<String>,
    /// The interview a decomposition run drafts for.
    pub intake_session_id: Option<Id>,
    pub version: Version,
    pub created_at: Instant,
    pub updated_at: Instant,
}

impl AgentRun {
    /// The run that stands behind a manual draft: deterministic, free and
    /// instant (`decomposition_manual`, `manual@1`).
    #[must_use]
    pub fn manual_decomposition(id: Id, now: Instant) -> Self {
        Self {
            id,
            purpose: "decomposition_manual".to_owned(),
            prompt_id_version: "manual@1".to_owned(),
            model: "deterministic".to_owned(),
            provider: "none".to_owned(),
            tokens_in: 0,
            tokens_out: 0,
            cost: MicroUsd::from_micros(0).unwrap_or(MicroUsd::MAX),
            latency_ms: 0,
            status: AgentRunStatus::Succeeded,
            redaction_report: BTreeMap::new(),
            device_id: None,
            intake_session_id: None,
            version: Version::INITIAL,
            created_at: now,
            updated_at: now,
        }
    }
}

fn report_to_text(report: &BTreeMap<String, u64>) -> Result<String, StoreError> {
    let map: serde_json::Map<String, Value> = report
        .iter()
        .map(|(kind, count)| (kind.clone(), Value::from(*count)))
        .collect();
    json::to_text(&Value::Object(map), "agent_run", "redaction_report")
}

fn report_from_text(text: &str) -> Result<BTreeMap<String, u64>, StoreError> {
    let document = Document::parse(text, "agent_run", "redaction_report")?;
    match document.value() {
        Value::Object(map) => map
            .iter()
            .map(|(kind, count)| {
                count
                    .as_u64()
                    .map(|count| (kind.clone(), count))
                    .ok_or_else(|| document.corrupt())
            })
            .collect(),
        _ => Err(document.corrupt()),
    }
}

pub fn insert_run(connection: &Connection, run: &AgentRun) -> Result<(), StoreError> {
    connection.execute(
        "INSERT INTO agent_run (id, purpose, prompt_id_version, model, provider, tokens_in, \
                                tokens_out, cost_micro_usd, latency_ms, status, redaction_report, \
                                version, created_at, updated_at, device_id, intake_session_id) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?14, ?11, ?12, ?13, ?15, ?16)",
        params![
            run.id.as_str(),
            &run.purpose,
            &run.prompt_id_version,
            &run.model,
            &run.provider,
            run.tokens_in,
            run.tokens_out,
            run.cost.micros(),
            run.latency_ms,
            run.status.as_str(),
            run.version.get(),
            run.created_at.epoch_ms(),
            run.updated_at.epoch_ms(),
            report_to_text(&run.redaction_report)?,
            run.device_id.as_deref(),
            run.intake_session_id.as_ref().map(Id::as_str),
        ],
    )?;
    Ok(())
}

pub fn get_run(connection: &Connection, id: &Id) -> Result<Option<AgentRun>, StoreError> {
    const TABLE: &str = "agent_run";
    let found = connection
        .query_row(
            "SELECT id, purpose, prompt_id_version, model, provider, tokens_in, tokens_out,
                    cost_micro_usd, latency_ms, status, version, created_at, updated_at,
                    redaction_report, device_id, intake_session_id
               FROM agent_run WHERE id = ?1 AND deleted_at IS NULL",
            [id.as_str()],
            |row| {
                Ok((
                    (
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                    ),
                    (
                        row.get::<_, u32>(5)?,
                        row.get::<_, u32>(6)?,
                        row.get::<_, i64>(7)?,
                        row.get::<_, u32>(8)?,
                    ),
                    (
                        row.get::<_, String>(9)?,
                        row.get::<_, i64>(10)?,
                        row.get::<_, i64>(11)?,
                        row.get::<_, i64>(12)?,
                        row.get::<_, String>(13)?,
                    ),
                    (
                        row.get::<_, Option<String>>(14)?,
                        row.get::<_, Option<String>>(15)?,
                    ),
                ))
            },
        )
        .optional()?;
    let Some((
        (id, purpose, prompt_id_version, model, provider),
        (tokens_in, tokens_out, cost, latency_ms),
        (status, version, created_at, updated_at, report),
        (device_id, intake_session_id),
    )) = found
    else {
        return Ok(None);
    };
    Ok(Some(AgentRun {
        id: row::id(TABLE, "id", &id)?,
        purpose,
        prompt_id_version,
        model,
        provider,
        tokens_in,
        tokens_out,
        cost: MicroUsd::from_micros(cost).ok_or_else(|| corrupt(TABLE, "cost_micro_usd"))?,
        latency_ms,
        status: AgentRunStatus::parse(&status).ok_or_else(|| corrupt(TABLE, "status"))?,
        redaction_report: report_from_text(&report)?,
        device_id,
        intake_session_id: intake_session_id
            .map(|text| row::id(TABLE, "intake_session_id", &text))
            .transpose()?,
        version: row::version(TABLE, version)?,
        created_at: row::instant(TABLE, "created_at", created_at)?,
        updated_at: row::instant(TABLE, "updated_at", updated_at)?,
    }))
}

/// How a pending run ended (the reference's `AgentRunCompletion`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunCompletion {
    pub model: String,
    pub provider: String,
    pub tokens_in: u32,
    pub tokens_out: u32,
    pub cost: MicroUsd,
    pub latency_ms: u32,
    /// Anything but `pending`.
    pub status: AgentRunStatus,
}

/// Records how a pending run ended. A run that is no longer pending (the
/// startup sweep cancelled it, or it was completed before) is left as it is:
/// the result is `false` then.
pub fn complete_run(
    connection: &Connection,
    id: &Id,
    completion: &RunCompletion,
    now: Instant,
) -> Result<bool, StoreError> {
    let changed = connection.execute(
        "UPDATE agent_run
            SET model = ?2, provider = ?3, tokens_in = ?4, tokens_out = ?5, cost_micro_usd = ?6,
                latency_ms = ?7, status = ?8, version = version + 1, updated_at = ?9
          WHERE id = ?1 AND status = 'pending' AND deleted_at IS NULL",
        params![
            id.as_str(),
            &completion.model,
            &completion.provider,
            completion.tokens_in,
            completion.tokens_out,
            completion.cost.micros(),
            completion.latency_ms,
            completion.status.as_str(),
            now.epoch_ms(),
        ],
    )?;
    Ok(changed == 1)
}

/// Rewrites a run's cost and token counts, whatever its status (the ledger
/// is the source of a run's usage). `false` for an unknown run.
pub fn set_run_usage(
    connection: &Connection,
    id: &Id,
    cost: MicroUsd,
    tokens_in: u32,
    tokens_out: u32,
    now: Instant,
) -> Result<bool, StoreError> {
    let changed = connection.execute(
        "UPDATE agent_run
            SET cost_micro_usd = ?2, tokens_in = ?3, tokens_out = ?4, version = version + 1,
                updated_at = ?5
          WHERE id = ?1 AND deleted_at IS NULL",
        params![
            id.as_str(),
            cost.micros(),
            tokens_in,
            tokens_out,
            now.epoch_ms()
        ],
    )?;
    Ok(changed == 1)
}

/// Cancels the pending runs `device` may clean up, its own and those that
/// name no device, and returns their ids, oldest first (the startup sweep:
/// one process of a device owns its calls, so a run of the device still
/// pending at start belongs to a process that has ended). Another device's
/// pending runs are left alone: that device may still be calling.
pub fn cancel_pending_runs(
    connection: &Connection,
    device: &str,
    now: Instant,
) -> Result<Vec<Id>, StoreError> {
    let mut statement = connection.prepare(
        "UPDATE agent_run
            SET status = 'cancelled', version = version + 1, updated_at = ?1
          WHERE status = 'pending' AND deleted_at IS NULL
            AND (device_id IS NULL OR device_id = ?2)
         RETURNING id, created_at",
    )?;
    let mut rows = statement
        .query_map(params![now.epoch_ms(), device], |row| {
            Ok((row.get::<_, i64>(1)?, row.get::<_, String>(0)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    rows.sort();
    rows.into_iter()
        .map(|(_, id)| row::id("agent_run", "id", &id))
        .collect()
}

/// True when a device other than `device` has a pending run drafting the
/// interview `session_id`: its call may still answer, so `device` must not
/// mark the interview interrupted.
pub fn drafting_elsewhere(
    connection: &Connection,
    session_id: &Id,
    device: &str,
) -> Result<bool, StoreError> {
    Ok(connection.query_row(
        "SELECT EXISTS (
           SELECT 1 FROM agent_run
            WHERE intake_session_id = ?1 AND status = 'pending' AND deleted_at IS NULL
              AND device_id IS NOT NULL AND device_id <> ?2)",
        params![session_id.as_str(), device],
        |row| row.get(0),
    )?)
}

/// What became of a proposal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProposalDecision {
    Pending,
    Approved,
    Rejected,
    Expired,
}

impl ProposalDecision {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            ProposalDecision::Pending => "pending",
            ProposalDecision::Approved => "approved",
            ProposalDecision::Rejected => "rejected",
            ProposalDecision::Expired => "expired",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "pending" => Some(ProposalDecision::Pending),
            "approved" => Some(ProposalDecision::Approved),
            "rejected" => Some(ProposalDecision::Rejected),
            "expired" => Some(ProposalDecision::Expired),
            _ => None,
        }
    }
}

/// A validation finding kept with a draft (`{code, message}`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposalIssue {
    pub code: String,
    pub message: String,
}

/// A session's decomposition draft, stored as an agent proposal of kind
/// `intake.decomposition:<session id>`. The newest one is the current draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DraftProposal {
    pub id: Id,
    pub run_id: Id,
    pub session_id: Id,
    pub draft: DecompositionDraft,
    pub issues: Vec<ProposalIssue>,
    /// What the draft's checks removed, by ids only: unknown `dependsOn`
    /// keys, and for a grounded AI draft `step:<key>`, `doc:<id>` and
    /// `section:<id>#<hash>` of its evidence. Rows written before phase 3
    /// have none.
    pub hallucinated_refs: Vec<String>,
    /// Steps whose estimate the user changed (approval records them as
    /// `personal`).
    pub edited_estimate_keys: Vec<String>,
    pub schema_ok: bool,
    /// No step asks to be split.
    pub policy_ok: bool,
    /// No validation issue.
    pub constraint_ok: bool,
    pub decision: ProposalDecision,
    pub version: Version,
    pub created_at: Instant,
    pub updated_at: Instant,
}

/// The contract's `DecompositionStep` object (a draft's or a template's).
pub(crate) fn step_to_json(step: &DecompositionStep) -> Value {
    json!({
        "key": step.key,
        "title": step.title,
        "deliverable": step.deliverable,
        "doneCriteria": step.done_criteria,
        "kind": step.kind.as_str(),
        "estimate": {
            "p50Minutes": step.estimate.p50_minutes,
            "p90Minutes": step.estimate.p90_minutes,
        },
        "dependsOn": json::strings(&step.depends_on),
        "splittable": step.splittable,
    })
}

/// The contract's `DecompositionEvidence` object. Its note source also
/// carries the section's `sectionIndex` and `sectionHeading` when known
/// (the fork's members; the contract's source has only the hash).
fn evidence_to_json(item: &DecompositionEvidence) -> Value {
    let mut source = json!({
        "kind": "note",
        "docId": item.document_id.as_str(),
        "sectionHash": item.section_hash,
    });
    if let (Some(section), Some(members)) = (&item.section, source.as_object_mut()) {
        members.insert("sectionIndex".into(), json!(section.index));
        if let Some(heading) = &section.heading {
            members.insert("sectionHeading".into(), json!(heading));
        }
    }
    json!({
        "kind": item.kind.as_str(),
        "statement": item.statement,
        "source": source,
        "stepKeys": json::strings(&item.step_keys),
        "updatedAt": item.updated_at.to_rfc3339(),
    })
}

fn evidence_from_json(fields: &Fields<'_>) -> Result<DecompositionEvidence, StoreError> {
    fields.only(&["kind", "statement", "source", "stepKeys", "updatedAt"])?;
    let source = fields.object("source")?;
    source.only(&[
        "kind",
        "docId",
        "sectionHash",
        "sectionIndex",
        "sectionHeading",
    ])?;
    if source.text("kind")? != "note" {
        return Err(source.corrupt());
    }
    let heading = source.optional_text("sectionHeading")?;
    let section = match source.optional_integer("sectionIndex")? {
        Some(index) => Some(EvidenceSection {
            index: u32::try_from(index).map_err(|_| source.corrupt())?,
            heading,
        }),
        None if heading.is_none() => None,
        None => return Err(source.corrupt()),
    };
    Ok(DecompositionEvidence {
        kind: EvidenceKind::parse(&fields.text("kind")?).ok_or_else(|| fields.corrupt())?,
        statement: fields.text("statement")?,
        document_id: Id::parse(&source.text("docId")?).ok_or_else(|| source.corrupt())?,
        section_hash: source.text("sectionHash")?,
        section,
        step_keys: fields.strings("stepKeys")?,
        updated_at: Instant::parse_rfc3339(&fields.text("updatedAt")?)
            .map_err(|_| fields.corrupt())?,
    })
}

/// The contract's `DecompositionDraft` object; `evidence` only on a
/// grounded AI draft.
#[must_use]
pub fn draft_to_json(draft: &DecompositionDraft) -> Value {
    let steps: Vec<Value> = draft.steps.iter().map(step_to_json).collect();
    let mut value = json!({
        "steps": steps,
        "assumptions": json::strings(&draft.assumptions),
        "questionsRemaining": json::strings(&draft.questions_remaining),
    });
    if let Some(evidence) = &draft.evidence {
        value["evidence"] = Value::Array(evidence.iter().map(evidence_to_json).collect());
    }
    value
}

pub(crate) fn step_from_json(fields: &Fields<'_>) -> Result<DecompositionStep, StoreError> {
    fields.only(&[
        "key",
        "title",
        "deliverable",
        "doneCriteria",
        "kind",
        "estimate",
        "dependsOn",
        "splittable",
    ])?;
    let estimate = fields.object("estimate")?;
    estimate.only(&["p50Minutes", "p90Minutes"])?;
    Ok(DecompositionStep {
        key: fields.text("key")?,
        title: fields.text("title")?,
        deliverable: fields.text("deliverable")?,
        done_criteria: fields.text("doneCriteria")?,
        kind: StepKind::parse(&fields.text("kind")?).ok_or_else(|| fields.corrupt())?,
        estimate: StepEstimate {
            p50_minutes: estimate.unsigned("p50Minutes")?,
            p90_minutes: estimate.unsigned("p90Minutes")?,
        },
        depends_on: fields.strings("dependsOn")?,
        splittable: fields.bool("splittable")?,
    })
}

fn payload_to_text(proposal: &DraftProposal) -> Result<String, StoreError> {
    let issues: Vec<Value> = proposal
        .issues
        .iter()
        .map(|issue| json!({"code": issue.code, "message": issue.message}))
        .collect();
    json::to_text(
        &json!({
            "draft": draft_to_json(&proposal.draft),
            "issues": issues,
            "hallucinatedRefs": json::strings(&proposal.hallucinated_refs),
            "editedEstimateKeys": json::strings(&proposal.edited_estimate_keys),
        }),
        "agent_proposal",
        "payload",
    )
}

struct Payload {
    draft: DecompositionDraft,
    issues: Vec<ProposalIssue>,
    hallucinated_refs: Vec<String>,
    edited_estimate_keys: Vec<String>,
}

fn payload_from_text(text: &str) -> Result<Payload, StoreError> {
    let document = Document::parse(text, "agent_proposal", "payload")?;
    let payload = document.object()?;
    payload.only(&["draft", "issues", "hallucinatedRefs", "editedEstimateKeys"])?;
    let draft = payload.object("draft")?;
    draft.only(&["steps", "assumptions", "questionsRemaining", "evidence"])?;
    let evidence = match draft.get("evidence") {
        None => None,
        Some(_) => Some(
            draft
                .array("evidence")?
                .iter()
                .map(|value| evidence_from_json(&document.fields(value)?))
                .collect::<Result<Vec<_>, _>>()?,
        ),
    };
    let steps = draft
        .array("steps")?
        .iter()
        .map(|value| step_from_json(&document.fields(value)?))
        .collect::<Result<_, _>>()?;
    let issues = payload
        .array("issues")?
        .iter()
        .map(|value| {
            let issue = document.fields(value)?;
            issue.only(&["code", "message"])?;
            Ok(ProposalIssue {
                code: issue.text("code")?,
                message: issue.text("message")?,
            })
        })
        .collect::<Result<_, StoreError>>()?;
    Ok(Payload {
        draft: DecompositionDraft {
            steps,
            assumptions: draft.strings("assumptions")?,
            questions_remaining: draft.strings("questionsRemaining")?,
            evidence,
        },
        issues,
        hallucinated_refs: match payload.get("hallucinatedRefs") {
            None => Vec::new(),
            Some(_) => payload.strings("hallucinatedRefs")?,
        },
        edited_estimate_keys: payload.strings("editedEstimateKeys")?,
    })
}

pub fn insert_draft(connection: &Connection, proposal: &DraftProposal) -> Result<(), StoreError> {
    connection.execute(
        "INSERT INTO agent_proposal (id, run_id, kind, payload, schema_ok, policy_ok, \
                                     constraint_ok, decision, version, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            proposal.id.as_str(),
            proposal.run_id.as_str(),
            draft_kind(&proposal.session_id),
            payload_to_text(proposal)?,
            proposal.schema_ok,
            proposal.policy_ok,
            proposal.constraint_ok,
            proposal.decision.as_str(),
            proposal.version.get(),
            proposal.created_at.epoch_ms(),
            proposal.updated_at.epoch_ms(),
        ],
    )?;
    Ok(())
}

/// Rewrites the payload, the flags, the decision and the version of a stored
/// draft. The caller has checked the session's version.
pub fn update_draft(connection: &Connection, proposal: &DraftProposal) -> Result<(), StoreError> {
    let changed = connection.execute(
        "UPDATE agent_proposal
            SET payload = ?2, schema_ok = ?3, policy_ok = ?4, constraint_ok = ?5, decision = ?6,
                version = ?7, updated_at = ?8
          WHERE id = ?1 AND kind = ?9 AND deleted_at IS NULL",
        params![
            proposal.id.as_str(),
            payload_to_text(proposal)?,
            proposal.schema_ok,
            proposal.policy_ok,
            proposal.constraint_ok,
            proposal.decision.as_str(),
            proposal.version.get(),
            proposal.updated_at.epoch_ms(),
            draft_kind(&proposal.session_id),
        ],
    )?;
    if changed == 1 {
        Ok(())
    } else {
        Err(corrupt("agent_proposal", "id"))
    }
}

/// The session's current draft: its newest live draft proposal.
pub fn latest_draft(
    connection: &Connection,
    session_id: &Id,
) -> Result<Option<DraftProposal>, StoreError> {
    const TABLE: &str = "agent_proposal";
    let found = connection
        .query_row(
            "SELECT id, run_id, payload, schema_ok, policy_ok, constraint_ok, decision, version,
                    created_at, updated_at
               FROM agent_proposal
              WHERE kind = ?1 AND deleted_at IS NULL
              ORDER BY created_at DESC, id DESC
              LIMIT 1",
            [draft_kind(session_id)],
            |row| {
                Ok((
                    (
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ),
                    (
                        row.get::<_, bool>(3)?,
                        row.get::<_, bool>(4)?,
                        row.get::<_, bool>(5)?,
                        row.get::<_, String>(6)?,
                    ),
                    (
                        row.get::<_, i64>(7)?,
                        row.get::<_, i64>(8)?,
                        row.get::<_, i64>(9)?,
                    ),
                ))
            },
        )
        .optional()?;
    let Some((
        (id, run_id, payload),
        (schema_ok, policy_ok, constraint_ok, decision),
        (version, created_at, updated_at),
    )) = found
    else {
        return Ok(None);
    };
    let Payload {
        draft,
        issues,
        hallucinated_refs,
        edited_estimate_keys,
    } = payload_from_text(&payload)?;
    Ok(Some(DraftProposal {
        id: row::id(TABLE, "id", &id)?,
        run_id: row::id(TABLE, "run_id", &run_id)?,
        session_id: session_id.clone(),
        draft,
        issues,
        hallucinated_refs,
        edited_estimate_keys,
        schema_ok,
        policy_ok,
        constraint_ok,
        decision: ProposalDecision::parse(&decision).ok_or_else(|| corrupt(TABLE, "decision"))?,
        version: row::version(TABLE, version)?,
        created_at: row::instant(TABLE, "created_at", created_at)?,
        updated_at: row::instant(TABLE, "updated_at", updated_at)?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    fn id(suffix: u8) -> Id {
        Id::parse(&format!("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c{suffix:02x}")).unwrap()
    }

    fn at(epoch_ms: i64) -> Instant {
        Instant::from_epoch_ms(epoch_ms).unwrap()
    }

    fn step(key: &str, kind: StepKind, depends_on: &[&str]) -> DecompositionStep {
        DecompositionStep {
            key: key.into(),
            title: format!("단계 {key}"),
            deliverable: "결과".into(),
            done_criteria: "끝".into(),
            kind,
            estimate: StepEstimate {
                p50_minutes: 30,
                p90_minutes: 60,
            },
            depends_on: depends_on.iter().map(|&key| key.to_owned()).collect(),
            splittable: kind == StepKind::Work,
        }
    }

    fn proposal(suffix: u8, session: u8, created_ms: i64) -> DraftProposal {
        DraftProposal {
            id: id(suffix),
            run_id: id(0x50),
            session_id: id(session),
            draft: DecompositionDraft {
                steps: vec![
                    step("s1", StepKind::Prep, &[]),
                    step("s2", StepKind::Work, &["s1"]),
                    step("s3", StepKind::Review, &["s2"]),
                ],
                assumptions: vec!["마감: 마감 없음".into()],
                questions_remaining: Vec::new(),
                evidence: None,
            },
            issues: vec![ProposalIssue {
                code: "step_too_large".into(),
                message: "step s2 P50 300m exceeds 240m; split it".into(),
            }],
            hallucinated_refs: Vec::new(),
            edited_estimate_keys: vec!["s2".into()],
            schema_ok: true,
            policy_ok: false,
            constraint_ok: false,
            decision: ProposalDecision::Pending,
            version: Version::INITIAL,
            created_at: at(created_ms),
            updated_at: at(created_ms),
        }
    }

    #[test]
    fn a_manual_run_and_its_draft_round_trip() {
        let store = Store::open_in_memory().unwrap();
        let run = AgentRun::manual_decomposition(id(0x50), at(5));
        store
            .write(|transaction| insert_run(transaction, &run))
            .unwrap();
        assert_eq!(store.read(|c| get_run(c, &run.id)).unwrap(), Some(run));
        assert_eq!(store.read(|c| get_run(c, &id(0x51))).unwrap(), None);

        let older = proposal(0x60, 1, 10);
        let newer = proposal(0x61, 1, 20);
        let other_session = proposal(0x62, 2, 30);
        store
            .write(|transaction| {
                insert_draft(transaction, &newer)?;
                insert_draft(transaction, &older)?;
                insert_draft(transaction, &other_session)
            })
            .unwrap();
        assert_eq!(
            store.read(|c| latest_draft(c, &id(1))).unwrap(),
            Some(newer.clone())
        );
        assert_eq!(store.read(|c| latest_draft(c, &id(3))).unwrap(), None);

        let decided = DraftProposal {
            decision: ProposalDecision::Approved,
            edited_estimate_keys: Vec::new(),
            version: Version::INITIAL.next(),
            updated_at: at(40),
            ..newer
        };
        store
            .write(|transaction| update_draft(transaction, &decided))
            .unwrap();
        assert_eq!(
            store.read(|c| latest_draft(c, &id(1))).unwrap(),
            Some(decided.clone())
        );
        let kind: String = store
            .read(|c| {
                c.query_row(
                    "SELECT kind FROM agent_proposal WHERE id = ?1",
                    [decided.id.as_str()],
                    |row| row.get(0),
                )
            })
            .unwrap();
        assert_eq!(kind, format!("intake.decomposition:{}", id(1)));
        let wrong_session = DraftProposal {
            session_id: id(2),
            ..decided
        };
        assert!(
            store
                .write(|transaction| update_draft(transaction, &wrong_session))
                .is_err()
        );
    }

    #[test]
    fn a_grounded_draft_keeps_its_evidence_and_removed_references() {
        let store = Store::open_in_memory().unwrap();
        let run = AgentRun::manual_decomposition(id(0x50), at(5));
        store
            .write(|transaction| insert_run(transaction, &run))
            .unwrap();
        let evidence = |kind, keys: &[&str], section| DecompositionEvidence {
            kind,
            statement: "노트가 그렇게 말한다".into(),
            document_id: id(0xa1),
            section_hash: "0123456789abcdef".into(),
            section,
            step_keys: keys.iter().map(|&key| key.to_owned()).collect(),
            updated_at: at(1_794_571_200_123),
        };
        let mut grounded = proposal(0x60, 1, 10);
        // With the section's place (its heading too, or none), and without
        // it as phase 3's first drafts were written.
        grounded.draft.evidence = Some(vec![
            evidence(
                EvidenceKind::Fact,
                &["s1", "s3"],
                Some(EvidenceSection {
                    index: 2,
                    heading: Some("자료".into()),
                }),
            ),
            evidence(
                EvidenceKind::Inference,
                &[],
                Some(EvidenceSection {
                    index: 0,
                    heading: None,
                }),
            ),
            evidence(EvidenceKind::Inference, &[], None),
        ]);
        grounded.hallucinated_refs =
            vec!["s9".into(), "step:s9".into(), format!("doc:{}", id(0xa2))];
        let empty = DraftProposal {
            draft: DecompositionDraft {
                evidence: Some(Vec::new()),
                ..grounded.draft.clone()
            },
            ..proposal(0x61, 2, 10)
        };
        store
            .write(|transaction| {
                insert_draft(transaction, &grounded)?;
                insert_draft(transaction, &empty)
            })
            .unwrap();
        assert_eq!(
            store.read(|c| latest_draft(c, &id(1))).unwrap(),
            Some(grounded.clone())
        );
        assert_eq!(
            store.read(|c| latest_draft(c, &id(2))).unwrap(),
            Some(empty)
        );
        let json = draft_to_json(&grounded.draft);
        assert_eq!(
            json["evidence"][0],
            json!({
                "kind": "fact",
                "statement": "노트가 그렇게 말한다",
                "source": {
                    "kind": "note", "docId": id(0xa1).as_str(), "sectionHash": "0123456789abcdef",
                    "sectionIndex": 2, "sectionHeading": "자료"
                },
                "stepKeys": ["s1", "s3"],
                "updatedAt": "2026-11-13T12:00:00.123Z",
            })
        );
        assert_eq!(
            (
                &json["evidence"][1]["source"],
                &json["evidence"][2]["source"]
            ),
            (
                &json!({"kind": "note", "docId": id(0xa1).as_str(), "sectionHash": "0123456789abcdef", "sectionIndex": 0}),
                &json!({"kind": "note", "docId": id(0xa1).as_str(), "sectionHash": "0123456789abcdef"})
            )
        );
        // A manual or ungrounded draft has no `evidence` key at all.
        assert!(
            draft_to_json(&proposal(0x62, 3, 10).draft)
                .get("evidence")
                .is_none()
        );

        // A payload written before phase 3 has no removed references.
        store
            .write(|transaction| -> Result<usize, StoreError> {
                Ok(transaction.execute(
                    "UPDATE agent_proposal SET payload = json_remove(payload, '$.hallucinatedRefs', \
                                                                  '$.draft.evidence') \
                      WHERE id = ?1",
                    [grounded.id.as_str()],
                )?)
            })
            .unwrap();
        let old = store.read(|c| latest_draft(c, &id(1))).unwrap().unwrap();
        assert_eq!(old.hallucinated_refs, Vec::<String>::new());
        assert_eq!(old.draft.evidence, None);

        // Evidence whose source is not a note is not a draft this code wrote.
        store
            .write(|transaction| -> Result<usize, StoreError> {
                Ok(transaction.execute(
                    "UPDATE agent_proposal SET payload = json_set(payload, '$.draft.evidence', \
                                                               json('[{\"kind\":\"fact\",\"statement\":\"x\",\"source\":{\"kind\":\"web\",\"docId\":\"x\",\"sectionHash\":\"x\"},\"stepKeys\":[],\"updatedAt\":\"2026-11-13T12:00:00.000Z\"}]')) \
                      WHERE id = ?1",
                    [grounded.id.as_str()],
                )?)
            })
            .unwrap();
        assert!(matches!(
            store.read(|c| latest_draft(c, &id(1))),
            Err(StoreError::Corrupt {
                table: "agent_proposal",
                column: "payload"
            })
        ));
    }

    fn pending(suffix: u8, created_ms: i64) -> AgentRun {
        AgentRun {
            purpose: "decomposition".into(),
            prompt_id_version: "decomposition@v3".into(),
            model: "unknown".into(),
            provider: "api.deepseek.com".into(),
            status: AgentRunStatus::Pending,
            redaction_report: BTreeMap::from([("email".to_owned(), 2), ("phone".to_owned(), 1)]),
            device_id: Some("this-device".into()),
            ..AgentRun::manual_decomposition(id(suffix), at(created_ms))
        }
    }

    /// A pending run another device writes (sync brings it here).
    fn pending_on(device: &str, suffix: u8, created_ms: i64) -> AgentRun {
        AgentRun {
            device_id: Some(device.into()),
            ..pending(suffix, created_ms)
        }
    }

    /// A pending run from before devices were told apart (schema 16).
    fn pending_of_old(suffix: u8, created_ms: i64) -> AgentRun {
        AgentRun {
            device_id: None,
            ..pending(suffix, created_ms)
        }
    }

    /// An interview (and its goal) a decomposition run can draft for.
    fn interview(store: &Store, suffix: u8) -> Id {
        let session = id(suffix);
        store
            .write(|transaction| -> Result<(), StoreError> {
                transaction.execute(
                    "INSERT OR IGNORE INTO goal (id, title, status, created_at, updated_at) \
                     VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3cff', '졸업', 'active', 1, 1)",
                    [],
                )?;
                transaction.execute(
                    "INSERT INTO intake_session (id, goal_id, state, input, round, manual, \
                                                 created_at, updated_at) \
                     VALUES (?1, '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3cff', 'decomposition', \
                             '{\"title\":\"보고서\"}', 1, 0, 1, 1)",
                    [session.as_str()],
                )?;
                Ok(())
            })
            .unwrap();
        session
    }

    fn drafting(run: AgentRun, session: &Id) -> AgentRun {
        AgentRun {
            intake_session_id: Some(session.clone()),
            ..run
        }
    }

    fn completion(status: AgentRunStatus) -> RunCompletion {
        RunCompletion {
            model: "deepseek-chat".into(),
            provider: "api.deepseek.com".into(),
            tokens_in: 1_200,
            tokens_out: 300,
            cost: MicroUsd::from_micros(450).unwrap(),
            latency_ms: 2_500,
            status,
        }
    }

    #[test]
    fn a_pending_run_is_completed_once() {
        let store = Store::open_in_memory().unwrap();
        let run = pending(0x50, 5);
        store
            .write(|transaction| insert_run(transaction, &run))
            .unwrap();
        assert_eq!(
            store.read(|c| get_run(c, &run.id)).unwrap(),
            Some(run.clone())
        );

        let done = completion(AgentRunStatus::Succeeded);
        assert!(
            store
                .write(|transaction| complete_run(transaction, &run.id, &done, at(9)))
                .unwrap()
        );
        let completed = store.read(|c| get_run(c, &run.id)).unwrap().unwrap();
        assert_eq!(
            completed,
            AgentRun {
                model: done.model.clone(),
                tokens_in: 1_200,
                tokens_out: 300,
                cost: done.cost,
                latency_ms: 2_500,
                status: AgentRunStatus::Succeeded,
                version: Version::INITIAL.next(),
                updated_at: at(9),
                ..run.clone()
            }
        );
        // Not pending any more: a late completion changes nothing.
        assert!(
            !store
                .write(|transaction| {
                    complete_run(
                        transaction,
                        &run.id,
                        &completion(AgentRunStatus::Failed),
                        at(10),
                    )
                })
                .unwrap()
        );
        assert_eq!(
            store.read(|c| get_run(c, &run.id)).unwrap(),
            Some(completed.clone())
        );
        assert!(
            !store
                .write(|transaction| complete_run(transaction, &id(0x5f), &done, at(10)))
                .unwrap()
        );

        // The ledger rewrites the usage whatever the status.
        assert!(
            store
                .write(|transaction| {
                    set_run_usage(
                        transaction,
                        &run.id,
                        MicroUsd::from_micros(900).unwrap(),
                        7,
                        8,
                        at(11),
                    )
                })
                .unwrap()
        );
        let synced = store.read(|c| get_run(c, &run.id)).unwrap().unwrap();
        assert_eq!(
            (synced.cost.micros(), synced.tokens_in, synced.tokens_out),
            (900, 7, 8)
        );
        assert_eq!(synced.version.get(), 3);
        assert_eq!(synced.status, AgentRunStatus::Succeeded);
    }

    #[test]
    fn the_sweep_cancels_the_devices_pending_runs_and_nothing_else() {
        let store = Store::open_in_memory().unwrap();
        store
            .write(|transaction| {
                insert_run(transaction, &pending(0x52, 30))?;
                insert_run(transaction, &pending(0x51, 10))?;
                insert_run(
                    transaction,
                    &AgentRun::manual_decomposition(id(0x53), at(20)),
                )?;
                // From before devices were told apart: no device's, so any
                // device's sweep takes it.
                insert_run(transaction, &pending_of_old(0x54, 15))?;
                // Another device may still be calling.
                insert_run(transaction, &pending_on("other-device", 0x55, 5))
            })
            .unwrap();
        let cancelled = store
            .write(|transaction| cancel_pending_runs(transaction, "this-device", at(40)))
            .unwrap();
        assert_eq!(cancelled, [id(0x51), id(0x54), id(0x52)]);
        let run = store.read(|c| get_run(c, &id(0x51))).unwrap().unwrap();
        assert_eq!(run.status, AgentRunStatus::Cancelled);
        assert_eq!((run.version.get(), run.updated_at), (2, at(40)));
        assert_eq!(
            store
                .read(|c| get_run(c, &id(0x53)))
                .unwrap()
                .unwrap()
                .status,
            AgentRunStatus::Succeeded
        );
        let elsewhere = store.read(|c| get_run(c, &id(0x55))).unwrap().unwrap();
        assert_eq!(elsewhere, pending_on("other-device", 0x55, 5));
        assert!(
            store
                .write(|transaction| cancel_pending_runs(transaction, "this-device", at(50)))
                .unwrap()
                .is_empty()
        );
        // That device's own sweep takes it.
        assert_eq!(
            store
                .write(|transaction| cancel_pending_runs(transaction, "other-device", at(60)))
                .unwrap(),
            [id(0x55)]
        );
    }

    #[test]
    fn a_run_keeps_its_device_and_its_interview() {
        let store = Store::open_in_memory().unwrap();
        let session = interview(&store, 1);
        let run = drafting(pending(0x50, 5), &session);
        store
            .write(|transaction| insert_run(transaction, &run))
            .unwrap();
        let stored = store.read(|c| get_run(c, &run.id)).unwrap().unwrap();
        assert_eq!(stored, run);
        assert_eq!(
            (
                stored.device_id.as_deref(),
                stored.intake_session_id.as_ref()
            ),
            (Some("this-device"), Some(&session))
        );
        // Completing the run leaves both as written.
        assert!(
            store
                .write(|transaction| {
                    complete_run(
                        transaction,
                        &run.id,
                        &completion(AgentRunStatus::Succeeded),
                        at(9),
                    )
                })
                .unwrap()
        );
        let completed = store.read(|c| get_run(c, &run.id)).unwrap().unwrap();
        assert_eq!(
            (completed.device_id, completed.intake_session_id),
            (Some("this-device".to_owned()), Some(session))
        );
        // A deterministic run names neither.
        let manual = AgentRun::manual_decomposition(id(0x51), at(6));
        store
            .write(|transaction| insert_run(transaction, &manual))
            .unwrap();
        let read = store.read(|c| get_run(c, &manual.id)).unwrap().unwrap();
        assert_eq!((read.device_id, read.intake_session_id), (None, None));
    }

    #[test]
    fn a_run_names_a_real_interview_and_a_device_name_of_one_to_two_hundred_characters() {
        let store = Store::open_in_memory().unwrap();
        // No such interview: the key refuses it.
        let unknown = drafting(pending(0x50, 5), &id(9));
        assert!(
            store
                .write(|transaction| insert_run(transaction, &unknown))
                .is_err()
        );
        for refused in [String::new(), "기".repeat(201)] {
            let run = AgentRun {
                device_id: Some(refused),
                ..pending(0x51, 5)
            };
            assert!(
                store
                    .write(|transaction| insert_run(transaction, &run))
                    .is_err()
            );
        }
        let longest = AgentRun {
            device_id: Some("기".repeat(200)),
            ..pending(0x52, 5)
        };
        store
            .write(|transaction| insert_run(transaction, &longest))
            .unwrap();
        assert_eq!(
            store.read(|c| get_run(c, &longest.id)).unwrap(),
            Some(longest)
        );
        // A malformed interview id is corrupt, not a panic.
        interview(&store, 1);
        store
            .write(|transaction| -> Result<(), StoreError> {
                transaction.execute_batch(
                    "INSERT INTO intake_session (id, goal_id, state, input, round, manual, \
                                                 created_at, updated_at) \
                     VALUES ('zzzzzzzz-zzzz-zzzz-zzzz-zzzzzzzzzzzz', \
                             '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3cff', 'decomposition', '{}', 1, \
                             0, 1, 1); \
                     UPDATE agent_run SET intake_session_id = 'zzzzzzzz-zzzz-zzzz-zzzz-zzzzzzzzzzzz' \
                      WHERE id = '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c52';",
                )?;
                Ok(())
            })
            .unwrap();
        assert!(matches!(
            store.read(|c| get_run(c, &id(0x52))),
            Err(StoreError::Corrupt {
                table: "agent_run",
                column: "intake_session_id"
            })
        ));
    }

    #[test]
    fn only_another_devices_pending_run_drafts_an_interview_elsewhere() {
        let store = Store::open_in_memory().unwrap();
        let session = interview(&store, 1);
        let other_session = interview(&store, 2);
        let elsewhere = |device: &str| {
            store
                .read(|c| drafting_elsewhere(c, &session, device))
                .unwrap()
        };
        assert!(!elsewhere("this-device"));

        // This device's own call: elsewhere only for another device.
        store
            .write(|transaction| insert_run(transaction, &drafting(pending(0x50, 5), &session)))
            .unwrap();
        assert!(!elsewhere("this-device"));
        assert!(elsewhere("other-device"));
        store
            .write(|transaction| {
                complete_run(
                    transaction,
                    &id(0x50),
                    &completion(AgentRunStatus::Failed),
                    at(6),
                )
            })
            .unwrap();
        assert!(!elsewhere("other-device"), "a run that ended calls no more");

        // A run from before devices were told apart is no device's, and a
        // run drafting another interview is not this one's.
        store
            .write(|transaction| {
                insert_run(transaction, &drafting(pending_of_old(0x51, 7), &session))?;
                insert_run(
                    transaction,
                    &drafting(pending_on("other-device", 0x52, 8), &other_session),
                )?;
                insert_run(transaction, &pending_on("other-device", 0x53, 9))
            })
            .unwrap();
        assert!(!elsewhere("this-device"));

        store
            .write(|transaction| {
                insert_run(
                    transaction,
                    &drafting(pending_on("other-device", 0x54, 10), &session),
                )
            })
            .unwrap();
        assert!(elsewhere("this-device"));
        assert!(!elsewhere("other-device"));
    }

    #[test]
    fn a_malformed_redaction_report_is_corrupt() {
        let store = Store::open_in_memory().unwrap();
        store
            .write(|transaction| insert_run(transaction, &pending(0x50, 5)))
            .unwrap();
        for report in [r#"{"email":-1}"#, r#"{"email":"2"}"#, "[]"] {
            store
                .write(|transaction| -> Result<usize, StoreError> {
                    Ok(transaction
                        .execute("UPDATE agent_run SET redaction_report = ?1", [report])?)
                })
                .unwrap_or_else(|error| {
                    // The schema itself refuses a report that is not an object.
                    assert_eq!(report, "[]", "{error:?}");
                    0
                });
            if report != "[]" {
                assert!(
                    matches!(
                        store.read(|c| get_run(c, &id(0x50))),
                        Err(StoreError::Corrupt {
                            table: "agent_run",
                            column: "redaction_report"
                        })
                    ),
                    "{report}"
                );
            }
        }
    }

    #[test]
    fn a_proposal_needs_its_run_and_a_known_decision() {
        let store = Store::open_in_memory().unwrap();
        assert!(
            store
                .write(|transaction| insert_draft(transaction, &proposal(0x60, 1, 10)))
                .is_err()
        );
        assert!(
            payload_from_text(
                r#"{"draft":{"steps":[],"assumptions":[]},"issues":[],"editedEstimateKeys":[]}"#
            )
            .is_err()
        );
        assert!(payload_from_text(r#"{"draft":{"steps":[{"key":"s1"}],"assumptions":[],"questionsRemaining":[]},"issues":[],"editedEstimateKeys":[]}"#).is_err());
        for status in [
            AgentRunStatus::Pending,
            AgentRunStatus::Succeeded,
            AgentRunStatus::Failed,
            AgentRunStatus::BudgetExceeded,
            AgentRunStatus::Cancelled,
        ] {
            assert_eq!(AgentRunStatus::parse(status.as_str()), Some(status));
        }
        assert_eq!(ProposalDecision::parse("maybe"), None);
    }
}
