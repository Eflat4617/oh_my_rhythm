//! What a plan answers for (DECISIONS D47).
//!
//! A plan's scheduler input holds blocks the plan does not use: the blocks in
//! force of tasks outside its planning set (other plans' tasks) and the
//! stand-ins of blocks finished ahead of their time (D35). They are there to
//! hold their time (H1) and to count toward the daily focus and the breaks
//! (H6) of the days and runs the plan's own blocks share with them. The
//! scheduler audits a locked block like the plan's own, so one of them over
//! an appointment, outside the hours or past its own due refused every other
//! plan's candidates, moves, shrinks and replans (Z2).
//!
//! The fork answers for the plan's own blocks only:
//!
//! * [`crate::planning::assemble`] clips those blocks to the time the plan
//!   could use, so the common cases never reach the scheduler's own audit,
//!   which steers the generator;
//! * [`findings`] drops what the validator says only about those blocks;
//! * [`candidate`] makes a generated candidate's feasibility, explanation
//!   and measures the plan's own.
//!
//! An input whose tasks are all the plan's is left as the scheduler answered
//! it, so a plan alone is the reference's.

use std::collections::{BTreeMap, BTreeSet};

use ohmydate_domain::{CalendarDate, CodeParam, CodedItem, DomainError, Id, Instant, PlanMetrics};
use ohmydate_scheduler::codes::{
    GeneratorExplanationCode, ParamValue, Params, ViolationMessageCode,
};
use ohmydate_scheduler::generate::PlanCandidate as Generated;
use ohmydate_scheduler::js;
use ohmydate_scheduler::requirements::task_required_minutes;
use ohmydate_scheduler::types as sched;
use ohmydate_scheduler::validate::{ValidateOptions, Violation, validate};

use crate::AppError;
use crate::local::OwnerZone;
use crate::planning;
use crate::plans::{coded, metrics};

const MINUTE_MS: i64 = 60_000;
/// How many findings a candidate's explanation lists, as the generator's.
const LISTED_FINDINGS: usize = 4;

#[cfg(test)]
mod tests;

/// The tasks a plan answers for: its planning set (Today: the tasks with a
/// block in the plan).
///
/// The stand-in of a block finished ahead of its time (DECISIONS D35) is
/// none of them: it only holds time, so what concerns it alone is no
/// refusal of the plan. Its minutes still count in the measures of the task
/// it stands for ([`Self::counts`]), as the plan's history does.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Own {
    ids: Vec<Id>,
    names: BTreeSet<String>,
    /// Stand-in task id (the finished block's id) → the block's task id.
    stand_ins: BTreeMap<String, String>,
}

impl Own {
    #[must_use]
    pub fn new<'a>(ids: impl IntoIterator<Item = &'a Id>) -> Self {
        let ids: Vec<Id> = ids.into_iter().cloned().collect();
        let names = ids.iter().map(ToString::to_string).collect();
        Self {
            ids,
            names,
            stand_ins: BTreeMap::new(),
        }
    }

    /// The same tasks, knowing which task each stand-in stands for.
    #[must_use]
    pub fn with_stand_ins(mut self, stand_ins: BTreeMap<String, String>) -> Self {
        self.stand_ins = stand_ins;
        self
    }

    #[must_use]
    pub fn ids(&self) -> &[Id] {
        &self.ids
    }

    /// Whether `task_id` is one of the plan's tasks.
    #[must_use]
    pub fn has(&self, task_id: &str) -> bool {
        self.names.contains(task_id)
    }

    /// The task a block of `task_id` counts for: a stand-in's own task.
    fn task_of<'a>(&'a self, task_id: &'a str) -> &'a str {
        self.stand_ins.get(task_id).map_or(task_id, String::as_str)
    }

    /// The task a block of `task_id` counts for, as an owned id.
    #[must_use]
    pub fn counted_task(&self, task_id: &str) -> String {
        self.task_of(task_id).to_owned()
    }

    /// Whether a block of `task_id` counts in the plan's measures: one of
    /// its tasks, or a stand-in of one of their finished blocks.
    #[must_use]
    pub fn counts(&self, task_id: &str) -> bool {
        self.has(self.task_of(task_id))
    }

    /// Whether every task of `input` is the plan's: then the scheduler's
    /// findings are already the plan's own.
    #[must_use]
    pub fn is_all(&self, input: &sched::ScheduleInput) -> bool {
        input.tasks.iter().all(|task| self.has(&task.id))
    }

    /// Whether every task of `input` counts in the plan's measures: then the
    /// scheduler's measures are already the plan's own.
    #[must_use]
    pub fn measures_all(&self, input: &sched::ScheduleInput) -> bool {
        input.tasks.iter().all(|task| self.counts(&task.id))
    }
}

