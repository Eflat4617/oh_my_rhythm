//! Notes, their links and the record of which notes AI runs received
//! (SERVER-SPEC §8.3; port of `services/api/src/adapters/pg-note-store.ts`).
//!
//! Search is Rhythm's notice search (DECISIONS D26), not the reference's
//! PostgreSQL prefix query: terms of three or more characters go through the
//! trigram FTS5 index `context_document_fts`, shorter ones through `LIKE`,
//! and every term must match the title or the body.

use std::collections::BTreeMap;

use ohmydate_domain::{
    ContextDocument, DocumentLink, Id, Instant, LinkTarget, LinkTargetKind, NoteSensitivity,
    NoteSource, Version,
};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};

use crate::agents::AgentRunStatus;
use crate::json::{self, Document};
use crate::{StoreError, row};

const NOTE: &str = "context_document";
const LINK: &str = "document_link";
const USAGE: &str = "note_ai_usage";

const COLUMNS: &str = "d.id, d.title, d.body_md, d.sensitivity, d.llm_allowed, d.source, \
                       d.source_task_id, d.version, d.created_at, d.updated_at, d.deleted_at";

/// Weights of `bm25` for the title and the body: a title hit counts more.
const BM25_WEIGHTS: &str = "10.0, 1.0";

/// Terms of at least this many characters use the trigram index; shorter
/// ones cannot (a trigram needs three) and use `LIKE`.
pub const FTS_MIN_TERM_CHARS: usize = 3;

fn corrupt(table: &'static str, column: &'static str) -> StoreError {
    StoreError::Corrupt { table, column }
}

type RawNote = (
    String,
    String,
    String,
    String,
    bool,
    String,
    Option<String>,
    i64,
    i64,
    i64,
    Option<i64>,
);

fn raw_note(row: &Row<'_>) -> rusqlite::Result<RawNote> {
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
    ))
}

/// A row without its links.
fn note(raw: RawNote) -> Result<ContextDocument, StoreError> {
    let (
        id,
        title,
        body_md,
        sensitivity,
        llm_allowed,
        source,
        source_task_id,
        version,
        created_at,
        updated_at,
        deleted_at,
    ) = raw;
    Ok(ContextDocument {
        id: row::id(NOTE, "id", &id)?,
        title,
        body_md,
        sensitivity: NoteSensitivity::parse(&sensitivity)
            .ok_or_else(|| corrupt(NOTE, "sensitivity"))?,
        llm_allowed,
        source: NoteSource::parse(&source).ok_or_else(|| corrupt(NOTE, "source"))?,
        source_task_id: source_task_id
            .map(|text| row::id(NOTE, "source_task_id", &text))
            .transpose()?,
        links: Vec::new(),
        version: row::version(NOTE, version)?,
        created_at: row::instant(NOTE, "created_at", created_at)?,
        updated_at: row::instant(NOTE, "updated_at", updated_at)?,
        deleted_at: row::optional_instant(NOTE, "deleted_at", deleted_at)?,
    })
}

/// Writes a new note and its links (`note.links`).
pub fn insert(connection: &Connection, note: &ContextDocument) -> Result<(), StoreError> {
    connection.execute(
        "INSERT INTO context_document (id, title, body_md, sensitivity, llm_allowed, source, \
                                       source_task_id, version, created_at, updated_at, \
                                       deleted_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            note.id.as_str(),
            &note.title,
            &note.body_md,
            note.sensitivity.as_str(),
            note.llm_allowed,
            note.source.as_str(),
            note.source_task_id.as_ref().map(Id::as_str),
            note.version.get(),
            note.created_at.epoch_ms(),
            note.updated_at.epoch_ms(),
            note.deleted_at.map(Instant::epoch_ms),
        ],
    )?;
    for link in &note.links {
        insert_link(connection, link)?;
    }
    Ok(())
}

/// Writes the changeable columns of a stored note: title, body, sensitivity,
/// AI consent, version, modification and deletion time. Links are written by
/// their own functions; `source`, `source_task_id` and `created_at` never
/// change.
pub fn update(connection: &Connection, note: &ContextDocument) -> Result<(), StoreError> {
    let changed = connection.execute(
        "UPDATE context_document \
            SET title = ?2, body_md = ?3, sensitivity = ?4, llm_allowed = ?5, version = ?6, \
                updated_at = ?7, deleted_at = ?8 \
          WHERE id = ?1",
        params![
            note.id.as_str(),
            &note.title,
            &note.body_md,
            note.sensitivity.as_str(),
            note.llm_allowed,
            note.version.get(),
            note.updated_at.epoch_ms(),
            note.deleted_at.map(Instant::epoch_ms),
        ],
    )?;
    if changed != 1 {
        return Err(corrupt(NOTE, "id"));
    }
    Ok(())
}

/// A note by id with its live links, including a soft-deleted note
/// (`deleted_at` is set on it).
pub fn get(connection: &Connection, id: &Id) -> Result<Option<ContextDocument>, StoreError> {
    let found = connection
        .query_row(
            &format!("SELECT {COLUMNS} FROM context_document d WHERE d.id = ?1"),
            [id.as_str()],
            raw_note,
        )
        .optional()?
        .map(note)
        .transpose()?;
    match found {
        Some(found) => Ok(with_links(connection, vec![found])?.pop()),
        None => Ok(None),
    }
}

