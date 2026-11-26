//! The repair of every rule across rows, in both orders (this device's
//! change reaching the server second and giving way, and first and staying),
//! with the loser's round repeated on a copy of the device (determinism),
//! the winner's round repairing nothing, and every device ending with the
//! server's rows, foreign keys whole and `invariants::check` empty.

use ohmydate_domain::{
    BlockStatus, Clock, Id, Instant, Plan, PlanScope, ReplanProposalState, ReplanReason,
    ReviewOutcome, ScheduleBlock, SessionReview, SessionState, Task, TaskCreate, TaskGoal,
    TaskPatch, Version,
};
use ohmydate_store::{
    Connection, StoreError, blocks as block_rows, estimates, notes as note_rows,
    plans as plan_rows, repair, replan as replan_rows, sessions as session_rows,
    tasks as task_rows,
};

use super::harness::{Device, Failed, Rows, Server, push, round, round_at, round_with, serve};
use super::{Repairs, RowKey, Rule};
use crate::approvals::ApprovedVersion;
use crate::approvals::tests::approve_candidate;
use crate::plans::PlanView;
use crate::plans::tests::{
    Seed, approved_goal, create_plan, new_app, put_hours, read, run, seed_task,
};
use crate::sessions::SessionStart;
use crate::testing::TestApp;
use crate::{AppError, Unit};

/// Which device's change reaches the server first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum First {
    A,
    B,
}

const ORDERS: [First; 2] = [First::A, First::B];

struct Played<A, B> {
    a: Device,
    /// What each device's change returned.
    on_a: A,
    on_b: B,
    /// The round of the device whose change came second.
    lost: Repairs,
    first: First,
}

impl<T> Played<T, T> {
    /// The first change's result and the second's.
    fn won_lost(&self) -> (&T, &T) {
        match self.first {
            First::A => (&self.on_a, &self.on_b),
            First::B => (&self.on_b, &self.on_a),
        }
    }
}

/// The first device pushes; the second runs a round (and a copy of it runs
/// the same round: the same repair, the same rows), pushes, and the first
/// runs a round that repairs nothing. Every device ends with the server's
/// rows and an empty `invariants::check`. Returns the second's repairs.
fn settle(a: &mut Device, b: &mut Device, server: &mut Server, first: First) -> Repairs {
    let (winner, loser) = match first {
        First::A => (a, b),
        First::B => (b, a),
    };
    push(winner, server);
    let mut twin = loser.copy(2);
    let lost = round(loser, server).unwrap_or_else(|failed| panic!("{failed:?}"));
    let again = round(&mut twin, server).unwrap_or_else(|failed| panic!("{failed:?}"));
    assert_eq!(again, lost, "the same round repairs the same way");
    assert!(
        twin.rows() == loser.rows(),
        "the same round leaves the same rows"
    );
    push(loser, server);
    let won = round(winner, server).unwrap_or_else(|failed| panic!("{failed:?}"));
    assert!(
        won.changed.is_empty() && won.replan.is_empty(),
        "the first device's round repairs nothing: {won:?}"
    );
    assert!(
        winner.rows() == server.rows,
        "the first device has the server's rows"
    );
    assert!(
        loser.rows() == server.rows,
        "the second device has the server's rows"
    );
    assert_eq!(winner.invariants(), Vec::new());
    lost
}

/// Two devices with `base`'s synced file change it, then [`settle`].
fn play<A, B>(
    base: TestApp,
    first: First,
    on_a: impl FnOnce(&TestApp) -> A,
    on_b: impl FnOnce(&TestApp) -> B,
) -> Played<A, B> {
    let (mut server, mut a) = serve(base);
    let mut b = a.copy(1);
    let on_a = on_a(&a.test);
    let on_b = on_b(&b.test);
    let lost = settle(&mut a, &mut b, &mut server, first);
    Played {
        a,
        on_a,
        on_b,
        lost,
        first,
    }
}

fn block_of(device: &Device, id: &Id) -> ScheduleBlock {
    read(&device.test, |unit| {
        Ok(block_rows::get(unit.connection, id)?.unwrap())
    })
}

fn status(device: &Device, id: &Id) -> BlockStatus {
    block_of(device, id).status
}

fn plan_of(device: &Device, id: &Id) -> Plan {
    read(&device.test, |unit| {
        Ok(plan_rows::get(unit.connection, id)?.unwrap())
    })
}

fn task_of(test: &TestApp, id: &Id) -> Task {
    read(test, |unit| {
        Ok(task_rows::get(unit.connection, id)?.unwrap())
    })
}

fn rows(table: &str, ids: impl IntoIterator<Item = Id>) -> Vec<RowKey> {
    ids.into_iter().map(|id| RowKey::of(table, &id)).collect()
}

fn of(repairs: &Repairs, rule: Rule) -> Vec<RowKey> {
    repairs.of(rule).into_iter().cloned().collect()
}

fn shares_time(left: &ScheduleBlock, right: &ScheduleBlock) -> bool {
    left.start_at < right.end_at && right.start_at < left.end_at
}

fn sql(test: &TestApp, statement: &str, values: &[&str]) {
    run(test, |unit| {
        unit.connection
            .execute(statement, rusqlite::params_from_iter(values))
            .map_err(StoreError::from)?;
        Ok(())
    })
    .unwrap();
}

/// A plan of one task with its candidates, on the base clock.
fn planned(title: &str, minutes: u32) -> (TestApp, Task, PlanView) {
    let base = new_app();
    put_hours(&base, "UTC");
    let task = seed_task(
        &base,
        Seed {
            title,
            estimate: Some((minutes, minutes)),
            ..Seed::default()
        },
    );
    let view = create_plan(&base, &[&task]);
    (base, task, view)
}

