//! The note commands (PHASE3-PLAN B9): the payload, links and their targets'
//! titles, search through the command, promotion of a task description, the
//! AI usage list, Korean errors, and writes refused while the extension is
//! off.
use ohmydate_domain::{Id, Version};
use ohmydate_store::agents::{self, AgentRun, AgentRunStatus};
use ohmydate_store::notes::{self as stored, NoteAiUsageRecord};
use serde_json::{json, Value};

use super::commands::{
    add_note_link, create_note, create_project, create_task, delete_note, delete_task, get_note,
    list_note_ai_usage, list_notes, list_tasks, promote_task_description, remove_note_link,
    start_intake, update_note, update_project, update_task,
};
use super::error::PlannerError;
use super::model::{
    PlannerIntakeStart, PlannerNote, PlannerNoteAiUsage, PlannerNoteAiUsageQuery,
    PlannerNoteCreate, PlannerNoteLinkTarget, PlannerNotePatch, PlannerNoteQuery,
    PlannerProjectCreate, PlannerProjectPatch, PlannerTask, PlannerTaskCreate, PlannerTaskPatch,
    PlannerTaskQuery,
};
use super::plan_tests::enabled;
use crate::storage::planner::temp_planner_store;
use crate::storage::Store;

const START: &str = "2026-11-13T12:00:00.000Z";
const MISSING: &str = "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55";
const MINUTE_MS: i64 = 60_000;

fn from<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap()
}

fn create(store: &Store, value: Value) -> Result<PlannerNote, PlannerError> {
    create_note(store, &from::<PlannerNoteCreate>(value))
}

fn titled(store: &Store, title: &str, body: &str) -> PlannerNote {
    create(store, json!({ "title": title, "body_md": body })).unwrap()
}

fn patch(store: &Store, note: &PlannerNote, value: Value) -> Result<PlannerNote, PlannerError> {
    update_note(
        store,
        &note.id,
        &from::<PlannerNotePatch>(value),
        note.version,
    )
}

fn link(
    store: &Store,
    note: &PlannerNote,
    kind: &str,
    id: &str,
) -> Result<PlannerNote, PlannerError> {
    add_note_link(
        store,
        &note.id,
        &from::<PlannerNoteLinkTarget>(json!({ "target_kind": kind, "target_id": id })),
        note.version,
    )
}

fn list(store: &Store, value: Value) -> Result<Vec<PlannerNote>, PlannerError> {
    Ok(list_notes(store, &from::<PlannerNoteQuery>(value))?.items)
}

fn titles(store: &Store, value: Value) -> Vec<String> {
    list(store, value)
        .unwrap()
        .into_iter()
        .map(|note| note.title)
        .collect()
}

fn task(store: &Store, title: &str, description: Option<&str>) -> PlannerTask {
    create_task(
        store,
        &from::<PlannerTaskCreate>(json!({ "title": title, "description": description })),
    )
    .unwrap()
}

/// A goal named `title`: starting a 계획 세우기 makes it at once.
fn goal(store: &Store, title: &str) -> String {
    start_intake(
        store,
        &from::<PlannerIntakeStart>(json!({ "input": { "title": title } })),
    )
    .unwrap()
    .goal_id
}

fn current_task(store: &Store, id: &str) -> PlannerTask {
    list_tasks(store, &PlannerTaskQuery::default())
        .unwrap()
        .items
        .into_iter()
        .find(|task| task.id == id)
        .unwrap()
}

/// The one issue of a `validation_failed`: its code, path and message.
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

