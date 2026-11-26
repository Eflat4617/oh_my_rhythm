//! Payloads of the estimation commands (PHASE3-PLAN B11, SERVER-SPEC §3.14,
//! §6.6, DECISIONS D28): "내 패턴" with its groups and samples, leaving a
//! sample out of learning, a reset, the estimate a user states for one task
//! and the estimate every `PlannerTask` carries. The core's English method
//! descriptions (the profile's and each group's `method`) are not sent: the
//! screen words the numbers (`shrinkage_k`, `outlier_z_threshold`, counts,
//! ratios and confidences), as the plan payloads send codes.
use std::collections::BTreeMap;

use ohmydate_app::estimation::{
    self, EstimationProfile, EstimationReset, ProfileGroup, ProfileItem, ResetScope,
    TaskEstimateInput,
};
use ohmydate_app::{tasks, AppError, Unit};
use ohmydate_domain::{DomainError, Estimate, Id};
use serde::{Deserialize, Serialize};

use super::Issues;

/// An estimation sample id given as a command argument.
pub fn feedback_id(text: &str) -> Result<Id, DomainError> {
    Id::parse(text).ok_or_else(|| DomainError::invalid("id", "expected a UUIDv7 id"))
}

/// An estimate in minutes on the five-minute grid: P50 (as likely shorter
/// as longer) and P90 (rarely longer). `method` `personal` (the user's own,
/// or a base corrected by learning), `template`, `llm` or `prior`;
/// `confidence` 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct PlannerEstimateValue {
    pub p50_minutes: u32,
    pub p90_minutes: u32,
    pub method: &'static str,
    pub confidence: f64,
}

impl From<&Estimate> for PlannerEstimateValue {
    fn from(estimate: &Estimate) -> Self {
        Self {
            p50_minutes: estimate.p50_minutes,
            p90_minutes: estimate.p90_minutes,
            method: estimate.method.as_str(),
            confidence: estimate.confidence,
        }
    }
}

/// A task's current estimate, the one plans, Today and replanning read,
/// and its `base`: the estimate the approval or the user gave, which
/// learning corrects. The current estimate is the base with the learned
/// correction of the task's template or step kind, or the base itself. A
/// form that changes the estimate starts from the base: stating the
/// corrected numbers would apply the correction twice.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct PlannerTaskEstimate {
    #[serde(flatten)]
    pub current: PlannerEstimateValue,
    pub base: PlannerEstimateValue,
}

impl PlannerTaskEstimate {
    /// The task's estimate, `None` without one (a task no approval made and
    /// nobody estimated). Rows without a base take the current one as base.
    pub fn read(unit: &Unit<'_>, task_id: &Id) -> Result<Option<Self>, AppError> {
        let Some(current) = estimation::current(unit, task_id)? else {
            return Ok(None);
        };
        let base = ohmydate_store::estimates::base(unit.connection, task_id)?;
        Ok(Some(Self {
            current: PlannerEstimateValue::from(&current),
            base: PlannerEstimateValue::from(base.as_ref().unwrap_or(&current)),
        }))
    }
}

/// `planner_set_task_estimate` argument `estimate`: P50 1 to 100,000
/// minutes, P90 from P50 to 100,000 or left out for the usual spread. Both
/// go up to the five-minute grid.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerTaskEstimateInput {
    pub p50_minutes: i64,
    #[serde(default)]
    pub p90_minutes: Option<i64>,
}

impl From<&PlannerTaskEstimateInput> for TaskEstimateInput {
    fn from(input: &PlannerTaskEstimateInput) -> Self {
        Self {
            p50_minutes: input.p50_minutes,
            p90_minutes: input.p90_minutes,
        }
    }
}

/// A group's ratio statistics: actual focus over the estimated P50, the
/// mean and spread of its logarithm, and the P50 and P90 ratios learning
/// applies (shrunk toward 1 by `shrinkage_k`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct PlannerEstimationGroupStats {
    pub sample_count: u32,
    pub log_ratio_mean: f64,
    pub log_ratio_std_dev: f64,
    pub p50_ratio: f64,
    pub p90_ratio: f64,
}

/// One group of "내 패턴" with samples: the tasks of one template
/// (`dimension` `template`, `key` `template:<id>`) or of one step kind
/// (`kind`, `kind:<prep|work|review|buffer>`). `confidence` is n / (n + k).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerEstimationGroup {
    pub dimension: &'static str,
    pub key: String,
    pub template_id: Option<String>,
    pub task_kind: Option<&'static str>,
    pub stats: PlannerEstimationGroupStats,
    pub sample_count: u32,
    pub confidence: f64,
}

impl From<&ProfileGroup> for PlannerEstimationGroup {
    fn from(group: &ProfileGroup) -> Self {
        Self {
            dimension: group.dimension.as_str(),
            key: group.key.clone(),
            template_id: group.template_id.as_ref().map(Id::to_string),
            task_kind: group.task_kind.map(|kind| kind.as_str()),
            stats: PlannerEstimationGroupStats {
                sample_count: group.stats.sample_count,
                log_ratio_mean: group.stats.log_ratio_mean,
                log_ratio_std_dev: group.stats.log_ratio_std_dev,
                p50_ratio: group.stats.p50_ratio,
                p90_ratio: group.stats.p90_ratio,
            },
            sample_count: group.sample_count,
            confidence: group.confidence,
        }
    }
}

