//! Estimation learning: "내 패턴", sample exclusion, reset, the quiet refresh
//! after a review, and the estimate a user states for one task (SERVER-SPEC
//! §3.14, §6.6; reference: `EstimationService`, `computeRefresh` and
//! `buildProfile` in `services/api/src/application/estimation-service.ts`
//! and `PgEstimationStore`).
//!
//! Every change recomputes from scratch in the caller's write transaction:
//! the newest [`MAX_LEARNING_FEEDBACK_ROWS`] samples are classified
//! ([`classify_samples`]), changed qualities are written, every open task's
//! current estimate becomes its personal estimate from its latest base
//! ([`personal_estimate`]; a change retires the current row and adds a new
//! one that is not a base), and live templates' learned statistics follow.
//!
//! Fork changes (PHASE3-PLAN §2.6): a task's context (template, step kind)
//! is its `task_step` row, written by approval; learning starts from the
//! task's latest base row (`estimate.is_base`), so the estimate a user
//! states ([`set_task_estimate`]) becomes the new base; a reset forgets
//! samples by soft delete (DECISIONS D12).

use std::collections::BTreeMap;

use ohmydate_domain::{
    ClassifiedSample, ColdStartEstimate, DomainError, ESTIMATION_PRIORS_VERSION, ESTIMATOR_VERSION,
    Estimate, EstimateMethod, EstimationFeedback, EstimationSample, FeedbackQuality,
    GroupCorrection, GroupKey, Id, Instant, MAX_ESTIMATE_MINUTES, OUTLIER_Z_THRESHOLD,
    PersonalEstimate, SHRINKAGE_K, StepKind, TemplateStats, Version, classify_samples,
    correction_for, group_corrections, personal_estimate, profile_confidence, stated_estimate,
};
use ohmydate_store::{estimates, feedback, task_steps, templates};

use crate::{AppError, Unit, tasks};

/// The newest samples learning reads (the reference's FU-64 bound). Older
/// ones no longer count.
pub const MAX_LEARNING_FEEDBACK_ROWS: u32 = 2_000;
/// Most samples a profile lists, newest first.
pub const MAX_PROFILE_ITEMS: usize = 2_000;
/// Most groups a profile lists.
pub const MAX_PROFILE_GROUPS: usize = 200;
/// Two estimates whose confidence differs by less are the same.
const CONFIDENCE_TOLERANCE: f64 = 1e-6;

/// The profile's description of the method (`PROFILE_METHOD`).
#[must_use]
pub fn profile_method() -> String {
    format!(
        "{ESTIMATOR_VERSION}: {ESTIMATION_PRIORS_VERSION} log-normal priors + shrinkage \
         k={SHRINKAGE_K}, |z|>{OUTLIER_Z_THRESHOLD} outliers"
    )
}

/// What learning knows of a task: the template the user confirmed for its
/// intake and its step's kind. Tasks no approval made have neither and
/// learn only in the owner-wide group, which is never applied.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskContext {
    pub template_id: Option<Id>,
    pub kind: Option<StepKind>,
}

/// An open task (live, not done, with a current estimate): its latest base
/// and its current estimate.
#[derive(Debug, Clone, PartialEq)]
pub struct EstimatedTask {
    pub task_id: Id,
    pub base: Estimate,
    pub current: Estimate,
}

/// Everything one refresh reads (`EstimationSnapshot`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snapshot {
    /// The newest samples, oldest first, plus a changed sample outside the
    /// window (only for the answer: [`compute_refresh`] reads the window).
    pub feedback: Vec<EstimationFeedback>,
    pub contexts: BTreeMap<Id, TaskContext>,
    pub tasks: Vec<EstimatedTask>,
    /// Live templates, by id.
    pub template_ids: Vec<Id>,
}

/// A task's new current estimate.
#[derive(Debug, Clone, PartialEq)]
pub struct EstimateChange {
    pub task_id: Id,
    /// The current row it replaces.
    pub current_id: Id,
    pub result: PersonalEstimate,
}

/// A live template's learned statistics: `None` when no sample of it
/// counts (learned statistics are then cleared, others kept).
#[derive(Debug, Clone, PartialEq)]
pub struct TemplateStatsChange {
    pub template_id: Id,
    pub stats: Option<TemplateStats>,
}

/// What one refresh writes (`EstimationRefreshPlan`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RefreshPlan {
    /// Samples whose quality changes.
    pub qualities: Vec<(Id, FeedbackQuality)>,
    pub estimates: Vec<EstimateChange>,
    /// One entry per live template, by id.
    pub template_stats: Vec<TemplateStatsChange>,
}

fn samples(snapshot: &Snapshot) -> Vec<EstimationSample> {
    snapshot
        .feedback
        .iter()
        .map(|row| {
            let context = snapshot.contexts.get(&row.task_id);
            EstimationSample {
                id: row.id.clone(),
                task_id: row.task_id.clone(),
                template_id: context.and_then(|context| context.template_id.clone()),
                kind: context.and_then(|context| context.kind),
                estimated_p50: row.estimated_p50,
                actual_focus_min: row.actual_focus_min,
                excluded: row.excluded,
                created_at: row.created_at,
            }
        })
        .collect()
}

fn value_of(estimate: &Estimate) -> ColdStartEstimate {
    ColdStartEstimate {
        p50_minutes: estimate.p50_minutes,
        p90_minutes: estimate.p90_minutes,
        method: estimate.method,
        confidence: estimate.confidence,
    }
}

fn same_estimate(current: &Estimate, next: &ColdStartEstimate) -> bool {
    current.p50_minutes == next.p50_minutes
        && current.p90_minutes == next.p90_minutes
        && current.method == next.method
        && (current.confidence - next.confidence).abs() < CONFIDENCE_TOLERANCE
}

/// What a refresh of `snapshot` writes (`computeRefresh`): reclassified
/// samples, every open task's personal estimate where it differs from the
/// current one (P50, P90, method, or confidence by 1e-6 or more), and each
/// live template's learned statistics (`{sampleCount, meanRatio = the shrunk
/// P50 ratio, p90Ratio}`).
#[must_use]
pub fn compute_refresh(snapshot: &Snapshot) -> RefreshPlan {
    let classified = classify_samples(&samples(snapshot));
    let corrections = group_corrections(&classified);
    let stored: BTreeMap<&Id, FeedbackQuality> = snapshot
        .feedback
        .iter()
        .map(|row| (&row.id, row.quality))
        .collect();
    let qualities = classified
        .iter()
        .filter(|sample| {
            stored
                .get(&sample.sample.id)
                .is_some_and(|quality| *quality != sample.quality)
        })
        .map(|sample| (sample.sample.id.clone(), sample.quality))
        .collect();
    let estimates = snapshot
        .tasks
        .iter()
        .filter_map(|task| {
            let context = snapshot
                .contexts
                .get(&task.task_id)
                .cloned()
                .unwrap_or_default();
            let correction =
                correction_for(&corrections, context.template_id.as_ref(), context.kind);
            let result = personal_estimate(&value_of(&task.base), correction);
            (!same_estimate(&task.current, &result.estimate)).then(|| EstimateChange {
                task_id: task.task_id.clone(),
                current_id: task.current.id.clone(),
                result,
            })
        })
        .collect();
    let template_stats = snapshot
        .template_ids
        .iter()
        .map(|template_id| {
            let key = GroupKey::Template(template_id.clone());
            let stats = corrections
                .iter()
                .find(|correction| correction.key == key && correction.sample_count > 0)
                .map(|correction| TemplateStats {
                    sample_count: Some(correction.sample_count),
                    mean_ratio: Some(correction.p50_ratio),
                    p90_ratio: Some(correction.p90_ratio),
                    learned: true,
                });
            TemplateStatsChange {
                template_id: template_id.clone(),
                stats,
            }
        })
        .collect();
    RefreshPlan {
        qualities,
        estimates,
        template_stats,
    }
}

