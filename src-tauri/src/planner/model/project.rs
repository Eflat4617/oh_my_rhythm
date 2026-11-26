//! Payloads of the folder commands (PHASE3-PLAN B8, SERVER-SPEC §3.4): the
//! contract's projects, which the screen calls 폴더. The Inbox (`kind`
//! `inbox`) is the one folder a task without a folder goes to; it can be
//! renamed but never archived. Archiving moves or deletes no task, and there
//! is no way to delete a folder.
use ohmydate_app::projects::ProjectPatch;
use ohmydate_app::{Page, PageQuery};
use ohmydate_domain::{DomainError, Id, Project};
use serde::{Deserialize, Serialize};

/// A folder id given as a command argument.
pub fn project_id(text: &str) -> Result<Id, DomainError> {
    Id::parse(text).ok_or_else(|| DomainError::invalid("id", "expected a UUIDv7 id"))
}

/// A folder: `kind` `inbox` or `normal`; an archived one keeps its tasks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerProject {
    pub id: String,
    pub title: String,
    pub kind: &'static str,
    pub archived: bool,
    pub version: u32,
    pub created_at: String,
    pub updated_at: String,
}

impl From<&Project> for PlannerProject {
    fn from(project: &Project) -> Self {
        Self {
            id: project.id.to_string(),
            title: project.title.clone(),
            kind: project.kind.as_str(),
            archived: project.archived,
            version: project.version.get(),
            created_at: project.created_at.to_rfc3339(),
            updated_at: project.updated_at.to_rfc3339(),
        }
    }
}

/// One page of `planner_list_projects`: every folder, archived ones
/// included, oldest first (so the Inbox leads the first page);
/// `next_cursor` is null on the last.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerProjectPage {
    pub items: Vec<PlannerProject>,
    pub next_cursor: Option<String>,
}

impl From<&Page<Project>> for PlannerProjectPage {
    fn from(page: &Page<Project>) -> Self {
        Self {
            items: page.items.iter().map(PlannerProject::from).collect(),
            next_cursor: page.next_cursor.clone(),
        }
    }
}

/// `listProjects` paging: 20 a page by default, 1 to 100.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerProjectQuery {
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<u32>,
}

impl From<&PlannerProjectQuery> for PageQuery {
    fn from(query: &PlannerProjectQuery) -> Self {
        Self {
            cursor: query.cursor.clone(),
            limit: query.limit,
        }
    }
}

/// `createProject`: a normal folder; the title has 1 to 200 characters and
/// is not blank.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerProjectCreate {
    pub title: String,
}

/// `updateProject`: rename, archive (`archived: true`) or bring back
/// (`archived: false`). An archived folder is renamed only by the patch that
/// brings it back; a patch without fields changes nothing and keeps the
/// version.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerProjectPatch {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub archived: Option<bool>,
}

impl From<&PlannerProjectPatch> for ProjectPatch {
    fn from(patch: &PlannerProjectPatch) -> Self {
        Self {
            title: patch.title.clone(),
            archived: patch.archived,
        }
    }
}