fn regenerated(test: &TestApp, plan_id: &Id) -> PlanView {
    let version = read(test, |unit| {
        Ok(plan_rows::get(unit.connection, plan_id)?.unwrap())
    })
    .version;
    run(test, |unit| {
        crate::plans::regenerate(unit, plan_id, version)
    })
    .unwrap()
}

// PHASE5-PLAN §2.5, "같은 계획을 따로 승인": the plan keeps the server's
// current version; this device's version takes the next number and leaves
// the plan's blocks to the server's.
#[test]
fn two_approvals_of_one_plan_keep_the_servers_and_number_this_devices_after_it() {
    for first in ORDERS {
        let (base, _, view) = planned("보고서", 120);
        let played = play(
            base,
            first,
            |a| approve_candidate(a, &view, 0).unwrap(),
            |b| approve_candidate(b, &view, 0).unwrap(),
        );
        let (won, lost): (&ApprovedVersion, &ApprovedVersion) = played.won_lost();
        let device = &played.a;
        assert_eq!(
            plan_of(device, &view.plan.id).current_version_id.as_ref(),
            Some(&won.version.id),
            "{first:?}"
        );
        let seqs = read(&device.test, |unit| {
            Ok((
                plan_rows::get_version(unit.connection, &won.version.id)?
                    .unwrap()
                    .seq,
                plan_rows::get_version(unit.connection, &lost.version.id)?
                    .unwrap()
                    .seq,
            ))
        });
        assert_eq!(seqs, (1, 2), "{first:?}");
        for block in &won.blocks {
            assert_eq!(status(device, &block.id), BlockStatus::Planned, "{first:?}");
        }
        for block in &lost.blocks {
            assert_eq!(
                status(device, &block.id),
                BlockStatus::Superseded,
                "{first:?}"
            );
        }
        let mut expected = rows("plan_version", [lost.version.id.clone()]);
        let mut lost_blocks: Vec<&ScheduleBlock> = lost.blocks.iter().collect();
        lost_blocks
            .sort_by(|left, right| (left.start_at, &left.id).cmp(&(right.start_at, &right.id)));
        expected.extend(rows(
            "schedule_block",
            lost_blocks.iter().map(|block| block.id.clone()),
        ));
        assert_eq!(of(&played.lost, Rule::LostApproval), expected, "{first:?}");
        assert!(played.lost.replan.is_empty(), "{first:?}");
        // Both approvals stay as what happened.
        assert_eq!(
            crate::plans::tests::count(&device.test, "schedule_approval"),
            2
        );
    }
}

// The device that lost an approval rounds again before its push goes
// through, with nothing new on the server: its version is numbered after the
// plan's others already, so the repair leaves every row as it is (a round
// that pulled nothing changes nothing, I7).
#[test]
fn a_lost_approval_is_numbered_once() {
    let (base, _, view) = planned("보고서", 120);
    let (mut server, mut a) = serve(base);
    let mut b = a.copy(1);
    approve_candidate(&a.test, &view, 0).unwrap();
    let lost = approve_candidate(&b.test, &view, 0).unwrap();
    push(&mut a, &mut server);
    let first = round(&mut b, &server).unwrap();
    assert_eq!(
        of(&first, Rule::LostApproval).first(),
        Some(&RowKey::of("plan_version", &lost.version.id))
    );
    let rows = b.rows();
    let again = round(&mut b, &server).unwrap();
    assert_eq!(again, Repairs::default());
    assert!(b.rows() == rows, "the second round changed rows");
}

// PHASE5-PLAN §2.5, "다른 계획의 블록과 겹침": this device's blocks ahead that
// share time with the server's give way, and their plan needs a replan.
#[test]
fn another_plans_blocks_on_the_same_time_supersede_this_devices_and_ask_for_a_replan() {
    for first in ORDERS {
        let base = new_app();
        put_hours(&base, "UTC");
        let seed = |title| {
            seed_task(
                &base,
                Seed {
                    title,
                    estimate: Some((120, 120)),
                    ..Seed::default()
                },
            )
        };
        let (one, two) = (seed("하나"), seed("둘"));
        let (view_one, view_two) = (create_plan(&base, &[&one]), create_plan(&base, &[&two]));
        let played = play(
            base,
            first,
            |a| {
                (
                    view_one.plan.id.clone(),
                    approve_candidate(a, &view_one, 0).unwrap(),
                )
            },
            |b| {
                (
                    view_two.plan.id.clone(),
                    approve_candidate(b, &view_two, 0).unwrap(),
                )
            },
        );
        let ((_, won), (lost_plan, lost)) = played.won_lost();
        let device = &played.a;
        for block in &won.blocks {
            assert_eq!(status(device, &block.id), BlockStatus::Planned, "{first:?}");
        }
        let mut gave_way = Vec::new();
        for block in &lost.blocks {
            let shares = won.blocks.iter().any(|kept| shares_time(kept, block));
            let expected = if shares {
                gave_way.push(RowKey::of("schedule_block", &block.id));
                BlockStatus::Superseded
            } else {
                BlockStatus::Planned
            };
            assert_eq!(status(device, &block.id), expected, "{first:?}");
        }
        assert!(!gave_way.is_empty(), "the two plans share time ({first:?})");
        gave_way.sort();
        let mut reported = of(&played.lost, Rule::BlockOverlap);
        reported.sort();
        assert_eq!(reported, gave_way, "{first:?}");
        assert_eq!(played.lost.replan, vec![lost_plan.clone()], "{first:?}");
        assert_eq!(
            of(&played.lost, Rule::PlanBlocks),
            rows("plan", [lost_plan.clone()]),
            "{first:?}"
        );
    }
}

