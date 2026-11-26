//! Replan proposals (`replan_proposal`) and the suppression a rejection
//! leaves (`replan_suppression`).
//!
//! One proposal per plan and reason can be pending, and a rejection holds
//! its plan and reason back (DECISIONS D34; the spec keys both by owner and
//! reason). The daily caps count every proposal of the file.
//!
//! JSON columns hold the contract's camelCase shapes: the affected task ids
//! (`[id]`), the candidate (`{blocks, metrics, changedBlocks, bound, flags,
//! explanation, explanationItems}`) and the before snapshot (`{capturedAt,
//! blocks, metrics}`). A candidate of the wrong shape is
//! [`StoreError::Corrupt`]; a snapshot of the wrong shape is read as absent,
//! so a client says "comparison unavailable" instead of showing a partial
//! diff (FU-72). A rejection's reason is written and never read back.

use ohmydate_domain::{
    BlockStatus, Id, Instant, PlanPolicy, ReplanBefore, ReplanBeforeBlock, ReplanBeforeMetrics,
    ReplanCandidate, ReplanFlag, ReplanProposal, ReplanProposalState, ReplanReason,
    ReplanTaskSlack, ReplanTrigger, ReplanTriggerKind, Version,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Map, Value};

use crate::json::{self, Document};
use crate::plans::{blocks_json, blocks_of, items_json, items_of, metrics_json, metrics_of};
use crate::{StoreError, row};

const PROPOSAL: &str = "replan_proposal";
const SUPPRESSION: &str = "replan_suppression";

const COLUMNS: &str = "id, plan_id, trigger_kind, reason_code, detected_at, affected_task_ids, \
                       candidate, before_snapshot, policy, base_plan_version_id, \
                       base_plan_version, availability_version, state, result_plan_version_id, \
                       expires_at, version, created_at, updated_at";

/// The most blocks and task slacks a snapshot may hold (the contract's
/// `maxItems`).
const MAX_BEFORE_BLOCKS: usize = 5_000;
const MAX_BEFORE_TASK_SLACKS: usize = 500;

fn corrupt(table: &'static str, column: &'static str) -> StoreError {
    StoreError::Corrupt { table, column }
}

// --- JSON forms ---------------------------------------------------------------

fn ids_json(ids: &[Id]) -> Value {
    Value::Array(ids.iter().map(|id| Value::String(id.to_string())).collect())
}

fn read_ids(text: &str) -> Result<Vec<Id>, StoreError> {
    let document = Document::parse(text, PROPOSAL, "affected_task_ids")?;
    document
        .strings_of(document.value())?
        .iter()
        .map(|id| Id::parse(id).ok_or_else(|| document.corrupt()))
        .collect()
}

fn candidate_json(candidate: &ReplanCandidate) -> Value {
    let mut object = Map::new();
    object.insert("blocks".into(), blocks_json(&candidate.blocks));
    object.insert("metrics".into(), metrics_json(&candidate.metrics));
    object.insert(
        "changedBlocks".into(),
        Value::from(candidate.changed_blocks),
    );
    object.insert("bound".into(), Value::from(candidate.bound));
    object.insert(
        "flags".into(),
        Value::Array(
            candidate
                .flags
                .iter()
                .map(|flag| Value::String(flag.as_str().into()))
                .collect(),
        ),
    );
    object.insert("explanation".into(), json::strings(&candidate.explanation));
    object.insert(
        "explanationItems".into(),
        items_json(&candidate.explanation_items),
    );
    Value::Object(object)
}

fn read_candidate(text: &str) -> Result<ReplanCandidate, StoreError> {
    let document = Document::parse(text, PROPOSAL, "candidate")?;
    let fields = document.object()?;
    fields.only(&[
        "blocks",
        "metrics",
        "changedBlocks",
        "bound",
        "flags",
        "explanation",
        "explanationItems",
    ])?;
    let part = |key: &str| fields.get(key).ok_or_else(|| document.corrupt());
    Ok(ReplanCandidate {
        blocks: blocks_of(&document, part("blocks")?)?,
        metrics: metrics_of(&document, part("metrics")?)?,
        changed_blocks: fields.unsigned("changedBlocks")?,
        bound: fields.unsigned("bound")?,
        flags: fields
            .strings("flags")?
            .iter()
            .map(|flag| ReplanFlag::parse(flag).ok_or_else(|| document.corrupt()))
            .collect::<Result<_, _>>()?,
        explanation: fields.strings("explanation")?,
        explanation_items: items_of(&document, part("explanationItems")?)?,
    })
}

fn before_json(before: &ReplanBefore) -> Value {
    let blocks = before
        .blocks
        .iter()
        .map(|block| {
            let mut object = Map::new();
            object.insert("id".into(), Value::String(block.id.to_string()));
            object.insert(
                "planVersionId".into(),
                Value::String(block.plan_version_id.to_string()),
            );
            object.insert("taskId".into(), Value::String(block.task_id.to_string()));
            object.insert("startAt".into(), Value::String(block.start_at.to_rfc3339()));
            object.insert("endAt".into(), Value::String(block.end_at.to_rfc3339()));
            object.insert("locked".into(), Value::Bool(block.locked));
            object.insert("status".into(), Value::String(block.status.as_str().into()));
            object.insert("version".into(), Value::from(block.version.get()));
            Value::Object(object)
        })
        .collect();
    let task_slack = before
        .metrics
        .task_slack
        .iter()
        .map(|slack| {
            let mut object = Map::new();
            object.insert("taskId".into(), Value::String(slack.task_id.to_string()));
            object.insert("dueAt".into(), Value::String(slack.due_at.to_rfc3339()));
            object.insert("slackMin".into(), json::number(slack.slack_min));
            Value::Object(object)
        })
        .collect();
    let mut metrics = Map::new();
    metrics.insert(
        "totalFocusMin".into(),
        json::number(before.metrics.total_focus_min),
    );
    metrics.insert(
        "minSlackMin".into(),
        json::number(before.metrics.min_slack_min),
    );
    metrics.insert("taskSlack".into(), Value::Array(task_slack));
    let mut object = Map::new();
    object.insert(
        "capturedAt".into(),
        Value::String(before.captured_at.to_rfc3339()),
    );
    object.insert("blocks".into(), Value::Array(blocks));
    object.insert("metrics".into(), Value::Object(metrics));
    Value::Object(object)
}

