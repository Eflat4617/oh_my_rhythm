//! Tests of exam preparation (task A18).

use ohmydate_domain::{
    EstimateMethod, PlanBlock, PlanScope, ProblemCode, StepEstimate, StepKind, TaskStatus,
    TaskTemplate, TemplateSource, TemplateStats,
};

use super::*;
use crate::commitments::{self, CommitmentCreate};
use crate::plans::tests::{NOW_MS, count, domain, new_app, overlaps, paths, put_hours, read, run};
use crate::plans::{self, PlanCreate};
use crate::testing::{TestApp, id};

fn instant(text: &str) -> Instant {
    Instant::parse_rfc3339(text).unwrap()
}

fn commitment(
    test: &TestApp,
    kind: CommitmentKind,
    title: &str,
    start: &str,
    end: &str,
) -> Commitment {
    run(test, |unit| {
        commitments::create(
            unit,
            &CommitmentCreate {
                title: title.into(),
                start_at: start.into(),
                end_at: end.into(),
                time_zone: "Asia/Seoul".into(),
                rrule: None,
                source: None,
                kind: Some(kind),
                term_id: None,
                course_key: None,
                location: None,
            },
        )
    })
    .unwrap()
}

fn exam(test: &TestApp, title: &str, start: &str, end: &str) -> Commitment {
    commitment(test, CommitmentKind::Exam, title, start, end)
}

/// An exam on `day` (2026-11-`day`) at 10:00–12:00 in Seoul.
fn exam_on(test: &TestApp, title: &str, day: u8) -> Commitment {
    exam(
        test,
        title,
        &format!("2026-11-{day:02}T01:00:00Z"),
        &format!("2026-11-{day:02}T03:00:00Z"),
    )
}

fn ask(exam: &Commitment, study_minutes: i64) -> ExamReviewInput {
    ExamReviewInput {
        exam_id: exam.id.clone(),
        study_minutes,
        template_id: None,
    }
}

fn with_template(exam: &Commitment, study_minutes: i64, template: &Id) -> ExamReviewInput {
    ExamReviewInput {
        template_id: Some(template.clone()),
        ..ask(exam, study_minutes)
    }
}

fn request(exams: Vec<ExamReviewInput>) -> ExamReviewRequest {
    ExamReviewRequest {
        exams,
        start_date: None,
    }
}

fn prepare(test: &TestApp, exams: Vec<ExamReviewInput>) -> Result<ExamReviews, AppError> {
    let asked = request(exams);
    run(test, |unit| prepare_reviews(unit, &asked))
}

fn starting(
    test: &TestApp,
    exams: Vec<ExamReviewInput>,
    start_date: &str,
) -> Result<ExamReviews, AppError> {
    let asked = ExamReviewRequest {
        exams,
        start_date: Some(start_date.into()),
    };
    run(test, |unit| prepare_reviews(unit, &asked))
}

/// The rows a preparation writes.
fn written(test: &TestApp) -> [i64; 4] {
    [
        count(test, "goal"),
        count(test, "task"),
        count(test, "task_dependency"),
        count(test, "estimate"),
    ]
}

fn step(
    key: &str,
    title: &str,
    p50: u32,
    depends_on: &[&str],
    splittable: bool,
) -> DecompositionStep {
    DecompositionStep {
        key: key.into(),
        title: title.into(),
        deliverable: format!("{title} 결과"),
        done_criteria: format!("{title} 끝"),
        kind: StepKind::Work,
        estimate: StepEstimate {
            p50_minutes: p50,
            p90_minutes: p50 * 2,
        },
        depends_on: depends_on.iter().map(|&key| key.to_owned()).collect(),
        splittable,
    }
}