// DECISIONS D72 (review 6): which blocks have started is the server's time
// now. The server holds a block that starts at S; this device holds a block of
// another plan from S - 15 min that shares its time, and the server's clock
// reads S - 20 min. On a device whose clock is right both are ahead and the
// server's block stays. A copy of that device whose clock is ten minutes fast
// read its own block as started and kept it instead; with the offset its round
// measured it keeps the same block as the device on time.
#[test]
fn a_device_ten_minutes_fast_keeps_the_same_block_as_one_on_time() {
    const MINUTE_MS: i64 = 60_000;
    let base = new_app();
    put_hours(&base, "UTC");
    let seed = |title| {
        seed_task(
            &base,
            Seed {
                title,
                estimate: Some((120, 120)),
                ..Seed::default()
            },
        )
    };
    let (one, two) = (seed("하나"), seed("둘"));
    let (view_one, view_two) = (create_plan(&base, &[&one]), create_plan(&base, &[&two]));
    let (mut server, mut a) = serve(base);
    let mut on_time = a.copy(1);
    let theirs = approve_candidate(&a.test, &view_one, 0).unwrap();
    let mine = approve_candidate(&on_time.test, &view_two, 0).unwrap();
    let theirs = theirs
        .blocks
        .iter()
        .min_by_key(|block| block.start_at)
        .unwrap()
        .clone();
    let mine = mine
        .blocks
        .iter()
        .min_by_key(|block| block.start_at)
        .unwrap()
        .clone();
    let start = theirs.start_at.epoch_ms();
    // This device's first block starts a quarter hour before the server's
    // and still shares its time.
    assert!(mine.end_at.epoch_ms() - mine.start_at.epoch_ms() > 15 * MINUTE_MS);
    run(&on_time.test, |unit: &Unit<'_>| {
        unit.connection
            .execute(
                "UPDATE schedule_block SET start_at = ?2, end_at = ?3 WHERE id = ?1",
                rusqlite::params![
                    mine.id.as_str(),
                    mine.start_at.epoch_ms() - 15 * MINUTE_MS,
                    mine.end_at.epoch_ms() - 15 * MINUTE_MS
                ],
            )
            .map_err(StoreError::from)?;
        Ok::<_, AppError>(())
    })
    .unwrap();
    let mine = block_of(&on_time, &mine.id);
    assert_eq!(mine.start_at.epoch_ms(), start - 15 * MINUTE_MS);
    assert!(shares_time(&mine, &theirs));
    push(&mut a, &mut server);
    // By the server's clock it is twenty minutes before its block starts.
    let now = on_time.test.clock.now().epoch_ms();
    on_time.test.clock.advance_ms(start - 20 * MINUTE_MS - now);
    let mut fast = on_time.copy(2);
    fast.test.clock.advance_ms(10 * MINUTE_MS);
    let mut unaware = fast.copy(3);

    round(&mut on_time, &server).unwrap();
    assert_eq!(status(&on_time, &mine.id), BlockStatus::Superseded);
    assert_eq!(status(&on_time, &theirs.id), BlockStatus::Planned);
    // The fast clock alone: this device's block reads as started and stays.
    round(&mut unaware, &server).unwrap();
    assert_eq!(status(&unaware, &mine.id), BlockStatus::Planned);
    assert_eq!(status(&unaware, &theirs.id), BlockStatus::Superseded);
    // With the offset it measured, the same blocks as on time.
    round_at(&mut fast, &server, -10 * MINUTE_MS).unwrap();
    let statuses = |device: &Device| -> Vec<(Id, BlockStatus)> {
        read(&device.test, |unit| {
            Ok(repair::in_force(unit.connection)?
                .into_iter()
                .map(|block| (block.id, block.status))
                .collect())
        })
    };
    assert_eq!(statuses(&fast), statuses(&on_time));
    assert_eq!(status(&fast, &mine.id), BlockStatus::Superseded);
}

// DECISIONS D35: a block finished on one device stays done when the other
// approved a new version over it, whichever reached the server first; the
// new version's block on its time gives way.
#[test]
fn a_finished_block_stays_done_and_the_new_versions_block_on_its_time_gives_way() {
    for first in ORDERS {
        let (base, _, view) = planned("보고서", 180);
        let approved = approve_candidate(&base, &view, 0).unwrap();
        let finished = approved.blocks[0].clone();
        assert!(finished.start_at > base.clock.now());
        let played = play(
            base,
            first,
            |a| crate::today::tests::set_status(a, &finished, BlockStatus::Done),
            |b| {
                let again = regenerated(b, &view.plan.id);
                approve_candidate(b, &again, 0).unwrap()
            },
        );
        let device = &played.a;
        assert_eq!(status(device, &finished.id), BlockStatus::Done, "{first:?}");
        let on_its_time: Vec<&ScheduleBlock> = played
            .on_b
            .blocks
            .iter()
            .filter(|block| shares_time(block, &finished))
            .collect();
        assert!(
            !on_its_time.is_empty(),
            "the new version reuses its time ({first:?})"
        );
        for block in &played.on_b.blocks {
            let expected = if shares_time(block, &finished) {
                BlockStatus::Superseded
            } else {
                BlockStatus::Planned
            };
            assert_eq!(status(device, &block.id), expected, "{first:?}");
        }
        assert_eq!(played.lost.replan, vec![view.plan.id.clone()], "{first:?}");
        // Done again on the device whose merge superseded it.
        let finished_row = RowKey::of("schedule_block", &finished.id);
        assert_eq!(
            of(&played.lost, Rule::FinishedBlock),
            if first == First::B {
                vec![finished_row]
            } else {
                Vec::new()
            },
            "{first:?}"
        );
    }
}