/// One learning sample, which a review left: the task's estimated P50
/// against its actual focus, both in minutes, and their `ratio` (0 when
/// either is 0). `quality` is `ok`, or `outlier` when the sample cannot
/// count or its `z_score` within its group is beyond the threshold.
/// `task_title` is `None` once the task was deleted. `version` is what
/// `planner_update_estimation_feedback` takes.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerEstimationItem {
    pub feedback_id: String,
    pub task_id: String,
    pub task_title: Option<String>,
    pub template_id: Option<String>,
    pub task_kind: Option<&'static str>,
    pub estimated_p50: i64,
    pub actual_focus_min: i64,
    pub ratio: f64,
    pub z_score: f64,
    pub quality: &'static str,
    pub excluded: bool,
    pub created_at: String,
    pub version: u32,
}

/// Task titles read once per command.
#[derive(Default)]
struct Titles(BTreeMap<Id, Option<String>>);

impl Titles {
    fn of(&mut self, unit: &Unit<'_>, id: &Id) -> Result<Option<String>, AppError> {
        if let Some(title) = self.0.get(id) {
            return Ok(title.clone());
        }
        let title = tasks::get(unit, id)?.map(|task| task.title);
        self.0.insert(id.clone(), title.clone());
        Ok(title)
    }
}

impl PlannerEstimationItem {
    /// The sample as the commands return it, its task's title read on
    /// `unit`'s connection.
    pub fn read(unit: &Unit<'_>, item: &ProfileItem) -> Result<Self, AppError> {
        Self::with_title(unit, item, &mut Titles::default())
    }

    fn with_title(
        unit: &Unit<'_>,
        item: &ProfileItem,
        titles: &mut Titles,
    ) -> Result<Self, AppError> {
        Ok(Self {
            feedback_id: item.feedback_id.to_string(),
            task_id: item.task_id.to_string(),
            task_title: titles.of(unit, &item.task_id)?,
            template_id: item.template_id.as_ref().map(Id::to_string),
            task_kind: item.task_kind.map(|kind| kind.as_str()),
            estimated_p50: item.estimated_p50,
            actual_focus_min: item.actual_focus_min,
            ratio: item.ratio,
            z_score: item.z_score,
            quality: item.quality.as_str(),
            excluded: item.excluded,
            created_at: item.created_at.to_rfc3339(),
            version: item.version.get(),
        })
    }
}

/// "내 패턴": the samples that count (`sample_count`) and the owner's
/// confidence n / (n + k); the shrinkage `shrinkage_k` (5) and the outlier
/// threshold `outlier_z_threshold` (2.5); the template and kind groups with
/// samples, by key, at most 200; the samples, newest first, at most 2,000.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerEstimationProfile {
    pub generated_at: String,
    pub sample_count: u32,
    pub confidence: f64,
    pub shrinkage_k: u32,
    pub outlier_z_threshold: f64,
    pub groups: Vec<PlannerEstimationGroup>,
    pub items: Vec<PlannerEstimationItem>,
}

impl PlannerEstimationProfile {
    /// The profile as the commands return it, task titles read on `unit`'s
    /// connection.
    pub fn read(unit: &Unit<'_>, profile: &EstimationProfile) -> Result<Self, AppError> {
        let mut titles = Titles::default();
        Ok(Self {
            generated_at: profile.generated_at.to_rfc3339(),
            sample_count: profile.sample_count,
            confidence: profile.confidence,
            shrinkage_k: profile.shrinkage_k,
            outlier_z_threshold: profile.outlier_z_threshold,
            groups: profile
                .groups
                .iter()
                .map(PlannerEstimationGroup::from)
                .collect(),
            items: profile
                .items
                .iter()
                .map(|item| PlannerEstimationItem::with_title(unit, item, &mut titles))
                .collect::<Result<_, _>>()?,
        })
    }
}

/// `planner_update_estimation_feedback` argument `patch`: `excluded` true
/// leaves the sample out of learning, false takes it back.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerEstimationFeedbackPatch {
    pub excluded: bool,
}

/// `planner_reset_estimation` argument `reset`: `scope` `all` forgets every
/// sample; `template` forgets the samples of one template's tasks and needs
/// `template_id`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerEstimationReset {
    pub scope: String,
    #[serde(default)]
    pub template_id: Option<String>,
}

impl PlannerEstimationReset {
    pub fn to_domain(&self) -> Result<EstimationReset, DomainError> {
        let mut issues = Issues::default();
        let scope = ResetScope::parse(&self.scope);
        if scope.is_none() {
            issues.push("/scope", "scope must be template or all");
        }
        let template_id = self
            .template_id
            .as_deref()
            .and_then(|text| issues.id("/template_id", text));
        // Without an issue the scope parsed.
        issues
            .finish(scope.map(|scope| EstimationReset { scope, template_id }))?
            .ok_or_else(|| DomainError::invalid("/scope", "scope must be template or all"))
    }
}