/// Records that an AI run received `note` as it is now; the run's id.
fn record_usage(store: &Store, note: &PlannerNote, status: AgentRunStatus) -> String {
    store
        .planner_write(|unit| {
            let now = unit.clock.now();
            let mut run = AgentRun::manual_decomposition(unit.ids.next_id(), now);
            run.purpose = "decomposition".into();
            run.prompt_id_version = "decomposition@v4".into();
            run.provider = "api.deepseek.com".into();
            run.model = "deepseek-chat".into();
            run.status = status;
            agents::insert_run(unit.connection, &run)?;
            stored::insert_usage(
                unit.connection,
                &NoteAiUsageRecord {
                    id: unit.ids.next_id(),
                    document_id: Id::parse(&note.id).unwrap(),
                    agent_run_id: run.id.clone(),
                    purpose: "decomposition".into(),
                    document_version: Version::new(note.version).unwrap(),
                    body_hash: "cd".repeat(32),
                    section_hashes: vec!["0123456789abcdef".into()],
                    sent_bytes: 42,
                    created_at: now,
                },
            )?;
            Ok(run.id.to_string())
        })
        .unwrap()
}

fn usage(store: &Store, note: &str, value: Value) -> Result<Vec<PlannerNoteAiUsage>, PlannerError> {
    Ok(list_note_ai_usage(store, note, &from::<PlannerNoteAiUsageQuery>(value))?.items)
}

#[test]
fn a_note_round_trips_with_its_links_and_their_titles() {
    let (_directory, store, _clock) = enabled();
    let goal = goal(&store, "졸업 논문");
    let folder = create_project(
        &store,
        &from::<PlannerProjectCreate>(json!({ "title": "논문 폴더" })),
    )
    .unwrap();
    let task = task(&store, "초록 쓰기", None);
    let body = "# 면담\n- 3장을 <b>고친다</b>\n\n[링크](https://example.com)";
    let note = create(
        &store,
        json!({
            "title": "지도 교수 면담",
            "body_md": body,
            "links": [
                { "target_kind": "goal", "target_id": goal },
                { "target_kind": "project", "target_id": folder.id },
                { "target_kind": "task", "target_id": task.id }
            ]
        }),
    )
    .unwrap();
    let link = |index: usize, kind: &str, id: &str, title: &str| {
        json!({
            "id": note.links[index].id,
            "target_kind": kind,
            "target_id": id,
            "title": title,
            "created_at": START
        })
    };
    // The body comes back as written: nothing renders or cleans it.
    assert_eq!(
        serde_json::to_value(&note).unwrap(),
        json!({
            "id": note.id,
            "title": "지도 교수 면담",
            "body_md": body,
            "sensitivity": "P2",
            "llm_allowed": false,
            "source": "manual",
            "source_task_id": null,
            "links": [
                link(0, "goal", &goal, "졸업 논문"),
                link(1, "project", &folder.id, "논문 폴더"),
                link(2, "task", &task.id, "초록 쓰기")
            ],
            "version": 1,
            "created_at": START,
            "updated_at": START
        })
    );
    assert_eq!(get_note(&store, &note.id).unwrap(), note);
    assert_eq!(
        list(&store, json!({})).unwrap(),
        std::slice::from_ref(&note)
    );
    assert_eq!(
        list_notes(&store, &PlannerNoteQuery::default())
            .unwrap()
            .next_cursor,
        None
    );

    // A link shows its target's title now: a renamed or archived folder its
    // new title, a deleted task none (the link itself stays).
    update_project(
        &store,
        &folder.id,
        &from::<PlannerProjectPatch>(json!({ "title": "졸업 논문 자료", "archived": true })),
        folder.version,
    )
    .unwrap();
    delete_task(&store, &task.id, task.version).unwrap();
    let later = get_note(&store, &note.id).unwrap();
    let shown: Vec<Option<&str>> = later
        .links
        .iter()
        .map(|link| link.title.as_deref())
        .collect();
    assert_eq!(shown, [Some("졸업 논문"), Some("졸업 논문 자료"), None]);
    assert_eq!(later.version, note.version);
}