// DECISIONS D29: a task finished on one device keeps no block ahead that
// the other device approved meanwhile.
#[test]
fn a_task_finished_on_one_device_keeps_no_block_ahead_from_the_other() {
    for first in ORDERS {
        let (base, task, view) = planned("보고서", 120);
        approve_candidate(&base, &view, 0).unwrap();
        let played = play(
            base,
            first,
            |a| {
                let version = task_of(a, &task.id).version;
                run(a, |unit| crate::tasks::complete(unit, &task.id, version)).unwrap()
            },
            |b| {
                let again = regenerated(b, &view.plan.id);
                approve_candidate(b, &again, 0).unwrap()
            },
        );
        let device = &played.a;
        let now = device.test.clock.now();
        for block in &played.on_b.blocks {
            assert!(block.start_at >= now);
            assert_eq!(
                status(device, &block.id),
                BlockStatus::Superseded,
                "{first:?}"
            );
        }
        let mut released = of(&played.lost, Rule::FinishedTask);
        released.sort();
        let mut expected = rows(
            "schedule_block",
            played.on_b.blocks.iter().map(|b| b.id.clone()),
        );
        expected.sort();
        assert_eq!(released, expected, "{first:?}");
        assert_eq!(
            of(&played.lost, Rule::PlanBlocks),
            rows("plan", [view.plan.id.clone()]),
            "{first:?}"
        );
        assert!(played.lost.replan.is_empty(), "{first:?}");
    }
}

fn start_session(test: &TestApp, task: &Task, client: &str) -> ohmydate_domain::WorkSession {
    run(test, |unit| {
        crate::sessions::create(
            unit,
            &SessionStart {
                task_id: task.id.clone(),
                block_id: None,
                client_started_at: unit.clock.now().to_rfc3339(),
                client_id: client.into(),
            },
        )
    })
    .unwrap()
}

// PHASE5-PLAN §2.5, "활성 집중 둘": this device's session is paused.
#[test]
fn two_active_focus_sessions_leave_the_servers_active_and_pause_this_devices() {
    for first in ORDERS {
        let base = new_app();
        let one = seed_task(&base, Seed::default());
        let two = seed_task(&base, Seed::default());
        let played = play(
            base,
            first,
            |a| start_session(a, &one, "a"),
            |b| start_session(b, &two, "b"),
        );
        let (won, lost) = played.won_lost();
        let device = &played.a;
        let state = |id: &Id| {
            read(&device.test, |unit| {
                Ok(session_rows::get(unit.connection, id)?.unwrap())
            })
        };
        assert_eq!(state(&won.id).state, SessionState::Active, "{first:?}");
        let paused = state(&lost.id);
        assert_eq!(paused.state, SessionState::Paused, "{first:?}");
        assert_eq!(paused.version, lost.version.next());
        assert_eq!(
            of(&played.lost, Rule::ActiveSession),
            rows("work_session", [lost.id.clone()]),
            "{first:?}"
        );
    }
}

// "현재 추정 … 중복": this device's estimate is no longer current.
#[test]
fn two_current_estimates_of_a_task_keep_the_servers() {
    for first in ORDERS {
        let base = new_app();
        let task = seed_task(&base, Seed::default());
        let state = |test: &TestApp, minutes: i64| {
            run(test, |unit| {
                crate::estimation::set_task_estimate(
                    unit,
                    &task.id,
                    &crate::estimation::TaskEstimateInput {
                        p50_minutes: minutes,
                        p90_minutes: None,
                    },
                    task.version,
                )
            })
            .unwrap()
        };
        let played = play(base, first, |a| state(a, 90), |b| state(b, 30));
        let (won, lost) = played.won_lost();
        let current = read(&played.a.test, |unit| {
            Ok(estimates::current(unit.connection, &task.id)?.unwrap())
        });
        assert_eq!(current.id, won.id, "{first:?}");
        assert_eq!(
            of(&played.lost, Rule::CurrentEstimate),
            rows("estimate", [lost.id.clone()]),
            "{first:?}"
        );
    }
}

// "대기 제안": this device's pending proposal of the same plan and reason
// expires.
#[test]
fn two_pending_replan_proposals_of_a_plan_keep_the_servers() {
    for first in ORDERS {
        let base = crate::replan::tests::m5_app();
        let task = crate::replan::tests::task(&base, "보고서");
        let (view, _) = crate::replan::tests::approved_plan(&base, &[&task]);
        let ask =
            |test: &TestApp| crate::replan::tests::ask(test, &view.plan.id, None, None).unwrap();
        let played = play(base, first, ask, ask);
        let (won, lost) = played.won_lost();
        let state = |id: &Id| {
            read(&played.a.test, |unit| {
                Ok(replan_rows::get(unit.connection, id)?.unwrap())
            })
            .state
        };
        assert_eq!(state(&won.id), ReplanProposalState::Pending, "{first:?}");
        assert_eq!(state(&lost.id), ReplanProposalState::Expired, "{first:?}");
        assert_eq!(
            of(&played.lost, Rule::PendingProposal),
            rows("replan_proposal", [lost.id.clone()]),
            "{first:?}"
        );
    }
}

// A table-level unique key the plan's table did not list: one suppression
// per plan and reason. This device's is removed; the server's holds.
#[test]
fn two_suppressions_of_a_plan_and_reason_keep_the_servers() {
    for first in ORDERS {
        let (base, _, view) = planned("보고서", 60);
        let hold = |test: &TestApp, hours: i64| {
            run(test, |unit| {
                let id = unit.ids.next_id();
                let now = unit.clock.now();
                let until = now.checked_add_ms(hours * 3_600_000).unwrap();
                replan_rows::suppress(
                    unit.connection,
                    &id,
                    &view.plan.id,
                    ReplanReason::UserRequest,
                    until,
                    now,
                )?;
                Ok((id, until))
            })
            .unwrap()
        };
        let played = play(base, first, |a| hold(a, 24), |b| hold(b, 48));
        let ((won, until), (lost, _)) = played.won_lost();
        let held =
            read(&played.a.test, |unit| {
                Ok(replan_rows::suppression(
                    unit.connection,
                    &view.plan.id,
                    ReplanReason::UserRequest,
                )?
                .unwrap())
            });
        assert_eq!((&held.id, held.until), (won, *until), "{first:?}");
        assert_eq!(
            of(&played.lost, Rule::Suppression),
            rows("replan_suppression", [lost.clone()]),
            "{first:?}"
        );
    }
}

