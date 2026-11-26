//! 학기 end to end below Tauri (PHASE4-PLAN Z3), with every part of phase 4
//! the flow touches working together in one profile: the academic calendar
//! received over a fake transport (no request reaches the school) shows in
//! the calendar and offers the term's first day, the term and its timetable
//! are written, a goal planned afterwards and an exam prepared through
//! 시험 준비 keep clear of every class (and the exam's blocks of its start),
//! the term overview's week matches counts made by hand, a public notice read
//! by a fake AI provider on 127.0.0.1 prefills a 계획 세우기 that links its
//! tasks back to the notice, an overloaded week is announced once, and the
//! profile goes through a backup and a restore onto another profile that
//! opens with every phase 4 table as it was and the alert's click token gone.
//! Nothing reaches the school, a real provider or the real credential store.
use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;

use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use url::Url;

use super::commands::{
    answer_intake, approve_candidate, approve_draft, create_commitment, create_plan, create_task,
    create_term, get_availability, get_timetable, get_today, list_blocks, list_commitments,
    list_goals, list_term_commitments, list_terms, prepare_exam_reviews, put_availability,
    put_timetable, save_semester_settings, semester_settings, set_task_estimate, start_intake,
};
use super::model::{
    PlannerAvailabilityPut, PlannerBlock, PlannerBlockQuery, PlannerCommitmentCreate,
    PlannerCommitmentQuery, PlannerExamReviewRequest, PlannerGoalQuery, PlannerIntakeAnswer,
    PlannerIntakeStart, PlannerPlan, PlannerPlanCreate, PlannerTaskCreate,
    PlannerTaskEstimateInput, PlannerTermCreate, PlannerTimetableRowInput,
};
use super::notice::read as read_notice;
use super::overview::term_overview;
use super::plan_tests::planned_goal;
use crate::archive::model::{ArticleInput, SourceDefinition};
use crate::archive::network::{Access, Fetch, FetchError};
use crate::archive::sync::Transport;
use crate::assistant::tests::{completion, fixture, reply, Provider};
use crate::campus::commands::{events as campus_events, fetch_calendar, status as campus_status};
use crate::extensions;
use crate::operation_gate::AdmissionGate;
use crate::storage::cybercampus::{CourseInput, CourseMeeting};
use crate::storage::planner::{PlannerPorts, TestClock};
use crate::storage::Store;

const MINUTE_MS: i64 = 60_000;
/// Monday 16 November 08:00 in Seoul, in the term's 12th week.
const MONDAY_MORNING: &str = "2026-11-15T23:00:00Z";
/// The same Monday at 09:05, when the day's 과부하 주 check may run.
const MONDAY_LATER: &str = "2026-11-16T00:05:00Z";
/// The notice: its application period ends Friday 27 November 18:00.
const NOTICE: &str = "2026학년도 교내 창업 경진대회 참가팀을 모집합니다.
접수 기간: 2026. 11. 16.(월) ~ 11. 27.(금) 18:00
결과 발표: 2026. 12. 4.(금)
제출 서류: 사업계획서, 팀원 명단";

fn from<T: DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap()
}

fn at(text: &str) -> i64 {
    ohmydate_domain::Instant::parse_rfc3339(text)
        .unwrap()
        .epoch_ms()
}

/// Moves the planner clock to `text`, never backwards.
fn set_clock(clock: &TestClock, now: &mut i64, text: &str) {
    let target = at(text);
    assert!(target >= *now, "{text}");
    clock.advance_ms(target - *now);
    *now = target;
}

fn iso(epoch_ms: i64) -> String {
    ohmydate_domain::Instant::from_epoch_ms(epoch_ms)
        .unwrap()
        .to_rfc3339()
}

/// Every day 09:00–22:00 in Seoul (780 minutes), at most 480 of focus a day,
/// an hour at a stretch, then a quarter of an hour off.
fn hours(store: &Store) {
    let rules: Vec<Value> = (1..=7)
        .map(|weekday| json!({ "weekday": weekday, "start_local": "09:00", "end_local": "22:00", "kind": "work" }))
        .collect();
    let put: PlannerAvailabilityPut = from(json!({
        "time_zone": "Asia/Seoul",
        "rules": rules,
        "exceptions": [],
        "prefs": {
            "max_daily_focus_min": 480, "break_after_min": 60, "break_min": 15,
            "day_start_local": "09:00", "day_end_local": "22:00", "risk_level": "p50"
        }
    }));
    let version = get_availability(store).unwrap().version;
    put_availability(store, &put, version).unwrap();
}

