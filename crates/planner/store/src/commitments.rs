//! Appointment rows (`commitment_event`).

use ohmydate_domain::{Commitment, CommitmentKind, CommitmentSource, ExternalEvent, Id, Instant};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{StoreError, row};

const TABLE: &str = "commitment_event";

const COLUMNS: &str = "id, title, start_at, end_at, rrule, time_zone, source, version, \
     created_at, updated_at, external_calendar_id, external_event_id, external_etag, \
     kind, term_id, course_key, location";

struct RawCommitment {
    id: String,
    title: String,
    start_at: i64,
    end_at: i64,
    rrule: Option<String>,
    time_zone: String,
    source: String,
    version: i64,
    created_at: i64,
    updated_at: i64,
    external: (Option<String>, Option<String>, Option<String>),
    kind: String,
    term_id: Option<String>,
    course_key: Option<String>,
    location: Option<String>,
}

fn raw(row: &Row<'_>) -> rusqlite::Result<RawCommitment> {
    Ok(RawCommitment {
        id: row.get(0)?,
        title: row.get(1)?,
        start_at: row.get(2)?,
        end_at: row.get(3)?,
        rrule: row.get(4)?,
        time_zone: row.get(5)?,
        source: row.get(6)?,
        version: row.get(7)?,
        created_at: row.get(8)?,
        updated_at: row.get(9)?,
        external: (row.get(10)?, row.get(11)?, row.get(12)?),
        kind: row.get(13)?,
        term_id: row.get(14)?,
        course_key: row.get(15)?,
        location: row.get(16)?,
    })
}

fn corrupt(column: &'static str) -> StoreError {
    StoreError::Corrupt {
        table: TABLE,
        column,
    }
}

fn commitment(raw: RawCommitment) -> Result<Commitment, StoreError> {
    let source = CommitmentSource::parse(&raw.source).ok_or_else(|| corrupt("source"))?;
    // The schema ties the event reference to the source.
    let external = match raw.external {
        (Some(calendar_id), Some(event_id), etag) => Some(ExternalEvent {
            calendar_id,
            event_id,
            etag,
        }),
        (None, None, None) => None,
        _ => return Err(corrupt("external_calendar_id")),
    };
    Ok(Commitment {
        id: row::id(TABLE, "id", &raw.id)?,
        title: raw.title,
        start_at: row::instant(TABLE, "start_at", raw.start_at)?,
        end_at: row::instant(TABLE, "end_at", raw.end_at)?,
        time_zone: raw.time_zone,
        rrule: raw.rrule,
        source,
        external,
        kind: CommitmentKind::parse(&raw.kind).ok_or_else(|| corrupt("kind"))?,
        term_id: raw
            .term_id
            .map(|id| row::id(TABLE, "term_id", &id))
            .transpose()?,
        course_key: raw.course_key,
        location: raw.location,
        version: row::version(TABLE, raw.version)?,
        created_at: row::instant(TABLE, "created_at", raw.created_at)?,
        updated_at: row::instant(TABLE, "updated_at", raw.updated_at)?,
    })
}

pub fn insert(connection: &Connection, commitment: &Commitment) -> Result<(), StoreError> {
    let external = commitment.external.as_ref();
    connection.execute(
        &format!(
            "INSERT INTO commitment_event ({COLUMNS})
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)"
        ),
        params![
            commitment.id.as_str(),
            &commitment.title,
            commitment.start_at.epoch_ms(),
            commitment.end_at.epoch_ms(),
            commitment.rrule.as_deref(),
            &commitment.time_zone,
            commitment.source.as_str(),
            commitment.version.get(),
            commitment.created_at.epoch_ms(),
            commitment.updated_at.epoch_ms(),
            external.map(|event| event.calendar_id.as_str()),
            external.map(|event| event.event_id.as_str()),
            external.and_then(|event| event.etag.as_deref()),
            commitment.kind.as_str(),
            commitment.term_id.as_ref().map(Id::as_str),
            commitment.course_key.as_deref(),
            commitment.location.as_deref(),
        ],
    )?;
    Ok(())
}

/// The appointment with this id, unless it was deleted.
pub fn get(connection: &Connection, id: &Id) -> Result<Option<Commitment>, StoreError> {
    connection
        .query_row(
            &format!("SELECT {COLUMNS} FROM commitment_event WHERE id = ?1 AND deleted_at IS NULL"),
            [id.as_str()],
            raw,
        )
        .optional()?
        .map(commitment)
        .transpose()
}