fn seed_template(test: &TestApp, steps: Vec<DecompositionStep>) -> Id {
    run(test, |unit| {
        let now = unit.clock.now();
        let template = TaskTemplate {
            id: unit.ids.next_id(),
            name: "시험 공부 틀".into(),
            steps,
            stats: TemplateStats::default(),
            source: TemplateSource::User,
            confidence: 0.6,
            version: Version::INITIAL,
            created_at: now,
            updated_at: now,
        };
        templates::insert(unit.connection, &template)?;
        Ok(template.id)
    })
    .unwrap()
}

fn execute(test: &TestApp, sql: &str, id: &Id) {
    run(test, |unit| {
        unit.connection
            .execute(sql, [id.as_str()])
            .map_err(StoreError::from)?;
        Ok(())
    })
    .unwrap();
}

fn titles(review: &ExamReview) -> Vec<&str> {
    review
        .tasks
        .iter()
        .map(|made| made.task.title.as_str())
        .collect()
}

fn p50s(review: &ExamReview) -> Vec<u32> {
    review
        .tasks
        .iter()
        .map(|made| made.estimate.p50_minutes)
        .collect()
}

fn not_found(error: &AppError) -> &'static str {
    match domain(error) {
        DomainError::NotFound { resource, .. } => resource,
        other => panic!("expected not_found, got {other:?}"),
    }
}

#[test]
fn an_exam_gets_a_goal_and_the_outlines_three_chained_tasks_due_at_its_start() {
    let test = new_app();
    put_hours(&test, "Asia/Seoul");
    let structures = exam(
        &test,
        "자료구조",
        "2026-11-13T01:00:00Z",
        "2026-11-13T03:00:00Z",
    );
    let prepared = prepare(&test, vec![ask(&structures, 600)]).unwrap();
    assert_eq!(prepared.reviews.len(), 1);
    let review = &prepared.reviews[0];
    assert_eq!(review.exam, structures);

    let goal = &review.goal;
    assert_eq!(goal.title, "자료구조 시험 준비");
    assert_eq!(goal.target_date, CalendarDate::parse("2026-11-13"));
    assert_eq!(goal.exam_commitment_id, Some(structures.id.clone()));
    assert_eq!(goal.status, GoalStatus::Active);
    assert_eq!(goal.version, Version::INITIAL);
    assert_eq!(
        read(&test, |unit| Ok(goals::get(unit.connection, &goal.id)?)).as_ref(),
        Some(goal)
    );

    assert_eq!(
        titles(review),
        [
            "자료구조 개념 정리",
            "자료구조 문제 풀이",
            "자료구조 최종 복습"
        ]
    );
    let inbox = read(&test, crate::projects::inbox).id;
    for (position, made) in (0_u32..).zip(&review.tasks) {
        let task = &made.task;
        assert_eq!(task.due_at, Some(structures.start_at));
        assert!(!task.due_all_day);
        assert!(task.splittable);
        assert_eq!(task.priority, TaskPriority::new(3).unwrap());
        assert_eq!(task.status, TaskStatus::Todo);
        assert_eq!(task.project_id, inbox);
        assert_eq!(task.origin, None);
        assert_eq!(task.session, None);
        assert_eq!(
            task.goal,
            Some(TaskGoal {
                goal_id: goal.id.clone(),
                position
            })
        );
        let description = task.description.as_deref().unwrap();
        assert!(
            description.starts_with("목표: 자료구조 시험 준비\n\n"),
            "{description}"
        );
        assert!(description.contains("완료 기준: "), "{description}");
        assert_eq!(
            read(&test, |unit| crate::tasks::get(unit, &task.id)).as_ref(),
            Some(task)
        );
    }
    assert!(review.tasks[0].task.depends_on.is_empty());
    assert_eq!(
        review.tasks[1].task.depends_on,
        [review.tasks[0].task.id.clone()]
    );
    assert_eq!(
        review.tasks[2].task.depends_on,
        [review.tasks[1].task.id.clone()]
    );

    // 40 %, 40 % and 20 % of ten hours, as the user's own estimates.
    assert_eq!(p50s(review), [240, 240, 120]);
    for made in &review.tasks {
        let estimate = &made.estimate;
        let stated = stated_estimate(estimate.p50_minutes, None);
        assert_eq!(estimate.p90_minutes, stated.p90_minutes);
        assert!(estimate.p90_minutes > estimate.p50_minutes);
        assert_eq!(estimate.method, EstimateMethod::Personal);
        assert!((estimate.confidence - 0.5).abs() < f64::EPSILON);
        assert!(estimate.is_current && estimate.is_base);
        assert_eq!(estimate.task_id, made.task.id);
        assert_eq!(
            read(&test, |unit| Ok(estimates::current(
                unit.connection,
                &made.task.id
            )?))
            .as_ref(),
            Some(estimate)
        );
    }

    // The goal lists the tasks in step order: the scope of the plan.
    assert_eq!(
        read(&test, |unit| crate::goals::task_ids(unit, &goal.id)),
        Some(prepared.task_ids())
    );
    let summary = read(&test, |unit| prepared_goal(unit, &structures.id)).unwrap();
    assert_eq!(summary.goal, *goal);
    assert_eq!(summary.task_ids, prepared.task_ids());
    // No intake session, so no learning context.
    assert_eq!(count(&test, "task_step"), 0);
    assert_eq!(count(&test, "intake_session"), 0);

    // Fourteen days before the exam has passed: study starts now, rounded
    // up to the minute, and ends at the exam.
    assert_eq!(
        prepared.horizon,
        PlanHorizon {
            start: Instant::from_epoch_ms(NOW_MS + MINUTE_MS).unwrap(),
            end: structures.start_at,
        }
    );
}

