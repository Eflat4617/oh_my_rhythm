//! The pure time estimator (SERVER-SPEC §4.6, §6.6; a port of
//! `packages/domain/src/estimation.ts`). No I/O: callers load the samples and
//! the base estimates, this module classifies the samples, shrinks their
//! log-ratios and produces P50/P90 estimates with a method and a confidence.
//!
//! - A learning sample is `ln(actual focus / estimated P50)`. Only the latest
//!   non-excluded usable sample of a task counts: a later review of the same
//!   task carries the cumulative actual focus, so earlier ones are superseded.
//! - Outliers: a leave-one-out z-score inside the sample's most specific group
//!   (template, else kind, else all). `|z| > 2.5` is an outlier and does not
//!   count. With fewer than three other samples there is no z test.
//! - Personal correction: the mean log-ratio is shrunk toward 0 with prior
//!   weight k = 5 (`m = n · mean / (n + k)`); P50 = base P50 · e^m and
//!   P90 = max(P50, base P90 · e^(m + z90 · τ)) with `τ = sd · √(n / (n + k))`.
//!   A task takes its template group's correction, else its kind group's,
//!   never the owner-wide group's.
//! - Every minute output is rounded up to the scheduler's five-minute grid.
//!
//! Sums run in the reference's order (sorted samples, first appearance of a
//! task) so results match it; only the last bits of `ln`/`exp` can differ
//! from V8's, which the grid absorbs (SERVER-SPEC §6.6 "이식 시 주의").
//! Evidence texts are not kept: nothing stores or reads them here (0006).

use std::collections::BTreeMap;

use crate::{
    ColdStartEstimate, ESTIMATE_GRID_MINUTES, EstimateMethod, FeedbackQuality, Id, Instant,
    MAX_ESTIMATE_MINUTES, StepKind,
};

/// The prior table's version tag.
pub const ESTIMATION_PRIORS_VERSION: &str = "estimation-priors@1";
/// The estimator's version tag; learned template statistics carry it.
pub const ESTIMATOR_VERSION: &str = "estimator@1";
/// Prior weight of the shrinkage, in samples.
pub const SHRINKAGE_K: u32 = 5;
/// A sample whose `|z|` is above this is an outlier.
pub const OUTLIER_Z_THRESHOLD: f64 = 2.5;
/// An LLM's estimate is inflated by this factor at a cold start.
pub const LLM_COLD_START_FACTOR: f64 = 1.3;
/// Confidence of an LLM cold start.
pub const LLM_COLD_START_MAX_CONFIDENCE: f64 = 0.3;
/// Standard-normal 90th percentile.
pub const Z90: f64 = 1.281_551_565_544_600_4;
/// Fewest *other* samples before a z-score is computed.
pub const MIN_OUTLIER_REFERENCE: usize = 3;
/// Floor of the reference spread (log units), so equal samples never divide
/// by 0.
pub const LOG_SPREAD_FLOOR: f64 = 0.1;
/// Highest confidence a personal correction reaches.
pub const MAX_ESTIMATE_CONFIDENCE: f64 = 0.9;
/// Name of the owner-wide group (never applied to a task).
pub const ALL_GROUP_KEY: &str = "all";

/// A log-normal duration prior in minutes: P50 = e^μ.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LogNormalPrior {
    pub mu: f64,
    pub sigma: f64,
}

/// The prior of a step kind (`estimation-priors@1`): `prep` 30 min σ0.5,
/// `work` 90 σ0.6, `review` 45 σ0.5, `buffer` 30 σ0.4, no kind 60 σ0.6.
#[must_use]
pub fn kind_prior(kind: Option<StepKind>) -> LogNormalPrior {
    let (minutes, sigma) = match kind {
        Some(StepKind::Prep) => (30.0_f64, 0.5),
        Some(StepKind::Work) => (90.0, 0.6),
        Some(StepKind::Review) => (45.0, 0.5),
        Some(StepKind::Buffer) => (30.0, 0.4),
        None => (60.0, 0.6),
    };
    LogNormalPrior {
        mu: minutes.ln(),
        sigma,
    }
}

