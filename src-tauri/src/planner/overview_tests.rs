//! The term overview through the command (PHASE4-PLAN B17, DECISIONS D42):
//! the term today falls in (or the 16 weeks from this one, or the term
//! named) read with the core's loads, open Cybercampus assignments, the
//! notice deadlines the calendar shows and academic calendar events counted
//! into the same weeks by the day the calendar shows them on, a term longer
//! than the core's 26 weeks read in two parts at one instant, reads with the
//! extensions off and the refusals in Korean.
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

use ohmydate_app::overview::{self, OverviewWeek};
use ohmydate_domain::{Clock, Instant, UuidV7Generator};
use ohmydate_store::system::OsRandom;
use serde_json::json;

use super::commands::{create_task, create_term, set_task_estimate};
use super::error::PlannerError;
use super::model::{
    PlannerOverviewWeek, PlannerTaskCreate, PlannerTaskEstimateInput, PlannerTerm,
    PlannerTermCreate, PlannerTermOverview, WeekCounts,
};
use super::overview::term_overview;
use super::plan_tests::{from, issue, weekdays};
use crate::archive::model::{ArticleInput, SourceDefinition};
use crate::storage::campus::{CampusSettings, NewEvent};
use crate::storage::cybercampus::{CourseInput, TaskInput};
use crate::storage::planner::{temp_planner_store, PlannerPorts, TestClock};
use crate::storage::Store;

/// An id nothing has.
const NOBODY: &str = "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55";

fn term(store: &Store, title: &str, start: &str, end: &str) -> PlannerTerm {
    create_term(
        store,
        &from::<PlannerTermCreate>(json!({ "title": title, "start_date": start, "end_date": end })),
    )
    .unwrap()
}

/// A store with `planner` and `semester` on, weekdays 09:00–18:00 in Seoul
/// and the 2026 fall term (Tuesday 1 September to Monday 21 December, 17
/// weeks from Monday 31 August); its clock reads 2026-11-13T12:00Z, Friday
/// 21:00 in Seoul, in the term's 11th week.
fn fall() -> (tempfile::TempDir, Store, PlannerTerm) {
    let (directory, store, _clock) = temp_planner_store();
    store.set_enabled("planner", true).unwrap();
    store.set_enabled("semester", true).unwrap();
    weekdays(&store);
    let fall = term(&store, "2026년 2학기", "2026-09-01", "2026-12-21");
    (directory, store, fall)
}

/// An open task due at `due_at`, with a P50 of `minutes` when given.
fn task(store: &Store, title: &str, due_at: Option<&str>, minutes: Option<i64>) {
    let made = create_task(
        store,
        &from::<PlannerTaskCreate>(json!({ "title": title, "due_at": due_at })),
    )
    .unwrap();
    if let Some(minutes) = minutes {
        set_task_estimate(
            store,
            &made.id,
            &from::<PlannerTaskEstimateInput>(json!({ "p50_minutes": minutes })),
            made.version,
        )
        .unwrap();
    }
}

fn overview_of(store: &Store, term_id: Option<&str>) -> PlannerTermOverview {
    term_overview(store, term_id).unwrap()
}

fn core_weeks(store: &Store, from_day: &str, count: u32) -> Vec<OverviewWeek> {
    store
        .planner_read(|unit| overview::weeks(unit, from_day, count))
        .unwrap()
        .weeks
}

/// A week of the answer is the core's week with the app's counts added.
fn assert_core(weeks: &[PlannerOverviewWeek], core: &[OverviewWeek]) {
    assert_eq!(weeks.len(), core.len());
    for (week, core) in weeks.iter().zip(core) {
        let counts = WeekCounts {
            assignments: week.assignment_count,
            notice_deadlines: week.notice_deadline_count,
            academic_events: week.academic_event_count,
        };
        assert_eq!(*week, PlannerOverviewWeek::new(week.number, core, counts));
    }
}

fn counts(answer: &PlannerTermOverview, of: impl Fn(&PlannerOverviewWeek) -> usize) -> Vec<usize> {
    answer.weeks.iter().map(of).collect()
}

/// `at` (0-based week indexes) as counts over 17 weeks.
fn at(entries: &[(usize, usize)]) -> Vec<usize> {
    let mut weeks = vec![0; 17];
    for (week, count) in entries {
        weeks[*week] = *count;
    }
    weeks
}

