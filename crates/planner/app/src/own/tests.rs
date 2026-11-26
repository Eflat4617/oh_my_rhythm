//! DECISIONS D47: a plan answers for its own blocks only.

use ohmydate_domain::{
    AvailabilityKind, AvailabilityPrefs, AvailabilityPut, AvailabilityRule, BlockStatus,
    DomainError, ExceptionKind, Id, Instant, LocalTime, PlanBlock, PlanPolicy, PlanScope,
    PlanViolation, ReplanFlag, RiskLevel, ScheduleBlock, Task, Version,
};

use crate::approvals::{self, ApprovedVersion, BlockEdit};
use crate::plans::tests::{domain, read, run};
use crate::plans::{self, PlanCreate, PlanView};
use crate::replan::tests::{
    HORIZON, appointment, approve_proposal, approved_plan, ask, at, key, m5_app, seed, task,
};
use crate::testing::TestApp;
use crate::today_proposals::{self, TodayReschedule, TodayShrink};
use crate::{AppError, availability, replan};

const MINUTE_MS: i64 = 60_000;
const DAY: &str = "2026-11-11";

fn plus(instant: Instant, minutes: i64) -> Instant {
    instant.checked_add_ms(minutes * MINUTE_MS).unwrap()
}

fn overlaps(block: &PlanBlock, start: Instant, end: Instant) -> bool {
    block.start_at < end && block.end_at > start
}

fn hours(test: &TestApp) -> Version {
    read(test, availability::version)
}

/// Every day 09:00–18:00 UTC, as [`crate::replan::tests::m5_hours`], with
/// `max_daily_focus_min` and `break_after_min`, and the off days given.
fn put_hours(test: &TestApp, max_daily_focus_min: u32, break_after_min: u32, off: &[&str]) {
    let current = hours(test);
    let time = |text: &str| LocalTime::parse(text).unwrap();
    let put = AvailabilityPut {
        time_zone: "UTC".into(),
        rules: (1..=7)
            .map(|weekday| AvailabilityRule {
                weekday,
                start: time("09:00"),
                end: time("18:00"),
                kind: AvailabilityKind::Work,
            })
            .collect(),
        exceptions: off
            .iter()
            .map(|day| ohmydate_domain::AvailabilityException {
                date: ohmydate_domain::CalendarDate::parse(day).unwrap(),
                kind: ExceptionKind::Off,
                start: None,
                end: None,
            })
            .collect(),
        prefs: AvailabilityPrefs {
            max_daily_focus_min,
            break_after_min,
            break_min: 15,
            day_start: time("08:00"),
            day_end: time("18:00"),
            risk_level: RiskLevel::P50,
        },
    };
    run(test, |unit| availability::put(unit, &put, current)).unwrap();
}

/// A front-loaded plan of `tasks` over [`HORIZON`], not approved.
fn plan(test: &TestApp, tasks: &[&Task]) -> PlanView {
    run(test, |unit| {
        plans::create(
            unit,
            &PlanCreate {
                scope: PlanScope::Tasks(tasks.iter().map(|task| task.id.clone()).collect()),
                horizon_start: HORIZON.0.into(),
                horizon_end: HORIZON.1.into(),
                policies: None,
            },
        )
    })
    .unwrap()
}

fn approve(
    test: &TestApp,
    view: &PlanView,
    edited: Option<&[BlockEdit]>,
) -> Result<ApprovedVersion, AppError> {
    let current = hours(test);
    run(test, |unit| {
        approvals::approve(
            unit,
            &view.plan.id,
            &view.candidates[0].id,
            edited,
            current,
            &key(),
        )
    })
}

fn version_of(test: &TestApp, plan_id: &Id) -> Version {
    read(test, |unit| plans::get(unit, plan_id)).plan.version
}

fn findings(error: &AppError) -> Vec<(String, Option<Id>)> {
    match domain(error) {
        DomainError::ConstraintViolation(found) => found
            .iter()
            .map(|violation: &PlanViolation| {
                (violation.message_code.clone(), violation.task_id.clone())
            })
            .collect(),
        other => panic!("expected constraint_violation, got {other:?}"),
    }
}

fn sql(test: &TestApp, statement: &str) {
    run(test, |unit| {
        unit.connection
            .execute(statement, [])
            .map_err(ohmydate_store::StoreError::from)?;
        Ok(())
    })
    .unwrap();
}

