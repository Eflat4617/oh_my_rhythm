//! Task templates and their type fingerprints (SERVER-SPEC §3.6, §7.10; the
//! reference's `pg-task-template-repository.ts`).
//!
//! `steps` holds the contract's `DecompositionStep` objects and `stats`
//! `{sampleCount?, meanRatio?, p90Ratio?, source?}`, where `source` is
//! `estimator@1` on what estimation learning wrote. A fingerprint's `tags` and
//! `keywords` are JSON arrays of tokens; nothing reads them yet, nor `meta`
//! (always `{}` here). Detection reads a template's false-positive count: the
//! sum over its live fingerprints. The fork writes a fingerprint when the user
//! saves a template (DECISIONS D30): `tags` the name's detection tokens,
//! `keywords` those of all its text; a rename rewrites them, a deletion
//! deletes them with the template (soft, D12).

use ohmydate_domain::{
    ESTIMATOR_VERSION, Id, Instant, TaskTemplate, TemplateSource, TemplateStats, Version,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Map, Value};

use crate::agents::{step_from_json, step_to_json};
use crate::json::{self, Document};
use crate::{StoreError, row};

const TABLE: &str = "task_template";

const COLUMNS: &str = "id, name, steps, stats, source, confidence, version, created_at, updated_at";

fn stats_to_json(stats: &TemplateStats) -> Value {
    let mut map = Map::new();
    if let Some(count) = stats.sample_count {
        map.insert("sampleCount".into(), Value::from(count));
    }
    if let Some(ratio) = stats.mean_ratio {
        map.insert("meanRatio".into(), json::number(ratio));
    }
    if let Some(ratio) = stats.p90_ratio {
        map.insert("p90Ratio".into(), json::number(ratio));
    }
    if stats.learned {
        map.insert("source".into(), Value::from(ESTIMATOR_VERSION));
    }
    Value::Object(map)
}

fn stats_from_json(text: &str) -> Result<TemplateStats, StoreError> {
    let document = Document::parse(text, TABLE, "stats")?;
    let fields = document.object()?;
    fields.only(&["sampleCount", "meanRatio", "p90Ratio", "source"])?;
    let learned = match fields.get("source") {
        None => false,
        Some(Value::String(source)) if source == ESTIMATOR_VERSION => true,
        Some(_) => return Err(fields.corrupt()),
    };
    let ratio = |key: &str| -> Result<Option<f64>, StoreError> {
        match fields.get(key) {
            None => Ok(None),
            Some(value) => value
                .as_f64()
                .filter(|ratio| *ratio >= 0.0)
                .map(Some)
                .ok_or_else(|| fields.corrupt()),
        }
    };
    Ok(TemplateStats {
        sample_count: fields
            .optional_integer("sampleCount")?
            .map(|count| u32::try_from(count).map_err(|_| fields.corrupt()))
            .transpose()?,
        mean_ratio: ratio("meanRatio")?,
        p90_ratio: ratio("p90Ratio")?,
        learned,
    })
}

fn steps_to_text(template: &TaskTemplate) -> Result<String, StoreError> {
    json::to_text(
        &Value::Array(template.steps.iter().map(step_to_json).collect()),
        TABLE,
        "steps",
    )
}

fn steps_from_text(text: &str) -> Result<Vec<ohmydate_domain::DecompositionStep>, StoreError> {
    let document = Document::parse(text, TABLE, "steps")?;
    document
        .items()?
        .iter()
        .map(|value| step_from_json(&document.fields(value)?))
        .collect()
}

pub fn insert(connection: &Connection, template: &TaskTemplate) -> Result<(), StoreError> {
    connection.execute(
        &format!(
            "INSERT INTO task_template ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)"
        ),
        params![
            template.id.as_str(),
            &template.name,
            steps_to_text(template)?,
            json::to_text(&stats_to_json(&template.stats), TABLE, "stats")?,
            template.source.as_str(),
            template.confidence,
            template.version.get(),
            template.created_at.epoch_ms(),
            template.updated_at.epoch_ms(),
        ],
    )?;
    Ok(())
}

struct Raw {
    id: String,
    name: String,
    steps: String,
    stats: String,
    source: String,
    confidence: f64,
    version: i64,
    created_at: i64,
    updated_at: i64,
}