// "후보 위치": candidates are at positions 0–2, so this device's
// regenerated candidate at a taken position is deleted rather than moved.
#[test]
fn two_regenerations_of_a_plan_keep_the_servers_candidates() {
    for first in ORDERS {
        let (base, _, view) = planned("보고서", 60);
        let played = play(
            base,
            first,
            |a| regenerated(a, &view.plan.id),
            |b| regenerated(b, &view.plan.id),
        );
        let (won, lost) = played.won_lost();
        let live: Vec<Id> = read(&played.a.test, |unit| {
            Ok(plan_rows::candidates(unit.connection, &view.plan.id)?
                .into_iter()
                .map(|candidate| candidate.id)
                .collect())
        });
        let won_ids: Vec<Id> = won
            .candidates
            .iter()
            .map(|candidate| candidate.id.clone())
            .collect();
        assert_eq!(live, won_ids, "{first:?}");
        assert_eq!(
            of(&played.lost, Rule::CandidatePosition),
            rows(
                "plan_candidate",
                lost.candidates.iter().map(|candidate| candidate.id.clone())
            ),
            "{first:?}"
        );
    }
}

// "목표 안 위치": this device's task moves to the end of the goal.
#[test]
fn two_tasks_at_one_goal_position_keep_the_servers_and_move_this_devices_to_the_end() {
    for first in ORDERS {
        let base = new_app();
        let (goal_id, tasks) = approved_goal(&base);
        let position = u32::try_from(tasks.len()).unwrap();
        let add = |test: &TestApp| {
            run(test, |unit| {
                let task = Task {
                    id: unit.ids.next_id(),
                    goal: Some(TaskGoal {
                        goal_id: goal_id.clone(),
                        position,
                    }),
                    depends_on: Vec::new(),
                    ..task_rows::get(unit.connection, &tasks[0].id)?.unwrap()
                };
                task_rows::insert(unit.connection, &task)?;
                Ok(task)
            })
            .unwrap()
        };
        let played = play(base, first, add, add);
        let (won, lost) = played.won_lost();
        let position_of = |id: &Id| task_of(&played.a.test, id).goal.unwrap().position;
        assert_eq!(position_of(&won.id), position, "{first:?}");
        assert_eq!(position_of(&lost.id), position + 1, "{first:?}");
        assert_eq!(
            of(&played.lost, Rule::GoalPosition),
            rows("task", [lost.id.clone()]),
            "{first:?}"
        );
    }
}

// "노트 링크 · 승격 … 중복": this device's second link of a note to one
// target, and its second promotion of one task's description, are deleted.
#[test]
fn duplicate_links_and_promotions_keep_the_servers() {
    for first in ORDERS {
        let base = new_app();
        let task = run(&base, |unit| {
            crate::tasks::create(
                unit,
                &TaskCreate {
                    title: "보고서".into(),
                    description: Some("초안을 쓴다".into()),
                    ..TaskCreate::default()
                },
            )
        })
        .unwrap();
        let note = run(&base, |unit| {
            crate::notes::create(
                unit,
                &crate::notes::NoteCreate {
                    title: "자료".into(),
                    body_md: None,
                    sensitivity: None,
                    llm_allowed: None,
                    links: Vec::new(),
                },
            )
        })
        .unwrap();
        let target = ohmydate_domain::LinkTarget {
            kind: ohmydate_domain::LinkTargetKind::Task,
            id: task.id.clone(),
        };
        let both = |test: &TestApp| {
            let linked = run(test, |unit| {
                crate::notes::add_link(unit, &note.id, &target, note.version)?;
                Ok(note_rows::live_link_to(unit.connection, &note.id, &target)?
                    .unwrap()
                    .id)
            })
            .unwrap();
            let promoted = run(test, |unit| {
                crate::notes::promote_task_description(unit, &task.id, task.version)
            })
            .unwrap();
            (linked, promoted.id)
        };
        let played = play(base, first, both, both);
        let ((won_link, won_note), (lost_link, lost_note)) = played.won_lost();
        let (link, promoted) = read(&played.a.test, |unit| {
            Ok((
                note_rows::live_link_to(unit.connection, &note.id, &target)?
                    .unwrap()
                    .id,
                note_rows::live_promoted(unit.connection, &task.id)?.unwrap(),
            ))
        });
        assert_eq!((&link, &promoted), (won_link, won_note), "{first:?}");
        let mut duplicates = of(&played.lost, Rule::Duplicate);
        duplicates.sort();
        let mut expected = vec![
            RowKey::of("context_document", lost_note),
            RowKey::of("document_link", lost_link),
        ];
        expected.sort();
        assert_eq!(duplicates, expected, "{first:?}");
    }
}

// "세션 회고 … 중복": this device's second review of a session is deleted.
#[test]
fn two_reviews_of_a_session_keep_the_servers() {
    for first in ORDERS {
        let base = new_app();
        let task = seed_task(&base, Seed::default());
        let session = start_session(&base, &task, "base");
        base.clock.advance_ms(30 * 60_000);
        let session = run(&base, |unit| {
            crate::sessions::complete(
                unit,
                &session.id,
                &unit.clock.now().to_rfc3339(),
                session.version,
            )
        })
        .unwrap();
        let review = |test: &TestApp| {
            run(test, |unit| {
                crate::sessions::review(
                    unit,
                    &session.id,
                    &SessionReview {
                        outcome: ReviewOutcome::Done,
                        reason_chips: Vec::new(),
                        note: None,
                    },
                    session.version,
                )?;
                Ok(session_rows::review_of(unit.connection, &session.id)?
                    .unwrap()
                    .id)
            })
            .unwrap()
        };
        let played = play(base, first, review, review);
        let (won, lost) = played.won_lost();
        let kept = read(&played.a.test, |unit| {
            Ok(session_rows::review_of(unit.connection, &session.id)?
                .unwrap()
                .id)
        });
        assert_eq!(&kept, won, "{first:?}");
        assert!(
            of(&played.lost, Rule::Duplicate).contains(&RowKey::of("task_completion_review", lost)),
            "{first:?}: {:?}",
            played.lost
        );
    }
}

