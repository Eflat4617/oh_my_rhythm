//! Note use-cases (SERVER-SPEC §8.2; port of
//! `services/api/src/application/notes/notes-service.ts`).
//!
//! Every operation runs in the caller's transaction, so a check and the write
//! it guards cannot be separated. A link target is checked against this
//! file's goals, projects and tasks; a missing one is 404, as in the
//! reference (there is one owner per file, so "someone else's" cannot occur).
//!
//! Search follows Rhythm's notice search (DECISIONS D26), not the reference's
//! PostgreSQL prefix query: see [`search_terms`] and
//! [`ohmydate_store::notes::search`].

use ohmydate_domain::{
    ContextDocument, DocumentLink, DomainError, Id, LinkTarget, LinkTargetKind, MAX_LINKS_PER_NOTE,
    MAX_NOTE_BODY_LENGTH, NoteSensitivity, NoteSource, Version, code_point_len,
    ensure_note_content, is_blank_js, promoted_note_title, truncate_code_points,
};
use ohmydate_store::notes::{self, NoteAiUsage, NoteSearch};
use ohmydate_store::{goals, projects, tasks};
use unicode_normalization::UnicodeNormalization;

use crate::cursor::{self, Page, PageQuery};
use crate::{AppError, Unit};

/// Page size of a listing without `limit`.
pub const DEFAULT_NOTE_PAGE_LIMIT: u32 = 20;
/// Largest page; a larger `limit` is cut to it (the reference clamps).
pub const MAX_NOTE_PAGE_LIMIT: u32 = 100;
/// Search terms a query keeps; later ones are dropped.
pub const MAX_SEARCH_TERMS: usize = 8;
/// Code points a search term keeps; the rest is cut.
pub const MAX_SEARCH_TERM_LENGTH: usize = 64;
/// Length of a search query in code points (the contract's `q`, 1–200).
pub const MAX_QUERY_LENGTH: usize = 200;

/// The search terms of a query (`noteSearchTerms`): NFKC, lower case, split
/// at every character that is not a letter or a digit, each term cut to 64
/// code points, duplicates dropped, the first eight kept. A term is letters
/// and digits only, so it can never be FTS5 or `LIKE` syntax.
///
/// "Letter or digit" is Rust's `char::is_alphanumeric` (Unicode
/// `Alphabetic` or `Numeric`), which is the reference's `\p{L}` and `\p{N}`
/// plus the combining marks some scripts write vowels with
/// (`Other_Alphabetic`); Korean and English split the same.
#[must_use]
pub fn search_terms(query: &str) -> Vec<String> {
    let normalized = query.nfkc().collect::<String>().to_lowercase();
    let mut terms: Vec<String> = Vec::new();
    for token in normalized.split(|character: char| !character.is_alphanumeric()) {
        if token.is_empty() {
            continue;
        }
        let term = truncate_code_points(token, MAX_SEARCH_TERM_LENGTH).to_owned();
        if !terms.contains(&term) {
            terms.push(term);
        }
        if terms.len() == MAX_SEARCH_TERMS {
            break;
        }
    }
    terms
}

/// A note listing (`listDocuments`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NoteListQuery {
    /// Words to find in the title or the body; every term must match.
    pub q: Option<String>,
    /// With `target_id`: only notes linked to that goal, project or task.
    pub target_kind: Option<LinkTargetKind>,
    pub target_id: Option<Id>,
    /// An offset cursor from the previous page.
    pub cursor: Option<String>,
    /// 1 to 100; outside that it is cut to the nearest (default 20).
    pub limit: Option<u32>,
}

/// Live notes, newest change first; with `q`, the matches in relevance order
/// (more terms in the title first, then `bm25` with the title weighted, then
/// the newest change, then the larger id).
///
/// Checked in the reference's order: the target pair (422 `/targetId`), the
/// cursor (422 `/cursor`), then the query (422 `/q`, the contract's 1–200
/// characters). A query without a letter or a digit matches nothing.
///
/// # Errors
///
/// [`DomainError::ValidationFailed`] as above; storage failures.
pub fn list(unit: &Unit<'_>, query: &NoteListQuery) -> Result<Page<ContextDocument>, AppError> {
    let target = match (query.target_kind, &query.target_id) {
        (Some(kind), Some(id)) => Some(LinkTarget {
            kind,
            id: id.clone(),
        }),
        (None, None) => None,
        _ => {
            return Err(DomainError::invalid(
                "/targetId",
                "targetKind and targetId must be given together",
            )
            .into());
        }
    };
    let (offset, limit) = page_of(query.cursor.as_deref(), query.limit)?;
    let terms = match &query.q {
        Some(q) => {
            let length = code_point_len(q);
            if length == 0 || length > MAX_QUERY_LENGTH {
                return Err(DomainError::invalid(
                    "/q",
                    &format!("q must be 1 to {MAX_QUERY_LENGTH} characters"),
                )
                .into());
            }
            let terms = search_terms(q);
            // A query with no searchable term matches nothing, not everything.
            if terms.is_empty() {
                return Ok(Page {
                    items: Vec::new(),
                    next_cursor: None,
                });
            }
            terms
        }
        None => Vec::new(),
    };
    let rows = notes::search(
        unit.connection,
        &NoteSearch {
            terms: &terms,
            target: target.as_ref(),
            offset,
            limit: limit + 1,
        },
    )?;
    Ok(offset_page(rows, offset, limit))
}

fn page_of(cursor: Option<&str>, limit: Option<u32>) -> Result<(u32, u32), DomainError> {
    let offset = cursor.map(cursor::decode_offset).transpose()?.unwrap_or(0);
    let limit = limit.map_or(DEFAULT_NOTE_PAGE_LIMIT, |limit| {
        limit.clamp(1, MAX_NOTE_PAGE_LIMIT)
    });
    Ok((offset, limit))
}

/// A page of `limit` from `limit + 1` fetched rows; the next cursor skips
/// what this page and the ones before it showed.
fn offset_page<T>(mut rows: Vec<T>, offset: u32, limit: u32) -> Page<T> {
    let size = usize::try_from(limit).unwrap_or(usize::MAX);
    let has_more = rows.len() > size;
    rows.truncate(size);
    Page {
        items: rows,
        next_cursor: has_more.then(|| cursor::encode_offset(offset.saturating_add(limit))),
    }
}

/// A live note (`getDocument`).
///
/// # Errors
///
/// 404 `document` when there is none or it was deleted.
pub fn get(unit: &Unit<'_>, id: &Id) -> Result<ContextDocument, AppError> {
    notes::get(unit.connection, id)?
        .filter(|note| note.deleted_at.is_none())
        .ok_or_else(|| DomainError::not_found("document", id).into())
}

/// The live note `id` when `expected` is its version: 404, then 412.
fn current(unit: &Unit<'_>, id: &Id, expected: Version) -> Result<ContextDocument, AppError> {
    let note = get(unit, id)?;
    if note.version != expected {
        return Err(DomainError::VersionConflict {
            expected,
            actual: Some(note.version),
        }
        .into());
    }
    Ok(note)
}

