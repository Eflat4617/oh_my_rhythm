//! Payloads of the note commands (PHASE3-PLAN B9, SERVER-SPEC §3.15, §8): the
//! contract's context documents, which the screen calls 노트. Rhythm's own
//! "documents" are notices (`PlannerTask.document_id`), so the commands and
//! payloads say note. A note is planner-owned Markdown, kept and returned as
//! written (nothing renders it to HTML, DECISIONS D26), linked to goals,
//! folders and tasks; deleting one is a soft delete and it never goes to
//! 휴지통.
use std::collections::HashMap;

use ohmydate_app::notes::{NoteAiUsageEntry, NoteCreate, NoteListQuery, NotePatch};
use ohmydate_app::{AppError, Page, PageQuery, Unit};
use ohmydate_domain::{
    ContextDocument, DocumentLink, DomainError, Id, LinkTarget, LinkTargetKind, NoteSensitivity,
};
use ohmydate_store::{goals, projects, tasks};
use serde::{Deserialize, Serialize};

use super::Issues;

/// A note id given as a command argument.
pub fn note_id(text: &str) -> Result<Id, DomainError> {
    Id::parse(text).ok_or_else(|| DomainError::invalid("id", "expected a UUIDv7 id"))
}

/// A note link id given as a command argument.
pub fn note_link_id(text: &str) -> Result<Id, DomainError> {
    Id::parse(text).ok_or_else(|| DomainError::invalid("link_id", "expected a UUIDv7 id"))
}

fn target_kind(issues: &mut Issues, path: String, text: &str) -> Option<LinkTargetKind> {
    let kind = LinkTargetKind::parse(text);
    if kind.is_none() {
        issues.push(path, "targetKind must be goal, project or task");
    }
    kind
}

fn sensitivity(issues: &mut Issues, text: Option<&str>) -> Option<NoteSensitivity> {
    let text = text?;
    let sensitivity = NoteSensitivity::parse(text);
    if sensitivity.is_none() {
        issues.push("/sensitivity", "sensitivity must be P1 or P2");
    }
    sensitivity
}

/// One live link of a note. `title` is the target's title now: null once the
/// goal or the task was deleted (the link itself stays, as in the
/// reference). A folder is never deleted, so an archived one keeps its title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerNoteLink {
    pub id: String,
    pub target_kind: &'static str,
    pub target_id: String,
    pub title: Option<String>,
    pub created_at: String,
}

/// A live note with its live links, oldest link first. `source` is
/// `manual` or `task_description` (a promoted task description, whose task
/// is `source_task_id`); `sensitivity` (`P1`, `P2`) is a label nothing acts
/// on; `llm_allowed` is the note's own consent to go to an AI call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerNote {
    pub id: String,
    pub title: String,
    pub body_md: String,
    pub sensitivity: &'static str,
    pub llm_allowed: bool,
    pub source: &'static str,
    pub source_task_id: Option<String>,
    pub links: Vec<PlannerNoteLink>,
    pub version: u32,
    pub created_at: String,
    pub updated_at: String,
}

/// The titles of link targets, each read once per command.
#[derive(Default)]
struct Titles(HashMap<LinkTarget, Option<String>>);

impl Titles {
    fn of(&mut self, unit: &Unit<'_>, target: &LinkTarget) -> Result<Option<String>, AppError> {
        if let Some(title) = self.0.get(target) {
            return Ok(title.clone());
        }
        let title = match target.kind {
            LinkTargetKind::Goal => goals::get(unit.connection, &target.id)?
                .filter(|goal| goal.deleted_at.is_none())
                .map(|goal| goal.title),
            LinkTargetKind::Project => {
                projects::get(unit.connection, &target.id)?.map(|project| project.title)
            }
            LinkTargetKind::Task => tasks::get(unit.connection, &target.id)?
                .filter(|task| task.deleted_at.is_none())
                .map(|task| task.title),
        };
        self.0.insert(target.clone(), title.clone());
        Ok(title)
    }