#[test]
fn editing_and_deleting_need_the_current_version() {
    let (_directory, store, clock) = enabled();
    let note = titled(&store, "면담 메모", "본문");
    clock.advance_ms(MINUTE_MS);
    let renamed = patch(&store, &note, json!({ "title": "면담 기록" })).unwrap();
    assert_eq!(
        (
            renamed.title.as_str(),
            renamed.body_md.as_str(),
            renamed.version
        ),
        ("면담 기록", "본문", 2)
    );
    assert_eq!(renamed.updated_at, "2026-11-13T12:01:00.000Z");
    assert_eq!(renamed.created_at, START);
    let stale = patch(&store, &note, json!({ "body_md": "옛 본문" })).unwrap_err();
    assert_eq!(
        refusal(&stale),
        (
            "version_conflict",
            "그사이 다른 곳에서 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요."
        )
    );
    let consented = patch(
        &store,
        &renamed,
        json!({ "sensitivity": "P1", "llm_allowed": true }),
    )
    .unwrap();
    assert_eq!(
        (
            consented.sensitivity,
            consented.llm_allowed,
            consented.version
        ),
        ("P1", true, 3)
    );
    // A patch without fields changes nothing, the version included.
    let same = patch(&store, &consented, json!({})).unwrap();
    assert_eq!(same, consented);
    assert_eq!(get_note(&store, &note.id).unwrap(), consented);

    let stale = delete_note(&store, &note.id, renamed.version).unwrap_err();
    assert_eq!(stale.code, "version_conflict");
    delete_note(&store, &note.id, consented.version).unwrap();
    let gone = "노트를 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.";
    assert_eq!(
        refusal(&get_note(&store, &note.id).unwrap_err()),
        ("not_found", gone)
    );
    assert_eq!(list(&store, json!({})).unwrap(), []);
    let after = patch(&store, &consented, json!({ "title": "x" })).unwrap_err();
    assert_eq!(refusal(&after), ("not_found", gone));
    let again = delete_note(&store, &note.id, consented.version + 1).unwrap_err();
    assert_eq!(refusal(&again), ("not_found", gone));
    let missing = get_note(&store, MISSING).unwrap_err();
    assert_eq!(refusal(&missing), ("not_found", gone));
}

