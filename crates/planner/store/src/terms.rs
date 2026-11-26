//! Term rows (`term`, fork migration 0015).

use ohmydate_domain::{CalendarDate, Id, Instant, Term};
use rusqlite::{Connection, OptionalExtension, Row};

use crate::{StoreError, row};

const TABLE: &str = "term";

const COLUMNS: &str = "id, title, start_date, end_date, version, created_at, updated_at";

type RawTerm = (String, String, String, String, i64, i64, i64);

fn raw(row: &Row<'_>) -> rusqlite::Result<RawTerm> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
    ))
}

fn date(column: &'static str, text: &str) -> Result<CalendarDate, StoreError> {
    CalendarDate::parse(text).ok_or(StoreError::Corrupt {
        table: TABLE,
        column,
    })
}

fn term(raw: RawTerm) -> Result<Term, StoreError> {
    let (id, title, start_date, end_date, version, created_at, updated_at) = raw;
    Ok(Term {
        id: row::id(TABLE, "id", &id)?,
        title,
        start_date: date("start_date", &start_date)?,
        end_date: date("end_date", &end_date)?,
        version: row::version(TABLE, version)?,
        created_at: row::instant(TABLE, "created_at", created_at)?,
        updated_at: row::instant(TABLE, "updated_at", updated_at)?,
    })
}

pub fn insert(connection: &Connection, term: &Term) -> Result<(), StoreError> {
    connection.execute(
        &format!("INSERT INTO term ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"),
        (
            term.id.as_str(),
            &term.title,
            term.start_date.to_string(),
            term.end_date.to_string(),
            term.version.get(),
            term.created_at.epoch_ms(),
            term.updated_at.epoch_ms(),
        ),
    )?;
    Ok(())
}

/// The term with this id, unless it was deleted.
pub fn get(connection: &Connection, id: &Id) -> Result<Option<Term>, StoreError> {
    connection
        .query_row(
            &format!("SELECT {COLUMNS} FROM term WHERE id = ?1 AND deleted_at IS NULL"),
            [id.as_str()],
            raw,
        )
        .optional()?
        .map(term)
        .transpose()
}

/// Every live term, by start date (then id).
pub fn list(connection: &Connection) -> Result<Vec<Term>, StoreError> {
    let mut statement = connection.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM term WHERE deleted_at IS NULL ORDER BY start_date, id"
    ))?;
    let rows = statement.query_map([], raw)?;
    rows.map(|result| term(result?)).collect()
}

/// The live terms that share a day with `start`..=`end`, other than
/// `except`, by start date.
pub fn overlapping(
    connection: &Connection,
    start: CalendarDate,
    end: CalendarDate,
    except: Option<&Id>,
) -> Result<Vec<Term>, StoreError> {
    let mut statement = connection.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM term
          WHERE deleted_at IS NULL
            AND start_date <= ?2 AND end_date >= ?1
            AND (?3 IS NULL OR id <> ?3)
          ORDER BY start_date, id"
    ))?;
    let rows = statement.query_map(
        (start.to_string(), end.to_string(), except.map(Id::as_str)),
        raw,
    )?;
    rows.map(|result| term(result?)).collect()
}

/// Rewrites the title, the dates, the version and `updated_at` of a live
/// term. The caller checked the version in the same transaction.
pub fn update(connection: &Connection, term: &Term) -> Result<(), StoreError> {
    let changed = connection.execute(
        "UPDATE term
            SET title = ?2, start_date = ?3, end_date = ?4, version = ?5, updated_at = ?6
          WHERE id = ?1 AND deleted_at IS NULL",
        (
            term.id.as_str(),
            &term.title,
            term.start_date.to_string(),
            term.end_date.to_string(),
            term.version.get(),
            term.updated_at.epoch_ms(),
        ),
    )?;
    if changed != 1 {
        return Err(StoreError::Corrupt {
            table: TABLE,
            column: "id",
        });
    }
    Ok(())
}