#[test]
fn the_term_today_falls_in_is_read_with_the_cores_loads() {
    let (_directory, store, fall) = fall();
    super::commands::create_commitment(
        &store,
        &from(json!({
            "title": "자료구조", "start_at": "2026-11-18T10:00:00+09:00",
            "end_at": "2026-11-18T12:00:00+09:00", "time_zone": "Asia/Seoul",
            "kind": "exam", "term_id": fall.id
        })),
    )
    .unwrap();
    task(
        &store,
        "보고서",
        Some("2026-11-20T09:00:00.000Z"),
        Some(120),
    );
    task(&store, "발표 준비", Some("2026-11-27T09:00:00.000Z"), None);
    task(&store, "독서", None, Some(60));

    let answer = overview_of(&store, None);
    assert_eq!(answer.term, Some(fall));
    assert_eq!(answer.time_zone, "Asia/Seoul");
    assert_eq!(answer.risk_level, "p50");
    assert_eq!(answer.weeks.len(), 17);
    let numbers: Vec<u32> = answer.weeks.iter().map(|week| week.number).collect();
    assert_eq!(numbers, (1..=17).collect::<Vec<u32>>());
    assert_eq!(
        (
            answer.weeks[0].start.as_str(),
            answer.weeks[16].end.as_str()
        ),
        ("2026-08-31", "2026-12-27")
    );
    let phases: Vec<&str> = answer.weeks.iter().map(|week| week.phase).collect();
    assert_eq!(phases[9..12], ["past", "current", "ahead"]);
    assert_eq!(answer.weeks[10].start, "2026-11-09");
    assert_eq!(answer.weeks[11].exam_count, 1);
    assert_eq!(answer.weeks[11].remaining_min, 120);
    assert_eq!(answer.weeks[12].unestimated_count, 1);
    assert_eq!((answer.undated_count, answer.undated_min), (1, 60));
    assert_core(&answer.weeks, &core_weeks(&store, "2026-09-01", 17));
    // Nothing of the app's is there to count.
    assert!(!answer.assignments_counted);
    assert!(!answer.all_notice_deadlines);
    assert!(!answer.academic_events_counted);
    assert!(answer.weeks.iter().all(|week| week.assignment_count
        + week.notice_deadline_count
        + week.academic_event_count
        == 0));
}

fn definition(id: &str, family: &str) -> SourceDefinition {
    SourceDefinition {
        id: id.into(),
        name: format!("공지 {id}"),
        organization: "서강대학교".into(),
        description: "공개 공지".into(),
        url: format!("https://www.sogang.ac.kr/{id}"),
        family: family.into(),
        supported: true,
        group: None,
    }
}

fn article(external_id: &str, title: &str, text: &str) -> ArticleInput {
    ArticleInput {
        external_id: external_id.into(),
        canonical_url: format!("https://www.sogang.ac.kr/ko/detail/{external_id}"),
        title: title.into(),
        author: None,
        category: None,
        published_at: "2026-11-02".into(),
        modified_at: None,
        original: format!("{{\"body\":{text:?}}}"),
        unsupported_body: false,
        body_html: format!("<p>{text}</p>"),
        body_text: text.into(),
        resources: vec![],
        etag: None,
        last_modified: None,
    }
}

/// A notice of board `one` and the last days of its deadlines.
fn notice(store: &Store, external_id: &str, title: &str, text: &str) -> (i64, Vec<String>) {
    let (id, _) = store
        .upsert_article("one", &article(external_id, title, text), false)
        .unwrap();
    let deadlines = store
        .notice_dates(id)
        .unwrap()
        .into_iter()
        .filter(|date| date.kind == "deadline")
        .map(|date| date.end_day.unwrap_or(date.day))
        .collect();
    (id, deadlines)
}

fn assignment(item: &str, due: Option<&str>, late: Option<&str>, submitted: bool) -> TaskInput {
    TaskInput {
        category: "report".into(),
        item_id: item.into(),
        label: "과제".into(),
        title: format!("과제 {item}"),
        due_at: due.map(str::to_owned),
        late_due_at: late.map(str::to_owned),
        submitted_at: submitted.then(|| "2026-11-12T10:00".to_owned()),
        ..TaskInput::default()
    }
}

