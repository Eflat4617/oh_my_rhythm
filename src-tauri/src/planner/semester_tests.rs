//! The term commands (PHASE4-PLAN B16, DECISIONS D38): terms and their
//! timetables through the commands, the classes the timetable writes, the
//! 학기 settings, the extensions each write waits for, stale versions and
//! refusals in Korean, and the fork's fields of an appointment.
use std::sync::Arc;

use serde_json::{json, Value};

use super::commands::{
    create_commitment, create_term, delete_commitment, delete_term, get_availability,
    get_timetable, list_commitments, list_term_commitments, list_terms, put_timetable,
    save_semester_settings, semester_settings, update_commitment, update_term,
};
use super::error::PlannerError;
use super::model::{
    PlannerCommitment, PlannerCommitmentCreate, PlannerCommitmentPage, PlannerCommitmentPatch,
    PlannerCommitmentQuery, PlannerSemesterSettings, PlannerTerm, PlannerTermCreate,
    PlannerTermPatch, PlannerTimetable, PlannerTimetableRowInput,
};
use crate::storage::planner::{temp_planner_store, TestClock};
use crate::storage::Store;

/// An id no term or appointment has.
const NOBODY: &str = "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55";
const OFF: &str = "학기 확장 기능이 꺼져 있습니다.";
const STALE: &str = "그사이 다른 곳에서 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요.";
const NO_TERM: &str = "학기를 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.";
const TIMETABLE_ONLY: &str =
    "시간표 수업의 요일·시각과 학기는 바꿀 수 없습니다. 설정 › 학기의 시간표에서 바꿔 주세요.";

fn from<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap()
}

/// A store with the planner and the 학기 extension on; the planner clock
/// reads 2026-11-13T12:00Z and the hours are in Seoul.
fn on() -> (tempfile::TempDir, Store, Arc<TestClock>) {
    let (directory, store, clock) = temp_planner_store();
    store.set_enabled("planner", true).unwrap();
    store.set_enabled("semester", true).unwrap();
    (directory, store, clock)
}

fn term(store: &Store, value: Value) -> Result<PlannerTerm, PlannerError> {
    create_term(store, &from::<PlannerTermCreate>(value))
}

/// 2027 spring: Tuesday 2 March to Saturday 19 June.
fn spring(store: &Store) -> PlannerTerm {
    term(
        store,
        json!({ "title": "2027년 1학기", "start_date": "2027-03-02", "end_date": "2027-06-19" }),
    )
    .unwrap()
}

fn put(
    store: &Store,
    term_id: &str,
    version: u32,
    rows: Value,
) -> Result<PlannerTimetable, PlannerError> {
    put_timetable(
        store,
        term_id,
        &from::<Vec<PlannerTimetableRowInput>>(rows),
        version,
    )
}

/// Data structures on Mondays and Wednesdays, 10:30–11:45, with its place and
/// course key.
fn lecture() -> Value {
    json!({
        "title": "자료구조", "weekdays": [1, 3], "start": "10:30", "end": "11:45",
        "location": "AS관 501", "course_key": "A1B2"
    })
}

fn appointment(store: &Store, value: Value) -> Result<PlannerCommitment, PlannerError> {
    create_commitment(store, &from::<PlannerCommitmentCreate>(value))
}

fn exam(term_id: &str) -> Value {
    json!({
        "title": "자료구조 중간고사", "start_at": "2027-04-20T10:00:00+09:00",
        "end_at": "2027-04-20T12:00:00+09:00", "time_zone": "Asia/Seoul",
        "kind": "exam", "term_id": term_id, "course_key": "A1B2", "location": "AS관 501"
    })
}

fn patch(
    store: &Store,
    commitment: &PlannerCommitment,
    value: Value,
) -> Result<PlannerCommitment, PlannerError> {
    update_commitment(
        store,
        &commitment.id,
        &from::<PlannerCommitmentPatch>(value),
        commitment.version,
    )
}

fn window(store: &Store, from_at: &str, to: &str) -> PlannerCommitmentPage {
    list_commitments(
        store,
        &from::<PlannerCommitmentQuery>(json!({ "from": from_at, "to": to })),
    )
    .unwrap()
}

