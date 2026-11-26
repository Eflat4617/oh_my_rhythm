//! Approvals of plan candidates (`schedule_approval`): the version each one
//! made, under its idempotency key.

use ohmydate_domain::ScheduleApproval;
use rusqlite::{Connection, OptionalExtension, params};

use crate::{StoreError, row};

const TABLE: &str = "schedule_approval";

/// Inserts an approval. A key already used fails (the schema keeps keys
/// unique).
pub fn insert(connection: &Connection, approval: &ScheduleApproval) -> Result<(), StoreError> {
    connection.execute(
        "INSERT INTO schedule_approval (id, plan_version_id, approved_at, idempotency_key, \
                                        availability_version, version, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            approval.id.as_str(),
            approval.plan_version_id.as_str(),
            approval.approved_at.epoch_ms(),
            approval.idempotency_key,
            approval.availability_version.get(),
            approval.version.get(),
            approval.created_at.epoch_ms(),
            approval.updated_at.epoch_ms(),
        ],
    )?;
    Ok(())
}

/// The live approval made under `key`.
pub fn by_key(connection: &Connection, key: &str) -> Result<Option<ScheduleApproval>, StoreError> {
    let found = connection
        .query_row(
            "SELECT id, plan_version_id, approved_at, idempotency_key, availability_version,
                    version, created_at, updated_at
               FROM schedule_approval
              WHERE idempotency_key = ?1 AND deleted_at IS NULL",
            [key],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, i64>(7)?,
                ))
            },
        )
        .optional()?;
    let Some((
        id,
        plan_version_id,
        approved_at,
        idempotency_key,
        availability_version,
        version,
        created_at,
        updated_at,
    )) = found
    else {
        return Ok(None);
    };
    Ok(Some(ScheduleApproval {
        id: row::id(TABLE, "id", &id)?,
        plan_version_id: row::id(TABLE, "plan_version_id", &plan_version_id)?,
        approved_at: row::instant(TABLE, "approved_at", approved_at)?,
        idempotency_key,
        availability_version: u32::try_from(availability_version)
            .ok()
            .and_then(ohmydate_domain::Version::new)
            .ok_or(StoreError::Corrupt {
                table: TABLE,
                column: "availability_version",
            })?,
        version: row::version(TABLE, version)?,
        created_at: row::instant(TABLE, "created_at", created_at)?,
        updated_at: row::instant(TABLE, "updated_at", updated_at)?,
    }))
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::Version;

    use super::*;
    use crate::blocks::tests::{at, id, sample_plan, sample_version, store_with_task};
    use crate::plans;

    fn sample(suffix: u8, key: &str) -> ScheduleApproval {
        ScheduleApproval {
            id: id(suffix),
            plan_version_id: id(0x20),
            approved_at: at(9),
            idempotency_key: key.into(),
            availability_version: Version::INITIAL.next(),
            version: Version::INITIAL,
            created_at: at(9),
            updated_at: at(9),
        }
    }

    #[test]
    fn an_approval_is_found_by_its_key_and_a_key_serves_once() {
        let store = store_with_task();
        store
            .write(|transaction| -> Result<(), StoreError> {
                plans::insert(transaction, &sample_plan(0x10))?;
                plans::insert_version(transaction, &sample_version(0x20, 0x10, 1))?;
                insert(transaction, &sample(0x40, "key-1"))
            })
            .unwrap();
        assert_eq!(
            store.read(|c| by_key(c, "key-1")).unwrap(),
            Some(sample(0x40, "key-1"))
        );
        assert_eq!(store.read(|c| by_key(c, "key-2")).unwrap(), None);
        // The same key again, or a version that does not exist, is refused.
        for bad in [sample(0x41, "key-1"), {
            let mut orphan = sample(0x42, "key-3");
            orphan.plan_version_id = id(0x29);
            orphan
        }] {
            assert!(store.write(|t| insert(t, &bad)).is_err(), "{bad:?}");
        }
    }
}