#[test]
fn several_exams_keep_the_request_order_and_study_starts_before_the_first() {
    let test = new_app();
    put_hours(&test, "Asia/Seoul");
    // Seoul 21 and 23 December, 10:00 and 14:00.
    let early = exam(
        &test,
        "확률",
        "2026-12-21T01:00:00Z",
        "2026-12-21T02:00:00Z",
    );
    let late = exam(
        &test,
        "통계",
        "2026-12-23T05:00:00Z",
        "2026-12-23T06:00:00Z",
    );
    let prepared = prepare(&test, vec![ask(&late, 120), ask(&early, 90)]).unwrap();
    let order: Vec<&Id> = prepared
        .reviews
        .iter()
        .map(|review| &review.exam.id)
        .collect();
    assert_eq!(order, [&late.id, &early.id]);
    assert_eq!(prepared.reviews[0].goal.title, "통계 시험 준비");
    assert_eq!(p50s(&prepared.reviews[0]), [50, 45, 25]);
    assert_eq!(p50s(&prepared.reviews[1]), [35, 35, 20]);
    assert_eq!(prepared.task_ids().len(), 6);
    assert_eq!(
        prepared.task_ids()[..3],
        prepared.reviews[0]
            .tasks
            .iter()
            .map(|made| made.task.id.clone())
            .collect::<Vec<_>>()[..]
    );
    // 14 days before the first exam (by time, not by order), 00:00 in Seoul.
    assert_eq!(
        prepared.horizon,
        PlanHorizon {
            start: instant("2026-12-06T15:00:00Z"),
            end: late.start_at,
        }
    );

    // A day the user names, at 00:00 in the zone of the available hours.
    let first = exam(
        &test,
        "해석학",
        "2026-12-21T01:00:00Z",
        "2026-12-21T02:00:00Z",
    );
    let named = starting(&test, vec![ask(&first, 60)], "2026-12-01").unwrap();
    assert_eq!(named.horizon.start, instant("2026-11-30T15:00:00Z"));
    assert_eq!(named.horizon.end, first.start_at);
    // The exam's own day is early enough when it starts later that day.
    let same_day = exam(
        &test,
        "위상수학",
        "2026-12-21T01:00:00Z",
        "2026-12-21T02:00:00Z",
    );
    let on_the_day = starting(&test, vec![ask(&same_day, 60)], "2026-12-21").unwrap();
    assert_eq!(on_the_day.horizon.start, instant("2026-12-20T15:00:00Z"));
    // A day already past starts now.
    let soon = exam(
        &test,
        "대수학",
        "2026-12-21T01:00:00Z",
        "2026-12-21T02:00:00Z",
    );
    let past = starting(&test, vec![ask(&soon, 60)], "2026-11-01").unwrap();
    assert_eq!(
        past.horizon.start,
        Instant::from_epoch_ms(NOW_MS + MINUTE_MS).unwrap()
    );

    // In UTC hours, midnight is UTC's.
    let utc = new_app();
    put_hours(&utc, "UTC");
    let abroad = exam(
        &utc,
        "Optics",
        "2026-12-21T01:00:00Z",
        "2026-12-21T02:00:00Z",
    );
    let in_utc = starting(&utc, vec![ask(&abroad, 60)], "2026-12-01").unwrap();
    assert_eq!(in_utc.horizon.start, instant("2026-12-01T00:00:00Z"));
    // The goal's day is the exam's own day on its own clock (Seoul).
    let midnight = exam(
        &utc,
        "Acoustics",
        "2026-12-21T16:00:00Z",
        "2026-12-21T17:00:00Z",
    );
    let by_its_clock = prepare(&utc, vec![ask(&midnight, 60)]).unwrap();
    assert_eq!(
        by_its_clock.reviews[0].goal.target_date,
        CalendarDate::parse("2026-12-22")
    );
}