fn hours_version(store: &Store) -> u32 {
    get_availability(store).unwrap().version
}

fn issue(error: &PlannerError) -> (&str, &str, &str) {
    assert_eq!(error.issues.len(), 1, "{error:?}");
    (
        error.code,
        error.issues[0].path.as_str(),
        error.issues[0].message.as_str(),
    )
}

fn refusal(error: &PlannerError) -> (&str, &str) {
    (error.code, error.message.as_str())
}

#[test]
fn a_timetable_writes_weekly_classes_that_end_with_the_term() {
    let (_directory, store, _clock) = on();
    let spring = spring(&store);
    assert_eq!(
        serde_json::to_value(&spring).unwrap(),
        json!({
            "id": spring.id,
            "title": "2027년 1학기",
            "start_date": "2027-03-02",
            "end_date": "2027-06-19",
            "version": 1,
            "created_at": "2026-11-13T12:00:00.000Z",
            "updated_at": "2026-11-13T12:00:00.000Z"
        })
    );
    assert_eq!(list_terms(&store).unwrap(), std::slice::from_ref(&spring));
    assert_eq!(hours_version(&store), 1, "a term alone blocks no time");

    let timetable = put(
        &store,
        &spring.id,
        spring.version,
        json!([lecture(), { "title": "운영체제", "weekdays": [2], "start": "15:00", "end": "16:15" }]),
    )
    .unwrap();
    assert_eq!(timetable.term.version, 2);
    let first = &timetable.rows[0];
    assert_eq!(
        serde_json::to_value(first).unwrap(),
        json!({
            "id": first.commitment.id,
            "title": "자료구조",
            // The first Monday or Wednesday on or after the first day.
            "start_at": "2027-03-03T01:30:00.000Z",
            "end_at": "2027-03-03T02:45:00.000Z",
            "time_zone": "Asia/Seoul",
            "rrule": "FREQ=WEEKLY;BYDAY=MO,WE;UNTIL=20270619",
            "source": "manual",
            "kind": "class",
            "term_id": spring.id,
            "course_key": "A1B2",
            "location": "AS관 501",
            "version": 1,
            "created_at": "2026-11-13T12:00:00.000Z",
            "updated_at": "2026-11-13T12:00:00.000Z",
            "weekdays": [1, 3],
            "start": "10:30",
            "end": "11:45"
        })
    );
    let second = &timetable.rows[1];
    assert_eq!(
        (
            second.commitment.start_at.as_str(),
            second.commitment.rrule.as_deref(),
            second.commitment.location.as_deref(),
            second.commitment.course_key.as_deref(),
        ),
        (
            "2027-03-02T06:00:00.000Z",
            Some("FREQ=WEEKLY;BYDAY=TU;UNTIL=20270619"),
            None,
            None
        )
    );
    assert_eq!(hours_version(&store), 2, "the classes block their time");
    assert_eq!(get_timetable(&store, &spring.id).unwrap(), timetable);

    // The classes are appointments every reader of them sees, until the
    // term's last day and no further.
    let occurrences = |from_at: &str, to: &str| -> Vec<(String, usize)> {
        window(&store, from_at, to)
            .items
            .iter()
            .map(|item| (item.commitment.title.clone(), item.occurrences.len()))
            .collect()
    };
    assert_eq!(
        occurrences("2027-03-01T00:00:00+09:00", "2027-03-09T00:00:00+09:00"),
        [("자료구조".to_owned(), 2), ("운영체제".to_owned(), 1)]
    );
    assert_eq!(
        occurrences("2027-06-14T00:00:00+09:00", "2027-06-28T00:00:00+09:00"),
        [("자료구조".to_owned(), 2), ("운영체제".to_owned(), 1)]
    );

    // The rows sent back unchanged keep their classes' versions; the term's
    // version moves with every accepted timetable.
    let resend = |timetable: &PlannerTimetable| -> Value {
        Value::Array(
            timetable
                .rows
                .iter()
                .map(|row| {
                    json!({
                        "id": row.commitment.id, "version": row.commitment.version,
                        "title": row.commitment.title, "weekdays": row.weekdays,
                        "start": row.start, "end": row.end,
                        "location": row.commitment.location,
                        "course_key": row.commitment.course_key
                    })
                })
                .collect(),
        )
    };
    let same = put(
        &store,
        &spring.id,
        timetable.term.version,
        resend(&timetable),
    )
    .unwrap();
    assert_eq!(same.term.version, 3);
    assert_eq!(same.rows, timetable.rows);
    assert_eq!(hours_version(&store), 2, "no class changed");

    // A changed row is a new version of its class, a row left out deletes
    // its class.
    let mut kept = resend(&same)[0].clone();
    kept["location"] = json!("J관 201");
    let changed = put(&store, &spring.id, same.term.version, json!([kept])).unwrap();
    assert_eq!(changed.term.version, 4);
    assert_eq!(changed.rows.len(), 1);
    assert_eq!(
        (
            changed.rows[0].commitment.id.as_str(),
            changed.rows[0].commitment.version,
            changed.rows[0].commitment.location.as_deref()
        ),
        (first.commitment.id.as_str(), 2, Some("J관 201"))
    );
    assert_eq!(hours_version(&store), 3);
    let listed = list_term_commitments(&store, &spring.id).unwrap();
    assert_eq!(listed, [changed.rows[0].commitment.clone()]);
    // An empty timetable deletes every class.
    let emptied = put(&store, &spring.id, changed.term.version, json!([])).unwrap();
    assert!(emptied.rows.is_empty());
    assert!(list_term_commitments(&store, &spring.id)
        .unwrap()
        .is_empty());
}