/// A block as milliseconds, with its task.
#[derive(Debug, Clone, Copy)]
struct Span<'a> {
    task_id: &'a str,
    start: i64,
    end: i64,
}

impl Span<'_> {
    #[allow(clippy::cast_precision_loss)]
    fn minutes(&self) -> f64 {
        // Far below 2^53 milliseconds: the conversion is exact.
        (self.end - self.start) as f64 / MINUTE_MS as f64
    }
}

fn span(block: &sched::Block) -> Option<Span<'_>> {
    let start = Instant::parse_rfc3339(&block.start).ok()?.epoch_ms();
    let end = Instant::parse_rfc3339(&block.end).ok()?.epoch_ms();
    (end > start).then_some(Span {
        task_id: &block.task_id,
        start,
        end,
    })
}

fn instant(epoch_ms: i64) -> Option<Instant> {
    Instant::from_epoch_ms(epoch_ms)
}

/// The local days `[start, end)` touches.
fn days(zone: &OwnerZone, start: i64, end: i64) -> Vec<CalendarDate> {
    let mut found = Vec::new();
    let Some(mut day) = instant(start).and_then(|at| zone.date_of(at)) else {
        return found;
    };
    // A plan's blocks span at most the 366-day horizon and its neighbours.
    for _ in 0..800 {
        found.push(day);
        let Some(next) = zone.end_of(day) else {
            break;
        };
        if next.epoch_ms() >= end {
            break;
        }
        let Some(following) = zone.date_of(next) else {
            break;
        };
        day = following;
    }
    found
}

/// The minutes of `[start, end)` on each local day it touches.
fn day_minutes(zone: &OwnerZone, start: i64, end: i64) -> Vec<(CalendarDate, f64)> {
    let mut minutes = Vec::new();
    for day in days(zone, start, end) {
        let (Some(from), Some(to)) = (zone.start_of(day), zone.end_of(day)) else {
            continue;
        };
        let piece = Span {
            task_id: "",
            start: start.max(from.epoch_ms()),
            end: end.min(to.epoch_ms()),
        };
        if piece.end > piece.start {
            minutes.push((day, piece.minutes()));
        }
    }
    minutes
}

fn date_param(finding: &Violation) -> Option<&str> {
    match finding.params.get("date") {
        Some(ParamValue::Text(date)) => Some(date.as_str()),
        _ => None,
    }
}

/// The days the plan's audited blocks (`candidate` and its locked blocks)
/// touch, and the days on which a run of focus without a break that holds
/// one of them starts and runs too long, as the validator's H6 forms them
/// (`history` counts, but only next to an audited block).
fn own_days_and_runs(
    input: &sched::ScheduleInput,
    own: &Own,
    zone: &OwnerZone,
    candidate: &[sched::Block],
    history: &[sched::Block],
) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut own_days = BTreeSet::new();
    let mut occupied: Vec<(Span<'_>, bool)> = Vec::new();
    for block in candidate.iter().chain(&input.locked_blocks) {
        let Some(span) = span(block) else { continue };
        let mine = own.has(span.task_id);
        if mine {
            for day in days(zone, span.start, span.end) {
                own_days.insert(day.to_string());
            }
        }
        occupied.push((span, mine));
    }
    occupied.extend(history.iter().filter_map(span).map(|span| (span, false)));

    let mut own_runs = BTreeSet::new();
    let to_ms = |minutes: f64| minutes * 60_000.0;
    let (break_after_ms, break_ms) = (
        to_ms(input.prefs.break_after_min),
        to_ms(input.prefs.break_min),
    );
    if break_after_ms <= 0.0 {
        return (own_days, own_runs);
    }
    occupied.sort_by(|(a, _), (b, _)| a.start.cmp(&b.start).then(a.end.cmp(&b.end)));
    let mut run: Option<(i64, i64, bool)> = None;
    let mut close = |run: Option<(i64, i64, bool)>| {
        if let Some((start, end, true)) = run
            && to_f64(end - start) > break_after_ms
            && let Some(day) = instant(start).and_then(|at| zone.date_of(at))
        {
            own_runs.insert(day.to_string());
        }
    };
    for (span, mine) in occupied {
        match run {
            Some((start, end, any)) if to_f64(span.start - end) < break_ms => {
                run = Some((start, end.max(span.end), any || mine));
            }
            _ => {
                close(run);
                run = Some((span.start, span.end, mine));
            }
        }
    }
    close(run);
    (own_days, own_runs)
}