/// The members of `value` when it is an object with exactly the `keys`.
fn exactly<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Map<String, Value>> {
    let Value::Object(map) = value else {
        return None;
    };
    (map.len() == keys.len() && keys.iter().all(|key| map.contains_key(*key))).then_some(map)
}

fn instant_of(value: &Value) -> Option<Instant> {
    Instant::parse_rfc3339(value.as_str()?).ok()
}

fn id_of(value: &Value) -> Option<Id> {
    Id::parse(value.as_str()?)
}

/// A finite JSON number (`type: number`).
fn number_of(value: &Value) -> Option<f64> {
    value.as_f64().filter(|number| number.is_finite())
}

fn before_block(value: &Value) -> Option<ReplanBeforeBlock> {
    let fields = exactly(
        value,
        &[
            "id",
            "planVersionId",
            "taskId",
            "startAt",
            "endAt",
            "locked",
            "status",
            "version",
        ],
    )?;
    Some(ReplanBeforeBlock {
        id: id_of(&fields["id"])?,
        plan_version_id: id_of(&fields["planVersionId"])?,
        task_id: id_of(&fields["taskId"])?,
        start_at: instant_of(&fields["startAt"])?,
        end_at: instant_of(&fields["endAt"])?,
        locked: fields["locked"].as_bool()?,
        status: BlockStatus::parse(fields["status"].as_str()?)?,
        version: u32::try_from(fields["version"].as_u64()?)
            .ok()
            .and_then(Version::new)?,
    })
}

fn task_slack(value: &Value) -> Option<ReplanTaskSlack> {
    let fields = exactly(value, &["taskId", "dueAt", "slackMin"])?;
    Some(ReplanTaskSlack {
        task_id: id_of(&fields["taskId"])?,
        due_at: instant_of(&fields["dueAt"])?,
        slack_min: number_of(&fields["slackMin"])?,
    })
}

/// A stored snapshot, checked against the contract's `ReplanBefore` schema
/// (strict instants and ids, no extra members, the minimums and item
/// limits). Anything wrong makes the whole snapshot absent; it is never
/// repaired (`parseBefore`).
fn read_before(text: &str) -> Option<ReplanBefore> {
    let value: Value = serde_json::from_str(text).ok()?;
    let fields = exactly(&value, &["capturedAt", "blocks", "metrics"])?;
    let blocks = fields["blocks"].as_array()?;
    if blocks.len() > MAX_BEFORE_BLOCKS {
        return None;
    }
    let metrics = exactly(
        &fields["metrics"],
        &["totalFocusMin", "minSlackMin", "taskSlack"],
    )?;
    let slacks = metrics["taskSlack"].as_array()?;
    if slacks.len() > MAX_BEFORE_TASK_SLACKS {
        return None;
    }
    let total_focus_min = number_of(&metrics["totalFocusMin"]).filter(|total| *total >= 0.0)?;
    Some(ReplanBefore {
        captured_at: instant_of(&fields["capturedAt"])?,
        blocks: blocks.iter().map(before_block).collect::<Option<_>>()?,
        metrics: ReplanBeforeMetrics {
            total_focus_min,
            min_slack_min: number_of(&metrics["minSlackMin"])?,
            task_slack: slacks.iter().map(task_slack).collect::<Option<_>>()?,
        },
    })
}

// --- proposals ----------------------------------------------------------------

type Raw = (
    String,
    String,
    String,
    String,
    i64,
    String,
    String,
    Option<String>,
    String,
    String,
    i64,
    i64,
    String,
    Option<String>,
    i64,
    i64,
    i64,
    i64,
);

fn raw(row: &Row<'_>) -> rusqlite::Result<Raw> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
        row.get(9)?,
        row.get(10)?,
        row.get(11)?,
        row.get(12)?,
        row.get(13)?,
        row.get(14)?,
        row.get(15)?,
        row.get(16)?,
        row.get(17)?,
    ))
}

fn version_column(column: &'static str, value: i64) -> Result<Version, StoreError> {
    u32::try_from(value)
        .ok()
        .and_then(Version::new)
        .ok_or_else(|| corrupt(PROPOSAL, column))
}

fn proposal(raw: Raw) -> Result<ReplanProposal, StoreError> {
    let (
        id,
        plan_id,
        trigger_kind,
        reason_code,
        detected_at,
        affected_task_ids,
        candidate,
        before,
        policy,
        base_plan_version_id,
        base_plan_version,
        availability_version,
        state,
        result_plan_version_id,
        expires_at,
        version,
        created_at,
        updated_at,
    ) = raw;
    Ok(ReplanProposal {
        id: row::id(PROPOSAL, "id", &id)?,
        plan_id: row::id(PROPOSAL, "plan_id", &plan_id)?,
        trigger: ReplanTrigger {
            kind: ReplanTriggerKind::parse(&trigger_kind)
                .ok_or_else(|| corrupt(PROPOSAL, "trigger_kind"))?,
            reason: ReplanReason::parse(&reason_code)
                .ok_or_else(|| corrupt(PROPOSAL, "reason_code"))?,
            detected_at: row::instant(PROPOSAL, "detected_at", detected_at)?,
            affected_task_ids: read_ids(&affected_task_ids)?,
        },
        base_plan_version_id: row::id(PROPOSAL, "base_plan_version_id", &base_plan_version_id)?,
        base_plan_version: version_column("base_plan_version", base_plan_version)?,
        availability_version: version_column("availability_version", availability_version)?,
        candidate: read_candidate(&candidate)?,
        before: before.as_deref().and_then(read_before),
        policy: PlanPolicy::parse(&policy).ok_or_else(|| corrupt(PROPOSAL, "policy"))?,
        state: ReplanProposalState::parse(&state).ok_or_else(|| corrupt(PROPOSAL, "state"))?,
        result_plan_version_id: result_plan_version_id
            .map(|id| row::id(PROPOSAL, "result_plan_version_id", &id))
            .transpose()?,
        expires_at: row::instant(PROPOSAL, "expires_at", expires_at)?,
        version: row::version(PROPOSAL, version)?,
        created_at: row::instant(PROPOSAL, "created_at", created_at)?,
        updated_at: row::instant(PROPOSAL, "updated_at", updated_at)?,
    })
}