/// The live note that promoted `task_id`'s description, if any.
pub fn live_promoted(connection: &Connection, task_id: &Id) -> Result<Option<Id>, StoreError> {
    connection
        .query_row(
            "SELECT id FROM context_document \
              WHERE source = 'task_description' AND source_task_id = ?1 AND deleted_at IS NULL",
            [task_id.as_str()],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .map(|text| row::id(NOTE, "id", &text))
        .transpose()
}

/// What a listing asks for. `terms` are search terms the caller already
/// normalised; an empty slice lists without searching.
#[derive(Debug, Clone, Copy)]
pub struct NoteSearch<'a> {
    pub terms: &'a [String],
    /// Only notes with a live link to this target.
    pub target: Option<&'a LinkTarget>,
    pub offset: u32,
    pub limit: u32,
}

/// Live notes that match every term, with their links.
///
/// Order: more terms found in the title first (Rhythm's notice search), then
/// `bm25` over the indexed terms with the title weighted when there is one,
/// then the most recently changed, then the larger id.
pub fn search(
    connection: &Connection,
    query: &NoteSearch<'_>,
) -> Result<Vec<ContextDocument>, StoreError> {
    let mut sql = format!("SELECT {COLUMNS} FROM context_document d");
    let mut values: Vec<Value> = Vec::new();
    let expression = fts_expression(query.terms);
    if let Some(expression) = &expression {
        sql.push_str(&format!(
            " JOIN (SELECT rowid AS fts_id, bm25(context_document_fts, {BM25_WEIGHTS}) AS fts_rank \
                      FROM context_document_fts WHERE context_document_fts MATCH ?) f \
                ON f.fts_id = d.rowid"
        ));
        values.push(Value::Text(expression.clone()));
    }
    sql.push_str(" WHERE d.deleted_at IS NULL");
    if let Some(target) = query.target {
        sql.push_str(
            " AND EXISTS (SELECT 1 FROM document_link l \
                           WHERE l.document_id = d.id AND l.deleted_at IS NULL \
                             AND l.target_kind = ? AND l.target_id = ?)",
        );
        values.push(Value::Text(target.kind.as_str().to_owned()));
        values.push(Value::Text(target.id.as_str().to_owned()));
    }
    for term in query.terms.iter().filter(|term| !is_indexed(term)) {
        sql.push_str(" AND (d.title LIKE ? ESCAPE '\\' OR d.body_md LIKE ? ESCAPE '\\')");
        values.push(Value::Text(like_pattern(term)));
        values.push(Value::Text(like_pattern(term)));
    }
    sql.push_str(" ORDER BY ");
    if !query.terms.is_empty() {
        let hits: Vec<&str> = query
            .terms
            .iter()
            .map(|term| {
                values.push(Value::Text(like_pattern(term)));
                "(d.title LIKE ? ESCAPE '\\')"
            })
            .collect();
        sql.push_str(&format!("{} DESC, ", hits.join(" + ")));
    }
    if expression.is_some() {
        sql.push_str("f.fts_rank, ");
    }
    sql.push_str("d.updated_at DESC, d.id DESC LIMIT ? OFFSET ?");
    values.push(Value::Integer(i64::from(query.limit)));
    values.push(Value::Integer(i64::from(query.offset)));

    let mut statement = connection.prepare(&sql)?;
    let rows = statement.query_map(params_from_iter(values.iter()), raw_note)?;
    let notes = rows
        .map(|result| note(result?))
        .collect::<Result<Vec<_>, _>>()?;
    with_links(connection, notes)
}

/// True when `term` is long enough for the trigram index.
#[must_use]
pub fn is_indexed(term: &str) -> bool {
    term.chars().count() >= FTS_MIN_TERM_CHARS
}

/// The FTS5 query of the indexed terms: each a quoted phrase (a substring
/// for the trigram tokenizer), all required.
fn fts_expression(terms: &[String]) -> Option<String> {
    let phrases: Vec<String> = terms
        .iter()
        .filter(|term| is_indexed(term))
        .map(|term| format!("\"{}\"", term.replace('"', "\"\"")))
        .collect();
    (!phrases.is_empty()).then(|| phrases.join(" AND "))
}

fn like_pattern(term: &str) -> String {
    format!(
        "%{}%",
        term.replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_")
    )
}

/// Live notes with `llm_allowed` and a live link to one of `targets`, most
/// recently changed first (then the smaller id), at most `limit` (the
/// reference's `linkedForContext`, for the AI context of a later task).
pub fn linked_for_context(
    connection: &Connection,
    targets: &[LinkTarget],
    limit: u32,
) -> Result<Vec<ContextDocument>, StoreError> {
    if targets.is_empty() || limit == 0 {
        return Ok(Vec::new());
    }
    let wanted = json::to_text(
        &serde_json::Value::Array(
            targets
                .iter()
                .map(|target| {
                    serde_json::Value::String(format!("{}:{}", target.kind.as_str(), target.id))
                })
                .collect(),
        ),
        LINK,
        "target_id",
    )?;
    let mut statement = connection.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM context_document d \
          WHERE d.deleted_at IS NULL AND d.llm_allowed = 1 \
            AND EXISTS (SELECT 1 FROM document_link l \
                         WHERE l.document_id = d.id AND l.deleted_at IS NULL \
                           AND l.target_kind || ':' || l.target_id \
                               IN (SELECT value FROM json_each(?1))) \
          ORDER BY d.updated_at DESC, d.id ASC \
          LIMIT ?2"
    ))?;
    let rows = statement.query_map(params![wanted, limit], raw_note)?;
    let notes = rows
        .map(|result| note(result?))
        .collect::<Result<Vec<_>, _>>()?;
    with_links(connection, notes)
}