/// Rewrites what a request can change: title, interval, zone, rule, source,
/// the fork's kind, term, course key and place, version and `updated_at`.
/// The event reference and `created_at` are never written. The caller has
/// already checked the version inside the same transaction.
pub fn update(connection: &Connection, commitment: &Commitment) -> Result<(), StoreError> {
    let changed = connection.execute(
        "UPDATE commitment_event
            SET title = ?2, start_at = ?3, end_at = ?4, rrule = ?5, time_zone = ?6,
                source = ?7, version = ?8, updated_at = ?9, kind = ?10, term_id = ?11,
                course_key = ?12, location = ?13
          WHERE id = ?1 AND deleted_at IS NULL",
        params![
            commitment.id.as_str(),
            &commitment.title,
            commitment.start_at.epoch_ms(),
            commitment.end_at.epoch_ms(),
            commitment.rrule.as_deref(),
            &commitment.time_zone,
            commitment.source.as_str(),
            commitment.version.get(),
            commitment.updated_at.epoch_ms(),
            commitment.kind.as_str(),
            commitment.term_id.as_ref().map(Id::as_str),
            commitment.course_key.as_deref(),
            commitment.location.as_deref(),
        ],
    )?;
    if changed != 1 {
        return Err(corrupt("id"));
    }
    Ok(())
}

/// Marks a live appointment deleted, as its next version. The row stays:
/// what referred to it keeps its meaning.
pub fn soft_delete(
    connection: &Connection,
    commitment: &Commitment,
    now: Instant,
) -> Result<(), StoreError> {
    let changed = connection.execute(
        "UPDATE commitment_event
            SET deleted_at = ?2, updated_at = ?2, version = ?3
          WHERE id = ?1 AND deleted_at IS NULL",
        (
            commitment.id.as_str(),
            now.epoch_ms(),
            commitment.version.next().get(),
        ),
    )?;
    if changed != 1 {
        return Err(corrupt("id"));
    }
    Ok(())
}

/// The appointments a window `[from, to)` can show, in id order: those that
/// happen once and overlap it, and **every** appointment with a rule — its
/// occurrences are found by expanding it, not by a query.
///
/// `after` continues behind that id; `limit` bounds the page.
pub fn list_for_window(
    connection: &Connection,
    from: Instant,
    to: Instant,
    after: Option<&Id>,
    limit: u32,
) -> Result<Vec<Commitment>, StoreError> {
    let mut statement = connection.prepare(&format!(
        "SELECT {COLUMNS}
           FROM commitment_event
          WHERE deleted_at IS NULL
            AND (rrule IS NOT NULL OR (start_at < ?2 AND end_at > ?1))
            AND (?3 IS NULL OR id > ?3)
          ORDER BY id
          LIMIT ?4"
    ))?;
    let rows = statement.query_map(
        (from.epoch_ms(), to.epoch_ms(), after.map(Id::as_str), limit),
        raw,
    )?;
    let mut commitments = Vec::new();
    for row in rows {
        commitments.push(commitment(row?)?);
    }
    Ok(commitments)
}

/// Every live appointment that can have an occurrence in `[from, to)`, for
/// planning (`listCommitmentsInRange`): those with a rule, and those without
/// one that overlap the window. Ordered by start, then id, as the reference
/// reads them; unlike [`list_for_window`] there are no pages.
pub fn in_range(
    connection: &Connection,
    from: Instant,
    to: Instant,
) -> Result<Vec<Commitment>, StoreError> {
    let mut statement = connection.prepare_cached(&format!(
        "SELECT {COLUMNS}
           FROM commitment_event
          WHERE deleted_at IS NULL
            AND (rrule IS NOT NULL OR (start_at < ?2 AND end_at > ?1))
          ORDER BY start_at, id"
    ))?;
    let rows = statement.query_map((from.epoch_ms(), to.epoch_ms()), raw)?;
    let mut commitments = Vec::new();
    for row in rows {
        commitments.push(commitment(row?)?);
    }
    Ok(commitments)
}