#[allow(clippy::cast_precision_loss)]
fn to_f64(ms: i64) -> f64 {
    // Far below 2^53 milliseconds: the conversion is exact.
    ms as f64
}

/// The validator's `findings` on `candidate` that are about the plan
/// (DECISIONS D47): those naming one of its blocks, else one of its tasks,
/// and a day's focus or a run without a break that holds one of its audited
/// blocks (`candidate` or its locked blocks). What concerns only blocks the
/// plan does not use (another plan's, a finished block's stand-in) is left
/// out. Everything else (an input fault) stays.
#[must_use]
pub fn findings(
    input: &sched::ScheduleInput,
    own: &Own,
    candidate: &[sched::Block],
    history: &[sched::Block],
    findings: Vec<Violation>,
) -> Vec<Violation> {
    if own.is_all(input) || findings.is_empty() {
        return findings;
    }
    let zone = OwnerZone::named(&input.time_zone);
    let (own_days, own_runs) = zone.as_ref().map_or_else(
        || (BTreeSet::new(), BTreeSet::new()),
        |zone| own_days_and_runs(input, own, zone, candidate, history),
    );
    findings
        .into_iter()
        .filter(|finding| {
            if let Some(blocks) = finding.blocks.as_ref().filter(|blocks| !blocks.is_empty()) {
                return blocks.iter().any(|block| own.has(&block.task_id));
            }
            if let Some(task_id) = &finding.task_id {
                return own.has(task_id);
            }
            // Without the zone the days cannot be told apart: they stay.
            match finding.message_code {
                ViolationMessageCode::H6DailyFocusExceeded => {
                    zone.is_none() || date_param(finding).is_some_and(|day| own_days.contains(day))
                }
                ViolationMessageCode::H6BreakMissing => {
                    zone.is_none() || date_param(finding).is_some_and(|day| own_runs.contains(day))
                }
                _ => true,
            }
        })
        .collect()
}

/// A generated candidate as the plan answers for it.
#[derive(Debug, Clone, PartialEq)]
pub struct OwnCandidate {
    pub feasible: bool,
    pub explanation: Vec<String>,
    pub explanation_items: Vec<CodedItem>,
    pub metrics: PlanMetrics,
}

fn horizon_fault() -> AppError {
    // As for generation: the validator fails only when the time zone database
    // cannot place an instant of a validated input.
    DomainError::invalid(
        "/horizon",
        "the horizon cannot be scheduled in the availability time zone",
    )
    .into()
}