#[test]
fn a_template_shares_the_study_time_in_proportion_to_its_steps() {
    let test = new_app();
    put_hours(&test, "Asia/Seoul");
    // Listed out of order: s4 waits for s2 and s3, both wait for s1.
    let template = seed_template(
        &test,
        vec![
            step("s1", "자료 모으기", 45, &[], false),
            step("s4", "마무리", 15, &["s2", "s3"], false),
            step("s2", "요약 노트 쓰기", 90, &["s1"], false),
            step("s3", "기출 풀기", 30, &["s1"], true),
        ],
    );
    let algebra = exam_on(&test, "선형대수", 20);
    let prepared = prepare(&test, vec![with_template(&algebra, 330, &template)]).unwrap();
    let review = &prepared.reviews[0];
    // In step order, whatever order the template lists them in.
    assert_eq!(
        titles(review),
        [
            "선형대수 자료 모으기",
            "선형대수 요약 노트 쓰기",
            "선형대수 기출 풀기",
            "선형대수 마무리"
        ]
    );
    // 66 grid steps over 45:90:30:15 = 16.5, 33, 11, 5.5: the earlier half
    // gets the spare step.
    assert_eq!(p50s(review), [85, 165, 55, 25]);
    assert_eq!(p50s(review).iter().sum::<u32>(), 330);
    // Every step may be split, whatever the template said: the study time
    // no longer fits its sizes.
    assert!(review.tasks.iter().all(|made| made.task.splittable));
    let ids: Vec<&Id> = review.tasks.iter().map(|made| &made.task.id).collect();
    assert!(review.tasks[0].task.depends_on.is_empty());
    assert_eq!(review.tasks[1].task.depends_on, [ids[0].clone()]);
    assert_eq!(review.tasks[2].task.depends_on, [ids[0].clone()]);
    assert_eq!(
        review.tasks[3].task.depends_on,
        [ids[1].clone(), ids[2].clone()]
    );
    let description = review.tasks[1].task.description.as_deref().unwrap();
    assert_eq!(
        description,
        "목표: 선형대수 시험 준비\n\n요약 노트 쓰기 결과\n\n완료 기준: 요약 노트 쓰기 끝"
    );
    assert_eq!(review.goal.title, "선형대수 시험 준비");

    // The shares always add up to the study time.
    for (day, minutes) in [(21, 60), (22, 125), (23, 1_000), (24, 6_000)] {
        let other = exam_on(&test, "선형대수", day);
        let prepared = prepare(&test, vec![with_template(&other, minutes, &template)]).unwrap();
        let shares = p50s(&prepared.reviews[0]);
        assert_eq!(
            i64::from(shares.iter().sum::<u32>()),
            minutes,
            "{minutes}: {shares:?}"
        );
        assert!(shares.iter().all(|share| *share >= ESTIMATE_GRID_MINUTES));
    }
    // Template and outline mix in one request.
    let (one, two) = (exam_on(&test, "물리", 25), exam_on(&test, "화학", 26));
    let mixed = prepare(
        &test,
        vec![with_template(&one, 60, &template), ask(&two, 60)],
    )
    .unwrap();
    assert_eq!(mixed.reviews[0].tasks.len(), 4);
    assert_eq!(mixed.reviews[1].tasks.len(), 3);
    assert_eq!(mixed.task_ids().len(), 7);
}