type RawLink = (String, String, String, String, i64);

const LINK_COLUMNS: &str = "id, document_id, target_kind, target_id, created_at";

fn raw_link(row: &Row<'_>) -> rusqlite::Result<RawLink> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
    ))
}

fn link(raw: RawLink) -> Result<DocumentLink, StoreError> {
    let (id, document_id, kind, target_id, created_at) = raw;
    Ok(DocumentLink {
        id: row::id(LINK, "id", &id)?,
        document_id: row::id(LINK, "document_id", &document_id)?,
        target: LinkTarget {
            kind: LinkTargetKind::parse(&kind).ok_or_else(|| corrupt(LINK, "target_kind"))?,
            id: row::id(LINK, "target_id", &target_id)?,
        },
        created_at: row::instant(LINK, "created_at", created_at)?,
    })
}

/// `notes` with their live links, oldest link first (`created_at`, `id`).
fn with_links(
    connection: &Connection,
    mut notes: Vec<ContextDocument>,
) -> Result<Vec<ContextDocument>, StoreError> {
    if notes.is_empty() {
        return Ok(notes);
    }
    let ids = json::to_text(
        &serde_json::Value::Array(
            notes
                .iter()
                .map(|note| serde_json::Value::String(note.id.as_str().to_owned()))
                .collect(),
        ),
        LINK,
        "document_id",
    )?;
    let mut statement = connection.prepare_cached(&format!(
        "SELECT {LINK_COLUMNS} FROM document_link \
          WHERE deleted_at IS NULL AND document_id IN (SELECT value FROM json_each(?1)) \
          ORDER BY created_at, id"
    ))?;
    let mut by_note: BTreeMap<Id, Vec<DocumentLink>> = BTreeMap::new();
    for result in statement.query_map([ids], raw_link)? {
        let found = link(result?)?;
        by_note
            .entry(found.document_id.clone())
            .or_default()
            .push(found);
    }
    for note in &mut notes {
        note.links = by_note.remove(&note.id).unwrap_or_default();
    }
    Ok(notes)
}

/// Writes a new live link.
pub fn insert_link(connection: &Connection, link: &DocumentLink) -> Result<(), StoreError> {
    connection.execute(
        "INSERT INTO document_link (id, document_id, target_kind, target_id, created_at, \
                                    updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
        (
            link.id.as_str(),
            link.document_id.as_str(),
            link.target.kind.as_str(),
            link.target.id.as_str(),
            link.created_at.epoch_ms(),
        ),
    )?;
    Ok(())
}

/// How many live links a note has.
pub fn live_link_count(connection: &Connection, document_id: &Id) -> Result<usize, StoreError> {
    let count: i64 = connection.query_row(
        "SELECT count(*) FROM document_link WHERE document_id = ?1 AND deleted_at IS NULL",
        [document_id.as_str()],
        |row| row.get(0),
    )?;
    usize::try_from(count).map_err(|_| corrupt(LINK, "id"))
}

/// The note's live link to `target`, if any.
pub fn live_link_to(
    connection: &Connection,
    document_id: &Id,
    target: &LinkTarget,
) -> Result<Option<DocumentLink>, StoreError> {
    connection
        .query_row(
            &format!(
                "SELECT {LINK_COLUMNS} FROM document_link \
                  WHERE document_id = ?1 AND target_kind = ?2 AND target_id = ?3 \
                    AND deleted_at IS NULL"
            ),
            (
                document_id.as_str(),
                target.kind.as_str(),
                target.id.as_str(),
            ),
            raw_link,
        )
        .optional()?
        .map(link)
        .transpose()
}

/// The note's live link `link_id`, if any.
pub fn live_link(
    connection: &Connection,
    document_id: &Id,
    link_id: &Id,
) -> Result<Option<DocumentLink>, StoreError> {
    connection
        .query_row(
            &format!(
                "SELECT {LINK_COLUMNS} FROM document_link \
                  WHERE id = ?1 AND document_id = ?2 AND deleted_at IS NULL"
            ),
            (link_id.as_str(), document_id.as_str()),
            raw_link,
        )
        .optional()?
        .map(link)
        .transpose()
}

/// Soft-deletes a live link (DECISIONS D12): its version goes up and it no
/// longer counts, so the same target can be linked again.
pub fn remove_link(connection: &Connection, link_id: &Id, now: Instant) -> Result<(), StoreError> {
    let changed = connection.execute(
        "UPDATE document_link SET deleted_at = ?2, updated_at = ?2, version = version + 1 \
          WHERE id = ?1 AND deleted_at IS NULL",
        (link_id.as_str(), now.epoch_ms()),
    )?;
    if changed != 1 {
        return Err(corrupt(LINK, "id"));
    }
    Ok(())
}

/// One note an AI run received: what was sent, by hashes and size only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteAiUsageRecord {
    pub id: Id,
    pub document_id: Id,
    pub agent_run_id: Id,
    /// The run's purpose, e.g. `decomposition` (`[a-z_]{1,64}`).
    pub purpose: String,
    /// The note's version when it was sent.
    pub document_version: Version,
    /// SHA-256 of the body sent, 64 lower-case hex digits.
    pub body_hash: String,
    /// One 16-hex-digit hash per section sent, 1 to 64.
    pub section_hashes: Vec<String>,
    pub sent_bytes: u32,
    pub created_at: Instant,
}