/// `generated` as the plan answers for it (DECISIONS D37, D47). Without
/// other tasks in `input` it is the scheduler's. Otherwise:
///
/// * the placement summary counts the plan's tasks ([`planning::own_placement`]);
/// * an infeasible candidate is audited again ([`findings`]): feasible when
///   nothing is left about the plan, its explanation's verdict and listed
///   findings (at most four, as the generator's) the plan's own;
/// * its measures are the plan's own ([`metrics_of`]).
///
/// # Errors
///
/// Only when the validator cannot place an instant of the horizon.
pub fn candidate(
    input: &sched::ScheduleInput,
    own: &Own,
    history: &[sched::Block],
    risk_level: sched::RiskLevel,
    generated: &Generated,
) -> Result<OwnCandidate, AppError> {
    let mut view = OwnCandidate {
        feasible: generated.feasible,
        explanation: generated.explanation.clone(),
        explanation_items: generated
            .explanation_items
            .iter()
            .map(|item| coded(item.code.as_str(), &item.params))
            .collect(),
        metrics: metrics(generated),
    };
    if own.is_all(input) {
        return Ok(view);
    }
    if let Some(placed) = planning::own_placement(input, own.ids(), &generated.blocks) {
        planning::own_summary(placed, &mut view.explanation, &mut view.explanation_items);
    }
    if !generated.feasible {
        let options = ValidateOptions {
            risk_level,
            history_blocks: history,
        };
        let audit = validate(input, &generated.blocks, &options).map_err(|_| horizon_fault())?;
        let left = findings(input, own, &generated.blocks, history, audit);
        view.feasible = left.is_empty();
        verdict(&left, &mut view.explanation, &mut view.explanation_items);
    }
    if !own.measures_all(input) {
        view.metrics = metrics_of(input, own, &generated.blocks, history, view.metrics);
    }
    Ok(view)
}

/// Rewrites the generator's verdict line (`infeasible_summary` and the
/// findings it lists after it) to `left`: `constraints_satisfied` without
/// any, else the count, the rules and the first four.
fn verdict(left: &[Violation], explanation: &mut Vec<String>, items: &mut Vec<CodedItem>) {
    let infeasible = GeneratorExplanationCode::InfeasibleSummary.as_str();
    let Some(index) = items.iter().position(|item| item.code == infeasible) else {
        return;
    };
    let listed = items[index]
        .params
        .iter()
        .find(|(name, _)| name == "violationCount")
        .and_then(|(_, value)| match value {
            CodeParam::Number(count) => Some(*count),
            CodeParam::Text(_) => None,
        })
        .map_or(0, |count| {
            // A whole count of a few findings.
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let count = count.max(0.0) as usize;
            count.min(LISTED_FINDINGS)
        });
    let end = (index + 1 + listed).min(items.len()).min(explanation.len());
    let mut lines: Vec<(String, CodedItem)> = Vec::new();
    if left.is_empty() {
        lines.push((
            "All hard constraints H1-H8 satisfied.".to_owned(),
            coded(
                GeneratorExplanationCode::ConstraintsSatisfied.as_str(),
                &Params::none(),
            ),
        ));
    } else {
        let mut kinds: Vec<&str> = left.iter().map(|finding| finding.code.as_str()).collect();
        kinds.sort();
        kinds.dedup();
        // A count of findings is far below 2^53.
        #[allow(clippy::cast_precision_loss)]
        let count = left.len() as f64;
        lines.push((
            format!(
                "Infeasible with {} hard violation(s): {}.",
                left.len(),
                kinds.join(", ")
            ),
            coded(infeasible, &Params::none().number("violationCount", count)),
        ));
        for finding in left.iter().take(LISTED_FINDINGS) {
            lines.push((
                finding.message.clone(),
                coded(finding.message_code.as_str(), &finding.params),
            ));
        }
    }
    let (texts, coded_items): (Vec<String>, Vec<CodedItem>) = lines.into_iter().unzip();
    explanation.splice(index..end, texts);
    items.splice(index..end, coded_items);
}