#[test]
fn moving_the_terms_days_moves_its_classes() {
    let (_directory, store, _clock) = on();
    let spring = spring(&store);
    let timetable = put(
        &store,
        &spring.id,
        spring.version,
        json!([{ "title": "선형대수", "weekdays": [1], "start": "09:00", "end": "10:15" }]),
    )
    .unwrap();
    let class = timetable.rows[0].commitment.clone();
    assert_eq!(class.start_at, "2027-03-08T00:00:00.000Z");
    assert_eq!(hours_version(&store), 2);

    let moved = update_term(
        &store,
        &spring.id,
        &from::<PlannerTermPatch>(json!({ "start_date": "2027-03-01", "end_date": "2027-06-25" })),
        timetable.term.version,
    )
    .unwrap();
    assert_eq!(
        (
            moved.start_date.as_str(),
            moved.end_date.as_str(),
            moved.version
        ),
        ("2027-03-01", "2027-06-25", 3)
    );
    let row = get_timetable(&store, &spring.id).unwrap().rows[0].clone();
    assert_eq!(
        (
            row.commitment.id.as_str(),
            row.commitment.start_at.as_str(),
            row.commitment.rrule.as_deref(),
            row.commitment.version
        ),
        (
            class.id.as_str(),
            "2027-03-01T00:00:00.000Z",
            Some("FREQ=WEEKLY;BYDAY=MO;UNTIL=20270625"),
            2
        )
    );
    assert_eq!(hours_version(&store), 3, "the classes moved");

    // A new title leaves the classes as they are.
    let renamed = update_term(
        &store,
        &spring.id,
        &from::<PlannerTermPatch>(json!({ "title": "봄 학기" })),
        moved.version,
    )
    .unwrap();
    assert_eq!((renamed.title.as_str(), renamed.version), ("봄 학기", 4));
    assert_eq!(get_timetable(&store, &spring.id).unwrap().rows, [row]);
    assert_eq!(hours_version(&store), 3);
}