/// Marks a live term deleted, as its next version. The row stays: what
/// referred to it keeps its meaning.
pub fn soft_delete(connection: &Connection, term: &Term, now: Instant) -> Result<(), StoreError> {
    let changed = connection.execute(
        "UPDATE term SET deleted_at = ?2, updated_at = ?2, version = ?3
          WHERE id = ?1 AND deleted_at IS NULL",
        (term.id.as_str(), now.epoch_ms(), term.version.next().get()),
    )?;
    if changed != 1 {
        return Err(StoreError::Corrupt {
            table: TABLE,
            column: "id",
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::Version;

    use super::*;
    use crate::Store;

    fn at(epoch_ms: i64) -> Instant {
        Instant::from_epoch_ms(epoch_ms).unwrap()
    }

    fn id(last: u8) -> Id {
        Id::parse(&format!("0193a8f2-6c1e-7b41-9a2e-0000000000{last:02x}")).unwrap()
    }

    fn date(text: &str) -> CalendarDate {
        CalendarDate::parse(text).unwrap()
    }

    fn sample(last: u8, start: &str, end: &str) -> Term {
        Term {
            id: id(last),
            title: format!("term {last}"),
            start_date: date(start),
            end_date: date(end),
            version: Version::INITIAL,
            created_at: at(1_800_000_000_000),
            updated_at: at(1_800_000_000_000),
        }
    }

    #[test]
    fn a_term_round_trips_and_lists_by_start() {
        let store = Store::open_in_memory().unwrap();
        let fall = sample(1, "2026-09-01", "2026-12-18");
        let spring = sample(2, "2026-03-02", "2026-06-19");
        store
            .write(|transaction| {
                insert(transaction, &fall)?;
                insert(transaction, &spring)
            })
            .unwrap();
        assert_eq!(
            store.read(|connection| get(connection, &fall.id)).unwrap(),
            Some(fall.clone())
        );
        assert_eq!(
            store.read(|connection| get(connection, &id(9))).unwrap(),
            None
        );
        assert_eq!(
            store.read(list).unwrap(),
            vec![spring.clone(), fall.clone()]
        );

        let changed = Term {
            title: "renamed".into(),
            start_date: date("2026-08-31"),
            version: Version::INITIAL.next(),
            updated_at: at(1_800_000_000_500),
            // Not written.
            created_at: at(1),
            ..fall.clone()
        };
        store
            .write(|transaction| update(transaction, &changed))
            .unwrap();
        assert_eq!(
            store.read(|connection| get(connection, &fall.id)).unwrap(),
            Some(Term {
                created_at: fall.created_at,
                ..changed.clone()
            })
        );

        store
            .write(|transaction| soft_delete(transaction, &changed, at(1_800_000_000_900)))
            .unwrap();
        assert_eq!(
            store.read(|connection| get(connection, &fall.id)).unwrap(),
            None
        );
        assert_eq!(store.read(list).unwrap(), vec![spring]);
        let (version, deleted_at): (i64, i64) = store
            .read(|connection| {
                connection.query_row(
                    "SELECT version, deleted_at FROM term WHERE id = ?1",
                    [fall.id.as_str()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
            })
            .unwrap();
        assert_eq!((version, deleted_at), (3, 1_800_000_000_900));
        // Neither a deleted term nor a missing one can be written.
        for result in [
            store.write(|transaction| update(transaction, &changed)),
            store.write(|transaction| soft_delete(transaction, &changed, at(9))),
        ] {
            assert!(matches!(result, Err(StoreError::Corrupt { .. })));
        }
    }

    #[test]
    fn overlaps_count_shared_days_of_live_terms_only() {
        let store = Store::open_in_memory().unwrap();
        let spring = sample(1, "2026-03-02", "2026-06-19");
        let summer = sample(2, "2026-06-22", "2026-07-31");
        let deleted = sample(3, "2026-08-01", "2026-08-20");
        store
            .write(|transaction| {
                insert(transaction, &spring)?;
                insert(transaction, &summer)?;
                insert(transaction, &deleted)?;
                soft_delete(transaction, &deleted, at(5))
            })
            .unwrap();
        let found = |start: &str, end: &str, except: Option<&Id>| -> Vec<Id> {
            store
                .read(|connection| overlapping(connection, date(start), date(end), except))
                .unwrap()
                .into_iter()
                .map(|term| term.id)
                .collect()
        };
        assert_eq!(found("2026-06-19", "2026-06-25", None), vec![id(1), id(2)]);
        assert_eq!(found("2026-06-20", "2026-06-21", None), Vec::<Id>::new());
        assert_eq!(found("2026-08-01", "2026-08-31", None), Vec::<Id>::new());
        assert_eq!(found("2026-01-01", "2026-03-02", None), vec![id(1)]);
        assert_eq!(found("2026-03-01", "2026-06-30", Some(&id(1))), vec![id(2)]);
    }

    #[test]
    fn the_schema_refuses_what_a_term_cannot_be() {
        let store = Store::open_in_memory().unwrap();
        for refused in [
            Term {
                title: String::new(),
                ..sample(1, "2026-03-02", "2026-06-19")
            },
            Term {
                title: "가".repeat(41),
                ..sample(1, "2026-03-02", "2026-06-19")
            },
            sample(1, "2026-03-02", "2026-03-07"),
            sample(1, "2026-03-02", "2026-09-18"),
            sample(1, "2026-06-19", "2026-03-02"),
        ] {
            assert!(
                store
                    .write(|transaction| insert(transaction, &refused))
                    .is_err(),
                "the schema accepted {refused:?}"
            );
        }
        // The shortest and the longest pass.
        store
            .write(|transaction| {
                insert(transaction, &sample(1, "2026-03-02", "2026-03-08"))?;
                insert(transaction, &sample(2, "2027-03-02", "2027-09-17"))
            })
            .unwrap();
    }
}