/// A profile group's dimension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GroupDimension {
    Template,
    Kind,
}

impl GroupDimension {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            GroupDimension::Template => "template",
            GroupDimension::Kind => "kind",
        }
    }
}

/// A group's ratio statistics (`EstimationProfileGroup.stats`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GroupStats {
    pub sample_count: u32,
    pub log_ratio_mean: f64,
    pub log_ratio_std_dev: f64,
    pub p50_ratio: f64,
    pub p90_ratio: f64,
}

/// One template or kind group of "내 패턴" (`EstimationProfileGroup`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileGroup {
    pub dimension: GroupDimension,
    /// `template:<id>` or `kind:<kind>`.
    pub key: String,
    pub template_id: Option<Id>,
    pub task_kind: Option<StepKind>,
    pub stats: GroupStats,
    pub sample_count: u32,
    /// n / (n + k).
    pub confidence: f64,
    /// "shrinkage k=5 toward the template prior" (English, as the reference).
    pub method: String,
}

/// One sample of "내 패턴" (`EstimationProfileItem`).
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileItem {
    pub feedback_id: Id,
    pub task_id: Id,
    pub template_id: Option<Id>,
    pub task_kind: Option<StepKind>,
    pub estimated_p50: i64,
    pub actual_focus_min: i64,
    pub ratio: f64,
    pub z_score: f64,
    /// `ok` or `outlier` as learning sees the sample now.
    pub quality: FeedbackQuality,
    pub excluded: bool,
    pub created_at: Instant,
    /// The exclusion's If-Match.
    pub version: Version,
}

/// "내 패턴" (`EstimationProfile`): what the learning knows, with the
/// numbers behind it.
#[derive(Debug, Clone, PartialEq)]
pub struct EstimationProfile {
    pub generated_at: Instant,
    /// Samples that count.
    pub sample_count: u32,
    /// n / (n + k) over them.
    pub confidence: f64,
    pub method: String,
    pub shrinkage_k: u32,
    pub outlier_z_threshold: f64,
    /// Template and kind groups with samples, by key, at most
    /// [`MAX_PROFILE_GROUPS`].
    pub groups: Vec<ProfileGroup>,
    /// Newest first, at most [`MAX_PROFILE_ITEMS`].
    pub items: Vec<ProfileItem>,
}

fn group_of(correction: &GroupCorrection) -> Option<ProfileGroup> {
    let (dimension, template_id, task_kind) = match &correction.key {
        GroupKey::Template(id) => (GroupDimension::Template, Some(id.clone()), None),
        GroupKey::Kind(kind) => (GroupDimension::Kind, None, Some(*kind)),
        GroupKey::All => return None,
    };
    (correction.sample_count > 0).then(|| ProfileGroup {
        dimension,
        key: correction.key.as_string(),
        template_id,
        task_kind,
        stats: GroupStats {
            sample_count: correction.sample_count,
            log_ratio_mean: correction.log_ratio_mean,
            log_ratio_std_dev: correction.log_ratio_std_dev,
            p50_ratio: correction.p50_ratio,
            p90_ratio: correction.p90_ratio,
        },
        sample_count: correction.sample_count,
        confidence: profile_confidence(correction.sample_count as usize),
        method: format!(
            "shrinkage k={SHRINKAGE_K} toward the {} prior",
            dimension.as_str()
        ),
    })
}

fn item_of(sample: &ClassifiedSample, row: &EstimationFeedback) -> ProfileItem {
    ProfileItem {
        feedback_id: row.id.clone(),
        task_id: row.task_id.clone(),
        template_id: sample.sample.template_id.clone(),
        task_kind: sample.sample.kind,
        estimated_p50: row.estimated_p50,
        actual_focus_min: row.actual_focus_min,
        ratio: sample.ratio,
        z_score: sample.z_score,
        quality: sample.quality,
        excluded: row.excluded,
        created_at: row.created_at,
        version: row.version,
    }
}

/// The profile of `snapshot` (`buildProfile`).
#[must_use]
pub fn build_profile(snapshot: &Snapshot, now: Instant) -> EstimationProfile {
    let classified = classify_samples(&samples(snapshot));
    let rows: BTreeMap<&Id, &EstimationFeedback> =
        snapshot.feedback.iter().map(|row| (&row.id, row)).collect();
    let groups = group_corrections(&classified)
        .iter()
        .filter_map(group_of)
        .take(MAX_PROFILE_GROUPS)
        .collect();
    let counted = classified.iter().filter(|sample| sample.counted).count();
    let items = classified
        .iter()
        .rev()
        .take(MAX_PROFILE_ITEMS)
        .filter_map(|sample| rows.get(&sample.sample.id).map(|row| item_of(sample, row)))
        .collect();
    EstimationProfile {
        generated_at: now,
        sample_count: u32::try_from(counted).unwrap_or(u32::MAX),
        confidence: profile_confidence(counted),
        method: profile_method(),
        shrinkage_k: SHRINKAGE_K,
        outlier_z_threshold: OUTLIER_Z_THRESHOLD,
        groups,
        items,
    }
}

/// Reads what learning sees. `include` adds a sample older than the window
/// (for the answer to its own change).
fn snapshot(unit: &Unit<'_>, include: Option<&Id>) -> Result<Snapshot, AppError> {
    let mut rows = feedback::window(unit.connection, MAX_LEARNING_FEEDBACK_ROWS)?;
    if let Some(id) = include
        && !rows.iter().any(|row| &row.id == id)
        && let Some(row) = feedback::get(unit.connection, id)?
    {
        rows.push(row);
        rows.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
    }
    let tasks: Vec<EstimatedTask> = estimates::open_with_bases(unit.connection)?
        .into_iter()
        .map(|(current, base)| EstimatedTask {
            task_id: current.task_id.clone(),
            base,
            current,
        })
        .collect();
    let mut task_ids: Vec<Id> = rows
        .iter()
        .map(|row| row.task_id.clone())
        .chain(tasks.iter().map(|task| task.task_id.clone()))
        .collect();
    task_ids.sort();
    task_ids.dedup();
    let contexts = task_steps::of_tasks(unit.connection, &task_ids)?
        .into_iter()
        .map(|step| {
            (
                step.task_id,
                TaskContext {
                    template_id: step.template_id,
                    kind: Some(step.kind),
                },
            )
        })
        .collect();
    Ok(Snapshot {
        feedback: rows,
        contexts,
        tasks,
        template_ids: templates::live_ids(unit.connection)?,
    })
}

fn write_plan(unit: &Unit<'_>, plan: &RefreshPlan, now: Instant) -> Result<(), AppError> {
    for (id, quality) in &plan.qualities {
        feedback::set_quality(unit.connection, id, *quality, now)?;
    }
    for change in &plan.estimates {
        estimates::retire(unit.connection, &change.current_id, now)?;
        let estimate = change.result.estimate;
        estimates::insert(
            unit.connection,
            &Estimate {
                id: unit.ids.next_id(),
                task_id: change.task_id.clone(),
                p50_minutes: estimate.p50_minutes,
                p90_minutes: estimate.p90_minutes,
                method: estimate.method,
                confidence: estimate.confidence,
                is_current: true,
                is_base: false,
                version: Version::INITIAL,
                created_at: now,
                updated_at: now,
            },
        )?;
    }
    for change in &plan.template_stats {
        match &change.stats {
            None => {
                templates::clear_learned_stats(unit.connection, Some(&change.template_id), now)?;
            }
            Some(stats) => {
                let unchanged = templates::get(unit.connection, &change.template_id)?
                    .is_none_or(|template| template.stats == *stats);
                if !unchanged {
                    templates::set_stats(unit.connection, &change.template_id, stats, now)?;
                }
            }
        }
    }
    Ok(())
}

/// What a refresh applies first.
enum Mutation<'a> {
    Exclude {
        id: &'a Id,
        excluded: bool,
        expected: Version,
    },
    Reset {
        template_id: Option<&'a Id>,
    },
}