// "의존 순환": edges come back the server's first; this device's edge that
// would close the cycle is removed and its task takes its next version.
#[test]
fn a_dependency_cycle_drops_this_devices_edge() {
    for first in ORDERS {
        let base = new_app();
        let (x, y) = (
            seed_task(&base, Seed::default()),
            seed_task(&base, Seed::default()),
        );
        let wait = |test: &TestApp, task: &Task, on: &Task| {
            run(test, |unit| {
                crate::tasks::update(
                    unit,
                    &task.id,
                    &TaskPatch {
                        depends_on: Some(vec![on.id.clone()]),
                        ..TaskPatch::default()
                    },
                    task.version,
                )
            })
            .unwrap()
        };
        let played = play(base, first, |a| wait(a, &x, &y), |b| wait(b, &y, &x));
        let (won, lost) = played.won_lost();
        assert_eq!(
            task_of(&played.a.test, &won.id).depends_on,
            won.depends_on,
            "{first:?}"
        );
        let after = task_of(&played.a.test, &lost.id);
        assert!(after.depends_on.is_empty(), "{first:?}");
        assert_eq!(after.version, lost.version.next(), "{first:?}");
        assert_eq!(
            of(&played.lost, Rule::DependencyCycle),
            vec![
                RowKey::dependency(&lost.id, &lost.depends_on[0]),
                RowKey::of("task", &lost.id)
            ],
            "{first:?}"
        );
        assert_eq!(played.a.invariants(), Vec::new());
    }
}

// A live task's dependency on a task deleted on the other device goes, as
// deleting the task removes it, whichever change came first.
#[test]
fn a_dependency_on_a_task_deleted_elsewhere_is_removed() {
    for first in ORDERS {
        let base = new_app();
        let (x, y) = (
            seed_task(&base, Seed::default()),
            seed_task(&base, Seed::default()),
        );
        let played = play(
            base,
            first,
            |a| {
                run(a, |unit| {
                    crate::tasks::update(
                        unit,
                        &x.id,
                        &TaskPatch {
                            depends_on: Some(vec![y.id.clone()]),
                            ..TaskPatch::default()
                        },
                        x.version,
                    )
                })
                .unwrap()
            },
            |b| run(b, |unit| crate::tasks::delete(unit, &y.id, y.version)).unwrap(),
        );
        let device = &played.a;
        assert!(
            task_of(&device.test, &x.id).depends_on.is_empty(),
            "{first:?}"
        );
        assert!(
            task_of(&device.test, &y.id).deleted_at.is_some(),
            "{first:?}"
        );
        assert_eq!(
            of(&played.lost, Rule::DeletedDependency),
            vec![RowKey::dependency(&x.id, &y.id), RowKey::of("task", &x.id)],
            "{first:?}"
        );
    }
}

// "학기 겹침": left as both devices made them, and reported.
#[test]
fn overlapping_terms_are_left_and_reported() {
    for first in ORDERS {
        let base = new_app();
        put_hours(&base, "Asia/Seoul");
        let term = |test: &TestApp, title: &str, start: &str, end: &str| {
            run(test, |unit| {
                crate::semester::create_term(
                    unit,
                    &crate::semester::TermCreate {
                        title: title.into(),
                        start_date: start.into(),
                        end_date: end.into(),
                    },
                )
            })
            .unwrap()
            .id
        };
        let played = play(
            base,
            first,
            |a| term(a, "2학기", "2026-09-01", "2026-12-20"),
            |b| term(b, "가을 학기", "2026-09-02", "2026-12-19"),
        );
        let mut pair = [played.on_a.clone(), played.on_b.clone()];
        pair.sort();
        let [first_id, second_id] = pair;
        assert_eq!(
            played.lost.overlapping_terms,
            vec![(first_id, second_id)],
            "{first:?}"
        );
        assert!(played.lost.changed.is_empty(), "{first:?}");
    }
}

// "살아 있는 Inbox 둘(처음 합치기)": a device with data of its own meets a
// server with data; its Inbox gives its tasks to the server's and goes.
#[test]
fn the_first_merge_of_two_inboxes_keeps_the_servers_and_moves_this_devices_tasks() {
    for first in ORDERS {
        let mut a = Device {
            test: TestApp::new(),
            shadow: Rows::new(),
        };
        let mut b = Device {
            test: TestApp::new_device(1),
            shadow: Rows::new(),
        };
        let a_task = seed_task(&a.test, Seed::default());
        let b_task = seed_task(&b.test, Seed::default());
        let inbox = |device: &Device| read(&device.test, crate::projects::inbox).id;
        let (a_inbox, b_inbox) = (inbox(&a), inbox(&b));
        let mut server = Server::default();
        let lost = settle(&mut a, &mut b, &mut server, first);
        let (kept, gone, moved) = match first {
            First::A => (&a_inbox, &b_inbox, &b_task),
            First::B => (&b_inbox, &a_inbox, &a_task),
        };
        assert_eq!(&inbox(&a), kept, "{first:?}");
        for task in [&a_task, &b_task] {
            assert_eq!(&task_of(&a.test, &task.id).project_id, kept, "{first:?}");
        }
        assert_eq!(
            of(&lost, Rule::Inbox),
            vec![RowKey::of("task", &moved.id), RowKey::of("project", gone)],
            "{first:?}"
        );
    }
}