/// The measures of a candidate over the plan's own tasks (DECISIONS D47):
/// its blocks, its locked blocks and its history that are of the plan's
/// tasks. `changed_blocks` and `capacity_deficit_min` stay the scheduler's
/// (they count the plan's blocks and its tasks' capacity already). The rules
/// are the scheduler's (`buildMetrics`): the focus minutes, the loads per
/// local day, the changes of task between neighbouring blocks of a day, the
/// least slack to a due (to the horizon's end without one), the shortfall and
/// the share of the requirement covered.
#[must_use]
pub fn metrics_of<'a>(
    input: &'a sched::ScheduleInput,
    own: &'a Own,
    candidate: &'a [sched::Block],
    history: &'a [sched::Block],
    scheduler: PlanMetrics,
) -> PlanMetrics {
    let Some(zone) = OwnerZone::named(&input.time_zone) else {
        return scheduler;
    };
    let mine = |block: &&sched::Block| own.counts(&block.task_id);
    // A stand-in's minutes are its task's history: they hold time and count
    // as focus, but cover nothing to place.
    let counted = |span: Span<'a>| Span {
        task_id: own.task_of(span.task_id),
        ..span
    };
    let placed: Vec<Span<'_>> = candidate
        .iter()
        .chain(&input.locked_blocks)
        .filter(|block| own.has(&block.task_id))
        .filter_map(span)
        .collect();
    let mut intervals: Vec<Span<'_>> = candidate
        .iter()
        .chain(&input.locked_blocks)
        .chain(history)
        .filter(mine)
        .filter_map(span)
        .map(counted)
        .collect();
    intervals.sort_by(|a, b| a.start.cmp(&b.start).then(a.end.cmp(&b.end)));

    let total_focus_min = intervals.iter().fold(0.0, |sum, span| sum + span.minutes());
    let mut loads: BTreeMap<CalendarDate, f64> = BTreeMap::new();
    for span in &intervals {
        for (day, minutes) in day_minutes(&zone, span.start, span.end) {
            *loads.entry(day).or_insert(0.0) += minutes;
        }
    }
    let max_daily_load_min = loads.values().fold(0.0, |most, load| js::max(most, *load));
    // A count of days is far below 2^53.
    #[allow(clippy::cast_precision_loss)]
    let avg_daily_load_min = if loads.is_empty() {
        0.0
    } else {
        loads.values().sum::<f64>() / loads.len() as f64
    };
    let day_at = |at: i64| instant(at).and_then(|at| zone.date_of(at));
    let mut context_switches = 0.0;
    for pair in intervals.windows(2) {
        let (previous, current) = (pair[0], pair[1]);
        if previous.task_id != current.task_id
            && day_at(previous.start.max(previous.end - 1)) == day_at(current.start)
        {
            context_switches += 1.0;
        }
    }

    let parse = |text: &str| Instant::parse_rfc3339(text).ok().map(Instant::epoch_ms);
    let horizon_start = parse(&input.horizon.start).unwrap_or(0);
    let horizon_end = parse(&input.horizon.end).unwrap_or(horizon_start);
    let mut least: Option<f64> = None;
    let mut shortfall = 0.0;
    let mut target = 0.0;
    let mut covered = 0.0;
    for task in input.tasks.iter().filter(|task| own.has(&task.id)) {
        let last_end = intervals
            .iter()
            .filter(|span| span.task_id == task.id)
            .map(|span| span.end)
            .max()
            .unwrap_or(horizon_start);
        if let Some(due) = task.due_at.as_deref().and_then(parse) {
            let buffer_ms = task.buffer_before_due_min.unwrap_or(0.0) * 60_000.0;
            let slack = (to_f64(due) - buffer_ms - to_f64(last_end)) / 60_000.0;
            least = Some(least.map_or(slack, |least| js::min(least, slack)));
        }
        let required = task_required_minutes(task, input.prefs.risk_level);
        let done: f64 = placed
            .iter()
            .filter(|span| span.task_id == task.id)
            .map(Span::minutes)
            .sum();
        shortfall += js::max(0.0, required - done);
        target += required;
        covered += js::min(required, done);
    }
    let last_end = intervals
        .iter()
        .map(|span| span.end)
        .fold(horizon_start, i64::max);
    PlanMetrics {
        total_focus_min,
        min_slack_min: least.unwrap_or_else(|| to_f64(horizon_end - last_end) / 60_000.0),
        max_daily_load_min,
        avg_daily_load_min,
        context_switches,
        changed_blocks: scheduler.changed_blocks,
        deficit_min: shortfall,
        capacity_deficit_min: scheduler.capacity_deficit_min,
        p90_coverage_ratio: if target > 0.0 { covered / target } else { 1.0 },
    }
}