    fn link(&mut self, unit: &Unit<'_>, link: &DocumentLink) -> Result<PlannerNoteLink, AppError> {
        Ok(PlannerNoteLink {
            id: link.id.to_string(),
            target_kind: link.target.kind.as_str(),
            target_id: link.target.id.to_string(),
            title: self.of(unit, &link.target)?,
            created_at: link.created_at.to_rfc3339(),
        })
    }

    fn note(&mut self, unit: &Unit<'_>, note: &ContextDocument) -> Result<PlannerNote, AppError> {
        Ok(PlannerNote {
            id: note.id.to_string(),
            title: note.title.clone(),
            body_md: note.body_md.clone(),
            sensitivity: note.sensitivity.as_str(),
            llm_allowed: note.llm_allowed,
            source: note.source.as_str(),
            source_task_id: note.source_task_id.as_ref().map(Id::to_string),
            links: note
                .links
                .iter()
                .map(|link| self.link(unit, link))
                .collect::<Result<_, _>>()?,
            version: note.version.get(),
            created_at: note.created_at.to_rfc3339(),
            updated_at: note.updated_at.to_rfc3339(),
        })
    }
}

impl PlannerNote {
    /// The note as the commands return it, its targets' titles read on
    /// `unit`'s connection.
    pub fn read(unit: &Unit<'_>, note: &ContextDocument) -> Result<Self, AppError> {
        Titles::default().note(unit, note)
    }
}

/// One page of `planner_list_notes`; `next_cursor` is null on the last.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerNotePage {
    pub items: Vec<PlannerNote>,
    pub next_cursor: Option<String>,
}

impl PlannerNotePage {
    pub fn read(unit: &Unit<'_>, page: &Page<ContextDocument>) -> Result<Self, AppError> {
        let mut titles = Titles::default();
        Ok(Self {
            items: page
                .items
                .iter()
                .map(|note| titles.note(unit, note))
                .collect::<Result<_, _>>()?,
            next_cursor: page.next_cursor.clone(),
        })
    }
}

/// `listDocuments`: live notes, the most recently changed first; with `q`
/// (1 to 200 characters) only those with every term in the title or the
/// body, best match first; with `target_kind` and `target_id` (together or
/// neither) only those linked to that goal, folder or task. 20 a page by
/// default; a `limit` outside 1 to 100 is cut to it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerNoteQuery {
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default)]
    pub target_kind: Option<String>,
    #[serde(default)]
    pub target_id: Option<String>,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<u32>,
}

impl PlannerNoteQuery {
    pub fn to_domain(&self) -> Result<NoteListQuery, DomainError> {
        let mut issues = Issues::default();
        let target_kind = self
            .target_kind
            .as_deref()
            .and_then(|text| target_kind(&mut issues, "/target_kind".into(), text));
        let target_id = self
            .target_id
            .as_deref()
            .and_then(|text| issues.id("/target_id", text));
        issues.finish(NoteListQuery {
            q: self.q.clone(),
            target_kind,
            target_id,
            cursor: self.cursor.clone(),
            limit: self.limit,
        })
    }
}

/// A goal, folder or task to link a note to: `target_kind` `goal`,
/// `project` or `task`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerNoteLinkTarget {
    pub target_kind: String,
    pub target_id: String,
}

impl PlannerNoteLinkTarget {
    fn read(&self, issues: &mut Issues, prefix: &str) -> Option<LinkTarget> {
        let kind = target_kind(issues, format!("{prefix}/target_kind"), &self.target_kind);
        let id = issues.id(&format!("{prefix}/target_id"), &self.target_id);
        Some(LinkTarget {
            kind: kind?,
            id: id?,
        })
    }

    /// The target of `planner_add_note_link`.
    pub fn to_domain(&self) -> Result<LinkTarget, DomainError> {
        let mut issues = Issues::default();
        let target = self.read(&mut issues, "");
        match target {
            Some(target) => issues.finish(target),
            None => Err(DomainError::ValidationFailed(issues.0)),
        }
    }
}

/// `createDocument`: a manual note at version 1. The title has 1 to 200
/// characters and is not blank; the body (default empty) at most 65,536;
/// `sensitivity` defaults to `P2` and `llm_allowed` to false; up to 50
/// links, each target once.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerNoteCreate {
    pub title: String,
    #[serde(default)]
    pub body_md: Option<String>,
    #[serde(default)]
    pub sensitivity: Option<String>,
    #[serde(default)]
    pub llm_allowed: Option<bool>,
    #[serde(default)]
    pub links: Vec<PlannerNoteLinkTarget>,
}