/// The school homepage as a fake transport: the answers in order, and the
/// routes asked for.
struct School {
    answers: Mutex<VecDeque<Result<Fetch, FetchError>>>,
    routes: Mutex<Vec<String>>,
}

impl School {
    fn new(answers: Vec<(&str, &str)>) -> Self {
        Self {
            answers: Mutex::new(
                answers
                    .into_iter()
                    .map(|(body, mime)| {
                        Ok(Fetch::Body {
                            bytes: body.as_bytes().to_vec(),
                            mime: Some(mime.into()),
                            etag: None,
                            last_modified: None,
                        })
                    })
                    .collect(),
            ),
            routes: Mutex::default(),
        }
    }
}

impl Transport for School {
    async fn fetch(
        &self,
        url: &Url,
        validators: Option<(Option<String>, Option<String>)>,
        _limit: usize,
        _cancel: &AtomicBool,
        access: Access,
    ) -> Result<Fetch, FetchError> {
        assert_eq!(access, Access::Campus);
        assert!(validators.is_none());
        self.routes
            .lock()
            .unwrap()
            .push(url[url::Position::BeforePath..url::Position::AfterQuery].to_string());
        self.answers
            .lock()
            .unwrap()
            .pop_front()
            .expect("one request too many")
    }
}

/// The 학사 일정 page of `year` with one row per event, in the page's
/// shape (`campus/fixtures/academic-calendar.html`).
fn calendar_page(year: i32, rows: &[(&str, &str)]) -> String {
    let rows: String = rows
        .iter()
        .map(|(date, title)| {
            format!("<div class=\"items-center flex\"><div class=\"min-w-[240px]\">{date}</div><div class=\"w-full\"><p>{title}</p></div></div>")
        })
        .collect();
    format!(
        "<html><body><div class=\"justify-around hidden md:flex\"><div class=\"text-sm\"><div>{year}학년도</div></div></div>\
         <div class=\"text-[#1E1E1E] font-bold\">{year}학년도 학사 일정</div>\
         <div class=\"hidden md:block\"><div class=\"flex w-full\"><div class=\"min-w-[240px]\"><div>3월</div><div>March</div></div>\
         <div class=\"w-full h-full\">{rows}</div></div></div></body></html>"
    )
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
        author: Some("학생지원팀".into()),
        category: Some("행사".into()),
        published_at: "2026-11-10".into(),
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

/// An open task due at `due_at`, with a P50 of `minutes` when given.
fn task(store: &Store, title: &str, due_at: &str, minutes: Option<i64>) {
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

/// Plans `request` and approves its candidate of `policy`.
fn approve(store: &Store, request: Value, policy: &str) -> (PlannerPlan, Vec<PlannerBlock>) {
    let plan = create_plan(store, &from::<PlannerPlanCreate>(request)).unwrap();
    let candidate = plan
        .candidates
        .iter()
        .find(|candidate| candidate.policy == policy)
        .unwrap_or_else(|| panic!("{plan:?}"));
    assert!(candidate.feasible, "{candidate:?}");
    let approved = approve_candidate(
        store,
        &plan.id,
        &candidate.id,
        None,
        plan.availability_version,
    )
    .unwrap();
    (plan, approved.blocks)
}

/// Every occurrence of every appointment (classes and exams too) in the week
/// from Monday 16 November, as (title, kind, start, end) in epoch ms.
fn busy(store: &Store) -> Vec<(String, &'static str, i64, i64)> {
    list_commitments(
        store,
        &from::<PlannerCommitmentQuery>(json!({
            "from": "2026-11-16T00:00:00+09:00", "to": "2026-11-23T00:00:00+09:00"
        })),
    )
    .unwrap()
    .items
    .iter()
    .flat_map(|item| {
        item.occurrences.iter().map(|occurrence| {
            (
                item.commitment.title.clone(),
                item.commitment.kind,
                at(&occurrence.start_at),
                at(&occurrence.end_at),
            )
        })
    })
    .collect()
}

/// The planned blocks in force of the week from Monday 16 November.
fn week_blocks(store: &Store) -> Vec<PlannerBlock> {
    list_blocks(
        store,
        &from::<PlannerBlockQuery>(json!({
            "from": "2026-11-16T00:00:00+09:00", "to": "2026-11-23T00:00:00+09:00", "limit": 500
        })),
    )
    .unwrap()
    .items
    .into_iter()
    .filter(|block| block.status == "planned")
    .collect()
}

fn minutes(start_at: &str, end_at: &str) -> i64 {
    (at(end_at) - at(start_at)) / MINUTE_MS
}

/// The rows of `table` in a data file, each as text, in key order.
fn rows(path: &Path, table: &str) -> Vec<String> {
    let connection =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let mut statement = connection
        .prepare(&format!("SELECT * FROM \"{table}\" ORDER BY 1"))
        .unwrap();
    let columns = statement.column_count();
    statement
        .query_map([], |row| {
            Ok((0..columns)
                .map(|index| format!("{:?}", row.get_ref(index).unwrap()))
                .collect::<Vec<_>>()
                .join("|"))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap()
}

/// Phase 4's tables (and the planner tables it adds columns to) a backup
/// must carry, the notice and its dates, and the device's 과부하 주 latch.
const CARRIED: [&str; 18] = [
    "term",
    "commitment_event",
    "goal",
    "task",
    "estimate",
    "schedule_block",
    "semester_settings",
    "campus_settings",
    "campus_calendar_years",
    "campus_events",
    "campus_calendar_state",
    "studium_preferences",
    "assistant_settings",
    "cybercampus_courses",
    "agent_run",
    "notice_dates",
    "planner_overload_alerts",
    "planner_overload_check",
];

#[tokio::test]
async fn a_term_runs_from_the_academic_calendar_to_a_prepared_exam_and_survives_a_restore() {
    // The AI 도우미 is ready and its fake provider answers one notice read.
    let provider = Provider::start(vec![reply(
        200,
        completion(&json!({
            "summary": "교내 창업 경진대회 참가팀 모집. 재학생 팀이 사업계획서를 낸다.",
            "requirements": ["재학생 2–4인 팀", "온라인 접수"],
            "deliverables": ["사업계획서", "팀원 명단"],
            "deadlineCandidate": "d2",
            "notes": ["늦은 제출은 받지 않음"],
        })),
    )])
    .await;
    let fixture = fixture(Some(provider.endpoint()));
    fixture.ready().await;
    let clock = fixture.clock.clone();
    let mut now = TestClock::START_MS;
    {
        let store = fixture.store.lock().unwrap();
        for extension in [
            extensions::SEMESTER,
            extensions::CAMPUS,
            extensions::STUDIUM,
        ] {
            store.set_enabled(extension, true).unwrap();
        }
        hours(&store);
    }

    // 생활 정보 › 받기 for 2026: robots.txt, then the page; one row's weekday
    // is not its date's and is skipped. Time stands still while the reader
    // waits out the robots delay.
    let page = calendar_page(
        2026,
        &[
            ("3. 2(월)", "개강"),
            ("9. 1(화)", "개강"),
            ("10. 5(화)", "요일이 틀린 줄"),
            ("11. 19(목)", "수업일수 3/4선"),
            ("12. 15(화)~12. 21(월)", "2학기 기말시험"),
            ("2. 26(금)", "학위수여식"),
        ],
    );
    let school = School::new(vec![
        ("User-agent: *\nAllow: /\n", "text/plain"),
        (&page, "text/html"),
    ]);
    tokio::time::pause();
    let received = fetch_calendar(
        &fixture.store,
        &AdmissionGate::default(),
        fixture.registry.campus(),
        &school,
        2026,
    )
    .await
    .unwrap();
    tokio::time::resume();
    assert_eq!(
        *school.routes.lock().unwrap(),
        ["/robots.txt", "/ko/academic-support/calendar"]
    );
    let years: Vec<(i32, u32, u32)> = received
        .calendar
        .years
        .iter()
        .map(|year| (year.year, year.events, year.skipped))
        .collect();
    assert_eq!(years, [(2026, 5, 1)]);
    assert_eq!(received.calendar.last.as_ref().unwrap().result, "ok");

    // The store is held until the notice read, which waits on the provider.
    let (term, overview, notice_id) = {
        let store = fixture.store.lock().unwrap();
        // The calendar's entries (campus_events), the last year's February in
        // the next calendar year.
        let shown = |from: &str, to: &str| -> Vec<(String, String, String)> {
            campus_events(&store, from, to)
                .unwrap()
                .into_iter()
                .map(|event| (event.start_day, event.end_day, event.title))
                .collect()
        };
        assert_eq!(
            shown("2026-11-01", "2026-12-31"),
            [
                (
                    "2026-11-19".into(),
                    "2026-11-19".into(),
                    "수업일수 3/4선".into()
                ),
                (
                    "2026-12-15".into(),
                    "2026-12-21".into(),
                    "2학기 기말시험".into()
                ),
            ]
        );
        assert_eq!(
            shown("2027-02-01", "2027-02-28"),
            [(
                "2027-02-26".into(),
                "2027-02-26".into(),
                "학위수여식".into()
            )]
        );
        // 설정 › 학기 offers the 개강 rows within 200 days of today (Friday 13
        // November) as the first day: this fall's, not the spring's.
        let offered: Vec<String> = shown("2026-04-27", "2027-06-01")
            .into_iter()
            .filter(|(_, _, title)| title == "개강")
            .map(|(start, _, _)| start)
            .collect();
        assert_eq!(offered, ["2026-09-01"]);

        // The term from the offered day, and a timetable typed in: 자료구조 on
        // Mondays and Wednesdays 10:30–11:45 (its Cybercampus course states the
        // same meeting), 운영체제 on Tuesdays and Thursdays 13:00–14:15.
        store
            .cybercampus_set_courses(
                2026,
                "3",
                &[CourseInput {
                    key: "A1B2".into(),
                    name: "자료구조".into(),
                    meeting: Some(CourseMeeting {
                        weekdays: vec![1, 3],
                        start: "10:30".into(),
                        end: "11:45".into(),
                    }),
                }],
            )
            .unwrap();
        let term = create_term(
            &store,
            &from::<PlannerTermCreate>(json!({
                "title": "2026년 2학기", "start_date": offered[0], "end_date": "2026-12-21"
            })),
        )
        .unwrap();
        let timetable = put_timetable(
            &store,
            &term.id,
            &from::<Vec<PlannerTimetableRowInput>>(json!([
                { "title": "자료구조", "weekdays": [1, 3], "start": "10:30", "end": "11:45",
                  "location": "AS관 501", "course_key": "A1B2" },
                { "title": "운영체제", "weekdays": [2, 4], "start": "13:00", "end": "14:15",
                  "location": "J관 201" }
            ])),
            term.version,
        )
        .unwrap();
        let rules: Vec<Option<&str>> = timetable
            .rows
            .iter()
            .map(|row| row.commitment.rrule.as_deref())
            .collect();
        assert_eq!(
            rules,
            [
                Some("FREQ=WEEKLY;BYDAY=MO,WE;UNTIL=20261221"),
                Some("FREQ=WEEKLY;BYDAY=TU,TH;UNTIL=20261221")
            ]
        );

        // Monday 08:00: a goal due Tuesday 18:00, planned from now. Its blocks
        // keep clear of the classes, and Monday's class splits its morning.
        set_clock(&clock, &mut now, MONDAY_MORNING);
        let (goal_id, goal_tasks) =
            planned_goal(&store, "운영체제 기말 보고서", "2026-11-17T18:00:00+09:00");
        let goal_minutes: i64 = goal_tasks
            .iter()
            .map(|task| i64::from(task.estimate.unwrap().current.p50_minutes))
            .sum();
        let (_, goal_blocks) = approve(
            &store,
            json!({ "scope": { "goal_id": goal_id }, "horizon": { "start": iso(now), "end": "2026-11-17T09:00:00.000Z" } }),
            "front_loaded",
        );
        let classes = busy(&store);
        assert_eq!(classes.len(), 4, "{classes:?}");
        let over = |block: &PlannerBlock, list: &[(String, &'static str, i64, i64)]| {
            list.iter()
                .any(|(_, _, start, end)| at(&block.start_at) < *end && *start < at(&block.end_at))
        };
        assert!(
            !goal_blocks.iter().any(|block| over(block, &classes)),
            "{goal_blocks:?}"
        );
        let monday_class = (
            at("2026-11-16T10:30:00+09:00"),
            at("2026-11-16T11:45:00+09:00"),
        );
        assert!(goal_blocks
            .iter()
            .any(|block| at(&block.end_at) <= monday_class.0));
        assert!(goal_blocks
            .iter()
            .any(|block| at(&block.start_at) >= monday_class.1
                && at(&block.start_at) < at("2026-11-17T00:00:00+09:00")));
        assert_eq!(
            goal_blocks
                .iter()
                .map(|block| minutes(&block.start_at, &block.end_at))
                .sum::<i64>(),
            goal_minutes
        );

        // 시험 준비: the 운영체제 exam on Friday 10:00–12:00, five hours of study
        // from today. The plan request goes to 일정안 as it is; the approved
        // blocks end before the exam starts, keep clear of the classes, the
        // exam and the goal's blocks, and leave the goal's blocks as they were.
        let exam = create_commitment(
            &store,
            &from::<PlannerCommitmentCreate>(json!({
                "title": "운영체제", "start_at": "2026-11-20T10:00:00+09:00",
                "end_at": "2026-11-20T12:00:00+09:00", "time_zone": "Asia/Seoul",
                "kind": "exam", "term_id": term.id, "location": "J관 201"
            })),
        )
        .unwrap();
        let made = prepare_exam_reviews(
            &store,
            &from::<PlannerExamReviewRequest>(json!({
                "exams": [{ "exam_id": exam.id, "study_minutes": 300 }], "start_date": "2026-11-16"
            })),
        )
        .unwrap();
        let review = &made.reviews[0];
        assert_eq!(review.goal.title, "운영체제 시험 준비");
        assert_eq!(
            review.goal.exam_commitment_id.as_deref(),
            Some(exam.id.as_str())
        );
        let request = serde_json::to_value(&made.plan).unwrap();
        assert_eq!(request["horizon"]["start"], iso(now));
        let (_, exam_blocks) = approve(&store, request, "balanced");
        let everything = busy(&store);
        assert_eq!(everything.len(), 5, "{everything:?}");
        assert!(
            !exam_blocks.iter().any(|block| over(block, &everything)),
            "{exam_blocks:?}"
        );
        assert!(
            exam_blocks
                .iter()
                .all(|block| block.end_at <= exam.start_at),
            "{exam_blocks:?}"
        );
        assert!(!exam_blocks
            .iter()
            .any(|block| goal_blocks
                .iter()
                .any(|other| at(&block.start_at) < at(&other.end_at)
                    && at(&other.start_at) < at(&block.end_at))));
        assert_eq!(
            exam_blocks
                .iter()
                .map(|block| minutes(&block.start_at, &block.end_at))
                .sum::<i64>(),
            300
        );
        let mut kept: Vec<String> = week_blocks(&store)
            .into_iter()
            .filter(|block| goal_tasks.iter().any(|task| task.id == block.task_id))
            .map(|block| block.id)
            .collect();
        kept.sort_unstable();
        let mut first: Vec<String> = goal_blocks.iter().map(|block| block.id.clone()).collect();
        first.sort_unstable();
        assert_eq!(kept, first, "the goal's blocks stay as approved");
        assert_eq!(get_today(&store, None).unwrap().plans.len(), 2, "D33");

        // Two more tasks: one estimated, due next Wednesday, without blocks, and
        // one without an estimate, due next Thursday.
        task(
            &store,
            "독서 감상문",
            "2026-11-25T18:00:00+09:00",
            Some(120),
        );
        task(&store, "발표 준비", "2026-11-26T18:00:00+09:00", None);

        // The term overview by hand. Every day has 780 minutes of hours; Monday
        // to Thursday lose one 75-minute class each and Friday the 120-minute
        // exam, so this week has 4 × 705 + 660 + 2 × 780 = 5,040 open minutes
        // (Monday counts whole: it is 08:00) and every day keeps more than the
        // 480 a day may take: 7 × 480 = 3,360 available. The blocks are the
        // goal's estimate and the five hours of study.
        let overview = term_overview(&store, None).unwrap();
        assert_eq!(
            overview.term.as_ref().map(|term| term.id.as_str()),
            Some(term.id.as_str())
        );
        assert_eq!(overview.weeks.len(), 17);
        let week = &overview.weeks[11];
        assert_eq!(
            (
                week.number,
                week.start.as_str(),
                week.end.as_str(),
                week.phase
            ),
            (12, "2026-11-16", "2026-11-22", "current")
        );
        assert_eq!((week.open_min, week.available_min), (5_040, 3_360));
        assert_eq!(
            (week.planned_min, week.done_min, week.remaining_min),
            (goal_minutes + 300, 0, 0)
        );
        let load = week.load.unwrap();
        assert!(
            (load - (goal_minutes + 300) as f64 / 3_360.0).abs() < 1e-9,
            "{load}"
        );
        assert_eq!(week.level, "clear");
        assert_eq!(
            (
                week.exam_count,
                week.unestimated_count,
                week.academic_event_count
            ),
            (1, 0, 1)
        );
        // Next week: no class lost on Friday to an exam (4 × 705 + 3 × 780),
        // the essay's two hours still to place, the talk without an estimate.
        let next = &overview.weeks[12];
        assert_eq!(
            (next.phase, next.open_min, next.available_min),
            ("ahead", 5_160, 3_360)
        );
        assert_eq!(
            (next.planned_min, next.remaining_min, next.unestimated_count),
            (0, 120, 1)
        );
        assert!((next.load.unwrap() - 120.0 / 3_360.0).abs() < 1e-9);
        // The academic calendar counts in the weeks the calendar shows it: 개강
        // in the first, 기말시험 (15–21 December) in the last two.
        let academic: Vec<usize> = overview
            .weeks
            .iter()
            .map(|week| week.academic_event_count)
            .collect();
        assert_eq!(
            academic,
            [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1, 1]
        );
        assert!(overview.academic_events_counted);

        // 계획 세우기 on a public notice reads it with the AI 도우미: the
        // prefilled 계획 세우기 is due at the deadline it picked among Rhythm's
        // dates, its tasks link back to the notice, and the saved notice's
        // deadline counts in next week.
        store
            .catalog(&[
                definition("one", "main"),
                definition("cybercampus", "cybercampus"),
            ])
            .unwrap();
        let (notice_id, _) = store
            .upsert_article(
                "one",
                &article("n1", "창업 경진대회 참가팀 모집", NOTICE),
                false,
            )
            .unwrap();
        store
            .set_document_state(notice_id, None, Some(true))
            .unwrap();
        (term, overview, notice_id)
    };
    let reading = read_notice(&fixture.assistant, &fixture.store, notice_id, "read-1")
        .await
        .unwrap();
    assert_eq!(provider.seen().len(), 1);
    assert_eq!(reading.deadline.state, "picked");
    let intake = serde_json::to_value(&reading.intake).unwrap();
    assert_eq!(intake["input"]["due_at"], "2026-11-27T09:00:00.000Z");
    assert_eq!(
        intake["origin"],
        json!({ "kind": "notice", "reference": ["one", "n1"] })
    );
    let store = fixture.store.lock().unwrap();
    let session = start_intake(&store, &from::<PlannerIntakeStart>(intake)).unwrap();
    let answers: Vec<PlannerIntakeAnswer> = from(json!([
        { "question_key": "availability_confirmed", "action": "answer", "value": true }
    ]));
    let mut session = answer_intake(&store, &session.id, &answers, session.version).unwrap();
    // The other questions are skipped.
    while session.state == "clarification" {
        let skips: Vec<PlannerIntakeAnswer> = from(json!(session
            .questions
            .iter()
            .map(|question| json!({ "question_key": question.field, "action": "skip" }))
            .collect::<Vec<_>>()));
        session = answer_intake(&store, &session.id, &skips, session.version).unwrap();
    }
    let approval = approve_draft(&store, &session.id, session.version).unwrap();
    assert!(approval
        .tasks
        .iter()
        .all(|task| task.document_id == Some(notice_id)
            && task.due_at.as_deref() == Some("2026-11-27T09:00:00.000Z")));
    let notice_minutes: i64 = approval
        .tasks
        .iter()
        .map(|task| i64::from(task.estimate.unwrap().current.p50_minutes))
        .sum();
    let read_again = term_overview(&store, None).unwrap();
    let next = &read_again.weeks[12];
    assert_eq!(next.notice_deadline_count, 1);
    assert_eq!(next.remaining_min, 120 + notice_minutes);
    assert_eq!(read_again.weeks[11], overview.weeks[11]);

    // 과부하 주 알림: a task of 4,000 minutes due the week after next makes it
    // overloaded; at 09:05 the day's check finds it and the alert is
    // reserved with its click token and latch.
    task(
        &store,
        "졸업 프로젝트 보고서",
        "2026-12-02T18:00:00+09:00",
        Some(4_000),
    );
    set_clock(&clock, &mut now, MONDAY_LATER);
    store.set_enabled(extensions::PROACTIVE, true).unwrap();
    let mut settings = store.proactive_settings().unwrap();
    settings.notifications_enabled = true;
    settings.quiet_hours.enabled = false;
    store.proactive_save_settings(&settings).unwrap();
    let mut semester = semester_settings(&store).unwrap();
    semester.overload_alerts = true;
    save_semester_settings(&store, semester).unwrap();
    let due = store
        .planner_overload_check(store.planner_now())
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            due.week_start.to_string(),
            due.weeks_ahead,
            due.level.as_str()
        ),
        ("2026-11-30".to_owned(), 2, "overloaded")
    );
    let token = "c".repeat(64);
    assert!(store
        .planner_overload_alert_reserve(due.week_start, &token, store.planner_now())
        .unwrap()
        .is_some());
    // 열람실 × 집중 is a saved choice.
    assert!(store.studium_save_focus(true).unwrap());

    // A backup of this profile, restored onto another one.
    let before_overview = term_overview(&store, None).unwrap();
    let before_today = get_today(&store, None).unwrap();
    let before_terms = list_terms(&store).unwrap();
    let before_timetable = get_timetable(&store, &term.id).unwrap();
    let before_exams = list_term_commitments(&store, &term.id).unwrap();
    let before_goals = list_goals(&store, &PlannerGoalQuery::default()).unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let snapshot = workspace.path().join("snapshot.sqlite3");
    store.backup_to(&snapshot).unwrap();
    let (schema, documents) = store.backup_summary().unwrap();
    drop(store);
    for table in CARRIED.iter().chain(&["planner_overload_alert_tokens"]) {
        assert!(
            !rows(&snapshot, table).is_empty(),
            "the flow left {table} empty"
        );
    }
    let archive = workspace.path().join("학기.rhythm-backup");
    let resources = workspace.path().join("resources");
    std::fs::create_dir(&resources).unwrap();
    crate::backup::create(
        &archive,
        &snapshot,
        &resources,
        "1794700000".into(),
        schema,
        documents,
    )
    .unwrap();
    let target = workspace.path().join("target");
    std::fs::create_dir(&target).unwrap();
    let (ports, _) = PlannerPorts::pinned("Asia/Seoul");
    drop(Store::open_with_ports(&target.join("rhythm.sqlite3"), ports).unwrap());
    crate::backup::stage_restore_for_tests(&target, &archive).unwrap();
    assert!(crate::backup::recover_pending_restore(&target)
        .unwrap()
        .is_some());

    // The next open: every row as it was, the click token gone.
    let restored = target.join("rhythm.sqlite3");
    for table in CARRIED {
        assert_eq!(rows(&restored, table), rows(&snapshot, table), "{table}");
    }
    assert!(rows(&restored, "planner_overload_alert_tokens").is_empty());
    let (ports, reopened_clock) = PlannerPorts::pinned("Asia/Seoul");
    reopened_clock.advance_ms(now - TestClock::START_MS);
    let reopened = Store::open_with_ports(&restored, ports).unwrap();
    for extension in [
        extensions::PLANNER,
        extensions::SEMESTER,
        extensions::CAMPUS,
    ] {
        assert!(reopened.enabled(extension).unwrap(), "{extension}");
    }
    assert_eq!(term_overview(&reopened, None).unwrap(), before_overview);
    assert_eq!(get_today(&reopened, None).unwrap(), before_today);
    assert_eq!(list_terms(&reopened).unwrap(), before_terms);
    assert_eq!(
        get_timetable(&reopened, &term.id).unwrap(),
        before_timetable
    );
    assert_eq!(
        list_term_commitments(&reopened, &term.id).unwrap(),
        before_exams
    );
    assert_eq!(
        list_goals(&reopened, &PlannerGoalQuery::default()).unwrap(),
        before_goals
    );
    let calendar = campus_status(&reopened, fixture.registry.campus())
        .unwrap()
        .calendar;
    let years: Vec<(i32, u32, u32)> = calendar
        .years
        .iter()
        .map(|year| (year.year, year.events, year.skipped))
        .collect();
    assert_eq!(years, [(2026, 5, 1)]);
    assert_eq!(calendar.offered_years, [2026]);
    assert!(semester_settings(&reopened).unwrap().overload_alerts);
    assert!(reopened.studium_focus().unwrap());
    // The day's check is done and the week latched: nothing is announced again.
    assert_eq!(
        reopened
            .planner_overload_check(reopened.planner_now())
            .unwrap(),
        None
    );
}
