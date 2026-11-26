//! Course notices (PHASE8-PLAN §2.2, DECISIONS D84; docs/SYNC.md "Course
//! notices"): the 사이버캠퍼스 notices a server's core fetched, for the
//! account's devices, whose logins moved to the server and who fetch none
//! themselves. A record is one notice of the `cybercampus` source, keyed by
//! its natural key `(source_id, external_id)`: its title, course, author,
//! posting day, the sanitized reading body ([`MAX_HTML_BYTES`]), the files
//! the core downloaded (name, kind, type, size, SHA-256), whose bytes a device
//! gets from `GET /v1/files/<sha256>`, never in the record, and the class the
//! server's shared embedding gave the notice's current text (`classification`,
//! null until it has one: the notice never waits for it; K4, `headless/
//! classify.rs`).
//!
//! Only a server's core makes them: a profile paired with [`CORE_ORIGIN`].
//! A device's own notices never leave it (D52 for every board and for a
//! device that fetches 사이버캠퍼스 itself), so a device sends nothing new.
//! A device keeps what it receives parked (`device_sync_parked`) and reads it
//! back as it came (I6), and writes the notice into its own archive
//! ([`arrive`]): sanitized again, as its 사이버캠퍼스 notice, with the files
//! the server holds named by their hashes. The core parks too a record it
//! has no notice for (a profile lost and joined again), until its next fetch
//! stores the notice.
use std::collections::BTreeSet;

use rhythm_device_sync::{Body, RecordKey, State};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};

use super::local::{mark, park, waiting, waiting_keys};
use super::{shape, KeyOf, Kind, RecordError, Watch};
use crate::archive::cybercampus::SOURCE_ID;
use crate::device_sync::CORE_ORIGIN;

mod arrive;
pub(crate) use arrive::is_sha256;

const RECORD: &str = "course_notice";
/// The largest sanitized body a record carries; a longer one travels as its
/// text alone.
pub(crate) const MAX_HTML_BYTES: usize = 512 * 1024;
/// The longest text a record carries.
pub(crate) const MAX_TEXT_BYTES: usize = 256 * 1024;

/// The columns of a notice a record carries, as `documents` holds them.
const DOCUMENT: [&str; 9] = [
    "source_id",
    "external_id",
    "title",
    "author",
    "category",
    "published_at",
    "body_html",
    "body_text",
    "content_hash",
];
const FILE: [&str; 8] = [
    "document_id",
    "url",
    "filename",
    "kind",
    "status",
    "mime",
    "bytes",
    "sha256",
];
/// The columns of a notice's class a record carries, in its
/// `classification` field.
const CLASSIFICATION: [&str; 7] = [
    "document_id",
    "model_sha256",
    "config_hash",
    "category",
    "score",
    "margin",
    "low_confidence",
];

/// This profile is a server's core: paired with the core's own origin. The
/// triggers' filters spell the origin out (`tests::the_filters_name_the_cores_origin`).
fn on_core(connection: &Connection) -> Result<bool, RecordError> {
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM device_sync_config WHERE id=1 AND origin=?1)",
        [CORE_ORIGIN],
        |row| row.get(0),
    )?)
}

/// The record type.
pub(super) struct CourseNotice;

