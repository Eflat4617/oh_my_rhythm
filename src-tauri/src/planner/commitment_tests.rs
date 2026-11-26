//! The appointment commands (PHASE3-PLAN B8): the payload and its
//! occurrences, the version a change needs, the availability version every
//! write moves, Google Calendar's read-only appointments, and the refusals
//! in Korean.
use ohmydate_domain::{Commitment, CommitmentSource, ExternalEvent, Instant, Version};
use serde_json::{json, Value};

use super::commands::{
    create_commitment, delete_commitment, get_availability, list_commitments, update_commitment,
};
use super::error::PlannerError;
use super::model::{
    PlannerCommitment, PlannerCommitmentCreate, PlannerCommitmentPage, PlannerCommitmentPatch,
    PlannerCommitmentQuery,
};
use super::plan_tests::enabled;
use crate::storage::planner::temp_planner_store;
use crate::storage::Store;

fn from<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap()
}

/// A weekly seminar: Tuesdays 14:00–16:00 in Seoul from 17 November 2026.
fn seminar() -> Value {
    json!({
        "title": "대학원 세미나",
        "start_at": "2026-11-17T14:00:00+09:00",
        "end_at": "2026-11-17T16:00:00+09:00",
        "time_zone": "Asia/Seoul",
        "rrule": "FREQ=WEEKLY;BYDAY=TU"
    })
}

