//! Tests of the term overview (task A19).

use ohmydate_domain::{
    AvailabilityException, AvailabilityKind, AvailabilityPrefs, AvailabilityPut, AvailabilityRule,
    ExceptionKind, LocalTime, PlanScope, ScheduleBlock, Task, TaskCreate,
};
use ohmydate_store::StoreError;

use super::*;
use crate::commitments::{self, CommitmentCreate};
use crate::plans::tests::{
    Seed, delete_quietly, paths, put_estimate, read, run, seed_task, store_commitment,
};
use crate::semester::{self, TermCreate, TimetableRowInput};
use crate::testing::TestApp;
use crate::today::tests::{app_at, seed_plan, set_clock, set_status};

/// Wednesday 2026-11-18, 12:00 in Seoul.
const NOW: &str = "2026-11-18T03:00:00Z";

fn time(text: &str) -> LocalTime {
    LocalTime::parse(text).unwrap()
}

fn date(text: &str) -> CalendarDate {
    CalendarDate::parse(text).unwrap()
}

fn rule(weekday: u8, start: &str, end: &str) -> AvailabilityRule {
    AvailabilityRule {
        weekday,
        start: time(start),
        end: time(end),
        kind: AvailabilityKind::Work,
    }
}

fn every(weekdays: std::ops::RangeInclusive<u8>, start: &str, end: &str) -> Vec<AvailabilityRule> {
    weekdays.map(|weekday| rule(weekday, start, end)).collect()
}

/// Replaces the hours: `rules` and `exceptions` in `time_zone`, a daily
/// focus limit, a risk level.
fn hours(
    test: &TestApp,
    time_zone: &str,
    rules: Vec<AvailabilityRule>,
    exceptions: Vec<AvailabilityException>,
    max_daily_focus_min: u32,
    risk_level: RiskLevel,
) {
    let current = read(test, availability::version);
    let put = AvailabilityPut {
        time_zone: time_zone.into(),
        rules,
        exceptions,
        prefs: AvailabilityPrefs {
            max_daily_focus_min,
            risk_level,
            ..AvailabilityPrefs::default()
        },
    };
    run(test, |unit| availability::put(unit, &put, current)).unwrap();
}

fn move_owner_to(test: &TestApp, time_zone: &str) {
    let current = read(test, settings::owner);
    run(test, |unit| {
        settings::update(
            unit,
            &settings::SettingsPatch {
                time_zone: Some(time_zone.into()),
                ..settings::SettingsPatch::default()
            },
            current.version,
        )
    })
    .unwrap();
}

fn overview(test: &TestApp, from: &str, count: u32) -> Overview {
    read(test, |unit| weeks(unit, from, count))
}

fn refused(test: &TestApp, from: &str, count: u32) -> (Vec<String>, String) {
    let error = test.app.read(|unit| weeks(unit, from, count)).unwrap_err();
    let message = match &error {
        AppError::Domain(DomainError::ValidationFailed(issues)) => issues[0].message.clone(),
        other => panic!("expected a refusal, got {other:?}"),
    };
    (paths(&error), message)
}

/// The minutes of a week: open, available, planned, done, remaining.
fn minutes_of(week: &OverviewWeek) -> [i64; 5] {
    [
        week.open_min,
        week.available_min,
        week.planned_min,
        week.done_min,
        week.remaining_min,
    ]
}

fn assert_load(week: &OverviewWeek, work: f64, available: f64, level: LoadLevel) {
    let load = week.load.expect("a week with time has a load");
    assert!(
        (load - work / available).abs() < 1e-12,
        "{load} is not {work}/{available}"
    );
    assert_eq!(week.level, level);
}

fn estimated(test: &TestApp, title: &str, due_at: Option<&str>, p50: u32, p90: u32) -> Task {
    seed_task(
        test,
        Seed {
            title,
            due_at,
            estimate: Some((p50, p90)),
            ..Seed::default()
        },
    )
}

fn unestimated(test: &TestApp, title: &str, due_at: Option<&str>) -> Task {
    seed_task(
        test,
        Seed {
            title,
            due_at,
            estimate: None,
            ..Seed::default()
        },
    )
}