impl PlannerNoteCreate {
    pub fn to_domain(&self) -> Result<NoteCreate, DomainError> {
        let mut issues = Issues::default();
        let sensitivity = sensitivity(&mut issues, self.sensitivity.as_deref());
        let links = self
            .links
            .iter()
            .enumerate()
            .filter_map(|(index, link)| link.read(&mut issues, &format!("/links/{index}")))
            .collect();
        issues.finish(NoteCreate {
            title: self.title.clone(),
            body_md: self.body_md.clone(),
            sensitivity,
            llm_allowed: self.llm_allowed,
            links,
        })
    }
}

/// `updateDocument`: only the fields present change, and any change moves
/// the version (so earlier AI usage of the note becomes stale). A patch
/// without fields changes nothing and keeps the version.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerNotePatch {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub body_md: Option<String>,
    #[serde(default)]
    pub sensitivity: Option<String>,
    #[serde(default)]
    pub llm_allowed: Option<bool>,
}

impl PlannerNotePatch {
    pub fn to_domain(&self) -> Result<NotePatch, DomainError> {
        let mut issues = Issues::default();
        let sensitivity = sensitivity(&mut issues, self.sensitivity.as_deref());
        issues.finish(NotePatch {
            title: self.title.clone(),
            body_md: self.body_md.clone(),
            sensitivity,
            llm_allowed: self.llm_allowed,
        })
    }
}

/// One AI call a note was sent to: what went, by hashes and size only (the
/// text is never kept). `status` is the run's: `pending`, `succeeded`,
/// `failed`, `budget_exceeded` or `cancelled`. `stale`: the note's version
/// moved since (an edit or a link change).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerNoteAiUsage {
    pub id: String,
    pub agent_run_id: String,
    pub purpose: String,
    pub prompt_id_version: String,
    pub status: &'static str,
    pub provider: String,
    pub model: String,
    pub document_version: u32,
    pub body_hash: String,
    pub section_hashes: Vec<String>,
    pub sent_bytes: u32,
    pub stale: bool,
    pub created_at: String,
}

impl From<&NoteAiUsageEntry> for PlannerNoteAiUsage {
    fn from(entry: &NoteAiUsageEntry) -> Self {
        let usage = &entry.usage;
        let record = &usage.record;
        Self {
            id: record.id.to_string(),
            agent_run_id: record.agent_run_id.to_string(),
            purpose: record.purpose.clone(),
            prompt_id_version: usage.prompt_id_version.clone(),
            status: usage.status.as_str(),
            provider: usage.provider.clone(),
            model: usage.model.clone(),
            document_version: record.document_version.get(),
            body_hash: record.body_hash.clone(),
            section_hashes: record.section_hashes.clone(),
            sent_bytes: record.sent_bytes,
            stale: entry.stale,
            created_at: record.created_at.to_rfc3339(),
        }
    }
}

/// One page of `planner_list_note_ai_usage`, newest first; `next_cursor` is
/// null on the last.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerNoteAiUsagePage {
    pub items: Vec<PlannerNoteAiUsage>,
    pub next_cursor: Option<String>,
}

impl From<&Page<NoteAiUsageEntry>> for PlannerNoteAiUsagePage {
    fn from(page: &Page<NoteAiUsageEntry>) -> Self {
        Self {
            items: page.items.iter().map(PlannerNoteAiUsage::from).collect(),
            next_cursor: page.next_cursor.clone(),
        }
    }
}

/// `listDocumentAiUsage` paging: 20 a page by default; a `limit` outside 1
/// to 100 is cut to it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerNoteAiUsageQuery {
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<u32>,
}

impl From<&PlannerNoteAiUsageQuery> for PageQuery {
    fn from(query: &PlannerNoteAiUsageQuery) -> Self {
        Self {
            cursor: query.cursor.clone(),
            limit: query.limit,
        }
    }
}
