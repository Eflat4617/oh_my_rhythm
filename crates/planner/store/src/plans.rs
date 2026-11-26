//! Plans, their candidates and their approved versions.
//!
//! JSON columns hold the contract's camelCase shapes: the scope
//! (`{"goalId": …}` or `{"taskIds": […]}`), a candidate's blocks
//! (`[{"taskId", "startAt", "endAt"}]`), metrics and coded explanation items
//! (`[{"code", "params": {…}}]`).

use ohmydate_domain::{
    CodeParam, CodedItem, Id, Instant, Plan, PlanBlock, PlanCandidate, PlanHorizon, PlanMetrics,
    PlanPolicy, PlanScope, PlanStatus, PlanVersion, PlanVersionAuthor,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Map, Value};

use crate::json::{self, Document};
use crate::{StoreError, row};

const PLAN: &str = "plan";
const CANDIDATE: &str = "plan_candidate";
const VERSION: &str = "plan_version";

const PLAN_COLUMNS: &str = "id, scope, status, current_version_id, availability_version, \
                            horizon_start, horizon_end, time_zone, version, created_at, \
                            updated_at, deleted_at";

const CANDIDATE_COLUMNS: &str = "id, plan_id, position, policy, blocks, metrics, explanation, \
                                 explanation_items, diversity_note, diversity_note_items, \
                                 feasible, input_hash, generator_version, version, created_at, \
                                 updated_at";

const VERSION_COLUMNS: &str = "id, plan_id, seq, candidate_id, reason, created_by, \
                               availability_version, version, created_at, updated_at";

const METRICS: [&str; 9] = [
    "totalFocusMin",
    "minSlackMin",
    "maxDailyLoadMin",
    "avgDailyLoadMin",
    "contextSwitches",
    "changedBlocks",
    "deficitMin",
    "capacityDeficitMin",
    "p90CoverageRatio",
];

fn corrupt(table: &'static str, column: &'static str) -> StoreError {
    StoreError::Corrupt { table, column }
}

// --- JSON forms ---------------------------------------------------------------

fn scope_json(scope: &PlanScope) -> Value {
    let mut object = Map::new();
    match scope {
        PlanScope::Goal(goal_id) => {
            object.insert("goalId".into(), Value::String(goal_id.to_string()));
        }
        PlanScope::Tasks(task_ids) => {
            object.insert(
                "taskIds".into(),
                Value::Array(
                    task_ids
                        .iter()
                        .map(|id| Value::String(id.to_string()))
                        .collect(),
                ),
            );
        }
    }
    Value::Object(object)
}

fn read_scope(text: &str) -> Result<PlanScope, StoreError> {
    let document = Document::parse(text, PLAN, "scope")?;
    let fields = document.object()?;
    let parse_id = |text: &str| Id::parse(text).ok_or_else(|| document.corrupt());
    if let Some(goal_id) = fields.optional_text("goalId")? {
        fields.only(&["goalId"])?;
        return Ok(PlanScope::Goal(parse_id(&goal_id)?));
    }
    fields.only(&["taskIds"])?;
    let task_ids = fields
        .strings("taskIds")?
        .iter()
        .map(|id| parse_id(id))
        .collect::<Result<_, _>>()?;
    Ok(PlanScope::Tasks(task_ids))
}

pub(crate) fn blocks_json(blocks: &[PlanBlock]) -> Value {
    Value::Array(
        blocks
            .iter()
            .map(|block| {
                let mut object = Map::new();
                object.insert("taskId".into(), Value::String(block.task_id.to_string()));
                object.insert("startAt".into(), Value::String(block.start_at.to_rfc3339()));
                object.insert("endAt".into(), Value::String(block.end_at.to_rfc3339()));
                Value::Object(object)
            })
            .collect(),
    )
}

fn read_blocks(text: &str) -> Result<Vec<PlanBlock>, StoreError> {
    let document = Document::parse(text, CANDIDATE, "blocks")?;
    blocks_of(&document, document.value())
}