/// An open task due all day on `day` (the owner's zone), with an estimate.
fn due_all_day(test: &TestApp, title: &str, day: &str, p50: u32, p90: u32) -> Task {
    run(test, |unit| {
        let task = crate::tasks::create(
            unit,
            &TaskCreate {
                title: title.into(),
                due_date: Some(day.into()),
                ..TaskCreate::default()
            },
        )?;
        put_estimate(unit, &task.id, p50, p90)?;
        Ok(task)
    })
    .unwrap()
}

fn exam(test: &TestApp, start: &str, end: &str) -> Commitment {
    run(test, |unit| {
        commitments::create(
            unit,
            &CommitmentCreate {
                title: "자료구조 중간고사".into(),
                start_at: start.into(),
                end_at: end.into(),
                time_zone: "Asia/Seoul".into(),
                rrule: None,
                source: None,
                kind: Some(CommitmentKind::Exam),
                term_id: None,
                course_key: None,
                location: None,
            },
        )
    })
    .unwrap()
}

/// A plan in force of its own holding `blocks` (task, start, end).
fn plan_of(test: &TestApp, blocks: &[(&Task, &str, &str)]) -> Vec<ScheduleBlock> {
    let mut scope: Vec<Id> = Vec::new();
    for (task, _, _) in blocks {
        if !scope.contains(&task.id) {
            scope.push(task.id.clone());
        }
    }
    let rows: Vec<(&Id, &str, &str)> = blocks
        .iter()
        .map(|(task, start, end)| (&task.id, *start, *end))
        .collect();
    seed_plan(test, "Asia/Seoul", PlanScope::Tasks(scope), &rows).1
}

fn mark_done_quietly(test: &TestApp, task: &Task) {
    run(test, |unit| {
        unit.connection
            .execute(
                "UPDATE task SET status = 'done', version = version + 1 WHERE id = ?1",
                [task.id.as_str()],
            )
            .map_err(StoreError::from)?;
        Ok(())
    })
    .unwrap();
}

/// The fixture counted by hand in [`a_hand_counted_term_reads_week_by_week`].
fn seoul_term(test: &TestApp, risk_level: RiskLevel) {
    // Weekdays 09:00–17:00 (480 minutes), at most 300 minutes of focus a
    // day; Friday 27 November off, Saturday 28 November 10:00–12:00 extra.
    hours(
        test,
        "Asia/Seoul",
        every(1..=5, "09:00", "17:00"),
        vec![
            AvailabilityException {
                date: date("2026-11-27"),
                kind: ExceptionKind::Off,
                start: None,
                end: None,
            },
            AvailabilityException {
                date: date("2026-11-28"),
                kind: ExceptionKind::Extra,
                start: Some(time("10:00")),
                end: Some(time("12:00")),
            },
        ],
        300,
        risk_level,
    );
}

