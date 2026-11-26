//! The folder commands (PHASE3-PLAN B8): the payload, the version a change
//! needs, the Inbox that is never archived, and writes refused while the
//! extension is off.
use serde_json::{json, Value};

use super::commands::{create_project, create_task, list_projects, list_tasks, update_project};
use super::error::PlannerError;
use super::model::{
    PlannerProject, PlannerProjectCreate, PlannerProjectPatch, PlannerProjectQuery,
    PlannerTaskCreate, PlannerTaskQuery,
};
use super::plan_tests::enabled;
use crate::storage::planner::temp_planner_store;
use crate::storage::Store;

fn from<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap()
}

fn create(store: &Store, title: &str) -> Result<PlannerProject, PlannerError> {
    create_project(
        store,
        &from::<PlannerProjectCreate>(json!({ "title": title })),
    )
}

fn patch(
    store: &Store,
    project: &PlannerProject,
    value: Value,
) -> Result<PlannerProject, PlannerError> {
    update_project(
        store,
        &project.id,
        &from::<PlannerProjectPatch>(value),
        project.version,
    )
}

fn list(store: &Store, value: Value) -> Result<Vec<PlannerProject>, PlannerError> {
    Ok(list_projects(store, &from::<PlannerProjectQuery>(value))?.items)
}

fn inbox(store: &Store) -> PlannerProject {
    list(store, json!({})).unwrap().remove(0)
}

fn issue(error: &PlannerError) -> (&str, &str, &str) {
    assert_eq!(error.issues.len(), 1, "{error:?}");
    (
        error.code,
        error.issues[0].path.as_str(),
        error.issues[0].message.as_str(),
    )
}

#[test]
fn a_folder_round_trips_and_the_inbox_leads_the_list() {
    let (_directory, store, _clock) = enabled();
    let folder = create(&store, "졸업 논문").unwrap();
    assert_eq!(
        serde_json::to_value(&folder).unwrap(),
        json!({
            "id": folder.id,
            "title": "졸업 논문",
            "kind": "normal",
            "archived": false,
            "version": 1,
            "created_at": "2026-11-13T12:00:00.000Z",
            "updated_at": "2026-11-13T12:00:00.000Z"
        })
    );
    let all = list(&store, json!({})).unwrap();
    let kinds: Vec<&str> = all.iter().map(|project| project.kind).collect();
    assert_eq!(kinds, ["inbox", "normal"]);
    assert_eq!(all[1], folder);
    assert!(!all[0].archived);

    let first = list_projects(&store, &from(json!({ "limit": 1 }))).unwrap();
    assert_eq!(first.items, std::slice::from_ref(&all[0]));
    let rest = list_projects(
        &store,
        &from(json!({ "cursor": first.next_cursor.unwrap(), "limit": 1 })),
    )
    .unwrap();
    assert_eq!(rest.items, [folder]);
    assert_eq!(rest.next_cursor, None);
    assert_eq!(
        list_projects(&store, &PlannerProjectQuery::default())
            .unwrap()
            .items,
        all
    );
    for query in [json!({ "limit": 0 }), json!({ "limit": 101 })] {
        let refused = list(&store, query).unwrap_err();
        assert_eq!(
            issue(&refused),
            (
                "validation_failed",
                "limit",
                "목록을 이어서 불러오지 못했습니다. 처음부터 다시 불러와 주세요."
            )
        );
    }
    let garbage = list(&store, json!({ "cursor": "garbage" })).unwrap_err();
    assert_eq!(issue(&garbage).1, "cursor");
}

#[test]
fn renaming_archiving_and_bringing_back_each_need_the_current_version() {
    let (_directory, store, _clock) = enabled();
    let folder = create(&store, "졸업 논뮨").unwrap();
    let task = create_task(
        &store,
        &from::<PlannerTaskCreate>(json!({ "title": "초록 쓰기", "project_id": folder.id })),
    )
    .unwrap();

    let renamed = patch(&store, &folder, json!({ "title": "졸업 논문" })).unwrap();
    assert_eq!((renamed.title.as_str(), renamed.version), ("졸업 논문", 2));
    // The version read before the rename is stale now.
    let stale = patch(&store, &folder, json!({ "title": "옛 이름" })).unwrap_err();
    assert_eq!(stale.code, "version_conflict");
    assert_eq!(
        stale.message,
        "그사이 다른 곳에서 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요."
    );

    let archived = patch(&store, &renamed, json!({ "archived": true })).unwrap();
    assert_eq!((archived.archived, archived.version), (true, 3));
    // Archiving leaves the folder's tasks where and as they were.
    let in_folder = list_tasks(
        &store,
        &from::<PlannerTaskQuery>(json!({ "project_id": folder.id })),
    )
    .unwrap();
    assert_eq!(in_folder.items, [task]);
    // Listed still, with its flag.
    assert_eq!(list(&store, json!({})).unwrap()[1], archived);

    let refused = patch(&store, &archived, json!({ "title": "새 이름" })).unwrap_err();
    assert_eq!(
        issue(&refused),
        (
            "validation_failed",
            "title",
            "보관한 폴더는 되살리면서 이름을 바꿀 수 있습니다."
        )
    );
    let back = patch(
        &store,
        &archived,
        json!({ "title": "졸업 논문 (최종)", "archived": false }),
    )
    .unwrap();
    assert_eq!(
        (back.title.as_str(), back.archived, back.version),
        ("졸업 논문 (최종)", false, 4)
    );
    // A patch without fields changes nothing, the version included.
    let same = patch(&store, &back, json!({})).unwrap();
    assert_eq!(same, back);
    assert_eq!(list(&store, json!({})).unwrap()[1], back);
}