/// Inserts a proposal.
pub fn insert(connection: &Connection, proposal: &ReplanProposal) -> Result<(), StoreError> {
    let before = proposal
        .before
        .as_ref()
        .map(|before| json::to_text(&before_json(before), PROPOSAL, "before_snapshot"))
        .transpose()?;
    connection.execute(
        &format!(
            "INSERT INTO replan_proposal ({COLUMNS}) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)"
        ),
        params![
            proposal.id.as_str(),
            proposal.plan_id.as_str(),
            proposal.trigger.kind.as_str(),
            proposal.trigger.reason.as_str(),
            proposal.trigger.detected_at.epoch_ms(),
            json::to_text(
                &ids_json(&proposal.trigger.affected_task_ids),
                PROPOSAL,
                "affected_task_ids"
            )?,
            json::to_text(&candidate_json(&proposal.candidate), PROPOSAL, "candidate")?,
            before,
            proposal.policy.as_str(),
            proposal.base_plan_version_id.as_str(),
            proposal.base_plan_version.get(),
            proposal.availability_version.get(),
            proposal.state.as_str(),
            proposal.result_plan_version_id.as_ref().map(Id::as_str),
            proposal.expires_at.epoch_ms(),
            proposal.version.get(),
            proposal.created_at.epoch_ms(),
            proposal.updated_at.epoch_ms(),
        ],
    )?;
    Ok(())
}

/// A live proposal by id, whatever its state.
pub fn get(connection: &Connection, id: &Id) -> Result<Option<ReplanProposal>, StoreError> {
    connection
        .query_row(
            &format!("SELECT {COLUMNS} FROM replan_proposal WHERE id = ?1 AND deleted_at IS NULL"),
            [id.as_str()],
            raw,
        )
        .optional()?
        .map(proposal)
        .transpose()
}

/// Live proposals newest first (by id), of one state or of any, strictly
/// before the id `before` when given; at most `limit`.
pub fn list(
    connection: &Connection,
    state: Option<ReplanProposalState>,
    before: Option<&Id>,
    limit: u32,
) -> Result<Vec<ReplanProposal>, StoreError> {
    let mut statement = connection.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM replan_proposal
          WHERE deleted_at IS NULL
            AND (?1 IS NULL OR state = ?1)
            AND (?2 IS NULL OR id < ?2)
          ORDER BY id DESC
          LIMIT ?3"
    ))?;
    let rows = statement.query_map(
        params![
            state.map(ReplanProposalState::as_str),
            before.map(Id::as_str),
            limit
        ],
        raw,
    )?;
    rows.map(|result| proposal(result?)).collect()
}

/// Rewrites what can change of a proposal: its state, the version its
/// approval made, `version` and `updated_at`. What it proposes never
/// changes. The caller has checked the state inside the same transaction.
pub fn update(connection: &Connection, proposal: &ReplanProposal) -> Result<(), StoreError> {
    let changed = connection.execute(
        "UPDATE replan_proposal
            SET state = ?2, result_plan_version_id = ?3, version = ?4, updated_at = ?5
          WHERE id = ?1 AND deleted_at IS NULL",
        params![
            proposal.id.as_str(),
            proposal.state.as_str(),
            proposal.result_plan_version_id.as_ref().map(Id::as_str),
            proposal.version.get(),
            proposal.updated_at.epoch_ms(),
        ],
    )?;
    if changed != 1 {
        return Err(corrupt(PROPOSAL, "id"));
    }
    Ok(())
}

/// Marks a proposal rejected at `version` and `now`, keeping the user's
/// optional reason with the row. The reason is never read back.
pub fn reject(
    connection: &Connection,
    id: &Id,
    reason: Option<&str>,
    version: Version,
    now: Instant,
) -> Result<(), StoreError> {
    let changed = connection.execute(
        "UPDATE replan_proposal
            SET state = 'rejected', reject_reason = ?2, rejected_at = ?4, version = ?3,
                updated_at = ?4
          WHERE id = ?1 AND deleted_at IS NULL",
        params![id.as_str(), reason, version.get(), now.epoch_ms()],
    )?;
    if changed != 1 {
        return Err(corrupt(PROPOSAL, "id"));
    }
    Ok(())
}

/// Marks `expired`, each at its next version, every pending proposal that
/// is past its expiry (`expires_at <= now`) or whose plan no longer has its
/// base version as the current one (or is deleted); returns how many
/// (`expireStale`).
pub fn expire_stale(connection: &Connection, now: Instant) -> Result<usize, StoreError> {
    Ok(connection.execute(
        "UPDATE replan_proposal
            SET state = 'expired', version = version + 1, updated_at = ?1
          WHERE state = 'pending' AND deleted_at IS NULL
            AND (expires_at <= ?1
                 OR NOT EXISTS (SELECT 1 FROM plan p
                                 WHERE p.id = replan_proposal.plan_id
                                   AND p.current_version_id = replan_proposal.base_plan_version_id
                                   AND p.deleted_at IS NULL))",
        [now.epoch_ms()],
    )?)
}

/// Marks `superseded`, each at its next version, the pending proposals of
/// `plan_id` with `reason`; returns how many. A user's request replaces
/// them so. Other plans' proposals are left (DECISIONS D34).
pub fn supersede_pending(
    connection: &Connection,
    plan_id: &Id,
    reason: ReplanReason,
    now: Instant,
) -> Result<usize, StoreError> {
    Ok(connection.execute(
        "UPDATE replan_proposal
            SET state = 'superseded', version = version + 1, updated_at = ?3
          WHERE state = 'pending' AND plan_id = ?1 AND reason_code = ?2
            AND deleted_at IS NULL",
        params![plan_id.as_str(), reason.as_str(), now.epoch_ms()],
    )?)
}

/// The pending proposal of `plan_id` with `reason`, if there is one (at
/// most one is).
pub fn pending_with_reason(
    connection: &Connection,
    plan_id: &Id,
    reason: ReplanReason,
) -> Result<Option<Id>, StoreError> {
    connection
        .query_row(
            "SELECT id FROM replan_proposal
              WHERE state = 'pending' AND plan_id = ?1 AND reason_code = ?2
                AND deleted_at IS NULL",
            params![plan_id.as_str(), reason.as_str()],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .map(|id| row::id(PROPOSAL, "id", &id))
        .transpose()
}

/// How many proposals were made in `[from, to)`, whatever became of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MadeCounts {
    pub total: u32,
    pub early_completion: u32,
}

