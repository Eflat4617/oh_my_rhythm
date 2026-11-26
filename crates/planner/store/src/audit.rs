//! The audit log (`audit_event`). A change summary is stored as a JSON
//! object of ids (strings), flags and integers; nothing else can be written.

use ohmydate_domain::{AuditActor, AuditEvent, AuditValue, Id};
use rusqlite::{Connection, Row, params};
use serde_json::{Map, Value};

use crate::json::{self, Document};
use crate::{StoreError, row};

const TABLE: &str = "audit_event";

fn summary_text(summary: &[(String, AuditValue)]) -> Result<Option<String>, StoreError> {
    if summary.is_empty() {
        return Ok(None);
    }
    let mut object = Map::new();
    for (name, value) in summary {
        object.insert(
            name.clone(),
            match value {
                AuditValue::Id(id) => Value::String(id.to_string()),
                AuditValue::Flag(flag) => Value::Bool(*flag),
                AuditValue::Integer(count) => Value::from(*count),
            },
        );
    }
    json::to_text(&Value::Object(object), TABLE, "diff_summary").map(Some)
}

/// A stored summary, its members ordered by name.
fn read_summary(text: Option<&str>) -> Result<Vec<(String, AuditValue)>, StoreError> {
    let Some(text) = text else {
        return Ok(Vec::new());
    };
    let document = Document::parse(text, TABLE, "diff_summary")?;
    let Value::Object(members) = document.value() else {
        return Err(document.corrupt());
    };
    let mut summary = members
        .iter()
        .map(|(name, value)| {
            let value = match value {
                Value::String(text) => {
                    AuditValue::Id(Id::parse(text).ok_or_else(|| document.corrupt())?)
                }
                Value::Bool(flag) => AuditValue::Flag(*flag),
                Value::Number(number) => {
                    AuditValue::Integer(number.as_i64().ok_or_else(|| document.corrupt())?)
                }
                _ => return Err(document.corrupt()),
            };
            Ok((name.clone(), value))
        })
        .collect::<Result<Vec<_>, StoreError>>()?;
    summary.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(summary)
}

pub fn insert(connection: &Connection, event: &AuditEvent) -> Result<(), StoreError> {
    connection.execute(
        "INSERT INTO audit_event (id, actor, action, entity, entity_id, diff_summary, version, \
                                  created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            event.id.as_str(),
            event.actor.as_str(),
            event.action,
            event.entity,
            event.entity_id.as_ref().map(Id::as_str),
            summary_text(&event.summary)?,
            event.version.get(),
            event.created_at.epoch_ms(),
            event.updated_at.epoch_ms(),
        ],
    )?;
    Ok(())
}

type RawEvent = (
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    i64,
    i64,
    i64,
);

fn raw(row: &Row<'_>) -> rusqlite::Result<RawEvent> {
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
    ))
}

fn event(raw: RawEvent) -> Result<AuditEvent, StoreError> {
    let (id, actor, action, entity, entity_id, summary, version, created_at, updated_at) = raw;
    Ok(AuditEvent {
        id: row::id(TABLE, "id", &id)?,
        actor: AuditActor::parse(&actor).ok_or(StoreError::Corrupt {
            table: TABLE,
            column: "actor",
        })?,
        action,
        entity,
        entity_id: entity_id
            .map(|id| row::id(TABLE, "entity_id", &id))
            .transpose()?,
        summary: read_summary(summary.as_deref())?,
        version: row::version(TABLE, version)?,
        created_at: row::instant(TABLE, "created_at", created_at)?,
        updated_at: row::instant(TABLE, "updated_at", updated_at)?,
    })
}

/// The live entries about one row, oldest first (`created_at`, then id).
pub fn for_entity(
    connection: &Connection,
    entity: &str,
    entity_id: &Id,
) -> Result<Vec<AuditEvent>, StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT id, actor, action, entity, entity_id, diff_summary, version, created_at,
                updated_at
           FROM audit_event
          WHERE entity = ?1 AND entity_id = ?2 AND deleted_at IS NULL
          ORDER BY created_at, id",
    )?;
    let rows = statement.query_map([entity, entity_id.as_str()], raw)?;
    rows.map(|result| event(result?)).collect()
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::Version;

    use super::*;
    use crate::Store;
    use crate::blocks::tests::{at, id};

    fn sample(suffix: u8, created_ms: i64, summary: Vec<(String, AuditValue)>) -> AuditEvent {
        AuditEvent {
            id: id(suffix),
            actor: AuditActor::User,
            action: "schedule_block.locked".into(),
            entity: "schedule_block".into(),
            entity_id: Some(id(0x30)),
            summary,
            version: Version::INITIAL,
            created_at: at(created_ms),
            updated_at: at(created_ms),
        }
    }

    #[test]
    fn entries_read_back_oldest_first_with_their_summary_by_name() {
        let store = Store::open_in_memory().unwrap();
        let summary = vec![
            ("version".to_owned(), AuditValue::Integer(2)),
            ("planId".to_owned(), AuditValue::Id(id(0x10))),
            ("locked".to_owned(), AuditValue::Flag(true)),
        ];
        let later = sample(0x51, 20, Vec::new());
        let earlier = sample(0x52, 10, summary.clone());
        store
            .write(|transaction| -> Result<(), StoreError> {
                insert(transaction, &later)?;
                insert(transaction, &earlier)?;
                insert(
                    transaction,
                    &AuditEvent {
                        entity_id: Some(id(0x31)),
                        ..sample(0x53, 5, Vec::new())
                    },
                )
            })
            .unwrap();
        let found = store
            .read(|c| for_entity(c, "schedule_block", &id(0x30)))
            .unwrap();
        let mut by_name = summary;
        by_name.sort_by(|left, right| left.0.cmp(&right.0));
        assert_eq!(
            found,
            vec![
                AuditEvent {
                    summary: by_name,
                    ..earlier
                },
                later
            ]
        );
        // An empty summary is stored as nothing at all.
        let stored: Option<String> = store
            .read(|c| {
                c.query_row(
                    "SELECT diff_summary FROM audit_event WHERE id = ?1",
                    [id(0x51).as_str()],
                    |row| row.get(0),
                )
            })
            .unwrap();
        assert_eq!(stored, None);
    }

    #[test]
    fn a_summary_that_is_not_ids_flags_and_integers_is_corrupt() {
        for text in [
            r#"{"title":"보고서"}"#,
            r#"{"n":1.5}"#,
            r#"{"a":[1]}"#,
            "[]",
        ] {
            assert!(read_summary(Some(text)).is_err(), "{text}");
        }
        assert_eq!(read_summary(None).unwrap(), Vec::new());
    }
}