/// Every week's notice deadlines as the calendar shows them on the week's
/// days, by their last day.
fn calendar_deadlines(store: &Store, answer: &PlannerTermOverview) -> Vec<usize> {
    answer
        .weeks
        .iter()
        .map(|week| {
            store
                .calendar_notice_dates(&week.start, &week.end)
                .unwrap()
                .dates
                .iter()
                .filter(|date| date.kind == "deadline")
                .filter(|date| {
                    let day = date.end_day.as_deref().unwrap_or(&date.day);
                    week.start.as_str() <= day && day <= week.end.as_str()
                })
                .count()
        })
        .collect()
}

#[test]
fn assignments_notice_deadlines_and_academic_events_count_as_the_calendar_shows_them() {
    let (_directory, store, _fall) = fall();
    store
        .catalog(&[
            definition("one", "main"),
            definition("cybercampus", "cybercampus"),
        ])
        .unwrap();

    // Cybercampus, on and subscribed. The clock is Friday 13 November 21:00
    // in Korea.
    store.set_enabled("cybercampus", true).unwrap();
    store.subscribe("cybercampus", true).unwrap();
    store
        .cybercampus_set_courses(
            2026,
            "2",
            &[CourseInput {
                key: "A1B2".into(),
                name: "자료구조".into(),
                meeting: None,
            }],
        )
        .unwrap();
    store
        .cybercampus_replace_tasks(
            "A1B2",
            &[
                // Week 12, by its day.
                assignment("open", Some("2026-11-20T23:59"), None, false),
                // A whole Sunday: week 12.
                assignment("sunday", Some("2026-11-22"), None, false),
                // Monday 00:00 shows on Monday: week 13.
                assignment("midnight", Some("2026-11-23T00:00"), None, false),
                // Past its deadline, open for late submission: this week (11).
                assignment(
                    "late",
                    Some("2026-11-10T18:00"),
                    Some("2026-11-17T18:00"),
                    false,
                ),
                // The term's last week (17).
                assignment("last", Some("2026-12-21T09:00"), None, false),
                // Not counted: submitted, closed, without a due, after the term.
                assignment("submitted", Some("2026-11-18T18:00"), None, true),
                assignment("closed", Some("2026-11-10T18:00"), None, false),
                assignment("undated", None, None, false),
                assignment("later", Some("2027-01-05T09:00"), None, false),
            ],
        )
        .unwrap();

    // Notices: deadlines of saved ones, every one's with 모든 공지의 마감.
    let (scholarship, days) = notice(
        &store,
        "1",
        "장학금 안내 (~11/20(금)까지)",
        "선발 결과는 12월 1일 발표합니다.",
    );
    assert_eq!(days, ["2026-11-20"]);
    store
        .set_document_state(scholarship, None, Some(true))
        .unwrap();
    let (_, days) = notice(&store, "2", "특강 신청", "신청 마감은 11월 27일입니다.");
    assert_eq!(days, ["2026-11-27"]);
    let (contest, days) = notice(
        &store,
        "3",
        "창업 경진대회",
        "접수 기간: 2026. 11. 16.(월) ~ 11. 27.(금) 18:00",
    );
    assert_eq!(days, ["2026-11-27"]);
    store.set_document_state(contest, None, Some(true)).unwrap();
    let (trashed, days) = notice(&store, "4", "공모전", "신청 마감은 11월 18일입니다.");
    assert_eq!(days, ["2026-11-18"]);
    store.set_document_state(trashed, None, Some(true)).unwrap();
    store.trash_documents(&[trashed]).unwrap();

    // The academic calendar, read for 2026, with 생활 정보 on.
    store
        .campus_save_calendar(
            2026,
            &[
                NewEvent {
                    start_day: "2026-09-01".into(),
                    end_day: "2026-09-01".into(),
                    title: "2학기 개강",
                },
                NewEvent {
                    start_day: "2026-11-20".into(),
                    end_day: "2026-11-20".into(),
                    title: "수업일수 3/4선",
                },
                NewEvent {
                    start_day: "2026-12-15".into(),
                    end_day: "2026-12-21".into(),
                    title: "2학기 기말시험",
                },
                NewEvent {
                    start_day: "2026-12-22".into(),
                    end_day: "2027-02-28".into(),
                    title: "동계방학",
                },
                NewEvent {
                    start_day: "2027-03-02".into(),
                    end_day: "2027-03-02".into(),
                    title: "1학기 개강",
                },
            ],
            0,
            &[2026],
        )
        .unwrap();
    store.set_enabled("campus", true).unwrap();

    let answer = overview_of(&store, None);
    assert!(answer.assignments_counted);
    assert!(!answer.all_notice_deadlines);
    assert!(answer.academic_events_counted);
    assert_eq!(
        counts(&answer, |week| week.assignment_count),
        at(&[(10, 1), (11, 2), (12, 1), (16, 1)])
    );
    assert_eq!(
        counts(&answer, |week| week.notice_deadline_count),
        at(&[(11, 1), (12, 1)])
    );
    assert_eq!(
        counts(&answer, |week| week.notice_deadline_count),
        calendar_deadlines(&store, &answer)
    );
    assert_eq!(
        counts(&answer, |week| week.academic_event_count),
        at(&[(0, 1), (11, 1), (15, 1), (16, 2)])
    );
    // The core's part is untouched by the counts.
    assert_core(&answer.weeks, &core_weeks(&store, "2026-09-01", 17));

    // Every notice's deadlines, and the trash, as the calendar has them.
    store.set_calendar_all_deadlines(true).unwrap();
    store.trash_documents(&[scholarship]).unwrap();
    let answer = overview_of(&store, None);
    assert!(answer.all_notice_deadlines);
    assert_eq!(
        counts(&answer, |week| week.notice_deadline_count),
        at(&[(12, 2)])
    );
    assert_eq!(
        counts(&answer, |week| week.notice_deadline_count),
        calendar_deadlines(&store, &answer)
    );

    // Unsubscribed, the calendar shows no eClass deadlines, nor does this.
    store.subscribe("cybercampus", false).unwrap();
    // 학사 일정 off leaves the events out, as `campus_events` does.
    store
        .campus_save_settings(&CampusSettings {
            academic_calendar: false,
            dorm_menu: false,
            cafeteria_menu: false,
            cafeteria_daily: false,
        })
        .unwrap();
    let answer = overview_of(&store, None);
    assert!(!answer.assignments_counted);
    assert!(!answer.academic_events_counted);
    assert_eq!(counts(&answer, |week| week.assignment_count), at(&[]));
    assert_eq!(counts(&answer, |week| week.academic_event_count), at(&[]));

    // So does 생활 정보 off, the switch on again; and the connector off.
    store
        .campus_save_settings(&CampusSettings {
            academic_calendar: true,
            dorm_menu: false,
            cafeteria_menu: false,
            cafeteria_daily: false,
        })
        .unwrap();
    store.subscribe("cybercampus", true).unwrap();
    store.set_enabled("campus", false).unwrap();
    store.set_enabled("cybercampus", false).unwrap();
    let answer = overview_of(&store, None);
    assert!(!answer.assignments_counted);
    assert!(!answer.academic_events_counted);
    assert_eq!(counts(&answer, |week| week.academic_event_count), at(&[]));
}