#[test]
fn the_plan_of_the_prepared_tasks_holds_only_blocks_before_each_exam() {
    let test = new_app();
    put_hours(&test, "Asia/Seoul");
    // Friday 13 November 10:00–12:00 and Tuesday 17 November 14:00–15:30 in
    // Seoul; now is Tuesday 10 November, 09:00.
    let structures = exam(
        &test,
        "자료구조",
        "2026-11-13T01:00:00Z",
        "2026-11-13T03:00:00Z",
    );
    let algebra = exam(
        &test,
        "선형대수",
        "2026-11-17T05:00:00Z",
        "2026-11-17T06:30:00Z",
    );
    let prepared = prepare(&test, vec![ask(&algebra, 480), ask(&structures, 600)]).unwrap();
    let view = run(&test, |unit| {
        plans::create(
            unit,
            &PlanCreate {
                scope: PlanScope::Tasks(prepared.task_ids()),
                horizon_start: prepared.horizon.start.to_rfc3339(),
                horizon_end: prepared.horizon.end.to_rfc3339(),
                policies: None,
            },
        )
    })
    .unwrap();
    assert!(!view.candidates.is_empty());
    for candidate in &view.candidates {
        assert!(candidate.feasible, "{:?}", candidate.explanation);
        for review in &prepared.reviews {
            let exam = &review.exam;
            let mut spans: Vec<(Instant, Instant)> = Vec::new();
            for made in &review.tasks {
                let blocks: Vec<&PlanBlock> = candidate
                    .blocks
                    .iter()
                    .filter(|block| block.task_id == made.task.id)
                    .collect();
                assert!(!blocks.is_empty(), "{}", made.task.title);
                let minutes: i64 = blocks
                    .iter()
                    .map(|block| (block.end_at.epoch_ms() - block.start_at.epoch_ms()) / MINUTE_MS)
                    .sum();
                assert_eq!(minutes, i64::from(made.estimate.p50_minutes));
                for block in &blocks {
                    assert!(
                        block.end_at <= exam.start_at,
                        "{block:?} after {}",
                        exam.title
                    );
                    assert!(block.start_at >= prepared.horizon.start);
                }
                let first = blocks.iter().map(|block| block.start_at).min().unwrap();
                let last = blocks.iter().map(|block| block.end_at).max().unwrap();
                spans.push((first, last));
            }
            // Concepts, then problems, then the final review.
            for pair in spans.windows(2) {
                assert!(pair[0].1 <= pair[1].0, "{:?}", candidate.policy);
            }
        }
        for block in &candidate.blocks {
            for exam in [&structures, &algebra] {
                assert!(!overlaps(block, exam.start_at, exam.end_at), "{block:?}");
            }
        }
    }
}