/// Plan B (task "B", 60 minutes) approved, its block 09:00–10:00 on the
/// first day, then an appointment over its first half: B's block lies over
/// it until B is replanned.
fn b_under_an_appointment(test: &TestApp) -> (Task, ScheduleBlock) {
    let b = task(test, "B");
    let (_, approved) = approved_plan(test, &[&b]);
    let block = approved.blocks[0].clone();
    assert_eq!(
        (block.start_at, block.end_at),
        (at("2026-11-11T09:00:00Z"), at("2026-11-11T10:00:00Z"))
    );
    appointment(
        test,
        &block.start_at.to_rfc3339(),
        &plus(block.start_at, 30).to_rfc3339(),
    );
    (b, block)
}

// -- plans ---------------------------------------------------------------

#[test]
fn another_plans_block_over_an_appointment_leaves_this_plans_candidates_feasible() {
    let test = m5_app();
    let (b, b_block) = b_under_an_appointment(&test);
    let a = task(&test, "A");
    let view = plan(&test, &[&a]);
    assert!(!view.candidates.is_empty());
    for candidate in &view.candidates {
        assert!(candidate.feasible, "{:?}", candidate.explanation);
        let codes: Vec<&str> = candidate
            .explanation_items
            .iter()
            .map(|item| item.code.as_str())
            .collect();
        assert!(codes.contains(&"constraints_satisfied"), "{codes:?}");
        assert!(
            !codes.iter().any(|code| code.starts_with("h1_")),
            "{codes:?}"
        );
        // B's time stays taken: its half outside the appointment holds it,
        // the appointment the rest.
        for block in &candidate.blocks {
            assert_eq!(block.task_id, a.id);
            assert!(
                !overlaps(block, b_block.start_at, b_block.end_at),
                "{block:?}"
            );
        }
    }
    let approved = approve(&test, &view, None).unwrap();
    assert_eq!(approved.blocks.len(), 1);
    assert_eq!(approved.blocks[0].start_at, at("2026-11-11T10:00:00Z"));
    // B is still over the appointment: its own replanning resolves it.
    let b_plan = read(&test, |unit| {
        Ok(ohmydate_store::plans::in_force(unit.connection)?)
    })
    .into_iter()
    .find(|plan| plan.scope == PlanScope::Tasks(vec![b.id.clone()]))
    .unwrap();
    let proposal = ask(&test, &b_plan.id, None, None).unwrap();
    assert!(!proposal.candidate.flags.contains(&ReplanFlag::Infeasible));
    for block in &proposal.candidate.blocks {
        assert!(!overlaps(
            block,
            b_block.start_at,
            plus(b_block.start_at, 30)
        ));
    }
    approve_proposal(&test, &proposal).unwrap();
}

#[test]
fn this_plans_own_block_over_an_appointment_is_refused_as_before() {
    let test = m5_app();
    let (_, b_block) = b_under_an_appointment(&test);
    let a = task(&test, "A");
    let view = plan(&test, &[&a]);
    // An edit that puts A over the appointment (and B's time) is A's own fault.
    let error = approve(
        &test,
        &view,
        Some(&[BlockEdit {
            task_id: a.id.clone(),
            start_at: b_block.start_at.to_rfc3339(),
            end_at: b_block.end_at.to_rfc3339(),
        }]),
    )
    .unwrap_err();
    let found = findings(&error);
    assert!(
        found.contains(&("h1_commitment_overlap".into(), Some(a.id.clone()))),
        "{found:?}"
    );
    assert!(
        found.iter().any(|(code, _)| code == "h1_tasks_overlap"),
        "{found:?}"
    );
    // Nothing about B alone is among them.
    let b_alone = |(code, task): &(String, Option<Id>)| {
        code == "h1_commitment_overlap" && task.as_ref() != Some(&a.id)
    };
    assert!(!found.iter().any(b_alone), "{found:?}");
}

// -- Today ---------------------------------------------------------------

/// B over an appointment, and plan A of `tasks` approved.
fn two_plans(test: &TestApp, tasks: &[&Task]) -> (PlanView, ApprovedVersion) {
    b_under_an_appointment(test);
    let view = plan(test, tasks);
    let approved = approve(test, &view, None).unwrap();
    (view, approved)
}

#[test]
fn this_plans_moves_and_shrinks_pass_over_another_plans_conflict() {
    let test = m5_app();
    let a = task(&test, "A");
    let (view, approved) = two_plans(&test, &[&a]);
    let block = approved.blocks[0].clone();
    let expected = version_of(&test, &view.plan.id);
    let moved = run(&test, |unit| {
        today_proposals::reschedule(
            unit,
            &TodayReschedule {
                date: DAY.into(),
                block_ids: vec![block.id.clone()],
                to_date: None,
            },
            expected,
        )
    })
    .unwrap();
    run(&test, |unit| {
        today_proposals::approve(unit, &moved.id, moved.availability_version, &key())
    })
    .unwrap();
    let after = read(&test, |unit| {
        Ok(ohmydate_store::blocks::in_force_of_plan(
            unit.connection,
            &view.plan.id,
        )?)
    });
    let current = after
        .iter()
        .find(|row| row.status == BlockStatus::Planned)
        .unwrap();
    assert!(current.start_at > block.start_at);
    let expected = version_of(&test, &view.plan.id);
    let shrunk = run(&test, |unit| {
        today_proposals::shrink(
            unit,
            &TodayShrink {
                date: DAY.into(),
                block_id: current.id.clone(),
                target_min: 30,
            },
            expected,
        )
    })
    .unwrap();
    run(&test, |unit| {
        today_proposals::approve(unit, &shrunk.id, shrunk.availability_version, &key())
    })
    .unwrap();
}