#[test]
fn deleting_a_term_deletes_its_classes_and_exams() {
    let (_directory, store, _clock) = on();
    let spring = spring(&store);
    let timetable = put(&store, &spring.id, spring.version, json!([lecture()])).unwrap();
    let midterm = appointment(&store, exam(&spring.id)).unwrap();
    let listed = list_term_commitments(&store, &spring.id).unwrap();
    assert_eq!(
        listed
            .iter()
            .map(|commitment| commitment.kind)
            .collect::<Vec<_>>(),
        ["class", "exam"]
    );
    let before = hours_version(&store);

    let stale = delete_term(&store, &spring.id, spring.version).unwrap_err();
    assert_eq!(refusal(&stale), ("version_conflict", STALE));
    assert_eq!(list_term_commitments(&store, &spring.id).unwrap(), listed);

    delete_term(&store, &spring.id, timetable.term.version).unwrap();
    assert!(list_terms(&store).unwrap().is_empty());
    assert_eq!(hours_version(&store), before + 1);
    for gone in [
        get_timetable(&store, &spring.id).unwrap_err(),
        list_term_commitments(&store, &spring.id).unwrap_err(),
        update_term(
            &store,
            &spring.id,
            &from::<PlannerTermPatch>(json!({ "title": "x" })),
            timetable.term.version,
        )
        .unwrap_err(),
        delete_term(&store, &spring.id, timetable.term.version).unwrap_err(),
    ] {
        assert_eq!(refusal(&gone), ("not_found", NO_TERM));
    }
    assert!(window(
        &store,
        "2027-04-01T00:00:00+09:00",
        "2027-05-01T00:00:00+09:00"
    )
    .items
    .is_empty());
    let deleted_exam = delete_commitment(&store, &midterm.id, midterm.version).unwrap_err();
    assert_eq!(deleted_exam.code, "not_found");
}

#[test]
fn term_writes_wait_for_both_extensions_but_reads_do_not() {
    let (_directory, store, _clock) = temp_planner_store();
    let input =
        json!({ "title": "2027년 1학기", "start_date": "2027-03-02", "end_date": "2027-06-19" });
    let planner_off = term(&store, input.clone()).unwrap_err();
    assert_eq!(
        refusal(&planner_off),
        ("forbidden", "계획 확장 기능이 꺼져 있습니다.")
    );
    store.set_enabled("planner", true).unwrap();
    assert_eq!(
        refusal(&term(&store, input.clone()).unwrap_err()),
        ("forbidden", OFF)
    );
    let settings = PlannerSemesterSettings {
        calendar_view: false,
        exam_prep: false,
        overload_alerts: true,
    };
    assert_eq!(
        refusal(&save_semester_settings(&store, settings).unwrap_err()),
        ("forbidden", OFF)
    );
    assert!(list_terms(&store).unwrap().is_empty());

    store.set_enabled("semester", true).unwrap();
    let spring = term(&store, input).unwrap();
    let timetable = put(&store, &spring.id, spring.version, json!([lecture()])).unwrap();
    let midterm = appointment(&store, exam(&spring.id)).unwrap();
    store.set_enabled("semester", false).unwrap();

    let refused = [
        update_term(
            &store,
            &spring.id,
            &from::<PlannerTermPatch>(json!({ "title": "봄" })),
            timetable.term.version,
        )
        .unwrap_err(),
        delete_term(&store, &spring.id, timetable.term.version).unwrap_err(),
        put(&store, &spring.id, timetable.term.version, json!([])).unwrap_err(),
        save_semester_settings(&store, settings).unwrap_err(),
    ];
    for error in &refused {
        assert_eq!(refusal(error), ("forbidden", OFF));
    }
    // Reads go on, and nothing moved.
    assert_eq!(get_timetable(&store, &spring.id).unwrap(), timetable);
    assert_eq!(
        list_terms(&store).unwrap(),
        std::slice::from_ref(&timetable.term)
    );
    assert_eq!(list_term_commitments(&store, &spring.id).unwrap().len(), 2);
    assert_eq!(
        semester_settings(&store).unwrap(),
        PlannerSemesterSettings {
            calendar_view: true,
            exam_prep: true,
            overload_alerts: false
        }
    );
    // Classes and exams stay appointments the planner can rename or delete
    // with the 학기 extension off (PHASE4-PLAN R11).
    let class = timetable.rows[0].commitment.clone();
    let renamed = patch(&store, &class, json!({ "title": "자료구조(분반 2)" })).unwrap();
    assert_eq!(renamed.version, 2);
    delete_commitment(&store, &midterm.id, midterm.version).unwrap();
    assert_eq!(
        list_term_commitments(&store, &spring.id).unwrap(),
        [renamed]
    );

    // With both off the planner speaks first.
    store.set_enabled("planner", false).unwrap();
    let both_off = delete_term(&store, &spring.id, timetable.term.version).unwrap_err();
    assert_eq!(
        refusal(&both_off),
        ("forbidden", "계획 확장 기능이 꺼져 있습니다.")
    );
}