/// Rounds minutes up to the five-minute grid (`roundUpToGrid`): at least one
/// grid step, at most [`MAX_ESTIMATE_MINUTES`]; not a number is one step.
#[must_use]
pub fn grid_minutes(minutes: f64) -> u32 {
    let step = f64::from(ESTIMATE_GRID_MINUTES);
    if !minutes.is_finite() || minutes <= step {
        return ESTIMATE_GRID_MINUTES;
    }
    let rounded = (minutes / step - 1e-9).ceil() * step;
    if rounded >= f64::from(MAX_ESTIMATE_MINUTES) {
        MAX_ESTIMATE_MINUTES
    } else {
        // Between one step and the maximum, a whole number of minutes.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let whole = rounded as u32;
        whole
    }
}

/// P50 and P90 on the grid, P90 never below P50 (`gridInterval`).
#[must_use]
pub fn grid_interval(p50: f64, p90: f64) -> (u32, u32) {
    let p50_minutes = grid_minutes(p50);
    (p50_minutes, p50_minutes.max(grid_minutes(p90)))
}

/// The P50/P90 of a prior on the grid (`priorInterval`).
#[must_use]
pub fn prior_interval(prior: LogNormalPrior) -> (u32, u32) {
    grid_interval(prior.mu.exp(), (prior.mu + Z90 * prior.sigma).exp())
}

/// The log-normal through a P50/P90 pair (`logNormalFromInterval`).
#[must_use]
pub fn log_normal_from_interval(p50_minutes: u32, p90_minutes: u32) -> LogNormalPrior {
    let p50 = f64::from(p50_minutes.max(1));
    let p90 = f64::from(p90_minutes).max(p50);
    LogNormalPrior {
        mu: p50.ln(),
        sigma: (p90.ln() - p50.ln()) / Z90,
    }
}

/// The cold start when nothing but the kind is known: the kind's prior,
/// method `prior`, confidence 0.2.
#[must_use]
pub fn prior_estimate(kind: Option<StepKind>) -> ColdStartEstimate {
    let (p50_minutes, p90_minutes) = prior_interval(kind_prior(kind));
    ColdStartEstimate {
        p50_minutes,
        p90_minutes,
        method: EstimateMethod::Prior,
        confidence: 0.2,
    }
}

/// The estimate a user states for one task (the fork's `setTaskEstimate`,
/// PHASE3-PLAN §2.6): `personal` at confidence 0.5 on the grid. Without a
/// P90 it takes the spread of the prior without a kind (σ 0.6).
#[must_use]
pub fn stated_estimate(p50_minutes: u32, p90_minutes: Option<u32>) -> ColdStartEstimate {
    let p50 = f64::from(p50_minutes);
    let p90 = p90_minutes.map_or_else(|| p50 * (Z90 * kind_prior(None).sigma).exp(), f64::from);
    let (p50_minutes, p90_minutes) = grid_interval(p50, p90);
    ColdStartEstimate {
        p50_minutes,
        p90_minutes,
        method: EstimateMethod::Personal,
        confidence: 0.5,
    }
}

fn clamp_confidence(value: f64, max: f64) -> f64 {
    if value.is_finite() {
        value.clamp(0.0, max)
    } else {
        0.0
    }
}

/// One learning sample (an `estimation_feedback` row) as the estimator sees
/// it, with the task's context.
#[derive(Debug, Clone, PartialEq)]
pub struct EstimationSample {
    pub id: Id,
    pub task_id: Id,
    pub template_id: Option<Id>,
    pub kind: Option<StepKind>,
    pub estimated_p50: i64,
    pub actual_focus_min: i64,
    /// The owner left it out.
    pub excluded: bool,
    /// With the id, the order of "latest of a task".
    pub created_at: Instant,
}

impl EstimationSample {
    /// A sample with an estimate and some focus.
    #[must_use]
    pub fn usable(&self) -> bool {
        self.estimated_p50 > 0 && self.actual_focus_min > 0
    }

    // Both are positive and far below 2^53, so the conversion is exact.
    #[allow(clippy::cast_precision_loss)]
    fn ratio_value(&self) -> f64 {
        self.actual_focus_min as f64 / self.estimated_p50 as f64
    }

    fn log_ratio_value(&self) -> f64 {
        self.ratio_value().ln()
    }
}

/// A sample and what the estimator made of it.
#[derive(Debug, Clone, PartialEq)]
pub struct ClassifiedSample {
    pub sample: EstimationSample,
    /// actual ÷ estimated, 0 for an unusable sample.
    pub ratio: f64,
    pub log_ratio: Option<f64>,
    /// 0 when not tested.
    pub z_score: f64,
    /// `ok` or `outlier` (an unusable sample is an outlier).
    pub quality: FeedbackQuality,
    /// A later sample of the same task counts instead.
    pub superseded: bool,
    /// Counts toward the group statistics.
    pub counted: bool,
}