#[test]
fn a_hand_counted_term_reads_week_by_week() {
    let test = app_at(NOW);
    seoul_term(&test, RiskLevel::P50);
    // A class Monday and Wednesday 10:00–11:30 (90 minutes) all term.
    let term = run(&test, |unit| {
        semester::create_term(
            unit,
            &TermCreate {
                title: "2026년 2학기".into(),
                start_date: "2026-09-01".into(),
                end_date: "2026-12-18".into(),
            },
        )
    })
    .unwrap();
    run(&test, |unit| {
        semester::put_timetable(
            unit,
            &term.id,
            &[TimetableRowInput {
                id: None,
                version: None,
                title: "자료구조".into(),
                weekdays: vec![1, 3],
                start: "10:00".into(),
                end: "11:30".into(),
                location: None,
                course_key: None,
            }],
            term.version,
        )
    })
    .unwrap();
    // An exam Thursday 26 November 14:00–16:00 (120 minutes).
    exam(&test, "2026-11-26T05:00:00Z", "2026-11-26T07:00:00Z");

    // Due Friday 20 November 18:00, 400 minutes.
    let a = estimated(&test, "보고서", Some("2026-11-20T09:00:00Z"), 400, 600);
    // Due Monday 16 November 09:00: overdue, so this week's.
    estimated(&test, "밀린 과제", Some("2026-11-16T00:00:00Z"), 90, 120);
    // Due all day Sunday 29 November: the second week's last moment.
    let c = due_all_day(&test, "발표 준비", "2026-11-29", 1200, 1500);
    // No estimate: counted, not timed.
    unestimated(&test, "퀴즈", Some("2026-11-25T09:00:00Z"));
    // Due Friday 4 December 18:00.
    let e = estimated(
        &test,
        "기말 프로젝트",
        Some("2026-12-04T09:00:00Z"),
        1600,
        2000,
    );
    // No due: in no week.
    estimated(&test, "책 읽기", None, 50, 80);
    unestimated(&test, "언젠가", None);
    // Done: owes nothing.
    seed_task(
        &test,
        Seed {
            title: "끝낸 일",
            due_at: Some("2026-12-02T09:00:00Z"),
            done: true,
            ..Seed::default()
        },
    );

    let first = plan_of(
        &test,
        &[
            // Wednesday 09:00–10:00, finished.
            (&a, "2026-11-18T00:00:00Z", "2026-11-18T01:00:00Z"),
            // Wednesday 11:30–13:00, under way at 12:00.
            (&a, "2026-11-18T02:30:00Z", "2026-11-18T04:00:00Z"),
            // Thursday 09:00–11:00.
            (&a, "2026-11-19T00:00:00Z", "2026-11-19T02:00:00Z"),
        ],
    );
    set_status(&test, &first[0], BlockStatus::Done);
    // A second plan in force (DECISIONS D33).
    let second = plan_of(
        &test,
        &[
            // Tuesday 24 November 13:00–15:00.
            (&c, "2026-11-24T04:00:00Z", "2026-11-24T06:00:00Z"),
            // Monday 30 November 13:00–14:00, finished ahead (D35).
            (&e, "2026-11-30T04:00:00Z", "2026-11-30T05:00:00Z"),
        ],
    );
    set_status(&test, &second[1], BlockStatus::Done);
    set_clock(&test, NOW);

    let read = overview(&test, "2026-11-18", 3);
    assert_eq!(read.time_zone, "Asia/Seoul");
    assert_eq!(read.risk_level, RiskLevel::P50);
    assert_eq!(
        read.weeks
            .iter()
            .map(|week| (week.start, week.end, week.phase))
            .collect::<Vec<_>>(),
        [
            (date("2026-11-16"), date("2026-11-22"), WeekPhase::Current),
            (date("2026-11-23"), date("2026-11-29"), WeekPhase::Ahead),
            (date("2026-11-30"), date("2026-12-06"), WeekPhase::Ahead),
        ]
    );

    // This week, from Wednesday 12:00. Open: Wednesday 12:00–17:00 (300),
    // Thursday and Friday (480 each) = 1,260. Available: Wednesday had 60
    // finished and 30 planned minutes before noon, so 300 − 90 = 210 of
    // its 300; Thursday and Friday 300 each = 810. Planned: the rest of the
    // block under way (60) and Thursday's (120) = 180. Remaining: the
    // report 400 − 270 its blocks hold (60 + 90 + 120) = 130, and the
    // overdue task 90 = 220. Load (180 + 220) ÷ 810.
    let this = &read.weeks[0];
    assert_eq!(minutes_of(this), [1260, 810, 180, 60, 220]);
    assert_load(this, 400.0, 810.0, LoadLevel::Clear);
    assert_eq!((this.unestimated_count, this.exam_count), (0, 0));

    // Next week. Open: Monday and Wednesday 480 − 90 of class = 390,
    // Tuesday 480, Thursday 480 − 120 of exam = 360, Friday off, Saturday's
    // extra 120 = 1,740. Available: 300 a day, Saturday 120 = 1,320.
    // Planned: Tuesday's 120. Remaining: 1,200 − 120 = 1,080. Load
    // 1,200 ÷ 1,320, tight.
    let next = &read.weeks[1];
    assert_eq!(minutes_of(next), [1740, 1320, 120, 0, 1080]);
    assert_load(next, 1200.0, 1320.0, LoadLevel::Tight);
    assert_eq!((next.unestimated_count, next.exam_count), (1, 1));

    // The week after. Open: Monday 480 − 90 of class − 60 finished = 330,
    // Tuesday 480, Wednesday 390, Thursday and Friday 480 = 2,160.
    // Available: Monday 300 − 60 of focus it had = 240, then 300 a day =
    // 1,440. Remaining: 1,600 − 60 finished = 1,540. Load 1,540 ÷ 1,440,
    // overloaded.
    let after = &read.weeks[2];
    assert_eq!(minutes_of(after), [2160, 1440, 0, 60, 1540]);
    assert_load(after, 1540.0, 1440.0, LoadLevel::Overloaded);
    assert_eq!((after.unestimated_count, after.exam_count), (0, 0));

    assert_eq!((read.undated_count, read.undated_min), (1, 50));

    // At P90 the same blocks hold the same minutes of larger estimates.
    seoul_term(&test, RiskLevel::P90);
    set_clock(&test, NOW);
    let pessimistic = overview(&test, "2026-11-18", 3);
    assert_eq!(pessimistic.risk_level, RiskLevel::P90);
    assert_eq!(
        pessimistic
            .weeks
            .iter()
            .map(|week| week.remaining_min)
            .collect::<Vec<_>>(),
        [600 - 270 + 120, 1500 - 120, 2000 - 60]
    );
    assert_eq!(
        (pessimistic.undated_count, pessimistic.undated_min),
        (1, 80)
    );
    assert_eq!(pessimistic.weeks[0].available_min, 810);
}