#[test]
fn an_exam_with_a_live_active_preparation_is_refused_and_nothing_is_written() {
    let test = new_app();
    put_hours(&test, "Asia/Seoul");
    let structures = exam_on(&test, "자료구조", 13);
    let fresh = exam_on(&test, "운영체제", 16);
    assert_eq!(
        read(&test, |unit| prepared_goal(unit, &structures.id)),
        None
    );
    let first = prepare(&test, vec![ask(&structures, 300)]).unwrap();
    let before = written(&test);
    for exams in [
        vec![ask(&structures, 300)],
        // The exam that could be prepared is not written either.
        vec![ask(&fresh, 300), ask(&structures, 120)],
    ] {
        let refused = prepare(&test, exams).unwrap_err();
        assert_eq!(
            domain(&refused),
            &DomainError::IllegalTransition(EXAM_PREPARED_REASON.into())
        );
        assert_eq!(domain(&refused).code(), ProblemCode::IllegalTransition);
        assert_eq!(written(&test), before);
    }
    assert_eq!(read(&test, |unit| prepared_goal(unit, &fresh.id)), None);

    // A completed preparation no longer counts: the new one is the exam's.
    execute(
        &test,
        "UPDATE goal SET status = 'completed', version = version + 1 WHERE id = ?1",
        &first.reviews[0].goal.id,
    );
    let again = prepare(&test, vec![ask(&structures, 120)]).unwrap();
    assert_ne!(again.reviews[0].goal.id, first.reviews[0].goal.id);
    let summary = read(&test, |unit| prepared_goal(unit, &structures.id)).unwrap();
    assert_eq!(summary.goal.id, again.reviews[0].goal.id);
    assert_eq!(summary.task_ids, again.task_ids());
    // So does an archived or deleted one.
    execute(
        &test,
        "UPDATE goal SET status = 'archived' WHERE id = ?1",
        &again.reviews[0].goal.id,
    );
    let third = prepare(&test, vec![ask(&structures, 60)]).unwrap();
    execute(
        &test,
        "UPDATE goal SET deleted_at = 1 WHERE id = ?1",
        &third.reviews[0].goal.id,
    );
    assert_eq!(
        read(&test, |unit| prepared_goal(unit, &structures.id)),
        None
    );
    prepare(&test, vec![ask(&structures, 60)]).unwrap();
    assert_eq!(read(&test, |unit| prepared_goal(unit, &id(0x77))), None);
}

#[test]
fn a_request_of_the_wrong_shape_is_refused_before_any_lookup() {
    let test = new_app();
    put_hours(&test, "Asia/Seoul");
    let structures = exam_on(&test, "자료구조", 13);
    let algebra = exam_on(&test, "선형대수", 17);
    let unknown = ExamReviewInput {
        exam_id: id(0x77),
        study_minutes: 7,
        template_id: None,
    };
    let before = written(&test);
    let cases: Vec<(ExamReviewRequest, &str)> = vec![
        (request(Vec::new()), "/exams"),
        (
            request((0..13).map(|_| ask(&structures, 60)).collect()),
            "/exams",
        ),
        (request(vec![ask(&structures, 25)]), "/exams/0/studyMinutes"),
        (request(vec![ask(&structures, 62)]), "/exams/0/studyMinutes"),
        (
            request(vec![ask(&structures, 6_005)]),
            "/exams/0/studyMinutes",
        ),
        (
            request(vec![ask(&structures, 60), ask(&algebra, -60)]),
            "/exams/1/studyMinutes",
        ),
        (
            request(vec![
                ask(&structures, 60),
                ask(&algebra, 60),
                ask(&structures, 90),
            ]),
            "/exams/2/examId",
        ),
        (
            ExamReviewRequest {
                exams: vec![ask(&structures, 60)],
                start_date: Some("2026-02-30".into()),
            },
            "/startDate",
        ),
        // The shape before the unknown exam.
        (request(vec![unknown]), "/exams/0/studyMinutes"),
    ];
    for (asked, path) in cases {
        let refused = run(&test, |unit| prepare_reviews(unit, &asked)).unwrap_err();
        assert_eq!(paths(&refused), [path], "{asked:?}");
    }
    assert_eq!(written(&test), before);
}