#[test]
fn without_a_term_today_the_sixteen_weeks_from_this_one_are_read() {
    let (_directory, store, _clock) = temp_planner_store();
    let answer = overview_of(&store, None);
    assert_eq!(answer.term, None);
    assert_eq!(answer.weeks.len(), 16);
    assert_eq!(
        (answer.weeks[0].start.as_str(), answer.weeks[0].phase),
        ("2026-11-09", "current")
    );
    assert_eq!(answer.weeks[15].end, "2027-02-28");
    assert_core(&answer.weeks, &core_weeks(&store, "2026-11-13", 16));

    // A term that does not hold today is not this one, but can be named.
    store.set_enabled("planner", true).unwrap();
    store.set_enabled("semester", true).unwrap();
    let spring = term(&store, "2027년 1학기", "2027-03-02", "2027-06-19");
    assert_eq!(overview_of(&store, None).term, None);
    let answer = overview_of(&store, Some(&spring.id));
    assert_eq!(answer.term.as_ref(), Some(&spring));
    assert_eq!(answer.weeks.len(), 16);
    assert_eq!(
        (
            answer.weeks[0].start.as_str(),
            answer.weeks[15].end.as_str()
        ),
        ("2027-03-01", "2027-06-20")
    );
    assert!(answer.weeks.iter().all(|week| week.phase == "ahead"));
    assert_core(&answer.weeks, &core_weeks(&store, "2027-03-02", 16));

    // A read: it works with both extensions off.
    store.set_enabled("semester", false).unwrap();
    store.set_enabled("planner", false).unwrap();
    assert_eq!(overview_of(&store, Some(&spring.id)).term, Some(spring));

    let refused =
        |term_id: &str| -> PlannerError { term_overview(&store, Some(term_id)).unwrap_err() };
    assert_eq!(
        issue(refused("not-an-id")),
        (
            "term_id".to_owned(),
            "고른 학기를 찾을 수 없습니다. 다시 골라 주세요.".to_owned()
        )
    );
    let missing = refused(NOBODY);
    assert_eq!(
        (missing.code, missing.message.as_str()),
        (
            "not_found",
            "학기를 찾을 수 없습니다. 이미 삭제되었을 수 있습니다."
        )
    );
}