#[test]
fn the_current_week_counts_from_now_and_a_past_week_owes_nothing() {
    let test = app_at(NOW);
    hours(
        &test,
        "Asia/Seoul",
        every(1..=7, "09:00", "17:00"),
        Vec::new(),
        1440,
        RiskLevel::P50,
    );
    // Due Friday 13 November 18:00 and finished then: nothing left.
    let finished = estimated(&test, "지난 일", Some("2026-11-13T09:00:00Z"), 60, 60);
    let blocks = plan_of(
        &test,
        &[(&finished, "2026-11-13T00:00:00Z", "2026-11-13T01:00:00Z")],
    );
    set_status(&test, &blocks[0], BlockStatus::Done);
    // Overdue since Tuesday 10 November: this week owes it.
    estimated(&test, "밀린 일", Some("2026-11-10T09:00:00Z"), 30, 30);
    set_clock(&test, NOW);

    let read = overview(&test, "2026-11-09", 2);
    let past = &read.weeks[0];
    assert_eq!(past.phase, WeekPhase::Past);
    assert_eq!(minutes_of(past), [0, 0, 0, 60, 0]);
    assert_eq!((past.load, past.level), (None, LoadLevel::Clear));
    // From Wednesday 12:00: 300, then four whole days of 480.
    let this = &read.weeks[1];
    assert_eq!(this.phase, WeekPhase::Current);
    assert_eq!(minutes_of(this), [2220, 2220, 0, 0, 30]);
    assert_load(this, 30.0, 2220.0, LoadLevel::Clear);

    // Before the day's hours the whole of Wednesday counts.
    set_clock(&test, "2026-11-17T23:00:00Z");
    assert_eq!(overview(&test, "2026-11-18", 1).weeks[0].open_min, 2400);
    // Two minutes before they end, none of it: free time is on the
    // scheduler's five-minute grid.
    set_clock(&test, "2026-11-18T07:58:00Z");
    assert_eq!(overview(&test, "2026-11-18", 1).weeks[0].open_min, 1920);

    // Without this week in the range, an overdue task shows nowhere.
    let ahead = overview(&test, "2026-11-23", 1);
    assert_eq!(ahead.weeks[0].phase, WeekPhase::Ahead);
    assert_eq!(minutes_of(&ahead.weeks[0]), [3360, 3360, 0, 0, 0]);
}