/// The blocks `[{taskId, startAt, endAt}]` of `value`, a part of `document`.
pub(crate) fn blocks_of(document: &Document, value: &Value) -> Result<Vec<PlanBlock>, StoreError> {
    let Value::Array(items) = value else {
        return Err(document.corrupt());
    };
    items
        .iter()
        .map(|item| {
            let fields = document.fields(item)?;
            fields.only(&["taskId", "startAt", "endAt"])?;
            let instant = |key: &str| {
                Instant::parse_rfc3339(&fields.text(key)?).map_err(|_| document.corrupt())
            };
            Ok(PlanBlock {
                task_id: Id::parse(&fields.text("taskId")?).ok_or_else(|| document.corrupt())?,
                start_at: instant("startAt")?,
                end_at: instant("endAt")?,
            })
        })
        .collect()
}

fn metric_values(metrics: &PlanMetrics) -> [f64; 9] {
    [
        metrics.total_focus_min,
        metrics.min_slack_min,
        metrics.max_daily_load_min,
        metrics.avg_daily_load_min,
        metrics.context_switches,
        metrics.changed_blocks,
        metrics.deficit_min,
        metrics.capacity_deficit_min,
        metrics.p90_coverage_ratio,
    ]
}

pub(crate) fn metrics_json(metrics: &PlanMetrics) -> Value {
    let mut object = Map::new();
    for (name, value) in METRICS.into_iter().zip(metric_values(metrics)) {
        object.insert(name.into(), json::number(value));
    }
    Value::Object(object)
}

fn read_metrics(text: &str) -> Result<PlanMetrics, StoreError> {
    let document = Document::parse(text, CANDIDATE, "metrics")?;
    metrics_of(&document, document.value())
}

/// The metrics object `value`, a part of `document`.
pub(crate) fn metrics_of(document: &Document, value: &Value) -> Result<PlanMetrics, StoreError> {
    let fields = document.fields(value)?;
    fields.only(&METRICS)?;
    // A value that was not a finite number is written as null (as
    // JSON.stringify writes it) and read back as NaN.
    let value = |key: &str| match fields.get(key) {
        Some(Value::Null) => Ok(f64::NAN),
        _ => fields.float(key),
    };
    Ok(PlanMetrics {
        total_focus_min: value("totalFocusMin")?,
        min_slack_min: value("minSlackMin")?,
        max_daily_load_min: value("maxDailyLoadMin")?,
        avg_daily_load_min: value("avgDailyLoadMin")?,
        context_switches: value("contextSwitches")?,
        changed_blocks: value("changedBlocks")?,
        deficit_min: value("deficitMin")?,
        capacity_deficit_min: value("capacityDeficitMin")?,
        p90_coverage_ratio: value("p90CoverageRatio")?,
    })
}

pub(crate) fn items_json(items: &[CodedItem]) -> Value {
    Value::Array(
        items
            .iter()
            .map(|item| {
                let mut params = Map::new();
                for (name, value) in &item.params {
                    params.insert(
                        name.clone(),
                        match value {
                            CodeParam::Number(number) => json::number(*number),
                            CodeParam::Text(text) => Value::String(text.clone()),
                        },
                    );
                }
                let mut object = Map::new();
                object.insert("code".into(), Value::String(item.code.clone()));
                object.insert("params".into(), Value::Object(params));
                Value::Object(object)
            })
            .collect(),
    )
}

/// Coded items; their parameters come back ordered by name (a JSON object
/// keeps no order).
fn read_items(text: &str, column: &'static str) -> Result<Vec<CodedItem>, StoreError> {
    let document = Document::parse(text, CANDIDATE, column)?;
    items_of(&document, document.value())
}

/// The coded items `[{code, params}]` of `value`, a part of `document`;
/// parameters ordered by name.
pub(crate) fn items_of(document: &Document, value: &Value) -> Result<Vec<CodedItem>, StoreError> {
    let Value::Array(items) = value else {
        return Err(document.corrupt());
    };
    items
        .iter()
        .map(|item| {
            let fields = document.fields(item)?;
            fields.only(&["code", "params"])?;
            let Some(Value::Object(params)) = fields.get("params") else {
                return Err(document.corrupt());
            };
            let mut params = params
                .iter()
                .map(|(name, value)| {
                    let value = match value {
                        Value::String(text) => CodeParam::Text(text.clone()),
                        Value::Number(number) => {
                            CodeParam::Number(number.as_f64().ok_or_else(|| document.corrupt())?)
                        }
                        _ => return Err(document.corrupt()),
                    };
                    Ok((name.clone(), value))
                })
                .collect::<Result<Vec<_>, StoreError>>()?;
            params.sort_by(|left, right| left.0.cmp(&right.0));
            Ok(CodedItem {
                code: fields.text("code")?,
                params,
            })
        })
        .collect()
}

