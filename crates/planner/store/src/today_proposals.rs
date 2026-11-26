//! Today proposals (`today_proposal`): a shrink or reschedule of the active
//! plan's blocks, kept until it is approved.
//!
//! JSON columns hold the contract's camelCase shapes: the blocks the user is
//! shown (`[{"blockId", "taskId", "startAt", "endAt"}]`) and the candidate
//! the approval writes (`[{"taskId", "startAt", "endAt"}]`).

use ohmydate_domain::{
    CalendarDate, Id, Instant, PlanBlock, ProposedBlock, TodayProposal, TodayProposalKind,
    TodayProposalState,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Map, Value};

use crate::json::{self, Document};
use crate::{StoreError, row};

const TABLE: &str = "today_proposal";

const COLUMNS: &str = "id, plan_id, kind, date, time_zone, blocks, candidate_blocks, \
                       base_plan_version_id, base_plan_version, availability_version, state, \
                       approved_version_id, expires_at, version, created_at, updated_at";

fn corrupt(column: &'static str) -> StoreError {
    StoreError::Corrupt {
        table: TABLE,
        column,
    }
}

fn block_object(block_id: Option<&Id>, task_id: &Id, start_at: Instant, end_at: Instant) -> Value {
    let mut object = Map::new();
    if let Some(block_id) = block_id {
        object.insert("blockId".into(), Value::String(block_id.to_string()));
    }
    object.insert("taskId".into(), Value::String(task_id.to_string()));
    object.insert("startAt".into(), Value::String(start_at.to_rfc3339()));
    object.insert("endAt".into(), Value::String(end_at.to_rfc3339()));
    Value::Object(object)
}

fn proposed_json(blocks: &[ProposedBlock]) -> Value {
    Value::Array(
        blocks
            .iter()
            .map(|block| {
                block_object(
                    Some(&block.block_id),
                    &block.task_id,
                    block.start_at,
                    block.end_at,
                )
            })
            .collect(),
    )
}

fn candidate_json(blocks: &[PlanBlock]) -> Value {
    Value::Array(
        blocks
            .iter()
            .map(|block| block_object(None, &block.task_id, block.start_at, block.end_at))
            .collect(),
    )
}

/// The members of one stored block: its block id when `with_block_id`, its
/// task and its instants.
fn read_block(
    document: &Document,
    item: &Value,
    with_block_id: bool,
) -> Result<(Option<Id>, PlanBlock), StoreError> {
    let fields = document.fields(item)?;
    if with_block_id {
        fields.only(&["blockId", "taskId", "startAt", "endAt"])?;
    } else {
        fields.only(&["taskId", "startAt", "endAt"])?;
    }
    let id = |key: &str| Id::parse(&fields.text(key)?).ok_or_else(|| document.corrupt());
    let instant =
        |key: &str| Instant::parse_rfc3339(&fields.text(key)?).map_err(|_| document.corrupt());
    let block_id = if with_block_id {
        Some(id("blockId")?)
    } else {
        None
    };
    Ok((
        block_id,
        PlanBlock {
            task_id: id("taskId")?,
            start_at: instant("startAt")?,
            end_at: instant("endAt")?,
        },
    ))
}

fn read_proposed(text: &str) -> Result<Vec<ProposedBlock>, StoreError> {
    let document = Document::parse(text, TABLE, "blocks")?;
    document
        .items()?
        .iter()
        .map(|item| {
            let (block_id, block) = read_block(&document, item, true)?;
            Ok(ProposedBlock {
                block_id: block_id.ok_or_else(|| document.corrupt())?,
                task_id: block.task_id,
                start_at: block.start_at,
                end_at: block.end_at,
            })
        })
        .collect()
}

fn read_candidate(text: &str) -> Result<Vec<PlanBlock>, StoreError> {
    let document = Document::parse(text, TABLE, "candidate_blocks")?;
    document
        .items()?
        .iter()
        .map(|item| Ok(read_block(&document, item, false)?.1))
        .collect()
}

type Raw = (
    String,
    String,
    String,
    String,
    String,
    String,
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
    ))
}