#[test]
fn weeks_with_a_clock_change_count_their_real_minutes() {
    let test = app_at("2026-02-01T00:00:00Z");
    move_owner_to(&test, "America/New_York");
    // Sundays 00:00–04:00 in New York.
    hours(
        &test,
        "America/New_York",
        vec![rule(7, "00:00", "04:00")],
        Vec::new(),
        1440,
        RiskLevel::P50,
    );
    // Due at the last moment of the week of 26 October: Monday 2 November
    // 00:00 EST.
    let at_the_end = estimated(&test, "끝에", Some("2026-11-02T05:00:00Z"), 180, 180);
    // Due all day Sunday 1 November: the same moment.
    due_all_day(&test, "일요일", "2026-11-01", 30, 30);
    // Due five minutes into the next week, and at the first moment of this
    // one (which is the end of the week before): neither is this week's.
    estimated(&test, "다음 주", Some("2026-11-02T05:05:00Z"), 45, 45);
    estimated(&test, "지난 주", Some("2026-10-26T04:00:00Z"), 15, 15);
    // 01:00–02:00 on Sunday 1 November, once in EDT and once in EST.
    plan_of(
        &test,
        &[
            (&at_the_end, "2026-11-01T05:00:00Z", "2026-11-01T06:00:00Z"),
            (&at_the_end, "2026-11-01T06:00:00Z", "2026-11-01T07:00:00Z"),
        ],
    );
    set_clock(&test, "2026-02-01T00:00:00Z");

    let autumn = overview(&test, "2026-10-28", 1);
    assert_eq!(autumn.time_zone, "America/New_York");
    let week = &autumn.weeks[0];
    assert_eq!(
        (week.start, week.end),
        (date("2026-10-26"), date("2026-11-01"))
    );
    // Sunday 00:00 EDT to 04:00 EST is five hours.
    assert_eq!(minutes_of(week), [300, 300, 120, 0, 60 + 30]);
    assert_load(week, 210.0, 300.0, LoadLevel::Clear);

    // Sunday 8 March 00:00 EST to 04:00 EDT is three.
    let spring = overview(&test, "2026-03-08", 1);
    assert_eq!(
        (spring.weeks[0].start, spring.weeks[0].end),
        (date("2026-03-02"), date("2026-03-08"))
    );
    assert_eq!(minutes_of(&spring.weeks[0]), [180, 180, 0, 0, 0]);
}

#[test]
fn every_plan_counts_and_finished_blocks_are_history() {
    let test = app_at(NOW);
    hours(
        &test,
        "Asia/Seoul",
        every(1..=7, "09:00", "17:00"),
        Vec::new(),
        1440,
        RiskLevel::P50,
    );
    let sunday = Some("2026-11-22T09:00:00Z");
    let two_plans = estimated(&test, "두 계획", sunday, 240, 240);
    let ahead = estimated(&test, "미리 끝냄", sunday, 120, 120);
    let closed = estimated(&test, "닫힌 일", sunday, 60, 60);
    let skipped = estimated(&test, "건너뜀", sunday, 60, 60);
    let gone = estimated(&test, "지운 일", sunday, 60, 60);
    // Thursday 09:00–10:00 in one plan, Friday 09:00–10:00 in another.
    plan_of(
        &test,
        &[(&two_plans, "2026-11-19T00:00:00Z", "2026-11-19T01:00:00Z")],
    );
    plan_of(
        &test,
        &[(&two_plans, "2026-11-20T00:00:00Z", "2026-11-20T01:00:00Z")],
    );
    let blocks = plan_of(
        &test,
        &[
            // Saturday 09:00–11:00, finished ahead.
            (&ahead, "2026-11-21T00:00:00Z", "2026-11-21T02:00:00Z"),
            // Saturday 13:00–14:00, of a task done since.
            (&closed, "2026-11-21T04:00:00Z", "2026-11-21T05:00:00Z"),
            // Sunday 09:00–10:00, skipped.
            (&skipped, "2026-11-22T00:00:00Z", "2026-11-22T01:00:00Z"),
            // Sunday 13:00–14:00, of a task deleted since.
            (&gone, "2026-11-22T04:00:00Z", "2026-11-22T05:00:00Z"),
        ],
    );
    set_status(&test, &blocks[0], BlockStatus::Done);
    set_status(&test, &blocks[2], BlockStatus::Skipped);
    mark_done_quietly(&test, &closed);
    delete_quietly(&test, &gone);
    set_clock(&test, NOW);

    let week = &overview(&test, "2026-11-18", 1).weeks[0];
    // Open: Wednesday from noon 300, Thursday, Friday and Sunday 480,
    // Saturday 480 − the 120 finished ahead = 2,100. Planned: the two
    // plans' 60 each; the blocks of the closed, skipped and deleted tasks
    // hold nothing. Done: 120. Remaining: 240 − 120, the finished task 0,
    // the skipped one all 60.
    assert_eq!(minutes_of(week), [2100, 2100, 120, 120, 120 + 60]);
    assert_load(week, 300.0, 2100.0, LoadLevel::Clear);
}