/// A new note (`createDocument`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NoteCreate {
    pub title: String,
    /// Raw Markdown (default empty).
    pub body_md: Option<String>,
    /// Default `P2`.
    pub sensitivity: Option<NoteSensitivity>,
    /// Default false: a note goes to an AI call only after its own consent.
    pub llm_allowed: Option<bool>,
    /// Up to 50 distinct goals, projects or tasks, linked in this order.
    pub links: Vec<LinkTarget>,
}

/// Creates a manual note with its links, at version 1.
///
/// Checked in the reference's order: the title and the body (422), then each
/// link in turn, a repeat of an earlier one (422 `/links`) before a missing
/// target (404 named by its kind). More than 50 links is 422 `/links`
/// before any link is looked at (the contract's limit).
///
/// # Errors
///
/// As above; storage failures.
pub fn create(unit: &Unit<'_>, input: &NoteCreate) -> Result<ContextDocument, AppError> {
    ensure_note_content(Some(&input.title), input.body_md.as_deref())?;
    if input.links.len() > MAX_LINKS_PER_NOTE {
        return Err(DomainError::invalid(
            "/links",
            &format!("a note can have at most {MAX_LINKS_PER_NOTE} links"),
        )
        .into());
    }
    let id = unit.ids.next_id();
    let now = unit.clock.now();
    let mut links: Vec<DocumentLink> = Vec::with_capacity(input.links.len());
    for target in &input.links {
        if links.iter().any(|link| link.target == *target) {
            return Err(DomainError::invalid("/links", "duplicate link target").into());
        }
        require_target(unit, target)?;
        links.push(DocumentLink {
            id: unit.ids.next_id(),
            document_id: id.clone(),
            target: target.clone(),
            created_at: now,
        });
    }
    let note = ContextDocument {
        id,
        title: input.title.clone(),
        body_md: input.body_md.clone().unwrap_or_default(),
        sensitivity: input.sensitivity.unwrap_or_default(),
        llm_allowed: input.llm_allowed.unwrap_or(false),
        source: NoteSource::Manual,
        source_task_id: None,
        links,
        version: Version::INITIAL,
        created_at: now,
        updated_at: now,
        deleted_at: None,
    };
    notes::insert(unit.connection, &note)?;
    Ok(note)
}

/// A live goal, a project (archived ones too) or a live task.
fn require_target(unit: &Unit<'_>, target: &LinkTarget) -> Result<(), AppError> {
    let found =
        match target.kind {
            LinkTargetKind::Goal => goals::get(unit.connection, &target.id)?
                .is_some_and(|goal| goal.deleted_at.is_none()),
            LinkTargetKind::Project => projects::get(unit.connection, &target.id)?.is_some(),
            LinkTargetKind::Task => tasks::get(unit.connection, &target.id)?
                .is_some_and(|task| task.deleted_at.is_none()),
        };
    if found {
        Ok(())
    } else {
        Err(DomainError::not_found(target.kind.as_str(), &target.id).into())
    }
}

/// A partial change of a note (`ContextDocumentPatch`). An absent field keeps
/// its value.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotePatch {
    pub title: Option<String>,
    pub body_md: Option<String>,
    pub sensitivity: Option<NoteSensitivity>,
    pub llm_allowed: Option<bool>,
}

impl NotePatch {
    /// True when the patch names no field.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.body_md.is_none()
            && self.sensitivity.is_none()
            && self.llm_allowed.is_none()
    }
}

/// Changes the named fields when `expected` is the note's version
/// (`updateDocument`). Any change bumps the version, even to the same
/// value, so earlier AI usage records of the note become stale.
///
/// Checked in the reference's order: the fields (422), then the note (404),
/// then the version (412). A patch without fields (which the contract does
/// not allow) changes nothing and keeps the version, as a project patch does.
///
/// # Errors
///
/// As above; storage failures.
pub fn update(
    unit: &Unit<'_>,
    id: &Id,
    patch: &NotePatch,
    expected: Version,
) -> Result<ContextDocument, AppError> {
    ensure_note_content(patch.title.as_deref(), patch.body_md.as_deref())?;
    let note = current(unit, id, expected)?;
    if patch.is_empty() {
        return Ok(note);
    }
    let changed = ContextDocument {
        title: patch.title.clone().unwrap_or(note.title),
        body_md: patch.body_md.clone().unwrap_or(note.body_md),
        sensitivity: patch.sensitivity.unwrap_or(note.sensitivity),
        llm_allowed: patch.llm_allowed.unwrap_or(note.llm_allowed),
        version: note.version.next(),
        updated_at: unit.clock.now(),
        ..note
    };
    notes::update(unit.connection, &changed)?;
    Ok(changed)
}

/// Soft-deletes a note when `expected` is its version (`deleteDocument`).
/// Its links and usage records stay; the note leaves every listing, search
/// and AI context. Notes never go to Rhythm's 휴지통.
///
/// # Errors
///
/// 404 `document`, 412; storage failures.
pub fn delete(unit: &Unit<'_>, id: &Id, expected: Version) -> Result<(), AppError> {
    let note = current(unit, id, expected)?;
    let now = unit.clock.now();
    notes::update(
        unit.connection,
        &ContextDocument {
            version: note.version.next(),
            updated_at: now,
            deleted_at: Some(now),
            ..note
        },
    )?;
    Ok(())
}

/// Links a note to a goal, a project or a task when `expected` is the
/// note's version (`addDocumentLink`); the note's version goes up.
///
/// Checked in the reference's order: the note (404), its version (412), the
/// target (404 named by its kind), 50 live links already (422 `/targetId`),
/// then a live link to the same target (422 `/targetId`).
///
/// # Errors
///
/// As above; storage failures.
pub fn add_link(
    unit: &Unit<'_>,
    id: &Id,
    target: &LinkTarget,
    expected: Version,
) -> Result<ContextDocument, AppError> {
    let note = current(unit, id, expected)?;
    require_target(unit, target)?;
    if notes::live_link_count(unit.connection, id)? >= MAX_LINKS_PER_NOTE {
        return Err(DomainError::invalid(
            "/targetId",
            &format!("a note can have at most {MAX_LINKS_PER_NOTE} links"),
        )
        .into());
    }
    if notes::live_link_to(unit.connection, id, target)?.is_some() {
        return Err(
            DomainError::invalid("/targetId", "the note is already linked to this target").into(),
        );
    }
    let now = unit.clock.now();
    notes::insert_link(
        unit.connection,
        &DocumentLink {
            id: unit.ids.next_id(),
            document_id: id.clone(),
            target: target.clone(),
            created_at: now,
        },
    )?;
    bump(unit, note, now)
}

/// Removes one live link of a note when `expected` is the note's version
/// (`removeDocumentLink`); the note's version goes up. The link is
/// soft-deleted (DECISIONS D12).
///
/// # Errors
///
/// 404 `document`, 412, 404 `document link` for a link the note does not
/// have live; storage failures.
pub fn remove_link(
    unit: &Unit<'_>,
    id: &Id,
    link_id: &Id,
    expected: Version,
) -> Result<ContextDocument, AppError> {
    let note = current(unit, id, expected)?;
    if notes::live_link(unit.connection, id, link_id)?.is_none() {
        return Err(DomainError::not_found("document link", link_id).into());
    }
    let now = unit.clock.now();
    notes::remove_link(unit.connection, link_id, now)?;
    bump(unit, note, now)
}