#[test]
fn exams_templates_and_days_are_looked_up_in_order_and_refused_without_writing() {
    let test = new_app();
    put_hours(&test, "Asia/Seoul");
    let structures = exam_on(&test, "자료구조", 13);
    let meeting = commitment(
        &test,
        CommitmentKind::Appointment,
        "동아리",
        "2026-11-14T01:00:00Z",
        "2026-11-14T02:00:00Z",
    );
    let started = exam(
        &test,
        "기초",
        "2026-11-09T01:00:00Z",
        "2026-11-09T02:00:00Z",
    );
    let deleted = exam_on(&test, "철학", 18);
    run(&test, |unit| {
        commitments::delete(unit, &deleted.id, deleted.version)
    })
    .unwrap();
    let dozen = seed_template(
        &test,
        (1..=12)
            .map(|number| {
                let key = format!("s{number}");
                step(&key, &format!("단계 {number}"), 30, &[], true)
            })
            .collect(),
    );
    let gone = seed_template(&test, vec![step("s1", "단계", 30, &[], true)]);
    execute(
        &test,
        "UPDATE task_template SET deleted_at = 1 WHERE id = ?1",
        &gone,
    );
    let empty = seed_template(&test, Vec::new());
    let before = written(&test);

    let unknown = ExamReviewInput {
        exam_id: id(0x77),
        study_minutes: 60,
        template_id: None,
    };
    for exams in [vec![unknown], vec![ask(&deleted, 60)]] {
        let refused = prepare(&test, exams).unwrap_err();
        assert_eq!(not_found(&refused), "commitment");
    }
    for (exams, path) in [
        (vec![ask(&meeting, 60)], "/exams/0/examId"),
        (vec![ask(&started, 60)], "/exams/0/examId"),
        (
            vec![ask(&structures, 60), ask(&meeting, 60)],
            "/exams/1/examId",
        ),
        (
            vec![with_template(&structures, 55, &dozen)],
            "/exams/0/studyMinutes",
        ),
        (
            vec![with_template(&structures, 60, &empty)],
            "/exams/0/templateId",
        ),
    ] {
        let refused = prepare(&test, exams).unwrap_err();
        assert_eq!(paths(&refused), [path]);
    }
    for template in [id(0x78), gone] {
        let refused = prepare(&test, vec![with_template(&structures, 60, &template)]).unwrap_err();
        assert_eq!(not_found(&refused), "task template");
    }

    // More tasks than one plan holds: nine exams of twelve steps.
    let nine: Vec<ExamReviewInput> = (20..29)
        .map(|day| with_template(&exam_on(&test, "과목", day), 60, &dozen))
        .collect();
    let refused = prepare(&test, nine.clone()).unwrap_err();
    assert_eq!(paths(&refused), ["/exams"]);

    // Study must start before the first exam.
    let refused = starting(&test, vec![ask(&structures, 60)], "2026-11-14").unwrap_err();
    assert_eq!(paths(&refused), ["/startDate"]);
    // And end within 366 days of its start.
    let far = exam(
        &test,
        "졸업 시험",
        "2027-11-30T01:00:00Z",
        "2027-11-30T02:00:00Z",
    );
    let refused = prepare(&test, vec![ask(&structures, 60), ask(&far, 60)]).unwrap_err();
    assert_eq!(paths(&refused), ["/exams"]);
    let refused = starting(
        &test,
        vec![ask(&structures, 60), ask(&far, 60)],
        "2026-11-11",
    )
    .unwrap_err();
    assert_eq!(paths(&refused), ["/startDate"]);
    assert_eq!(written(&test), before);

    // Eight of the nine fit one plan (96 tasks).
    let eight = prepare(&test, nine[..8].to_vec()).unwrap();
    assert_eq!(eight.task_ids().len(), 96);
    let far_alone = prepare(&test, vec![ask(&far, 60)]).unwrap();
    assert_eq!(far_alone.horizon.end, far.start_at);
}