fn explanation_json(lines: &[String]) -> Value {
    json::strings(lines)
}

fn read_explanation(text: &str) -> Result<Vec<String>, StoreError> {
    let document = Document::parse(text, CANDIDATE, "explanation")?;
    document.strings_of(document.value())
}

// --- plans --------------------------------------------------------------------

type RawPlan = (
    String,
    String,
    String,
    Option<String>,
    i64,
    i64,
    i64,
    String,
    i64,
    i64,
    i64,
    Option<i64>,
);

fn raw_plan(row: &Row<'_>) -> rusqlite::Result<RawPlan> {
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
    ))
}

fn plan(raw: RawPlan) -> Result<Plan, StoreError> {
    let (
        id,
        scope,
        status,
        current_version_id,
        availability_version,
        horizon_start,
        horizon_end,
        time_zone,
        version,
        created_at,
        updated_at,
        deleted_at,
    ) = raw;
    Ok(Plan {
        id: row::id(PLAN, "id", &id)?,
        scope: read_scope(&scope)?,
        status: PlanStatus::parse(&status).ok_or_else(|| corrupt(PLAN, "status"))?,
        current_version_id: current_version_id
            .map(|id| row::id(PLAN, "current_version_id", &id))
            .transpose()?,
        availability_version: u32::try_from(availability_version)
            .ok()
            .and_then(ohmydate_domain::Version::new)
            .ok_or_else(|| corrupt(PLAN, "availability_version"))?,
        horizon: PlanHorizon {
            start: row::instant(PLAN, "horizon_start", horizon_start)?,
            end: row::instant(PLAN, "horizon_end", horizon_end)?,
        },
        time_zone,
        version: row::version(PLAN, version)?,
        created_at: row::instant(PLAN, "created_at", created_at)?,
        updated_at: row::instant(PLAN, "updated_at", updated_at)?,
        deleted_at: row::optional_instant(PLAN, "deleted_at", deleted_at)?,
    })
}

pub fn insert(connection: &Connection, plan: &Plan) -> Result<(), StoreError> {
    connection.execute(
        &format!(
            "INSERT INTO plan ({PLAN_COLUMNS}) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)"
        ),
        params![
            plan.id.as_str(),
            json::to_text(&scope_json(&plan.scope), PLAN, "scope")?,
            plan.status.as_str(),
            plan.current_version_id.as_ref().map(Id::as_str),
            plan.availability_version.get(),
            plan.horizon.start.epoch_ms(),
            plan.horizon.end.epoch_ms(),
            plan.time_zone,
            plan.version.get(),
            plan.created_at.epoch_ms(),
            plan.updated_at.epoch_ms(),
            plan.deleted_at.map(Instant::epoch_ms),
        ],
    )?;
    Ok(())
}

/// Rewrites what can change of a plan: status, current version, the
/// availability version and time zone it was made for, version,
/// `updated_at` and `deleted_at`. The scope and horizon never change. The
/// caller has already checked the version inside the same transaction.
pub fn update(connection: &Connection, plan: &Plan) -> Result<(), StoreError> {
    let changed = connection.execute(
        "UPDATE plan
            SET status = ?2, current_version_id = ?3, availability_version = ?4,
                time_zone = ?5, version = ?6, updated_at = ?7, deleted_at = ?8
          WHERE id = ?1",
        params![
            plan.id.as_str(),
            plan.status.as_str(),
            plan.current_version_id.as_ref().map(Id::as_str),
            plan.availability_version.get(),
            plan.time_zone,
            plan.version.get(),
            plan.updated_at.epoch_ms(),
            plan.deleted_at.map(Instant::epoch_ms),
        ],
    )?;
    if changed != 1 {
        return Err(corrupt(PLAN, "id"));
    }
    Ok(())
}

/// A plan by id, including a deleted one (`deleted_at` is set on it).
pub fn get(connection: &Connection, id: &Id) -> Result<Option<Plan>, StoreError> {
    connection
        .query_row(
            &format!("SELECT {PLAN_COLUMNS} FROM plan WHERE id = ?1"),
            [id.as_str()],
            raw_plan,
        )
        .optional()?
        .map(plan)
        .transpose()
}