#[test]
fn a_move_is_refused_while_this_plans_own_block_lies_over_an_appointment() {
    let test = m5_app();
    let first = task(&test, "A1");
    let second = task(&test, "A2");
    let (view, approved) = two_plans(&test, &[&first, &second]);
    let of = |task: &Task| {
        approved
            .blocks
            .iter()
            .find(|block| block.task_id == task.id)
            .unwrap()
            .clone()
    };
    let (moving, staying) = (of(&first), of(&second));
    appointment(
        &test,
        &staying.start_at.to_rfc3339(),
        &plus(staying.start_at, 30).to_rfc3339(),
    );
    let expected = version_of(&test, &view.plan.id);
    let error = run(&test, |unit| {
        today_proposals::reschedule(
            unit,
            &TodayReschedule {
                date: DAY.into(),
                block_ids: vec![moving.id.clone()],
                to_date: None,
            },
            expected,
        )
    })
    .unwrap_err();
    let found = findings(&error);
    assert!(
        found.contains(&("h1_commitment_overlap".into(), Some(second.id.clone()))),
        "{found:?}"
    );
}

// -- replanning ----------------------------------------------------------

#[test]
fn this_plans_replan_passes_over_another_plans_conflict() {
    let test = m5_app();
    let a = task(&test, "A");
    let (view, _) = two_plans(&test, &[&a]);
    let proposal = ask(&test, &view.plan.id, None, None).unwrap();
    assert!(
        !proposal.candidate.flags.contains(&ReplanFlag::Infeasible),
        "{:?}",
        proposal.candidate.explanation
    );
    approve_proposal(&test, &proposal).unwrap();
}

#[test]
fn a_replan_edit_over_an_appointment_is_still_this_plans_refusal() {
    let test = m5_app();
    let a = task(&test, "A");
    let (view, _) = two_plans(&test, &[&a]);
    let proposal = ask(&test, &view.plan.id, None, None).unwrap();
    let edits = [BlockEdit {
        task_id: a.id.clone(),
        start_at: "2026-11-11T09:00:00Z".into(),
        end_at: "2026-11-11T10:00:00Z".into(),
    }];
    let error = run(&test, |unit| {
        replan::approve(
            unit,
            &proposal.id,
            Some(&edits),
            proposal.availability_version,
            &key(),
        )
    })
    .unwrap_err();
    let found = findings(&error);
    assert!(
        found.contains(&("h1_commitment_overlap".into(), Some(a.id.clone()))),
        "{found:?}"
    );
}

// -- what the input cannot clip --------------------------------------------

#[test]
fn a_day_another_plan_overfills_refuses_only_this_plans_minutes_on_it() {
    let test = m5_app();
    // B fills 09:00–15:00 of the first day; then the day's limit drops to
    // four hours and a break is due every hour.
    let b = seed(&test, "B", (360, 360), None);
    approved_plan(&test, &[&b]);
    put_hours(&test, 240, 60, &[]);
    let a = task(&test, "A");
    let view = plan(&test, &[&a]);
    for candidate in &view.candidates {
        assert!(candidate.feasible, "{:?}", candidate.explanation);
        for block in &candidate.blocks {
            assert!(block.start_at >= at("2026-11-12T00:00:00Z"), "{block:?}");
        }
    }
    approve(&test, &view, None).unwrap();
    // A's own hour on that day is over the limit with B's: refused.
    let other = task(&test, "A2");
    let view = plan(&test, &[&other]);
    let error = approve(
        &test,
        &view,
        Some(&[BlockEdit {
            task_id: other.id.clone(),
            start_at: "2026-11-11T16:00:00Z".into(),
            end_at: "2026-11-11T17:00:00Z".into(),
        }]),
    )
    .unwrap_err();
    let found = findings(&error);
    assert!(
        found
            .iter()
            .any(|(code, _)| code == "h6_daily_focus_exceeded"),
        "{found:?}"
    );
}