/// The live appointments of a term (its classes and exams), in id order:
/// the order they were made in.
pub fn of_term(connection: &Connection, term_id: &Id) -> Result<Vec<Commitment>, StoreError> {
    let mut statement = connection.prepare_cached(&format!(
        "SELECT {COLUMNS}
           FROM commitment_event
          WHERE deleted_at IS NULL AND term_id = ?1
          ORDER BY id"
    ))?;
    let rows = statement.query_map([term_id.as_str()], raw)?;
    let mut commitments = Vec::new();
    for row in rows {
        commitments.push(commitment(row?)?);
    }
    Ok(commitments)
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::Version;

    use super::*;
    use crate::Store;

    /// 2026-11-17T05:00:00.000Z.
    const START: i64 = 1_794_891_600_000;
    const HOUR: i64 = 3_600_000;

    fn at(epoch_ms: i64) -> Instant {
        Instant::from_epoch_ms(epoch_ms).unwrap()
    }

    fn id(last: u8) -> Id {
        Id::parse(&format!("0193a8f2-6c1e-7b41-9a2e-0000000000{last:02x}")).unwrap()
    }

    fn appointment(last: u8, start: i64, end: i64, rrule: Option<&str>) -> Commitment {
        Commitment {
            id: id(last),
            title: format!("appointment {last}"),
            start_at: at(start),
            end_at: at(end),
            time_zone: "Asia/Seoul".into(),
            rrule: rrule.map(str::to_owned),
            source: CommitmentSource::Manual,
            external: None,
            kind: CommitmentKind::Appointment,
            term_id: None,
            course_key: None,
            location: None,
            version: Version::INITIAL,
            created_at: at(1_800_000_000_000),
            updated_at: at(1_800_000_000_000),
        }
    }

    fn imported(last: u8, event: &str) -> Commitment {
        Commitment {
            source: CommitmentSource::Google,
            external: Some(ExternalEvent {
                calendar_id: "primary".into(),
                event_id: event.into(),
                etag: Some("\"etag-1\"".into()),
            }),
            ..appointment(last, START, START + HOUR, None)
        }
    }

    fn store_with(commitments: &[Commitment]) -> Store {
        let store = Store::open_in_memory().unwrap();
        store
            .write(|transaction| {
                for commitment in commitments {
                    insert(transaction, commitment)?;
                }
                Ok::<_, StoreError>(())
            })
            .unwrap();
        store
    }

    fn listed(store: &Store, from: i64, to: i64, after: Option<&Id>, limit: u32) -> Vec<Id> {
        store
            .read(|connection| list_for_window(connection, at(from), at(to), after, limit))
            .unwrap()
            .into_iter()
            .map(|commitment| commitment.id)
            .collect()
    }

    #[test]
    fn planning_reads_every_rule_and_the_overlapping_ones_by_start_without_pages() {
        let early = appointment(5, START - HOUR, START + HOUR, None);
        let late = appointment(1, START + 2 * HOUR, START + 3 * HOUR, None);
        let same_start = appointment(2, START + 2 * HOUR, START + 4 * HOUR, None);
        let outside = appointment(3, START + 10 * HOUR, START + 11 * HOUR, None);
        let touching = appointment(6, START - 2 * HOUR, START, None);
        let old_rule = appointment(
            4,
            START - 900 * HOUR,
            START - 899 * HOUR,
            Some("FREQ=DAILY"),
        );
        let deleted = appointment(7, START, START + HOUR, None);
        let store = store_with(&[
            early,
            late,
            same_start,
            outside,
            touching,
            old_rule,
            deleted.clone(),
        ]);
        store
            .write(|transaction| soft_delete(transaction, &deleted, at(9)))
            .unwrap();
        let found: Vec<Id> = store
            .read(|connection| in_range(connection, at(START), at(START + 5 * HOUR)))
            .unwrap()
            .into_iter()
            .map(|commitment| commitment.id)
            .collect();
        // The rule is listed however far back it starts; ties on the start
        // go by id.
        assert_eq!(found, vec![id(4), id(5), id(1), id(2)]);
    }

    #[test]
    fn an_appointment_round_trips_with_and_without_a_rule_and_an_event() {
        let once = appointment(1, START, START + HOUR, None);
        let weekly = appointment(2, START, START + 2 * HOUR, Some("FREQ=WEEKLY;BYDAY=TU"));
        let mirror = imported(3, "event-1");
        let no_etag = Commitment {
            external: Some(ExternalEvent {
                calendar_id: "work".into(),
                event_id: "event-2".into(),
                etag: None,
            }),
            ..imported(4, "event-2")
        };
        let store = store_with(&[
            once.clone(),
            weekly.clone(),
            mirror.clone(),
            no_etag.clone(),
        ]);
        for expected in [once, weekly, mirror, no_etag] {
            let read = store
                .read(|connection| get(connection, &expected.id))
                .unwrap();
            assert_eq!(read, Some(expected));
        }
        assert_eq!(
            store.read(|connection| get(connection, &id(9))).unwrap(),
            None
        );
    }

    #[test]
    fn an_update_rewrites_what_can_change_and_nothing_else() {
        let original = imported(1, "event-1");
        let manual = appointment(2, START, START + HOUR, Some("FREQ=DAILY"));
        let store = store_with(&[original, manual.clone()]);
        let changed = Commitment {
            title: "renamed".into(),
            start_at: at(START + HOUR),
            end_at: at(START + 3 * HOUR),
            time_zone: "Europe/Berlin".into(),
            rrule: None,
            source: CommitmentSource::Caldav,
            version: Version::INITIAL.next(),
            updated_at: at(1_800_000_000_500),
            // Not written: an update cannot move the creation time.
            created_at: at(1),
            ..manual.clone()
        };
        store
            .write(|transaction| update(transaction, &changed))
            .unwrap();
        let read = store
            .read(|connection| get(connection, &manual.id))
            .unwrap()
            .unwrap();
        assert_eq!(
            read,
            Commitment {
                created_at: manual.created_at,
                ..changed
            }
        );
        // An id that names nothing is refused, not ignored.
        let ghost = appointment(9, START, START + HOUR, None);
        assert!(matches!(
            store.write(|transaction| update(transaction, &ghost)),
            Err(StoreError::Corrupt { .. })
        ));
    }

    #[test]
    fn a_deleted_appointment_is_gone_from_reads_and_cannot_be_deleted_twice() {
        let once = appointment(1, START, START + HOUR, None);
        let store = store_with(std::slice::from_ref(&once));
        store
            .write(|transaction| soft_delete(transaction, &once, at(1_800_000_000_900)))
            .unwrap();
        assert_eq!(
            store.read(|connection| get(connection, &once.id)).unwrap(),
            None
        );
        assert!(listed(&store, START - HOUR, START + 2 * HOUR, None, 100).is_empty());
        // The row is still there, as the next version.
        let (version, deleted_at): (i64, i64) = store
            .read(|connection| {
                connection.query_row(
                    "SELECT version, deleted_at FROM commitment_event WHERE id = ?1",
                    [once.id.as_str()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
            })
            .unwrap();
        assert_eq!((version, deleted_at), (2, 1_800_000_000_900));
        assert!(matches!(
            store.write(|transaction| soft_delete(transaction, &once, at(1_800_000_001_000))),
            Err(StoreError::Corrupt { .. })
        ));
    }

    #[test]
    fn a_window_lists_overlapping_single_appointments_and_every_recurring_one() {
        let store = store_with(&[
            appointment(1, START, START + HOUR, None),
            // Touches the window's start / end: not an overlap.
            appointment(2, START - 2 * HOUR, START, None),
            appointment(3, START + 4 * HOUR, START + 5 * HOUR, None),
            // Recurring: listed wherever its first occurrence lies.
            appointment(
                4,
                START - 1_000 * HOUR,
                START - 999 * HOUR,
                Some("FREQ=DAILY"),
            ),
            appointment(
                5,
                START + 1_000 * HOUR,
                START + 1_001 * HOUR,
                Some("FREQ=WEEKLY"),
            ),
            // Reaches into the window from before, and out of it.
            appointment(6, START - HOUR, START + 1, None),
            appointment(7, START + 4 * HOUR - 1, START + 9 * HOUR, None),
        ]);
        assert_eq!(
            listed(&store, START, START + 4 * HOUR, None, 100),
            vec![id(1), id(4), id(5), id(6), id(7)]
        );
        // Far from everything: only the recurring ones.
        assert_eq!(
            listed(
                &store,
                START + 50_000 * HOUR,
                START + 50_001 * HOUR,
                None,
                100
            ),
            vec![id(4), id(5)]
        );
    }

    #[test]
    fn pages_continue_behind_an_id_in_id_order() {
        let all: Vec<Commitment> = (1..=5)
            .rev()
            .map(|last| appointment(last, START, START + HOUR, None))
            .collect();
        let store = store_with(&all);
        let window = (START - HOUR, START + 2 * HOUR);
        assert_eq!(
            listed(&store, window.0, window.1, None, 2),
            vec![id(1), id(2)]
        );
        assert_eq!(
            listed(&store, window.0, window.1, Some(&id(2)), 2),
            vec![id(3), id(4)]
        );
        assert_eq!(
            listed(&store, window.0, window.1, Some(&id(4)), 2),
            vec![id(5)]
        );
        assert!(listed(&store, window.0, window.1, Some(&id(5)), 2).is_empty());
        assert!(listed(&store, window.0, window.1, None, 0).is_empty());
    }

    #[test]
    fn the_schema_ties_the_event_reference_to_the_source() {
        let store = Store::open_in_memory().unwrap();
        let refused = [
            // A manual appointment that names an event.
            Commitment {
                source: CommitmentSource::Manual,
                ..imported(1, "event-1")
            },
            // An imported one without an event.
            Commitment {
                external: None,
                ..imported(1, "event-1")
            },
            // An imported one with a rule of its own.
            Commitment {
                rrule: Some("FREQ=DAILY".into()),
                ..imported(1, "event-1")
            },
            // An interval that does not run forward.
            appointment(1, START, START, None),
            appointment(1, START + HOUR, START, None),
            // A title or a rule outside its length.
            Commitment {
                title: String::new(),
                ..appointment(1, START, START + HOUR, None)
            },
            Commitment {
                title: "x".repeat(201),
                ..appointment(1, START, START + HOUR, None)
            },
            appointment(1, START, START + HOUR, Some("FREQ")),
            Commitment {
                time_zone: String::new(),
                ..appointment(1, START, START + HOUR, None)
            },
        ];
        for commitment in refused {
            let result = store.write(|transaction| insert(transaction, &commitment));
            assert!(result.is_err(), "the schema accepted {commitment:?}");
        }
        // One live appointment per imported event; a deleted one frees it.
        let first = imported(1, "event-1");
        store
            .write(|transaction| insert(transaction, &first))
            .unwrap();
        assert!(
            store
                .write(|transaction| insert(transaction, &imported(2, "event-1")))
                .is_err()
        );
        store
            .write(|transaction| soft_delete(transaction, &first, at(1_800_000_000_900)))
            .unwrap();
        store
            .write(|transaction| insert(transaction, &imported(2, "event-1")))
            .unwrap();
    }

    #[test]
    fn a_row_the_code_cannot_read_is_reported_as_corrupt() {
        let store = store_with(&[appointment(1, START, START + HOUR, None)]);
        // A source the schema allows and this build would not know cannot be
        // written; an id of the wrong shape can.
        store
            .write(|transaction| {
                transaction
                    .execute(
                        "INSERT INTO commitment_event
                           (id, title, start_at, end_at, time_zone, source, version,
                            created_at, updated_at)
                         VALUES ('not-a-uuid-not-a-uuid-not-a-uuid-xxx', 't', 1, 2, 'UTC',
                                 'manual', 1, 1, 1)",
                        [],
                    )
                    .map_err(StoreError::from)
            })
            .unwrap();
        assert!(matches!(
            store.read(|connection| list_for_window(connection, at(0), at(10), None, 10)),
            Err(StoreError::Corrupt {
                table: "commitment_event",
                column: "id"
            })
        ));
    }
    fn term_row(store: &Store, last: u8) -> Id {
        let term = ohmydate_domain::Term {
            id: id(0xa0 + last),
            title: format!("term {last}"),
            start_date: ohmydate_domain::CalendarDate::parse("2026-09-01").unwrap(),
            end_date: ohmydate_domain::CalendarDate::parse("2026-12-18").unwrap(),
            version: Version::INITIAL,
            created_at: at(1_800_000_000_000),
            updated_at: at(1_800_000_000_000),
        };
        store
            .write(|transaction| crate::terms::insert(transaction, &term))
            .unwrap();
        term.id
    }

    fn class(last: u8, term: &Id) -> Commitment {
        Commitment {
            kind: CommitmentKind::Class,
            term_id: Some(term.clone()),
            course_key: Some("A202631099990101".into()),
            location: Some("K관 301호".into()),
            ..appointment(
                last,
                START,
                START + HOUR,
                Some("FREQ=WEEKLY;BYDAY=TU;UNTIL=20261218"),
            )
        }
    }

    #[test]
    fn classes_and_exams_keep_their_fork_fields_and_list_by_term() {
        let store = Store::open_in_memory().unwrap();
        let fall = term_row(&store, 1);
        let other = term_row(&store, 2);
        let lecture = class(1, &fall);
        let exam = Commitment {
            kind: CommitmentKind::Exam,
            term_id: Some(fall.clone()),
            course_key: None,
            location: None,
            ..appointment(2, START + 5 * HOUR, START + 7 * HOUR, None)
        };
        let loose_exam = Commitment {
            kind: CommitmentKind::Exam,
            ..appointment(3, START, START + HOUR, None)
        };
        let placed = Commitment {
            location: Some("치과".into()),
            ..appointment(4, START, START + HOUR, None)
        };
        let elsewhere = class(5, &other);
        for commitment in [&lecture, &exam, &loose_exam, &placed, &elsewhere] {
            store
                .write(|transaction| insert(transaction, commitment))
                .unwrap();
            assert_eq!(
                store
                    .read(|connection| get(connection, &commitment.id))
                    .unwrap()
                    .as_ref(),
                Some(commitment)
            );
        }
        let of = |term: &Id| -> Vec<Id> {
            store
                .read(|connection| of_term(connection, term))
                .unwrap()
                .into_iter()
                .map(|commitment| commitment.id)
                .collect()
        };
        assert_eq!(of(&fall), vec![id(1), id(2)]);
        assert_eq!(of(&other), vec![id(5)]);
        // An update writes the fork fields too; a deleted one leaves the term.
        let moved = Commitment {
            term_id: Some(other.clone()),
            location: None,
            course_key: None,
            version: Version::INITIAL.next(),
            ..lecture.clone()
        };
        store
            .write(|transaction| update(transaction, &moved))
            .unwrap();
        assert_eq!(
            store.read(|connection| get(connection, &moved.id)).unwrap(),
            Some(moved.clone())
        );
        store
            .write(|transaction| soft_delete(transaction, &exam, at(1_800_000_000_900)))
            .unwrap();
        assert!(of(&fall).is_empty());
        assert_eq!(of(&other), vec![id(1), id(5)]);
    }

    #[test]
    fn the_schema_ties_terms_course_keys_and_kinds_together() {
        let store = Store::open_in_memory().unwrap();
        let fall = term_row(&store, 1);
        let refused = [
            // A class without a term.
            Commitment {
                term_id: None,
                ..class(1, &fall)
            },
            // A plain appointment with a term or a course key.
            Commitment {
                kind: CommitmentKind::Appointment,
                course_key: None,
                ..class(1, &fall)
            },
            Commitment {
                course_key: Some("A2026".into()),
                ..appointment(1, START, START + HOUR, None)
            },
            // A term that is not there.
            class(1, &id(0xee)),
            // An imported appointment is never a class or an exam.
            Commitment {
                kind: CommitmentKind::Exam,
                ..imported(1, "event-1")
            },
            // A place or a key outside its length.
            Commitment {
                location: Some(String::new()),
                ..class(1, &fall)
            },
            Commitment {
                location: Some("가".repeat(61)),
                ..class(1, &fall)
            },
            Commitment {
                course_key: Some("k".repeat(65)),
                ..class(1, &fall)
            },
        ];
        for commitment in refused {
            let result = store.write(|transaction| insert(transaction, &commitment));
            assert!(result.is_err(), "the schema accepted {commitment:?}");
        }
        store
            .write(|transaction| {
                insert(
                    transaction,
                    &Commitment {
                        location: Some("가".repeat(60)),
                        course_key: Some("k".repeat(64)),
                        ..class(1, &fall)
                    },
                )
            })
            .unwrap();
    }

    #[test]
    fn a_term_id_the_code_cannot_read_is_reported_as_corrupt() {
        let store = Store::open_in_memory().unwrap();
        let fall = term_row(&store, 1);
        store
            .write(|transaction| insert(transaction, &class(2, &fall)))
            .unwrap();
        // A term whose id has the right length and the wrong shape can be
        // written, and a class can name it.
        store
            .write(|transaction| {
                transaction
                    .execute_batch(
                        "INSERT INTO term (id, title, start_date, end_date, created_at, \
                                           updated_at, version) \
                         VALUES ('not-a-uuid-not-a-uuid-not-a-uuid-xxx', 't', '2027-03-02', \
                                 '2027-06-18', 1, 1, 1); \
                         UPDATE commitment_event SET term_id = 'not-a-uuid-not-a-uuid-not-a-uuid-xxx' \
                          WHERE id = '0193a8f2-6c1e-7b41-9a2e-000000000002';",
                    )
                    .map_err(StoreError::from)
            })
            .unwrap();
        assert!(matches!(
            store.read(|connection| get(connection, &id(2))),
            Err(StoreError::Corrupt {
                table: "commitment_event",
                column: "term_id"
            })
        ));
    }
}