/// One refresh (`PgEstimationStore.refresh`): applies the mutation,
/// recomputes from the window and writes the result. Returns the snapshot
/// after the writes, with an excluded sample outside the window added.
fn refresh_with(unit: &Unit<'_>, mutation: Option<Mutation<'_>>) -> Result<Snapshot, AppError> {
    let now = unit.clock.now();
    let mut include = None;
    match mutation {
        Some(Mutation::Exclude {
            id,
            excluded,
            expected,
        }) => {
            let row = feedback::get(unit.connection, id)?
                .ok_or_else(|| DomainError::not_found("estimation feedback", id))?;
            if row.version != expected {
                return Err(DomainError::VersionConflict {
                    expected,
                    actual: Some(row.version),
                }
                .into());
            }
            feedback::set_excluded(unit.connection, id, excluded, expected.next(), now)?;
            include = Some(id);
        }
        Some(Mutation::Reset { template_id }) => {
            match template_id {
                Some(id) => feedback::forget_of_template(unit.connection, id, now)?,
                None => feedback::forget_all(unit.connection, now)?,
            };
            templates::clear_learned_stats(unit.connection, template_id, now)?;
        }
        None => {}
    }
    // The plan reads the window only (FU-88): a changed sample outside it
    // joins the snapshot after the writes, for the answer.
    let before = snapshot(unit, None)?;
    write_plan(unit, &compute_refresh(&before), now)?;
    snapshot(unit, include)
}

/// "내 패턴" (`getEstimationProfile`).
///
/// # Errors
///
/// Storage failures only.
pub fn profile(unit: &Unit<'_>) -> Result<EstimationProfile, AppError> {
    Ok(build_profile(&snapshot(unit, None)?, unit.clock.now()))
}

/// Leaves a sample out of learning or takes it back
/// (`patchEstimationFeedback`) and recomputes. The sample takes its next
/// version; the answer is its profile item after the refresh, also when it
/// is older than the window.
///
/// # Errors
///
/// 404 `estimation feedback` for an unknown or forgotten sample, then 412
/// `version_conflict` when `expected` is not its version.
pub fn set_excluded(
    unit: &Unit<'_>,
    id: &Id,
    excluded: bool,
    expected: Version,
) -> Result<ProfileItem, AppError> {
    let after = refresh_with(
        unit,
        Some(Mutation::Exclude {
            id,
            excluded,
            expected,
        }),
    )?;
    let classified = classify_samples(&samples(&after));
    let found = classified
        .iter()
        .find(|sample| &sample.sample.id == id)
        .zip(after.feedback.iter().find(|row| &row.id == id));
    found
        .map(|(sample, row)| item_of(sample, row))
        .ok_or_else(|| DomainError::not_found("estimation feedback", id).into())
}

/// What a reset forgets (`EstimationReset.scope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResetScope {
    /// The samples of one template's tasks and its learned statistics.
    Template,
    /// Every sample and all learned statistics.
    All,
}

impl ResetScope {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            ResetScope::Template => "template",
            ResetScope::All => "all",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "template" => Some(ResetScope::Template),
            "all" => Some(ResetScope::All),
            _ => None,
        }
    }
}

/// A reset (`EstimationReset`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EstimationReset {
    pub scope: ResetScope,
    /// Needed with [`ResetScope::Template`], ignored with `All`.
    pub template_id: Option<Id>,
}

/// Forgets learned corrections (`resetEstimation`): the samples of one
/// template's tasks, whatever their age, or every sample, and the learned
/// statistics with them; then recomputes, so open tasks go back to their
/// base estimates (new current rows).
///
/// # Errors
///
/// 422 `/templateId` when the scope is `template` without a template id or
/// with one that names no live template.
pub fn reset(unit: &Unit<'_>, input: &EstimationReset) -> Result<EstimationProfile, AppError> {
    let template_id = match input.scope {
        ResetScope::All => None,
        ResetScope::Template => {
            let id = input.template_id.as_ref().ok_or_else(|| {
                DomainError::invalid(
                    "/templateId",
                    "templateId is required when scope is \"template\"",
                )
            })?;
            if templates::get(unit.connection, id)?.is_none() {
                return Err(DomainError::invalid("/templateId", "unknown template").into());
            }
            Some(id)
        }
    };
    let after = refresh_with(unit, Some(Mutation::Reset { template_id }))?;
    Ok(build_profile(&after, unit.clock.now()))
}

/// The quiet refresh after a review (`refreshAfterReview`): recomputes
/// without a change and returns the sample's quality after it.
///
/// # Errors
///
/// Storage failures only.
pub fn refresh_after_review(
    unit: &Unit<'_>,
    feedback_id: &Id,
) -> Result<Option<FeedbackQuality>, AppError> {
    let after = refresh_with(unit, None)?;
    Ok(classify_samples(&samples(&after))
        .into_iter()
        .find(|sample| &sample.sample.id == feedback_id)
        .map(|sample| sample.quality))
}

/// The numbers of an estimate a user states for one task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TaskEstimateInput {
    /// 1 to [`MAX_ESTIMATE_MINUTES`].
    pub p50_minutes: i64,
    /// From `p50_minutes` to [`MAX_ESTIMATE_MINUTES`]; without it, the
    /// spread of the prior without a kind.
    pub p90_minutes: Option<i64>,
}

fn minutes(path: &str, value: i64, low: i64, message: &str) -> Result<u32, AppError> {
    if (low..=i64::from(MAX_ESTIMATE_MINUTES)).contains(&value) {
        u32::try_from(value).map_err(|_| DomainError::invalid(path, message).into())
    } else {
        Err(DomainError::invalid(path, message).into())
    }
}

/// Sets the estimate of one task (the fork's `setTaskEstimate`, DECISIONS
/// D28): a new base row, `personal` at confidence 0.5 on the grid, then a
/// refresh, so the current estimate is that base with the task's learned
/// correction. The task's version must be `expected` and does not change
/// (as promoting its description). Stating the latest base again writes
/// nothing. Returns the task's current estimate.
///
/// # Errors
///
/// 422 under `/p50Minutes` or `/p90Minutes`, then 404 `task` for an
/// unknown or deleted task, then 412 `version_conflict`.
pub fn set_task_estimate(
    unit: &Unit<'_>,
    task_id: &Id,
    input: &TaskEstimateInput,
    expected: Version,
) -> Result<Estimate, AppError> {
    let max = MAX_ESTIMATE_MINUTES;
    let p50 = minutes(
        "/p50Minutes",
        input.p50_minutes,
        1,
        &format!("p50Minutes must be between 1 and {max}"),
    )?;
    let p90 = input
        .p90_minutes
        .map(|value| {
            minutes(
                "/p90Minutes",
                value,
                i64::from(p50),
                &format!("p90Minutes must be between p50Minutes and {max}"),
            )
        })
        .transpose()?;
    let task = tasks::require_live(unit, task_id)?;
    tasks::require_version(&task, expected)?;
    let stated = stated_estimate(p50, p90);
    let latest = estimates::base(unit.connection, task_id)?;
    let restated = latest.is_some_and(|base| {
        base.method == EstimateMethod::Personal && same_estimate(&base, &stated)
    });
    if !restated {
        let now = unit.clock.now();
        if let Some(current) = estimates::current(unit.connection, task_id)? {
            estimates::retire(unit.connection, &current.id, now)?;
        }
        estimates::insert(
            unit.connection,
            &Estimate {
                id: unit.ids.next_id(),
                task_id: task_id.clone(),
                p50_minutes: stated.p50_minutes,
                p90_minutes: stated.p90_minutes,
                method: stated.method,
                confidence: stated.confidence,
                is_current: true,
                is_base: true,
                version: Version::INITIAL,
                created_at: now,
                updated_at: now,
            },
        )?;
        refresh_with(unit, None)?;
    }
    estimates::current(unit.connection, task_id)?.ok_or_else(|| {
        AppError::Store(ohmydate_store::StoreError::Corrupt {
            table: "estimate",
            column: "is_current",
        })
    })
}