#[test]
fn the_daily_focus_limit_bounds_the_time_a_week_has() {
    // Monday 23 November 00:00 in Seoul.
    let test = app_at("2026-11-22T15:00:00Z");
    // 08:00–18:00 every day and the default limit of 240 minutes.
    hours(
        &test,
        "Asia/Seoul",
        every(1..=7, "08:00", "18:00"),
        Vec::new(),
        AvailabilityPrefs::default().max_daily_focus_min,
        RiskLevel::P50,
    );
    estimated(&test, "과제", Some("2026-11-27T09:00:00Z"), 1500, 1500);
    set_clock(&test, "2026-11-22T15:00:00Z");
    let week = &overview(&test, "2026-11-23", 1).weeks[0];
    assert_eq!(minutes_of(week), [7 * 600, 7 * 240, 0, 0, 1500]);
    // Over the 1,680 minutes the limit leaves, well under the 4,200 open.
    assert_load(week, 1500.0, 1680.0, LoadLevel::Tight);
}

#[test]
fn without_time_any_work_is_an_overload() {
    let test = app_at(NOW);
    // No hours were ever set: no week has time.
    estimated(&test, "과제", Some("2026-11-20T09:00:00Z"), 60, 60);
    unestimated(&test, "모름", Some("2026-11-27T09:00:00Z"));
    set_clock(&test, NOW);
    let read = overview(&test, "2026-11-18", 2);
    let [this, next] = &read.weeks[..] else {
        panic!("two weeks");
    };
    assert_eq!(minutes_of(this), [0, 0, 0, 0, 60]);
    assert_eq!((this.load, this.level), (None, LoadLevel::Overloaded));
    // A task without an estimate is no work to overload with.
    assert_eq!(minutes_of(next), [0, 0, 0, 0, 0]);
    assert_eq!((next.load, next.level), (None, LoadLevel::Clear));
    assert_eq!(next.unestimated_count, 1);
}

#[test]
fn levels_turn_at_eighty_five_percent_and_above_a_full_week() {
    assert_eq!(load_of(0, 100), (Some(0.0), LoadLevel::Clear));
    assert_eq!(load_of(84, 100).1, LoadLevel::Clear);
    assert_eq!(load_of(85, 100), (Some(0.85), LoadLevel::Tight));
    assert_eq!(load_of(100, 100), (Some(1.0), LoadLevel::Tight));
    assert_eq!(load_of(101, 100).1, LoadLevel::Overloaded);
    assert_eq!(load_of(1, 0), (None, LoadLevel::Overloaded));
    assert_eq!(load_of(0, 0), (None, LoadLevel::Clear));
    assert_eq!(
        [LoadLevel::Clear, LoadLevel::Tight, LoadLevel::Overloaded].map(LoadLevel::as_str),
        ["clear", "tight", "overloaded"]
    );
    assert_eq!(
        [WeekPhase::Past, WeekPhase::Current, WeekPhase::Ahead].map(WeekPhase::as_str),
        ["past", "current", "ahead"]
    );
}

