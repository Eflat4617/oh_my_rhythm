//! Plans: make schedule candidates for a scope, read them, make them again
//! (`createPlan`, `getPlan`, `regeneratePlan`; SERVER-SPEC §3.7, §5.13;
//! reference: `PlanService` in `services/api/src/application/plan-service.ts`).
//!
//! The caller never sends scheduler input: it is assembled from the tasks,
//! the available hours and the appointments ([`crate::planning`]). The
//! generator is deterministic, so the same stored state gives the same
//! candidates again.

use ohmydate_domain::{
    CodeParam, CodedItem, DomainError, Id, Instant, Plan, PlanBlock, PlanCandidate, PlanHorizon,
    PlanMetrics, PlanPolicy, PlanScope, PlanStatus, Version, parse_plan_horizon,
    validate_plan_request,
};
use ohmydate_scheduler::codes::{ParamValue, Params};
use ohmydate_scheduler::generate::{GenerateResult, PlanCandidate as Generated, generate};
use ohmydate_scheduler::types::{self as sched, GenerateOptions, PolicyName, ScheduleInput};
use ohmydate_store::{StoreError, plans as rows};

use crate::own::{self, Own};
use crate::planning::{self, Assembled, Gathered, ScopeMode};
use crate::{AppError, Unit, settings};

/// A request to plan (the contract's `PlanCreate`). Instants arrive as the
/// caller wrote them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanCreate {
    pub scope: PlanScope,
    pub horizon_start: String,
    pub horizon_end: String,
    /// The policies to make candidates for, in order; `None` is all three.
    pub policies: Option<Vec<PlanPolicy>>,
}

/// A plan with its candidates (the contract's `Plan` without `ownerId`).
#[derive(Debug, Clone, PartialEq)]
pub struct PlanView {
    pub plan: Plan,
    /// In position order.
    pub candidates: Vec<PlanCandidate>,
}

/// The scheduler's answer, the input it answered, that input's history and
/// the tasks the plan answers for (DECISIONS D47).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Generation {
    pub(crate) input: ScheduleInput,
    pub(crate) history: Vec<sched::Block>,
    pub(crate) own: Own,
    pub(crate) result: GenerateResult,
}

fn policy_name(policy: PlanPolicy) -> PolicyName {
    match policy {
        PlanPolicy::FrontLoaded => PolicyName::FrontLoaded,
        PlanPolicy::Balanced => PolicyName::Balanced,
        PlanPolicy::FocusBlocked => PolicyName::FocusBlocked,
    }
}

pub(crate) fn plan_policy(policy: PolicyName) -> PlanPolicy {
    match policy {
        PolicyName::FrontLoaded => PlanPolicy::FrontLoaded,
        PolicyName::Balanced => PlanPolicy::Balanced,
        PolicyName::FocusBlocked => PlanPolicy::FocusBlocked,
    }
}

fn run_generator(
    assembled: Assembled,
    policies: Option<&[PlanPolicy]>,
) -> Result<Generation, AppError> {
    let input = assembled.input;
    let options = GenerateOptions {
        policies: policies.map(|policies| policies.iter().copied().map(policy_name).collect()),
        seed: None,
        max_local_improvement: None,
    };
    // The generator fails only when the time zone database cannot place an
    // instant of a validated input: a horizon at the edge of the calendar.
    let result = generate(&input, &options).map_err(|_| {
        AppError::from(DomainError::invalid(
            "/horizon",
            "the horizon cannot be scheduled in the availability time zone",
        ))
    })?;
    Ok(Generation {
        input,
        history: assembled.history_blocks,
        own: assembled.own,
        result,
    })
}

/// The live plan, or 404.
pub(crate) fn live_plan(unit: &Unit<'_>, id: &Id) -> Result<Plan, AppError> {
    match rows::get(unit.connection, id)? {
        Some(plan) if plan.deleted_at.is_none() => Ok(plan),
        _ => Err(DomainError::not_found("plan", id).into()),
    }
}

pub(crate) fn coded(code: &str, params: &Params) -> CodedItem {
    let mut params: Vec<(String, CodeParam)> = params
        .iter()
        .map(|(name, value)| {
            let value = match value {
                ParamValue::Number(number) => CodeParam::Number(*number),
                ParamValue::Text(text) => CodeParam::Text(text.clone()),
            };
            (name.to_owned(), value)
        })
        .collect();
    // A stored item comes back ordered by name; so does a fresh one.
    params.sort_by(|left, right| left.0.cmp(&right.0));
    CodedItem {
        code: code.to_owned(),
        params,
    }
}

/// The scheduler printed something that is not an id or an instant of its
/// input: a defect, reported like a value the store cannot hold.
fn malformed() -> AppError {
    StoreError::Corrupt {
        table: "plan_candidate",
        column: "blocks",
    }
    .into()
}

pub(crate) fn plan_block(block: &sched::Block) -> Result<PlanBlock, AppError> {
    Ok(PlanBlock {
        task_id: Id::parse(&block.task_id).ok_or_else(malformed)?,
        start_at: Instant::parse_rfc3339(&block.start).map_err(|_| malformed())?,
        end_at: Instant::parse_rfc3339(&block.end).map_err(|_| malformed())?,
    })
}

pub(crate) fn metrics(generated: &Generated) -> PlanMetrics {
    let metrics = &generated.metrics;
    PlanMetrics {
        total_focus_min: metrics.total_focus_min,
        min_slack_min: metrics.min_slack_min,
        max_daily_load_min: metrics.max_daily_load_min,
        avg_daily_load_min: metrics.avg_daily_load_min,
        context_switches: metrics.context_switches,
        changed_blocks: metrics.changed_blocks,
        deficit_min: metrics.deficit_min,
        capacity_deficit_min: metrics.capacity_deficit_min,
        p90_coverage_ratio: metrics.p90_coverage_ratio,
    }
}

/// Stores the generator's candidates for `plan_id` (`mapCandidates`): the
/// plan's diversity note goes with the first candidate only. Each is stored
/// as the plan answers for it ([`own::candidate`]): its placement summary
/// (DECISIONS D37), its feasibility, verdict and measures (D47) count the
/// plan's own tasks only.
fn store_candidates(
    unit: &Unit<'_>,
    plan_id: &Id,
    generation: &Generation,
    now: Instant,
) -> Result<Vec<PlanCandidate>, AppError> {
    let result = &generation.result;
    let mut stored = Vec::with_capacity(result.candidates.len());
    for (position, generated) in (0_u32..).zip(&result.candidates) {
        let first = position == 0;
        let view = own::candidate(
            &generation.input,
            &generation.own,
            &generation.history,
            generation.input.prefs.risk_level,
            generated,
        )?;
        let candidate = PlanCandidate {
            id: unit.ids.next_id(),
            plan_id: plan_id.clone(),
            position,
            policy: plan_policy(generated.policy),
            blocks: generated
                .blocks
                .iter()
                .map(plan_block)
                .collect::<Result<_, _>>()?,
            metrics: view.metrics,
            feasible: view.feasible,
            explanation: view.explanation,
            explanation_items: view.explanation_items,
            diversity_note: result.diversity_note.clone().filter(|_| first),
            diversity_note_items: result
                .diversity_note_items
                .iter()
                .flatten()
                .filter(|_| first)
                .map(|item| coded(item.code.as_str(), &item.params))
                .collect(),
            generator_version: generated.generator_version.to_owned(),
            input_hash: generated.input_hash.clone(),
            version: Version::INITIAL,
            created_at: now,
            updated_at: now,
        };
        rows::insert_candidate(unit.connection, &candidate)?;
        stored.push(candidate);
    }
    Ok(stored)
}

/// What a new plan of `request` would be: its horizon, the state it is
/// made from and the scheduler's answer. Writes nothing.
pub(crate) fn prepare_create(
    unit: &Unit<'_>,
    request: &PlanCreate,
) -> Result<(PlanHorizon, Gathered, Generation), AppError> {
    validate_plan_request(&request.scope, request.policies.as_deref())?;
    let horizon = parse_plan_horizon(&request.horizon_start, &request.horizon_end)?;
    let now = unit.clock.now();
    let owner = settings::owner(unit)?;
    let gathered = planning::gather(unit, &request.scope, horizon, ScopeMode::Create)?;
    let seed = planning::derive_seed(&planning::create_seed_key(
        &owner.id,
        &request.scope,
        horizon,
        &gathered.availability.time_zone,
        gathered.availability.version,
        &gathered.task_ids(),
    ));
    let assembled = planning::assemble(&gathered.source(now, horizon, None, seed))?;
    let generation = run_generator(assembled, request.policies.as_deref())?;
    Ok((horizon, gathered, generation))
}