#[test]
fn links_come_and_go_with_the_note_version() {
    let (_directory, store, _clock) = enabled();
    let goal = goal(&store, "졸업 논문");
    let task = task(&store, "초록 쓰기", None);
    let note = titled(&store, "면담 메모", "");
    let other = titled(&store, "장보기", "");
    assert!(note.links.is_empty());

    let linked = link(&store, &note, "task", &task.id).unwrap();
    assert_eq!(linked.version, 2);
    assert_eq!(
        (
            linked.links[0].target_kind,
            linked.links[0].target_id.as_str(),
            linked.links[0].title.as_deref()
        ),
        ("task", task.id.as_str(), Some("초록 쓰기"))
    );
    let twice = link(&store, &linked, "task", &task.id).unwrap_err();
    assert_eq!(
        issue(&twice),
        ("validation_failed", "/target_id", "이미 연결한 항목입니다.")
    );
    let stale = link(&store, &note, "goal", &goal).unwrap_err();
    assert_eq!(stale.code, "version_conflict");
    for (kind, message) in [
        (
            "task",
            "할 일을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.",
        ),
        (
            "goal",
            "목표를 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.",
        ),
        (
            "project",
            "폴더를 찾을 수 없습니다. 이미 삭제되었을 수 있습니다.",
        ),
    ] {
        let missing = link(&store, &linked, kind, MISSING).unwrap_err();
        assert_eq!(refusal(&missing), ("not_found", message));
    }
    let both = link(&store, &linked, "goal", &goal).unwrap();
    assert_eq!(both.version, 3);
    let kinds: Vec<&str> = both.links.iter().map(|link| link.target_kind).collect();
    assert_eq!(kinds, ["task", "goal"]);

    // Only notes linked to the target are listed.
    for (kind, id) in [("task", &task.id), ("goal", &goal)] {
        let linked_to = list(&store, json!({ "target_kind": kind, "target_id": id })).unwrap();
        assert_eq!(linked_to, std::slice::from_ref(&both));
    }
    assert_eq!(
        titles(
            &store,
            json!({ "target_kind": "project", "target_id": MISSING })
        ),
        Vec::<String>::new()
    );
    assert_eq!(titles(&store, json!({})), ["장보기", "면담 메모"]);
    assert_eq!(other.version, 1);

    let unlinked = remove_note_link(&store, &both.id, &both.links[0].id, both.version).unwrap();
    assert_eq!(unlinked.version, 4);
    assert_eq!(unlinked.links, both.links[1..]);
    let again =
        remove_note_link(&store, &both.id, &both.links[0].id, unlinked.version).unwrap_err();
    assert_eq!(
        refusal(&again),
        (
            "not_found",
            "연결을 찾을 수 없습니다. 노트를 다시 불러와 주세요."
        )
    );
    let stale = remove_note_link(&store, &both.id, &both.links[1].id, both.version).unwrap_err();
    assert_eq!(stale.code, "version_conflict");
    let malformed = remove_note_link(&store, &both.id, "42", unlinked.version).unwrap_err();
    assert_eq!(
        issue(&malformed),
        (
            "validation_failed",
            "link_id",
            "고른 연결을 찾을 수 없습니다. 노트를 다시 불러와 주세요."
        )
    );
    assert_eq!(
        list(
            &store,
            json!({ "target_kind": "task", "target_id": task.id })
        )
        .unwrap(),
        []
    );
    // Linking the same target again makes a new link.
    let relinked = link(&store, &unlinked, "task", &task.id).unwrap();
    assert_eq!(relinked.version, 5);
    assert_eq!(relinked.links.len(), 2);
    assert_ne!(relinked.links[1].id, both.links[0].id);

    // A malformed link or filter is refused before anything is looked up.
    let kind = link(&store, &relinked, "folder", &task.id).unwrap_err();
    assert_eq!(
        issue(&kind),
        (
            "validation_failed",
            "/target_kind",
            "연결할 항목의 종류를 확인해 주세요."
        )
    );
    let id = link(&store, &relinked, "task", "42").unwrap_err();
    assert_eq!(
        issue(&id),
        (
            "validation_failed",
            "/target_id",
            "연결할 항목을 찾을 수 없습니다. 다시 골라 주세요."
        )
    );
    for query in [
        json!({ "target_kind": "task" }),
        json!({ "target_id": task.id }),
    ] {
        let half = list(&store, query).unwrap_err();
        assert_eq!(
            issue(&half),
            (
                "validation_failed",
                "/target_id",
                "연결 대상의 종류와 항목을 함께 골라 주세요."
            )
        );
    }
    let kind = list(
        &store,
        json!({ "target_kind": "folder", "target_id": task.id }),
    )
    .unwrap_err();
    assert_eq!(issue(&kind).1, "/target_kind");
    let id = list(&store, json!({ "target_kind": "task", "target_id": "42" })).unwrap_err();
    assert_eq!(issue(&id).1, "/target_id");
    assert_eq!(get_note(&store, &note.id).unwrap(), relinked);
}