fn raw(row: &Row<'_>) -> rusqlite::Result<Raw> {
    Ok(Raw {
        id: row.get(0)?,
        name: row.get(1)?,
        steps: row.get(2)?,
        stats: row.get(3)?,
        source: row.get(4)?,
        confidence: row.get(5)?,
        version: row.get(6)?,
        created_at: row.get(7)?,
        updated_at: row.get(8)?,
    })
}

fn template(raw: Raw) -> Result<TaskTemplate, StoreError> {
    Ok(TaskTemplate {
        id: row::id(TABLE, "id", &raw.id)?,
        name: raw.name,
        steps: steps_from_text(&raw.steps)?,
        stats: stats_from_json(&raw.stats)?,
        source: TemplateSource::parse(&raw.source).ok_or(StoreError::Corrupt {
            table: TABLE,
            column: "source",
        })?,
        confidence: raw.confidence,
        version: row::version(TABLE, raw.version)?,
        created_at: row::instant(TABLE, "created_at", raw.created_at)?,
        updated_at: row::instant(TABLE, "updated_at", raw.updated_at)?,
    })
}

/// A live template by id.
pub fn get(connection: &Connection, id: &Id) -> Result<Option<TaskTemplate>, StoreError> {
    connection
        .query_row(
            &format!("SELECT {COLUMNS} FROM task_template WHERE id = ?1 AND deleted_at IS NULL"),
            [id.as_str()],
            raw,
        )
        .optional()?
        .map(template)
        .transpose()
}

/// Every live template by name, then id (code-point order).
pub fn list_live(connection: &Connection) -> Result<Vec<TaskTemplate>, StoreError> {
    let mut statement = connection.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM task_template WHERE deleted_at IS NULL ORDER BY name, id"
    ))?;
    let rows = statement.query_map([], raw)?;
    rows.map(|result| template(result?)).collect()
}

/// The ids of the live templates, in order.
pub fn live_ids(connection: &Connection) -> Result<Vec<Id>, StoreError> {
    let mut statement = connection
        .prepare_cached("SELECT id FROM task_template WHERE deleted_at IS NULL ORDER BY id")?;
    let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
    rows.map(|result| row::id(TABLE, "id", &result?)).collect()
}

/// Replaces a live template's statistics, at its next version.
pub fn set_stats(
    connection: &Connection,
    id: &Id,
    stats: &TemplateStats,
    now: Instant,
) -> Result<(), StoreError> {
    connection.execute(
        "UPDATE task_template SET stats = ?2, version = version + 1, updated_at = ?3
          WHERE id = ?1 AND deleted_at IS NULL",
        params![
            id.as_str(),
            json::to_text(&stats_to_json(stats), TABLE, "stats")?,
            now.epoch_ms()
        ],
    )?;
    Ok(())
}

/// Empties the learned statistics (`source` = `estimator@1`) of one
/// template, or of all with `None`; seeded and shipped statistics stay.
/// Returns how many templates changed.
pub fn clear_learned_stats(
    connection: &Connection,
    id: Option<&Id>,
    now: Instant,
) -> Result<usize, StoreError> {
    Ok(connection.execute(
        "UPDATE task_template SET stats = '{}', version = version + 1, updated_at = ?2
          WHERE (?1 IS NULL OR id = ?1) AND deleted_at IS NULL
            AND json_extract(stats, '$.source') = ?3",
        params![id.map(Id::as_str), now.epoch_ms(), ESTIMATOR_VERSION],
    )?)
}

/// Renames a live template at its next version. Returns how many rows
/// changed (0 when there is no such live template).
pub fn rename(
    connection: &Connection,
    id: &Id,
    name: &str,
    now: Instant,
) -> Result<usize, StoreError> {
    Ok(connection.execute(
        "UPDATE task_template SET name = ?2, version = version + 1, updated_at = ?3
          WHERE id = ?1 AND deleted_at IS NULL",
        params![id.as_str(), name, now.epoch_ms()],
    )?)
}

/// Deletes a live template (soft, at its next version) with its live
/// fingerprints. What refers to it stays: the sessions that confirmed it,
/// the steps of the tasks they made (`task_step.template_id`) and their
/// samples. Returns how many templates changed (0 or 1).
pub fn soft_delete(connection: &Connection, id: &Id, now: Instant) -> Result<usize, StoreError> {
    connection.execute(
        "UPDATE task_type_fingerprint
            SET deleted_at = ?2, version = version + 1, updated_at = ?2
          WHERE template_id = ?1 AND deleted_at IS NULL",
        params![id.as_str(), now.epoch_ms()],
    )?;
    Ok(connection.execute(
        "UPDATE task_template SET deleted_at = ?2, version = version + 1, updated_at = ?2
          WHERE id = ?1 AND deleted_at IS NULL",
        params![id.as_str(), now.epoch_ms()],
    )?)
}