/// Makes a plan's candidates and stores them as a draft plan at version 1
/// (`createPlan`).
///
/// Refused, in this order:
///
/// * 422 for a scope of no or more than 100 task ids (`/scope/taskIds`) or
///   policies that are empty or repeat one (`/policies`);
/// * 422 for a horizon that is not whole minutes, does not run forward or is
///   longer than 366 days (`/horizon/start`, `/horizon/end`);
/// * 404 for a goal that does not exist, 422 for one without live tasks
///   (`/scope/goalId`), for an unknown or deleted task (`/scope/<id>`) and
///   for a task to plan without an estimate (`missing_estimate`, also under
///   `/scope/<id>`);
/// * 422 under `/commitments` when the appointments expand to more than
///   2,000 occurrences in the horizon or a stored rule does not expand.
///
/// The horizon is kept in its canonical spelling, and the seed is derived
/// from that spelling (the reference uses the request's), so a horizon
/// written two ways plans the same.
pub fn create(unit: &Unit<'_>, request: &PlanCreate) -> Result<PlanView, AppError> {
    let (horizon, gathered, generation) = prepare_create(unit, request)?;
    let now = unit.clock.now();
    let plan = Plan {
        id: unit.ids.next_id(),
        scope: request.scope.clone(),
        status: PlanStatus::Draft,
        current_version_id: None,
        availability_version: gathered.availability.version,
        horizon,
        time_zone: gathered.availability.time_zone,
        version: Version::INITIAL,
        created_at: now,
        updated_at: now,
        deleted_at: None,
    };
    rows::insert(unit.connection, &plan)?;
    let candidates = store_candidates(unit, &plan.id, &generation, now)?;
    Ok(PlanView { plan, candidates })
}

/// A live plan with its candidates (`getPlan`), or 404.
pub fn get(unit: &Unit<'_>, id: &Id) -> Result<PlanView, AppError> {
    let plan = live_plan(unit, id)?;
    let candidates = rows::candidates(unit.connection, &plan.id)?;
    Ok(PlanView { plan, candidates })
}

/// What regenerating `plan` would give, without writing.
pub(crate) fn prepare_regenerate(
    unit: &Unit<'_>,
    plan: &Plan,
) -> Result<(Gathered, Generation), AppError> {
    let now = unit.clock.now();
    let owner = settings::owner(unit)?;
    let gathered = planning::gather(unit, &plan.scope, plan.horizon, ScopeMode::Conflict)?;
    let seed = planning::derive_seed(&planning::regenerate_seed_key(
        &owner.id,
        &plan.id,
        plan.horizon,
        gathered.availability.version,
        &gathered.availability.time_zone,
        &gathered.task_ids(),
    ));
    let assembled = planning::assemble(&gathered.source(now, plan.horizon, Some(&plan.id), seed))?;
    let mut policies: Vec<PlanPolicy> = Vec::new();
    for candidate in rows::candidates(unit.connection, &plan.id)? {
        if !policies.contains(&candidate.policy) {
            policies.push(candidate.policy);
        }
    }
    let generation = run_generator(
        assembled,
        (!policies.is_empty()).then_some(policies.as_slice()),
    )?;
    Ok((gathered, generation))
}

/// Makes the plan's candidates again from the current state and replaces
/// them (`regeneratePlan`).
///
/// The plan keeps its scope and horizon; the time zone and availability
/// version become the current ones. The policies are those of its candidates
/// (a policy the scheduler dropped as a look-alike does not come back), all
/// three when it has none. Blocks of an active plan that are not locked may
/// move; locked ones and other plans' blocks stay where they are.
///
/// 404 for a plan that does not exist, then 412 `version_conflict` when
/// `expected` is not its version, then 409 `illegal_transition` when its
/// scope no longer resolves (a task deleted, a goal without tasks), and the
/// refusals of [`create`] for estimates and appointments.
pub fn regenerate(unit: &Unit<'_>, id: &Id, expected: Version) -> Result<PlanView, AppError> {
    let plan = live_plan(unit, id)?;
    if plan.version != expected {
        return Err(DomainError::VersionConflict {
            expected,
            actual: Some(plan.version),
        }
        .into());
    }
    let (gathered, generation) = prepare_regenerate(unit, &plan)?;
    let now = unit.clock.now();
    let plan = Plan {
        availability_version: gathered.availability.version,
        time_zone: gathered.availability.time_zone,
        version: plan.version.next(),
        updated_at: now,
        ..plan
    };
    rows::update(unit.connection, &plan)?;
    rows::delete_candidates(unit.connection, &plan.id, now)?;
    let candidates = store_candidates(unit, &plan.id, &generation, now)?;
    Ok(PlanView { plan, candidates })
}

#[cfg(test)]
pub(crate) mod tests {
    use ohmydate_domain::{
        AnswerAction, AvailabilityKind, AvailabilityPrefs, AvailabilityPut, AvailabilityRule,
        BlockStatus, Clock, Commitment, CommitmentSource, CurrentProgress, Estimate,
        EstimateMethod, EstimatedScope, IntakeAnswer, IntakeField, IntakeInput, IntakeValue,
        LocalTime, PlanVersion, PlanVersionAuthor, ProblemCode, RiskLevel, ScheduleBlock, Task,
        TaskCreate,
    };
    use ohmydate_scheduler::canonical::{canonical_json, sha256_hex};
    use ohmydate_store::{blocks, commitments as commitment_rows, estimates};

    use super::*;
    use crate::intake::{IntakeSessionCreate, answer_questions, approve_draft, create_session};
    use crate::testing::{TestApp, id};
    use crate::{availability, commitments as commitment_cases, tasks};

    /// 2026-11-10T00:00:00.000Z, a Tuesday, the day before [`HORIZON`].
    pub(crate) const NOW_MS: i64 = 1_794_268_800_000;
    pub(crate) const MINUTE_MS: i64 = 60_000;
    pub(crate) const HOUR_MS: i64 = 3_600_000;
    /// 2026-11-11T00:00:00.000Z, a Wednesday.
    pub(crate) const HORIZON_START_MS: i64 = 1_794_355_200_000;
    pub(crate) const HORIZON: (&str, &str) = ("2026-11-11T00:00:00Z", "2026-11-14T00:00:00Z");

    pub(crate) fn at(epoch_ms: i64) -> Instant {
        Instant::from_epoch_ms(epoch_ms).unwrap()
    }

    /// An app whose clock reads [`NOW_MS`].
    pub(crate) fn new_app() -> TestApp {
        let test = TestApp::new();
        test.clock.advance_ms(NOW_MS - TestApp::START_MS);
        test
    }

    pub(crate) fn run<T>(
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

    pub(crate) fn read<T>(
        test: &TestApp,
        work: impl FnOnce(&Unit<'_>) -> Result<T, AppError>,
    ) -> T {
        test.app.read(work).unwrap()
    }

    pub(crate) fn domain(error: &AppError) -> &DomainError {
        match error {
            AppError::Domain(error) => error,
            other => panic!("expected a domain error, got {other:?}"),
        }
    }

    pub(crate) fn paths(error: &AppError) -> Vec<String> {
        match domain(error) {
            DomainError::ValidationFailed(issues) => {
                issues.iter().map(|issue| issue.path.clone()).collect()
            }
            other => panic!("expected validation_failed, got {other:?}"),
        }
    }

    pub(crate) fn count(test: &TestApp, table: &str) -> i64 {
        test.app
            .store()
            .read(|connection| {
                connection.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                    row.get(0)
                })
            })
            .unwrap()
    }

    pub(crate) fn time(text: &str) -> LocalTime {
        LocalTime::parse(text).unwrap()
    }