// A rule the repair leaves to I7 (an imported appointment's reference, which
// only the Google import this fork does not have writes): the write fails
// and the round rolls back whole, the device's rows and shadow as before.
#[test]
fn a_round_the_repair_cannot_settle_rolls_back_whole() {
    let (mut server, mut a) = serve(new_app());
    let mut b = a.copy(1);
    let imported = |test: &TestApp| {
        let id = test.ids().next_id();
        sql(
            test,
            "INSERT INTO commitment_event
                    (id, title, start_at, end_at, time_zone, source, created_at, updated_at,
                     version, external_calendar_id, external_event_id)
             VALUES (?1, 'm', 0, 60000, 'UTC', 'google', 0, 0, 1, 'calendar', 'event')",
            &[id.as_str()],
        );
    };
    imported(&a.test);
    imported(&b.test);
    push(&mut a, &mut server);
    let (rows_before, shadow_before) = (b.rows(), b.shadow.clone());
    let failed = round(&mut b, &server).unwrap_err();
    assert!(
        matches!(failed, Failed::App(AppError::Store(StoreError::Sqlite(_)))),
        "{failed:?}"
    );
    assert!(b.rows() == rows_before);
    assert!(b.shadow == shadow_before);
    // The indexes the round suspended are back: the rollback undid the drop.
    let indexes: Vec<String> = b.test.app.store().read(index_names).unwrap();
    for place in repair::PLACES {
        assert!(
            indexes.iter().any(|name| name == place.index),
            "{}",
            place.index
        );
    }
}

// Not a rule across rows, so out of the repair's reach: a field-by-field
// merge can give one row two columns its own CHECK refuses together. Here
// this device completed a session (`state`, `ended_at`) the server paused:
// `state` changed on both sides and keeps the server's `paused`, `ended_at`
// changed here only and keeps this device's time, and a paused session has
// no end. The write fails and the round rolls back whole (I7), at every try:
// columns tied by a CHECK have to merge as one value before the round
// writes (PHASE5-PLAN §2.2's policies, the registry's to name).
#[test]
fn a_merge_that_breaks_a_rows_own_check_fails_the_round_whole() {
    let base = new_app();
    let task = seed_task(&base, Seed::default());
    let session = start_session(&base, &task, "base");
    let (mut server, mut a) = serve(base);
    let mut b = a.copy(1);
    let act = |test: &TestApp, complete: bool| {
        test.clock.advance_ms(10 * 60_000);
        run(test, |unit| {
            let at = unit.clock.now().to_rfc3339();
            if complete {
                crate::sessions::complete(unit, &session.id, &at, session.version)
            } else {
                crate::sessions::pause(unit, &session.id, &at, session.version)
            }
        })
        .unwrap();
    };
    act(&a.test, true);
    act(&b.test, false);
    push(&mut b, &mut server);
    let (rows_before, shadow_before) = (a.rows(), a.shadow.clone());
    let failed = round(&mut a, &server).unwrap_err();
    assert!(
        matches!(failed, Failed::App(AppError::Store(StoreError::Sqlite(_)))),
        "{failed:?}"
    );
    assert!(a.rows() == rows_before);
    assert!(a.shadow == shadow_before);
}

fn index_names(connection: &Connection) -> Result<Vec<String>, StoreError> {
    let mut statement =
        connection.prepare("SELECT name FROM sqlite_schema WHERE type = 'index' ORDER BY name")?;
    let names = statement
        .query_map([], |row| row.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    Ok(names)
}

// The round suspends only the indexes of the tables it touches, and finish
// builds every one again with its own SQL.
#[test]
fn a_round_suspends_the_touched_tables_unique_indexes_and_builds_them_again() {
    let base = new_app();
    let task = seed_task(&base, Seed::default());
    let (mut server, mut a) = serve(base);
    let mut b = a.copy(1);
    let schema = |device: &Device| -> Vec<(String, String)> {
        device
            .test
            .app
            .store()
            .read(|connection| {
                let mut statement = connection.prepare(
                    "SELECT name, sql FROM sqlite_schema WHERE type = 'index' AND sql IS NOT NULL
                      ORDER BY name",
                )?;
                let found = statement
                    .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect::<Result<Vec<(String, String)>, _>>()?;
                Ok::<_, StoreError>(found)
            })
            .unwrap()
    };
    let before = schema(&b);
    run(&a.test, |unit| {
        crate::tasks::update(
            unit,
            &task.id,
            &TaskPatch {
                title: Some("바뀐 제목".into()),
                ..TaskPatch::default()
            },
            task.version,
        )
    })
    .unwrap();
    push(&mut a, &mut server);
    let mut suspended = Vec::new();
    round_with(&mut b, &server, |connection, _| {
        let now = index_names(connection).unwrap();
        suspended = repair::PLACES
            .iter()
            .filter(|place| !now.iter().any(|name| name == place.index))
            .map(|place| place.index)
            .collect();
    })
    .unwrap();
    assert_eq!(suspended, ["task_goal_position_unique"]);
    assert_eq!(schema(&b), before);
}

// The round's keys come from another layer: a key that names no row of the
// planner (another shape, not an id) is skipped, not an error.
#[test]
fn keys_that_name_no_planner_row_are_skipped() {
    let test = new_app();
    let pulled = std::collections::BTreeSet::from([RowKey::new("task", vec!["x".into()])]);
    let pending = std::collections::BTreeSet::from([
        RowKey::new("task", vec!["not-an-id".into()]),
        RowKey::new("plan_version", vec!["a".into(), "b".into()]),
        RowKey::new("settings", vec!["theme".into()]),
    ]);
    let repairs = run(&test, |unit: &Unit<'_>| {
        let prepared = super::prepare(
            unit,
            super::Round {
                pulled: &pulled,
                pending: &pending,
                server_offset_ms: 0,
            },
        )?;
        prepared.finish(unit)
    })
    .unwrap();
    assert_eq!(repairs, Repairs::default());
}