#[test]
fn a_failed_write_leaves_nothing_even_when_the_caller_commits() {
    let test = new_app();
    put_hours(&test, "Asia/Seoul");
    let structures = exam_on(&test, "자료구조", 13);
    let algebra = exam_on(&test, "선형대수", 17);
    let before = written(&test);
    // A storage failure in the second exam: its first estimate.
    test.app
        .store()
        .write(|transaction| -> Result<(), StoreError> {
            transaction.execute_batch(
                "CREATE TEMP TRIGGER fail_fourth_estimate BEFORE INSERT ON estimate
                 WHEN (SELECT count(*) FROM estimate) = 3
                 BEGIN SELECT RAISE(ABORT, 'injected'); END;",
            )?;
            Ok(())
        })
        .unwrap();
    let asked = request(vec![ask(&structures, 120), ask(&algebra, 120)]);
    test.clock.advance_ms(1);
    let outcome = test
        .app
        .store()
        .write(|transaction| -> Result<_, StoreError> {
            let unit = Unit {
                connection: transaction,
                clock: test.clock.as_ref(),
                ids: test.ids(),
            };
            // The caller ignores the failure and commits.
            Ok(prepare_reviews(&unit, &asked))
        })
        .unwrap();
    assert!(matches!(outcome, Err(AppError::Store(_))), "{outcome:?}");
    assert_eq!(written(&test), before);
    assert_eq!(
        read(&test, |unit| prepared_goal(unit, &structures.id)),
        None
    );

    test.app
        .store()
        .write(|transaction| -> Result<(), StoreError> {
            Ok(transaction.execute_batch("DROP TRIGGER temp.fail_fourth_estimate")?)
        })
        .unwrap();
    let prepared = run(&test, |unit| prepare_reviews(unit, &asked)).unwrap();
    assert_eq!(prepared.task_ids().len(), 6);
    assert_eq!(written(&test)[0], before[0] + 2);
}

#[test]
fn the_owner_locale_sets_the_words_and_a_long_course_is_cut() {
    let test = new_app();
    put_hours(&test, "Asia/Seoul");
    let owner = read(&test, crate::settings::owner);
    run(&test, |unit| {
        crate::settings::update(
            unit,
            &crate::settings::SettingsPatch {
                locale: Some("en-US".into()),
                ..crate::settings::SettingsPatch::default()
            },
            owner.version,
        )
    })
    .unwrap();
    let optics = exam_on(&test, "Optics", 13);
    let prepared = prepare(&test, vec![ask(&optics, 60)]).unwrap();
    let review = &prepared.reviews[0];
    assert_eq!(review.goal.title, "Optics exam prep");
    assert_eq!(
        titles(review),
        [
            "Optics concept review",
            "Optics practice problems",
            "Optics final review"
        ]
    );
    let description = review.tasks[0].task.description.as_deref().unwrap();
    assert!(
        description.starts_with("Goal: Optics exam prep\n\n"),
        "{description}"
    );

    let long = "가".repeat(200);
    let course = exam_on(&test, &long, 16);
    let prepared = prepare(&test, vec![ask(&course, 60)]).unwrap();
    let review = &prepared.reviews[0];
    assert!(review.goal.title.ends_with(" exam prep"));
    assert_eq!(review.goal.title.encode_utf16().count(), 200);
    for made in &review.tasks {
        assert!(made.task.title.encode_utf16().count() <= 200);
        assert!(made.task.title.starts_with("가가가"));
    }
    assert!(review.tasks[2].task.title.ends_with(" final review"));
}