/// A group of samples a correction is learned from.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum GroupKey {
    Template(Id),
    Kind(StepKind),
    All,
}

impl GroupKey {
    /// `template:<id>`, `kind:<kind>` or `all`.
    #[must_use]
    pub fn as_string(&self) -> String {
        match self {
            GroupKey::Template(id) => format!("template:{id}"),
            GroupKey::Kind(kind) => format!("kind:{}", kind.as_str()),
            GroupKey::All => ALL_GROUP_KEY.to_owned(),
        }
    }

    /// The most specific group of a sample: its template, else its kind,
    /// else all (the reference group of its z-score).
    #[must_use]
    pub fn most_specific(template_id: Option<&Id>, kind: Option<StepKind>) -> GroupKey {
        match (template_id, kind) {
            (Some(id), _) => GroupKey::Template(id.clone()),
            (None, Some(kind)) => GroupKey::Kind(kind),
            (None, None) => GroupKey::All,
        }
    }

    fn of(sample: &EstimationSample) -> Vec<GroupKey> {
        let mut keys = Vec::with_capacity(3);
        if let Some(id) = &sample.template_id {
            keys.push(GroupKey::Template(id.clone()));
        }
        if let Some(kind) = sample.kind {
            keys.push(GroupKey::Kind(kind));
        }
        keys.push(GroupKey::All);
        keys
    }
}

#[derive(Debug, Default, Clone, Copy)]
struct RunningSums {
    count: usize,
    sum: f64,
    sum_squares: f64,
}

// Counts are far below 2^53.
#[allow(clippy::cast_precision_loss)]
fn as_f64(count: usize) -> f64 {
    count as f64
}

/// Classifies every sample (`classifySamples`). The result is in
/// `(created_at, id)` order and depends only on the set of samples, not on
/// their order.
#[must_use]
pub fn classify_samples(samples: &[EstimationSample]) -> Vec<ClassifiedSample> {
    let mut ordered: Vec<&EstimationSample> = samples.iter().collect();
    ordered.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));

    // The latest non-excluded usable sample of each task is its candidate;
    // candidates keep the order in which their task first appeared (the
    // reference's Map insertion order), which the sums below follow.
    let mut slot_of_task: BTreeMap<&Id, usize> = BTreeMap::new();
    let mut candidates: Vec<&EstimationSample> = Vec::new();
    for sample in &ordered {
        if sample.excluded || !sample.usable() {
            continue;
        }
        match slot_of_task.get(&sample.task_id) {
            Some(slot) => candidates[*slot] = sample,
            None => {
                slot_of_task.insert(&sample.task_id, candidates.len());
                candidates.push(sample);
            }
        }
    }

    let reference_group = |sample: &EstimationSample| {
        GroupKey::most_specific(sample.template_id.as_ref(), sample.kind).as_string()
    };
    let mut sums: BTreeMap<String, RunningSums> = BTreeMap::new();
    for sample in &candidates {
        let value = sample.log_ratio_value();
        let entry = sums.entry(reference_group(sample)).or_default();
        entry.count += 1;
        entry.sum += value;
        entry.sum_squares += value * value;
    }
    let mut z_scores: BTreeMap<&Id, f64> = BTreeMap::new();
    for sample in &candidates {
        let stats = sums
            .get(&reference_group(sample))
            .copied()
            .unwrap_or_default();
        let others = stats.count.saturating_sub(1);
        if others < MIN_OUTLIER_REFERENCE {
            z_scores.insert(&sample.id, 0.0);
            continue;
        }
        let value = sample.log_ratio_value();
        let others_count = as_f64(others);
        let others_mean = (stats.sum - value) / others_count;
        let others_sum_squares = stats.sum_squares - value * value;
        let variance = ((others_sum_squares - others_count * others_mean * others_mean)
            / (others_count - 1.0))
            .max(0.0);
        let spread = variance.sqrt().max(LOG_SPREAD_FLOOR);
        z_scores.insert(&sample.id, (value - others_mean) / spread);
    }

    ordered
        .into_iter()
        .map(|sample| {
            let usable = sample.usable();
            let candidate = slot_of_task
                .get(&sample.task_id)
                .is_some_and(|slot| candidates[*slot].id == sample.id);
            let z_score = if candidate {
                z_scores.get(&sample.id).copied().unwrap_or(0.0)
            } else {
                0.0
            };
            let z_score = if z_score.is_finite() { z_score } else { 0.0 };
            let quality = if !usable || z_score.abs() > OUTLIER_Z_THRESHOLD {
                FeedbackQuality::Outlier
            } else {
                FeedbackQuality::Ok
            };
            ClassifiedSample {
                ratio: if usable { sample.ratio_value() } else { 0.0 },
                log_ratio: usable.then(|| sample.log_ratio_value()),
                z_score,
                quality,
                superseded: !sample.excluded && usable && !candidate,
                counted: candidate && quality == FeedbackQuality::Ok,
                sample: sample.clone(),
            }
        })
        .collect()
}