/// A task's current estimate, if it has one.
///
/// # Errors
///
/// Storage failures only.
pub fn current(unit: &Unit<'_>, task_id: &Id) -> Result<Option<Estimate>, AppError> {
    Ok(estimates::current(unit.connection, task_id)?)
}

#[cfg(test)]
mod reference_tests {
    //! The TypeScript reference's outputs for seeded random snapshots
    //! (`estimation-reference.json`; how to make it: docs/planner/README.md,
    //! "Estimation learning"). Minutes and methods match exactly, ratios,
    //! z-scores and confidences within 1e-9 (SERVER-SPEC §6.6: `ln`/`exp`
    //! may differ from V8's in the last bits).

    use ohmydate_domain::{EstimateSource, cold_start_estimate, grid_minutes, prior_estimate};
    use serde_json::Value;

    use super::*;

    const REFERENCE: &str = include_str!("../tests/fixtures/estimation-reference.json");
    const ID_PREFIX: &str = "0193a8f2-6c1e-7b41-9a2e-000000";

    fn reference() -> Value {
        serde_json::from_str(REFERENCE).unwrap()
    }

    fn id(short: &Value) -> Id {
        Id::parse(&format!("{ID_PREFIX}{}", short.as_str().unwrap())).unwrap()
    }

    fn key(short: &str) -> String {
        short.replacen("template:", &format!("template:{ID_PREFIX}"), 1)
    }

    fn number(value: &Value) -> f64 {
        value.as_f64().unwrap()
    }

    fn int(value: &Value) -> i64 {
        value.as_i64().unwrap()
    }

    fn minutes(value: &Value) -> u32 {
        u32::try_from(value.as_u64().unwrap()).unwrap()
    }

    fn close(actual: f64, expected: f64, what: &str) {
        let scale = actual.abs().max(expected.abs()).max(1.0);
        assert!(
            (actual - expected).abs() <= 1e-9 * scale,
            "{what}: {actual} != {expected}"
        );
    }

    fn method(value: &Value) -> EstimateMethod {
        EstimateMethod::parse(value.as_str().unwrap()).unwrap()
    }

    fn kind(value: Option<&Value>) -> Option<StepKind> {
        value
            .and_then(Value::as_str)
            .map(|kind| StepKind::parse(kind).unwrap())
    }

    fn estimate(value: &Value, is_current: bool) -> Estimate {
        Estimate {
            id: id(&value["id"]),
            task_id: id(&value["taskId"]),
            p50_minutes: minutes(&value["p50Min"]),
            p90_minutes: minutes(&value["p90Min"]),
            method: method(&value["method"]),
            confidence: number(&value["confidence"]),
            is_current,
            is_base: !is_current,
            version: Version::INITIAL,
            created_at: Instant::from_epoch_ms(0).unwrap(),
            updated_at: Instant::from_epoch_ms(0).unwrap(),
        }
    }

