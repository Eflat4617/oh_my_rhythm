//! The `planner_*` commands below Tauri: payload shapes, the refusal while
//! the extension is off, and the error the frontend reads.
use serde_json::{json, Value};

use super::commands::{
    complete_task, create_task, delete_task, get_availability, list_open_tasks, list_tasks,
    put_availability, update_task,
};
use super::error::PlannerError;
use super::model::{
    PlannerAvailabilityPut, PlannerTask, PlannerTaskCreate, PlannerTaskPatch, PlannerTaskQuery,
};
use crate::storage::planner::temp_planner_store;
use crate::storage::Store;

fn from<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap()
}

fn enabled() -> (tempfile::TempDir, Store) {
    let (directory, store, _clock) = temp_planner_store();
    store.set_enabled("planner", true).unwrap();
    (directory, store)
}

fn create(store: &Store, value: Value) -> Result<PlannerTask, PlannerError> {
    create_task(store, &from::<PlannerTaskCreate>(value))
}

fn list(store: &Store, value: Value) -> Result<super::model::PlannerTaskPage, PlannerError> {
    list_tasks(store, &from::<PlannerTaskQuery>(value))
}

fn hours(value: Value) -> PlannerAvailabilityPut {
    from(value)
}

fn week() -> Value {
    json!({
        "time_zone": "Asia/Seoul",
        "rules": [
            { "weekday": 3, "start_local": "13:00", "end_local": "18:00", "kind": "focus" },
            { "weekday": 1, "start_local": "09:00", "end_local": "12:00", "kind": "work" }
        ],
        "exceptions": [
            { "date": "2026-12-25", "kind": "off" },
            { "date": "2026-12-26", "kind": "extra", "start_local": "10:00", "end_local": "24:00" }
        ],
        "prefs": {
            "max_daily_focus_min": 180, "break_after_min": 50, "break_min": 10,
            "day_start_local": "09:00", "day_end_local": "22:00", "risk_level": "p90"
        }
    })
}

#[test]
fn a_task_round_trips_through_the_snake_case_payload() {
    let (_directory, store) = enabled();
    let task = create(
        &store,
        json!({
            "title": "기말 보고서",
            "description": "3장까지",
            "due_date": "2026-11-20",
            "reminder_minutes": 1440,
            "origin": { "kind": "notice", "reference": ["sogang-academic", "1234"] },
            "session": { "min_minutes": 25, "max_minutes": 90 },
            "priority": 1
        }),
    )
    .unwrap();
    let value = serde_json::to_value(&task).unwrap();
    let inbox = value["project_id"].as_str().unwrap().to_owned();
    assert_eq!(
        value,
        json!({
            "id": task.id,
            "project_id": inbox,
            "title": "기말 보고서",
            "description": "3장까지",
            "status": "todo",
            // The start of the next day in Seoul.
            "due_at": "2026-11-20T15:00:00.000Z",
            "due_all_day": true,
            "due_date": "2026-11-20",
            "reminder_minutes": 1440,
            "origin": { "kind": "notice", "reference": ["sogang-academic", "1234"] },
            // No such notice is kept.
            "document_id": null,
            "splittable": false,
            "session": { "min_minutes": 25, "max_minutes": 90 },
            "priority": 1,
            "depends_on": [],
            // Nobody estimated it.
            "estimate": null,
            "version": 1,
            "created_at": "2026-11-13T12:00:00.000Z",
            "updated_at": "2026-11-13T12:00:00.000Z"
        })
    );

    let timed = create(
        &store,
        json!({ "title": "발표", "due_at": "2026-11-21T09:30:00+09:00", "depends_on": [task.id] }),
    )
    .unwrap();
    assert_eq!(
        (timed.due_at.as_deref(), timed.due_all_day, timed.due_date),
        (Some("2026-11-21T00:30:00.000Z"), false, None)
    );
    assert_eq!(timed.depends_on, std::slice::from_ref(&task.id));
    assert_eq!(timed.reminder_minutes, None);
}

#[test]
fn listing_pages_and_filters_tasks() {
    let (_directory, store) = enabled();
    let first = create(&store, json!({ "title": "하나" })).unwrap();
    let second = create(&store, json!({ "title": "둘", "status": "done" })).unwrap();
    let page = list(&store, json!({ "limit": 1 })).unwrap();
    assert_eq!(page.items, std::slice::from_ref(&first));
    let cursor = page.next_cursor.clone().unwrap();
    let rest = list(&store, json!({ "cursor": cursor, "limit": 1 })).unwrap();
    assert_eq!(rest.items, std::slice::from_ref(&second));
    assert_eq!(rest.next_cursor, None);
    let done = list(&store, json!({ "status": "done" })).unwrap();
    assert_eq!(done.items, [second]);
    let inbox = list(&store, json!({ "project_id": first.project_id })).unwrap();
    assert_eq!(inbox.items.len(), 2);
    assert_eq!(
        list_tasks(&store, &PlannerTaskQuery::default())
            .unwrap()
            .items
            .len(),
        2
    );

    let bad = list(&store, json!({ "status": "later", "project_id": "inbox" })).unwrap_err();
    assert_eq!(bad.code, "validation_failed");
    let paths: Vec<&str> = bad.issues.iter().map(|issue| issue.path.as_str()).collect();
    assert_eq!(paths, ["project_id", "status"]);
    assert_eq!(
        list(&store, json!({ "limit": 0 })).unwrap_err().issues[0].path,
        "limit"
    );
}