/// A usage record as a note's usage list shows it, with its run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteAiUsage {
    pub record: NoteAiUsageRecord,
    pub prompt_id_version: String,
    pub status: AgentRunStatus,
    pub provider: String,
    pub model: String,
    /// The note's version now.
    pub current_version: Version,
}

/// Writes one usage record. The run must exist; one record per run and note.
pub fn insert_usage(connection: &Connection, usage: &NoteAiUsageRecord) -> Result<(), StoreError> {
    let hashes = json::to_text(
        &json::strings(&usage.section_hashes),
        USAGE,
        "section_hashes",
    )?;
    connection.execute(
        "INSERT INTO note_ai_usage (id, document_id, agent_run_id, purpose, document_version, \
                                    body_hash, section_hashes, sent_bytes, created_at, \
                                    updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
        params![
            usage.id.as_str(),
            usage.document_id.as_str(),
            usage.agent_run_id.as_str(),
            &usage.purpose,
            usage.document_version.get(),
            &usage.body_hash,
            hashes,
            usage.sent_bytes,
            usage.created_at.epoch_ms(),
        ],
    )?;
    Ok(())
}

type RawUsage = (
    (
        String,
        String,
        String,
        String,
        i64,
        String,
        String,
        u32,
        i64,
    ),
    (String, String, String, String, i64),
);

/// A note's live usage records, newest first (`created_at`, then `id`,
/// descending), `limit` of them after skipping `offset`.
pub fn list_usage(
    connection: &Connection,
    document_id: &Id,
    offset: u32,
    limit: u32,
) -> Result<Vec<NoteAiUsage>, StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT u.id, u.document_id, u.agent_run_id, u.purpose, u.document_version, \
                u.body_hash, u.section_hashes, u.sent_bytes, u.created_at, \
                r.prompt_id_version, r.status, r.provider, r.model, d.version \
           FROM note_ai_usage u \
           JOIN agent_run r ON r.id = u.agent_run_id \
           JOIN context_document d ON d.id = u.document_id \
          WHERE u.document_id = ?1 AND u.deleted_at IS NULL \
          ORDER BY u.created_at DESC, u.id DESC \
          LIMIT ?2 OFFSET ?3",
    )?;
    let rows = statement.query_map((document_id.as_str(), limit, offset), |row| {
        Ok((
            (
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
                row.get(8)?,
            ),
            (
                row.get(9)?,
                row.get(10)?,
                row.get(11)?,
                row.get(12)?,
                row.get(13)?,
            ),
        ))
    })?;
    rows.map(|result| usage(result?)).collect()
}