/// Writes the note at its next version and reads it back with its links.
fn bump(
    unit: &Unit<'_>,
    note: ContextDocument,
    now: ohmydate_domain::Instant,
) -> Result<ContextDocument, AppError> {
    let id = note.id.clone();
    notes::update(
        unit.connection,
        &ContextDocument {
            version: note.version.next(),
            updated_at: now,
            ..note
        },
    )?;
    get(unit, &id)
}

/// Copies a task's description into a new note linked to the task, once
/// (`promoteTaskDescription`). `expected` is the task's version; the task
/// itself does not change. The description is the user's plain text and is
/// copied as it is (no HTML conversion, blueprint 15 §6.7), cut to 65,536
/// code points. Nothing is kept in step afterwards, either way. Deleting the
/// note allows promoting again.
///
/// Checked in the reference's order: the task (404 `task`, a deleted one
/// too), its version (412), a live promoted note (409
/// `illegal_transition`), then a description that is empty or blank (422
/// `/description`).
///
/// # Errors
///
/// As above; storage failures.
pub fn promote_task_description(
    unit: &Unit<'_>,
    task_id: &Id,
    expected: Version,
) -> Result<ContextDocument, AppError> {
    let task = tasks::get(unit.connection, task_id)?
        .filter(|task| task.deleted_at.is_none())
        .ok_or_else(|| DomainError::not_found("task", task_id))?;
    if task.version != expected {
        return Err(DomainError::VersionConflict {
            expected,
            actual: Some(task.version),
        }
        .into());
    }
    if notes::live_promoted(unit.connection, task_id)?.is_some() {
        return Err(DomainError::IllegalTransition(
            "this task description was already promoted to a note; edit that note instead".into(),
        )
        .into());
    }
    let body = truncate_code_points(
        task.description.as_deref().unwrap_or(""),
        MAX_NOTE_BODY_LENGTH,
    );
    if is_blank_js(body) {
        return Err(
            DomainError::invalid("/description", "the task has no description to promote").into(),
        );
    }
    let id = unit.ids.next_id();
    let now = unit.clock.now();
    let link = DocumentLink {
        id: unit.ids.next_id(),
        document_id: id.clone(),
        target: LinkTarget {
            kind: LinkTargetKind::Task,
            id: task_id.clone(),
        },
        created_at: now,
    };
    let note = ContextDocument {
        id,
        title: promoted_note_title(&task.title),
        body_md: body.to_owned(),
        sensitivity: NoteSensitivity::P2,
        llm_allowed: false,
        source: NoteSource::TaskDescription,
        source_task_id: Some(task_id.clone()),
        links: vec![link],
        version: Version::INITIAL,
        created_at: now,
        updated_at: now,
        deleted_at: None,
    };
    notes::insert(unit.connection, &note)?;
    Ok(note)
}

/// One entry of a note's AI usage list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteAiUsageEntry {
    pub usage: NoteAiUsage,
    /// The note changed since it was sent: its version moved (a link change
    /// counts, as in the reference's code, SERVER-SPEC §8.3).
    pub stale: bool,
}