#[test]
fn updates_check_the_version_and_null_clears_a_field() {
    let (_directory, store) = enabled();
    let task = create(
        &store,
        json!({ "title": "보고서", "description": "메모", "due_date": "2026-11-20", "reminder_minutes": 0 }),
    )
    .unwrap();
    let patch = |value: Value| from::<PlannerTaskPatch>(value);

    let renamed = update_task(
        &store,
        &task.id,
        &patch(json!({ "title": "최종 보고서" })),
        1,
    )
    .unwrap();
    assert_eq!(renamed.title, "최종 보고서");
    assert_eq!(renamed.version, 2);
    // Absent fields stay as they were.
    assert_eq!(renamed.description.as_deref(), Some("메모"));
    assert_eq!(renamed.due_date.as_deref(), Some("2026-11-20"));

    let stale = update_task(&store, &task.id, &patch(json!({ "title": "옛 판" })), 1).unwrap_err();
    assert_eq!(stale.code, "version_conflict");
    assert!(stale.issues.is_empty());

    // null clears the due, and the reminder with it.
    let cleared = update_task(
        &store,
        &task.id,
        &patch(json!({ "due_date": null, "description": null })),
        2,
    )
    .unwrap();
    assert_eq!(
        (
            cleared.due_at,
            cleared.due_date,
            cleared.reminder_minutes,
            cleared.description
        ),
        (None, None, None, None)
    );

    let refused = update_task(
        &store,
        &task.id,
        &patch(json!({ "reminder_minutes": 10 })),
        3,
    )
    .unwrap_err();
    assert_eq!(refused.code, "validation_failed");
    assert_eq!(refused.issues[0].path, "reminder_minutes");
    assert_eq!(refused.message, "알림은 마감을 정한 뒤에 고를 수 있습니다.");

    let done = complete_task(&store, &task.id, 3).unwrap();
    assert_eq!((done.status, done.version), ("done", 4));
    // Completing a done task changes nothing.
    assert_eq!(complete_task(&store, &task.id, 4).unwrap(), done);

    delete_task(&store, &task.id, 4).unwrap();
    let gone = complete_task(&store, &task.id, 5).unwrap_err();
    assert_eq!(gone.code, "not_found");
    assert_eq!(
        gone.message,
        "할 일을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다."
    );
    assert!(list(&store, json!({})).unwrap().items.is_empty());

    let malformed = delete_task(&store, "42", 1).unwrap_err();
    assert_eq!(
        (malformed.code, malformed.issues[0].path.as_str()),
        ("validation_failed", "id")
    );
    let unversioned = delete_task(&store, &task.id, 0).unwrap_err();
    assert_eq!(unversioned.issues[0].path, "expected_version");
}

#[test]
fn inputs_the_core_cannot_take_are_refused_in_korean() {
    let (_directory, store) = enabled();
    let blank = create(&store, json!({ "title": "   " })).unwrap_err();
    assert_eq!(blank.code, "validation_failed");
    assert_eq!(blank.message, "제목을 입력해 주세요.");
    let both = create(
        &store,
        json!({ "title": "x", "due_at": "2026-11-20T09:00:00Z", "due_date": "2026-11-20" }),
    )
    .unwrap_err();
    assert_eq!(both.issues[0].path, "due_date");
    let origin = create(
        &store,
        json!({ "title": "x", "origin": { "kind": "mail", "reference": ["a"] }, "priority": 9 }),
    )
    .unwrap_err();
    let paths: Vec<&str> = origin
        .issues
        .iter()
        .map(|issue| issue.path.as_str())
        .collect();
    assert_eq!(paths, ["origin.kind", "priority"]);
    assert_eq!(origin.message, "입력값을 확인해 주세요.");
    let missing = create(
        &store,
        json!({ "title": "x", "project_id": "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55" }),
    )
    .unwrap_err();
    assert_eq!(missing.code, "not_found");
    assert_eq!(
        missing.message,
        "폴더를 찾을 수 없습니다. 이미 삭제되었을 수 있습니다."
    );
    // Nothing was written by any refusal.
    assert!(list(&store, json!({})).unwrap().items.is_empty());
    // A field the payload does not have is a programming error, not ignored.
    assert!(serde_json::from_value::<PlannerTaskCreate>(
        json!({ "title": "x", "dueDate": "2026-11-20" })
    )
    .is_err());
    assert!(serde_json::from_value::<PlannerTaskPatch>(json!({ "due": null })).is_err());
}