/// What detection learned about one template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fingerprint {
    pub id: Id,
    pub template_id: Id,
    pub tags: Vec<String>,
    pub keywords: Vec<String>,
    pub false_positive_count: u32,
    pub version: Version,
    pub created_at: Instant,
    pub updated_at: Instant,
}

pub fn insert_fingerprint(
    connection: &Connection,
    fingerprint: &Fingerprint,
) -> Result<(), StoreError> {
    connection.execute(
        "INSERT INTO task_type_fingerprint \
           (id, template_id, tags, keywords, meta, false_positive_count, version, created_at, \
            updated_at) \
         VALUES (?1, ?2, ?3, ?4, '{}', ?5, ?6, ?7, ?8)",
        params![
            fingerprint.id.as_str(),
            fingerprint.template_id.as_str(),
            json::to_text(
                &json::strings(&fingerprint.tags),
                "task_type_fingerprint",
                "tags"
            )?,
            json::to_text(
                &json::strings(&fingerprint.keywords),
                "task_type_fingerprint",
                "keywords"
            )?,
            fingerprint.false_positive_count,
            fingerprint.version.get(),
            fingerprint.created_at.epoch_ms(),
            fingerprint.updated_at.epoch_ms(),
        ],
    )?;
    Ok(())
}

/// The live fingerprints of a template, oldest first.
pub fn fingerprints_of(
    connection: &Connection,
    template_id: &Id,
) -> Result<Vec<Fingerprint>, StoreError> {
    const FINGERPRINT: &str = "task_type_fingerprint";
    let mut statement = connection.prepare_cached(
        "SELECT id, template_id, tags, keywords, false_positive_count, version, created_at,
                updated_at
           FROM task_type_fingerprint
          WHERE template_id = ?1 AND deleted_at IS NULL
          ORDER BY created_at, id",
    )?;
    let rows = statement.query_map([template_id.as_str()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, i64>(4)?,
            row.get::<_, i64>(5)?,
            row.get::<_, i64>(6)?,
            row.get::<_, i64>(7)?,
        ))
    })?;
    let tokens = |text: &str, column: &'static str| -> Result<Vec<String>, StoreError> {
        let document = Document::parse(text, FINGERPRINT, column)?;
        document.strings_of(document.value())
    };
    rows.map(|result| {
        let (id, template, tags, keywords, count, version, created_at, updated_at) = result?;
        Ok(Fingerprint {
            id: row::id(FINGERPRINT, "id", &id)?,
            template_id: row::id(FINGERPRINT, "template_id", &template)?,
            tags: tokens(&tags, "tags")?,
            keywords: tokens(&keywords, "keywords")?,
            false_positive_count: u32::try_from(count).map_err(|_| StoreError::Corrupt {
                table: FINGERPRINT,
                column: "false_positive_count",
            })?,
            version: row::version(FINGERPRINT, version)?,
            created_at: row::instant(FINGERPRINT, "created_at", created_at)?,
            updated_at: row::instant(FINGERPRINT, "updated_at", updated_at)?,
        })
    })
    .collect()
}

/// Rewrites the tokens of a template's live fingerprints, each at its next
/// version; their rejection counts stay. Returns how many changed.
pub fn set_fingerprint_tokens(
    connection: &Connection,
    template_id: &Id,
    tags: &[String],
    keywords: &[String],
    now: Instant,
) -> Result<usize, StoreError> {
    Ok(connection.execute(
        "UPDATE task_type_fingerprint
            SET tags = ?2, keywords = ?3, version = version + 1, updated_at = ?4
          WHERE template_id = ?1 AND deleted_at IS NULL",
        params![
            template_id.as_str(),
            json::to_text(&json::strings(tags), "task_type_fingerprint", "tags")?,
            json::to_text(
                &json::strings(keywords),
                "task_type_fingerprint",
                "keywords"
            )?,
            now.epoch_ms(),
        ],
    )?)
}