    fn snapshot(value: &Value) -> Snapshot {
        let feedback = value["feedback"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                let at = Instant::from_epoch_ms(int(&row["createdAt"])).unwrap();
                EstimationFeedback {
                    id: id(&row["id"]),
                    task_id: id(&row["taskId"]),
                    estimated_p50: int(&row["estimatedP50"]),
                    actual_focus_min: int(&row["actualFocusMin"]),
                    quality: FeedbackQuality::parse(row["quality"].as_str().unwrap()).unwrap(),
                    excluded: row["excluded"].as_bool().unwrap(),
                    version: Version::new(u32::try_from(int(&row["version"])).unwrap()).unwrap(),
                    created_at: at,
                    updated_at: at,
                }
            })
            .collect();
        let contexts = value["contexts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|context| {
                (
                    id(&context["taskId"]),
                    TaskContext {
                        template_id: context.get("templateId").map(id),
                        kind: kind(context.get("kind")),
                    },
                )
            })
            .collect();
        let tasks = value["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|task| EstimatedTask {
                task_id: id(&task["taskId"]),
                base: estimate(&task["base"], false),
                current: estimate(&task["current"], true),
            })
            .collect();
        let mut template_ids: Vec<Id> = value["templateIds"]
            .as_array()
            .unwrap()
            .iter()
            .map(id)
            .collect();
        template_ids.sort();
        Snapshot {
            feedback,
            contexts,
            tasks,
            template_ids,
        }
    }

    #[test]
    fn the_grid_and_cold_starts_match_the_reference() {
        let reference = reference();
        for case in reference["grid"].as_array().unwrap() {
            assert_eq!(
                u64::from(grid_minutes(number(&case["minutes"]))),
                case["grid"].as_u64().unwrap(),
                "{case}"
            );
        }
        let cases = reference["coldStart"].as_array().unwrap();
        assert_eq!(cases.len(), 41);
        for case in cases {
            let expected = &case["result"];
            let actual = match case["source"].as_str().unwrap() {
                "prior" => prior_estimate(kind(case.get("kind"))),
                source => cold_start_estimate(
                    minutes(&case["p50"]),
                    minutes(&case["p90"]),
                    match source {
                        "user" => EstimateSource::User,
                        "template" => EstimateSource::Template,
                        _ => EstimateSource::Llm,
                    },
                ),
            };
            assert_eq!(
                (actual.p50_minutes, actual.p90_minutes, actual.method),
                (
                    minutes(&expected["p50Min"]),
                    minutes(&expected["p90Min"]),
                    method(&expected["method"])
                ),
                "{case}"
            );
            close(
                actual.confidence,
                number(&expected["confidence"]),
                "confidence",
            );
        }
    }

    #[test]
    fn refreshes_and_profiles_match_the_reference() {
        let reference = reference();
        let now = Instant::parse_rfc3339(reference["now"].as_str().unwrap()).unwrap();
        let cases = reference["refresh"].as_array().unwrap();
        assert_eq!(cases.len(), 33);
        let (mut samples, mut changes, mut outliers) = (0, 0, 0);
        for (index, case) in cases.iter().enumerate() {
            let snapshot = snapshot(&case["snapshot"]);
            samples += snapshot.feedback.len();

            let classified = classify_samples(&super::samples(&snapshot));
            let expected = case["classified"].as_array().unwrap();
            assert_eq!(classified.len(), expected.len(), "case {index}");
            for (actual, expected) in classified.iter().zip(expected) {
                assert_eq!(actual.sample.id, id(&expected["id"]), "case {index}");
                assert_eq!(
                    (actual.superseded, actual.counted),
                    (
                        expected["superseded"].as_bool().unwrap(),
                        expected["counted"].as_bool().unwrap()
                    ),
                    "case {index} {}",
                    actual.sample.id
                );
            }

            let plan = compute_refresh(&snapshot);
            let expected = &case["plan"];
            let qualities: Vec<(Id, &str)> = expected["qualities"]
                .as_array()
                .unwrap()
                .iter()
                .map(|entry| (id(&entry["id"]), entry["quality"].as_str().unwrap()))
                .collect();
            assert_eq!(
                plan.qualities
                    .iter()
                    .map(|(id, quality)| (id.clone(), quality.as_str()))
                    .collect::<Vec<_>>(),
                qualities,
                "case {index}"
            );
            let estimates = expected["estimates"].as_array().unwrap();
            assert_eq!(plan.estimates.len(), estimates.len(), "case {index}");
            changes += estimates.len();
            for (actual, expected) in plan.estimates.iter().zip(estimates) {
                let what = format!("case {index} task {}", actual.task_id);
                assert_eq!(
                    (&actual.task_id, &actual.current_id),
                    (&id(&expected["taskId"]), &id(&expected["currentId"])),
                    "{what}"
                );
                let result = actual.result.estimate;
                assert_eq!(
                    (result.p50_minutes, result.p90_minutes, result.method),
                    (
                        minutes(&expected["p50Min"]),
                        minutes(&expected["p90Min"]),
                        method(&expected["method"])
                    ),
                    "{what}"
                );
                close(result.confidence, number(&expected["confidence"]), &what);
                assert_eq!(
                    actual.result.correction.as_ref().map(GroupKey::as_string),
                    expected["correction"].as_str().map(key),
                    "{what}"
                );
            }
            let stats = expected["templateStats"].as_array().unwrap();
            assert_eq!(plan.template_stats.len(), stats.len(), "case {index}");
            for (actual, expected) in plan.template_stats.iter().zip(stats) {
                assert_eq!(actual.template_id, id(&expected["templateId"]));
                match (&actual.stats, expected["stats"].as_object()) {
                    (None, None) => {}
                    (Some(stats), Some(expected)) => {
                        assert_eq!(
                            stats.sample_count.map(u64::from),
                            expected["sampleCount"].as_u64()
                        );
                        close(
                            stats.mean_ratio.unwrap(),
                            number(&expected["meanRatio"]),
                            "mean",
                        );
                        close(
                            stats.p90_ratio.unwrap(),
                            number(&expected["p90Ratio"]),
                            "p90",
                        );
                        assert!(stats.learned);
                    }
                    other => panic!("case {index}: {other:?}"),
                }
            }

            let profile = build_profile(&snapshot, now);
            let expected = &case["profile"];
            assert_eq!(
                u64::from(profile.sample_count),
                expected["sampleCount"].as_u64().unwrap(),
                "case {index}"
            );
            close(
                profile.confidence,
                number(&expected["confidence"]),
                "confidence",
            );
            assert_eq!(profile.method, expected["method"].as_str().unwrap());
            assert_eq!(
                u64::from(profile.shrinkage_k),
                expected["shrinkageK"].as_u64().unwrap()
            );
            close(
                profile.outlier_z_threshold,
                number(&expected["outlierZThreshold"]),
                "z threshold",
            );
            assert_eq!(profile.generated_at, now);
            let groups = expected["groups"].as_array().unwrap();
            assert_eq!(profile.groups.len(), groups.len(), "case {index}");
            for (actual, expected) in profile.groups.iter().zip(groups) {
                assert_eq!(actual.key, key(expected["key"].as_str().unwrap()));
                assert_eq!(
                    actual.dimension.as_str(),
                    expected["dimension"].as_str().unwrap()
                );
                assert_eq!(actual.template_id, expected.get("templateId").map(id));
                assert_eq!(actual.task_kind, kind(expected.get("taskKind")));
                assert_eq!(actual.method, expected["method"].as_str().unwrap());
                assert_eq!(
                    u64::from(actual.sample_count),
                    expected["sampleCount"].as_u64().unwrap()
                );
                close(
                    actual.confidence,
                    number(&expected["confidence"]),
                    "confidence",
                );
                let stats = &expected["stats"];
                assert_eq!(
                    u64::from(actual.stats.sample_count),
                    stats["sampleCount"].as_u64().unwrap()
                );
                close(
                    actual.stats.log_ratio_mean,
                    number(&stats["logRatioMean"]),
                    "mean",
                );
                close(
                    actual.stats.log_ratio_std_dev,
                    number(&stats["logRatioStdDev"]),
                    "sd",
                );
                close(
                    actual.stats.p50_ratio,
                    number(&stats["p50Ratio"]),
                    "p50 ratio",
                );
                close(
                    actual.stats.p90_ratio,
                    number(&stats["p90Ratio"]),
                    "p90 ratio",
                );
            }
            let items = expected["items"].as_array().unwrap();
            assert_eq!(profile.items.len(), items.len(), "case {index}");
            let rows: BTreeMap<&Id, &EstimationFeedback> =
                snapshot.feedback.iter().map(|row| (&row.id, row)).collect();
            for (actual, expected) in profile.items.iter().zip(items) {
                let what = format!("case {index} item {}", actual.feedback_id);
                assert_eq!(actual.feedback_id, id(&expected["feedbackId"]), "{what}");
                assert_eq!(
                    actual.template_id,
                    expected.get("templateId").map(id),
                    "{what}"
                );
                assert_eq!(actual.task_kind, kind(expected.get("taskKind")), "{what}");
                close(actual.ratio, number(&expected["ratio"]), &what);
                close(actual.z_score, number(&expected["zScore"]), &what);
                assert_eq!(
                    actual.quality.as_str(),
                    expected["quality"].as_str().unwrap(),
                    "{what}"
                );
                if actual.quality == FeedbackQuality::Outlier {
                    outliers += 1;
                }
                // The copies of the sample row.
                let row = rows[&actual.feedback_id];
                assert_eq!(
                    (
                        &actual.task_id,
                        actual.estimated_p50,
                        actual.actual_focus_min,
                        actual.excluded,
                        actual.created_at,
                        actual.version
                    ),
                    (
                        &row.task_id,
                        row.estimated_p50,
                        row.actual_focus_min,
                        row.excluded,
                        row.created_at,
                        row.version
                    ),
                    "{what}"
                );
            }
        }
        // The pack is not trivial: it changes estimates and finds outliers.
        assert_eq!((samples, changes, outliers), (672, 282, 83));
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use ohmydate_domain::{
        Clock, ProblemCode, ReasonChip, ReviewOutcome, SessionReview, Task, TaskTemplate,
        TemplateSource,
    };
    use ohmydate_store::StoreError;

    use super::*;
    use crate::plans::tests::{Seed, approved_goal, count, domain, paths, read, run, seed_task};
    use crate::sessions::{self, SessionStart};
    use crate::testing::TestApp;
    use crate::today::tests::{NOW, app_at};

    /// The reference's seeded template statistics (`seedTemplate`).
    const SEEDED: TemplateStats = TemplateStats {
        sample_count: Some(3),
        mean_ratio: Some(1.1),
        p90_ratio: Some(1.4),
        learned: false,
    };

    fn code(error: &AppError) -> ProblemCode {
        domain(error).code()
    }

    /// `seedTemplate`: a system template with the seeded statistics.
    pub(crate) fn template(test: &TestApp, name: &str) -> Id {
        run(test, |unit| {
            let now = unit.clock.now();
            let id = unit.ids.next_id();
            templates::insert(
                unit.connection,
                &TaskTemplate {
                    id: id.clone(),
                    name: name.into(),
                    steps: Vec::new(),
                    stats: SEEDED,
                    source: TemplateSource::System,
                    confidence: 0.8,
                    version: Version::INITIAL,
                    created_at: now,
                    updated_at: now,
                },
            )?;
            Ok(id)
        })
        .unwrap()
    }

    fn stats_of(test: &TestApp, id: &Id) -> TemplateStats {
        read(test, |unit| Ok(templates::get(unit.connection, id)?))
            .unwrap()
            .stats
    }

    /// `linkTaskToTemplate`: the task as step `s1` (a `work` step: an
    /// approval always knows the kind) of an intake that confirmed the
    /// template.
    pub(crate) fn link(test: &TestApp, task: &Task, template: &Id) {
        run(test, |unit| {
            let now = unit.clock.now().epoch_ms();
            let goal = unit.ids.next_id();
            let session = unit.ids.next_id();
            unit.connection
                .execute(
                    "INSERT INTO goal (id, title, status, created_at, updated_at) \
                     VALUES (?1, 'linked', 'active', ?2, ?2)",
                    (goal.as_str(), now),
                )
                .map_err(StoreError::from)?;
            unit.connection
                .execute(
                    "INSERT INTO intake_session (id, goal_id, state, input, round, manual, \
                                                 template_id, created_at, updated_at) \
                     VALUES (?1, ?2, 'feasibility_check', '{\"title\":\"linked\"}', 1, 1, ?3, \
                             ?4, ?4)",
                    (session.as_str(), goal.as_str(), template.as_str(), now),
                )
                .map_err(StoreError::from)?;
            task_steps::insert(
                unit.connection,
                &ohmydate_domain::TaskStep {
                    task_id: task.id.clone(),
                    session_id: session,
                    step_key: "s1".into(),
                    kind: StepKind::Work,
                    template_id: Some(template.clone()),
                    version: Version::INITIAL,
                    created_at: unit.clock.now(),
                    updated_at: unit.clock.now(),
                },
            )?;
            Ok(())
        })
        .unwrap();
    }

    /// `seedPlanTask`: 60/60 minutes, `template` 0.6.
    fn plan_task(test: &TestApp, title: &str) -> Task {
        seed_task(
            test,
            Seed {
                title,
                estimate: Some((60, 60)),
                ..Seed::default()
            },
        )
    }

    fn current_of(test: &TestApp, task: &Task) -> Estimate {
        read(test, |unit| current(unit, &task.id)).unwrap()
    }

    fn summary(estimate: &Estimate) -> (u32, u32, EstimateMethod) {
        (estimate.p50_minutes, estimate.p90_minutes, estimate.method)
    }

    /// `reviewedSession`: a session of `focus_min` minutes ending now,
    /// completed and reviewed `partial` with a private note.
    pub(crate) fn reviewed(test: &TestApp, task: &Task, focus_min: i64) -> EstimationFeedback {
        let end = test.clock.now();
        let start = end.checked_add_ms(-focus_min * 60_000).unwrap();
        let started = run(test, |unit| {
            sessions::create(
                unit,
                &SessionStart {
                    task_id: task.id.clone(),
                    block_id: None,
                    client_started_at: start.to_rfc3339(),
                    client_id: "device-1".into(),
                },
            )
        })
        .unwrap();
        let completed = run(test, |unit| {
            sessions::complete(unit, &started.id, &end.to_rfc3339(), started.version)
        })
        .unwrap();
        run(test, |unit| {
            sessions::review(
                unit,
                &completed.id,
                &SessionReview {
                    outcome: ReviewOutcome::Partial,
                    reason_chips: vec![ReasonChip::parse("task_larger").unwrap()],
                    note: Some("private review note".into()),
                },
                completed.version,
            )
        })
        .unwrap()
    }

    fn history(test: &TestApp, task: &Task) -> Vec<(Id, bool, bool)> {
        read(test, |unit| {
            let mut statement = unit
                .connection
                .prepare(
                    "SELECT id, is_current, is_base FROM estimate WHERE task_id = ?1 \
                     ORDER BY created_at, id",
                )
                .map_err(StoreError::from)?;
            let rows = statement
                .query_map([task.id.as_str()], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, bool>(1)?,
                        row.get::<_, bool>(2)?,
                    ))
                })
                .map_err(StoreError::from)?;
            Ok(rows
                .map(|row| {
                    let (id, current, base) = row.unwrap();
                    (Id::parse(&id).unwrap(), current, base)
                })
                .collect())
        })
    }

    fn live_samples(test: &TestApp) -> i64 {
        count(test, "estimation_feedback WHERE deleted_at IS NULL")
    }

    // estimation-learning.test.ts: "session review quietly updates current
    // estimates", the learning part (the deadline-risk detection it ends
    // with is `replan::tests::learning_puts_a_sibling_at_risk_and_detection_proposes_its_time`).
    #[test]
    fn a_review_quietly_corrects_the_open_tasks_of_its_template() {
        let test = app_at(NOW);
        let report = template(&test, "Report");
        let seeded = template(&test, "Seeded");
        let worked = plan_task(&test, "Worked");
        let sibling = plan_task(&test, "Sibling");
        let unrelated = plan_task(&test, "Unrelated");
        link(&test, &worked, &report);
        link(&test, &sibling, &report);
        let before = current_of(&test, &sibling);

        let feedback = reviewed(&test, &worked, 120);
        assert_eq!(
            (
                &feedback.task_id,
                feedback.estimated_p50,
                feedback.actual_focus_min,
                feedback.quality
            ),
            (&worked.id, 60, 120, FeedbackQuality::Ok)
        );
        // Ratio 2, n = 1, k = 5: e^(ln 2 / 6) = 1.12, 67.3, then 70.
        let after = current_of(&test, &sibling);
        assert_eq!(summary(&after), (70, 70, EstimateMethod::Personal));
        assert_ne!(after.id, before.id);
        assert!((after.confidence - (0.6 + 0.3 / 6.0)).abs() < 1e-9);
        assert_eq!(
            history(&test, &sibling),
            [
                (before.id.clone(), false, true),
                (after.id.clone(), true, false)
            ]
        );
        // A task outside the template group is not corrected.
        assert_eq!(
            summary(&current_of(&test, &unrelated)),
            (60, 60, EstimateMethod::Template)
        );
        let learned = stats_of(&test, &report);
        assert_eq!(learned.sample_count, Some(1));
        assert!(learned.learned);
        // A template without samples keeps its seeded statistics.
        assert_eq!(stats_of(&test, &seeded), SEEDED);
    }

    // estimation-learning.test.ts: "profile, feedback exclusion/re-inclusion
    // and reset recompute the current estimates" (one owner per file: the
    // other owner's 404 and 422 have no counterpart; an unknown sample and
    // template stand in for them).
    #[test]
    fn the_profile_exclusion_and_reset_recompute_the_current_estimates() {
        let test = app_at(NOW);
        let essay = template(&test, "Essay");
        let worked = plan_task(&test, "Worked");
        let sibling = plan_task(&test, "Sibling");
        link(&test, &worked, &essay);
        link(&test, &sibling, &essay);
        reviewed(&test, &worked, 120);

        let body = read(&test, profile);
        assert_eq!(
            (
                body.sample_count,
                body.shrinkage_k,
                body.outlier_z_threshold
            ),
            (1, 5, 2.5)
        );
        assert_eq!(body.generated_at, test.clock.now());
        // The step's kind makes a group too (the reference's fixture has no
        // kind, so it lists the template group alone).
        let keys: Vec<&str> = body.groups.iter().map(|group| group.key.as_str()).collect();
        assert_eq!(keys, ["kind:work".to_owned(), format!("template:{essay}")]);
        let group = &body.groups[1];
        assert_eq!(
            (group.dimension, &group.template_id, group.sample_count),
            (GroupDimension::Template, &Some(essay.clone()), 1)
        );
        assert_eq!(group.method, "shrinkage k=5 toward the template prior");
        let item = body.items[0].clone();
        assert_eq!(
            (
                &item.task_id,
                &item.template_id,
                item.task_kind,
                item.estimated_p50,
                item.actual_focus_min,
                item.quality,
                item.excluded,
                item.version
            ),
            (
                &worked.id,
                &Some(essay.clone()),
                Some(StepKind::Work),
                60,
                120,
                FeedbackQuality::Ok,
                false,
                Version::INITIAL
            )
        );
        assert!((item.ratio - 2.0).abs() < 1e-12);

        let stale = run(&test, |unit| {
            set_excluded(unit, &item.feedback_id, true, Version::new(7).unwrap())
        })
        .unwrap_err();
        assert_eq!(code(&stale), ProblemCode::VersionConflict);
        let excluded = run(&test, |unit| {
            set_excluded(unit, &item.feedback_id, true, Version::INITIAL)
        })
        .unwrap();
        assert_eq!(
            (
                &excluded.feedback_id,
                excluded.excluded,
                excluded.version.get()
            ),
            (&item.feedback_id, true, 2)
        );
        assert_eq!(
            summary(&current_of(&test, &sibling)),
            (60, 60, EstimateMethod::Template)
        );
        assert_eq!(read(&test, profile).sample_count, 0);

        let included = run(&test, |unit| {
            set_excluded(unit, &item.feedback_id, false, Version::new(2).unwrap())
        })
        .unwrap();
        assert_eq!((included.excluded, included.version.get()), (false, 3));
        assert_eq!(
            summary(&current_of(&test, &sibling)),
            (70, 70, EstimateMethod::Personal)
        );
        let unknown = run(&test, |unit| {
            set_excluded(unit, &unit.ids.next_id(), true, Version::INITIAL)
        })
        .unwrap_err();
        assert_eq!(code(&unknown), ProblemCode::NotFound);

        let missing = run(&test, |unit| {
            reset(
                unit,
                &EstimationReset {
                    scope: ResetScope::Template,
                    template_id: None,
                },
            )
        })
        .unwrap_err();
        assert_eq!(code(&missing), ProblemCode::ValidationFailed);
        assert_eq!(paths(&missing), ["/templateId"]);
        let unknown = run(&test, |unit| {
            reset(
                unit,
                &EstimationReset {
                    scope: ResetScope::Template,
                    template_id: Some(unit.ids.next_id()),
                },
            )
        })
        .unwrap_err();
        assert_eq!(paths(&unknown), ["/templateId"]);
        assert_eq!(current_of(&test, &sibling).p50_minutes, 70);

        let after_reset = run(&test, |unit| {
            reset(
                unit,
                &EstimationReset {
                    scope: ResetScope::Template,
                    template_id: Some(essay.clone()),
                },
            )
        })
        .unwrap();
        assert_eq!(after_reset.sample_count, 0);
        assert!(after_reset.items.is_empty());
        assert_eq!(
            summary(&current_of(&test, &sibling)),
            (60, 60, EstimateMethod::Template)
        );
        assert_eq!(stats_of(&test, &essay), TemplateStats::default());

        // scope=all forgets everything, samples without a template too.
        let loose = plan_task(&test, "Loose");
        reviewed(&test, &loose, 30);
        assert_eq!(live_samples(&test), 1);
        let after_all = run(&test, |unit| {
            reset(
                unit,
                &EstimationReset {
                    scope: ResetScope::All,
                    template_id: Some(essay.clone()),
                },
            )
        })
        .unwrap();
        assert_eq!((after_all.sample_count, after_all.items.len()), (0, 0));
        assert_eq!(live_samples(&test), 0);
    }

    // estimation-learning.test.ts (FU-48): "the intake ledger is the
    // estimator's task context: kinds resolve", for the manual approval.
    #[test]
    fn an_approval_gives_each_task_its_steps_kind_as_context() {
        let test = app_at(NOW);
        let (_, approved) = approved_goal(&test);
        let snapshot = read(&test, |unit| snapshot(unit, None));
        assert_eq!(snapshot.tasks.len(), approved.len());
        let steps = read(&test, |unit| {
            let ids: Vec<Id> = approved.iter().map(|task| task.id.clone()).collect();
            Ok(task_steps::of_tasks(unit.connection, &ids)?)
        });
        assert_eq!(steps.len(), approved.len());
        for step in &steps {
            assert_eq!(
                snapshot.contexts.get(&step.task_id),
                Some(&TaskContext {
                    template_id: None,
                    kind: Some(step.kind),
                })
            );
        }
        let kinds: Vec<StepKind> = steps.iter().map(|step| step.kind).collect();
        assert!(kinds.contains(&StepKind::Work), "{kinds:?}");
        // Every approved estimate is a base.
        for task in &approved {
            let estimate = current_of(&test, task);
            assert!(estimate.is_base && estimate.is_current);
        }
    }

    const ROWS: usize = 5_000;

    /// `seedHistory`: `ROWS` tasks with one sample each, a second apart.
    fn seed_history(test: &TestApp) -> Vec<Id> {
        run(test, |unit| {
            let project: String = unit
                .connection
                .query_row("SELECT id FROM project LIMIT 1", [], |row| row.get(0))
                .map_err(StoreError::from)?;
            let start = Instant::parse_rfc3339("2026-11-11T08:00:00Z").unwrap();
            let mut ids = Vec::with_capacity(ROWS);
            for index in 0..ROWS {
                let task = unit.ids.next_id();
                let offset = i64::try_from(index).unwrap();
                unit.connection
                    .execute(
                        "INSERT INTO task (id, project_id, title, created_at, updated_at) \
                         VALUES (?1, ?2, 't', 1, 1)",
                        (task.as_str(), &project),
                    )
                    .map_err(StoreError::from)?;
                feedback::insert(
                    unit.connection,
                    &EstimationFeedback {
                        id: unit.ids.next_id(),
                        task_id: task.clone(),
                        estimated_p50: 60,
                        actual_focus_min: 60 + (offset % 7) * 5,
                        quality: FeedbackQuality::Ok,
                        excluded: false,
                        version: Version::INITIAL,
                        created_at: start.checked_add_ms(offset * 1_000).unwrap(),
                        updated_at: start.checked_add_ms(offset * 1_000).unwrap(),
                    },
                )?;
                ids.push(task);
            }
            Ok(ids)
        })
        .unwrap()
    }

    fn oldest(test: &TestApp) -> EstimationFeedback {
        read(test, |unit| {
            let id: String = unit
                .connection
                .query_row(
                    "SELECT id FROM estimation_feedback ORDER BY created_at, id LIMIT 1",
                    [],
                    |row| row.get(0),
                )
                .map_err(StoreError::from)?;
            Ok(feedback::get(unit.connection, &Id::parse(&id).unwrap())?)
        })
        .unwrap()
    }

    // estimation-profile-bound.test.ts (FU-64): the window, the profile of a
    // long history, and the change of a sample older than the window. The
    // relative timing gate is not ported (debug builds and a shared machine
    // make it noise); the counts it checks are.
    #[test]
    fn learning_reads_only_the_newest_window_of_a_long_history() {
        let test = app_at(NOW);
        let tasks = seed_history(&test);
        let snapshot = read(&test, |unit| snapshot(unit, None));
        assert_eq!(snapshot.feedback.len(), 2_000);
        let start = Instant::parse_rfc3339("2026-11-11T08:00:00Z").unwrap();
        assert_eq!(
            snapshot.feedback[0].created_at,
            start.checked_add_ms(3_000 * 1_000).unwrap()
        );
        assert_eq!(
            snapshot.feedback[1_999].created_at,
            start.checked_add_ms(4_999 * 1_000).unwrap()
        );
        let body = read(&test, profile);
        assert_eq!((body.sample_count, body.items.len()), (2_000, 2_000));

        // A change of a sample older than the window answers with that row.
        let first = oldest(&test);
        assert_eq!(first.task_id, tasks[0]);
        let item = run(&test, |unit| {
            set_excluded(unit, &first.id, true, first.version)
        })
        .unwrap();
        assert_eq!(
            (&item.feedback_id, item.excluded, item.version),
            (&first.id, true, first.version.next())
        );
        let stored = oldest(&test);
        assert_eq!(
            (stored.excluded, stored.version),
            (true, first.version.next())
        );
        let retry = run(&test, |unit| {
            set_excluded(unit, &first.id, false, stored.version)
        })
        .unwrap();
        assert_eq!(
            (retry.excluded, retry.version),
            (false, first.version.next().next())
        );

        // FU-88: a sample outside the window never feeds a template's
        // statistics, not even in the refresh that changes it.
        let fu88 = template(&test, "FU-88 out-of-window");
        let task = read(&test, |unit| crate::tasks::get(unit, &tasks[0])).unwrap();
        link(&test, &task, &fu88);
        let current = oldest(&test);
        run(&test, |unit| {
            set_excluded(unit, &current.id, true, current.version)
        })
        .unwrap();
        let current = oldest(&test);
        run(&test, |unit| {
            set_excluded(unit, &current.id, false, current.version)
        })
        .unwrap();
        let after_change = stats_of(&test, &fu88);
        run(&test, |unit| refresh_with(unit, None).map(|_| ())).unwrap();
        assert_eq!(stats_of(&test, &fu88), after_change);
        assert_eq!(after_change, SEEDED);
    }

    #[test]
    fn a_profile_without_samples_is_empty() {
        let test = app_at(NOW);
        let body = read(&test, profile);
        assert_eq!((body.sample_count, body.confidence), (0, 0.0));
        assert!(body.groups.is_empty() && body.items.is_empty());
        assert_eq!(
            body.method,
            "estimator@1: estimation-priors@1 log-normal priors + shrinkage k=5, |z|>2.5 outliers"
        );
        // Nothing to learn writes nothing.
        let changes = || -> i64 {
            test.app
                .store()
                .read(|c| -> Result<i64, StoreError> {
                    Ok(c.query_row("SELECT total_changes()", [], |row| row.get(0))?)
                })
                .unwrap()
        };
        let before = changes();
        run(&test, |unit| refresh_with(unit, None).map(|_| ())).unwrap();
        assert_eq!(changes(), before);
    }

    fn stating(
        test: &TestApp,
        task: &Task,
        p50: i64,
        p90: Option<i64>,
    ) -> Result<Estimate, AppError> {
        let version = read(test, |unit| crate::tasks::get(unit, &task.id))
            .map_or(task.version, |task| task.version);
        run(test, |unit| {
            set_task_estimate(
                unit,
                &task.id,
                &TaskEstimateInput {
                    p50_minutes: p50,
                    p90_minutes: p90,
                },
                version,
            )
        })
    }

    // PHASE3-PLAN §2.6 (R6, DECISIONS D28).
    #[test]
    fn a_stated_estimate_is_the_tasks_new_base_and_keeps_the_tasks_version() {
        let test = app_at(NOW);
        let bare = seed_task(
            &test,
            Seed {
                estimate: None,
                ..Seed::default()
            },
        );
        let stated = stating(&test, &bare, 60, None).unwrap();
        // 60 · e^(z90 · 0.6) = 129.4.
        assert_eq!(summary(&stated), (60, 130, EstimateMethod::Personal));
        assert!((stated.confidence - 0.5).abs() < 1e-12);
        assert!(stated.is_base && stated.is_current);
        let task = read(&test, |unit| crate::tasks::get(unit, &bare.id)).unwrap();
        assert_eq!(task.version, bare.version, "the task's version stays");

        let planned = plan_task(&test, "Planned");
        let before = current_of(&test, &planned);
        let stated = stating(&test, &planned, 42, Some(100)).unwrap();
        assert_eq!(summary(&stated), (45, 100, EstimateMethod::Personal));
        assert_eq!(
            history(&test, &planned),
            [(before.id, false, true), (stated.id.clone(), true, true)]
        );
        // Stating it again writes nothing.
        let rows = count(&test, "estimate");
        assert_eq!(stating(&test, &planned, 45, Some(100)).unwrap(), stated);
        assert_eq!(count(&test, "estimate"), rows);
        // A different statement is a new base.
        assert_eq!(
            summary(&stating(&test, &planned, 45, Some(105)).unwrap()),
            (45, 105, EstimateMethod::Personal)
        );
        assert_eq!(count(&test, "estimate"), rows + 1);
    }

    #[test]
    fn a_stated_estimate_takes_the_learned_correction_of_its_group() {
        let test = app_at(NOW);
        let report = template(&test, "Report");
        let worked = plan_task(&test, "Worked");
        let sibling = plan_task(&test, "Sibling");
        link(&test, &worked, &report);
        link(&test, &sibling, &report);
        reviewed(&test, &worked, 120);
        let corrected = stating(&test, &sibling, 100, Some(100)).unwrap();
        // 100 · e^(ln 2 / 6) = 112.2.
        assert_eq!(summary(&corrected), (115, 115, EstimateMethod::Personal));
        assert!(!corrected.is_base);
        assert!((corrected.confidence - (0.5 + 0.4 / 6.0)).abs() < 1e-9);
        let base = read(&test, |unit| {
            Ok(estimates::base(unit.connection, &sibling.id)?)
        })
        .unwrap();
        assert_eq!(
            (base.p50_minutes, base.method),
            (100, EstimateMethod::Personal)
        );
        // The next review of it measures against the stated base.
        let sample = reviewed(&test, &sibling, 50);
        assert_eq!(sample.estimated_p50, 100);
    }

    #[test]
    fn a_stated_estimate_is_checked_before_the_task_and_its_version() {
        let test = app_at(NOW);
        let task = plan_task(&test, "Checked");
        for (p50, p90, path) in [
            (0, None, "/p50Minutes"),
            (-5, None, "/p50Minutes"),
            (100_001, None, "/p50Minutes"),
            (60, Some(55), "/p90Minutes"),
            (60, Some(100_001), "/p90Minutes"),
        ] {
            let error = stating(&test, &task, p50, p90).unwrap_err();
            assert_eq!(paths(&error), [path], "{p50} {p90:?}");
        }
        assert_eq!(
            summary(&stating(&test, &task, 100_000, Some(100_000)).unwrap()),
            (100_000, 100_000, EstimateMethod::Personal)
        );
        let unknown = run(&test, |unit| {
            set_task_estimate(
                unit,
                &unit.ids.next_id(),
                &TaskEstimateInput {
                    p50_minutes: 0,
                    p90_minutes: None,
                },
                Version::INITIAL,
            )
        })
        .unwrap_err();
        assert_eq!(code(&unknown), ProblemCode::ValidationFailed, "input first");
        let unknown = run(&test, |unit| {
            set_task_estimate(
                unit,
                &unit.ids.next_id(),
                &TaskEstimateInput {
                    p50_minutes: 30,
                    p90_minutes: None,
                },
                Version::INITIAL,
            )
        })
        .unwrap_err();
        assert_eq!(code(&unknown), ProblemCode::NotFound);
        let stale = run(&test, |unit| {
            set_task_estimate(
                unit,
                &task.id,
                &TaskEstimateInput {
                    p50_minutes: 30,
                    p90_minutes: None,
                },
                task.version.next(),
            )
        })
        .unwrap_err();
        assert_eq!(code(&stale), ProblemCode::VersionConflict);
        run(&test, |unit| {
            crate::tasks::delete(unit, &task.id, task.version)
        })
        .unwrap();
        let deleted = run(&test, |unit| {
            set_task_estimate(
                unit,
                &task.id,
                &TaskEstimateInput {
                    p50_minutes: 30,
                    p90_minutes: None,
                },
                task.version.next(),
            )
        })
        .unwrap_err();
        assert_eq!(code(&deleted), ProblemCode::NotFound);
    }

    #[test]
    fn a_done_task_keeps_the_estimate_it_had_when_learning_moves_on() {
        let test = app_at(NOW);
        let report = template(&test, "Report");
        let worked = plan_task(&test, "Worked");
        let finished = plan_task(&test, "Finished");
        link(&test, &worked, &report);
        link(&test, &finished, &report);
        run(&test, |unit| {
            crate::tasks::complete(unit, &finished.id, finished.version)
        })
        .unwrap();
        reviewed(&test, &worked, 120);
        assert_eq!(
            summary(&current_of(&test, &finished)),
            (60, 60, EstimateMethod::Template)
        );
    }

    #[test]
    fn reset_scopes_parse_and_print() {
        for scope in [ResetScope::Template, ResetScope::All] {
            assert_eq!(ResetScope::parse(scope.as_str()), Some(scope));
        }
        assert_eq!(ResetScope::parse("everything"), None);
    }

    #[test]
    fn learning_keeps_user_text_out_of_its_logs_and_errors() {
        let test = app_at(NOW);
        let worked = plan_task(&test, "비밀 과제 제목");
        reviewed(&test, &worked, 45);
        let missing = run(&test, |unit| {
            reset(
                unit,
                &EstimationReset {
                    scope: ResetScope::Template,
                    template_id: None,
                },
            )
        })
        .unwrap_err();
        let text = format!("{missing} {missing:?}");
        assert!(
            !text.contains("비밀") && !text.contains("private"),
            "{text}"
        );
    }
}