#[test]
fn writes_are_refused_while_the_extension_is_off_and_reads_still_work() {
    let (_directory, store) = enabled();
    let task = create(&store, json!({ "title": "보고서" })).unwrap();
    store.set_enabled("planner", false).unwrap();
    let refusals = [
        create(&store, json!({ "title": "새 할 일" })).unwrap_err(),
        update_task(&store, &task.id, &from(json!({ "title": "x" })), 1).unwrap_err(),
        complete_task(&store, &task.id, 1).unwrap_err(),
        delete_task(&store, &task.id, 1).unwrap_err(),
        put_availability(&store, &hours(week()), 1).unwrap_err(),
    ];
    for refusal in refusals {
        assert_eq!(refusal, PlannerError::disabled());
    }
    let listed = list(&store, json!({})).unwrap();
    assert_eq!(listed.items, std::slice::from_ref(&task));
    assert_eq!(list_open_tasks(&store, None).unwrap(), [task]);
    assert_eq!(get_availability(&store).unwrap().version, 1);
}

#[test]
fn open_tasks_come_by_due_and_stop_at_the_day_asked_for() {
    let (_directory, store) = enabled();
    let titles = |due_through: Option<&str>| -> Vec<String> {
        list_open_tasks(&store, due_through)
            .unwrap()
            .into_iter()
            .map(|task| task.title)
            .collect()
    };
    create(&store, json!({ "title": "마감 없음" })).unwrap();
    // The clock starts on 2026-11-13 (Seoul); a day before it is overdue.
    create(
        &store,
        json!({ "title": "지난 마감", "due_date": "2026-11-12" }),
    )
    .unwrap();
    create(
        &store,
        json!({ "title": "오늘 밤", "due_at": "2026-11-13T23:30:00+09:00" }),
    )
    .unwrap();
    create(
        &store,
        json!({ "title": "오늘 종일", "due_date": "2026-11-13" }),
    )
    .unwrap();
    create(
        &store,
        json!({ "title": "내일", "due_at": "2026-11-14T00:00:00+09:00" }),
    )
    .unwrap();
    create(
        &store,
        json!({ "title": "끝냄", "due_date": "2026-11-13", "status": "done" }),
    )
    .unwrap();
    assert_eq!(
        titles(None),
        ["지난 마감", "오늘 종일", "오늘 밤", "내일", "마감 없음"]
    );
    // "오늘까지 할 일": overdue ones and today's, not tomorrow's, done or undated.
    assert_eq!(
        titles(Some("2026-11-13")),
        ["지난 마감", "오늘 종일", "오늘 밤"]
    );
    assert_eq!(titles(Some("2026-11-11")), Vec::<String>::new());
    let task = &list_open_tasks(&store, Some("2026-11-12")).unwrap()[0];
    assert_eq!(
        (task.due_date.as_deref(), task.due_all_day),
        (Some("2026-11-12"), true)
    );

    for bad in ["2026-13-01", "11/13", ""] {
        let refused = list_open_tasks(&store, Some(bad)).unwrap_err();
        assert_eq!(
            (
                refused.code,
                refused.issues[0].path.as_str(),
                refused.message.as_str()
            ),
            ("validation_failed", "due_through", "날짜를 확인해 주세요.")
        );
    }
}