#[test]
fn the_range_and_its_first_day_are_checked() {
    let test = app_at(NOW);
    let invalid = (vec!["/from".to_owned()], "invalid date".to_owned());
    for from in ["2026-02-30", "18 November", ""] {
        assert_eq!(refused(&test, from, 4), invalid, "{from}");
    }
    let count = (
        vec!["/weeks".to_owned()],
        "weeks must be 1 to 26".to_owned(),
    );
    assert_eq!(refused(&test, "2026-11-18", 0), count);
    assert_eq!(refused(&test, "2026-11-18", 27), count);
    // The date is read before the count.
    assert_eq!(refused(&test, "nope", 0), invalid);
    let outside = (
        vec!["/from".to_owned()],
        "from is outside the supported range".to_owned(),
    );
    // Thursday 1 January 1970 starts its week on 29 December 1969.
    assert_eq!(refused(&test, "1970-01-01", 1), outside);
    assert_eq!(refused(&test, "9999-12-20", 2), outside);

    // Any day names its week; 26 weeks is the longest range.
    let read = overview(&test, "2026-11-22", MAX_OVERVIEW_WEEKS);
    assert_eq!(read.weeks.len(), 26);
    assert_eq!(read.weeks[0].start, date("2026-11-16"));
    assert_eq!(read.weeks[25].end, date("2027-05-16"));
    assert_eq!(
        overview(&test, "1970-01-05", 1).weeks[0].start,
        date("1970-01-05")
    );
}

#[test]
fn many_appointments_still_read_but_a_rule_that_does_not_expand_is_refused() {
    let test = app_at(NOW);
    hours(
        &test,
        "Asia/Seoul",
        every(1..=7, "09:00", "17:00"),
        Vec::new(),
        1440,
        RiskLevel::P50,
    );
    // Twelve daily ten-minute appointments, 09:00–11:00 in Seoul together:
    // over 26 weeks 2,184 occurrences, more than one plan accepts (2,000),
    // but the overview only counts the time they take.
    for index in 0..12 {
        let start = Instant::parse_rfc3339("2026-11-01T00:00:00Z")
            .unwrap()
            .epoch_ms()
            + index * 10 * 60_000;
        store_commitment(
            &test,
            &Instant::from_epoch_ms(start).unwrap().to_rfc3339(),
            &Instant::from_epoch_ms(start + 10 * 60_000)
                .unwrap()
                .to_rfc3339(),
            Some("FREQ=DAILY"),
        );
    }
    set_clock(&test, NOW);
    let read = overview(&test, "2026-11-23", MAX_OVERVIEW_WEEKS);
    assert!(
        read.weeks
            .iter()
            .all(|week| week.open_min == 7 * (480 - 120))
    );

    store_commitment(
        &test,
        "2026-11-01T00:00:00Z",
        "2026-11-01T01:00:00Z",
        Some("FREQ=SECONDLY"),
    );
    set_clock(&test, NOW);
    let error = test
        .app
        .read(|unit| weeks(unit, "2026-11-23", 1))
        .unwrap_err();
    assert_eq!(paths(&error), ["/commitments"]);
}

