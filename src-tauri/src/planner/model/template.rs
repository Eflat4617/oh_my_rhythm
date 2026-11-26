//! Payloads of the commands that make and keep templates, the fork's
//! (DECISIONS D30): saving the approved plan of a goal as a template,
//! renaming one and deleting one. A template answers as `PlannerTemplate`,
//! the catalog's shape (`intake.rs`).
use ohmydate_app::templates::TemplateSave;
use ohmydate_domain::{DomainError, Id};
use serde::Deserialize;

/// `planner_save_template` argument `template`: the goal whose approved
/// plan becomes a template, and its name (1–200 characters once trimmed; the
/// goal's title when left out or null).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerTemplateSave {
    pub goal_id: String,
    #[serde(default)]
    pub name: Option<String>,
}

impl PlannerTemplateSave {
    pub fn to_domain(&self) -> Result<TemplateSave, DomainError> {
        let goal_id = Id::parse(&self.goal_id)
            .ok_or_else(|| DomainError::invalid("/goal_id", "expected a UUIDv7 id"))?;
        Ok(TemplateSave {
            goal_id,
            name: self.name.clone(),
        })
    }
}