#[test]
fn stale_versions_and_missing_items_are_refused_in_korean() {
    let (_directory, store, _clock) = on();
    let spring = spring(&store);
    let timetable = put(&store, &spring.id, spring.version, json!([lecture()])).unwrap();
    let class = timetable.rows[0].commitment.clone();
    let midterm = appointment(&store, exam(&spring.id)).unwrap();
    let hours = hours_version(&store);

    let stale_term = update_term(
        &store,
        &spring.id,
        &from::<PlannerTermPatch>(json!({ "title": "옛 판" })),
        spring.version,
    )
    .unwrap_err();
    assert_eq!(refusal(&stale_term), ("version_conflict", STALE));
    let stale_timetable = put(&store, &spring.id, spring.version, json!([])).unwrap_err();
    assert_eq!(refusal(&stale_timetable), ("version_conflict", STALE));

    let mut old_row = lecture();
    old_row["id"] = json!(class.id);
    old_row["version"] = json!(class.version + 1);
    let stale_row = put(&store, &spring.id, timetable.term.version, json!([old_row])).unwrap_err();
    assert_eq!(refusal(&stale_row), ("version_conflict", STALE));

    // An exam of the term, or no appointment at all, is not a row of its
    // timetable.
    for id in [midterm.id.as_str(), NOBODY] {
        let mut row = lecture();
        row["id"] = json!(id);
        row["version"] = json!(1);
        let missing = put(&store, &spring.id, timetable.term.version, json!([row])).unwrap_err();
        assert_eq!(
            refusal(&missing),
            (
                "not_found",
                "시간표에 없는 수업이 들어 있습니다. 시간표를 다시 불러온 뒤 저장해 주세요."
            )
        );
    }

    for missing in [
        get_timetable(&store, NOBODY).unwrap_err(),
        list_term_commitments(&store, NOBODY).unwrap_err(),
        put(&store, NOBODY, 1, json!([])).unwrap_err(),
        update_term(
            &store,
            NOBODY,
            &from::<PlannerTermPatch>(json!({ "title": "x" })),
            1,
        )
        .unwrap_err(),
        appointment(&store, exam(NOBODY)).unwrap_err(),
    ] {
        assert_eq!(refusal(&missing), ("not_found", NO_TERM));
    }
    // Nothing a refusal touched moved.
    assert_eq!(get_timetable(&store, &spring.id).unwrap(), timetable);
    assert_eq!(hours_version(&store), hours);
}