/// A small deterministic generator (SplitMix64).
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: u64) -> i64 {
        i64::try_from(self.next() % bound).unwrap()
    }
}

const SLOT_MS: i64 = 15 * 60_000;

/// One random change of a device's blocks, in its own transaction; a change
/// that would make two blocks in force share time is rolled back, as the
/// use-cases refuse it.
fn random_change(test: &TestApp, plans: &[(Id, Id)], random: &mut Random) {
    let pick = usize::try_from(random.below(plans.len() as u64)).unwrap();
    let (plan_id, task_id) = plans[pick].clone();
    let choice = random.below(10);
    let start_slot = random.below(16 * 4) - 8;
    let slots = 1 + random.below(8);
    let done = random.below(5) == 0;
    let pick_block = random.next();
    let _ = run(test, |unit| -> Result<(), AppError> {
        let now = unit.clock.now();
        let at = |slot: i64| {
            Instant::from_epoch_ms(now.epoch_ms() / SLOT_MS * SLOT_MS + slot * SLOT_MS).unwrap()
        };
        let connection = unit.connection;
        let plan = plan_rows::get(connection, &plan_id)?.unwrap();
        let mut version_id = plan.current_version_id.clone().unwrap();
        let in_force = block_rows::in_force_of_plan(connection, &plan_id)?;
        match choice {
            // Finish or supersede a block of the plan that is not done.
            0..=2 => {
                let open: Vec<&ScheduleBlock> = in_force
                    .iter()
                    .filter(|block| block.status != BlockStatus::Done)
                    .collect();
                if open.is_empty() {
                    return Ok(());
                }
                let block = open[usize::try_from(pick_block % open.len() as u64).unwrap()];
                let status = if choice == 0 {
                    BlockStatus::Superseded
                } else {
                    BlockStatus::Done
                };
                block_rows::update(
                    connection,
                    &ScheduleBlock {
                        status,
                        version: block.version.next(),
                        updated_at: now,
                        ..block.clone()
                    },
                )?;
                return Ok(());
            }
            // An approval: a new version replaces the plan's blocks ahead.
            3..=4 => {
                block_rows::supersede_future_of_plan(connection, &plan_id, now, &[])?;
                let version = ohmydate_domain::PlanVersion {
                    id: unit.ids.next_id(),
                    plan_id: plan_id.clone(),
                    seq: plan_rows::next_seq(connection, &plan_id)?,
                    candidate_id: None,
                    reason: Some("approved".into()),
                    created_by: ohmydate_domain::PlanVersionAuthor::User,
                    availability_version: Version::INITIAL,
                    version: Version::INITIAL,
                    created_at: now,
                    updated_at: now,
                };
                plan_rows::insert_version(connection, &version)?;
                plan_rows::update(
                    connection,
                    &Plan {
                        current_version_id: Some(version.id.clone()),
                        version: plan.version.next(),
                        updated_at: now,
                        ..plan
                    },
                )?;
                version_id = version.id;
            }
            _ => {}
        }
        let block = ScheduleBlock {
            id: unit.ids.next_id(),
            plan_version_id: version_id,
            task_id: task_id.clone(),
            start_at: at(start_slot),
            end_at: at(start_slot + slots),
            locked: false,
            status: if done {
                BlockStatus::Done
            } else {
                BlockStatus::Planned
            },
            version: Version::INITIAL,
            created_at: now,
            updated_at: now,
        };
        block_rows::insert(connection, &block)?;
        if ohmydate_store::invariants::overlap_among(connection, std::slice::from_ref(&block.id))?
            .is_some()
        {
            return Err(AppError::Store(StoreError::Corrupt {
                table: "schedule_block",
                column: "overlap",
            }));
        }
        Ok(())
    });
}

// PHASE5-PLAN R3: random approvals, finished and superseded blocks and new
// blocks on two devices, merged in a random order, always leave a file that
// keeps the rules, the same on both devices, by the same repair.
#[test]
fn random_blocks_of_two_devices_always_merge_into_one_file_that_keeps_the_rules() {
    let runs: u64 = std::env::var("SYNC_REPAIR_RUNS")
        .ok()
        .and_then(|runs| runs.parse().ok())
        .unwrap_or(64);
    let mut reached: std::collections::BTreeMap<Rule, usize> = std::collections::BTreeMap::new();
    for run_index in 0..runs {
        let mut random = Random(run_index);
        let base = crate::today::tests::app_at(crate::today::tests::NOW);
        let plans: Vec<(Id, Id)> = (0..2)
            .map(|index| {
                let task = crate::today::tests::task(&base, &format!("할 일 {index}"), None);
                let (plan, _) = crate::today::tests::seed_plan(
                    &base,
                    "UTC",
                    PlanScope::Tasks(vec![task.id.clone()]),
                    &[],
                );
                (plan.id, task.id)
            })
            .collect();
        let (mut server, mut a) = serve(base);
        let mut b = a.copy(1);
        for _ in 0..4 {
            for device in [&a, &b] {
                for _ in 0..=random.below(4) {
                    random_change(&device.test, &plans, &mut random);
                }
            }
            let first = if random.below(2) == 0 {
                First::A
            } else {
                First::B
            };
            let lost = settle(&mut a, &mut b, &mut server, first);
            for repaired in lost.changed {
                *reached.entry(repaired.rule).or_insert(0) += 1;
            }
            for device in [&a, &b] {
                device.test.clock.advance_ms(random.below(4) * SLOT_MS);
            }
        }
    }
    // The default seeds reach the repairs this test is for.
    if std::env::var("SYNC_REPAIR_RUNS").is_err() {
        for rule in [Rule::LostApproval, Rule::FinishedBlock, Rule::BlockOverlap] {
            assert!(
                reached.contains_key(&rule),
                "{rule:?} not reached: {reached:?}"
            );
        }
    }
}