fn usage(raw: RawUsage) -> Result<NoteAiUsage, StoreError> {
    let (
        (id, document_id, agent_run_id, purpose, document_version, body_hash, hashes, sent, at),
        (prompt_id_version, status, provider, model, current_version),
    ) = raw;
    let hashes = Document::parse(&hashes, USAGE, "section_hashes")?;
    let section_hashes = hashes
        .items()?
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| hashes.corrupt())
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(NoteAiUsage {
        record: NoteAiUsageRecord {
            id: row::id(USAGE, "id", &id)?,
            document_id: row::id(USAGE, "document_id", &document_id)?,
            agent_run_id: row::id(USAGE, "agent_run_id", &agent_run_id)?,
            purpose,
            document_version: row::version(USAGE, document_version)?,
            body_hash,
            section_hashes,
            sent_bytes: sent,
            created_at: row::instant(USAGE, "created_at", at)?,
        },
        prompt_id_version,
        status: AgentRunStatus::parse(&status).ok_or_else(|| corrupt("agent_run", "status"))?,
        provider,
        model,
        current_version: row::version(NOTE, current_version)?,
    })
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::Version;

    use super::*;
    use crate::agents::{self, AgentRun};
    use crate::tests::TempDir;
    use crate::{Store, StoreError};

    const PROJECT: &str = "0193a8f2-6c1e-7b41-9a2e-00000000aa01";
    const TASK: &str = "0193a8f2-6c1e-7b41-9a2e-00000000aa02";
    const OTHER_TASK: &str = "0193a8f2-6c1e-7b41-9a2e-00000000aa03";

    fn id(n: u32) -> Id {
        Id::parse(&format!("0193a8f2-6c1e-7b41-9a2e-{n:012x}")).unwrap()
    }

    fn at(ms: i64) -> Instant {
        Instant::from_epoch_ms(ms).unwrap()
    }

    fn sample(n: u32, title: &str, body: &str, updated_ms: i64) -> ContextDocument {
        ContextDocument {
            id: id(n),
            title: title.into(),
            body_md: body.into(),
            sensitivity: NoteSensitivity::P2,
            llm_allowed: false,
            source: NoteSource::Manual,
            source_task_id: None,
            links: Vec::new(),
            version: Version::INITIAL,
            created_at: at(1),
            updated_at: at(updated_ms),
            deleted_at: None,
        }
    }

    fn link_of(
        n: u32,
        note: &ContextDocument,
        kind: LinkTargetKind,
        target: &str,
        ms: i64,
    ) -> DocumentLink {
        DocumentLink {
            id: id(n),
            document_id: note.id.clone(),
            target: LinkTarget {
                kind,
                id: Id::parse(target).unwrap(),
            },
            created_at: at(ms),
        }
    }

    /// An in-memory store with one project and two tasks.
    fn store() -> Store {
        let store = Store::open_in_memory().unwrap();
        store
            .write(|transaction| {
                transaction.execute_batch(&format!(
                    "INSERT INTO project (id, title, kind, created_at, updated_at) \
                     VALUES ('{PROJECT}', 'Inbox', 'inbox', 1, 1); \
                     INSERT INTO task (id, project_id, title, created_at, updated_at) \
                     VALUES ('{TASK}', '{PROJECT}', 'Read', 1, 1), \
                            ('{OTHER_TASK}', '{PROJECT}', 'Write', 1, 1);"
                ))?;
                Ok::<_, StoreError>(())
            })
            .unwrap();
        store
    }

    fn put(store: &Store, note: &ContextDocument) {
        store
            .write(|transaction| insert(transaction, note))
            .unwrap();
    }

    fn found(store: &Store, terms: &[&str]) -> Vec<String> {
        let terms: Vec<String> = terms.iter().map(|term| (*term).to_owned()).collect();
        store
            .read(|connection| {
                search(
                    connection,
                    &NoteSearch {
                        terms: &terms,
                        target: None,
                        offset: 0,
                        limit: 100,
                    },
                )
            })
            .unwrap()
            .into_iter()
            .map(|note| note.title)
            .collect()
    }

    /// FTS5's own check that the index matches its rows, and SQLite's.
    fn integrity(store: &Store) {
        let check: String = store
            .read(|connection| {
                connection.execute(
                    "INSERT INTO context_document_fts (context_document_fts) \
                     VALUES ('integrity-check')",
                    [],
                )?;
                connection.query_row("PRAGMA integrity_check", [], |row| row.get(0))
            })
            .unwrap();
        assert_eq!(check, "ok");
    }

    fn execute(store: &Store, sql: &str) -> Result<(), StoreError> {
        store.write(|transaction| {
            transaction.execute_batch(sql)?;
            Ok(())
        })
    }

    #[test]
    fn a_note_round_trips_with_its_live_links_oldest_first() {
        let store = store();
        let mut note = sample(1, "논문 메모", "# Heading\n\n본문", 5);
        note.sensitivity = NoteSensitivity::P1;
        note.llm_allowed = true;
        // Inserted out of order: read back by (created_at, id).
        note.links = vec![
            link_of(11, &note, LinkTargetKind::Task, TASK, 3),
            link_of(10, &note, LinkTargetKind::Project, PROJECT, 2),
        ];
        put(&store, &note);
        let read = store.read(|c| get(c, &note.id)).unwrap().unwrap();
        assert_eq!(
            read,
            ContextDocument {
                links: vec![note.links[1].clone(), note.links[0].clone()],
                ..note.clone()
            }
        );
        assert_eq!(store.read(|c| get(c, &id(99))).unwrap(), None);
        assert_eq!(store.read(|c| live_link_count(c, &note.id)).unwrap(), 2);

        let task = note.links[0].target.clone();
        assert_eq!(
            store.read(|c| live_link_to(c, &note.id, &task)).unwrap(),
            Some(note.links[0].clone())
        );
        store
            .write(|transaction| remove_link(transaction, &id(11), at(9)))
            .unwrap();
        // Gone from every read, but the row stays as a tombstone.
        let after = store.read(|c| get(c, &note.id)).unwrap().unwrap();
        assert_eq!(after.links, vec![note.links[1].clone()]);
        assert_eq!(store.read(|c| live_link_count(c, &note.id)).unwrap(), 1);
        assert_eq!(
            store.read(|c| live_link_to(c, &note.id, &task)).unwrap(),
            None
        );
        assert_eq!(
            store.read(|c| live_link(c, &note.id, &id(11))).unwrap(),
            None
        );
        let tombstone: (i64, i64, i64) = store
            .read(|c| {
                c.query_row(
                    "SELECT deleted_at, updated_at, version FROM document_link WHERE id = ?1",
                    [id(11).as_str()],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
            })
            .unwrap();
        assert_eq!(tombstone, (9, 9, 2));
        // Removing it again finds no live link.
        let again = store.write(|transaction| remove_link(transaction, &id(11), at(10)));
        assert!(
            matches!(
                again,
                Err(StoreError::Corrupt {
                    table: "document_link",
                    ..
                })
            ),
            "{again:?}"
        );
        // The same target can be linked again: the unique index covers live links.
        let relinked = link_of(12, &note, LinkTargetKind::Task, TASK, 11);
        store
            .write(|transaction| insert_link(transaction, &relinked))
            .unwrap();
        assert_eq!(
            store.read(|c| live_link(c, &note.id, &id(12))).unwrap(),
            Some(relinked)
        );
        // A link of another note is not this note's.
        assert_eq!(
            store.read(|c| live_link(c, &id(98), &id(12))).unwrap(),
            None
        );
    }

    #[test]
    fn an_update_writes_the_changeable_columns_and_keeps_the_index_in_step() {
        let store = store();
        let note = sample(1, "장보기", "우유와 빵", 5);
        put(&store, &note);
        assert_eq!(found(&store, &["우유와"]), ["장보기"]);

        let changed = ContextDocument {
            title: "회의록".into(),
            body_md: "다음 주 발표 준비".into(),
            sensitivity: NoteSensitivity::P1,
            llm_allowed: true,
            version: Version::new(2).unwrap(),
            updated_at: at(8),
            // Ignored: they never change.
            source: NoteSource::TaskDescription,
            created_at: at(7),
            ..note.clone()
        };
        store
            .write(|transaction| update(transaction, &changed))
            .unwrap();
        assert_eq!(
            store.read(|c| get(c, &note.id)).unwrap().unwrap(),
            ContextDocument {
                source: NoteSource::Manual,
                created_at: note.created_at,
                ..changed.clone()
            }
        );
        assert!(found(&store, &["우유와"]).is_empty());
        assert!(found(&store, &["장보기"]).is_empty());
        assert_eq!(found(&store, &["발표 준"]), ["회의록"]);
        assert_eq!(found(&store, &["회의록"]), ["회의록"]);
        integrity(&store);

        let missing = store.write(|transaction| update(transaction, &sample(2, "x", "", 1)));
        assert!(
            matches!(
                missing,
                Err(StoreError::Corrupt {
                    table: "context_document",
                    column: "id"
                })
            ),
            "{missing:?}"
        );

        // A soft-deleted note stays indexed (so the index matches its table)
        // but is never found.
        let deleted = ContextDocument {
            deleted_at: Some(at(9)),
            version: Version::new(3).unwrap(),
            ..changed
        };
        store
            .write(|transaction| update(transaction, &deleted))
            .unwrap();
        assert!(found(&store, &["회의록"]).is_empty());
        assert_eq!(
            store
                .read(|c| get(c, &note.id))
                .unwrap()
                .unwrap()
                .deleted_at,
            Some(at(9))
        );
        integrity(&store);
    }

    #[test]
    fn the_schema_refuses_what_the_rules_refuse() {
        let store = store();
        let note = |columns: &str| {
            format!(
                "INSERT INTO context_document (id, title, body_md, sensitivity, llm_allowed, source, \
                                               source_task_id, created_at, updated_at, deleted_at) \
                 VALUES ({columns})"
            )
        };
        let ok =
            "'0193a8f2-6c1e-7b41-9a2e-000000000001', 'n', '', 'P2', 0, 'manual', NULL, 5, 5, NULL";
        let long_title = format!(
            "'0193a8f2-6c1e-7b41-9a2e-000000000001', '{}', '', 'P2', 0, 'manual', NULL, 5, 5, NULL",
            "가".repeat(201)
        );
        let manual_with_task = format!(
            "'0193a8f2-6c1e-7b41-9a2e-000000000001', 'n', '', 'P2', 0, 'manual', '{TASK}', 5, 5, NULL"
        );
        for bad in [
            "'0193a8f2-6c1e-7b41-9a2e-000000000001', '', '', 'P2', 0, 'manual', NULL, 5, 5, NULL",
            "'0193a8f2-6c1e-7b41-9a2e-000000000001', '   ', '', 'P2', 0, 'manual', NULL, 5, 5, NULL",
            long_title.as_str(),
            "'0193a8f2-6c1e-7b41-9a2e-000000000001', 'n', '', 'P3', 0, 'manual', NULL, 5, 5, NULL",
            "'0193a8f2-6c1e-7b41-9a2e-000000000001', 'n', '', 'P2', 2, 'manual', NULL, 5, 5, NULL",
            "'0193a8f2-6c1e-7b41-9a2e-000000000001', 'n', '', 'P2', 0, 'google', NULL, 5, 5, NULL",
            "'0193a8f2-6c1e-7b41-9a2e-000000000001', 'n', '', 'P2', 0, 'task_description', NULL, 5, 5, NULL",
            manual_with_task.as_str(),
            "'0193a8f2-6c1e-7b41-9a2e-000000000001', 'n', '', 'P2', 0, 'task_description', '0193a8f2-6c1e-7b41-9a2e-0000000000ff', 5, 5, NULL",
            "'0193a8f2-6c1e-7b41-9a2e-000000000001', 'n', '', 'P2', 0, 'manual', NULL, 5, 5, 4",
        ] {
            assert!(execute(&store, &note(bad)).is_err(), "{bad}");
        }
        // 262,144 bytes fit; one more byte does not.
        let fits = format!(
            "'0193a8f2-6c1e-7b41-9a2e-000000000002', 'n', '{}', 'P2', 0, 'manual', NULL, 5, 5, NULL",
            "a".repeat(262_144)
        );
        execute(&store, &note(&fits)).unwrap();
        let over = format!(
            "'0193a8f2-6c1e-7b41-9a2e-000000000003', 'n', '{}가', 'P2', 0, 'manual', NULL, 5, 5, NULL",
            "a".repeat(262_142)
        );
        assert!(execute(&store, &note(&over)).is_err());
        execute(&store, &note(ok)).unwrap();

        // One live promoted note per task; a deleted one does not count.
        let promoted = |n: u32, deleted: &str| {
            note(&format!(
                "'{}', 'p', 'b', 'P2', 0, 'task_description', '{TASK}', 5, 5, {deleted}",
                id(n)
            ))
        };
        execute(&store, &promoted(10, "NULL")).unwrap();
        assert!(execute(&store, &promoted(11, "NULL")).is_err());
        execute(&store, &promoted(12, "6")).unwrap();
        assert_eq!(
            store
                .read(|c| live_promoted(c, &Id::parse(TASK).unwrap()))
                .unwrap(),
            Some(id(10))
        );
        assert_eq!(
            store
                .read(|c| live_promoted(c, &Id::parse(OTHER_TASK).unwrap()))
                .unwrap(),
            None
        );

        let link = |n: u32, kind: &str, target: &str| {
            format!(
                "INSERT INTO document_link (id, document_id, target_kind, target_id, created_at, updated_at) \
                 VALUES ('{}', '0193a8f2-6c1e-7b41-9a2e-000000000001', '{kind}', '{target}', 5, 5)",
                id(n)
            )
        };
        execute(&store, &link(20, "task", TASK)).unwrap();
        assert!(
            execute(&store, &link(21, "task", TASK)).is_err(),
            "a second live link to one target"
        );
        assert!(execute(&store, &link(22, "document", TASK)).is_err());
        assert!(execute(&store, &link(23, "task", "short")).is_err());
        assert!(
            execute(
                &store,
                &link(24, "task", TASK).replace(
                    "'0193a8f2-6c1e-7b41-9a2e-000000000001'",
                    &format!("'{}'", id(77))
                )
            )
            .is_err(),
            "a link of a missing note"
        );

        store
            .write(|transaction| {
                agents::insert_run(transaction, &AgentRun::manual_decomposition(id(30), at(5)))
            })
            .unwrap();
        let usage = |n: u32, purpose: &str, hash: &str, sections: &str| {
            format!(
                "INSERT INTO note_ai_usage (id, document_id, agent_run_id, purpose, document_version, \
                                            body_hash, section_hashes, sent_bytes, created_at, updated_at) \
                 VALUES ('{}', '0193a8f2-6c1e-7b41-9a2e-000000000001', '{}', '{purpose}', 1, '{hash}', \
                         '{sections}', 10, 5, 5)",
                id(n),
                id(30)
            )
        };
        let hash = "0123456789abcdef".repeat(4);
        let one = "[\"0123456789abcdef\"]";
        execute(&store, &usage(40, "decomposition", &hash, one)).unwrap();
        assert!(
            execute(&store, &usage(41, "decomposition", &hash, one)).is_err(),
            "one per run and note"
        );
        // Each refused row below would otherwise be the first for its run.
        store
            .write(|t| agents::insert_run(t, &AgentRun::manual_decomposition(id(31), at(5))))
            .unwrap();
        let upper = hash.to_uppercase();
        let many = format!("[{}]", vec!["\"0123456789abcdef\""; 65].join(","));
        for (purpose, body_hash, sections) in [
            ("Decomposition", hash.as_str(), one),
            ("", hash.as_str(), one),
            ("a-b", hash.as_str(), one),
            ("decomposition", upper.as_str(), one),
            ("decomposition", &hash[1..], one),
            ("decomposition", hash.as_str(), "[]"),
            ("decomposition", hash.as_str(), "{}"),
            ("decomposition", hash.as_str(), "not json"),
            ("decomposition", hash.as_str(), many.as_str()),
        ] {
            let sql = usage(42, purpose, body_hash, sections)
                .replace(&format!("'{}'", id(30)), &format!("'{}'", id(31)));
            assert!(
                execute(&store, &sql).is_err(),
                "{purpose} {body_hash} {sections}"
            );
        }
        let fine = usage(
            42,
            "decomposition",
            &hash,
            many.replace(",\"0123456789abcdef\"]", "]").as_str(),
        )
        .replace(&format!("'{}'", id(30)), &format!("'{}'", id(31)));
        execute(&store, &fine).unwrap();
    }

    #[test]
    fn search_takes_terms_literally() {
        let store = store();
        put(&store, &sample(1, "할인 10%", "50_000원", 5));
        put(&store, &sample(2, "할인 100", "50a000원", 6));
        put(&store, &sample(3, "say \"hi\" now", "", 7));
        // LIKE wildcards in a short term match only themselves.
        assert_eq!(found(&store, &["0%"]), ["할인 10%"]);
        assert_eq!(found(&store, &["0_"]), ["할인 10%"]);
        // A quote inside an indexed term stays inside its phrase.
        assert_eq!(found(&store, &["\"hi\""]), ["say \"hi\" now"]);
        assert_eq!(found(&store, &["0_000"]), ["할인 10%"]);
        assert!(found(&store, &["\\"]).is_empty());
    }

    #[test]
    fn the_index_follows_its_rows_through_vacuum_and_vacuum_into() {
        let directory = TempDir::new("notes-vacuum");
        let path = directory.file("data.db");
        let store = Store::open(&path).unwrap();
        for (n, title) in [
            (1, "첫째 메모"),
            (2, "둘째 메모"),
            (3, "셋째 메모"),
            (4, "넷째 메모"),
        ] {
            put(
                &store,
                &sample(n, title, &format!("{title}의 본문"), i64::from(n)),
            );
        }
        // Hard-deleting rows leaves gaps in the implicit rowids, the case where
        // a VACUUM could renumber them.
        execute(
            &store,
            &format!(
                "DELETE FROM context_document WHERE id IN ('{}', '{}')",
                id(1),
                id(2)
            ),
        )
        .unwrap();
        store
            .read(|connection| connection.execute_batch("VACUUM"))
            .unwrap();
        integrity(&store);
        assert_eq!(found(&store, &["셋째"]), ["셋째 메모"]);
        assert_eq!(found(&store, &["넷째 메"]), ["넷째 메모"]);
        assert!(found(&store, &["첫째"]).is_empty());

        let copy_path = directory.file("copy.db");
        store.backup_to(&copy_path).unwrap();
        let copy = Store::open(&copy_path).unwrap();
        integrity(&copy);
        assert_eq!(found(&copy, &["셋째 메모의"]), ["셋째 메모"]);
        assert_eq!(found(&copy, &["메모"]), ["넷째 메모", "셋째 메모"]);
    }

    #[test]
    fn ai_context_takes_live_consenting_notes_linked_to_a_target() {
        let store = store();
        let task = LinkTarget {
            kind: LinkTargetKind::Task,
            id: Id::parse(TASK).unwrap(),
        };
        let project = LinkTarget {
            kind: LinkTargetKind::Project,
            id: Id::parse(PROJECT).unwrap(),
        };
        let consenting = |n: u32, updated: i64, target: &LinkTarget| {
            let mut note = sample(n, &format!("note {n}"), "body", updated);
            note.llm_allowed = true;
            note.links = vec![DocumentLink {
                id: id(100 + n),
                document_id: note.id.clone(),
                target: target.clone(),
                created_at: at(1),
            }];
            note
        };
        put(&store, &consenting(1, 10, &task));
        put(&store, &consenting(2, 30, &project));
        put(&store, &consenting(3, 30, &task));
        let mut without_consent = consenting(4, 40, &task);
        without_consent.llm_allowed = false;
        put(&store, &without_consent);
        let mut deleted = consenting(5, 50, &task);
        deleted.deleted_at = Some(at(50));
        put(&store, &deleted);
        put(&store, &consenting(6, 60, &task));
        store
            .write(|transaction| remove_link(transaction, &id(106), at(61)))
            .unwrap();
        put(&store, &sample(7, "unlinked", "", 70));

        let titles = |targets: &[LinkTarget], limit: u32| -> Vec<String> {
            store
                .read(|c| linked_for_context(c, targets, limit))
                .unwrap()
                .into_iter()
                .map(|note| note.title)
                .collect()
        };
        // Newest change first; equal times by the smaller id.
        assert_eq!(
            titles(&[task.clone(), project.clone()], 10),
            ["note 2", "note 3", "note 1"]
        );
        assert_eq!(
            titles(std::slice::from_ref(&task), 10),
            ["note 3", "note 1"]
        );
        assert_eq!(titles(&[task.clone(), project.clone()], 1), ["note 2"]);
        assert!(titles(&[], 10).is_empty());
        assert!(titles(&[task], 0).is_empty());
        let goal = LinkTarget {
            kind: LinkTargetKind::Goal,
            id: Id::parse(TASK).unwrap(),
        };
        assert!(
            titles(&[goal], 10).is_empty(),
            "the kind is part of the target"
        );
        // The notes come with their live links.
        let notes = store
            .read(|c| linked_for_context(c, &[project], 1))
            .unwrap();
        assert_eq!(notes[0].links.len(), 1);
    }

    #[test]
    fn usage_records_list_newest_first_with_their_run() {
        let store = store();
        let note = sample(1, "근거", "본문", 5);
        put(&store, &note);
        let mut run = AgentRun::manual_decomposition(id(30), at(5));
        run.status = agents::AgentRunStatus::Cancelled;
        run.purpose = "decomposition".into();
        run.prompt_id_version = "decomposition@v4".into();
        run.provider = "api.deepseek.com".into();
        run.model = "deepseek-chat".into();
        store.write(|t| agents::insert_run(t, &run)).unwrap();
        store
            .write(|t| agents::insert_run(t, &AgentRun::manual_decomposition(id(31), at(5))))
            .unwrap();
        let record = |n: u32, run: u32, created: i64| NoteAiUsageRecord {
            id: id(n),
            document_id: note.id.clone(),
            agent_run_id: id(run),
            purpose: "decomposition".into(),
            document_version: Version::INITIAL,
            body_hash: "ab".repeat(32),
            section_hashes: vec!["0123456789abcdef".into(), "fedcba9876543210".into()],
            sent_bytes: 120,
            created_at: at(created),
        };
        store
            .write(|t| insert_usage(t, &record(40, 30, 6)))
            .unwrap();
        store
            .write(|t| insert_usage(t, &record(41, 31, 7)))
            .unwrap();
        let duplicate = store.write(|t| insert_usage(t, &record(42, 31, 8)));
        assert!(
            matches!(duplicate, Err(StoreError::Sqlite(_))),
            "{duplicate:?}"
        );
        let missing_run = store.write(|t| insert_usage(t, &record(43, 99, 8)));
        assert!(
            matches!(missing_run, Err(StoreError::Sqlite(_))),
            "{missing_run:?}"
        );

        let listed = store.read(|c| list_usage(c, &note.id, 0, 10)).unwrap();
        assert_eq!(
            listed
                .iter()
                .map(|usage| usage.record.id.clone())
                .collect::<Vec<_>>(),
            [id(41), id(40)]
        );
        assert_eq!(
            listed[1],
            NoteAiUsage {
                record: record(40, 30, 6),
                prompt_id_version: "decomposition@v4".into(),
                status: agents::AgentRunStatus::Cancelled,
                provider: "api.deepseek.com".into(),
                model: "deepseek-chat".into(),
                current_version: Version::INITIAL,
            }
        );
        assert_eq!(
            store
                .read(|c| list_usage(c, &note.id, 1, 10))
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            store.read(|c| list_usage(c, &note.id, 0, 1)).unwrap()[0]
                .record
                .id,
            id(41)
        );
        assert!(
            store
                .read(|c| list_usage(c, &id(2), 0, 10))
                .unwrap()
                .is_empty()
        );
    }
}