#[test]
fn refused_terms_and_rows_name_the_field_in_korean() {
    let (_directory, store, _clock) = on();
    let spring = spring(&store);
    let with = |field: &str, value: Value| {
        let mut input = json!({ "title": "2027년 2학기", "start_date": "2027-09-01", "end_date": "2027-12-20" });
        input[field] = value;
        term(&store, input).unwrap_err()
    };
    let terms = [
        (
            with("title", json!("가".repeat(41))),
            "/title",
            "학기 이름은 1자에서 40자까지 쓸 수 있습니다.",
        ),
        (
            with("title", json!(" \u{3000} ")),
            "/title",
            "학기 이름은 1자에서 40자까지 쓸 수 있습니다.",
        ),
        (
            with("start_date", json!("2027-9-1")),
            "/start_date",
            "개강일을 확인해 주세요.",
        ),
        (
            with("end_date", json!("2027-12-32")),
            "/end_date",
            "종강일을 확인해 주세요.",
        ),
        (
            with("end_date", json!("2027-09-06")),
            "/end_date",
            "학기는 7일에서 200일 사이로 정해 주세요.",
        ),
        (
            with("end_date", json!("2027-08-31")),
            "/end_date",
            "종강일은 개강일보다 늦어야 합니다.",
        ),
        (
            term(
                &store,
                json!({ "title": "옛 학기", "start_date": "2016-09-01", "end_date": "2016-12-20" }),
            )
            .unwrap_err(),
            "/start_date",
            "10년보다 더 전에 시작하는 학기는 만들 수 없습니다.",
        ),
        (
            term(
                &store,
                json!({ "title": "먼 학기", "start_date": "2036-09-01", "end_date": "2036-12-20" }),
            )
            .unwrap_err(),
            "/end_date",
            "10년보다 더 뒤에 끝나는 학기는 만들 수 없습니다.",
        ),
        (
            with("start_date", json!("2027-06-19")),
            "/start_date",
            "다른 학기와 기간이 겹칩니다. 날짜를 바꿔 주세요.",
        ),
    ];
    for (error, path, message) in &terms {
        assert_eq!(issue(error), ("validation_failed", *path, *message));
    }

    let row = |field: &str, value: Value| {
        let mut row = lecture();
        row[field] = value;
        put(&store, &spring.id, spring.version, json!([row])).unwrap_err()
    };
    let mut named_without_version = lecture();
    named_without_version["id"] = json!(NOBODY);
    let mut twice = lecture();
    twice["id"] = json!(NOBODY);
    twice["version"] = json!(1);
    let rows = [
        (row("title", json!("")), "/rows/0/title", "과목 이름은 1자에서 200자까지 쓸 수 있습니다."),
        (row("title", json!("자료\u{0}구조")), "/rows/0/title", "과목 이름에 쓸 수 없는 문자가 있습니다."),
        (row("weekdays", json!([8])), "/rows/0/weekdays", "요일을 하나 이상, 겹치지 않게 골라 주세요."),
        (row("weekdays", json!([])), "/rows/0/weekdays", "요일을 하나 이상, 겹치지 않게 골라 주세요."),
        (row("weekdays", json!([1, 1])), "/rows/0/weekdays", "요일을 하나 이상, 겹치지 않게 골라 주세요."),
        (row("weekdays", json!([-1])), "/rows/0/weekdays", "요일을 하나 이상, 겹치지 않게 골라 주세요."),
        (row("start", json!("25:00")), "/rows/0/start", "수업 시작 시각을 확인해 주세요."),
        (row("start", json!("24:00")), "/rows/0/start", "수업 시작 시각을 확인해 주세요."),
        (row("end", json!("10:30")), "/rows/0/end", "수업이 끝나는 시각은 시작 시각보다 늦어야 합니다."),
        (row("end", json!("오전")), "/rows/0/end", "수업이 끝나는 시각을 확인해 주세요."),
        (row("location", json!("  ")), "/rows/0/location", "장소는 1자에서 60자까지 쓸 수 있고 빈칸만 쓸 수는 없습니다."),
        (row("location", json!("가".repeat(61))), "/rows/0/location", "장소는 1자에서 60자까지 쓸 수 있고 빈칸만 쓸 수는 없습니다."),
        (row("course_key", json!("A 1")), "/rows/0/course_key", "사이버캠퍼스 강좌 정보가 올바르지 않습니다. 강좌를 다시 골라 주세요."),
        (row("id", json!("nope")), "/rows/0/id", "시간표가 그사이 바뀌었을 수 있습니다. 시간표를 다시 불러온 뒤 저장해 주세요."),
        (
            put(&store, &spring.id, spring.version, json!([named_without_version])).unwrap_err(),
            "/rows/0/version",
            "시간표가 그사이 바뀌었을 수 있습니다. 시간표를 다시 불러온 뒤 저장해 주세요.",
        ),
        (
            put(&store, &spring.id, spring.version, json!([{ "title": "새 과목", "version": 1, "weekdays": [5], "start": "09:00", "end": "10:00" }])).unwrap_err(),
            "/rows/0/version",
            "시간표가 그사이 바뀌었을 수 있습니다. 시간표를 다시 불러온 뒤 저장해 주세요.",
        ),
        (
            put(&store, &spring.id, spring.version, json!([twice.clone(), twice])).unwrap_err(),
            "/rows/1/id",
            "같은 수업이 두 번 들어 있습니다. 시간표를 다시 불러와 주세요.",
        ),
        (
            put(&store, &spring.id, spring.version, Value::Array(vec![lecture(); 61])).unwrap_err(),
            "/rows",
            "시간표에는 수업을 60줄까지 넣을 수 있습니다.",
        ),
        (get_timetable(&store, "nope").unwrap_err(), "term_id", "고른 학기를 찾을 수 없습니다. 다시 골라 주세요."),
    ];
    for (error, path, message) in &rows {
        assert_eq!(
            issue(error),
            ("validation_failed", *path, *message),
            "{error:?}"
        );
    }
    // A version that is no version is refused under its row before the core
    // sees it.
    let mut zero = lecture();
    zero["id"] = json!(NOBODY);
    zero["version"] = json!(0);
    let zero = put(&store, &spring.id, spring.version, json!([zero])).unwrap_err();
    assert_eq!(issue(&zero).1, "/rows/0/version");

    // Every message is Korean, and nothing was written.
    for (error, ..) in terms.iter().chain(rows.iter()) {
        assert!(!error.message.is_ascii(), "{error:?}");
    }
    assert_eq!(list_terms(&store).unwrap(), std::slice::from_ref(&spring));
    assert!(get_timetable(&store, &spring.id).unwrap().rows.is_empty());
    assert_eq!(hours_version(&store), 1);
}