fn create(store: &Store, value: Value) -> Result<PlannerCommitment, PlannerError> {
    create_commitment(store, &from::<PlannerCommitmentCreate>(value))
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

fn list(store: &Store, value: Value) -> Result<PlannerCommitmentPage, PlannerError> {
    list_commitments(store, &from::<PlannerCommitmentQuery>(value))
}

fn window(from: &str, to: &str) -> Value {
    json!({ "from": from, "to": to })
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

/// An appointment the calendar sync imported; no command can make one.
fn imported(store: &Store) -> PlannerCommitment {
    store
        .planner_write(|unit| {
            let now = unit.clock.now();
            let commitment = Commitment {
                id: unit.ids.next_id(),
                title: "치과".into(),
                start_at: Instant::parse_rfc3339("2026-11-18T01:00:00Z").unwrap(),
                end_at: Instant::parse_rfc3339("2026-11-18T02:00:00Z").unwrap(),
                time_zone: "Asia/Seoul".into(),
                rrule: None,
                source: CommitmentSource::Google,
                external: Some(ExternalEvent {
                    calendar_id: "primary".into(),
                    event_id: "event-1".into(),
                    etag: None,
                }),
                kind: ohmydate_domain::CommitmentKind::Appointment,
                term_id: None,
                course_key: None,
                location: None,
                version: Version::INITIAL,
                created_at: now,
                updated_at: now,
            };
            ohmydate_store::commitments::insert(unit.connection, &commitment)?;
            Ok(PlannerCommitment::from(&commitment))
        })
        .unwrap()
}

#[test]
fn an_appointment_round_trips_and_lists_its_occurrences() {
    let (_directory, store, _clock) = enabled();
    assert_eq!(hours_version(&store), 1);
    let created = create(&store, seminar()).unwrap();
    assert_eq!(
        serde_json::to_value(&created).unwrap(),
        json!({
            "id": created.id,
            "title": "대학원 세미나",
            "start_at": "2026-11-17T05:00:00.000Z",
            "end_at": "2026-11-17T07:00:00.000Z",
            "time_zone": "Asia/Seoul",
            "rrule": "FREQ=WEEKLY;BYDAY=TU",
            "source": "manual",
            "kind": "appointment",
            "term_id": null,
            "course_key": null,
            "location": null,
            "version": 1,
            "created_at": "2026-11-13T12:00:00.000Z",
            "updated_at": "2026-11-13T12:00:00.000Z"
        })
    );
    // An appointment changes what time a plan may use.
    assert_eq!(hours_version(&store), 2);

    let page = list(
        &store,
        window("2026-11-16T00:00:00+09:00", "2026-12-01T00:00:00+09:00"),
    )
    .unwrap();
    let mut expected = serde_json::to_value(&created).unwrap();
    expected["occurrences"] = json!([
        { "start_at": "2026-11-17T05:00:00.000Z", "end_at": "2026-11-17T07:00:00.000Z" },
        { "start_at": "2026-11-24T05:00:00.000Z", "end_at": "2026-11-24T07:00:00.000Z" }
    ]);
    assert_eq!(
        serde_json::to_value(&page).unwrap(),
        json!({ "items": [expected], "next_cursor": null })
    );
    // One with a rule is listed even where it has no occurrence; one that
    // happens once only where it overlaps.
    let once = create(
        &store,
        json!({
            "title": "면담", "start_at": "2026-11-18T10:00:00+09:00",
            "end_at": "2026-11-18T10:30:00+09:00", "time_zone": "Asia/Seoul", "source": "caldav"
        }),
    )
    .unwrap();
    assert_eq!((once.rrule, once.source), (None, "caldav"));
    let wednesday = list(
        &store,
        window("2026-11-18T00:00:00+09:00", "2026-11-19T00:00:00+09:00"),
    )
    .unwrap();
    let shown: Vec<(&str, usize)> = wednesday
        .items
        .iter()
        .map(|item| (item.commitment.title.as_str(), item.occurrences.len()))
        .collect();
    assert_eq!(shown, [("대학원 세미나", 0), ("면담", 1)]);
    let thursday = list(
        &store,
        window("2026-11-19T00:00:00+09:00", "2026-11-20T00:00:00+09:00"),
    )
    .unwrap();
    assert_eq!(thursday.items.len(), 1);

    // Pages follow the id order.
    let first = list(
        &store,
        json!({ "from": "2026-11-18T00:00:00Z", "to": "2026-11-19T00:00:00Z", "limit": 1 }),
    )
    .unwrap();
    let cursor = first.next_cursor.clone().unwrap();
    assert_eq!(cursor, first.items[0].commitment.id);
    let rest = list(
        &store,
        json!({ "from": "2026-11-18T00:00:00Z", "to": "2026-11-19T00:00:00Z", "limit": 1, "cursor": cursor }),
    )
    .unwrap();
    assert_eq!(rest.items.len(), 1);
    assert_ne!(rest.items[0].commitment.id, first.items[0].commitment.id);
}

#[test]
fn a_patch_changes_what_it_names_and_null_ends_the_repetition() {
    let (_directory, store, _clock) = enabled();
    let created = create(&store, seminar()).unwrap();
    let renamed = patch(&store, &created, json!({ "title": "세미나 발표" })).unwrap();
    assert_eq!(
        (
            renamed.title.as_str(),
            renamed.version,
            renamed.rrule.as_deref()
        ),
        ("세미나 발표", 2, Some("FREQ=WEEKLY;BYDAY=TU"))
    );
    assert_eq!(hours_version(&store), 3);

    let stale = patch(&store, &created, json!({ "title": "옛 판" })).unwrap_err();
    assert_eq!(stale.code, "version_conflict");
    assert_eq!(
        stale.message,
        "그사이 다른 곳에서 바뀌었습니다. 최신 내용을 불러온 뒤 다시 시도해 주세요."
    );
    assert_eq!(hours_version(&store), 3, "a refused patch moves nothing");

    let once = patch(
        &store,
        &renamed,
        json!({ "rrule": null, "end_at": "2026-11-17T15:30:00+09:00" }),
    )
    .unwrap();
    assert_eq!(
        (once.rrule.clone(), once.end_at.as_str(), once.version),
        (None, "2026-11-17T06:30:00.000Z", 3)
    );
    // An absent rule stays as it is; an empty patch is still a new version.
    let touched = patch(&store, &once, json!({})).unwrap();
    assert_eq!((touched.rrule.clone(), touched.version), (None, 4));
    assert_eq!(hours_version(&store), 5);
    let again = patch(&store, &touched, json!({ "rrule": "FREQ=DAILY;COUNT=3" })).unwrap();
    assert_eq!(again.rrule.as_deref(), Some("FREQ=DAILY;COUNT=3"));
}

#[test]
fn a_delete_needs_the_current_version_and_moves_the_hours() {
    let (_directory, store, _clock) = enabled();
    let created = create(&store, seminar()).unwrap();
    let renamed = patch(&store, &created, json!({ "title": "세미나 발표" })).unwrap();
    let stale = delete_commitment(&store, &created.id, created.version).unwrap_err();
    assert_eq!(stale.code, "version_conflict");
    delete_commitment(&store, &renamed.id, renamed.version).unwrap();
    assert_eq!(hours_version(&store), 4);
    let month = window("2026-11-01T00:00:00Z", "2026-12-01T00:00:00Z");
    assert!(list(&store, month).unwrap().items.is_empty());
    let gone = delete_commitment(&store, &renamed.id, renamed.version + 1).unwrap_err();
    assert_eq!(
        (gone.code, gone.message.as_str()),
        (
            "not_found",
            "약속을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다."
        )
    );
    let gone = patch(&store, &renamed, json!({ "title": "x" })).unwrap_err();
    assert_eq!(gone.code, "not_found");
}

#[test]
fn google_is_no_source_to_write_and_its_appointments_are_read_only() {
    let (_directory, store, _clock) = enabled();
    for source in ["google", "outlook"] {
        let mut value = seminar();
        value["source"] = json!(source);
        let refused = create(&store, value).unwrap_err();
        assert_eq!(
            issue(&refused),
            (
                "validation_failed",
                "/source",
                "약속의 출처를 확인해 주세요."
            )
        );
    }
    let manual = create(&store, seminar()).unwrap();
    let refused = patch(&store, &manual, json!({ "source": "google" })).unwrap_err();
    assert_eq!(issue(&refused).1, "/source");
    assert_eq!(hours_version(&store), 2, "only the one create");

    let google = imported(&store);
    let read_only = "Google 캘린더에서 가져온 약속은 여기서 바꾸거나 지울 수 없습니다.";
    // With the right version and with a stale one.
    for version in [google.version, google.version + 4] {
        let refused = update_commitment(
            &store,
            &google.id,
            &from::<PlannerCommitmentPatch>(json!({ "title": "x" })),
            version,
        )
        .unwrap_err();
        assert_eq!(
            (refused.code, refused.message.as_str()),
            ("illegal_transition", read_only)
        );
        let refused = delete_commitment(&store, &google.id, version).unwrap_err();
        assert_eq!(
            (refused.code, refused.message.as_str()),
            ("illegal_transition", read_only)
        );
    }
    // It is listed like any other, as `google`.
    let page = list(
        &store,
        window("2026-11-18T00:00:00Z", "2026-11-19T00:00:00Z"),
    )
    .unwrap();
    let google_item = page
        .items
        .iter()
        .find(|item| item.commitment.id == google.id)
        .unwrap();
    assert_eq!(google_item.commitment, google);
    assert_eq!(google_item.commitment.source, "google");
    assert_eq!(hours_version(&store), 2);
}

#[test]
fn appointment_writes_wait_for_the_extension_but_the_list_does_not() {
    let (_directory, store, _clock) = temp_planner_store();
    let off = create(&store, seminar()).unwrap_err();
    assert_eq!(
        (off.code, off.message.as_str()),
        ("forbidden", "계획 확장 기능이 꺼져 있습니다.")
    );
    store.set_enabled("planner", true).unwrap();
    let created = create(&store, seminar()).unwrap();
    store.set_enabled("planner", false).unwrap();
    assert_eq!(
        patch(&store, &created, json!({ "title": "x" }))
            .unwrap_err()
            .code,
        "forbidden"
    );
    assert_eq!(
        delete_commitment(&store, &created.id, created.version)
            .unwrap_err()
            .code,
        "forbidden"
    );
    let page = list(
        &store,
        window("2026-11-17T00:00:00Z", "2026-11-18T00:00:00Z"),
    )
    .unwrap();
    assert_eq!(page.items[0].commitment, created);
    assert_eq!(hours_version(&store), 2);
}

#[test]
fn refused_appointments_name_the_field_in_korean() {
    let (_directory, store, _clock) = enabled();
    let with = |field: &str, value: Value| {
        let mut input = seminar();
        input[field] = value;
        create(&store, input).unwrap_err()
    };
    for (field, value, path, message) in [
        (
            "title",
            json!(""),
            "/title",
            "제목은 1자에서 200자까지 쓸 수 있습니다.",
        ),
        (
            "title",
            json!("가".repeat(201)),
            "/title",
            "제목은 1자에서 200자까지 쓸 수 있습니다.",
        ),
        (
            "title",
            json!("a\u{0}b"),
            "/title",
            "제목에 쓸 수 없는 문자가 있습니다.",
        ),
        (
            "start_at",
            json!("내일"),
            "/start_at",
            "시작 시각을 확인해 주세요.",
        ),
        (
            "start_at",
            json!("2015-01-01T00:00:00Z"),
            "/start_at",
            "10년보다 더 전에 시작하는 약속은 만들 수 없습니다.",
        ),
        (
            "end_at",
            json!("2026-11-17T13:00:00+09:00"),
            "/end_at",
            "끝나는 시각은 시작 시각보다 늦어야 합니다.",
        ),
        (
            "rrule",
            json!("FREQ=HOURLY"),
            "/rrule",
            "반복 규칙을 확인해 주세요.",
        ),
        (
            "rrule",
            json!("FREQ=DAILY;COUNT=1001"),
            "/rrule",
            "반복 횟수는 1,000번까지 정할 수 있습니다.",
        ),
        (
            "time_zone",
            json!("Mars/Olympus"),
            "/time_zone",
            "시간대를 확인해 주세요.",
        ),
    ] {
        let refused = with(field, value);
        assert_eq!(
            issue(&refused),
            ("validation_failed", path, message),
            "{field}"
        );
        assert_eq!(refused.message, message);
    }
    // A blank title is a title for an appointment (the core keeps it as written).
    assert_eq!(
        create(&store, {
            let mut input = seminar();
            input["title"] = json!(" ");
            input
        })
        .unwrap()
        .title,
        " "
    );

    let created = create(&store, seminar()).unwrap();
    let malformed =
        update_commitment(&store, "42", &PlannerCommitmentPatch::default(), 1).unwrap_err();
    assert_eq!(issue(&malformed).1, "id");
    let unversioned =
        update_commitment(&store, &created.id, &PlannerCommitmentPatch::default(), 0).unwrap_err();
    assert_eq!(issue(&unversioned).1, "expected_version");
    assert!(serde_json::from_value::<PlannerCommitmentPatch>(json!({ "external": {} })).is_err());
    assert!(serde_json::from_value::<PlannerCommitmentQuery>(json!({ "from": "x" })).is_err());
}

#[test]
fn a_window_too_long_too_full_or_backwards_is_refused_in_korean() {
    let (_directory, store, _clock) = enabled();
    let refused = list(
        &store,
        window("2026-11-01T00:00:30Z", "2026-11-02T00:00:00Z"),
    )
    .unwrap_err();
    assert_eq!(
        issue(&refused),
        ("validation_failed", "/from", "기간을 확인해 주세요.")
    );
    let refused = list(
        &store,
        window("2026-01-01T00:00:00Z", "2027-01-03T00:00:00Z"),
    )
    .unwrap_err();
    assert_eq!(
        issue(&refused),
        (
            "validation_failed",
            "/to",
            "기간은 366일까지 볼 수 있습니다."
        )
    );
    let garbage = list(
        &store,
        json!({ "from": "2026-11-01T00:00:00Z", "to": "2026-11-02T00:00:00Z", "cursor": "x" }),
    )
    .unwrap_err();
    assert_eq!(issue(&garbage).1, "cursor");

    create(&store, seminar()).unwrap();
    // A window that runs backwards is noticed when a rule is expanded.
    let backwards = list(
        &store,
        window("2026-12-01T00:00:00Z", "2026-11-01T00:00:00Z"),
    )
    .unwrap_err();
    assert_eq!(
        issue(&backwards),
        (
            "validation_failed",
            "/rrule",
            "기간의 끝은 시작보다 늦어야 합니다."
        )
    );
    // Six daily appointments over a year are more than one page may expand.
    for hour in 0..6 {
        create(
            &store,
            json!({
                "title": format!("매일 {hour}"), "start_at": format!("2026-11-14T0{hour}:00:00Z"),
                "end_at": format!("2026-11-14T0{hour}:30:00Z"), "time_zone": "Asia/Seoul",
                "rrule": "FREQ=DAILY"
            }),
        )
        .unwrap();
    }
    let full = list(
        &store,
        window("2026-11-14T00:00:00Z", "2027-11-14T00:00:00Z"),
    )
    .unwrap_err();
    assert_eq!(
        issue(&full),
        (
            "validation_failed",
            "/to",
            "기간 안의 약속이 너무 많습니다. 기간을 줄여 주세요."
        )
    );
    // Smaller pages of the same window pass.
    let paged = list(
        &store,
        json!({ "from": "2026-11-14T00:00:00Z", "to": "2027-11-14T00:00:00Z", "limit": 2 }),
    )
    .unwrap();
    assert_eq!(paged.items.len(), 2);
}