/// A text cut to at most `limit` bytes at a character's end.
fn cut(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn key_of(source: &str, external: &str) -> Result<RecordKey, RecordError> {
    Ok(RecordKey::new([source, external])?)
}

/// The record of the notice `document` as this core holds it.
fn body(connection: &Connection, document: i64) -> Result<Body, RecordError> {
    let (fields, hash): (Map<String, Value>, String) = connection.query_row(
        "SELECT source_id,external_id,title,author,category,published_at,body_html,body_text,
                content_hash
         FROM documents WHERE id=?1",
        [document],
        |row| {
            let text = |index: usize| -> rusqlite::Result<Value> {
                Ok(row
                    .get::<_, Option<String>>(index)?
                    .map_or(Value::Null, Value::String))
            };
            let mut fields = Map::new();
            for (index, column) in DOCUMENT.iter().enumerate().take(6) {
                fields.insert((*column).to_owned(), text(index)?);
            }
            let html: String = row.get(6)?;
            let body_text: String = row.get(7)?;
            fields.insert(
                "body_html".into(),
                if html.len() <= MAX_HTML_BYTES {
                    Value::String(html)
                } else {
                    Value::Null
                },
            );
            fields.insert(
                "body_text".into(),
                Value::String(cut(&body_text, MAX_TEXT_BYTES).to_owned()),
            );
            Ok((fields, row.get(8)?))
        },
    )?;
    let mut fields = fields;
    fields.insert("content_hash".into(), Value::String(hash));
    // The files of the notice's current revision the core has: a device
    // asks for their bytes by hash.
    let mut statement = connection.prepare_cached(
        "SELECT url,filename,kind,mime,bytes,sha256 FROM resources
         WHERE document_id=?1 AND status='downloaded' AND sha256 IS NOT NULL
           AND revision_id=(SELECT MAX(id) FROM document_revisions WHERE document_id=?1)
         ORDER BY url",
    )?;
    let files: Vec<Value> = statement
        .query_map([document], |row| {
            Ok(json!({
                "url": row.get::<_, String>(0)?,
                "name": row.get::<_, String>(1)?,
                "kind": row.get::<_, String>(2)?,
                "mime": row.get::<_, Option<String>>(3)?,
                "bytes": row.get::<_, Option<i64>>(4)?,
                "sha256": row.get::<_, String>(5)?,
            }))
        })?
        .collect::<Result<_, _>>()?;
    // One value: a JSON column's text, whose insides never merge.
    fields.insert(
        "files".into(),
        Value::String(
            serde_json::to_string(&files).map_err(|error| shape(RECORD, error.to_string()))?,
        ),
    );
    fields.insert(
        "classification".into(),
        classification(connection, document)?,
    );
    Ok(Body::new(&fields)?)
}

/// The class of the notice's current revision under this build's contract
/// (`rhythm_embed::config_hash`), as one JSON text whose insides never
/// merge; null while the notice has none (not yet classified, no model on
/// the server, or its text changed since). The core keeps one model's class
/// per revision and contract (`Store::server_save_classification`).
fn classification(connection: &Connection, document: i64) -> Result<Value, RecordError> {
    let class = connection
        .prepare_cached(
            "SELECT model_sha256,config_hash,category,score,margin,low_confidence
             FROM notice_classifications
             WHERE document_id=?1 AND config_hash=?2
               AND revision_id=(SELECT MAX(id) FROM document_revisions WHERE document_id=?1)
             ORDER BY model_sha256 LIMIT 1",
        )?
        .query_row(
            params![document, crate::intelligence::classification::config_hash()],
            |row| {
                Ok(json!({
                    "model_sha256": row.get::<_, String>(0)?,
                    "config_hash": row.get::<_, String>(1)?,
                    "category": row.get::<_, String>(2)?,
                    "score": row.get::<_, f64>(3)?,
                    "margin": row.get::<_, f64>(4)?,
                    "low_confidence": row.get::<_, bool>(5)?,
                }))
            },
        )
        .optional()?;
    class.map_or(Ok(Value::Null), |class| {
        serde_json::to_string(&class)
            .map(Value::String)
            .map_err(|error| shape(RECORD, error.to_string()))
    })
}

/// The core's notice of a key.
fn document(connection: &Connection, key: &RecordKey) -> Result<Option<i64>, RecordError> {
    let parts = key.parts();
    let [source, external] = parts.as_slice() else {
        return Err(shape(RECORD, format!("key {key} is not a notice's")));
    };
    if source != SOURCE_ID {
        return Err(shape(RECORD, format!("{source} is not 사이버캠퍼스")));
    }
    Ok(connection
        .query_row(
            "SELECT id FROM documents WHERE source_id=?1 AND external_id=?2",
            params![source, external],
            |row| row.get(0),
        )
        .optional()?)
}

impl Kind for CourseNotice {
    fn name(&self) -> &'static str {
        RECORD
    }

    fn watches(&self) -> Vec<Watch> {
        vec![
            Watch {
                table: "documents",
                columns: &DOCUMENT,
                key: KeyOf::Columns(&["source_id", "external_id"]),
                filter: Some(concat!(
                    r#"ROW."source_id"='cybercampus' AND "#,
                    "EXISTS(SELECT 1 FROM device_sync_config WHERE id=1 AND origin='https://core.rhythm.invalid')"
                )),
                also: &[],
            },
            Watch {
                table: "resources",
                columns: &FILE,
                key: KeyOf::Notice("document_id"),
                filter: Some(concat!(
                    r#"EXISTS(SELECT 1 FROM documents d WHERE d.id=ROW."document_id" AND d.source_id='cybercampus') AND "#,
                    "EXISTS(SELECT 1 FROM device_sync_config WHERE id=1 AND origin='https://core.rhythm.invalid')"
                )),
                also: &[],
            },
            Watch {
                table: "notice_classifications",
                columns: &CLASSIFICATION,
                key: KeyOf::Notice("document_id"),
                filter: Some(concat!(
                    r#"EXISTS(SELECT 1 FROM documents d WHERE d.id=ROW."document_id" AND d.source_id='cybercampus') AND "#,
                    "EXISTS(SELECT 1 FROM device_sync_config WHERE id=1 AND origin='https://core.rhythm.invalid')"
                )),
                also: &[],
            },
        ]
    }

    fn read_all(&self, connection: &Connection) -> Result<Vec<(RecordKey, Body)>, RecordError> {
        let mut records = Vec::new();
        let mut held = BTreeSet::new();
        if on_core(connection)? {
            let mut statement = connection.prepare(
                "SELECT id,source_id,external_id FROM documents WHERE source_id=?1
                 ORDER BY external_id",
            )?;
            let notices: Vec<(i64, String, String)> = statement
                .query_map([SOURCE_ID], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                })?
                .collect::<Result<_, _>>()?;
            for (id, source, external) in notices {
                let key = key_of(&source, &external)?;
                held.insert(key.as_str().to_owned());
                records.push((key, body(connection, id)?));
            }
        }
        for text in waiting_keys(connection, RECORD)? {
            if held.contains(&text) {
                continue;
            }
            let key = RecordKey::parse(&text)?;
            if let Some(body) = waiting(connection, RECORD, &key)? {
                records.push((key, body));
            }
        }
        records.sort_by(|left, right| left.0.as_str().cmp(right.0.as_str()));
        Ok(records)
    }

    fn read(&self, connection: &Connection, key: &RecordKey) -> Result<Option<Body>, RecordError> {
        if on_core(connection)? {
            if let Some(id) = document(connection, key)? {
                return Ok(Some(body(connection, id)?));
            }
        }
        waiting(connection, RECORD, key)
    }

    /// The core's notices are its own fetch's: a state other than what it
    /// holds leaves the notice as it is and marks it, so the next push
    /// carries the core's. A device parks the record as it came and writes a
    /// live one's notice into its archive; a deletion leaves the archived
    /// notice, as a notice eClass removed stays in a device's own archive.
    fn write(
        &self,
        connection: &Connection,
        key: &RecordKey,
        state: &State,
    ) -> Result<(), RecordError> {
        if on_core(connection)? {
            if let Some(id) = document(connection, key)? {
                if state.body() != Some(&body(connection, id)?) {
                    mark(connection, RECORD, key)?;
                }
                return Ok(());
            }
        }
        park(connection, RECORD, key, state)?;
        match state {
            State::Live(body) if !on_core(connection)? => arrive::arrive(connection, key, body),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::model::ArticleInput;
    use crate::device_sync::records::rhythm_tests::{clear, dirty, key, live, read, write};
    use crate::device_sync::records::tests::{projection, with_connection};
    use crate::storage::device_sync::SyncState;
    use crate::storage::intelligence::ClassificationWrite;
    use crate::storage::{temp_store, Store};

    pub(super) fn notice(external_id: &str, title: &str) -> ArticleInput {
        ArticleInput {
            external_id: external_id.into(),
            canonical_url: "https://eclass.sogang.ac.kr/ilos/main/main_form.acl".into(),
            title: title.into(),
            author: Some("김교수".into()),
            category: Some("자료구조".into()),
            published_at: "2026-09-01".into(),
            modified_at: Some("list:0".into()),
            original: "<html></html>".into(),
            unsupported_body: false,
            body_html: format!("<p>{title}</p>"),
            body_text: title.into(),
            resources: vec![],
            etag: None,
            last_modified: None,
        }
    }

    /// A profile with the catalog and sync on, paired with `origin`.
    pub(super) fn profile(origin: &str) -> (tempfile::TempDir, Store) {
        let (directory, store) = temp_store();
        store.catalog(&crate::archive::definitions()).unwrap();
        assert!(store
            .device_sync_pair(
                origin,
                "0190d5c2-0000-7000-8000-0000000005ac",
                "0190d5c4-0000-7000-8000-00000000e70c",
                "기기",
            )
            .unwrap());
        store.device_sync_set_state(SyncState::On).unwrap();
        (directory, store)
    }

    fn notices(store: &Store) -> Vec<(String, Body)> {
        projection(store)
            .into_iter()
            .filter(|((kind, _), _)| kind == RECORD)
            .map(|((_, key), body)| (key, body))
            .collect()
    }

    /// Pairing mode is as it was: a device's own 사이버캠퍼스 notices make
    /// no record and mark nothing, nor do the classes its local model gives
    /// them.
    #[test]
    fn a_devices_own_course_notices_never_leave_it() {
        let (_directory, store) = profile("https://sync.example");
        clear(&store);
        let (document, _) = store
            .upsert_article(SOURCE_ID, &notice("A2026-9000001", "첫 수업 안내"), false)
            .unwrap();
        let revision = with_connection(&store, |connection| {
            connection
                .query_row(
                    "SELECT MAX(id) FROM document_revisions WHERE document_id=?1",
                    [document],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap()
        });
        let model = "1".repeat(64);
        store
            .ai_save_classification(&ClassificationWrite {
                document_id: document,
                revision_id: revision,
                model_sha256: &model,
                config_hash: crate::intelligence::classification::config_hash(),
                category: "수업",
                score: 0.8,
                margin: 0.1,
                low_confidence: false,
            })
            .unwrap();
        assert!(notices(&store).is_empty());
        assert!(
            !dirty(&store).iter().any(|(kind, _)| kind == RECORD),
            "{:?}",
            dirty(&store)
        );
    }

    /// On a server's core a notice is a record, marked when it changes; the
    /// record another device receives is parked there and reads back the
    /// same; the core keeps its own notice when another state comes.
    #[test]
    fn a_cores_notices_are_records_that_a_device_parks() {
        let (_core_directory, core) = profile(CORE_ORIGIN);
        clear(&core);
        core.upsert_article(SOURCE_ID, &notice("A2026-9000001", "첫 수업 안내"), false)
            .unwrap();
        let record = key(&[SOURCE_ID, "A2026-9000001"]);
        assert!(dirty(&core).contains(&(RECORD.to_owned(), record.as_str().to_owned())));
        let held = notices(&core);
        assert_eq!(held.len(), 1);
        let fields = held[0].1.fields();
        assert_eq!(fields["title"], "첫 수업 안내");
        assert_eq!(fields["category"], "자료구조");
        assert_eq!(fields["body_html"], "<p>첫 수업 안내</p>");
        assert_eq!(fields["files"], "[]");
        assert_eq!(fields["classification"], Value::Null, "no class yet");
        // A public board's notice on the core is no record either.
        clear(&core);
        let board = core
            .sources()
            .unwrap()
            .into_iter()
            .find(|source| source.definition.id != SOURCE_ID)
            .unwrap()
            .definition
            .id;
        core.upsert_article(&board, &notice("public-1", "장학 공지"), false)
            .unwrap();
        assert!(!dirty(&core).iter().any(|(kind, _)| kind == RECORD));

        let (_device_directory, device) = profile("https://sync.example");
        let state = State::Live(held[0].1.clone());
        write(&device, RECORD, &record, state.clone()).unwrap();
        assert_eq!(read(&device, RECORD, &record), Some(held[0].1.clone()));
        assert_eq!(notices(&device), held);
        // Parked as it came, and archived as the device's own notice.
        assert!(device
            .document_id(SOURCE_ID, "A2026-9000001")
            .unwrap()
            .is_some());

        clear(&core);
        write(
            &core,
            RECORD,
            &record,
            live(serde_json::json!({"title": "다른 제목"})),
        )
        .unwrap();
        assert_eq!(notices(&core), held, "the core's notice stays");
        assert!(dirty(&core).contains(&(RECORD.to_owned(), record.as_str().to_owned())));
        with_connection(&core, |connection| {
            assert!(on_core(connection).unwrap());
        });
    }

    #[test]
    fn the_filters_name_the_cores_origin() {
        for watch in CourseNotice.watches() {
            assert!(
                watch
                    .filter
                    .is_some_and(|filter| filter.contains(&format!("origin='{CORE_ORIGIN}'"))),
                "{}",
                watch.table
            );
        }
    }

    #[test]
    fn a_long_text_is_cut_at_a_characters_end() {
        assert_eq!(cut("가나다", 4), "가");
        assert_eq!(cut("가나다", 9), "가나다");
        assert_eq!(cut("abc", 2), "ab");
    }
}

#[cfg(test)]
mod arrive_tests;