/// The plans in force, the ones Today reads: active, with an approved
/// version and not deleted, by id (so by creation). The reference's
/// `getActivePlan` read only the one of them changed last; the fork's Today
/// reads them all (DECISIONS D33).
pub fn in_force(connection: &Connection) -> Result<Vec<Plan>, StoreError> {
    let mut statement = connection.prepare_cached(&format!(
        "SELECT {PLAN_COLUMNS} FROM plan
          WHERE status = 'active' AND current_version_id IS NOT NULL
            AND deleted_at IS NULL
          ORDER BY id"
    ))?;
    let rows = statement.query_map([], raw_plan)?;
    rows.map(|result| plan(result?)).collect()
}

// --- candidates ---------------------------------------------------------------

type RawCandidate = (
    String,
    String,
    i64,
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    String,
    bool,
    String,
    String,
    i64,
    i64,
    i64,
);

fn raw_candidate(row: &Row<'_>) -> rusqlite::Result<RawCandidate> {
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
    ))
}

fn candidate(raw: RawCandidate) -> Result<PlanCandidate, StoreError> {
    let (
        id,
        plan_id,
        position,
        policy,
        blocks,
        metrics,
        explanation,
        explanation_items,
        diversity_note,
        diversity_note_items,
        feasible,
        input_hash,
        generator_version,
        version,
        created_at,
        updated_at,
    ) = raw;
    Ok(PlanCandidate {
        id: row::id(CANDIDATE, "id", &id)?,
        plan_id: row::id(CANDIDATE, "plan_id", &plan_id)?,
        position: u32::try_from(position).map_err(|_| corrupt(CANDIDATE, "position"))?,
        policy: PlanPolicy::parse(&policy).ok_or_else(|| corrupt(CANDIDATE, "policy"))?,
        blocks: read_blocks(&blocks)?,
        metrics: read_metrics(&metrics)?,
        feasible,
        explanation: read_explanation(&explanation)?,
        explanation_items: read_items(&explanation_items, "explanation_items")?,
        diversity_note,
        diversity_note_items: read_items(&diversity_note_items, "diversity_note_items")?,
        generator_version,
        input_hash,
        version: row::version(CANDIDATE, version)?,
        created_at: row::instant(CANDIDATE, "created_at", created_at)?,
        updated_at: row::instant(CANDIDATE, "updated_at", updated_at)?,
    })
}

/// The whole minutes of a candidate's own shortfall, for the `deficit_min`
/// column. The scheduler counts whole minutes of whole-minute estimates; a
/// value the column cannot hold is refused rather than rounded.
fn deficit_minutes(metrics: &PlanMetrics) -> Result<i64, StoreError> {
    let value = metrics.deficit_min;
    if value.is_finite() && value >= 0.0 && value.fract() == 0.0 && value < 9.0e15 {
        // Whole, non-negative and far inside the exact range of an f64.
        #[allow(clippy::cast_possible_truncation)]
        Ok(value as i64)
    } else {
        Err(corrupt(CANDIDATE, "deficit_min"))
    }
}

pub fn insert_candidate(
    connection: &Connection,
    candidate: &PlanCandidate,
) -> Result<(), StoreError> {
    connection.execute(
        &format!(
            "INSERT INTO plan_candidate ({CANDIDATE_COLUMNS}, deficit_min) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)"
        ),
        params![
            candidate.id.as_str(),
            candidate.plan_id.as_str(),
            candidate.position,
            candidate.policy.as_str(),
            json::to_text(&blocks_json(&candidate.blocks), CANDIDATE, "blocks")?,
            json::to_text(&metrics_json(&candidate.metrics), CANDIDATE, "metrics")?,
            json::to_text(
                &explanation_json(&candidate.explanation),
                CANDIDATE,
                "explanation"
            )?,
            json::to_text(
                &items_json(&candidate.explanation_items),
                CANDIDATE,
                "explanation_items"
            )?,
            candidate.diversity_note,
            json::to_text(
                &items_json(&candidate.diversity_note_items),
                CANDIDATE,
                "diversity_note_items"
            )?,
            candidate.feasible,
            candidate.input_hash,
            candidate.generator_version,
            candidate.version.get(),
            candidate.created_at.epoch_ms(),
            candidate.updated_at.epoch_ms(),
            deficit_minutes(&candidate.metrics)?,
        ],
    )?;
    Ok(())
}