#[test]
fn a_note_holds_at_most_fifty_links_each_target_once() {
    let (_directory, store, _clock) = enabled();
    let tasks: Vec<PlannerTask> = (0..51)
        .map(|index| task(&store, &format!("할 일 {index}"), None))
        .collect();
    let targets: Vec<Value> = tasks[..50]
        .iter()
        .map(|task| json!({ "target_kind": "task", "target_id": task.id }))
        .collect();
    let full = create(&store, json!({ "title": "목록", "links": targets })).unwrap();
    assert_eq!(full.links.len(), 50);
    let over = link(&store, &full, "task", &tasks[50].id).unwrap_err();
    assert_eq!(
        issue(&over),
        (
            "validation_failed",
            "/target_id",
            "노트 하나에는 50개까지 연결할 수 있습니다."
        )
    );

    let too_many: Vec<Value> = (0..51)
        .map(|index| {
            json!({ "target_kind": "task", "target_id": format!("0193a8f2-6c1e-7b41-9a2e-{index:012x}") })
        })
        .collect();
    let refused = create(&store, json!({ "title": "넘침", "links": too_many })).unwrap_err();
    assert_eq!(
        issue(&refused),
        (
            "validation_failed",
            "/links",
            "노트 하나에는 50개까지 연결할 수 있습니다."
        )
    );
    let twice = json!({ "target_kind": "task", "target_id": tasks[0].id });
    let refused = create(&store, json!({ "title": "중복", "links": [twice, twice] })).unwrap_err();
    assert_eq!(
        issue(&refused),
        (
            "validation_failed",
            "/links",
            "같은 항목을 두 번 연결할 수 없습니다."
        )
    );
    let missing = create(
        &store,
        json!({ "title": "없음", "links": [{ "target_kind": "goal", "target_id": MISSING }] }),
    )
    .unwrap_err();
    assert_eq!(
        refusal(&missing),
        (
            "not_found",
            "목표를 찾을 수 없습니다. 이미 삭제되었을 수 있습니다."
        )
    );
    assert_eq!(titles(&store, json!({})), ["목록"]);
}

#[test]
fn search_through_the_command_matches_one_two_and_three_characters() {
    let (_directory, store, clock) = enabled();
    titled(&store, "졸업 논문 계획", "서론을 고친다");
    clock.advance_ms(MINUTE_MS);
    titled(&store, "읽을 거리", "논문을 읽기");
    clock.advance_ms(MINUTE_MS);
    titled(&store, "장보기", "우유 Milk");

    let search = |q: &str| titles(&store, json!({ "q": q }));
    // One and two characters match anywhere (LIKE), three or more through the
    // index; a title hit ranks first; every term must match.
    assert_eq!(search("논"), ["졸업 논문 계획", "읽을 거리"]);
    assert_eq!(search("문을"), ["읽을 거리"]);
    assert_eq!(search("논문을"), ["읽을 거리"]);
    assert_eq!(search("졸업 서론"), ["졸업 논문 계획"]);
    assert_eq!(search("졸업 우유"), Vec::<String>::new());
    assert_eq!(search("ＭＩＬＫ"), ["장보기"]);
    // A query without a letter or a digit finds nothing, not everything.
    assert_eq!(search("!!!"), Vec::<String>::new());
    // Without a query, the most recently changed first.
    assert_eq!(
        titles(&store, json!({})),
        ["장보기", "읽을 거리", "졸업 논문 계획"]
    );

    for q in [String::new(), "가".repeat(201)] {
        let refused = list(&store, json!({ "q": q })).unwrap_err();
        assert_eq!(
            issue(&refused),
            (
                "validation_failed",
                "/q",
                "검색어는 1자에서 200자까지 쓸 수 있습니다."
            )
        );
    }
    assert_eq!(search(&"가".repeat(200)), Vec::<String>::new());

    let first = list_notes(&store, &from(json!({ "limit": 1 }))).unwrap();
    assert_eq!(first.items[0].title, "장보기");
    let rest = list_notes(
        &store,
        &from(json!({ "cursor": first.next_cursor.unwrap(), "limit": 5 })),
    )
    .unwrap();
    assert_eq!(rest.items.len(), 2);
    assert_eq!(rest.next_cursor, None);
    // A limit outside 1 to 100 is cut to it, as in the reference.
    assert_eq!(list(&store, json!({ "limit": 0 })).unwrap().len(), 1);
    assert_eq!(list(&store, json!({ "limit": 500 })).unwrap().len(), 3);
    let garbage = list(&store, json!({ "cursor": "garbage" })).unwrap_err();
    assert_eq!(
        issue(&garbage),
        (
            "validation_failed",
            "/cursor",
            "목록을 이어서 불러오지 못했습니다. 처음부터 다시 불러와 주세요."
        )
    );
}