    /// The reference's `AVAILABILITY_BODY`: every day 09:00–18:00 in
    /// `time_zone`, 480 focus minutes a day, a 15-minute break after an hour,
    /// P50. Returns the new availability version.
    pub(crate) fn put_hours(test: &TestApp, time_zone: &str) -> Version {
        let current = read(test, availability::version);
        let put = AvailabilityPut {
            time_zone: time_zone.into(),
            rules: (1..=7)
                .map(|weekday| AvailabilityRule {
                    weekday,
                    start: time("09:00"),
                    end: time("18:00"),
                    kind: AvailabilityKind::Work,
                })
                .collect(),
            exceptions: Vec::new(),
            prefs: AvailabilityPrefs {
                max_daily_focus_min: 480,
                break_after_min: 60,
                break_min: 15,
                day_start: time("08:00"),
                day_end: time("18:00"),
                risk_level: RiskLevel::P50,
            },
        };
        run(test, |unit| availability::put(unit, &put, current))
            .unwrap()
            .version
    }

    /// The reference's `seedTask`.
    pub(crate) struct Seed<'a> {
        pub(crate) title: &'a str,
        pub(crate) estimate: Option<(u32, u32)>,
        pub(crate) due_at: Option<&'a str>,
        pub(crate) depends_on: Vec<Id>,
        pub(crate) done: bool,
        pub(crate) splittable: bool,
    }

    impl Default for Seed<'_> {
        fn default() -> Self {
            Self {
                title: "Plan task",
                estimate: Some((60, 60)),
                due_at: None,
                depends_on: Vec::new(),
                done: false,
                splittable: true,
            }
        }
    }

    pub(crate) fn put_estimate(
        unit: &Unit<'_>,
        task_id: &Id,
        p50: u32,
        p90: u32,
    ) -> Result<(), AppError> {
        let now = unit.clock.now();
        estimates::insert(
            unit.connection,
            &Estimate {
                id: unit.ids.next_id(),
                task_id: task_id.clone(),
                p50_minutes: p50,
                p90_minutes: p90,
                method: EstimateMethod::Template,
                confidence: 0.6,
                is_current: true,
                is_base: true,
                version: Version::INITIAL,
                created_at: now,
                updated_at: now,
            },
        )?;
        Ok(())
    }

    /// Soft-deletes a task without the use case, which also releases its
    /// blocks (DECISIONS D29): a deletion from outside, as the reference's
    /// provider deletion or a file kept from before the fork.
    pub(crate) fn delete_quietly(test: &TestApp, task: &Task) {
        run(test, |unit| {
            unit.connection
                .execute(
                    "UPDATE task SET deleted_at = ?2, version = version + 1 WHERE id = ?1",
                    (task.id.as_str(), unit.clock.now().epoch_ms()),
                )
                .map_err(ohmydate_store::StoreError::from)?;
            Ok(())
        })
        .unwrap();
    }

    pub(crate) fn seed_task(test: &TestApp, seed: Seed<'_>) -> Task {
        run(test, |unit| {
            let task = tasks::create(
                unit,
                &TaskCreate {
                    title: seed.title.into(),
                    due_at: seed.due_at.map(str::to_owned),
                    depends_on: Some(seed.depends_on.clone()),
                    splittable: Some(seed.splittable),
                    ..TaskCreate::default()
                },
            )?;
            if let Some((p50, p90)) = seed.estimate {
                put_estimate(unit, &task.id, p50, p90)?;
            }
            if seed.done {
                return tasks::complete(unit, &task.id, task.version);
            }
            Ok(task)
        })
        .unwrap()
    }

    pub(crate) fn request(scope: PlanScope) -> PlanCreate {
        PlanCreate {
            scope,
            horizon_start: HORIZON.0.into(),
            horizon_end: HORIZON.1.into(),
            policies: Some(vec![PlanPolicy::Balanced]),
        }
    }

    pub(crate) fn for_tasks(tasks: &[&Task]) -> PlanCreate {
        request(PlanScope::Tasks(
            tasks.iter().map(|task| task.id.clone()).collect(),
        ))
    }

    pub(crate) fn create_plan(test: &TestApp, tasks: &[&Task]) -> PlanView {
        run(test, |unit| create(unit, &for_tasks(tasks))).unwrap()
    }

    pub(crate) fn scheduled(view: &PlanView) -> Vec<Id> {
        let mut ids: Vec<Id> = view
            .candidates
            .iter()
            .flat_map(|candidate| candidate.blocks.iter().map(|block| block.task_id.clone()))
            .collect();
        ids.sort();
        ids.dedup();
        ids
    }

    pub(crate) fn overlaps(block: &PlanBlock, start: Instant, end: Instant) -> bool {
        block.start_at < end && block.end_at > start
    }

    /// Stores candidate `index` as the plan's approved version the way an
    /// approval leaves it (the approval itself is task A4): a version, its
    /// blocks, the plan active at its next version.
    pub(crate) fn approve_directly(
        test: &TestApp,
        view: &PlanView,
        index: usize,
    ) -> Vec<ScheduleBlock> {
        run(test, |unit| {
            let now = unit.clock.now();
            let candidate = &view.candidates[index];
            let plan = rows::get(unit.connection, &view.plan.id)?.unwrap();
            let version = PlanVersion {
                id: unit.ids.next_id(),
                plan_id: plan.id.clone(),
                seq: 1,
                candidate_id: Some(candidate.id.clone()),
                reason: None,
                created_by: PlanVersionAuthor::User,
                availability_version: plan.availability_version,
                version: Version::INITIAL,
                created_at: now,
                updated_at: now,
            };
            rows::insert_version(unit.connection, &version)?;
            let mut created = Vec::new();
            for block in &candidate.blocks {
                let block = ScheduleBlock {
                    id: unit.ids.next_id(),
                    plan_version_id: version.id.clone(),
                    task_id: block.task_id.clone(),
                    start_at: block.start_at,
                    end_at: block.end_at,
                    locked: false,
                    status: BlockStatus::Planned,
                    version: Version::INITIAL,
                    created_at: now,
                    updated_at: now,
                };
                blocks::insert(unit.connection, &block)?;
                created.push(block);
            }
            rows::update(
                unit.connection,
                &Plan {
                    status: PlanStatus::Active,
                    current_version_id: Some(version.id),
                    version: plan.version.next(),
                    updated_at: now,
                    ..plan
                },
            )?;
            Ok(created)
        })
        .unwrap()
    }

    /// An appointment written straight into the store, as a legacy row would
    /// be (the use-case refuses old starts and long counts).
    pub(crate) fn store_commitment(test: &TestApp, start: &str, end: &str, rule: Option<&str>) {
        run(test, |unit| {
            let now = unit.clock.now();
            commitment_rows::insert(
                unit.connection,
                &Commitment {
                    id: unit.ids.next_id(),
                    title: "약속".into(),
                    start_at: Instant::parse_rfc3339(start).unwrap(),
                    end_at: Instant::parse_rfc3339(end).unwrap(),
                    time_zone: "UTC".into(),
                    rrule: rule.map(str::to_owned),
                    source: CommitmentSource::Manual,
                    external: None,
                    kind: ohmydate_domain::CommitmentKind::Appointment,
                    term_id: None,
                    course_key: None,
                    location: None,
                    version: Version::INITIAL,
                    created_at: now,
                    updated_at: now,
                },
            )?;
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_new_plan_is_a_draft_with_candidates_in_the_order_asked_and_reads_back_whole() {
        let test = new_app();
        let version = put_hours(&test, "UTC");
        let task = seed_task(
            &test,
            Seed {
                due_at: Some("2026-11-13T18:00:00Z"),
                ..Seed::default()
            },
        );
        let view = run(&test, |unit| {
            create(
                unit,
                &PlanCreate {
                    policies: Some(vec![PlanPolicy::FocusBlocked, PlanPolicy::FrontLoaded]),
                    ..for_tasks(&[&task])
                },
            )
        })
        .unwrap();
        let plan = &view.plan;
        assert_eq!(plan.status, PlanStatus::Draft);
        assert_eq!(plan.version, Version::INITIAL);
        assert_eq!(plan.current_version_id, None);
        assert_eq!(plan.availability_version, version);
        assert_eq!(plan.time_zone, "UTC");
        assert_eq!(plan.scope, PlanScope::Tasks(vec![task.id.clone()]));
        assert_eq!(plan.horizon.start.to_rfc3339(), "2026-11-11T00:00:00.000Z");
        assert_eq!(plan.horizon.end.to_rfc3339(), "2026-11-14T00:00:00.000Z");
        assert!(!view.candidates.is_empty() && view.candidates.len() <= 2);
        assert_eq!(view.candidates[0].policy, PlanPolicy::FocusBlocked);
        for (position, candidate) in (0_u32..).zip(&view.candidates) {
            assert_eq!(candidate.position, position);
            assert_eq!(candidate.plan_id, plan.id);
            assert!(candidate.feasible, "{candidate:?}");
            assert_eq!(candidate.generator_version, "m3-02.8");
            assert_eq!(candidate.input_hash.len(), 64);
            assert_eq!(
                candidate.explanation.len(),
                candidate.explanation_items.len()
            );
            let minutes: i64 = candidate
                .blocks
                .iter()
                .map(|block| (block.end_at.epoch_ms() - block.start_at.epoch_ms()) / MINUTE_MS)
                .sum();
            assert_eq!(minutes, 60, "the estimate is placed in full");
            assert!(
                candidate
                    .blocks
                    .iter()
                    .all(|block| block.task_id == task.id)
            );
        }
        assert_eq!(read(&test, |unit| get(unit, &plan.id)), view);
    }

    // planning.test.ts: "plan create rejects missing estimates and
    // non-minute horizons".
    #[test]
    fn missing_estimates_and_horizons_that_are_not_whole_minutes_are_refused() {
        let test = new_app();
        put_hours(&test, "UTC");
        let task = seed_task(
            &test,
            Seed {
                estimate: None,
                ..Seed::default()
            },
        );
        let error = run(&test, |unit| create(unit, &for_tasks(&[&task]))).unwrap_err();
        assert_eq!(paths(&error), [format!("/scope/{}", task.id)]);
        let DomainError::ValidationFailed(issues) = domain(&error) else {
            unreachable!()
        };
        assert!(issues[0].message.contains("missing_estimate"));

        let horizon = |start: &str, end: &str| PlanCreate {
            horizon_start: start.into(),
            horizon_end: end.into(),
            ..for_tasks(&[&task])
        };
        let micro = run(&test, |unit| {
            create(unit, &horizon("2026-11-11T00:00:00.123456Z", HORIZON.1))
        })
        .unwrap_err();
        assert_eq!(paths(&micro), ["/horizon/start"]);
        let too_long = run(&test, |unit| {
            create(
                unit,
                &horizon("2026-01-01T00:00:00Z", "2027-03-01T00:00:00Z"),
            )
        })
        .unwrap_err();
        assert_eq!(paths(&too_long), ["/horizon/end"]);
        let backwards =
            run(&test, |unit| create(unit, &horizon(HORIZON.1, HORIZON.0))).unwrap_err();
        assert_eq!(paths(&backwards), ["/horizon/end"]);
        assert_eq!(count(&test, "plan"), 0);
        assert_eq!(count(&test, "plan_candidate"), 0);
    }

    #[test]
    fn the_request_shape_is_checked_before_the_horizon_and_the_tasks() {
        let test = new_app();
        let nothing = PlanCreate {
            horizon_start: "later".into(),
            ..request(PlanScope::Tasks(Vec::new()))
        };
        let error = run(&test, |unit| create(unit, &nothing)).unwrap_err();
        assert_eq!(paths(&error), ["/scope/taskIds"]);
        let repeated = PlanCreate {
            policies: Some(vec![PlanPolicy::Balanced, PlanPolicy::Balanced]),
            ..request(PlanScope::Tasks(vec![id(0x77)]))
        };
        let error = run(&test, |unit| create(unit, &repeated)).unwrap_err();
        assert_eq!(paths(&error), ["/policies"]);
        // Then an unknown task.
        let error = run(&test, |unit| {
            create(unit, &request(PlanScope::Tasks(vec![id(0x77)])))
        })
        .unwrap_err();
        assert_eq!(paths(&error), [format!("/scope/{}", id(0x77))]);
    }

    /// A goal with the three tasks of an approved manual draft.
    pub(crate) fn approved_goal(test: &TestApp) -> (Id, Vec<Task>) {
        let input = IntakeInput {
            deliverable: Some("제출할 초안".into()),
            due_at: Instant::parse_rfc3339("2026-11-20T14:59:00Z").ok(),
            estimated_scope: Some(EstimatedScope::Small),
            current_progress: Some(CurrentProgress::Fraction(0.3)),
            availability_confirmed: Some(true),
            ..IntakeInput::titled("보고서")
        };
        let created = run(test, |unit| {
            create_session(
                unit,
                &IntakeSessionCreate {
                    input,
                    ..IntakeSessionCreate::default()
                },
            )
        })
        .unwrap();
        let answered = run(test, |unit| {
            answer_questions(
                unit,
                &created.session.id,
                &[IntakeAnswer {
                    field: IntakeField::ReviewNeeded,
                    action: AnswerAction::Answer,
                    value: Some(IntakeValue::Bool(true)),
                }],
                created.session.version,
            )
        })
        .unwrap();
        let approval = run(test, |unit| {
            approve_draft(unit, &answered.session.id, answered.session.version)
        })
        .unwrap();
        (created.session.goal_id, approval.tasks)
    }

    // planning.test.ts: "goal-scoped plans resolve tasks through the intake
    // approval ledger" (here the tasks name their goal).
    #[test]
    fn a_goal_scope_plans_the_tasks_its_approval_made() {
        let test = new_app();
        put_hours(&test, "UTC");
        let (goal_id, goal_tasks) = approved_goal(&test);
        assert!(goal_tasks.len() >= 2, "{goal_tasks:?}");
        let other = seed_task(&test, Seed::default());

        let view = run(&test, |unit| {
            create(unit, &request(PlanScope::Goal(goal_id.clone())))
        })
        .unwrap();
        assert_eq!(view.plan.scope, PlanScope::Goal(goal_id.clone()));
        let mut expected: Vec<Id> = goal_tasks.iter().map(|task| task.id.clone()).collect();
        expected.sort();
        assert_eq!(scheduled(&view), expected);
        assert!(!scheduled(&view).contains(&other.id));

        // A task deleted since has left the goal; the rest still plans.
        let first = &goal_tasks[0];
        run(&test, |unit| tasks::delete(unit, &first.id, first.version)).unwrap();
        let view = run(&test, |unit| {
            create(unit, &request(PlanScope::Goal(goal_id.clone())))
        })
        .unwrap();
        assert!(!scheduled(&view).contains(&first.id));
        assert!(!scheduled(&view).is_empty());

        let unknown = run(&test, |unit| {
            create(unit, &request(PlanScope::Goal(id(0x66))))
        })
        .unwrap_err();
        assert_eq!(domain(&unknown).code(), ProblemCode::NotFound);

        // A goal whose intake is not approved yet has no tasks to plan.
        let pending = run(&test, |unit| {
            create_session(
                unit,
                &IntakeSessionCreate {
                    input: IntakeInput::titled("아직"),
                    ..IntakeSessionCreate::default()
                },
            )
        })
        .unwrap();
        let empty = run(&test, |unit| {
            create(
                unit,
                &request(PlanScope::Goal(pending.session.goal_id.clone())),
            )
        })
        .unwrap_err();
        assert_eq!(paths(&empty), ["/scope/goalId"]);
    }

    // planning.test.ts: "regenerate keeps the horizon and adopts the current
    // availability time zone".
    #[test]
    fn regenerating_keeps_the_horizon_and_adopts_the_current_time_zone() {
        let test = new_app();
        put_hours(&test, "UTC");
        let task = seed_task(
            &test,
            Seed {
                due_at: Some("2026-11-13T18:00:00Z"),
                title: "TZ task",
                ..Seed::default()
            },
        );
        let created = create_plan(&test, &[&task]);
        let next = put_hours(&test, "Asia/Seoul");

        let regenerated = run(&test, |unit| {
            regenerate(unit, &created.plan.id, created.plan.version)
        })
        .unwrap();
        let plan = &regenerated.plan;
        assert_eq!(plan.time_zone, "Asia/Seoul");
        assert_eq!(plan.horizon, created.plan.horizon);
        assert_eq!(plan.availability_version, next);
        assert_eq!(plan.version, Version::new(2).unwrap());
        assert_eq!(plan.created_at, created.plan.created_at);
        assert!(plan.updated_at > created.plan.updated_at);
        assert_eq!(
            regenerated
                .candidates
                .iter()
                .map(|candidate| candidate.policy)
                .collect::<Vec<_>>(),
            vec![PlanPolicy::Balanced]
        );
        // New candidates replace the old ones.
        let old = &created.candidates[0];
        assert_ne!(regenerated.candidates[0].id, old.id);
        assert_eq!(
            test.app
                .store()
                .read(|connection| rows::candidate_of(connection, &plan.id, &old.id))
                .unwrap(),
            None
        );
        assert_eq!(read(&test, |unit| get(unit, &plan.id)), regenerated);
        let availability = read(&test, availability::get);
        assert_eq!(
            (availability.version, availability.time_zone.as_str()),
            (next, "Asia/Seoul")
        );
    }

    #[test]
    fn regenerating_needs_a_live_plan_at_its_version_and_a_scope_that_still_resolves() {
        let test = new_app();
        put_hours(&test, "UTC");
        let task = seed_task(&test, Seed::default());
        let created = create_plan(&test, &[&task]);

        let unknown = run(&test, |unit| regenerate(unit, &id(0x55), Version::INITIAL)).unwrap_err();
        assert_eq!(domain(&unknown).code(), ProblemCode::NotFound);
        let stale = Version::new(2).unwrap();
        let error = run(&test, |unit| regenerate(unit, &created.plan.id, stale)).unwrap_err();
        assert_eq!(
            domain(&error),
            &DomainError::VersionConflict {
                expected: stale,
                actual: Some(Version::INITIAL),
            }
        );

        run(&test, |unit| tasks::delete(unit, &task.id, task.version)).unwrap();
        let vanished = run(&test, |unit| {
            regenerate(unit, &created.plan.id, created.plan.version)
        })
        .unwrap_err();
        assert_eq!(domain(&vanished).code(), ProblemCode::IllegalTransition);
        assert_eq!(
            domain(&vanished).to_string(),
            format!("scoped task vanished: {}", task.id)
        );
        // A refused regeneration changes nothing.
        assert_eq!(read(&test, |unit| get(unit, &created.plan.id)), created);
    }

    // planning.test.ts: "planning sees commitments beyond the first 100 rows".
    #[test]
    fn planning_sees_appointments_beyond_the_first_hundred() {
        let test = new_app();
        put_hours(&test, "UTC");
        for _ in 0..105 {
            store_commitment(&test, "2026-02-01T09:00:00Z", "2026-02-01T10:00:00Z", None);
        }
        store_commitment(&test, "2026-11-11T09:00:00Z", "2026-11-11T10:00:00Z", None);
        let task = seed_task(
            &test,
            Seed {
                due_at: Some("2026-11-13T18:00:00Z"),
                ..Seed::default()
            },
        );
        let view = create_plan(&test, &[&task]);
        let (start, end) = (
            at(HORIZON_START_MS + 9 * HOUR_MS),
            at(HORIZON_START_MS + 10 * HOUR_MS),
        );
        let blocks: Vec<&PlanBlock> = view.candidates.iter().flat_map(|c| &c.blocks).collect();
        assert!(!blocks.is_empty());
        assert!(
            blocks.iter().all(|block| !overlaps(block, start, end)),
            "{blocks:?}"
        );
    }

    // planning.test.ts: "dependency closure is schedulable, previewable and
    // approvable" (the generation part).
    #[test]
    fn a_scope_brings_the_tasks_it_depends_on() {
        let test = new_app();
        put_hours(&test, "UTC");
        let dependency = seed_task(
            &test,
            Seed {
                title: "Closure dependency",
                ..Seed::default()
            },
        );
        let main = seed_task(
            &test,
            Seed {
                title: "Closure main",
                due_at: Some("2026-11-13T18:00:00Z"),
                depends_on: vec![dependency.id.clone()],
                ..Seed::default()
            },
        );
        let view = create_plan(&test, &[&main]);
        let candidate = &view.candidates[0];
        assert!(candidate.feasible, "{candidate:?}");
        let ids: Vec<&Id> = candidate
            .blocks
            .iter()
            .map(|block| &block.task_id)
            .collect();
        assert!(ids.contains(&&dependency.id) && ids.contains(&&main.id));
        let last_dependency = candidate
            .blocks
            .iter()
            .filter(|block| block.task_id == dependency.id)
            .map(|block| block.end_at)
            .max()
            .unwrap();
        assert!(
            candidate
                .blocks
                .iter()
                .filter(|block| block.task_id == main.id)
                .all(|block| block.start_at >= last_dependency)
        );
    }

    // planning.test.ts: "done tasks are never scheduled, including done
    // dependencies".
    #[test]
    fn done_tasks_are_never_scheduled_nor_their_own_dependencies() {
        let test = new_app();
        put_hours(&test, "UTC");
        let done_dependency = seed_task(
            &test,
            Seed {
                title: "Done dependency",
                done: true,
                ..Seed::default()
            },
        );
        let main = seed_task(
            &test,
            Seed {
                title: "Live main",
                due_at: Some("2026-11-13T18:00:00Z"),
                depends_on: vec![done_dependency.id.clone()],
                ..Seed::default()
            },
        );
        let done_scope = seed_task(
            &test,
            Seed {
                title: "Done scope",
                done: true,
                ..Seed::default()
            },
        );
        let view = create_plan(&test, &[&main, &done_scope]);
        assert_eq!(scheduled(&view), vec![main.id.clone()]);
    }

    // planning.test.ts: "out-of-scope locked tasks get no new placement when
    // their estimate grows".
    #[test]
    fn an_approved_task_outside_the_scope_gets_no_new_time_when_its_estimate_grows() {
        let test = new_app();
        put_hours(&test, "UTC");
        let locked = seed_task(
            &test,
            Seed {
                title: "Already approved",
                due_at: Some("2026-11-13T18:00:00Z"),
                ..Seed::default()
            },
        );
        let first = create_plan(&test, &[&locked]);
        let approved = approve_directly(&test, &first, 0);
        test.app
            .store()
            .write(|transaction| -> Result<usize, StoreError> {
                Ok(transaction.execute(
                    "UPDATE estimate SET p50_min = 120, p90_min = 120 WHERE task_id = ?1",
                    [locked.id.as_str()],
                )?)
            })
            .unwrap();
        let other = seed_task(
            &test,
            Seed {
                title: "New scope task",
                due_at: Some("2026-11-13T18:00:00Z"),
                ..Seed::default()
            },
        );
        let second = create_plan(&test, &[&other]);
        assert_eq!(scheduled(&second), vec![other.id.clone()]);
        // Its approved blocks hold their time and are its whole requirement.
        let blocks: Vec<&PlanBlock> = second.candidates.iter().flat_map(|c| &c.blocks).collect();
        for block in &approved {
            assert!(
                blocks
                    .iter()
                    .all(|placed| !overlaps(placed, block.start_at, block.end_at))
            );
        }
        let (_, _, generation) = read(&test, |unit| prepare_create(unit, &for_tasks(&[&other])));
        let audited = generation
            .input
            .tasks
            .iter()
            .find(|task| task.id == locked.id.as_str())
            .unwrap();
        assert_eq!(audited.remaining_min, Some(60.0));
        assert_eq!(generation.input.locked_blocks.len(), approved.len());
    }

    // planning.test.ts: "history blocks enter existingBlocks and are never
    // re-placed".
    #[test]
    fn a_block_that_already_started_is_history_and_nothing_is_planned_over_it() {
        let test = new_app();
        put_hours(&test, "UTC");
        let first = seed_task(
            &test,
            Seed {
                title: "History first",
                due_at: Some("2026-11-13T18:00:00Z"),
                ..Seed::default()
            },
        );
        let plan = create_plan(&test, &[&first]);
        let approved = approve_directly(&test, &plan, 0);
        let block = &approved[0];
        let middle = (block.start_at.epoch_ms() + block.end_at.epoch_ms()) / 2;
        test.clock.advance_ms(middle - test.clock.now().epoch_ms());
        let second = seed_task(
            &test,
            Seed {
                title: "History second",
                due_at: Some("2026-11-13T18:00:00Z"),
                ..Seed::default()
            },
        );
        let view = create_plan(&test, &[&second]);
        let blocks: Vec<&PlanBlock> = view.candidates.iter().flat_map(|c| &c.blocks).collect();
        assert!(!blocks.is_empty());
        assert!(
            blocks
                .iter()
                .all(|placed| !overlaps(placed, block.start_at, block.end_at))
        );
        assert!(
            blocks
                .iter()
                .all(|placed| placed.start_at.epoch_ms() >= middle)
        );

        let (_, _, generation) = read(&test, |unit| prepare_create(unit, &for_tasks(&[&second])));
        let history: Vec<&str> = generation
            .input
            .existing()
            .iter()
            .map(|block| block.start.as_str())
            .collect();
        assert!(history.contains(&block.start_at.to_rfc3339().as_str()));
        assert!(
            generation
                .input
                .locked_blocks
                .iter()
                .all(|locked| locked.start != block.start_at.to_rfc3339())
        );
    }

    #[test]
    fn a_task_with_blocks_in_another_live_plan_is_not_placed_again() {
        let test = new_app();
        put_hours(&test, "UTC");
        let task = seed_task(&test, Seed::default());
        let first = create_plan(&test, &[&task]);
        let approved = approve_directly(&test, &first, 0);
        let second = create_plan(&test, &[&task]);
        // Those blocks are locked in the new plan and cover the requirement.
        assert!(
            second
                .candidates
                .iter()
                .all(|candidate| candidate.blocks.is_empty())
        );
        assert!(second.candidates.iter().all(|candidate| candidate.feasible));
        let (_, _, generation) = read(&test, |unit| prepare_create(unit, &for_tasks(&[&task])));
        assert_eq!(generation.input.locked_blocks.len(), approved.len());
    }

    pub(crate) fn unsplittable_hour(test: &TestApp, title: &str) -> Task {
        seed_task(
            test,
            Seed {
                title,
                splittable: false,
                ..Seed::default()
            },
        )
    }

    // planning.test.ts: "regenerate drops a completed task future block and
    // re-approval releases it (probe H)", the regeneration part.
    #[test]
    fn regenerating_after_completion_drops_the_finished_tasks_future_blocks() {
        let test = new_app();
        put_hours(&test, "UTC");
        let done = unsplittable_hour(&test, "Completed after approval");
        let plan = create_plan(&test, &[&done]);
        approve_directly(&test, &plan, 0);
        run(&test, |unit| tasks::complete(unit, &done.id, done.version)).unwrap();

        let current = read(&test, |unit| get(unit, &plan.plan.id)).plan;
        assert_eq!(current.status, PlanStatus::Active);
        let regenerated =
            run(&test, |unit| regenerate(unit, &current.id, current.version)).unwrap();
        let candidate = &regenerated.candidates[0];
        assert!(
            candidate
                .blocks
                .iter()
                .all(|block| block.task_id != done.id)
        );
        assert!(candidate.feasible, "{candidate:?}");
        assert_eq!(regenerated.plan.status, PlanStatus::Active);
        assert_eq!(
            regenerated.plan.current_version_id,
            current.current_version_id
        );
    }

    // planning.test.ts: "regenerate does not move a completed task under a
    // displacing commitment (probe H2)", the regeneration part.
    #[test]
    fn regenerating_does_not_move_a_finished_task_out_from_under_a_new_appointment() {
        let test = new_app();
        put_hours(&test, "UTC");
        let done = unsplittable_hour(&test, "Completed under pressure");
        let plan = create_plan(&test, &[&done]);
        let approved = approve_directly(&test, &plan, 0);
        run(&test, |unit| tasks::complete(unit, &done.id, done.version)).unwrap();
        let block = &approved[0];
        run(&test, |unit| {
            commitment_cases::create(
                unit,
                &commitment_cases::CommitmentCreate {
                    title: "Displacing commitment".into(),
                    start_at: block.start_at.to_rfc3339(),
                    end_at: block.end_at.to_rfc3339(),
                    time_zone: "UTC".into(),
                    rrule: None,
                    source: None,
                    kind: None,
                    term_id: None,
                    course_key: None,
                    location: None,
                },
            )
        })
        .unwrap();
        let current = read(&test, |unit| get(unit, &plan.plan.id)).plan;
        let regenerated =
            run(&test, |unit| regenerate(unit, &current.id, current.version)).unwrap();
        let candidate = &regenerated.candidates[0];
        assert!(
            candidate
                .blocks
                .iter()
                .all(|placed| placed.task_id != done.id)
        );
        assert!(candidate.feasible, "{candidate:?}");
        assert_eq!(
            regenerated.plan.availability_version,
            read(&test, availability::version)
        );
    }

    // planning.test.ts: "a provider-deleted task releases its future blocks
    // instead of locking planning (probe K)", the generation part, with the
    // task deleted from outside (the use case releases its blocks itself,
    // DECISIONS D29, below).
    #[test]
    fn a_deleted_tasks_blocks_hold_no_time_for_the_next_plan() {
        let test = new_app();
        put_hours(&test, "UTC");
        let k1 = unsplittable_hour(&test, "Deleted upstream");
        let first = create_plan(&test, &[&k1]);
        approve_directly(&test, &first, 0);
        delete_quietly(&test, &k1);
        let k2 = unsplittable_hour(&test, "New work after deletion");
        let second = create_plan(&test, &[&k2]);
        assert_eq!(scheduled(&second), vec![k2.id.clone()]);
        let (_, gathered, generation) =
            read(&test, |unit| prepare_create(unit, &for_tasks(&[&k2])));
        assert_eq!(gathered.extras.vanished_task_ids, vec![k1.id.clone()]);
        assert!(gathered.extras.blocks.is_empty());
        assert!(generation.input.locked_blocks.is_empty());
        assert_eq!(generation.input.existing_blocks, None);
    }

    // DECISIONS D29: deleting a task through the use case takes its future
    // blocks out of force at once, so nothing is left for the next plan to
    // find vanished.
    #[test]
    fn deleting_a_task_releases_its_future_blocks_at_once() {
        let test = new_app();
        put_hours(&test, "UTC");
        let k1 = unsplittable_hour(&test, "Deleted here");
        let first = create_plan(&test, &[&k1]);
        approve_directly(&test, &first, 0);
        assert!(count(&test, "schedule_block WHERE status = 'planned'") > 0);
        run(&test, |unit| tasks::delete(unit, &k1.id, k1.version)).unwrap();
        assert_eq!(count(&test, "schedule_block WHERE status = 'planned'"), 0);
        let k2 = unsplittable_hour(&test, "New work after deletion");
        let second = create_plan(&test, &[&k2]);
        assert_eq!(scheduled(&second), vec![k2.id.clone()]);
        let (_, gathered, _) = read(&test, |unit| prepare_create(unit, &for_tasks(&[&k2])));
        assert!(gathered.extras.vanished_task_ids.is_empty());
        assert!(gathered.extras.blocks.is_empty());
    }

    // planning.test.ts: "stored old or finished recurrences never poison
    // commitments or plans (probe R)", the plan part.
    #[test]
    fn old_stored_recurrences_do_not_poison_a_plan() {
        let test = new_app();
        put_hours(&test, "UTC");
        store_commitment(
            &test,
            "2010-03-01T09:00:00Z",
            "2010-03-01T10:00:00Z",
            Some("FREQ=WEEKLY;UNTIL=20110301T000000Z"),
        );
        store_commitment(
            &test,
            "2010-03-03T09:00:00Z",
            "2010-03-03T10:00:00Z",
            Some("FREQ=WEEKLY;BYDAY=WE"),
        );
        let task = seed_task(
            &test,
            Seed {
                estimate: Some((30, 30)),
                ..Seed::default()
            },
        );
        let view = create_plan(&test, &[&task]);
        // Wednesday 2026-11-11 09:00–10:00 is the live rule's occurrence.
        let (start, end) = (
            at(HORIZON_START_MS + 9 * HOUR_MS),
            at(HORIZON_START_MS + 10 * HOUR_MS),
        );
        let blocks: Vec<&PlanBlock> = view.candidates.iter().flat_map(|c| &c.blocks).collect();
        assert!(!blocks.is_empty());
        assert!(blocks.iter().all(|block| !overlaps(block, start, end)));
        let (_, _, generation) = read(&test, |unit| prepare_create(unit, &for_tasks(&[&task])));
        assert_eq!(generation.input.commitments.len(), 1);
    }

    // planning.test.ts: "a legacy leap-day recurrence blocks its real 2028
    // occurrence in generation and approval", the generation part.
    #[test]
    fn a_leap_day_recurrence_blocks_its_2028_occurrence() {
        let test = new_app();
        put_hours(&test, "UTC");
        store_commitment(
            &test,
            "2000-02-29T09:00:00Z",
            "2000-02-29T10:00:00Z",
            Some("FREQ=YEARLY;COUNT=10"),
        );
        let task = unsplittable_hour(&test, "Leap day task");
        let view = run(&test, |unit| {
            create(
                unit,
                &PlanCreate {
                    horizon_start: "2028-02-29T09:00:00Z".into(),
                    horizon_end: "2028-02-29T11:00:00Z".into(),
                    ..for_tasks(&[&task])
                },
            )
        })
        .unwrap();
        let candidate = &view.candidates[0];
        let (start, end) = (
            Instant::parse_rfc3339("2028-02-29T09:00:00Z").unwrap(),
            Instant::parse_rfc3339("2028-02-29T10:00:00Z").unwrap(),
        );
        assert!(candidate.feasible, "{candidate:?}");
        assert_eq!(candidate.blocks.len(), 1);
        assert!(!overlaps(&candidate.blocks[0], start, end));
    }

    #[test]
    fn appointments_that_cannot_be_expanded_refuse_the_plan() {
        let test = new_app();
        put_hours(&test, "UTC");
        let task = seed_task(&test, Seed::default());
        // Six daily rules over a year: more than 2,000 occurrences.
        for _ in 0..6 {
            store_commitment(
                &test,
                "2026-11-11T09:00:00Z",
                "2026-11-11T09:10:00Z",
                Some("FREQ=DAILY"),
            );
        }
        let year = PlanCreate {
            horizon_start: "2026-11-11T00:00:00Z".into(),
            horizon_end: "2027-11-11T00:00:00Z".into(),
            ..for_tasks(&[&task])
        };
        let error = run(&test, |unit| create(unit, &year)).unwrap_err();
        assert_eq!(paths(&error), ["/commitments"]);
        // Over three days they are 18: the plan is made.
        create_plan(&test, &[&task]);

        let test = new_app();
        put_hours(&test, "UTC");
        let task = seed_task(&test, Seed::default());
        store_commitment(
            &test,
            "2026-11-11T09:00:00Z",
            "2026-11-11T10:00:00Z",
            Some("FREQ=SECONDLY"),
        );
        let error = run(&test, |unit| create(unit, &for_tasks(&[&task]))).unwrap_err();
        assert_eq!(paths(&error), ["/commitments"]);
        assert_eq!(count(&test, "plan"), 0);
    }

    // plan-diversity-note.test.ts: "persists the coded note on the first
    // candidate and returns it on read".
    #[test]
    fn the_diversity_note_goes_with_the_first_candidate_only() {
        let test = new_app();
        put_hours(&test, "UTC");
        let task = seed_task(&test, Seed::default());
        let view = run(&test, |unit| {
            create(
                unit,
                &PlanCreate {
                    policies: None,
                    ..for_tasks(&[&task])
                },
            )
        })
        .unwrap();
        let first = &view.candidates[0];
        assert!(first.diversity_note.is_some());
        assert!(!first.diversity_note_items.is_empty());
        for item in &first.diversity_note_items {
            assert!(
                [
                    "diversity_dropped",
                    "diversity_distinct",
                    "replan_bound_exceeded"
                ]
                .contains(&item.code.as_str())
            );
            assert!(
                item.params
                    .iter()
                    .all(|(_, value)| matches!(value, CodeParam::Number(_)))
            );
        }
        assert!(view.candidates[1..].iter().all(|candidate| {
            candidate.diversity_note.is_none() && candidate.diversity_note_items.is_empty()
        }));
        assert_eq!(read(&test, |unit| get(unit, &view.plan.id)), view);
    }

    #[test]
    fn refusals_name_ids_and_never_the_users_text() {
        let test = new_app();
        put_hours(&test, "UTC");
        let secret = "비밀 과제 제목";
        let task = seed_task(
            &test,
            Seed {
                title: secret,
                estimate: None,
                ..Seed::default()
            },
        );
        let missing = run(&test, |unit| create(unit, &for_tasks(&[&task]))).unwrap_err();
        let DomainError::ValidationFailed(issues) = domain(&missing) else {
            unreachable!()
        };
        assert!(issues[0].message.contains(task.id.as_str()));
        let estimated = seed_task(
            &test,
            Seed {
                title: secret,
                ..Seed::default()
            },
        );
        let view = create_plan(&test, &[&estimated]);
        run(&test, |unit| {
            tasks::delete(unit, &estimated.id, estimated.version)
        })
        .unwrap();
        let vanished = run(&test, |unit| {
            regenerate(unit, &view.plan.id, view.plan.version)
        })
        .unwrap_err();
        for error in [missing, vanished] {
            assert!(!error.to_string().contains(secret), "{error}");
            if let DomainError::ValidationFailed(issues) = domain(&error) {
                assert!(issues.iter().all(|issue| !issue.message.contains(secret)));
            }
        }
    }

    #[test]
    fn get_answers_404_for_an_unknown_or_deleted_plan() {
        let test = new_app();
        put_hours(&test, "UTC");
        let task = seed_task(&test, Seed::default());
        let view = create_plan(&test, &[&task]);
        let unknown = test.app.read(|unit| get(unit, &id(0x44))).unwrap_err();
        assert_eq!(domain(&unknown).code(), ProblemCode::NotFound);
        run(&test, |unit| {
            rows::update(
                unit.connection,
                &Plan {
                    deleted_at: Some(unit.clock.now()),
                    ..view.plan.clone()
                },
            )?;
            Ok(())
        })
        .unwrap();
        let deleted = test.app.read(|unit| get(unit, &view.plan.id)).unwrap_err();
        assert_eq!(domain(&deleted).code(), ProblemCode::NotFound);
        let error = run(&test, |unit| {
            regenerate(unit, &view.plan.id, view.plan.version)
        })
        .unwrap_err();
        assert_eq!(domain(&error).code(), ProblemCode::NotFound);
    }

    /// The fixed scenario of the pinned hashes: a goal-less scope of two
    /// tasks (one depending on the other, one with a due), an appointment,
    /// a block of another active plan, Seoul hours with an exception.
    fn pinned_scenario(test: &TestApp) -> PlanCreate {
        let current = read(test, availability::version);
        let put = AvailabilityPut {
            time_zone: "Asia/Seoul".into(),
            rules: (1..=5)
                .map(|weekday| AvailabilityRule {
                    weekday,
                    start: time("09:00"),
                    end: time("18:00"),
                    kind: AvailabilityKind::Work,
                })
                .chain([AvailabilityRule {
                    weekday: 6,
                    start: time("10:00"),
                    end: time("14:00"),
                    kind: AvailabilityKind::Focus,
                }])
                .collect(),
            exceptions: vec![ohmydate_domain::AvailabilityException {
                date: ohmydate_domain::CalendarDate::parse("2026-11-12").unwrap(),
                kind: ohmydate_domain::ExceptionKind::Off,
                start: Some(time("13:00")),
                end: Some(time("15:00")),
            }],
            prefs: AvailabilityPrefs {
                max_daily_focus_min: 300,
                break_after_min: 90,
                break_min: 10,
                day_start: time("08:00"),
                day_end: time("20:00"),
                risk_level: RiskLevel::P90,
            },
        };
        run(test, |unit| availability::put(unit, &put, current)).unwrap();
        let research = seed_task(
            test,
            Seed {
                title: "자료 조사",
                estimate: Some((90, 150)),
                ..Seed::default()
            },
        );
        let draft = seed_task(
            test,
            Seed {
                title: "초안",
                estimate: Some((120, 200)),
                due_at: Some("2026-11-13T09:00:00Z"),
                depends_on: vec![research.id.clone()],
                splittable: false,
                ..Seed::default()
            },
        );
        let elsewhere = seed_task(
            test,
            Seed {
                title: "다른 계획",
                estimate: Some((60, 60)),
                ..Seed::default()
            },
        );
        let other = create_plan(test, &[&elsewhere]);
        approve_directly(test, &other, 0);
        store_commitment(test, "2026-11-11T02:00:00Z", "2026-11-11T03:30:00Z", None);
        PlanCreate {
            policies: None,
            ..for_tasks(&[&draft])
        }
    }

    // Checked against the reference on 2026-11-24: oh_my_date's TypeScript
    // core (`assembleScheduleInput`, `deriveSeed` and the scheduler's
    // `generate`), given the same rows, made the same input, seed and result
    // (SHA-256 of the canonical JSON) for both steps.
    const PINNED_SEED: u32 = 3_831_829_875;
    const PINNED_INPUT_HASH: &str =
        "18aef1718616a00891bc4f8e6d66fef6502863f6bb00fadab9783a6ed044be6d";
    const PINNED_RESULT_HASH: &str =
        "e6c36be1d864f3b2ca6bf39500b26328ab4fee959b45c6d70474b8a13b44f56a";
    const PINNED_REGENERATE_SEED: u32 = 1_183_421_284;
    const PINNED_REGENERATE_RESULT_HASH: &str =
        "03307cb17bcc5b3ae44554639ac05c3fa06df75c06ea18394647188a5f4032c3";

    fn result_hash(generation: &Generation) -> String {
        sha256_hex(&canonical_json(&generation.result.to_json()))
    }

    /// What is stored is what the generator answered, but the placement
    /// summary counts the plan's own tasks (`own`) only (DECISIONS D37), and
    /// so do the measures (D47): the other plan's hour-long block is not in
    /// the plan's focus minutes; the rest are the scheduler's.
    fn assert_stored(view: &PlanView, generation: &Generation, own: &[Id]) {
        assert_eq!(view.candidates.len(), generation.result.candidates.len());
        for (stored, generated) in view.candidates.iter().zip(&generation.result.candidates) {
            assert_eq!(stored.policy.as_str(), generated.policy.as_str());
            assert_eq!(stored.input_hash, generated.input_hash);
            let scheduler = metrics(generated);
            assert_eq!(
                stored.metrics.total_focus_min,
                scheduler.total_focus_min - 60.0
            );
            // The other plan's block is covered exactly: it adds no shortfall,
            // but it raised the share covered whenever this plan fell short.
            assert_eq!(
                (
                    stored.metrics.changed_blocks,
                    stored.metrics.deficit_min,
                    stored.metrics.capacity_deficit_min,
                ),
                (
                    scheduler.changed_blocks,
                    scheduler.deficit_min,
                    scheduler.capacity_deficit_min,
                )
            );
            assert!(stored.metrics.p90_coverage_ratio <= scheduler.p90_coverage_ratio);
            assert_eq!(
                stored.metrics,
                own::metrics_of(
                    &generation.input,
                    &generation.own,
                    &generated.blocks,
                    &generation.history,
                    scheduler,
                )
            );
            assert_eq!(stored.feasible, generated.feasible);
            let mut explanation = generated.explanation.clone();
            let mut items: Vec<CodedItem> = generated
                .explanation_items
                .iter()
                .map(|item| coded(item.code.as_str(), &item.params))
                .collect();
            if let Some(placed) = planning::own_placement(&generation.input, own, &generated.blocks)
            {
                planning::own_summary(placed, &mut explanation, &mut items);
            }
            assert_eq!(stored.explanation, explanation);
            assert_eq!(stored.explanation_items, items);
            let blocks: Vec<PlanBlock> = generated
                .blocks
                .iter()
                .map(|block| plan_block(block).unwrap())
                .collect();
            assert_eq!(stored.blocks, blocks);
        }
    }

    #[test]
    fn the_same_state_plans_the_same_bytes_and_the_result_hashes_are_pinned() {
        let test = new_app();
        let request = pinned_scenario(&test);
        let (_, _, generation) = read(&test, |unit| prepare_create(unit, &request));
        assert_eq!(generation.input.seed, f64::from(PINNED_SEED));
        assert_eq!(
            generation.result.candidates[0].input_hash,
            PINNED_INPUT_HASH
        );
        assert_eq!(result_hash(&generation), PINNED_RESULT_HASH);
        // What is stored is what the generator answered (one transaction, one
        // `now`).
        let (gathered, generation, view) = run(&test, |unit| {
            let (_, gathered, generation) = prepare_create(unit, &request)?;
            Ok((gathered, generation, create(unit, &request)?))
        })
        .unwrap();
        let own: Vec<Id> = gathered
            .planning
            .tasks
            .iter()
            .map(|task| task.id.clone())
            .collect();
        assert_stored(&view, &generation, &own);
        // The other plan's hour-long block is fixed in this plan's input: the
        // generator's summary counts it, the stored one is this plan's own
        // (P90 150 + 200 minutes) (DECISIONS D37).
        assert!(
            generation.result.candidates[0].explanation[1].starts_with("Placed 410 of 410 "),
            "{:?}",
            generation.result.candidates[0].explanation
        );
        assert!(
            view.candidates[0].explanation[1].starts_with("Placed 350 of 350 "),
            "{:?}",
            view.candidates[0].explanation
        );
        // Its measures too (DECISIONS D47): the other plan's hour on the first
        // day and the change of task around it are not this plan's.
        let (scheduler, stored) = (
            metrics(&generation.result.candidates[0]),
            view.candidates[0].metrics,
        );
        assert_eq!(
            (
                scheduler.total_focus_min,
                scheduler.max_daily_load_min,
                scheduler.avg_daily_load_min,
                scheduler.context_switches,
            ),
            (410.0, 280.0, 205.0, 2.0)
        );
        assert_eq!(
            (
                stored.total_focus_min,
                stored.max_daily_load_min,
                stored.avg_daily_load_min,
                stored.context_switches,
            ),
            (350.0, 220.0, 175.0, 1.0)
        );
        assert_eq!(stored.min_slack_min, scheduler.min_slack_min);

        // Approved, then regenerated in the middle of its second block: past
        // blocks are history, later ones of the plan may move.
        let approved = approve_directly(&test, &view, 0);
        let block = &approved[1];
        let middle = (block.start_at.epoch_ms() + block.end_at.epoch_ms()) / 2;
        test.clock.advance_ms(middle - test.clock.now().epoch_ms());
        let plan = read(&test, |unit| get(unit, &view.plan.id)).plan;
        let (_, generation) = read(&test, |unit| prepare_regenerate(unit, &plan));
        assert_eq!(generation.input.seed, f64::from(PINNED_REGENERATE_SEED));
        assert_eq!(result_hash(&generation), PINNED_REGENERATE_RESULT_HASH);
        assert!(!generation.input.existing().is_empty());
        let (gathered, generation, once) = run(&test, |unit| {
            let (gathered, generation) = prepare_regenerate(unit, &plan)?;
            Ok((
                gathered,
                generation,
                regenerate(unit, &plan.id, plan.version)?,
            ))
        })
        .unwrap();
        let own: Vec<Id> = gathered
            .planning
            .tasks
            .iter()
            .map(|task| task.id.clone())
            .collect();
        assert_stored(&once, &generation, &own);

        // Nothing changed: at the same moment the answer is the same, byte
        // for byte.
        let (first, second) = read(&test, |unit| {
            Ok((
                prepare_regenerate(unit, &once.plan)?.1,
                prepare_regenerate(unit, &once.plan)?.1,
            ))
        });
        assert_eq!(first, second);
        // A second regeneration asks only for the policies the first kept
        // (look-alikes the scheduler dropped do not come back) and places the
        // same blocks.
        let twice = run(&test, |unit| {
            regenerate(unit, &once.plan.id, once.plan.version)
        })
        .unwrap();
        let shape = |view: &PlanView| -> Vec<(PlanPolicy, Vec<PlanBlock>, PlanMetrics)> {
            view.candidates
                .iter()
                .map(|candidate| {
                    (
                        candidate.policy,
                        candidate.blocks.clone(),
                        candidate.metrics,
                    )
                })
                .collect()
        };
        assert_eq!(shape(&once), shape(&twice));
        assert_eq!(twice.plan.version.get(), plan.version.get() + 2);
    }
}