fn version_column(
    column: &'static str,
    value: i64,
) -> Result<ohmydate_domain::Version, StoreError> {
    u32::try_from(value)
        .ok()
        .and_then(ohmydate_domain::Version::new)
        .ok_or_else(|| corrupt(column))
}

fn proposal(raw: Raw) -> Result<TodayProposal, StoreError> {
    let (
        id,
        plan_id,
        kind,
        date,
        time_zone,
        blocks,
        candidate_blocks,
        base_plan_version_id,
        base_plan_version,
        availability_version,
        state,
        approved_version_id,
        expires_at,
        version,
        created_at,
        updated_at,
    ) = raw;
    Ok(TodayProposal {
        id: row::id(TABLE, "id", &id)?,
        plan_id: row::id(TABLE, "plan_id", &plan_id)?,
        kind: TodayProposalKind::parse(&kind).ok_or_else(|| corrupt("kind"))?,
        date: CalendarDate::parse(&date).ok_or_else(|| corrupt("date"))?,
        time_zone,
        blocks: read_proposed(&blocks)?,
        candidate_blocks: read_candidate(&candidate_blocks)?,
        base_plan_version_id: row::id(TABLE, "base_plan_version_id", &base_plan_version_id)?,
        base_plan_version: version_column("base_plan_version", base_plan_version)?,
        availability_version: version_column("availability_version", availability_version)?,
        state: TodayProposalState::parse(&state).ok_or_else(|| corrupt("state"))?,
        approved_version_id: approved_version_id
            .map(|text| row::id(TABLE, "approved_version_id", &text))
            .transpose()?,
        expires_at: row::instant(TABLE, "expires_at", expires_at)?,
        version: row::version(TABLE, version)?,
        created_at: row::instant(TABLE, "created_at", created_at)?,
        updated_at: row::instant(TABLE, "updated_at", updated_at)?,
    })
}

/// Inserts a proposal.
pub fn insert(connection: &Connection, proposal: &TodayProposal) -> Result<(), StoreError> {
    connection.execute(
        &format!("INSERT INTO today_proposal ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)"),
        params![
            proposal.id.as_str(),
            proposal.plan_id.as_str(),
            proposal.kind.as_str(),
            proposal.date.to_string(),
            proposal.time_zone,
            json::to_text(&proposed_json(&proposal.blocks), TABLE, "blocks")?,
            json::to_text(
                &candidate_json(&proposal.candidate_blocks),
                TABLE,
                "candidate_blocks"
            )?,
            proposal.base_plan_version_id.as_str(),
            proposal.base_plan_version.get(),
            proposal.availability_version.get(),
            proposal.state.as_str(),
            proposal.approved_version_id.as_ref().map(Id::as_str),
            proposal.expires_at.epoch_ms(),
            proposal.version.get(),
            proposal.created_at.epoch_ms(),
            proposal.updated_at.epoch_ms(),
        ],
    )?;
    Ok(())
}

/// A live proposal by id, whatever its state.
pub fn get(connection: &Connection, id: &Id) -> Result<Option<TodayProposal>, StoreError> {
    connection
        .query_row(
            &format!("SELECT {COLUMNS} FROM today_proposal WHERE id = ?1 AND deleted_at IS NULL"),
            [id.as_str()],
            raw,
        )
        .optional()?
        .map(proposal)
        .transpose()
}