#[test]
fn another_plans_task_past_its_due_refuses_nothing_and_is_not_measured() {
    let test = m5_app();
    let b = seed(&test, "B", (60, 60), Some("2026-11-13T18:00:00Z"));
    let (_, b_approved) = approved_plan(&test, &[&b]);
    // B's due moves before its block (outside the use cases, as a sync could).
    sql(
        &test,
        &format!(
            "UPDATE task SET due_at = {} WHERE id = '{}'",
            at("2026-11-11T09:30:00Z").epoch_ms(),
            b.id
        ),
    );
    let a = seed(&test, "A", (60, 60), Some("2026-11-12T18:00:00Z"));
    let view = plan(&test, &[&a]);
    for candidate in &view.candidates {
        assert!(candidate.feasible, "{:?}", candidate.explanation);
        // The slack is A's: from the end of its block to its due, never B's
        // (negative) one; the focus is A's hour.
        let end = candidate
            .blocks
            .iter()
            .map(|block| block.end_at)
            .max()
            .unwrap();
        assert_eq!(
            candidate.metrics.min_slack_min,
            ((at("2026-11-12T18:00:00Z").epoch_ms() - end.epoch_ms()) / MINUTE_MS) as f64
        );
        assert_eq!(candidate.metrics.total_focus_min, 60.0);
        assert_eq!(candidate.metrics.max_daily_load_min, 60.0);
        assert_eq!(candidate.metrics.context_switches, 0.0);
        assert_eq!(candidate.metrics.p90_coverage_ratio, 1.0);
    }
    approve(&test, &view, None).unwrap();
    assert_eq!(b_approved.blocks.len(), 1);
}

// -- the input ------------------------------------------------------------

fn input_of(test: &TestApp, tasks: &[&Task]) -> ohmydate_scheduler::types::ScheduleInput {
    let request = PlanCreate {
        scope: PlanScope::Tasks(tasks.iter().map(|task| task.id.clone()).collect()),
        horizon_start: HORIZON.0.into(),
        horizon_end: HORIZON.1.into(),
        policies: Some(vec![PlanPolicy::FrontLoaded]),
    };
    read(test, |unit| plans::prepare_create(unit, &request))
        .2
        .input
}

fn held(
    input: &ohmydate_scheduler::types::ScheduleInput,
    task: &Id,
) -> (Vec<(String, String)>, Option<f64>) {
    (
        input
            .locked_blocks
            .iter()
            .filter(|block| block.task_id == task.as_str())
            .map(|block| (block.start.clone(), block.end.clone()))
            .collect(),
        input
            .tasks
            .iter()
            .find(|item| item.id == task.as_str())
            .and_then(|item| item.remaining_min),
    )
}

#[test]
fn another_plans_block_holds_only_the_time_this_plan_could_use() {
    let test = m5_app();
    let b = task(&test, "B");
    let (_, approved) = approved_plan(&test, &[&b]);
    let block = approved.blocks[0].clone();
    let a = task(&test, "A");
    // Clear of appointments and inside the hours: exactly as stored.
    assert_eq!(
        held(&input_of(&test, &[&a]), &b.id),
        (
            vec![(block.start_at.to_rfc3339(), block.end_at.to_rfc3339())],
            Some(60.0)
        )
    );
    // Half of it under an appointment: the other half.
    appointment(
        &test,
        &block.start_at.to_rfc3339(),
        &plus(block.start_at, 30).to_rfc3339(),
    );
    assert_eq!(
        held(&input_of(&test, &[&a]), &b.id),
        (
            vec![(
                plus(block.start_at, 30).to_rfc3339(),
                block.end_at.to_rfc3339()
            )],
            Some(30.0)
        )
    );
    // Its day off: nothing, and nothing to hold.
    put_hours(&test, 480, 480, &["2026-11-11"]);
    assert_eq!(held(&input_of(&test, &[&a]), &b.id), (vec![], Some(0.0)));
}

#[test]
fn a_block_finished_ahead_under_an_appointment_holds_the_rest_of_its_time() {
    let test = m5_app();
    let b = task(&test, "B");
    let (_, approved) = approved_plan(&test, &[&b]);
    let block = approved.blocks[0].clone();
    sql(
        &test,
        &format!(
            "UPDATE schedule_block SET status = 'done' WHERE id = '{}'",
            block.id
        ),
    );
    appointment(
        &test,
        &plus(block.start_at, 30).to_rfc3339(),
        &block.end_at.to_rfc3339(),
    );
    let a = task(&test, "A");
    let input = input_of(&test, &[&a]);
    assert_eq!(
        held(&input, &block.id),
        (
            vec![(
                block.start_at.to_rfc3339(),
                plus(block.start_at, 30).to_rfc3339()
            )],
            Some(30.0)
        )
    );
    let view = plan(&test, &[&a]);
    assert!(view.candidates.iter().all(|candidate| candidate.feasible));
}