/// The proposals made in `[from, to)`, of every state and kind, and the
/// early-completion ones among them (the daily caps).
pub fn made_between(
    connection: &Connection,
    from: Instant,
    to: Instant,
) -> Result<MadeCounts, StoreError> {
    let (total, early): (i64, i64) = connection.query_row(
        "SELECT count(*), count(*) FILTER (WHERE trigger_kind = 'early_completion')
           FROM replan_proposal
          WHERE created_at >= ?1 AND created_at < ?2 AND deleted_at IS NULL",
        params![from.epoch_ms(), to.epoch_ms()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok(MadeCounts {
        total: u32::try_from(total).map_err(|_| corrupt(PROPOSAL, "id"))?,
        early_completion: u32::try_from(early).map_err(|_| corrupt(PROPOSAL, "id"))?,
    })
}

// --- suppressions -------------------------------------------------------------

/// Until when a rejected reason is held back for one plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suppression {
    pub id: Id,
    pub plan_id: Id,
    pub reason: ReplanReason,
    pub until: Instant,
    pub version: Version,
    pub created_at: Instant,
    pub updated_at: Instant,
}

/// The live suppression of `reason` for `plan_id`, whatever its `until`.
pub fn suppression(
    connection: &Connection,
    plan_id: &Id,
    reason: ReplanReason,
) -> Result<Option<Suppression>, StoreError> {
    connection
        .query_row(
            "SELECT id, until, version, created_at, updated_at FROM replan_suppression
              WHERE plan_id = ?1 AND reason_code = ?2 AND deleted_at IS NULL",
            params![plan_id.as_str(), reason.as_str()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            },
        )
        .optional()?
        .map(|(id, until, version, created_at, updated_at)| {
            Ok(Suppression {
                id: row::id(SUPPRESSION, "id", &id)?,
                plan_id: plan_id.clone(),
                reason,
                until: row::instant(SUPPRESSION, "until", until)?,
                version: row::version(SUPPRESSION, version)?,
                created_at: row::instant(SUPPRESSION, "created_at", created_at)?,
                updated_at: row::instant(SUPPRESSION, "updated_at", updated_at)?,
            })
        })
        .transpose()
}

/// Holds `reason` back for `plan_id` until `until`, or later if it already
/// is: a new row takes `id`; an existing one keeps its id, moves to the
/// later of the two instants and its next version
/// (`greatest(until, excluded.until)`). Other plans are not held back
/// (DECISIONS D34).
pub fn suppress(
    connection: &Connection,
    id: &Id,
    plan_id: &Id,
    reason: ReplanReason,
    until: Instant,
    now: Instant,
) -> Result<(), StoreError> {
    connection.execute(
        "INSERT INTO replan_suppression
                (id, plan_id, reason_code, until, created_at, updated_at, version)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5, 1)
         ON CONFLICT (plan_id, reason_code) DO UPDATE
            SET until = max(until, excluded.until), updated_at = excluded.updated_at,
                version = version + 1, deleted_at = NULL",
        params![
            id.as_str(),
            plan_id.as_str(),
            reason.as_str(),
            until.epoch_ms(),
            now.epoch_ms()
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::{CodeParam, CodedItem, Plan, PlanBlock, PlanMetrics, PlanStatus};

    use super::*;
    use crate::blocks::tests::{at, id, sample_plan, sample_version, store_with_task};
    use crate::{Store, plans};

    const MINUTE_MS: i64 = 60_000;
    const DAY_MS: i64 = 86_400_000;

    fn metrics() -> PlanMetrics {
        PlanMetrics {
            total_focus_min: 120.0,
            min_slack_min: -12.5,
            max_daily_load_min: 120.0,
            avg_daily_load_min: 40.0,
            context_switches: 1.0,
            changed_blocks: 2.0,
            deficit_min: 0.0,
            capacity_deficit_min: 0.0,
            p90_coverage_ratio: 1.0,
        }
    }

    fn before() -> ReplanBefore {
        ReplanBefore {
            captured_at: at(9),
            blocks: vec![ReplanBeforeBlock {
                id: id(0x30),
                plan_version_id: id(0x20),
                task_id: id(1),
                start_at: at(600 * MINUTE_MS),
                end_at: at(660 * MINUTE_MS),
                locked: true,
                status: BlockStatus::Planned,
                version: Version::new(2).unwrap(),
            }],
            metrics: ReplanBeforeMetrics {
                total_focus_min: 60.0,
                min_slack_min: 30.5,
                task_slack: vec![ReplanTaskSlack {
                    task_id: id(1),
                    due_at: at(DAY_MS),
                    slack_min: 30.5,
                }],
            },
        }
    }

    fn sample(suffix: u8, reason: ReplanReason) -> ReplanProposal {
        ReplanProposal {
            id: id(suffix),
            plan_id: id(0x10),
            trigger: ReplanTrigger {
                kind: ReplanTriggerKind::UserRequest,
                reason,
                detected_at: at(9),
                affected_task_ids: vec![id(1)],
            },
            base_plan_version_id: id(0x20),
            base_plan_version: Version::new(3).unwrap(),
            availability_version: Version::new(2).unwrap(),
            candidate: ReplanCandidate {
                blocks: vec![PlanBlock {
                    task_id: id(1),
                    start_at: at(700 * MINUTE_MS),
                    end_at: at(760 * MINUTE_MS),
                }],
                metrics: metrics(),
                changed_blocks: 2,
                bound: 4,
                flags: vec![ReplanFlag::Infeasible, ReplanFlag::CapacityDeficit],
                explanation: vec!["Policy front_loaded".into()],
                explanation_items: vec![CodedItem {
                    code: "policy_summary".into(),
                    params: vec![
                        ("blocks".into(), CodeParam::Number(1.0)),
                        ("policy".into(), CodeParam::Text("front_loaded".into())),
                    ],
                }],
            },
            before: Some(before()),
            policy: PlanPolicy::FrontLoaded,
            state: ReplanProposalState::Pending,
            result_plan_version_id: None,
            expires_at: at(9 + DAY_MS),
            version: Version::INITIAL,
            created_at: at(9),
            updated_at: at(9),
        }
    }

    /// A store with task `id(1)`, plan `id(0x10)` (active, current version
    /// `id(0x20)`) with versions `id(0x20)` and `id(0x21)`, and plan
    /// `id(0x11)` with version `id(0x22)`.
    fn store() -> Store {
        let store = store_with_task();
        store
            .write(|transaction| -> Result<(), StoreError> {
                plans::insert(transaction, &sample_plan(0x10))?;
                plans::insert(transaction, &sample_plan(0x11))?;
                plans::insert_version(transaction, &sample_version(0x20, 0x10, 1))?;
                plans::insert_version(transaction, &sample_version(0x21, 0x10, 2))?;
                plans::insert_version(transaction, &sample_version(0x22, 0x11, 1))?;
                plans::update(
                    transaction,
                    &Plan {
                        status: PlanStatus::Active,
                        current_version_id: Some(id(0x20)),
                        ..sample_plan(0x10)
                    },
                )
            })
            .unwrap();
        store
    }

    fn execute(store: &Store, sql: &str) {
        store
            .write(|t| -> Result<usize, StoreError> { Ok(t.execute(sql, [])?) })
            .unwrap();
    }

    fn states(store: &Store) -> Vec<(Id, ReplanProposalState, u32)> {
        store
            .read(|c| list(c, None, None, 100))
            .unwrap()
            .into_iter()
            .map(|proposal| (proposal.id, proposal.state, proposal.version.get()))
            .collect()
    }

    #[test]
    fn a_proposal_reads_back_whole_and_only_its_state_changes() {
        let store = store();
        let pending = sample(0x40, ReplanReason::UserRequest);
        store.write(|t| insert(t, &pending)).unwrap();
        assert_eq!(
            store.read(|c| get(c, &pending.id)).unwrap(),
            Some(pending.clone())
        );
        assert_eq!(store.read(|c| get(c, &id(0x41))).unwrap(), None);

        let approved = ReplanProposal {
            state: ReplanProposalState::Approved,
            result_plan_version_id: Some(id(0x21)),
            version: pending.version.next(),
            updated_at: at(10),
            ..pending.clone()
        };
        store.write(|t| update(t, &approved)).unwrap();
        assert_eq!(store.read(|c| get(c, &pending.id)).unwrap(), Some(approved));

        // The columns hold the contract's shapes.
        let (affected, candidate, snapshot): (String, String, String) = store
            .read(|c| {
                c.query_row(
                    "SELECT affected_task_ids, candidate, before_snapshot FROM replan_proposal",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
            })
            .unwrap();
        let affected: Value = serde_json::from_str(&affected).unwrap();
        assert_eq!(affected, serde_json::json!([id(1).as_str()]));
        let candidate: Value = serde_json::from_str(&candidate).unwrap();
        assert_eq!(candidate["changedBlocks"], 2);
        assert_eq!(candidate["bound"], 4);
        assert_eq!(
            candidate["flags"],
            serde_json::json!(["infeasible", "capacity_deficit"])
        );
        assert_eq!(candidate["metrics"]["minSlackMin"], -12.5);
        assert_eq!(
            candidate["explanationItems"],
            serde_json::json!([{
                "code": "policy_summary",
                "params": {"blocks": 1, "policy": "front_loaded"},
            }])
        );
        let snapshot: Value = serde_json::from_str(&snapshot).unwrap();
        assert_eq!(
            snapshot,
            serde_json::json!({
                "capturedAt": "1970-01-01T00:00:00.009Z",
                "blocks": [{
                    "id": id(0x30).as_str(),
                    "planVersionId": id(0x20).as_str(),
                    "taskId": id(1).as_str(),
                    "startAt": "1970-01-01T10:00:00.000Z",
                    "endAt": "1970-01-01T11:00:00.000Z",
                    "locked": true,
                    "status": "planned",
                    "version": 2,
                }],
                "metrics": {
                    "totalFocusMin": 60,
                    "minSlackMin": 30.5,
                    "taskSlack": [{
                        "taskId": id(1).as_str(),
                        "dueAt": "1970-01-02T00:00:00.000Z",
                        "slackMin": 30.5,
                    }],
                },
            })
        );
    }

    #[test]
    fn a_proposal_without_a_snapshot_reads_back_without_one() {
        let store = store();
        let proposal = ReplanProposal {
            before: None,
            ..sample(0x40, ReplanReason::UserRequest)
        };
        store.write(|t| insert(t, &proposal)).unwrap();
        assert_eq!(
            store.read(|c| get(c, &proposal.id)).unwrap(),
            Some(proposal)
        );
    }

    // replan-before-snapshot.test.ts "FU-72: malformed persisted snapshots are
    // dropped from GET and list (negative)".
    #[test]
    fn a_snapshot_that_breaks_the_contract_is_dropped_whole_and_never_repaired() {
        let store = store();
        let proposal = sample(0x40, ReplanReason::UserRequest);
        store.write(|t| insert(t, &proposal)).unwrap();
        let original: Value = serde_json::from_str(
            &store
                .read(|c| {
                    c.query_row("SELECT before_snapshot FROM replan_proposal", [], |row| {
                        row.get::<_, String>(0)
                    })
                })
                .unwrap(),
        )
        .unwrap();
        type Mutation = Box<dyn Fn(&mut Value)>;
        let variants: Vec<(&str, Mutation)> = vec![
            (
                "bad instant",
                Box::new(|b: &mut Value| b["capturedAt"] = "not-an-instant".into()),
            ),
            (
                "negative focus",
                Box::new(|b: &mut Value| b["metrics"]["totalFocusMin"] = (-1).into()),
            ),
            (
                "wrong id format",
                Box::new(|b: &mut Value| b["blocks"][0]["id"] = "not-a-uuid".into()),
            ),
            (
                "an id that is not version 7",
                Box::new(|b: &mut Value| {
                    b["blocks"][0]["taskId"] = "0193a8f2-6c1e-4b41-9a2e-2f1d6a0b3c01".into()
                }),
            ),
            (
                "version bounds",
                Box::new(|b: &mut Value| b["blocks"][0]["version"] = 0.into()),
            ),
            (
                "unknown status",
                Box::new(|b: &mut Value| b["blocks"][0]["status"] = "weird".into()),
            ),
            (
                "nonexistent calendar date",
                Box::new(|b: &mut Value| b["capturedAt"] = "2026-02-30T00:00:00Z".into()),
            ),
            (
                "hour 24",
                Box::new(|b: &mut Value| b["capturedAt"] = "2026-11-12T24:00:00Z".into()),
            ),
            (
                "minute 60",
                Box::new(|b: &mut Value| b["capturedAt"] = "2026-11-12T23:60:00Z".into()),
            ),
            (
                "missing offset",
                Box::new(|b: &mut Value| b["capturedAt"] = "2026-11-12T10:00:00".into()),
            ),
            (
                "nested invalid block instant",
                Box::new(|b: &mut Value| b["blocks"][0]["startAt"] = "2026-02-30T00:00:00Z".into()),
            ),
            (
                "nested invalid slack instant",
                Box::new(|b: &mut Value| {
                    b["metrics"]["taskSlack"][0]["dueAt"] = "2026-11-12T24:00:00Z".into();
                }),
            ),
            (
                "an extra member",
                Box::new(|b: &mut Value| b["blocks"][0]["note"] = "x".into()),
            ),
            (
                "a missing member",
                Box::new(|b: &mut Value| {
                    b["metrics"].as_object_mut().unwrap().remove("minSlackMin");
                }),
            ),
            (
                "not a boolean",
                Box::new(|b: &mut Value| b["blocks"][0]["locked"] = 1.into()),
            ),
            (
                "a fractional version",
                Box::new(|b: &mut Value| b["blocks"][0]["version"] = 1.5.into()),
            ),
        ];
        for (label, mutate) in variants {
            let mut changed = original.clone();
            mutate(&mut changed);
            let text = changed.to_string();
            store
                .write(|t| -> Result<usize, StoreError> {
                    Ok(t.execute(
                        "UPDATE replan_proposal SET before_snapshot = ?1",
                        [text.as_str()],
                    )?)
                })
                .unwrap();
            let read = store.read(|c| get(c, &proposal.id)).unwrap().unwrap();
            assert_eq!(read.before, None, "{label}");
            assert_eq!(read.candidate, proposal.candidate, "{label}");
            let listed = store.read(|c| list(c, None, None, 10)).unwrap();
            assert_eq!(listed[0].before, None, "{label}");
        }
        // The stored text is left as it was: nothing repairs it.
        let kept: String = store
            .read(|c| {
                c.query_row("SELECT before_snapshot FROM replan_proposal", [], |row| {
                    row.get(0)
                })
            })
            .unwrap();
        assert!(kept.contains("\"version\":1.5"));
    }

    #[test]
    fn a_candidate_or_a_trigger_of_the_wrong_shape_is_corrupt() {
        let store = store();
        for (column, value) in [
            ("candidate", r#"{"blocks":[]}"#),
            ("affected_task_ids", r#"["x"]"#),
            ("affected_task_ids", r#"[1]"#),
        ] {
            store
                .write(|t| insert(t, &sample(0x40, ReplanReason::UserRequest)))
                .unwrap();
            store
                .write(|t| -> Result<usize, StoreError> {
                    Ok(t.execute(
                        &format!("UPDATE replan_proposal SET {column} = ?1"),
                        [value],
                    )?)
                })
                .unwrap();
            assert!(
                matches!(
                    store.read(|c| get(c, &id(0x40))),
                    Err(StoreError::Corrupt {
                        table: PROPOSAL,
                        ..
                    })
                ),
                "{column} = {value}"
            );
            execute(&store, "DELETE FROM replan_proposal");
        }
        let mut candidate = candidate_json(&sample(0x40, ReplanReason::UserRequest).candidate);
        candidate["flags"] = serde_json::json!(["weird"]);
        store
            .write(|t| insert(t, &sample(0x40, ReplanReason::UserRequest)))
            .unwrap();
        let text = candidate.to_string();
        store
            .write(|t| -> Result<usize, StoreError> {
                Ok(t.execute("UPDATE replan_proposal SET candidate = ?1", [text.as_str()])?)
            })
            .unwrap();
        assert!(store.read(|c| get(c, &id(0x40))).is_err());
    }

    #[test]
    fn the_schema_refuses_a_proposal_that_does_not_hold_together() {
        let store = store();
        let refused = [
            // Approved without the version it made, or a version without
            // the approval.
            ReplanProposal {
                state: ReplanProposalState::Approved,
                ..sample(0x40, ReplanReason::UserRequest)
            },
            ReplanProposal {
                result_plan_version_id: Some(id(0x21)),
                ..sample(0x41, ReplanReason::UserRequest)
            },
            // A base version of another plan, or of no plan.
            ReplanProposal {
                base_plan_version_id: id(0x22),
                ..sample(0x42, ReplanReason::UserRequest)
            },
            ReplanProposal {
                base_plan_version_id: id(0x29),
                ..sample(0x43, ReplanReason::UserRequest)
            },
            // An approval by another plan's version.
            ReplanProposal {
                state: ReplanProposalState::Approved,
                result_plan_version_id: Some(id(0x22)),
                ..sample(0x44, ReplanReason::UserRequest)
            },
            ReplanProposal {
                plan_id: id(0x19),
                ..sample(0x45, ReplanReason::UserRequest)
            },
            // Expiring when it is made.
            ReplanProposal {
                expires_at: at(9),
                ..sample(0x46, ReplanReason::UserRequest)
            },
        ];
        for proposal in refused {
            assert!(
                store.write(|t| insert(t, &proposal)).is_err(),
                "{proposal:?}"
            );
        }
        assert!(states(&store).is_empty());
        // Updating a proposal that is not there is refused too.
        assert!(
            store
                .write(|t| update(t, &sample(0x47, ReplanReason::UserRequest)))
                .is_err()
        );
        assert!(
            store
                .write(|t| reject(t, &id(0x47), None, Version::INITIAL, at(10)))
                .is_err()
        );
    }

    /// [`sample`] of plan `id(0x11)` (its version `id(0x22)`).
    fn sample_of_other_plan(suffix: u8, reason: ReplanReason) -> ReplanProposal {
        ReplanProposal {
            plan_id: id(0x11),
            base_plan_version_id: id(0x22),
            ..sample(suffix, reason)
        }
    }

    // DECISIONS D34: one pending proposal per plan and reason.
    #[test]
    fn one_proposal_per_plan_and_reason_can_be_pending_and_the_rest_is_history() {
        let store = store();
        let (mine, theirs) = (id(0x10), id(0x11));
        store
            .write(|t| insert(t, &sample(0x40, ReplanReason::UserRequest)))
            .unwrap();
        assert!(
            store
                .write(|t| insert(t, &sample(0x41, ReplanReason::UserRequest)))
                .is_err()
        );
        store
            .write(|t| insert(t, &sample(0x42, ReplanReason::DependencyChange)))
            .unwrap();
        // Another plan has its own pending proposal with the same reason.
        store
            .write(|t| insert(t, &sample_of_other_plan(0x43, ReplanReason::UserRequest)))
            .unwrap();
        assert!(
            store
                .write(|t| insert(t, &sample_of_other_plan(0x44, ReplanReason::UserRequest)))
                .is_err()
        );
        let pending = |plan: &Id, reason: ReplanReason| {
            store
                .read(|c| pending_with_reason(c, plan, reason))
                .unwrap()
        };
        assert_eq!(pending(&mine, ReplanReason::UserRequest), Some(id(0x40)));
        assert_eq!(pending(&theirs, ReplanReason::UserRequest), Some(id(0x43)));
        assert_eq!(pending(&mine, ReplanReason::CommitmentOverlap), None);
        assert_eq!(pending(&theirs, ReplanReason::DependencyChange), None);
        assert_eq!(
            store
                .write(|t| supersede_pending(t, &mine, ReplanReason::UserRequest, at(20)))
                .unwrap(),
            1
        );
        assert_eq!(pending(&mine, ReplanReason::UserRequest), None);
        // The other plan's proposal stays pending.
        assert_eq!(pending(&theirs, ReplanReason::UserRequest), Some(id(0x43)));
        store
            .write(|t| insert(t, &sample(0x41, ReplanReason::UserRequest)))
            .unwrap();
        assert_eq!(
            states(&store),
            [
                (id(0x43), ReplanProposalState::Pending, 1),
                (id(0x42), ReplanProposalState::Pending, 1),
                (id(0x41), ReplanProposalState::Pending, 1),
                (id(0x40), ReplanProposalState::Superseded, 2),
            ]
        );
        // Nothing of another plan, or of a plan that does not exist, is
        // superseded.
        assert_eq!(
            store
                .write(|t| supersede_pending(t, &id(0x7f), ReplanReason::UserRequest, at(30)))
                .unwrap(),
            0
        );
    }

    #[test]
    fn a_rejection_keeps_the_reason_with_the_row_and_never_reads_it_back() {
        let store = store();
        let pending = sample(0x40, ReplanReason::UserRequest);
        store.write(|t| insert(t, &pending)).unwrap();
        store
            .write(|t| {
                reject(
                    t,
                    &pending.id,
                    Some("다음 주에 할게요"),
                    Version::new(2).unwrap(),
                    at(30),
                )
            })
            .unwrap();
        let read = store.read(|c| get(c, &pending.id)).unwrap().unwrap();
        assert_eq!(
            (read.state, read.version.get(), read.updated_at),
            (ReplanProposalState::Rejected, 2, at(30))
        );
        assert!(!format!("{read:?}").contains("다음 주"));
        let (reason, rejected_at): (Option<String>, Option<i64>) = store
            .read(|c| {
                c.query_row(
                    "SELECT reject_reason, rejected_at FROM replan_proposal",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
            })
            .unwrap();
        assert_eq!(
            (reason.as_deref(), rejected_at),
            (Some("다음 주에 할게요"), Some(30))
        );
        // A reason belongs to a rejected row only.
        store
            .write(|t| insert(t, &sample(0x41, ReplanReason::DependencyChange)))
            .unwrap();
        assert!(
            store
                .write(|t| -> Result<usize, StoreError> {
                    Ok(t.execute(
                        "UPDATE replan_proposal SET reject_reason = 'x' WHERE id = ?1",
                        [id(0x41).as_str()],
                    )?)
                })
                .is_err()
        );
    }

    #[test]
    fn stale_pending_proposals_expire_and_others_stay() {
        let store = store();
        // Pending and fresh; pending past its expiry; pending on another
        // version than the plan's current one; rejected and past expiry.
        store
            .write(|t| insert(t, &sample(0x40, ReplanReason::UserRequest)))
            .unwrap();
        store
            .write(|t| {
                insert(
                    t,
                    &ReplanProposal {
                        expires_at: at(100),
                        ..sample(0x41, ReplanReason::DependencyChange)
                    },
                )
            })
            .unwrap();
        store
            .write(|t| {
                insert(
                    t,
                    &ReplanProposal {
                        base_plan_version_id: id(0x21),
                        ..sample(0x42, ReplanReason::CommitmentOverlap)
                    },
                )
            })
            .unwrap();
        store
            .write(|t| {
                insert(
                    t,
                    &ReplanProposal {
                        expires_at: at(100),
                        ..sample(0x43, ReplanReason::DeadlineSlackNegative)
                    },
                )
            })
            .unwrap();
        store
            .write(|t| reject(t, &id(0x43), None, Version::new(2).unwrap(), at(20)))
            .unwrap();
        // The expiry instant itself is stale (`expires_at <= now`).
        assert_eq!(store.write(|t| expire_stale(t, at(100))).unwrap(), 2);
        assert_eq!(
            states(&store),
            [
                (id(0x43), ReplanProposalState::Rejected, 2),
                (id(0x42), ReplanProposalState::Expired, 2),
                (id(0x41), ReplanProposalState::Expired, 2),
                (id(0x40), ReplanProposalState::Pending, 1),
            ]
        );
        assert_eq!(store.write(|t| expire_stale(t, at(100))).unwrap(), 0);
        // A deleted plan takes its pending proposals with it.
        execute(&store, "UPDATE plan SET deleted_at = 50");
        assert_eq!(store.write(|t| expire_stale(t, at(101))).unwrap(), 1);
        let read = store.read(|c| get(c, &id(0x40))).unwrap().unwrap();
        assert_eq!(
            (read.state, read.updated_at),
            (ReplanProposalState::Expired, at(101))
        );
    }

    #[test]
    fn the_list_is_newest_first_by_state_and_cursor() {
        let store = store();
        for (suffix, reason) in [
            (0x40, ReplanReason::UserRequest),
            (0x41, ReplanReason::DependencyChange),
            (0x42, ReplanReason::CommitmentOverlap),
        ] {
            store.write(|t| insert(t, &sample(suffix, reason))).unwrap();
        }
        store
            .write(|t| reject(t, &id(0x41), None, Version::new(2).unwrap(), at(20)))
            .unwrap();
        let ids = |state, before: Option<&Id>, limit| -> Vec<Id> {
            store
                .read(|c| list(c, state, before, limit))
                .unwrap()
                .into_iter()
                .map(|proposal| proposal.id)
                .collect()
        };
        assert_eq!(ids(None, None, 10), [id(0x42), id(0x41), id(0x40)]);
        assert_eq!(ids(None, None, 2), [id(0x42), id(0x41)]);
        assert_eq!(ids(None, Some(&id(0x41)), 10), [id(0x40)]);
        assert_eq!(
            ids(Some(ReplanProposalState::Pending), None, 10),
            [id(0x42), id(0x40)]
        );
        assert_eq!(
            ids(Some(ReplanProposalState::Rejected), None, 10),
            [id(0x41)]
        );
        assert!(ids(Some(ReplanProposalState::Approved), None, 10).is_empty());
        execute(
            &store,
            "UPDATE replan_proposal SET deleted_at = 30 WHERE id = '0193a8f2-6c1e-7b41-9a2e-2f1d6a0b3c42'",
        );
        assert_eq!(ids(None, None, 10), [id(0x41), id(0x40)]);
        assert_eq!(store.read(|c| get(c, &id(0x42))).unwrap(), None);
    }

    #[test]
    fn a_day_counts_every_proposal_made_in_it_and_the_early_completions() {
        let store = store();
        let made = |suffix: u8, kind, reason, created: i64| ReplanProposal {
            trigger: ReplanTrigger {
                kind,
                ..sample(suffix, reason).trigger
            },
            created_at: at(created),
            updated_at: at(created),
            expires_at: at(created + DAY_MS),
            ..sample(suffix, reason)
        };
        for proposal in [
            made(
                0x40,
                ReplanTriggerKind::UserRequest,
                ReplanReason::UserRequest,
                1_000,
            ),
            made(
                0x41,
                ReplanTriggerKind::EarlyCompletion,
                ReplanReason::EarlyCompletionCapacity,
                2_000,
            ),
            made(
                0x42,
                ReplanTriggerKind::DeadlineRisk,
                ReplanReason::DeadlineSlackNegative,
                3_000,
            ),
        ] {
            store.write(|t| insert(t, &proposal)).unwrap();
        }
        store
            .write(|t| reject(t, &id(0x40), None, Version::new(2).unwrap(), at(4_000)))
            .unwrap();
        let counts = |from, to| store.read(|c| made_between(c, at(from), at(to))).unwrap();
        assert_eq!(
            counts(1_000, 3_001),
            MadeCounts {
                total: 3,
                early_completion: 1
            }
        );
        // [from, to): the end is outside.
        assert_eq!(
            counts(1_000, 3_000),
            MadeCounts {
                total: 2,
                early_completion: 1
            }
        );
        assert_eq!(counts(2_001, 3_000), MadeCounts::default());
    }

    #[test]
    fn a_suppression_only_ever_moves_later() {
        let store = store();
        let plan = id(0x10);
        let held =
            |plan: &Id, reason: ReplanReason| store.read(|c| suppression(c, plan, reason)).unwrap();
        assert_eq!(held(&plan, ReplanReason::UserRequest), None);
        store
            .write(|t| {
                suppress(
                    t,
                    &id(0x50),
                    &plan,
                    ReplanReason::UserRequest,
                    at(DAY_MS),
                    at(10),
                )
            })
            .unwrap();
        let first = held(&plan, ReplanReason::UserRequest).unwrap();
        assert_eq!(
            first,
            Suppression {
                id: id(0x50),
                plan_id: plan.clone(),
                reason: ReplanReason::UserRequest,
                until: at(DAY_MS),
                version: Version::INITIAL,
                created_at: at(10),
                updated_at: at(10),
            }
        );
        // An earlier until keeps the later one; the row keeps its id.
        store
            .write(|t| {
                suppress(
                    t,
                    &id(0x51),
                    &plan,
                    ReplanReason::UserRequest,
                    at(500),
                    at(20),
                )
            })
            .unwrap();
        let second = held(&plan, ReplanReason::UserRequest).unwrap();
        assert_eq!(
            (
                second.id.clone(),
                second.until,
                second.version.get(),
                second.updated_at
            ),
            (id(0x50), at(DAY_MS), 2, at(20))
        );
        store
            .write(|t| {
                suppress(
                    t,
                    &id(0x52),
                    &plan,
                    ReplanReason::UserRequest,
                    at(2 * DAY_MS),
                    at(30),
                )
            })
            .unwrap();
        assert_eq!(
            held(&plan, ReplanReason::UserRequest).unwrap().until,
            at(2 * DAY_MS)
        );
        // Reasons are held back one by one.
        assert_eq!(held(&plan, ReplanReason::DependencyChange), None);
        // So are plans (DECISIONS D34): the other plan is not held back, and
        // its own rejection makes its own row.
        let other = id(0x11);
        assert_eq!(held(&other, ReplanReason::UserRequest), None);
        store
            .write(|t| {
                suppress(
                    t,
                    &id(0x54),
                    &other,
                    ReplanReason::UserRequest,
                    at(DAY_MS + 40),
                    at(40),
                )
            })
            .unwrap();
        assert_eq!(
            held(&other, ReplanReason::UserRequest).map(|row| (row.id, row.until)),
            Some((id(0x54), at(DAY_MS + 40)))
        );
        assert_eq!(
            held(&plan, ReplanReason::UserRequest).map(|row| (row.id, row.until)),
            Some((id(0x50), at(2 * DAY_MS)))
        );
        // A suppression that would end before it starts is refused, and so is
        // one of a plan that does not exist.
        assert!(
            store
                .write(|t| {
                    suppress(
                        t,
                        &id(0x53),
                        &plan,
                        ReplanReason::CommitmentOverlap,
                        at(5),
                        at(5),
                    )
                })
                .is_err()
        );
        assert!(
            store
                .write(|t| {
                    suppress(
                        t,
                        &id(0x55),
                        &id(0x7f),
                        ReplanReason::CommitmentOverlap,
                        at(DAY_MS),
                        at(5),
                    )
                })
                .is_err()
        );
    }
}