/// Rewrites what can change of a proposal: its state, the version its
/// approval made, `version` and `updated_at`. What it proposes never
/// changes. The caller has checked the state inside the same transaction.
pub fn update(connection: &Connection, proposal: &TodayProposal) -> Result<(), StoreError> {
    let changed = connection.execute(
        "UPDATE today_proposal
            SET state = ?2, approved_version_id = ?3, version = ?4, updated_at = ?5
          WHERE id = ?1 AND deleted_at IS NULL",
        params![
            proposal.id.as_str(),
            proposal.state.as_str(),
            proposal.approved_version_id.as_ref().map(Id::as_str),
            proposal.version.get(),
            proposal.updated_at.epoch_ms(),
        ],
    )?;
    if changed != 1 {
        return Err(corrupt("id"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::{Plan, PlanStatus, Version};

    use super::*;
    use crate::blocks::tests::{at, id, sample_plan, sample_version, store_with_task};
    use crate::{Store, plans};

    const MINUTE_MS: i64 = 60_000;

    fn execute(store: &Store, sql: &str, value: &str) {
        store
            .write(|t| -> Result<usize, StoreError> { Ok(t.execute(sql, [value])?) })
            .unwrap();
    }

    fn block(start_min: i64, length_min: i64) -> PlanBlock {
        PlanBlock {
            task_id: id(1),
            start_at: at(start_min * MINUTE_MS),
            end_at: at((start_min + length_min) * MINUTE_MS),
        }
    }

    fn sample(suffix: u8, candidate_blocks: Vec<PlanBlock>) -> TodayProposal {
        TodayProposal {
            id: id(suffix),
            plan_id: id(0x10),
            kind: TodayProposalKind::Reschedule,
            date: CalendarDate::parse("2026-11-12").unwrap(),
            time_zone: "UTC".into(),
            blocks: vec![ProposedBlock {
                block_id: id(0x30),
                task_id: id(1),
                start_at: at(600 * MINUTE_MS),
                end_at: at(630 * MINUTE_MS),
            }],
            candidate_blocks,
            base_plan_version_id: id(0x20),
            base_plan_version: Version::new(3).unwrap(),
            availability_version: Version::new(2).unwrap(),
            state: TodayProposalState::Pending,
            approved_version_id: None,
            expires_at: at(86_400_000),
            version: Version::INITIAL,
            created_at: at(9),
            updated_at: at(9),
        }
    }

    /// A store with task `id(1)`, plan `id(0x10)` and its versions
    /// `id(0x20)` (seq 1) and `id(0x21)` (seq 2), and plan `id(0x11)` with
    /// version `id(0x22)`.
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

    #[test]
    fn a_proposal_reads_back_whole_and_only_its_state_changes() {
        let store = store();
        let pending = sample(0x40, vec![block(540, 60), block(600, 30)]);
        store.write(|t| insert(t, &pending)).unwrap();
        assert_eq!(
            store.read(|c| get(c, &pending.id)).unwrap(),
            Some(pending.clone())
        );
        assert_eq!(store.read(|c| get(c, &id(0x41))).unwrap(), None);

        let approved = TodayProposal {
            state: TodayProposalState::Approved,
            approved_version_id: Some(id(0x21)),
            version: pending.version.next(),
            updated_at: at(10),
            ..pending.clone()
        };
        store.write(|t| update(t, &approved)).unwrap();
        assert_eq!(store.read(|c| get(c, &pending.id)).unwrap(), Some(approved));
        // The columns hold the contract's shapes.
        let (blocks, candidate): (String, String) = store
            .read(|c| {
                c.query_row(
                    "SELECT blocks, candidate_blocks FROM today_proposal WHERE id = ?1",
                    [pending.id.as_str()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
            })
            .unwrap();
        let blocks: Value = serde_json::from_str(&blocks).unwrap();
        assert_eq!(
            blocks,
            serde_json::json!([{
                "blockId": id(0x30).as_str(),
                "taskId": id(1).as_str(),
                "startAt": "1970-01-01T10:00:00.000Z",
                "endAt": "1970-01-01T10:30:00.000Z",
            }])
        );
        let candidate: Value = serde_json::from_str(&candidate).unwrap();
        assert_eq!(
            candidate[1],
            serde_json::json!({
                "taskId": id(1).as_str(),
                "startAt": "1970-01-01T10:00:00.000Z",
                "endAt": "1970-01-01T10:30:00.000Z",
            })
        );
    }

    // m4-02r-regressions.test.ts: "H3: a 250-block proposal persists through
    // the dedicated proposal table".
    #[test]
    fn a_proposal_of_250_blocks_persists() {
        let store = store();
        let blocks: Vec<PlanBlock> = (0..250).map(|index| block(600 + index * 30, 30)).collect();
        let proposal = sample(0x40, blocks);
        store.write(|t| insert(t, &proposal)).unwrap();
        let read = store.read(|c| get(c, &proposal.id)).unwrap().unwrap();
        assert_eq!(read.candidate_blocks.len(), 250);
        assert_eq!(read, proposal);
    }

    #[test]
    fn the_schema_refuses_a_proposal_that_does_not_hold_together() {
        let store = store();
        let refused = [
            // Approved without the version it made, or a version without
            // the approval.
            TodayProposal {
                state: TodayProposalState::Approved,
                ..sample(0x40, Vec::new())
            },
            TodayProposal {
                approved_version_id: Some(id(0x21)),
                ..sample(0x41, Vec::new())
            },
            // A base version of another plan, or of no plan.
            TodayProposal {
                base_plan_version_id: id(0x22),
                ..sample(0x42, Vec::new())
            },
            TodayProposal {
                base_plan_version_id: id(0x29),
                ..sample(0x43, Vec::new())
            },
            // An approval by another plan's version.
            TodayProposal {
                state: TodayProposalState::Approved,
                approved_version_id: Some(id(0x22)),
                ..sample(0x44, Vec::new())
            },
            TodayProposal {
                plan_id: id(0x19),
                ..sample(0x45, Vec::new())
            },
            TodayProposal {
                time_zone: String::new(),
                ..sample(0x46, Vec::new())
            },
        ];
        for proposal in refused {
            assert!(
                store.write(|t| insert(t, &proposal)).is_err(),
                "{proposal:?}"
            );
        }
        assert_eq!(
            store
                .read(
                    |c| c.query_row("SELECT count(*) FROM today_proposal", [], |row| row
                        .get::<_, i64>(0))
                )
                .unwrap(),
            0
        );
        // Updating a proposal that is not there is refused too.
        assert!(
            store
                .write(|t| update(t, &sample(0x47, Vec::new())))
                .is_err()
        );
    }

    #[test]
    fn a_stored_proposal_of_the_wrong_shape_is_corrupt() {
        let store = store();
        store
            .write(|t| insert(t, &sample(0x40, vec![block(600, 30)])))
            .unwrap();
        for (column, value) in [
            ("blocks", r#"[{"taskId":"x"}]"#),
            (
                "blocks",
                r#"[{"blockId":"0193a8f2-6c1e-7b41-9a2e-2f1d6a0b3c30","taskId":"0193a8f2-6c1e-7b41-9a2e-2f1d6a0b3c01","startAt":"1970-01-01T10:00:00.000Z","endAt":"1970-01-01T10:30:00.000Z","extra":1}]"#,
            ),
            (
                "candidate_blocks",
                r#"[{"blockId":"0193a8f2-6c1e-7b41-9a2e-2f1d6a0b3c30","taskId":"0193a8f2-6c1e-7b41-9a2e-2f1d6a0b3c01","startAt":"1970-01-01T10:00:00.000Z","endAt":"1970-01-01T10:30:00.000Z"}]"#,
            ),
            (
                "candidate_blocks",
                r#"[{"taskId":"0193a8f2-6c1e-7b41-9a2e-2f1d6a0b3c01","startAt":"soon","endAt":"1970-01-01T10:30:00.000Z"}]"#,
            ),
        ] {
            execute(
                &store,
                &format!("UPDATE today_proposal SET {column} = ?1"),
                value,
            );
            assert!(
                matches!(
                    store.read(|c| get(c, &id(0x40))),
                    Err(StoreError::Corrupt { table: TABLE, .. })
                ),
                "{column} = {value}"
            );
            execute(&store, "DELETE FROM today_proposal WHERE id <> ?1", "");
            store
                .write(|t| insert(t, &sample(0x40, vec![block(600, 30)])))
                .unwrap();
        }
    }

    #[test]
    fn a_deleted_proposal_is_not_read_or_updated() {
        let store = store();
        let proposal = sample(0x40, Vec::new());
        store.write(|t| insert(t, &proposal)).unwrap();
        execute(
            &store,
            "UPDATE today_proposal SET deleted_at = 10 WHERE id = ?1",
            proposal.id.as_str(),
        );
        assert_eq!(store.read(|c| get(c, &proposal.id)).unwrap(), None);
        assert!(store.write(|t| update(t, &proposal)).is_err());
    }
}