#[test]
fn a_task_description_is_promoted_once_as_it_is() {
    let (_directory, store, _clock) = enabled();
    let description = "1. 도서관 가기\n2. <b>논문</b> 찾기";
    let task = task(&store, "  자료 조사  ", Some(description));
    let note = promote_task_description(&store, &task.id, task.version).unwrap();
    assert_eq!(
        serde_json::to_value(&note).unwrap(),
        json!({
            "id": note.id,
            "title": "자료 조사",
            "body_md": description,
            "sensitivity": "P2",
            "llm_allowed": false,
            "source": "task_description",
            "source_task_id": task.id,
            "links": [{
                "id": note.links[0].id,
                "target_kind": "task",
                "target_id": task.id,
                "title": "  자료 조사  ",
                "created_at": START
            }],
            "version": 1,
            "created_at": START,
            "updated_at": START
        })
    );
    // The task does not change.
    assert_eq!(current_task(&store, &task.id), task);

    let twice = promote_task_description(&store, &task.id, task.version).unwrap_err();
    assert_eq!(
        refusal(&twice),
        (
            "illegal_transition",
            "이 할 일의 설명은 이미 노트로 옮겼습니다. 그 노트를 고쳐 주세요."
        )
    );
    // Deleting the promoted note allows promoting again.
    delete_note(&store, &note.id, note.version).unwrap();
    let again = promote_task_description(&store, &task.id, task.version).unwrap();
    assert_ne!(again.id, note.id);

    let empty = "옮길 설명이 없습니다. 할 일에 설명을 먼저 적어 주세요.";
    for description in [None, Some(" \n ")] {
        let bare = create_task(
            &store,
            &from::<PlannerTaskCreate>(json!({ "title": "빈 설명", "description": description })),
        )
        .unwrap();
        let refused = promote_task_description(&store, &bare.id, bare.version).unwrap_err();
        assert_eq!(
            issue(&refused),
            ("validation_failed", "/description", empty)
        );
    }

    let other = self::task(&store, "다른 일", Some("메모"));
    let moved = update_task(
        &store,
        &other.id,
        &from::<PlannerTaskPatch>(json!({ "priority": 1 })),
        other.version,
    )
    .unwrap();
    let stale = promote_task_description(&store, &other.id, other.version).unwrap_err();
    assert_eq!(stale.code, "version_conflict");
    promote_task_description(&store, &other.id, moved.version).unwrap();
    let missing = promote_task_description(&store, MISSING, 1).unwrap_err();
    assert_eq!(
        refusal(&missing),
        (
            "not_found",
            "할 일을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다."
        )
    );
    let malformed = promote_task_description(&store, "42", 1).unwrap_err();
    assert_eq!(issue(&malformed).1, "id");
    let unversioned = promote_task_description(&store, &task.id, 0).unwrap_err();
    assert_eq!(issue(&unversioned).1, "expected_version");
}