/// A clock that moves `step` milliseconds every time it is read.
#[derive(Debug)]
struct Ticking {
    at: AtomicI64,
    step: AtomicI64,
}

impl Clock for Ticking {
    fn now(&self) -> Instant {
        let step = self.step.load(Ordering::SeqCst);
        Instant::from_epoch_ms(self.at.fetch_add(step, Ordering::SeqCst)).unwrap()
    }
}

const DAY_MS: i64 = 86_400_000;

#[test]
fn a_thirty_week_term_is_read_in_two_parts_at_one_instant() {
    let directory = tempfile::tempdir().unwrap();
    let clock = Arc::new(Ticking {
        at: AtomicI64::new(TestClock::START_MS),
        step: AtomicI64::new(0),
    });
    let ports = PlannerPorts {
        ids: Arc::new(UuidV7Generator::new(clock.clone(), OsRandom)),
        clock: clock.clone(),
        time_zone: "Asia/Seoul".into(),
    };
    let store = Store::open_with_ports(&directory.path().join("rhythm.sqlite3"), ports).unwrap();
    store.set_enabled("planner", true).unwrap();
    store.set_enabled("semester", true).unwrap();
    weekdays(&store);
    // 200 days from a Sunday: 30 weeks, Monday 25 May to Sunday 20 December.
    let long = term(&store, "2026년 여름·2학기", "2026-05-31", "2026-12-16");
    // Due in week 28 (from Monday 30 November).
    task(
        &store,
        "기말 보고서",
        Some("2026-12-03T09:00:00.000Z"),
        Some(120),
    );
    task(&store, "독서", None, Some(60));

    // Each read of the clock would move it three weeks: read without one
    // instant, the second part's weeks would have another current week.
    clock.step.store(21 * DAY_MS, Ordering::SeqCst);
    let answer = overview_of(&store, None);
    clock.step.store(0, Ordering::SeqCst);
    clock.at.store(TestClock::START_MS, Ordering::SeqCst);

    assert_eq!(answer.term, Some(long));
    assert_eq!(answer.weeks.len(), 30);
    let numbers: Vec<u32> = answer.weeks.iter().map(|week| week.number).collect();
    assert_eq!(numbers, (1..=30).collect::<Vec<u32>>());
    assert_eq!(
        (
            answer.weeks[0].start.as_str(),
            answer.weeks[29].end.as_str()
        ),
        ("2026-05-25", "2026-12-20")
    );
    let current: Vec<u32> = answer
        .weeks
        .iter()
        .filter(|week| week.phase == "current")
        .map(|week| week.number)
        .collect();
    assert_eq!(current, [25]);
    assert!(answer.weeks[..24].iter().all(|week| week.phase == "past"));
    assert!(answer.weeks[25..].iter().all(|week| week.phase == "ahead"));
    // The due's minutes are in its week only, the undated ones once.
    let remaining: Vec<(u32, i64)> = answer
        .weeks
        .iter()
        .filter(|week| week.remaining_min > 0)
        .map(|week| (week.number, week.remaining_min))
        .collect();
    assert_eq!(remaining, [(28, 120)]);
    assert_eq!((answer.undated_count, answer.undated_min), (1, 60));
    // The two parts are the core's 26 weeks and its 4 after them.
    assert_core(&answer.weeks[..26], &core_weeks(&store, "2026-05-31", 26));
    assert_core(&answer.weeks[26..], &core_weeks(&store, "2026-11-23", 4));
}