#[test]
fn twenty_six_weeks_of_a_hundred_tasks_read_at_once() {
    // PHASE4-PLAN R5: the whole term in one read transaction.
    let test = app_at(NOW);
    hours(
        &test,
        "Asia/Seoul",
        every(1..=5, "09:00", "18:00"),
        Vec::new(),
        360,
        RiskLevel::P50,
    );
    let term = run(&test, |unit| {
        semester::create_term(
            unit,
            &TermCreate {
                title: "학기".into(),
                start_date: "2026-11-16".into(),
                end_date: "2027-05-16".into(),
            },
        )
    })
    .unwrap();
    let rows: Vec<TimetableRowInput> = (1..=5_u8)
        .map(|weekday| TimetableRowInput {
            id: None,
            version: None,
            title: format!("과목 {weekday}"),
            weekdays: vec![weekday],
            start: "10:00".into(),
            end: "11:30".into(),
            location: None,
            course_key: None,
        })
        .collect();
    run(&test, |unit| {
        semester::put_timetable(unit, &term.id, &rows, term.version)
    })
    .unwrap();
    let mut tasks = Vec::new();
    for index in 0..100_i64 {
        // One due every 1.75 days from Thursday 19 November 18:00 on.
        let due = Instant::from_epoch_ms(
            Instant::parse_rfc3339("2026-11-19T09:00:00Z")
                .unwrap()
                .epoch_ms()
                + index * 42 * 3_600_000,
        )
        .unwrap()
        .to_rfc3339();
        let p50 = 120 + 5 * u32::try_from(index % 24).unwrap();
        tasks.push(estimated(&test, "과제", Some(due.as_str()), p50, p50 * 2));
    }
    // Two blocks a weekday for the first 80 tasks, in two plans.
    let mut first = Vec::new();
    let mut second = Vec::new();
    for (index, task) in tasks.iter().take(80).enumerate() {
        let day = Instant::parse_rfc3339("2026-11-19T00:00:00Z")
            .unwrap()
            .epoch_ms()
            + i64::try_from(index).unwrap() * 2 * 86_400_000;
        let starts = [day + 3 * 3_600_000, day + 5 * 3_600_000];
        for (slot, start) in starts.into_iter().enumerate() {
            let block = (
                task,
                Instant::from_epoch_ms(start).unwrap().to_rfc3339(),
                Instant::from_epoch_ms(start + 3_600_000)
                    .unwrap()
                    .to_rfc3339(),
            );
            if slot == 0 {
                first.push(block)
            } else {
                second.push(block)
            }
        }
    }
    // And the history of a term before: 400 finished blocks of a done
    // task over the 200 days before.
    let earlier = seed_task(
        &test,
        Seed {
            title: "지난 학기",
            done: true,
            ..Seed::default()
        },
    );
    let mut history = Vec::new();
    for day in 1..=200_i64 {
        let start = Instant::parse_rfc3339("2026-11-16T01:00:00Z")
            .unwrap()
            .epoch_ms()
            - day * 86_400_000;
        for hour in [0, 2] {
            history.push((
                &earlier,
                Instant::from_epoch_ms(start + hour * 3_600_000)
                    .unwrap()
                    .to_rfc3339(),
                Instant::from_epoch_ms(start + (hour + 1) * 3_600_000)
                    .unwrap()
                    .to_rfc3339(),
            ));
        }
    }
    for blocks in [&first, &second, &history] {
        let rows: Vec<(&Task, &str, &str)> = blocks
            .iter()
            .map(|(task, start, end)| (*task, start.as_str(), end.as_str()))
            .collect();
        plan_of(&test, &rows);
    }
    run(&test, |unit| {
        unit.connection
            .execute(
                "UPDATE schedule_block SET status = 'done' WHERE task_id = ?1",
                [earlier.id.as_str()],
            )
            .map_err(StoreError::from)?;
        Ok(())
    })
    .unwrap();
    set_clock(&test, NOW);

    let mut fastest = std::time::Duration::MAX;
    let mut read = None;
    for _ in 0..3 {
        let started = std::time::Instant::now();
        read = Some(overview(&test, "2026-11-16", 26));
        fastest = fastest.min(started.elapsed());
    }
    let read = read.unwrap();
    eprintln!("26 weeks, 100 tasks, 160 blocks ahead, 400 behind, 5 weekly classes: {fastest:?}");

    // Every task's estimate is either held by its blocks or remaining in
    // its due week: none is lost and none is counted twice.
    let estimated_total: i64 = (0..100).map(|index| 120 + 5 * (index % 24)).sum();
    let planned: i64 = read.weeks.iter().map(|week| week.planned_min).sum();
    let remaining: i64 = read.weeks.iter().map(|week| week.remaining_min).sum();
    assert_eq!(planned, 160 * 60);
    assert_eq!(planned + remaining, estimated_total);
    assert_eq!(read.weeks.len(), 26);
    assert!(read.weeks.iter().all(|week| week.available_min <= 5 * 360));
}