#[test]
fn ai_usage_lists_what_each_call_received_and_marks_older_versions() {
    let (_directory, store, clock) = enabled();
    let note = titled(&store, "근거", "본문");
    let first = record_usage(&store, &note, AgentRunStatus::Succeeded);
    clock.advance_ms(MINUTE_MS);
    let second = record_usage(&store, &note, AgentRunStatus::Cancelled);

    let listed = usage(&store, &note.id, json!({})).unwrap();
    assert_eq!(
        serde_json::to_value(&listed[0]).unwrap(),
        json!({
            "id": listed[0].id,
            "agent_run_id": second,
            "purpose": "decomposition",
            "prompt_id_version": "decomposition@v4",
            "status": "cancelled",
            "provider": "api.deepseek.com",
            "model": "deepseek-chat",
            "document_version": 1,
            "body_hash": "cd".repeat(32),
            "section_hashes": ["0123456789abcdef"],
            "sent_bytes": 42,
            "stale": false,
            "created_at": "2026-11-13T12:01:00.000Z"
        })
    );
    assert_eq!(
        (listed[1].agent_run_id.as_str(), listed[1].status),
        (first.as_str(), "succeeded")
    );

    // Any later version of the note makes what was sent stale.
    let changed = patch(&store, &note, json!({ "llm_allowed": true })).unwrap();
    let stale: Vec<bool> = usage(&store, &note.id, json!({}))
        .unwrap()
        .iter()
        .map(|entry| entry.stale)
        .collect();
    assert_eq!(stale, [true, true]);

    let page = list_note_ai_usage(&store, &note.id, &from(json!({ "limit": 1 }))).unwrap();
    assert_eq!(page.items[0].agent_run_id, second);
    let rest = list_note_ai_usage(
        &store,
        &note.id,
        &from(json!({ "cursor": page.next_cursor.unwrap() })),
    )
    .unwrap();
    assert_eq!(rest.items[0].agent_run_id, first);
    assert_eq!(rest.next_cursor, None);
    let garbage = usage(&store, &note.id, json!({ "cursor": "garbage" })).unwrap_err();
    assert_eq!(issue(&garbage).1, "/cursor");
    assert_eq!(
        list_note_ai_usage(&store, &note.id, &PlannerNoteAiUsageQuery::default())
            .unwrap()
            .items
            .len(),
        2
    );

    // A deleted note's usage is not listed.
    delete_note(&store, &note.id, changed.version).unwrap();
    let gone = usage(&store, &note.id, json!({})).unwrap_err();
    assert_eq!(
        refusal(&gone),
        (
            "not_found",
            "노트를 찾을 수 없습니다. 이미 삭제되었을 수 있습니다."
        )
    );
    let malformed = usage(&store, "42", json!({})).unwrap_err();
    assert_eq!(issue(&malformed).1, "id");
}

#[test]
fn note_writes_wait_for_the_extension_but_reads_do_not() {
    let (_directory, store, _clock) = temp_planner_store();
    store.set_enabled("planner", true).unwrap();
    let task = task(&store, "자료 조사", Some("도서관"));
    let note = create(
        &store,
        json!({ "title": "면담", "links": [{ "target_kind": "task", "target_id": task.id }] }),
    )
    .unwrap();
    record_usage(&store, &note, AgentRunStatus::Succeeded);
    store.set_enabled("planner", false).unwrap();

    let refusals = [
        create(&store, json!({ "title": "새 노트" })).unwrap_err(),
        patch(&store, &note, json!({ "title": "x" })).unwrap_err(),
        delete_note(&store, &note.id, note.version).unwrap_err(),
        link(&store, &note, "task", &task.id).unwrap_err(),
        remove_note_link(&store, &note.id, &note.links[0].id, note.version).unwrap_err(),
        promote_task_description(&store, &task.id, task.version).unwrap_err(),
    ];
    for refused in &refusals {
        assert_eq!(
            refusal(refused),
            ("forbidden", "계획 확장 기능이 꺼져 있습니다.")
        );
    }
    // Reads work, and nothing was written.
    assert_eq!(get_note(&store, &note.id).unwrap(), note);
    assert_eq!(
        list(&store, json!({ "q": "면담" })).unwrap(),
        std::slice::from_ref(&note)
    );
    assert_eq!(usage(&store, &note.id, json!({})).unwrap().len(), 1);
}