/// The plan's live candidates, in position order.
pub fn candidates(connection: &Connection, plan_id: &Id) -> Result<Vec<PlanCandidate>, StoreError> {
    let mut statement = connection.prepare_cached(&format!(
        "SELECT {CANDIDATE_COLUMNS} FROM plan_candidate
          WHERE plan_id = ?1 AND deleted_at IS NULL
          ORDER BY position"
    ))?;
    let rows = statement.query_map([plan_id.as_str()], raw_candidate)?;
    rows.map(|result| candidate(result?)).collect()
}

/// A live candidate of the plan.
pub fn candidate_of(
    connection: &Connection,
    plan_id: &Id,
    id: &Id,
) -> Result<Option<PlanCandidate>, StoreError> {
    connection
        .query_row(
            &format!(
                "SELECT {CANDIDATE_COLUMNS} FROM plan_candidate
                  WHERE id = ?1 AND plan_id = ?2 AND deleted_at IS NULL"
            ),
            [id.as_str(), plan_id.as_str()],
            raw_candidate,
        )
        .optional()?
        .map(candidate)
        .transpose()
}

/// Marks the plan's live candidates deleted, each as its next version, and
/// returns how many there were. A regeneration replaces them this way.
pub fn delete_candidates(
    connection: &Connection,
    plan_id: &Id,
    now: Instant,
) -> Result<usize, StoreError> {
    Ok(connection.execute(
        "UPDATE plan_candidate
            SET deleted_at = ?2, updated_at = ?2, version = version + 1
          WHERE plan_id = ?1 AND deleted_at IS NULL",
        params![plan_id.as_str(), now.epoch_ms()],
    )?)
}

// --- versions -----------------------------------------------------------------

type RawVersion = (
    String,
    String,
    i64,
    Option<String>,
    Option<String>,
    String,
    i64,
    i64,
    i64,
    i64,
);

fn raw_version(row: &Row<'_>) -> rusqlite::Result<RawVersion> {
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
    ))
}

fn plan_version(raw: RawVersion) -> Result<PlanVersion, StoreError> {
    let (
        id,
        plan_id,
        seq,
        candidate_id,
        reason,
        created_by,
        availability_version,
        version,
        created_at,
        updated_at,
    ) = raw;
    Ok(PlanVersion {
        id: row::id(VERSION, "id", &id)?,
        plan_id: row::id(VERSION, "plan_id", &plan_id)?,
        seq: u32::try_from(seq)
            .ok()
            .filter(|seq| *seq > 0)
            .ok_or_else(|| corrupt(VERSION, "seq"))?,
        candidate_id: candidate_id
            .map(|id| row::id(VERSION, "candidate_id", &id))
            .transpose()?,
        reason,
        created_by: PlanVersionAuthor::parse(&created_by)
            .ok_or_else(|| corrupt(VERSION, "created_by"))?,
        availability_version: u32::try_from(availability_version)
            .ok()
            .and_then(ohmydate_domain::Version::new)
            .ok_or_else(|| corrupt(VERSION, "availability_version"))?,
        version: row::version(VERSION, version)?,
        created_at: row::instant(VERSION, "created_at", created_at)?,
        updated_at: row::instant(VERSION, "updated_at", updated_at)?,
    })
}

pub fn insert_version(connection: &Connection, version: &PlanVersion) -> Result<(), StoreError> {
    connection.execute(
        &format!(
            "INSERT INTO plan_version ({VERSION_COLUMNS}) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)"
        ),
        params![
            version.id.as_str(),
            version.plan_id.as_str(),
            version.seq,
            version.candidate_id.as_ref().map(Id::as_str),
            version.reason,
            version.created_by.as_str(),
            version.availability_version.get(),
            version.version.get(),
            version.created_at.epoch_ms(),
            version.updated_at.epoch_ms(),
        ],
    )?;
    Ok(())
}

/// The `seq` the plan's next version takes: one more than any it has had.
pub fn next_seq(connection: &Connection, plan_id: &Id) -> Result<u32, StoreError> {
    let next: i64 = connection.query_row(
        "SELECT coalesce(max(seq), 0) + 1 FROM plan_version WHERE plan_id = ?1",
        [plan_id.as_str()],
        |row| row.get(0),
    )?;
    u32::try_from(next).map_err(|_| corrupt(VERSION, "seq"))
}