#[test]
fn availability_starts_from_the_defaults_and_replaces_by_version() {
    let (_directory, store) = enabled();
    let initial = serde_json::to_value(get_availability(&store).unwrap()).unwrap();
    assert_eq!(
        initial,
        json!({
            "version": 1,
            "time_zone": "Asia/Seoul",
            "rules": [],
            "exceptions": [],
            "prefs": {
                "max_daily_focus_min": 240, "break_after_min": 60, "break_min": 15,
                "day_start_local": "08:00", "day_end_local": "18:00", "risk_level": "p50"
            }
        })
    );
    let saved = put_availability(&store, &hours(week()), 1).unwrap();
    assert_eq!(saved.version, 2);
    let read = serde_json::to_value(get_availability(&store).unwrap()).unwrap();
    // A read orders windows by weekday and start; absent exception times are null.
    assert_eq!(read["rules"][0]["weekday"], 1);
    assert_eq!(read["rules"][1]["kind"], "focus");
    assert_eq!(
        read["exceptions"][0],
        json!({ "date": "2026-12-25", "kind": "off", "start_local": null, "end_local": null })
    );
    assert_eq!(read["exceptions"][1]["end_local"], "24:00");
    assert_eq!(read["prefs"]["risk_level"], "p90");

    let stale = put_availability(&store, &hours(week()), 1).unwrap_err();
    assert_eq!(stale.code, "availability_changed");
    // A stale version comes first even when the body is wrong too.
    let mut wrong = week();
    wrong["time_zone"] = json!("Mars/Olympus");
    assert_eq!(
        put_availability(&store, &hours(wrong.clone()), 1)
            .unwrap_err()
            .code,
        "availability_changed"
    );
    let zone = put_availability(&store, &hours(wrong), 2).unwrap_err();
    assert_eq!(
        (zone.code, zone.issues[0].path.as_str()),
        ("validation_failed", "/time_zone")
    );
    let mut backwards = week();
    backwards["rules"][0]["end_local"] = json!("12:00");
    let refused = put_availability(&store, &hours(backwards), 2).unwrap_err();
    assert_eq!(refused.issues[0].path, "/rules/0/end_local");
    assert_eq!(
        refused.message,
        "끝나는 시각은 시작 시각보다 늦어야 합니다."
    );
    let mut garbled = week();
    garbled["rules"][1]["start_local"] = json!("9시");
    garbled["prefs"]["risk_level"] = json!("p99");
    let garbled = put_availability(&store, &hours(garbled), 2).unwrap_err();
    let paths: Vec<&str> = garbled
        .issues
        .iter()
        .map(|issue| issue.path.as_str())
        .collect();
    assert_eq!(paths, ["/rules/1/start_local", "/prefs/risk_level"]);
    assert_eq!(get_availability(&store).unwrap().version, 2);
}

#[test]
fn a_command_error_serializes_as_code_message_and_issues() {
    let (_directory, store) = enabled();
    let error = create(&store, json!({ "title": "" })).unwrap_err();
    assert_eq!(
        serde_json::to_value(error).unwrap(),
        json!({
            "code": "validation_failed",
            "message": "제목을 입력해 주세요.",
            "issues": [{ "path": "title", "message": "제목을 입력해 주세요." }]
        })
    );
}

#[test]
fn a_task_made_from_a_notice_names_its_document_while_it_is_outside_trash() {
    use crate::archive::model::{ArticleInput, SourceDefinition};
    let (_directory, store) = enabled();
    store
        .catalog(&[SourceDefinition {
            id: "sogang-academic".into(),
            name: "학사 공지".into(),
            organization: "서강대학교".into(),
            description: "공개 공지".into(),
            url: "https://www.sogang.ac.kr/sogang-academic".into(),
            family: "main".into(),
            supported: true,
            group: None,
        }])
        .unwrap();
    let (document, _) = store
        .upsert_article(
            "sogang-academic",
            &ArticleInput {
                external_id: "1234".into(),
                canonical_url: "https://www.sogang.ac.kr/ko/detail/1234".into(),
                title: "수강 신청 안내".into(),
                author: None,
                category: Some("학사".into()),
                published_at: "2026-11-02".into(),
                modified_at: None,
                original: "{}".into(),
                unsupported_body: false,
                body_html: "<p>본문</p>".into(),
                body_text: "본문".into(),
                resources: vec![],
                etag: None,
                last_modified: None,
            },
            false,
        )
        .unwrap();
    let notice = json!({ "kind": "notice", "reference": ["sogang-academic", "1234"] });
    let task = create(
        &store,
        json!({ "title": "수강 신청", "due_date": "2026-11-20", "origin": notice }),
    )
    .unwrap();
    assert_eq!(task.document_id, Some(document));
    let other = create(&store, json!({ "title": "다른 공지", "origin": { "kind": "notice", "reference": ["sogang-academic", "9"] } })).unwrap();
    let campus = create(&store, json!({ "title": "과제", "origin": { "kind": "cybercampus", "reference": ["c", "assignment", "1234"] } })).unwrap();
    assert_eq!((other.document_id, campus.document_id), (None, None));
    let read = |store: &Store| {
        let listed = list(store, json!({})).unwrap().items;
        let open = list_open_tasks(store, None).unwrap();
        let updated = update_task(store, &task.id, &from(json!({})), listed[0].version).unwrap();
        (
            listed
                .iter()
                .map(|task| task.document_id)
                .collect::<Vec<_>>(),
            open.iter()
                .find(|item| item.id == task.id)
                .unwrap()
                .document_id,
            updated.document_id,
        )
    };
    assert_eq!(
        read(&store),
        (
            vec![Some(document), None, None],
            Some(document),
            Some(document)
        )
    );

    // In 휴지통 the link reads as null; restored, it is back.
    store.trash_documents(&[document]).unwrap();
    assert_eq!(read(&store), (vec![None, None, None], None, None));
    store.restore_documents(&[document]).unwrap();
    assert_eq!(read(&store).1, Some(document));
}