#[test]
fn the_inbox_can_be_renamed_but_never_archived() {
    let (_directory, store, _clock) = enabled();
    let inbox_before = inbox(&store);
    assert_eq!((inbox_before.kind, inbox_before.archived), ("inbox", false));
    for value in [
        json!({ "archived": true }),
        json!({ "archived": true, "title": "보관함" }),
    ] {
        let refused = patch(&store, &inbox_before, value).unwrap_err();
        assert_eq!(
            issue(&refused),
            (
                "validation_failed",
                "archived",
                "기본 폴더는 보관할 수 없습니다."
            )
        );
        assert_eq!(refused.message, "기본 폴더는 보관할 수 없습니다.");
    }
    assert_eq!(inbox(&store), inbox_before);
    let renamed = patch(&store, &inbox_before, json!({ "title": "분류 전" })).unwrap();
    assert_eq!(
        (renamed.kind, renamed.title.as_str(), renamed.version),
        ("inbox", "분류 전", 2)
    );
    // A task without a folder still lands in it.
    let task = create_task(&store, &from::<PlannerTaskCreate>(json!({ "title": "x" }))).unwrap();
    assert_eq!(task.project_id, inbox_before.id);
}

#[test]
fn folder_writes_wait_for_the_extension_but_the_list_does_not() {
    let (_directory, store, _clock) = temp_planner_store();
    let inbox = inbox(&store);
    let off = create(&store, "논문").unwrap_err();
    assert_eq!(
        (off.code, off.message.as_str()),
        ("forbidden", "계획 확장 기능이 꺼져 있습니다.")
    );
    let off = patch(&store, &inbox, json!({ "title": "분류 전" })).unwrap_err();
    assert_eq!(off.code, "forbidden");
    // Nothing was written.
    assert_eq!(list(&store, json!({})).unwrap(), [inbox]);
}

#[test]
fn malformed_folders_are_refused_in_korean_and_write_nothing() {
    let (_directory, store, _clock) = enabled();
    for (title, message) in [
        ("", "제목을 입력해 주세요."),
        ("   ", "제목을 입력해 주세요."),
        (&*"가".repeat(201), "제목은 200자까지 쓸 수 있습니다."),
    ] {
        let refused = create(&store, title).unwrap_err();
        assert_eq!(issue(&refused), ("validation_failed", "title", message));
    }
    let folder = create(&store, &"가".repeat(200)).unwrap();
    let blank = patch(&store, &folder, json!({ "title": " " })).unwrap_err();
    assert_eq!(issue(&blank).2, "제목을 입력해 주세요.");

    let malformed = update_project(&store, "42", &PlannerProjectPatch::default(), 1).unwrap_err();
    assert_eq!(issue(&malformed).1, "id");
    let unversioned =
        update_project(&store, &folder.id, &PlannerProjectPatch::default(), 0).unwrap_err();
    assert_eq!(issue(&unversioned).1, "expected_version");
    let missing = update_project(
        &store,
        "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55",
        &PlannerProjectPatch::default(),
        1,
    )
    .unwrap_err();
    assert_eq!(
        (missing.code, missing.message.as_str()),
        (
            "not_found",
            "폴더를 찾을 수 없습니다. 이미 삭제되었을 수 있습니다."
        )
    );
    // Only the title and the flag can change: the kind is read-only.
    assert!(serde_json::from_value::<PlannerProjectPatch>(json!({ "kind": "inbox" })).is_err());
    assert!(serde_json::from_value::<PlannerProjectCreate>(
        json!({ "title": "x", "archived": true })
    )
    .is_err());
    assert_eq!(list(&store, json!({})).unwrap().len(), 2);
}