/// What one group's counted samples say.
#[derive(Debug, Clone, PartialEq)]
pub struct GroupCorrection {
    pub key: GroupKey,
    pub sample_count: u32,
    /// The plain mean of the counted log-ratios.
    pub log_ratio_mean: f64,
    /// Their sample standard deviation (n − 1), 0 below two samples.
    pub log_ratio_std_dev: f64,
    /// `n · mean / (n + k)`.
    pub shrunk_log_ratio: f64,
    pub p50_ratio: f64,
    pub p90_ratio: f64,
    /// `n / (n + k)`: how far the personal data outweighs the prior.
    pub weight: f64,
}

fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.iter().fold(0.0, |sum, value| sum + value) / as_f64(values.len())
}

fn std_dev(values: &[f64]) -> f64 {
    if values.len() < 2 {
        return 0.0;
    }
    let average = mean(values);
    let variance = values.iter().fold(0.0, |sum, value| {
        let deviation = value - average;
        sum + deviation * deviation
    }) / as_f64(values.len() - 1);
    variance.sqrt()
}

fn correction_from(key: GroupKey, values: &[f64]) -> GroupCorrection {
    let n = values.len();
    let raw_mean = mean(values);
    let spread = std_dev(values);
    let weight = if n == 0 {
        0.0
    } else {
        as_f64(n) / (as_f64(n) + f64::from(SHRINKAGE_K))
    };
    let shrunk = raw_mean * weight;
    let tau = spread * weight.sqrt();
    GroupCorrection {
        key,
        sample_count: u32::try_from(n).unwrap_or(u32::MAX),
        log_ratio_mean: raw_mean,
        log_ratio_std_dev: spread,
        shrunk_log_ratio: shrunk,
        p50_ratio: shrunk.exp(),
        p90_ratio: (shrunk + Z90 * tau).exp(),
        weight,
    }
}

/// The correction of one group (`groupCorrection`).
#[must_use]
pub fn group_correction(classified: &[ClassifiedSample], key: &GroupKey) -> GroupCorrection {
    let values: Vec<f64> = classified
        .iter()
        .filter(|sample| sample.counted && GroupKey::of(&sample.sample).contains(key))
        .filter_map(|sample| sample.log_ratio)
        .collect();
    correction_from(key.clone(), &values)
}

/// The correction of every group the counted samples are in (templates,
/// kinds and all), ordered by the key's text (`groupCorrections`).
#[must_use]
pub fn group_corrections(classified: &[ClassifiedSample]) -> Vec<GroupCorrection> {
    let mut values: BTreeMap<String, (GroupKey, Vec<f64>)> = BTreeMap::new();
    for sample in classified.iter().filter(|sample| sample.counted) {
        let Some(value) = sample.log_ratio else {
            continue;
        };
        for key in GroupKey::of(&sample.sample) {
            values
                .entry(key.as_string())
                .or_insert_with(|| (key, Vec::new()))
                .1
                .push(value);
        }
    }
    values
        .into_values()
        .map(|(key, values)| correction_from(key, &values))
        .collect()
}

/// The correction a task takes (`correctionFor`): its template group's when
/// that has counted samples, else its kind group's; never the owner-wide
/// group's, so a general bias is not applied to unrelated work.
#[must_use]
pub fn correction_for<'a>(
    corrections: &'a [GroupCorrection],
    template_id: Option<&Id>,
    kind: Option<StepKind>,
) -> Option<&'a GroupCorrection> {
    let find = |key: GroupKey| {
        corrections
            .iter()
            .find(|correction| correction.key == key && correction.sample_count > 0)
    };
    template_id
        .and_then(|id| find(GroupKey::Template(id.clone())))
        .or_else(|| kind.and_then(|kind| find(GroupKey::Kind(kind))))
}