/// The AI calls a live note was sent to, newest first
/// (`listDocumentAiUsage`), with the offset cursor and limit of [`list`].
/// The run's status can be `cancelled` too, which the contract's enum lacks.
///
/// # Errors
///
/// 404 `document`, 422 `/cursor`; storage failures.
pub fn list_ai_usage(
    unit: &Unit<'_>,
    document_id: &Id,
    query: &PageQuery,
) -> Result<Page<NoteAiUsageEntry>, AppError> {
    get(unit, document_id)?;
    let (offset, limit) = page_of(query.cursor.as_deref(), query.limit)?;
    let entries = notes::list_usage(unit.connection, document_id, offset, limit + 1)?
        .into_iter()
        .map(|usage| NoteAiUsageEntry {
            stale: usage.record.document_version < usage.current_version,
            usage,
        })
        .collect();
    Ok(offset_page(entries, offset, limit))
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::{
        Goal, GoalStatus, Instant, Task, TaskCreate, TaskPatch, ValidationIssue,
    };
    use ohmydate_store::agents::{self, AgentRun, AgentRunStatus};
    use ohmydate_store::notes::NoteAiUsageRecord;

    use super::*;
    use crate::projects::{self as folders, ProjectPatch};
    use crate::tasks as task_cases;
    use crate::testing::{TestApp, id};

    /// Runs a use-case in a write transaction, one millisecond later.
    fn run<T>(
        test: &TestApp,
        work: impl FnOnce(&Unit<'_>) -> Result<T, AppError>,
    ) -> Result<T, AppError> {
        test.clock.advance_ms(1);
        test.app.store().write(|transaction| {
            work(&Unit {
                connection: transaction,
                clock: test.clock.as_ref(),
                ids: test.ids(),
            })
        })
    }

    fn v(value: u32) -> Version {
        Version::new(value).unwrap()
    }

    /// The single issue of a 422.
    fn issue(error: AppError) -> ValidationIssue {
        match error {
            AppError::Domain(DomainError::ValidationFailed(mut issues)) if issues.len() == 1 => {
                issues.remove(0)
            }
            other => panic!("expected one validation issue, got {other:?}"),
        }
    }

    fn not_found(error: AppError) -> &'static str {
        match error {
            AppError::Domain(DomainError::NotFound { resource, .. }) => resource,
            other => panic!("expected a 404, got {other:?}"),
        }
    }

    fn conflict(error: AppError) -> (Version, Option<Version>) {
        match error {
            AppError::Domain(DomainError::VersionConflict { expected, actual }) => {
                (expected, actual)
            }
            other => panic!("expected a 412, got {other:?}"),
        }
    }

    fn titled(title: &str, body: &str) -> NoteCreate {
        NoteCreate {
            title: title.into(),
            body_md: Some(body.into()),
            ..NoteCreate::default()
        }
    }

    fn note(test: &TestApp, title: &str, body: &str) -> ContextDocument {
        run(test, |unit| create(unit, &titled(title, body))).unwrap()
    }

    fn task(test: &TestApp, title: &str, description: Option<&str>) -> Task {
        run(test, |unit| {
            task_cases::create(
                unit,
                &TaskCreate {
                    title: title.into(),
                    description: description.map(str::to_owned),
                    ..TaskCreate::default()
                },
            )
        })
        .unwrap()
    }

    fn goal(test: &TestApp) -> Id {
        run(test, |unit| {
            let now = unit.clock.now();
            let goal = Goal {
                id: unit.ids.next_id(),
                title: "Goal".into(),
                target_date: None,
                status: GoalStatus::Active,
                exam_commitment_id: None,
                version: Version::INITIAL,
                created_at: now,
                updated_at: now,
                deleted_at: None,
            };
            goals::insert(unit.connection, &goal)?;
            Ok(goal.id)
        })
        .unwrap()
    }

    fn target(kind: LinkTargetKind, id: &Id) -> LinkTarget {
        LinkTarget {
            kind,
            id: id.clone(),
        }
    }

    fn listing(test: &TestApp, query: &NoteListQuery) -> Page<ContextDocument> {
        test.app.read(|unit| list(unit, query)).unwrap()
    }

    fn titles(page: &Page<ContextDocument>) -> Vec<&str> {
        page.items.iter().map(|note| note.title.as_str()).collect()
    }

    fn search(test: &TestApp, q: &str) -> Vec<String> {
        listing(
            test,
            &NoteListQuery {
                q: Some(q.into()),
                limit: Some(100),
                ..NoteListQuery::default()
            },
        )
        .items
        .into_iter()
        .map(|note| note.title)
        .collect()
    }

    fn linked_to(test: &TestApp, linked: &LinkTarget) -> Vec<Id> {
        listing(
            test,
            &NoteListQuery {
                target_kind: Some(linked.kind),
                target_id: Some(linked.id.clone()),
                ..NoteListQuery::default()
            },
        )
        .items
        .into_iter()
        .map(|note| note.id)
        .collect()
    }

    fn stored(test: &TestApp, id: &Id) -> ContextDocument {
        test.app
            .read(|unit| Ok(notes::get(unit.connection, id)?))
            .unwrap()
            .unwrap()
    }

    // notes-service.test.ts: noteSearchTerms.
    #[test]
    fn search_terms_keep_letters_and_digits_normalised_and_capped() {
        assert_eq!(search_terms("논문 PAPER paper"), ["논문", "paper"]);
        assert_eq!(search_terms("a:* & b | !c ('d')"), ["a", "b", "c", "d"]);
        assert_eq!(search_terms("ｆｕｌｌｗｉｄｔｈ"), ["fullwidth"]);
        assert_eq!(search_terms("1 2 3 4 5 6 7 8 9 10").len(), MAX_SEARCH_TERMS);
        assert_eq!(search_terms("1 2 3 4 5 6 7 8 9 10")[7], "8");
        // A query of operators only yields no terms.
        assert!(search_terms("&|!:*()'<>").is_empty());
        assert!(search_terms("\"%_\\ \u{0}").is_empty());
        // Compatibility forms become their plain letters (NFKC) first.
        assert_eq!(search_terms("Ⅻ ㈜"), ["xii", "주"]);
        assert_eq!(search_terms("ｶﾞｲﾄﾞ"), ["ガイド"]);
        assert_eq!(search_terms("ΣΑΣ café"), ["σας", "café"]);
        // The one difference from the reference's \p{L}/\p{N}: vowel signs
        // (Other_Alphabetic) stay inside a term; the reference splits there and
        // keeps single consonants ("ह", "न", "द").
        assert_eq!(search_terms("हिन्दी"), ["हिन", "दी"]);
        // Terms are cut to 64 code points; a cut repeat is one term.
        let long = format!("{} {}", "가".repeat(70), "가".repeat(65));
        assert_eq!(search_terms(&long), ["가".repeat(64)]);
    }

    // notes-service.test.ts: "list validates the target pair and cursor
    // before touching the store".
    #[test]
    fn a_listing_checks_its_target_pair_cursor_and_query_first() {
        let test = TestApp::new();
        note(&test, "논문 요약", "본문");
        let refused =
            |query: NoteListQuery| issue(test.app.read(|unit| list(unit, &query)).unwrap_err());
        let pair = ValidationIssue::new(
            "/targetId",
            "targetKind and targetId must be given together",
        );
        assert_eq!(
            refused(NoteListQuery {
                target_kind: Some(LinkTargetKind::Task),
                ..NoteListQuery::default()
            }),
            pair
        );
        assert_eq!(
            refused(NoteListQuery {
                target_id: Some(id(1)),
                // Checked before the cursor.
                cursor: Some("not-a-cursor".into()),
                ..NoteListQuery::default()
            }),
            pair
        );
        assert_eq!(
            refused(NoteListQuery {
                cursor: Some("not-a-cursor".into()),
                q: Some(String::new()),
                ..NoteListQuery::default()
            }),
            ValidationIssue::new("/cursor", "invalid cursor")
        );
        for q in [String::new(), "가".repeat(201)] {
            assert_eq!(
                refused(NoteListQuery {
                    q: Some(q),
                    ..NoteListQuery::default()
                }),
                ValidationIssue::new("/q", "q must be 1 to 200 characters")
            );
        }
        assert_eq!(search(&test, &"논".repeat(200)), Vec::<String>::new());
        // Nothing searchable matches nothing, not everything.
        let operators = listing(
            &test,
            &NoteListQuery {
                q: Some("***".into()),
                ..NoteListQuery::default()
            },
        );
        assert_eq!(
            operators,
            Page {
                items: Vec::new(),
                next_cursor: None
            }
        );
        // The limit is cut to 1..100, as the reference does.
        assert_eq!(page_of(None, None), Ok((0, DEFAULT_NOTE_PAGE_LIMIT)));
        assert_eq!(page_of(None, Some(500)), Ok((0, MAX_NOTE_PAGE_LIMIT)));
        assert_eq!(page_of(None, Some(0)), Ok((0, 1)));
        assert_eq!(
            page_of(Some(&cursor::encode_offset(40)), Some(7)),
            Ok((40, 7))
        );
    }

    // notes.test.ts: "create/get/patch/delete with ETag, If-Match and raw
    // Markdown".
    #[test]
    fn a_note_is_created_read_changed_and_deleted_one_version_per_change() {
        let test = TestApp::new();
        let body = "# 메모\n\n<script>alert(1)</script> **raw** markdown";
        let created = note(&test, "논문 메모", body);
        assert_eq!(
            created,
            ContextDocument {
                id: created.id.clone(),
                title: "논문 메모".into(),
                body_md: body.into(),
                sensitivity: NoteSensitivity::P2,
                llm_allowed: false,
                source: NoteSource::Manual,
                source_task_id: None,
                links: Vec::new(),
                version: v(1),
                created_at: created.created_at,
                updated_at: created.created_at,
                deleted_at: None,
            }
        );
        assert_eq!(
            test.app.read(|unit| get(unit, &created.id)).unwrap(),
            created
        );

        let patched = run(&test, |unit| {
            update(
                unit,
                &created.id,
                &NotePatch {
                    llm_allowed: Some(true),
                    sensitivity: Some(NoteSensitivity::P1),
                    ..NotePatch::default()
                },
                v(1),
            )
        })
        .unwrap();
        assert_eq!(
            (
                patched.llm_allowed,
                patched.sensitivity,
                patched.version,
                patched.body_md.as_str()
            ),
            (true, NoteSensitivity::P1, v(2), body)
        );
        assert!(patched.updated_at > created.updated_at);
        assert_eq!(stored(&test, &created.id), patched);

        let stale = run(&test, |unit| {
            update(
                unit,
                &created.id,
                &NotePatch {
                    title: Some("x".into()),
                    ..NotePatch::default()
                },
                v(1),
            )
        });
        assert_eq!(conflict(stale.unwrap_err()), (v(1), Some(v(2))));

        run(&test, |unit| delete(unit, &created.id, v(2))).unwrap();
        let gone = test.app.read(|unit| get(unit, &created.id)).unwrap_err();
        assert_eq!(not_found(gone), "document");
        assert!(listing(&test, &NoteListQuery::default()).items.is_empty());
        let row = stored(&test, &created.id);
        assert!(row.deleted_at.is_some());
        assert_eq!(row.version, v(3));
        // A deleted note is 404 for every change, whatever the version.
        for result in [
            run(&test, |unit| delete(unit, &created.id, v(3))),
            run(&test, |unit| {
                update(unit, &created.id, &NotePatch::default(), v(3)).map(|_| ())
            }),
        ] {
            assert_eq!(not_found(result.unwrap_err()), "document");
        }
        assert_eq!(
            not_found(run(&test, |unit| delete(unit, &id(200), v(1))).unwrap_err()),
            "document"
        );
    }

    // notes.test.ts: "enforces title/body limits and rejects blank titles, NUL
    // and empty patches".
    #[test]
    fn titles_and_bodies_follow_their_rules_and_an_empty_patch_changes_nothing() {
        let test = TestApp::new();
        let refused =
            |input: NoteCreate| issue(run(&test, |unit| create(unit, &input)).unwrap_err());
        assert_eq!(refused(titled(&"x".repeat(201), "")).path, "/title");
        assert_eq!(refused(titled("x", &"x".repeat(65_537))).path, "/bodyMd");
        assert_eq!(
            refused(titled("   ", "")),
            ValidationIssue::new("/title", "title must not be blank")
        );
        assert_eq!(refused(titled("x", "a\u{0}b")).path, "/bodyMd");
        assert!(listing(&test, &NoteListQuery::default()).items.is_empty());

        let big = note(&test, "big", &"가".repeat(65_536));
        assert_eq!(big.body_md.chars().count(), 65_536);
        // The title is kept as written; the rules look at it trimmed.
        let spaced = note(&test, "  띄어 쓴 제목 ", "");
        assert_eq!(stored(&test, &spaced.id).title, "  띄어 쓴 제목 ");

        let same = run(&test, |unit| {
            update(unit, &big.id, &NotePatch::default(), v(1))
        })
        .unwrap();
        assert_eq!(same, big, "no new version and no new updated_at");
        assert!(NotePatch::default().is_empty());
        let stale = run(&test, |unit| {
            update(unit, &big.id, &NotePatch::default(), v(2))
        });
        assert_eq!(conflict(stale.unwrap_err()), (v(2), Some(v(1))));
        // The fields are checked before the note is looked up (reference order).
        let invalid_and_missing = run(&test, |unit| {
            update(
                unit,
                &id(200),
                &NotePatch {
                    body_md: Some("\u{0}".into()),
                    ..NotePatch::default()
                },
                v(1),
            )
        });
        assert_eq!(issue(invalid_and_missing.unwrap_err()).path, "/bodyMd");
        // A change to the same value is still a change.
        let again = run(&test, |unit| {
            update(
                unit,
                &big.id,
                &NotePatch {
                    llm_allowed: Some(false),
                    ..NotePatch::default()
                },
                v(1),
            )
        })
        .unwrap();
        assert_eq!(again.version, v(2));
    }

    // notes.test.ts: "searches title and body …, pages and validates cursors",
    // with the fork's rules (DECISIONS D26).
    #[test]
    fn search_finds_every_term_in_the_title_or_the_body() {
        let test = TestApp::new();
        for (title, body) in [
            ("논문 요약", "논문을 다섯 편 읽는다"),
            ("Paper summaries", "read five papers"),
            ("장보기", "우유와 빵"),
        ] {
            note(&test, title, body);
        }
        assert_eq!(search(&test, "논문"), ["논문 요약"]);
        assert_eq!(search(&test, "PAPER five"), ["Paper summaries"]);
        assert!(search(&test, "!&|:*()'").is_empty());

        // One and two characters go through LIKE, three and more through the
        // trigram index; both find a word inside a longer one ("문을" in
        // "논문을"), which the reference's prefix search did not.
        assert_eq!(search(&test, "편"), ["논문 요약"]);
        assert_eq!(search(&test, "문을"), ["논문 요약"]);
        assert_eq!(search(&test, "논문을"), ["논문 요약"]);
        assert_eq!(search(&test, "섯 편"), ["논문 요약"]);
        assert_eq!(search(&test, "ummar"), ["Paper summaries"]);
        // Every term must match, LIKE and indexed alike.
        assert!(search(&test, "논문 우유").is_empty());
        assert!(search(&test, "읽는다 우유와").is_empty());
        assert_eq!(search(&test, "읽는다 다섯"), ["논문 요약"]);
        // Case does not matter either way; the query is NFKC first.
        assert_eq!(search(&test, "PA"), ["Paper summaries"]);
        assert_eq!(search(&test, "SUMMARIES"), ["Paper summaries"]);
        assert_eq!(search(&test, "ＰＡＰＥＲＳ"), ["Paper summaries"]);
        assert_eq!(search(&test, "ｒｅ"), ["Paper summaries"]);

        let first = listing(
            &test,
            &NoteListQuery {
                limit: Some(2),
                ..NoteListQuery::default()
            },
        );
        assert_eq!(first.items.len(), 2);
        let next = first.next_cursor.clone().unwrap();
        let second = listing(
            &test,
            &NoteListQuery {
                limit: Some(2),
                cursor: Some(next),
                ..NoteListQuery::default()
            },
        );
        assert_eq!(second.items.len(), 1);
        assert_eq!(second.next_cursor, None);
        let mut seen: Vec<Id> = first
            .items
            .iter()
            .chain(&second.items)
            .map(|note| note.id.clone())
            .collect();
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), 3);
        // Newest change first.
        assert_eq!(titles(&first), ["장보기", "Paper summaries"]);

        // A deleted note is never found.
        let doomed = note(&test, "논문 초고", "");
        assert_eq!(search(&test, "논문"), ["논문 초고", "논문 요약"]);
        run(&test, |unit| delete(unit, &doomed.id, v(1))).unwrap();
        assert_eq!(search(&test, "논문"), ["논문 요약"]);
        assert_eq!(search(&test, "초고"), Vec::<String>::new());
    }

    #[test]
    fn matches_rank_title_hits_then_bm25_then_the_newest_then_the_larger_id() {
        let test = TestApp::new();
        let a = note(&test, "회의", "보고서 초안");
        let b = note(&test, "보고서", "없음");
        let c = note(&test, "메모", "보고서 보고서 보고서 보고서");
        let d = note(
            &test,
            "기타",
            "보고서는 길다 그리고 여러 다른 단어가 아주 많이 들어 있어서 길이가 무척 긴 본문이다",
        );
        // Indexed: the title hit first; then bm25 (more hits, a shorter body)
        // even against a newer change.
        assert_eq!(search(&test, "보고서"), ["보고서", "메모", "회의", "기타"]);
        // Not indexed (two characters): the title hit, then the newest.
        assert_eq!(search(&test, "보고"), ["보고서", "기타", "메모", "회의"]);
        // More terms in the title rank higher.
        let both = note(&test, "보고서 초안", "");
        assert_eq!(search(&test, "보고서 초안"), ["보고서 초안", "회의"]);
        // A change moves a note up among equals.
        run(&test, |unit| {
            update(
                unit,
                &a.id,
                &NotePatch {
                    body_md: Some("보고".into()),
                    ..NotePatch::default()
                },
                v(1),
            )
        })
        .unwrap();
        // (Equal title hits: the newer change first.)
        assert_eq!(
            search(&test, "보고"),
            ["보고서 초안", "보고서", "회의", "기타", "메모"]
        );
        // Equal everything but the id: the larger (newer) id first.
        let (first, second) = run(&test, |unit| {
            Ok((
                create(unit, &titled("같은 때 하나", "동시")),
                create(unit, &titled("같은 때 둘", "동시")),
            ))
        })
        .unwrap();
        let (first, second) = (first.unwrap(), second.unwrap());
        assert_eq!(first.updated_at, second.updated_at);
        assert!(second.id > first.id);
        assert_eq!(search(&test, "동시"), ["같은 때 둘", "같은 때 하나"]);
        let _ = (b, c, d, both);
    }

    // notes.test.ts: "links goals, projects and tasks of the owner only;
    // duplicates and unknown targets fail".
    #[test]
    fn links_join_goals_projects_and_tasks_and_bump_the_note() {
        let test = TestApp::new();
        let goal_id = goal(&test);
        let project = run(&test, |unit| folders::create(unit, "Thesis")).unwrap();
        let read = task(&test, "Read papers", None);
        let goal_link = target(LinkTargetKind::Goal, &goal_id);
        let project_link = target(LinkTargetKind::Project, &project.id);
        let task_link = target(LinkTargetKind::Task, &read.id);

        let mut linked = run(&test, |unit| {
            create(
                unit,
                &NoteCreate {
                    title: "Linked".into(),
                    links: vec![goal_link.clone()],
                    ..NoteCreate::default()
                },
            )
        })
        .unwrap();
        assert_eq!(linked.links.len(), 1);
        assert_eq!(linked.links[0].target, goal_link);
        assert_eq!(linked.links[0].document_id, linked.id);
        for next in [&project_link, &task_link] {
            linked = run(&test, |unit| {
                add_link(unit, &linked.id, next, linked.version)
            })
            .unwrap();
        }
        assert_eq!(linked.version, v(3));
        assert_eq!(
            linked
                .links
                .iter()
                .map(|link| link.target.kind)
                .collect::<Vec<_>>(),
            [
                LinkTargetKind::Goal,
                LinkTargetKind::Project,
                LinkTargetKind::Task
            ]
        );
        assert_eq!(stored(&test, &linked.id), linked);

        let duplicate = run(&test, |unit| add_link(unit, &linked.id, &task_link, v(3)));
        assert_eq!(
            issue(duplicate.unwrap_err()),
            ValidationIssue::new("/targetId", "the note is already linked to this target")
        );
        for (kind, missing) in [
            (LinkTargetKind::Task, id(201)),
            (LinkTargetKind::Goal, id(202)),
            (LinkTargetKind::Project, id(203)),
            // A task's id is not a goal's.
            (LinkTargetKind::Goal, read.id.clone()),
        ] {
            let refused = run(&test, |unit| {
                add_link(unit, &linked.id, &target(kind, &missing), v(3))
            });
            assert_eq!(not_found(refused.unwrap_err()), kind.as_str());
        }
        let refused = run(&test, |unit| {
            create(
                unit,
                &NoteCreate {
                    title: "x".into(),
                    links: vec![target(LinkTargetKind::Task, &id(201))],
                    ..NoteCreate::default()
                },
            )
        });
        assert_eq!(not_found(refused.unwrap_err()), "task");
        // The version is checked before the target.
        let stale = run(&test, |unit| {
            add_link(
                unit,
                &linked.id,
                &target(LinkTargetKind::Task, &id(201)),
                v(1),
            )
        });
        assert_eq!(conflict(stale.unwrap_err()), (v(1), Some(v(3))));
        assert_eq!(
            stored(&test, &linked.id).version,
            v(3),
            "refusals change nothing"
        );

        assert_eq!(linked_to(&test, &task_link), [linked.id.clone()]);
        assert_eq!(linked_to(&test, &goal_link), [linked.id.clone()]);
        assert!(linked_to(&test, &target(LinkTargetKind::Project, &goal_id)).is_empty());

        let task_link_id = linked.links[2].id.clone();
        linked = run(&test, |unit| {
            remove_link(unit, &linked.id, &task_link_id, v(3))
        })
        .unwrap();
        assert_eq!(linked.version, v(4));
        assert_eq!(
            linked
                .links
                .iter()
                .map(|link| link.target.kind)
                .collect::<Vec<_>>(),
            [LinkTargetKind::Goal, LinkTargetKind::Project]
        );
        for missing in [id(204), task_link_id.clone()] {
            let refused = run(&test, |unit| remove_link(unit, &linked.id, &missing, v(4)));
            assert_eq!(not_found(refused.unwrap_err()), "document link");
        }
        let stale = run(&test, |unit| {
            remove_link(unit, &linked.id, &linked.links[0].id, v(3))
        });
        assert_eq!(conflict(stale.unwrap_err()), (v(3), Some(v(4))));
        assert!(linked_to(&test, &task_link).is_empty());
        // A removed target can be linked again (a new link).
        linked = run(&test, |unit| add_link(unit, &linked.id, &task_link, v(4))).unwrap();
        assert_eq!(linked.links.len(), 3);
        assert_ne!(linked.links[2].id, task_link_id);

        // A link of another note is not this note's to remove.
        let other = note(&test, "other", "");
        let refused = run(&test, |unit| {
            remove_link(unit, &other.id, &linked.links[0].id, v(1))
        });
        assert_eq!(not_found(refused.unwrap_err()), "document link");

        // An archived folder can still be linked; a deleted task or goal cannot.
        run(&test, |unit| {
            folders::update(
                unit,
                &project.id,
                &ProjectPatch {
                    title: None,
                    archived: Some(true),
                },
                v(1),
            )
        })
        .unwrap();
        let other = run(&test, |unit| add_link(unit, &other.id, &project_link, v(1))).unwrap();
        run(&test, |unit| task_cases::delete(unit, &read.id, v(1))).unwrap();
        let refused = run(&test, |unit| add_link(unit, &other.id, &task_link, v(2)));
        assert_eq!(not_found(refused.unwrap_err()), "task");
        test.app
            .store()
            .write(|transaction| {
                transaction.execute(
                    "UPDATE goal SET deleted_at = updated_at WHERE id = ?1",
                    [goal_id.as_str()],
                )?;
                Ok::<_, ohmydate_store::StoreError>(())
            })
            .unwrap();
        let refused = run(&test, |unit| add_link(unit, &other.id, &goal_link, v(2)));
        assert_eq!(not_found(refused.unwrap_err()), "goal");
        // Links to targets deleted later stay (as in the reference).
        assert_eq!(stored(&test, &linked.id).links.len(), 3);
    }

    #[test]
    fn a_note_holds_at_most_fifty_links_and_each_target_once() {
        let test = TestApp::new();
        let tasks: Vec<Task> = run(&test, |unit| {
            (0..51)
                .map(|n| {
                    task_cases::create(
                        unit,
                        &TaskCreate {
                            title: format!("task {n}"),
                            ..TaskCreate::default()
                        },
                    )
                })
                .collect()
        })
        .unwrap();
        let targets: Vec<LinkTarget> = tasks
            .iter()
            .map(|task| target(LinkTargetKind::Task, &task.id))
            .collect();

        let too_many = run(&test, |unit| {
            create(
                unit,
                &NoteCreate {
                    title: "many".into(),
                    links: targets.clone(),
                    ..NoteCreate::default()
                },
            )
        });
        assert_eq!(
            issue(too_many.unwrap_err()),
            ValidationIssue::new("/links", "a note can have at most 50 links")
        );
        let full = run(&test, |unit| {
            create(
                unit,
                &NoteCreate {
                    title: "full".into(),
                    links: targets[..50].to_vec(),
                    ..NoteCreate::default()
                },
            )
        })
        .unwrap();
        assert_eq!(full.links.len(), 50);
        assert_eq!(stored(&test, &full.id).links, full.links);
        let fifty_first = run(&test, |unit| add_link(unit, &full.id, &targets[50], v(1)));
        assert_eq!(
            issue(fifty_first.unwrap_err()),
            ValidationIssue::new("/targetId", "a note can have at most 50 links")
        );
        // The count is checked before the duplicate.
        let again = run(&test, |unit| add_link(unit, &full.id, &targets[0], v(1)));
        assert_eq!(
            issue(again.unwrap_err()).message,
            "a note can have at most 50 links"
        );
        let freed = run(&test, |unit| {
            remove_link(unit, &full.id, &full.links[0].id, v(1))
        })
        .unwrap();
        let refilled = run(&test, |unit| {
            add_link(unit, &full.id, &targets[50], freed.version)
        })
        .unwrap();
        assert_eq!((refilled.links.len(), refilled.version), (50, v(3)));

        // A repeat in one request is refused before a later missing target is
        // looked at; a missing target before a later repeat is 404.
        let missing = target(LinkTargetKind::Task, &id(250));
        let repeat = run(&test, |unit| {
            create(
                unit,
                &NoteCreate {
                    title: "repeat".into(),
                    links: vec![targets[0].clone(), targets[0].clone(), missing.clone()],
                    ..NoteCreate::default()
                },
            )
        });
        assert_eq!(
            issue(repeat.unwrap_err()),
            ValidationIssue::new("/links", "duplicate link target")
        );
        let first_missing = run(&test, |unit| {
            create(
                unit,
                &NoteCreate {
                    title: "repeat".into(),
                    links: vec![missing.clone(), targets[0].clone(), targets[0].clone()],
                    ..NoteCreate::default()
                },
            )
        });
        assert_eq!(not_found(first_missing.unwrap_err()), "task");
        assert_eq!(listing(&test, &NoteListQuery::default()).items.len(), 1);
    }

    // notes-service.test.ts: "promote checks ownership, version, prior
    // promotion and an empty description"; notes.test.ts: "promotes the
    // current task description once …".
    #[test]
    fn a_task_description_is_promoted_once_as_it_is() {
        let test = TestApp::new();
        let description = "<h2>목표</h2>\n논문 **5편** 요약\n- 하나";
        let source = task(&test, "  Literature review ", Some(description));

        assert_eq!(
            not_found(
                run(&test, |unit| promote_task_description(unit, &id(220), v(1))).unwrap_err()
            ),
            "task"
        );
        let stale = run(&test, |unit| {
            promote_task_description(unit, &source.id, v(2))
        });
        assert_eq!(conflict(stale.unwrap_err()), (v(2), Some(v(1))));

        let promoted = run(&test, |unit| {
            promote_task_description(unit, &source.id, v(1))
        })
        .unwrap();
        assert_eq!(
            (
                promoted.title.as_str(),
                promoted.body_md.as_str(),
                promoted.source,
                promoted.source_task_id.as_ref(),
                promoted.llm_allowed,
                promoted.sensitivity,
                promoted.version,
            ),
            (
                "Literature review",
                description,
                NoteSource::TaskDescription,
                Some(&source.id),
                false,
                NoteSensitivity::P2,
                v(1),
            )
        );
        assert_eq!(promoted.links.len(), 1);
        assert_eq!(
            promoted.links[0].target,
            target(LinkTargetKind::Task, &source.id)
        );
        assert_eq!(stored(&test, &promoted.id), promoted);
        // The task does not change.
        let after = test
            .app
            .read(|unit| task_cases::get(unit, &source.id))
            .unwrap()
            .unwrap();
        assert_eq!(after, source);

        let again = run(&test, |unit| {
            promote_task_description(unit, &source.id, v(1))
        });
        assert!(
            matches!(
                again,
                Err(AppError::Domain(DomainError::IllegalTransition(_)))
            ),
            "{again:?}"
        );
        // The version is checked before the earlier promotion.
        let stale = run(&test, |unit| {
            promote_task_description(unit, &source.id, v(5))
        });
        assert_eq!(conflict(stale.unwrap_err()).0, v(5));

        // Nothing is kept in step: a later description stays out of the note.
        let edited = run(&test, |unit| {
            task_cases::update(
                unit,
                &source.id,
                &TaskPatch {
                    description: Some(Some("changed later".into())),
                    ..TaskPatch::default()
                },
                v(1),
            )
        })
        .unwrap();
        assert_eq!(stored(&test, &promoted.id).body_md, description);
        // Deleting the copy allows promoting the new description.
        run(&test, |unit| delete(unit, &promoted.id, v(1))).unwrap();
        let second = run(&test, |unit| {
            promote_task_description(unit, &source.id, edited.version)
        })
        .unwrap();
        assert_eq!(second.body_md, "changed later");
        assert_ne!(second.id, promoted.id);

        for blank in [None, Some(" \n\t\u{3000}")] {
            let empty = task(&test, "No description", blank);
            let refused = run(&test, |unit| {
                promote_task_description(unit, &empty.id, v(1))
            });
            assert_eq!(
                issue(refused.unwrap_err()),
                ValidationIssue::new("/description", "the task has no description to promote")
            );
        }
        // A deleted task is 404 before anything else.
        let doomed = task(&test, "Doomed", Some("text"));
        run(&test, |unit| task_cases::delete(unit, &doomed.id, v(1))).unwrap();
        assert_eq!(
            not_found(
                run(&test, |unit| promote_task_description(
                    unit,
                    &doomed.id,
                    v(1)
                ))
                .unwrap_err()
            ),
            "task"
        );
    }

    fn record_usage(test: &TestApp, note: &ContextDocument, run_id: u8, status: AgentRunStatus) {
        run(test, |unit| {
            let now = unit.clock.now();
            let mut agent_run = AgentRun::manual_decomposition(id(run_id), now);
            agent_run.purpose = "decomposition".into();
            agent_run.prompt_id_version = "decomposition@v4".into();
            agent_run.status = status;
            agents::insert_run(unit.connection, &agent_run)?;
            notes::insert_usage(
                unit.connection,
                &NoteAiUsageRecord {
                    id: unit.ids.next_id(),
                    document_id: note.id.clone(),
                    agent_run_id: agent_run.id,
                    purpose: "decomposition".into(),
                    document_version: note.version,
                    body_hash: "cd".repeat(32),
                    section_hashes: vec!["0123456789abcdef".into()],
                    sent_bytes: 42,
                    created_at: now,
                },
            )?;
            Ok(())
        })
        .unwrap();
    }

    fn usage_of(
        test: &TestApp,
        note: &Id,
        query: &PageQuery,
    ) -> Result<Page<NoteAiUsageEntry>, AppError> {
        test.app.read(|unit| list_ai_usage(unit, note, query))
    }

    #[test]
    fn ai_usage_lists_newest_first_and_marks_records_of_an_older_version() {
        let test = TestApp::new();
        let grounded = note(&test, "근거", "본문");
        record_usage(&test, &grounded, 0xa1, AgentRunStatus::Succeeded);
        record_usage(&test, &grounded, 0xa2, AgentRunStatus::Cancelled);
        let page = usage_of(&test, &grounded.id, &PageQuery::default()).unwrap();
        assert_eq!(
            page.items
                .iter()
                .map(|entry| (
                    entry.usage.record.agent_run_id.clone(),
                    entry.usage.status,
                    entry.stale
                ))
                .collect::<Vec<_>>(),
            [
                (id(0xa2), AgentRunStatus::Cancelled, false),
                (id(0xa1), AgentRunStatus::Succeeded, false),
            ]
        );
        assert_eq!(page.next_cursor, None);
        assert_eq!(page.items[0].usage.prompt_id_version, "decomposition@v4");
        assert_eq!(page.items[0].usage.record.sent_bytes, 42);

        // Any change of the note, a link too, makes the records stale.
        let other = note(&test, "다른 노트", "");
        let project = run(&test, |unit| folders::create(unit, "Folder")).unwrap();
        let linked = run(&test, |unit| {
            add_link(
                unit,
                &grounded.id,
                &target(LinkTargetKind::Project, &project.id),
                v(1),
            )
        })
        .unwrap();
        let page = usage_of(&test, &grounded.id, &PageQuery::default()).unwrap();
        assert!(page.items.iter().all(|entry| entry.stale));
        assert_eq!(page.items[0].usage.current_version, linked.version);
        assert!(
            usage_of(&test, &other.id, &PageQuery::default())
                .unwrap()
                .items
                .is_empty()
        );

        let first = usage_of(
            &test,
            &grounded.id,
            &PageQuery {
                cursor: None,
                limit: Some(1),
            },
        )
        .unwrap();
        assert_eq!(first.items[0].usage.record.agent_run_id, id(0xa2));
        let rest = usage_of(
            &test,
            &grounded.id,
            &PageQuery {
                cursor: first.next_cursor.clone(),
                limit: Some(1),
            },
        )
        .unwrap();
        assert_eq!(rest.items[0].usage.record.agent_run_id, id(0xa1));
        assert_eq!(rest.next_cursor, None);

        let bad_cursor = usage_of(
            &test,
            &grounded.id,
            &PageQuery {
                cursor: Some("bogus".into()),
                limit: None,
            },
        );
        assert_eq!(issue(bad_cursor.unwrap_err()).path, "/cursor");
        assert_eq!(
            not_found(usage_of(&test, &id(230), &PageQuery::default()).unwrap_err()),
            "document"
        );
        // A deleted note's records are 404, not listed.
        run(&test, |unit| delete(unit, &grounded.id, linked.version)).unwrap();
        assert_eq!(
            not_found(usage_of(&test, &grounded.id, &PageQuery::default()).unwrap_err()),
            "document"
        );
    }

    #[test]
    fn a_deleted_note_leaves_every_listing_and_refuses_every_change() {
        let test = TestApp::new();
        let read = task(&test, "Read", None);
        let task_link = target(LinkTargetKind::Task, &read.id);
        let doomed = run(&test, |unit| {
            create(
                unit,
                &NoteCreate {
                    title: "지울 노트".into(),
                    body_md: Some("사라질 본문".into()),
                    links: vec![task_link.clone()],
                    ..NoteCreate::default()
                },
            )
        })
        .unwrap();
        run(&test, |unit| delete(unit, &doomed.id, v(1))).unwrap();
        assert!(listing(&test, &NoteListQuery::default()).items.is_empty());
        assert!(linked_to(&test, &task_link).is_empty());
        assert!(search(&test, "사라질").is_empty());
        let link_id = doomed.links[0].id.clone();
        for result in [
            run(&test, |unit| add_link(unit, &doomed.id, &task_link, v(2))),
            run(&test, |unit| remove_link(unit, &doomed.id, &link_id, v(2))),
            test.app.read(|unit| get(unit, &doomed.id)),
        ] {
            assert_eq!(not_found(result.unwrap_err()), "document");
        }
        // Its links stay in the file (only the note is marked deleted).
        assert_eq!(stored(&test, &doomed.id).links.len(), 1);
    }

    // sessions.test.ts' rule for this area: the core writes no logs, and the
    // user's text stays out of its errors.
    #[test]
    fn errors_never_carry_the_text_of_a_note() {
        let test = TestApp::new();
        let secret = "SECRET-NOTE-TEXT";
        let kept = note(&test, secret, secret);
        let errors = [
            run(&test, |unit| {
                create(unit, &titled(&format!("{secret}\u{0}"), secret))
            })
            .unwrap_err(),
            run(&test, |unit| {
                create(
                    unit,
                    &titled(secret, &format!("{secret}{}", "x".repeat(65_536))),
                )
            })
            .unwrap_err(),
            run(&test, |unit| {
                update(
                    unit,
                    &kept.id,
                    &NotePatch {
                        title: Some(format!("  {secret}")),
                        ..NotePatch::default()
                    },
                    v(9),
                )
            })
            .unwrap_err(),
            test.app
                .read(|unit| {
                    list(
                        unit,
                        &NoteListQuery {
                            q: Some(secret.repeat(20)),
                            ..NoteListQuery::default()
                        },
                    )
                })
                .unwrap_err(),
            run(&test, |unit| {
                create(
                    unit,
                    &NoteCreate {
                        title: secret.into(),
                        links: vec![target(LinkTargetKind::Task, &id(240))],
                        ..NoteCreate::default()
                    },
                )
            })
            .unwrap_err(),
        ];
        for error in errors {
            let shown = format!("{error} {error:?}");
            assert!(!shown.contains(secret), "{shown}");
        }
    }

    #[test]
    fn the_id_counter_continues_after_notes_on_reopen() {
        let test = TestApp::new();
        let first = note(&test, "before", "");
        let test = test.reopen(&crate::testing::defaults());
        let second = note(&test, "after", "");
        assert!(second.id > first.id);
        let _: Instant = second.created_at;
    }
}