#[test]
fn malformed_notes_are_refused_in_korean_and_write_nothing() {
    let (_directory, store, _clock) = enabled();
    let secret = "비밀 계획";
    for (value, path, message) in [
        (json!({ "title": "" }), "/title", "제목을 입력해 주세요."),
        (
            json!({ "title": " \n " }),
            "/title",
            "제목을 입력해 주세요.",
        ),
        (
            json!({ "title": "가".repeat(201) }),
            "/title",
            "제목은 200자까지 쓸 수 있습니다.",
        ),
        (
            json!({ "title": format!("{secret}\u{0}") }),
            "/title",
            "제목에 쓸 수 없는 문자가 있습니다.",
        ),
        (
            json!({ "title": secret, "body_md": "가".repeat(65_537) }),
            "/body_md",
            "본문은 65,536자까지 쓸 수 있습니다.",
        ),
        (
            json!({ "title": secret, "body_md": format!("{secret}\u{0}") }),
            "/body_md",
            "본문에 쓸 수 없는 문자가 있습니다.",
        ),
        (
            json!({ "title": secret, "sensitivity": "P3" }),
            "/sensitivity",
            "민감도 표시를 확인해 주세요.",
        ),
    ] {
        let refused = create(&store, value).unwrap_err();
        assert_eq!(issue(&refused), ("validation_failed", path, message));
        assert!(!refused.message.contains(secret));
    }
    // A body of 65,536 characters is accepted, and a title of 200.
    let longest = create(
        &store,
        json!({ "title": "가".repeat(200), "body_md": "가".repeat(65_536) }),
    )
    .unwrap();
    assert_eq!(longest.body_md.chars().count(), 65_536);

    let several = create(
        &store,
        json!({ "title": " ", "body_md": "\u{0}", "links": [{ "target_kind": "folder", "target_id": "42" }] }),
    )
    .unwrap_err();
    assert_eq!(several.message, "입력값을 확인해 주세요.");
    let paths: Vec<&str> = several
        .issues
        .iter()
        .map(|issue| issue.path.as_str())
        .collect();
    assert_eq!(paths, ["/links/0/target_kind", "/links/0/target_id"]);
    for issue in &several.issues {
        assert!(!issue.message.is_ascii(), "{issue:?}");
    }
    let blank = create(&store, json!({ "title": " ", "body_md": "\u{0}" })).unwrap_err();
    let paths: Vec<&str> = blank
        .issues
        .iter()
        .map(|issue| issue.path.as_str())
        .collect();
    assert_eq!(paths, ["/title", "/body_md"]);

    let blank = patch(&store, &longest, json!({ "title": "  " })).unwrap_err();
    assert_eq!(issue(&blank).2, "제목을 입력해 주세요.");
    let sensitivity = patch(&store, &longest, json!({ "sensitivity": "p1" })).unwrap_err();
    assert_eq!(issue(&sensitivity).1, "/sensitivity");
    let malformed = get_note(&store, "42").unwrap_err();
    assert_eq!(
        issue(&malformed),
        (
            "validation_failed",
            "id",
            "고른 항목을 찾을 수 없습니다. 다시 골라 주세요."
        )
    );
    let unversioned =
        update_note(&store, &longest.id, &PlannerNotePatch::default(), 0).unwrap_err();
    assert_eq!(issue(&unversioned).1, "expected_version");
    let unversioned = delete_note(&store, &longest.id, 0).unwrap_err();
    assert_eq!(issue(&unversioned).1, "expected_version");

    // Where a note came from is read-only, and links change by their own
    // commands.
    assert!(serde_json::from_value::<PlannerNoteCreate>(
        json!({ "title": "x", "source": "task_description" })
    )
    .is_err());
    assert!(serde_json::from_value::<PlannerNotePatch>(json!({ "links": [] })).is_err());
    assert!(serde_json::from_value::<PlannerNoteLinkTarget>(
        json!({ "target_kind": "task", "target_id": MISSING, "title": "x" })
    )
    .is_err());
    assert!(serde_json::from_value::<PlannerNoteQuery>(json!({ "tag": "x" })).is_err());
    assert_eq!(list(&store, json!({})).unwrap(), [longest]);
}