/// A task's estimate after learning.
#[derive(Debug, Clone, PartialEq)]
pub struct PersonalEstimate {
    pub estimate: ColdStartEstimate,
    /// The group whose correction was applied, if any.
    pub correction: Option<GroupKey>,
}

/// A task's estimate from its base (cold start) and its group's correction
/// (`personalEstimate`). Without a correction the base comes back on the
/// grid with its method and confidence; with one the method is `personal`
/// and the confidence moves toward 0.9 by the correction's weight.
#[must_use]
pub fn personal_estimate(
    base: &ColdStartEstimate,
    correction: Option<&GroupCorrection>,
) -> PersonalEstimate {
    let p50_base = f64::from(base.p50_minutes);
    let p90_base = f64::from(base.p90_minutes);
    let Some(correction) = correction.filter(|correction| correction.sample_count > 0) else {
        let (p50_minutes, p90_minutes) = grid_interval(p50_base, p90_base);
        return PersonalEstimate {
            estimate: ColdStartEstimate {
                p50_minutes,
                p90_minutes,
                method: base.method,
                confidence: clamp_confidence(base.confidence, 1.0),
            },
            correction: None,
        };
    };
    let p50 = p50_base * correction.p50_ratio;
    let p90 = p50.max(p90_base * correction.p90_ratio);
    let (p50_minutes, p90_minutes) = grid_interval(p50, p90);
    PersonalEstimate {
        estimate: ColdStartEstimate {
            p50_minutes,
            p90_minutes,
            method: EstimateMethod::Personal,
            confidence: clamp_confidence(
                base.confidence + (MAX_ESTIMATE_CONFIDENCE - base.confidence) * correction.weight,
                MAX_ESTIMATE_CONFIDENCE,
            ),
        },
        correction: Some(correction.key.clone()),
    }
}