#[test]
fn classes_and_exams_carry_their_fields_through_the_appointment_commands() {
    let (_directory, store, _clock) = on();
    let spring = spring(&store);

    let midterm = appointment(&store, exam(&spring.id)).unwrap();
    assert_eq!(
        serde_json::to_value(&midterm).unwrap(),
        json!({
            "id": midterm.id,
            "title": "자료구조 중간고사",
            "start_at": "2027-04-20T01:00:00.000Z",
            "end_at": "2027-04-20T03:00:00.000Z",
            "time_zone": "Asia/Seoul",
            "rrule": null,
            "source": "manual",
            "kind": "exam",
            "term_id": spring.id,
            "course_key": "A1B2",
            "location": "AS관 501",
            "version": 1,
            "created_at": "2026-11-13T12:00:00.000Z",
            "updated_at": "2026-11-13T12:00:00.000Z"
        })
    );
    assert_eq!(hours_version(&store), 2, "an exam blocks its time");
    // `null` clears a field, an absent one stays.
    let moved = patch(&store, &midterm, json!({ "location": null })).unwrap();
    assert_eq!(
        (
            moved.location.clone(),
            moved.course_key.as_deref(),
            moved.version
        ),
        (None, Some("A1B2"), 2)
    );
    let unterm = patch(&store, &moved, json!({ "term_id": null })).unwrap();
    assert_eq!((unterm.term_id, unterm.kind), (None, "exam"));

    // A make-up class: once, in its term.
    let makeup = appointment(
        &store,
        json!({
            "title": "자료구조 보강", "start_at": "2027-05-08T10:00:00+09:00",
            "end_at": "2027-05-08T11:15:00+09:00", "time_zone": "Asia/Seoul",
            "kind": "class", "term_id": spring.id
        }),
    )
    .unwrap();
    assert_eq!(
        (makeup.kind, makeup.term_id.as_deref(), makeup.rrule),
        ("class", Some(spring.id.as_str()), None)
    );
    // A plain appointment says so.
    let plain = appointment(
        &store,
        json!({
            "title": "면담", "start_at": "2026-11-18T10:00:00+09:00",
            "end_at": "2026-11-18T10:30:00+09:00", "time_zone": "Asia/Seoul"
        }),
    )
    .unwrap();
    assert_eq!(
        (plain.kind, plain.term_id, plain.course_key, plain.location),
        ("appointment", None, None, None)
    );

    let base = || {
        json!({
            "title": "시험", "start_at": "2027-04-21T10:00:00+09:00",
            "end_at": "2027-04-21T12:00:00+09:00", "time_zone": "Asia/Seoul"
        })
    };
    let with = |fields: Value| {
        let mut input = base();
        for (key, value) in fields.as_object().unwrap() {
            input[key] = value.clone();
        }
        appointment(&store, input).unwrap_err()
    };
    let refused = [
        (
            with(json!({ "kind": "lecture" })),
            "/kind",
            "약속의 종류를 확인해 주세요.",
        ),
        (
            with(json!({ "kind": "class" })),
            "/term_id",
            "수업은 학기를 골라야 합니다.",
        ),
        (
            with(json!({ "term_id": spring.id })),
            "/term_id",
            "학기는 수업이나 시험에만 정할 수 있습니다.",
        ),
        (
            with(json!({ "course_key": "A1B2" })),
            "/course_key",
            "강좌는 수업이나 시험에만 연결할 수 있습니다.",
        ),
        (
            with(json!({ "kind": "exam", "course_key": "A 1" })),
            "/course_key",
            "사이버캠퍼스 강좌 정보가 올바르지 않습니다. 강좌를 다시 골라 주세요.",
        ),
        (
            with(json!({ "kind": "exam", "location": "가".repeat(61) })),
            "/location",
            "장소는 1자에서 60자까지 쓸 수 있고 빈칸만 쓸 수는 없습니다.",
        ),
        (
            with(json!({ "kind": "class", "term_id": spring.id, "rrule": "FREQ=WEEKLY;BYDAY=WE" })),
            "/rrule",
            "매주 반복하는 수업은 설정 › 학기의 시간표에 넣어 주세요.",
        ),
        (
            with(json!({ "kind": "exam", "rrule": "FREQ=DAILY;COUNT=2" })),
            "/rrule",
            "시험은 반복할 수 없습니다.",
        ),
        (
            with(json!({ "kind": "exam", "term_id": "nope" })),
            "/term_id",
            "고른 학기를 찾을 수 없습니다. 다시 골라 주세요.",
        ),
    ];
    for (error, path, message) in &refused {
        assert_eq!(
            issue(error),
            ("validation_failed", *path, *message),
            "{error:?}"
        );
    }

    // A timetable class keeps its times, rule, kind and term here; its name
    // and place change like any appointment's.
    let class = put(&store, &spring.id, spring.version, json!([lecture()]))
        .unwrap()
        .rows[0]
        .commitment
        .clone();
    for (change, path) in [
        (
            json!({ "start_at": "2027-03-03T11:00:00+09:00" }),
            "/start_at",
        ),
        (json!({ "rrule": null }), "/rrule"),
        (json!({ "kind": "exam" }), "/kind"),
        (json!({ "term_id": null }), "/term_id"),
        (json!({ "time_zone": "America/New_York" }), "/time_zone"),
    ] {
        let error = patch(&store, &class, change).unwrap_err();
        assert_eq!(issue(&error), ("validation_failed", path, TIMETABLE_ONLY));
    }
    let renamed = patch(
        &store,
        &class,
        json!({ "title": "자료구조(영어)", "location": "J관 201" }),
    )
    .unwrap();
    assert_eq!(
        (
            renamed.title.as_str(),
            renamed.location.as_deref(),
            renamed.rrule.as_deref(),
            renamed.version
        ),
        ("자료구조(영어)", Some("J관 201"), class.rrule.as_deref(), 2)
    );
}

#[test]
fn the_semester_settings_start_with_their_defaults_and_save() {
    let (_directory, store, _clock) = on();
    let defaults = semester_settings(&store).unwrap();
    assert_eq!(
        serde_json::to_value(defaults).unwrap(),
        json!({ "calendar_view": true, "exam_prep": true, "overload_alerts": false })
    );
    let changed: PlannerSemesterSettings =
        from(json!({ "calendar_view": false, "exam_prep": true, "overload_alerts": true }));
    assert_eq!(save_semester_settings(&store, changed).unwrap(), changed);
    assert_eq!(semester_settings(&store).unwrap(), changed);
    // Only the three switches are read.
    assert!(serde_json::from_value::<PlannerSemesterSettings>(
        json!({ "calendar_view": true, "exam_prep": true, "overload_alerts": false, "extra": 1 })
    )
    .is_err());
}