/// The false-positive count of each template that has live fingerprints:
/// the sum over them, by template id.
pub fn false_positive_counts(connection: &Connection) -> Result<Vec<(Id, u64)>, StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT template_id, sum(false_positive_count)
           FROM task_type_fingerprint
          WHERE deleted_at IS NULL
          GROUP BY template_id
          ORDER BY template_id",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    rows.map(|result| {
        let (id, count) = result?;
        Ok((
            row::id("task_type_fingerprint", "template_id", &id)?,
            u64::try_from(count).map_err(|_| StoreError::Corrupt {
                table: "task_type_fingerprint",
                column: "false_positive_count",
            })?,
        ))
    })
    .collect()
}

/// Counts one more rejection on every live fingerprint of the template (the
/// reference's `incrementFalsePositive`): a template without fingerprints
/// changes nothing. Returns the number of fingerprints changed.
pub fn add_false_positive(
    connection: &Connection,
    template_id: &Id,
    now: Instant,
) -> Result<usize, StoreError> {
    Ok(connection.execute(
        "UPDATE task_type_fingerprint
            SET false_positive_count = false_positive_count + 1, version = version + 1,
                updated_at = ?2
          WHERE template_id = ?1 AND deleted_at IS NULL",
        params![template_id.as_str(), now.epoch_ms()],
    )?)
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::{DecompositionStep, StepEstimate, StepKind};

    use super::*;
    use crate::Store;

    fn id(suffix: u8) -> Id {
        Id::parse(&format!("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c{suffix:02x}")).unwrap()
    }

    fn at(epoch_ms: i64) -> Instant {
        Instant::from_epoch_ms(epoch_ms).unwrap()
    }

    fn execute(store: &Store, sql: &str, value: &str) -> Result<usize, StoreError> {
        store.write(|transaction| Ok(transaction.execute(sql, [value])?))
    }

    fn template(suffix: u8, name: &str) -> TaskTemplate {
        TaskTemplate {
            id: id(suffix),
            name: name.into(),
            steps: vec![DecompositionStep {
                key: "s1".into(),
                title: "자료 조사".into(),
                deliverable: "목록".into(),
                done_criteria: "10편".into(),
                kind: StepKind::Prep,
                estimate: StepEstimate {
                    p50_minutes: 30,
                    p90_minutes: 60,
                },
                depends_on: Vec::new(),
                splittable: false,
            }],
            stats: TemplateStats {
                sample_count: Some(4),
                mean_ratio: Some(1.25),
                p90_ratio: None,
                learned: false,
            },
            source: TemplateSource::System,
            confidence: 0.8,
            version: Version::INITIAL,
            created_at: at(1),
            updated_at: at(2),
        }
    }

    fn fingerprint(suffix: u8, template: u8, count: u32) -> Fingerprint {
        Fingerprint {
            id: id(suffix),
            template_id: id(template),
            tags: vec!["보고서".into()],
            keywords: vec!["기말".into(), "보고서".into()],
            false_positive_count: count,
            version: Version::INITIAL,
            created_at: at(1),
            updated_at: at(1),
        }
    }

    #[test]
    fn templates_round_trip_and_list_by_name_then_id() {
        let store = Store::open_in_memory().unwrap();
        let first = template(3, "기말 보고서");
        let second = TaskTemplate {
            stats: TemplateStats::default(),
            source: TemplateSource::User,
            ..template(1, "Quarterly report")
        };
        let same_name = template(2, "Quarterly report");
        store
            .write(|transaction| {
                insert(transaction, &first)?;
                insert(transaction, &second)?;
                insert(transaction, &same_name)
            })
            .unwrap();
        assert_eq!(
            store.read(|c| get(c, &first.id)).unwrap(),
            Some(first.clone())
        );
        assert_eq!(store.read(|c| get(c, &id(9))).unwrap(), None);
        let names: Vec<Id> = store
            .read(list_live)
            .unwrap()
            .into_iter()
            .map(|template| template.id)
            .collect();
        assert_eq!(names, [id(1), id(2), id(3)]);

        // A deleted template is gone from both.
        execute(
            &store,
            "UPDATE task_template SET deleted_at = 5 WHERE id = ?1",
            id(1).as_str(),
        )
        .unwrap();
        assert_eq!(store.read(|c| get(c, &id(1))).unwrap(), None);
        assert_eq!(store.read(list_live).unwrap().len(), 2);
    }

    #[test]
    fn false_positives_add_up_per_template_and_count_only_live_fingerprints() {
        let store = Store::open_in_memory().unwrap();
        store
            .write(|transaction| {
                insert(transaction, &template(1, "a"))?;
                insert(transaction, &template(2, "b"))?;
                insert(transaction, &template(3, "c"))?;
                insert_fingerprint(transaction, &fingerprint(0x11, 1, 1))?;
                insert_fingerprint(transaction, &fingerprint(0x12, 1, 2))?;
                insert_fingerprint(transaction, &fingerprint(0x21, 2, 0))
            })
            .unwrap();
        assert_eq!(
            store.read(false_positive_counts).unwrap(),
            [(id(1), 3), (id(2), 0)]
        );
        let changed = store
            .write(|transaction| add_false_positive(transaction, &id(1), at(9)))
            .unwrap();
        assert_eq!(changed, 2);
        // A template without fingerprints changes nothing.
        assert_eq!(
            store
                .write(|transaction| add_false_positive(transaction, &id(3), at(9)))
                .unwrap(),
            0
        );
        assert_eq!(
            store.read(false_positive_counts).unwrap(),
            [(id(1), 5), (id(2), 0)]
        );
        let (version, updated): (i64, i64) = store
            .read(|c| {
                c.query_row(
                    "SELECT version, updated_at FROM task_type_fingerprint WHERE id = ?1",
                    [id(0x11).as_str()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
            })
            .unwrap();
        assert_eq!((version, updated), (2, 9));
        execute(
            &store,
            "UPDATE task_type_fingerprint SET deleted_at = 9 WHERE id = ?1",
            id(0x12).as_str(),
        )
        .unwrap();
        assert_eq!(
            store.read(false_positive_counts).unwrap(),
            [(id(1), 2), (id(2), 0)]
        );
    }

    #[test]
    fn the_schema_and_the_reader_refuse_malformed_templates() {
        let store = Store::open_in_memory().unwrap();
        for bad in [
            template(1, ""),
            TaskTemplate {
                confidence: 1.5,
                ..template(2, "x")
            },
        ] {
            assert!(
                store
                    .write(|transaction| insert(transaction, &bad))
                    .is_err()
            );
        }
        assert!(
            store
                .write(|transaction| insert_fingerprint(transaction, &fingerprint(5, 7, 0)))
                .is_err(),
            "a fingerprint needs its template"
        );
        store
            .write(|transaction| insert(transaction, &template(3, "ok")))
            .unwrap();
        for (column, value) in [
            ("stats", r#"{"sampleCount":-1}"#),
            ("stats", r#"{"other":1}"#),
            ("stats", r#"{"source":"seed@1"}"#),
            ("stats", r#"{"source":1}"#),
            ("steps", r#"[{"key":"s1"}]"#),
            ("steps", "[]"),
            ("source", "system"),
        ] {
            execute(
                &store,
                &format!("UPDATE task_template SET {column} = ?1"),
                value,
            )
            .unwrap();
            let read = store.read(|c| get(c, &id(3)));
            if value == "[]" || value == "system" {
                assert!(read.is_ok(), "{column} {value}: {read:?}");
            } else {
                assert!(
                    matches!(read, Err(StoreError::Corrupt { table: TABLE, .. })),
                    "{column} {value}: {read:?}"
                );
            }
            execute(
                &store,
                "UPDATE task_template SET stats = ?1, steps = '[]', source = 'system'",
                "{}",
            )
            .unwrap();
        }
    }

    #[test]
    fn renaming_and_deleting_move_versions_and_take_the_fingerprints_along() {
        let store = Store::open_in_memory().unwrap();
        store
            .write(|transaction| {
                insert(transaction, &template(1, "old"))?;
                insert(transaction, &template(2, "other"))?;
                insert_fingerprint(transaction, &fingerprint(0x11, 1, 2))?;
                insert_fingerprint(transaction, &fingerprint(0x21, 2, 0))
            })
            .unwrap();
        assert_eq!(store.write(|t| rename(t, &id(1), "new", at(5))).unwrap(), 1);
        let renamed = store.read(|c| get(c, &id(1))).unwrap().unwrap();
        assert_eq!(
            (
                renamed.name.as_str(),
                renamed.version.get(),
                renamed.updated_at
            ),
            ("new", 2, at(5))
        );
        let tags = vec!["new".to_owned()];
        let keywords = vec!["new".to_owned(), "자료".to_owned()];
        assert_eq!(
            store
                .write(|t| set_fingerprint_tokens(t, &id(1), &tags, &keywords, at(5)))
                .unwrap(),
            1
        );
        let prints = store.read(|c| fingerprints_of(c, &id(1))).unwrap();
        assert_eq!(prints.len(), 1);
        assert_eq!(
            (
                &prints[0].tags,
                &prints[0].keywords,
                prints[0].false_positive_count,
                prints[0].version.get(),
                prints[0].updated_at
            ),
            (&tags, &keywords, 2, 2, at(5)),
            "the rejections stay"
        );

        assert_eq!(store.write(|t| soft_delete(t, &id(1), at(6))).unwrap(), 1);
        assert_eq!(store.read(|c| get(c, &id(1))).unwrap(), None);
        assert!(
            store
                .read(|c| fingerprints_of(c, &id(1)))
                .unwrap()
                .is_empty()
        );
        assert_eq!(store.read(false_positive_counts).unwrap(), [(id(2), 0)]);
        // A deleted template changes no more.
        assert_eq!(store.write(|t| soft_delete(t, &id(1), at(7))).unwrap(), 0);
        assert_eq!(store.write(|t| rename(t, &id(1), "x", at(7))).unwrap(), 0);
        assert_eq!(
            store
                .write(|t| set_fingerprint_tokens(t, &id(1), &tags, &keywords, at(7)))
                .unwrap(),
            0
        );
        let (version, deleted): (i64, Option<i64>) = store
            .read(|c| -> Result<(i64, Option<i64>), StoreError> {
                Ok(c.query_row(
                    "SELECT version, deleted_at FROM task_template WHERE id = ?1",
                    [id(1).as_str()],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?)
            })
            .unwrap();
        assert_eq!((version, deleted), (3, Some(6)));
        let other = store.read(|c| get(c, &id(2))).unwrap().unwrap();
        assert_eq!((other.name.as_str(), other.version.get()), ("other", 1));
        assert_eq!(store.read(|c| fingerprints_of(c, &id(2))).unwrap().len(), 1);
    }

    #[test]
    fn learned_statistics_carry_their_source_and_only_they_are_cleared() {
        let store = Store::open_in_memory().unwrap();
        let seeded = template(1, "seeded");
        let learning = template(2, "learning");
        for template in [&seeded, &learning] {
            store
                .write(|transaction| insert(transaction, template))
                .unwrap();
        }
        assert_eq!(store.read(live_ids).unwrap(), [id(1), id(2)]);
        let learned = TemplateStats {
            sample_count: Some(3),
            mean_ratio: Some(1.122_462_048_309_373),
            p90_ratio: Some(1.4),
            learned: true,
        };
        store
            .write(|transaction| set_stats(transaction, &id(2), &learned, at(9)))
            .unwrap();
        let stored = store.read(|c| get(c, &id(2))).unwrap().unwrap();
        assert_eq!(
            (stored.stats, stored.version.get(), stored.updated_at),
            (learned, 2, at(9))
        );
        let text: String = store
            .read(|c| -> Result<String, StoreError> {
                Ok(c.query_row(
                    "SELECT json_extract(stats, '$.source') FROM task_template WHERE id = ?1",
                    [id(2).as_str()],
                    |row| row.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(text, ESTIMATOR_VERSION);

        // Clearing one template leaves the others; seeded statistics stay.
        assert_eq!(
            store
                .write(|transaction| clear_learned_stats(transaction, Some(&id(1)), at(10)))
                .unwrap(),
            0
        );
        assert_eq!(
            store
                .write(|transaction| clear_learned_stats(transaction, None, at(10)))
                .unwrap(),
            1
        );
        assert_eq!(
            store.read(|c| get(c, &id(2))).unwrap().unwrap().stats,
            TemplateStats::default()
        );
        assert_eq!(
            store.read(|c| get(c, &id(1))).unwrap().unwrap().stats,
            seeded.stats
        );
        execute(
            &store,
            "UPDATE task_template SET deleted_at = 11 WHERE id = ?1",
            id(1).as_str(),
        )
        .unwrap();
        assert_eq!(store.read(live_ids).unwrap(), [id(2)]);
    }
}