/// The owner's confidence on "내 패턴": n / (n + k), 0 without samples.
#[must_use]
pub fn profile_confidence(counted_samples: usize) -> f64 {
    if counted_samples == 0 {
        0.0
    } else {
        as_f64(counted_samples) / (as_f64(counted_samples) + f64::from(SHRINKAGE_K))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EstimateSource, cold_start_estimate};

    fn id(prefix: u16, index: usize) -> Id {
        Id::parse(&format!("0193a8f2-6c1e-7b41-9a2e-{prefix:04x}{index:08x}")).unwrap()
    }

    /// The reference test's `sample`: task and id by index, kind `work`,
    /// P50 60, the actual focus `round(60 · ratio)`, one minute apart.
    fn sample(index: usize, ratio: f64) -> EstimationSample {
        #[allow(clippy::cast_possible_truncation)]
        let actual = (60.0 * ratio).round() as i64;
        EstimationSample {
            id: id(0xf000, index),
            task_id: id(0x7000, index),
            template_id: None,
            kind: Some(StepKind::Work),
            estimated_p50: 60,
            actual_focus_min: actual,
            excluded: false,
            created_at: Instant::parse_rfc3339("2026-11-01T00:00:00Z")
                .unwrap()
                .checked_add_ms(i64::try_from(index).unwrap() * 60_000)
                .unwrap(),
        }
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn every_output_lands_on_the_five_minute_grid_with_a_five_minute_floor() {
        assert_eq!(grid_minutes(61.0), 65);
        assert_eq!(grid_minutes(60.0), 60);
        assert_eq!(grid_minutes(0.0), 5);
        assert_eq!(grid_minutes(-3.0), 5);
        assert_eq!(grid_minutes(f64::NAN), 5);
        assert_eq!(grid_minutes(f64::INFINITY), 5);
        assert_eq!(grid_minutes(10_000_000.0), 100_000);
        assert_eq!(
            grid_minutes(60.000_000_000_1),
            60,
            "within the 1e-9 tolerance"
        );
        assert_eq!(grid_minutes(60.01), 65);
        for minutes in [0_u32, 1, 5, 6, 31, 299, 99_999, 100_000, u32::MAX] {
            assert_eq!(
                grid_minutes(f64::from(minutes)),
                crate::round_up_to_grid(minutes),
                "{minutes}"
            );
        }
        assert_eq!(grid_interval(42.0, 40.0), (45, 45), "P90 is lifted to P50");
    }

    #[test]
    fn the_prior_table_gives_log_normal_intervals() {
        assert_eq!(ESTIMATION_PRIORS_VERSION, "estimation-priors@1");
        let work = prior_interval(kind_prior(Some(StepKind::Work)));
        assert_eq!(work.0, 90);
        assert_eq!(work.1, grid_minutes(90.0 * (Z90 * 0.6).exp()));
        assert_eq!(prior_interval(kind_prior(None)).0, 60);
        let fitted = log_normal_from_interval(60, 120);
        assert!((fitted.mu.exp() - 60.0).abs() < 1e-6);
        assert!(((fitted.mu + Z90 * fitted.sigma).exp() - 120.0).abs() < 1e-6);
        let review = prior_estimate(Some(StepKind::Review));
        assert_eq!(
            (review.p50_minutes, review.method),
            (45, EstimateMethod::Prior)
        );
        assert!(close(review.confidence, 0.2));
    }

    #[test]
    fn an_llm_cold_start_is_inflated_by_1_3_at_confidence_0_3() {
        let llm = cold_start_estimate(60, 100, EstimateSource::Llm);
        assert_eq!(
            (llm.p50_minutes, llm.p90_minutes, llm.method),
            (80, 130, EstimateMethod::Llm),
            "78 and 130 on the grid"
        );
        assert!(llm.confidence <= LLM_COLD_START_MAX_CONFIDENCE);
        let user = cold_start_estimate(42, 50, EstimateSource::User);
        assert_eq!(
            (user.p50_minutes, user.p90_minutes, user.method),
            (45, 50, EstimateMethod::Personal)
        );
        let template = cold_start_estimate(60, 90, EstimateSource::Template);
        assert_eq!(
            (template.p50_minutes, template.p90_minutes, template.method),
            (60, 90, EstimateMethod::Template)
        );
    }

    #[test]
    fn a_stated_estimate_is_personal_and_takes_the_default_spread_without_a_p90() {
        let stated = stated_estimate(60, None);
        // 60 · e^(z90 · 0.6) = 129.4.
        assert_eq!(
            (stated.p50_minutes, stated.p90_minutes, stated.method),
            (60, 130, EstimateMethod::Personal)
        );
        assert!(close(stated.confidence, 0.5));
        let both = stated_estimate(42, Some(50));
        assert_eq!((both.p50_minutes, both.p90_minutes), (45, 50));
        let low = stated_estimate(42, Some(10));
        assert_eq!((low.p50_minutes, low.p90_minutes), (45, 45));
    }

    #[test]
    fn the_mean_log_ratio_is_shrunk_toward_zero_by_n_over_n_plus_k() {
        let classified = classify_samples(&[sample(1, 2.0), sample(2, 2.0), sample(3, 2.0)]);
        let correction = group_correction(&classified, &GroupKey::Kind(StepKind::Work));
        assert_eq!(correction.sample_count, 3);
        assert!(close(correction.log_ratio_mean, 2.0_f64.ln()));
        assert!(close(
            correction.shrunk_log_ratio,
            3.0 * 2.0_f64.ln() / f64::from(3 + SHRINKAGE_K)
        ));
        assert!(close(
            correction.p50_ratio,
            (3.0 * 2.0_f64.ln() / 8.0).exp()
        ));
        // Equal ratios: no personal spread, the P90 ratio is the P50 ratio.
        assert!(close(correction.p90_ratio, correction.p50_ratio));
    }

    #[test]
    fn the_correction_moves_the_base_and_raises_its_confidence() {
        let classified = classify_samples(&[sample(1, 2.0)]);
        let corrections = group_corrections(&classified);
        let correction = correction_for(&corrections, None, Some(StepKind::Work));
        let result = personal_estimate(
            &ColdStartEstimate {
                p50_minutes: 60,
                p90_minutes: 60,
                method: EstimateMethod::Template,
                confidence: 0.6,
            },
            correction,
        );
        // e^(ln 2 / 6) = 1.1225: 67.3, then 70 on the grid.
        assert_eq!(
            (
                result.estimate.p50_minutes,
                result.estimate.p90_minutes,
                result.estimate.method
            ),
            (70, 70, EstimateMethod::Personal)
        );
        assert!(result.estimate.confidence > 0.6);
        assert!(result.estimate.confidence <= MAX_ESTIMATE_CONFIDENCE);
        assert_eq!(result.correction, Some(GroupKey::Kind(StepKind::Work)));
    }

    #[test]
    fn the_personal_spread_widens_p90() {
        let classified = classify_samples(&[sample(1, 1.0), sample(2, 2.0), sample(3, 1.5)]);
        let correction = group_correction(&classified, &GroupKey::Kind(StepKind::Work));
        assert!(correction.log_ratio_std_dev > 0.0);
        assert!(correction.p90_ratio > correction.p50_ratio);
    }

    #[test]
    fn the_template_group_comes_before_the_kind_group_and_all_is_never_applied() {
        let template = id(0x0e00, 1);
        let other = id(0x0e00, 2);
        let classified = classify_samples(&[
            EstimationSample {
                template_id: Some(template.clone()),
                ..sample(1, 2.0)
            },
            EstimationSample {
                kind: Some(StepKind::Review),
                ..sample(2, 0.5)
            },
        ]);
        let corrections = group_corrections(&classified);
        assert_eq!(
            correction_for(&corrections, Some(&template), Some(StepKind::Review))
                .map(|correction| correction.key.clone()),
            Some(GroupKey::Template(template.clone()))
        );
        assert_eq!(
            correction_for(&corrections, Some(&other), Some(StepKind::Review))
                .map(|correction| correction.key.clone()),
            Some(GroupKey::Kind(StepKind::Review))
        );
        assert_eq!(
            correction_for(&corrections, None, Some(StepKind::Prep)),
            None
        );
        assert_eq!(correction_for(&corrections, None, None), None);
        assert!(
            corrections
                .iter()
                .any(|correction| correction.key == GroupKey::All),
            "the owner-wide group exists but is never chosen"
        );
        // Keys in text order: all, kind:…, template:….
        let keys: Vec<String> = corrections.iter().map(|c| c.key.as_string()).collect();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted);
        assert_eq!(keys[0], ALL_GROUP_KEY);
    }

    #[test]
    fn without_counted_samples_the_base_comes_back_unchanged() {
        let base = ColdStartEstimate {
            p50_minutes: 80,
            p90_minutes: 130,
            method: EstimateMethod::Llm,
            confidence: 0.3,
        };
        let result = personal_estimate(&base, None);
        assert_eq!(result.estimate, base);
        assert_eq!(result.correction, None);
        let empty = correction_from(GroupKey::All, &[]);
        assert_eq!(personal_estimate(&base, Some(&empty)).estimate, base);
        // An off-grid base is put on the grid.
        let off = ColdStartEstimate {
            p50_minutes: 61,
            p90_minutes: 59,
            ..base
        };
        let gridded = personal_estimate(&off, None).estimate;
        assert_eq!((gridded.p50_minutes, gridded.p90_minutes), (65, 65));
    }

    #[test]
    fn the_profile_confidence_is_n_over_n_plus_k() {
        assert!(close(profile_confidence(0), 0.0));
        assert!(close(profile_confidence(5), 0.5));
    }

    #[test]
    fn a_far_sample_is_an_outlier_and_leaves_the_statistics() {
        let mut samples: Vec<EstimationSample> = [1.0, 1.1, 0.9, 1.05, 0.95]
            .iter()
            .enumerate()
            .map(|(index, ratio)| sample(index + 1, *ratio))
            .collect();
        let wild = sample(9, 6.0);
        samples.push(wild.clone());
        let classified = classify_samples(&samples);
        let outlier = classified
            .iter()
            .find(|entry| entry.sample.id == wild.id)
            .unwrap();
        assert_eq!(outlier.quality, FeedbackQuality::Outlier);
        assert!(outlier.z_score.abs() > OUTLIER_Z_THRESHOLD);
        assert!(!outlier.counted);
        let correction = group_correction(&classified, &GroupKey::Kind(StepKind::Work));
        assert_eq!(correction.sample_count, 5);
        assert!(correction.log_ratio_mean.abs() < 0.05);
    }

    #[test]
    fn there_is_no_z_test_with_fewer_than_three_other_samples() {
        let classified = classify_samples(&[sample(1, 1.0), sample(2, 1.0), sample(3, 9.0)]);
        assert!(
            classified
                .iter()
                .all(|entry| entry.quality == FeedbackQuality::Ok)
        );
        assert!(classified.iter().all(|entry| entry.z_score == 0.0));
    }

    #[test]
    fn an_excluded_sample_does_not_count_and_counts_again_when_included() {
        let base = [sample(1, 2.0), sample(2, 2.0)];
        let excluded = classify_samples(&[
            base[0].clone(),
            EstimationSample {
                excluded: true,
                ..base[1].clone()
            },
        ]);
        assert_eq!(
            group_correction(&excluded, &GroupKey::Kind(StepKind::Work)).sample_count,
            1
        );
        let left_out = excluded
            .iter()
            .find(|entry| entry.sample.id == base[1].id)
            .unwrap();
        assert!(!left_out.counted && left_out.sample.excluded && !left_out.superseded);
        let included = classify_samples(&base);
        assert_eq!(
            group_correction(&included, &GroupKey::Kind(StepKind::Work)).sample_count,
            2
        );
    }

    #[test]
    fn unknown_estimates_and_zero_focus_are_outliers_that_never_count() {
        let classified = classify_samples(&[
            EstimationSample {
                estimated_p50: 0,
                ..sample(1, 1.0)
            },
            sample(2, 0.0),
            EstimationSample {
                estimated_p50: -5,
                ..sample(3, 1.0)
            },
        ]);
        assert!(
            classified
                .iter()
                .all(|entry| entry.quality == FeedbackQuality::Outlier)
        );
        assert!(classified.iter().all(|entry| !entry.counted
            && entry.ratio == 0.0
            && entry.log_ratio.is_none()
            && !entry.superseded));
    }

    #[test]
    fn only_the_latest_sample_of_a_task_counts() {
        let task = id(0x7000, 0xaa);
        let first = EstimationSample {
            task_id: task.clone(),
            ..sample(1, 0.5)
        };
        let second = EstimationSample {
            task_id: task,
            ..sample(2, 1.5)
        };
        let classified = classify_samples(&[second.clone(), first.clone()]);
        let earlier = classified
            .iter()
            .find(|entry| entry.sample.id == first.id)
            .unwrap();
        assert!(earlier.superseded && !earlier.counted);
        assert!(
            classified
                .iter()
                .find(|entry| entry.sample.id == second.id)
                .unwrap()
                .counted
        );
        let correction = group_correction(&classified, &GroupKey::Kind(StepKind::Work));
        assert_eq!(correction.sample_count, 1);
        assert!(close(correction.log_ratio_mean, 1.5_f64.ln()));
        // An excluded latest sample hands the count back to the earlier one.
        let classified = classify_samples(&[
            EstimationSample {
                excluded: true,
                ..second
            },
            first.clone(),
        ]);
        assert!(
            classified
                .iter()
                .find(|entry| entry.sample.id == first.id)
                .unwrap()
                .counted
        );
    }

    #[test]
    fn the_result_does_not_depend_on_the_input_order() {
        let samples = [
            sample(1, 1.0),
            sample(2, 1.2),
            sample(3, 0.8),
            sample(4, 1.1),
            sample(5, 7.0),
        ];
        let forward = classify_samples(&samples);
        let mut reversed = samples.to_vec();
        reversed.reverse();
        assert_eq!(classify_samples(&reversed), forward);
        // Ties in time fall back to the id.
        let at = samples[0].created_at;
        let tied: Vec<EstimationSample> = samples
            .iter()
            .map(|sample| EstimationSample {
                created_at: at,
                ..sample.clone()
            })
            .collect();
        let ids: Vec<Id> = classify_samples(&tied)
            .into_iter()
            .map(|entry| entry.sample.id)
            .collect();
        let mut sorted = ids.clone();
        sorted.sort();
        assert_eq!(ids, sorted);
    }

    #[test]
    fn a_large_history_is_classified_in_linear_time() {
        let samples: Vec<EstimationSample> = (0..20_000)
            .map(|index| {
                sample(
                    index + 1,
                    0.5 + f64::from(u32::try_from((index * 37) % 100).unwrap()) / 50.0,
                )
            })
            .collect();
        let start = std::time::Instant::now();
        let classified = classify_samples(&samples);
        let elapsed = start.elapsed();
        assert_eq!(classified.len(), samples.len());
        let all = group_corrections(&classified)
            .into_iter()
            .find(|correction| correction.key == GroupKey::All)
            .unwrap();
        assert_eq!(all.sample_count, 20_000);
        // A quadratic leave-one-out loop would need far longer.
        assert!(elapsed.as_secs() < 2, "{elapsed:?}");
    }
}