/// A live plan version by id.
pub fn get_version(connection: &Connection, id: &Id) -> Result<Option<PlanVersion>, StoreError> {
    connection
        .query_row(
            &format!(
                "SELECT {VERSION_COLUMNS} FROM plan_version WHERE id = ?1 AND deleted_at IS NULL"
            ),
            [id.as_str()],
            raw_version,
        )
        .optional()?
        .map(plan_version)
        .transpose()
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::Version;

    use super::*;
    use crate::blocks::tests::{at, id, sample_plan, sample_version, store_with_task};

    fn sample_candidate(suffix: u8, plan: u8, position: u32) -> PlanCandidate {
        PlanCandidate {
            id: id(suffix),
            plan_id: id(plan),
            position,
            policy: PlanPolicy::Balanced,
            blocks: vec![PlanBlock {
                task_id: id(1),
                start_at: at(1_794_387_600_000),
                end_at: at(1_794_391_200_000),
            }],
            metrics: PlanMetrics {
                total_focus_min: 60.0,
                min_slack_min: -12.5,
                max_daily_load_min: 60.0,
                avg_daily_load_min: 60.0,
                context_switches: 0.0,
                changed_blocks: 1.0,
                deficit_min: 0.0,
                capacity_deficit_min: 15.0,
                p90_coverage_ratio: 1.0,
            },
            feasible: true,
            explanation: vec!["Policy balanced.".into(), "All placed.".into()],
            explanation_items: vec![
                CodedItem {
                    code: "policy_summary".into(),
                    params: vec![
                        ("policy".into(), CodeParam::Text("balanced".into())),
                        ("weight".into(), CodeParam::Number(0.25)),
                    ],
                },
                CodedItem {
                    code: "constraints_satisfied".into(),
                    params: Vec::new(),
                },
            ],
            diversity_note: Some("Dropped look-alikes.".into()),
            diversity_note_items: vec![CodedItem {
                code: "diversity_dropped".into(),
                params: vec![("count".into(), CodeParam::Number(2.0))],
            }],
            generator_version: "m3-02.8".into(),
            input_hash: "ab".repeat(32),
            version: Version::INITIAL,
            created_at: at(8),
            updated_at: at(8),
        }
    }

    fn store_with_plan() -> crate::Store {
        let store = store_with_task();
        store
            .write(|transaction| insert(transaction, &sample_plan(0x10)))
            .unwrap();
        store
    }

    #[test]
    fn a_plan_round_trips_with_either_scope_and_an_update_rewrites_what_can_change() {
        let store = store_with_task();
        let by_goal = Plan {
            scope: PlanScope::Goal(id(0x50)),
            ..sample_plan(0x11)
        };
        let by_tasks = Plan {
            scope: PlanScope::Tasks(vec![id(1), id(2), id(1)]),
            ..sample_plan(0x10)
        };
        store
            .write(|transaction| -> Result<(), StoreError> {
                insert(transaction, &by_goal)?;
                insert(transaction, &by_tasks)
            })
            .unwrap();
        for expected in [&by_goal, &by_tasks] {
            assert_eq!(
                store.read(|c| get(c, &expected.id)).unwrap().as_ref(),
                Some(expected)
            );
        }
        assert_eq!(store.read(|c| get(c, &id(0x99))).unwrap(), None);

        let changed = Plan {
            status: PlanStatus::Active,
            availability_version: Version::new(4).unwrap(),
            time_zone: "UTC".into(),
            version: Version::new(2).unwrap(),
            updated_at: at(50),
            // Never written by an update.
            horizon: PlanHorizon {
                start: at(60_000),
                end: at(120_000),
            },
            scope: PlanScope::Goal(id(0x51)),
            ..by_tasks.clone()
        };
        store
            .write(|transaction| update(transaction, &changed))
            .unwrap();
        assert_eq!(
            store.read(|c| get(c, &by_tasks.id)).unwrap(),
            Some(Plan {
                horizon: by_tasks.horizon,
                scope: by_tasks.scope.clone(),
                ..changed
            })
        );
        assert!(
            store
                .write(|transaction| update(transaction, &sample_plan(0x12)))
                .is_err(),
            "an update of a missing plan"
        );
    }

    #[test]
    fn the_plans_in_force_are_the_live_active_ones_with_a_version_by_id() {
        let store = store_with_task();
        assert_eq!(store.read(in_force).unwrap(), []);
        let live = |suffix: u8, version: Option<u8>, updated_ms: i64| Plan {
            status: PlanStatus::Active,
            current_version_id: version.map(id),
            updated_at: at(updated_ms),
            ..sample_plan(suffix)
        };
        store
            .write(|transaction| -> Result<(), StoreError> {
                for suffix in 0x10..=0x15 {
                    insert(transaction, &sample_plan(suffix))?;
                    insert_version(transaction, &sample_version(suffix + 0x10, suffix, 1))?;
                }
                update(transaction, &live(0x11, Some(0x21), 40))?;
                update(transaction, &live(0x10, Some(0x20), 50))?;
                // A draft, a superseded plan, an active plan without an
                // approved version and a deleted plan are not in force.
                update(
                    transaction,
                    &Plan {
                        status: PlanStatus::Draft,
                        ..live(0x12, Some(0x22), 90)
                    },
                )?;
                update(transaction, &live(0x13, None, 90))?;
                update(
                    transaction,
                    &Plan {
                        deleted_at: Some(at(95)),
                        ..live(0x14, Some(0x24), 90)
                    },
                )?;
                update(
                    transaction,
                    &Plan {
                        status: PlanStatus::Superseded,
                        ..live(0x15, Some(0x25), 90)
                    },
                )
            })
            .unwrap();
        // Every one of them, by id whenever it changed.
        assert_eq!(
            store.read(in_force).unwrap(),
            [live(0x10, Some(0x20), 50), live(0x11, Some(0x21), 40)]
        );
    }

    #[test]
    fn candidates_round_trip_in_position_order_and_a_replacement_soft_deletes_them() {
        let store = store_with_plan();
        let second = Candidate {
            policy: PlanPolicy::FocusBlocked,
            diversity_note: None,
            diversity_note_items: Vec::new(),
            explanation_items: vec![CodedItem {
                code: "placement_summary".into(),
                // Stored as an object: read back ordered by name.
                params: vec![
                    ("tasks".into(), CodeParam::Number(1.0)),
                    ("blocks".into(), CodeParam::Number(2.0)),
                ],
            }],
            explanation: vec!["Placed.".into()],
            blocks: Vec::new(),
            ..sample_candidate(0x41, 0x10, 1)
        };
        store
            .write(|transaction| -> Result<(), StoreError> {
                insert_candidate(transaction, &second)?;
                insert_candidate(transaction, &sample_candidate(0x40, 0x10, 0))
            })
            .unwrap();
        let read = store.read(|c| candidates(c, &id(0x10))).unwrap();
        assert_eq!(read[0], sample_candidate(0x40, 0x10, 0));
        assert_eq!(read[1].explanation_items[0].params[0].0, "blocks");
        assert_eq!(read[1].explanation_items[0].params[1].0, "tasks");
        assert_eq!(read.len(), 2);
        assert_eq!(
            store
                .read(|c| candidate_of(c, &id(0x10), &id(0x41)))
                .unwrap()
                .map(|c| c.policy),
            Some(PlanPolicy::FocusBlocked)
        );
        assert_eq!(
            store
                .read(|c| candidate_of(c, &id(0x11), &id(0x41)))
                .unwrap(),
            None
        );

        // Another live candidate cannot take a position.
        assert!(
            store
                .write(|transaction| insert_candidate(
                    transaction,
                    &sample_candidate(0x42, 0x10, 0)
                ))
                .is_err()
        );
        let deleted = store
            .write(|transaction| delete_candidates(transaction, &id(0x10), at(90)))
            .unwrap();
        assert_eq!(deleted, 2);
        assert!(store.read(|c| candidates(c, &id(0x10))).unwrap().is_empty());
        assert_eq!(
            store
                .read(|c| candidate_of(c, &id(0x10), &id(0x40)))
                .unwrap(),
            None
        );
        let (version, deleted_at): (i64, i64) = store
            .read(|c| {
                c.query_row(
                    "SELECT version, deleted_at FROM plan_candidate WHERE id = ?1",
                    [id(0x40).as_str()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
            })
            .unwrap();
        assert_eq!((version, deleted_at), (2, 90));
        // The positions are free again.
        store
            .write(|transaction| insert_candidate(transaction, &sample_candidate(0x42, 0x10, 0)))
            .unwrap();
    }

    type Candidate = PlanCandidate;

    #[test]
    fn a_candidate_whose_shortfall_is_not_whole_minutes_is_refused() {
        let store = store_with_plan();
        let mut fractional = sample_candidate(0x40, 0x10, 0);
        fractional.metrics.deficit_min = 2.5;
        let error = store
            .write(|transaction| insert_candidate(transaction, &fractional))
            .unwrap_err();
        assert!(
            matches!(
                error,
                StoreError::Corrupt {
                    column: "deficit_min",
                    ..
                }
            ),
            "{error:?}"
        );
        let mut non_finite = sample_candidate(0x40, 0x10, 0);
        non_finite.metrics.min_slack_min = f64::INFINITY;
        store
            .write(|transaction| insert_candidate(transaction, &non_finite))
            .unwrap();
        let read = store.read(|c| candidates(c, &id(0x10))).unwrap();
        assert!(
            read[0].metrics.min_slack_min.is_nan(),
            "null comes back as NaN"
        );
    }

    #[test]
    fn the_schema_refuses_impossible_plans() {
        let store = store_with_task();
        for bad in [
            Plan {
                horizon: PlanHorizon {
                    start: at(60_000),
                    end: at(60_000),
                },
                ..sample_plan(0x10)
            },
            Plan {
                time_zone: String::new(),
                ..sample_plan(0x10)
            },
        ] {
            assert!(
                store
                    .write(|transaction| insert(transaction, &bad))
                    .is_err(),
                "{bad:?}"
            );
        }
        let bad_status = store.write(|transaction| -> Result<(), StoreError> {
            insert(transaction, &sample_plan(0x10))?;
            transaction.execute(
                "UPDATE plan SET status = 'deleted' WHERE id = ?1",
                [id(0x10).as_str()],
            )?;
            Ok(())
        });
        assert!(bad_status.is_err());
    }

    #[test]
    fn a_plan_names_only_its_own_version_as_current() {
        let store = store_with_task();
        store
            .write(|transaction| -> Result<(), StoreError> {
                insert(transaction, &sample_plan(0x10))?;
                insert(transaction, &sample_plan(0x11))?;
                insert_version(transaction, &sample_version(0x20, 0x10, 1))?;
                insert_version(transaction, &sample_version(0x21, 0x11, 1))
            })
            .unwrap();
        // The reference is checked at commit: the plan may be written first.
        store
            .write(|transaction| -> Result<(), StoreError> {
                let mut plan = sample_plan(0x10);
                plan.current_version_id = Some(id(0x22));
                plan.status = PlanStatus::Active;
                update(transaction, &plan)?;
                insert_version(transaction, &sample_version(0x22, 0x10, 2))
            })
            .unwrap();
        assert_eq!(
            store
                .read(|c| get(c, &id(0x10)))
                .unwrap()
                .unwrap()
                .current_version_id,
            Some(id(0x22))
        );
        // Another plan's version is refused at commit.
        let mut sibling = sample_plan(0x10);
        sibling.current_version_id = Some(id(0x21));
        assert!(
            store
                .write(|transaction| update(transaction, &sibling))
                .is_err()
        );
        assert_eq!(
            store
                .read(|c| get(c, &id(0x10)))
                .unwrap()
                .unwrap()
                .current_version_id,
            Some(id(0x22))
        );
    }

    #[test]
    fn versions_round_trip_and_number_one_sequence_per_plan() {
        let store = store_with_plan();
        let version = PlanVersion {
            candidate_id: Some(id(0x40)),
            reason: Some("availability_changed".into()),
            created_by: PlanVersionAuthor::Replan,
            availability_version: Version::new(3).unwrap(),
            ..sample_version(0x20, 0x10, 1)
        };
        store
            .write(|transaction| insert_version(transaction, &version))
            .unwrap();
        assert_eq!(
            store.read(|c| get_version(c, &id(0x20))).unwrap(),
            Some(version)
        );
        assert_eq!(store.read(|c| get_version(c, &id(0x29))).unwrap(), None);
        for bad in [
            sample_version(0x21, 0x10, 1),
            sample_version(0x21, 0x10, 0),
            sample_version(0x21, 0x19, 1),
        ] {
            assert!(
                store
                    .write(|transaction| insert_version(transaction, &bad))
                    .is_err(),
                "{bad:?}"
            );
        }
    }
}
