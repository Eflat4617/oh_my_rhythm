//! The on-demand reads (`reads.rs`, `pages.rs`) against synthetic pages and
//! the scripted eClass of `tests.rs`; no network.
use super::client::{self, Response};
use super::pages::{self, LectureTime, Slot};
use super::reads::{self, Target};
use super::tests::{fixture, page, run, setup, COURSE, PDF};
use super::*;
use crate::archive::model::ArticleInput;
use chrono::NaiveDate;

const OTHER: &str = "A202631088880202";

fn slot(weekdays: &[u8], start: &str, end: &str, room: Option<&str>) -> Slot {
    Slot {
        weekdays: weekdays.to_vec(),
        start: start.into(),
        end: end.into(),
        room: room.map(str::to_owned),
    }
}
fn paths(setup: &tests::Setup) -> Vec<String> {
    setup
        .fake
        .requests()
        .into_iter()
        .map(|request| request.path)
        .filter(|path| {
            ![
                "/ilos/index.acl",
                "/ilos/main/member/login_form.acl",
                "/ilos/lo/login.acl",
            ]
            .contains(&path.as_str())
        })
        .collect()
}

#[test]
fn lecture_times_are_read_only_in_the_forms_they_state() {
    assert_eq!(
        pages::slots("월,수 10:30~11:45 (가상관 101호)"),
        Some(vec![slot(&[1, 3], "10:30", "11:45", Some("가상관 101호"))])
    );
    assert_eq!(
        pages::slots("화·목 9:00 ~ 10:15"),
        Some(vec![slot(&[2, 4], "09:00", "10:15", None)])
    );
    assert_eq!(
        pages::slots("월 09:00~10:15 A101, 수 13:30-14:45 [B202]"),
        Some(vec![
            slot(&[1], "09:00", "10:15", Some("A101")),
            slot(&[3], "13:30", "14:45", Some("B202")),
        ])
    );
    // The same meeting stated per day is one slot.
    assert_eq!(
        pages::slots("수 10:30~11:45 / 월 10:30~11:45"),
        Some(vec![slot(&[1, 3], "10:30", "11:45", None)])
    );
    // A building whose name starts with a weekday letter is a room, not a day.
    assert_eq!(
        pages::slots("금 13:00~15:45 토마스모어관 301"),
        Some(vec![slot(&[5], "13:00", "15:45", Some("토마스모어관 301"))])
    );
    for unread in [
        "",
        "온라인 강의",
        "시간 미정",
        "월3,4 수3",
        "월 2:00~3:15 PM",
        "월 11:45~10:30",
        "월 10:00~11:00, 월 10:30~11:30",
        "강의시간: 월 10:00~11:00",
        "월 24:00~25:00",
        "월,월 10:00~11:00",
    ] {
        assert_eq!(pages::slots(unread), None, "{unread}");
    }
    let long = format!("월 10:00~11:00 ({})", "가".repeat(61));
    assert_eq!(
        pages::slots(&long),
        Some(vec![slot(&[1], "10:00", "11:00", None)])
    );
    // The front page states weekdays and times, no room (2026-11-25).
    assert_eq!(
        pages::lecture_time(&fixture("submain.html")),
        LectureTime::Slots(vec![slot(&[1, 3], "10:30", "11:45", None)])
    );
    assert_eq!(
        pages::lecture_time(&fixture("submain_online.html")),
        LectureTime::Unreadable
    );
    assert_eq!(pages::lecture_time("<div></div>"), LectureTime::Missing);
}

#[test]
fn materials_keep_weeks_posts_and_only_eclass_files() {
    let posts = pages::materials(&fixture("files_list.html")).unwrap();
    assert_eq!(posts.len(), 3);
    assert_eq!(posts[0].week.as_deref(), Some("1 주"));
    assert_eq!(posts[0].period.as_deref(), Some("9월 1일 ~ 9월 7일"));
    assert_eq!(posts[0].title, "1주차 강의 슬라이드");
    let files: Vec<_> = posts[0]
        .files
        .iter()
        .map(|file| (file.name.as_str(), file.size.as_deref()))
        .collect();
    assert_eq!(
        files,
        [
            ("slides-01.pdf", Some("1.6MB")),
            ("예제 코드.zip", Some("12.0KB"))
        ]
    );
    assert_eq!(
        posts[0].files[0].url,
        "https://eclass.sogang.ac.kr/ilos/co/efile_download.acl?FILE_SEQ=SYNMAT01&CONTENT_SEQ=8100001"
    );
    assert!(posts[1].files.is_empty());
    assert_eq!(posts[2].week.as_deref(), Some("2 주"));
    // The other host's link is left out.
    assert_eq!(posts[2].files.len(), 1);
    assert_eq!(posts[2].files[0].name, "reading-02.pdf");
    assert_eq!(pages::materials(&fixture("files_empty.html")).unwrap(), []);
    assert!(pages::materials("<div class=\"changed\"></div>").is_err());
}

#[test]
fn notifications_are_rows_with_a_course_and_a_label() {
    let rows = pages::notifications(&fixture("notification_list.html")).unwrap();
    assert_eq!(rows.len(), 5, "the row with an invalid key is left out");
    assert_eq!(rows[4].posted, "3시간 전");
    assert_eq!(rows[0].course_key, COURSE);
    assert_eq!(rows[0].item, "2899001");
    assert_eq!(rows[0].kind, "공지사항");
    assert_eq!(
        rows[0].title,
        "새로운 공지사항이 있습니다. \"중간고사 안내\""
    );
    assert_eq!(rows[0].course, "자료구조실습(01)");
    assert_eq!(rows[0].posted, "10월 23일 15:00");
    assert!(!rows[0].read);
    assert!(rows[1].read);
    assert_eq!(rows[2].kind, "강의자료");
    assert_eq!(pages::quoted(&rows[0].title), Some("중간고사 안내"));
    assert_eq!(pages::quoted("따옴표 없음"), None);
    assert_eq!(pages::quoted("“둥근 따옴표”"), Some("둥근 따옴표"));
    assert_eq!(
        pages::notifications(&fixture("notification_empty.html")).unwrap(),
        []
    );
    assert!(pages::notifications("<a onclick=\"goSubjectPage('A1','2','S')\">x</a>").is_err());
    assert_eq!(
        reads::posted_at(
            "10월 23일 15:00",
            NaiveDate::from_ymd_opt(2026, 11, 25).unwrap()
        )
        .as_deref(),
        Some("2026-10-23T15:00")
    );
    // A day after today is last year's.
    assert_eq!(
        reads::posted_at(
            "12월 30일 09:05",
            NaiveDate::from_ymd_opt(2027, 1, 4).unwrap()
        )
        .as_deref(),
        Some("2026-12-30T09:05")
    );
    let today = NaiveDate::from_ymd_opt(2026, 11, 25).unwrap();
    // The forms the list also uses (2026-11-25, live check): a 12-hour time,
    // 어제 and 오늘 with a time, and relative times that name no clock time.
    assert_eq!(
        reads::posted_at("10월 23일 오후 3:05", today).as_deref(),
        Some("2026-10-23T15:05")
    );
    assert_eq!(
        reads::posted_at("어제 오후 03:00", today).as_deref(),
        Some("2026-11-24T15:00")
    );
    assert_eq!(
        reads::posted_at("오늘 오전 9:30", today).as_deref(),
        Some("2026-11-25T09:30")
    );
    assert_eq!(
        reads::posted_at(
            "어제 오후 3:00",
            NaiveDate::from_ymd_opt(2027, 1, 1).unwrap()
        )
        .as_deref(),
        Some("2026-12-31T15:00")
    );
    for relative in ["3시간 전", "약 2시간 전", "어제", "방금 전"] {
        assert_eq!(reads::posted_at(relative, today), None, "{relative}");
    }
}

#[test]
fn a_plan_is_asked_for_with_the_parts_of_its_course_key() {
    let fields = pages::plan_fields(COURSE).unwrap();
    let value = |name: &str| {
        fields
            .iter()
            .find(|(key, _)| *key == name)
            .unwrap()
            .1
            .clone()
    };
    assert_eq!(value("KJKEY"), COURSE);
    assert_eq!(value("ORG_SECT"), "A");
    assert_eq!(value("YEAR"), "2026");
    assert_eq!(value("TERM"), "3");
    assert_eq!(value("LEDG_YEAR"), "2026");
    assert_eq!(value("LEDG_SESSN"), "3");
    assert_eq!(value("LSSN_CD"), "10999901");
    assert_eq!(value("SUBJT_NO"), "01");
    for bad in [
        "",
        "A2026",
        "1202631099990101",
        "AX02631099990101",
        "A2026310999901-1",
    ] {
        assert!(pages::plan_fields(bad).is_none(), "{bad}");
    }
    let plan = pages::syllabus(&fixture("syllabus_plan.html")).unwrap();
    assert_eq!(plan.professor.as_deref(), Some("김교수"));
    assert_eq!(plan.email.as_deref(), Some("instructor@example.org"));
    assert_eq!(
        plan.file,
        Some((
            "2026년도_2학기_자료구조실습_강의계획서.pdf".into(),
            "https://eclass.sogang.ac.kr/ilos/co/plan_download.acl?KJKEY=A202631099990101&FILE_SEQ=SYNPLAN01".into()
        ))
    );
    assert!(!plan.missing);
    let empty = pages::syllabus(&fixture("syllabus_empty.html")).unwrap();
    assert!(empty.missing && empty.file.is_none());
}

#[test]
fn the_new_routes_are_allowed_and_nothing_beside_them() {
    for allowed in [
        "/ilos/cls/st/submain/submain_form.acl",
        "/ilos/cls/st/files/files_list.acl",
        "/ilos/mp/notification_list.acl",
        "/ilos/main/rg/regular_view_pop.acl",
        "/ilos/main/rg/regular_view_plan.acl",
        "/ilos/co/plan_download.acl?KJKEY=A",
    ] {
        let url = Url::parse(&format!("https://eclass.sogang.ac.kr{allowed}")).unwrap();
        assert!(client::validate(&url).is_ok(), "{allowed}");
    }
    for blocked in [
        "/ilos/cls/st/files/files_insert.acl",
        "/ilos/mp/notification_delete.acl",
        "/ilos/main/rg/regular_view_plan_save.acl",
        "/ilos/cls/st/submain/submain_form.acl/../x",
    ] {
        let url = Url::parse(&format!("https://eclass.sogang.ac.kr{blocked}")).unwrap();
        assert!(client::validate(&url).is_err(), "{blocked}");
    }
}

#[tokio::test]
async fn the_timetable_reads_each_course_front_page_and_falls_back_to_its_card() {
    let setup = setup(Some("right"));
    let timetable = reads::timetable(&setup.connector, &setup.fake, &AtomicBool::new(false))
        .await
        .unwrap();
    assert_eq!((timetable.year, timetable.term.as_str()), (2026, "3"));
    assert_eq!(timetable.courses.len(), 2);
    let first = &timetable.courses[0];
    assert_eq!(first.course_key, COURSE);
    assert_eq!(first.slots, [slot(&[1, 3], "10:30", "11:45", None)]);
    assert!(!first.from_card && first.skipped.is_none());
    // The other course's front page says 온라인 강의; its card states a time.
    let second = &timetable.courses[1];
    assert_eq!(second.slots, [slot(&[4], "15:00", "17:45", None)]);
    assert!(second.from_card);
    assert_eq!(
        paths(&setup),
        [
            "/ilos/main/rg/regular_register_list_form.acl",
            "/ilos/main/rg/regular_register_list.acl",
            "/ilos/cls/st/co/eclass_room2.acl",
            "/ilos/cls/st/submain/submain_form.acl",
            "/ilos/cls/st/co/eclass_room2.acl",
            "/ilos/cls/st/submain/submain_form.acl",
        ]
    );
    // Cards without a time (the older layout): the online course is skipped.
    let setup = tests::setup(Some("right"));
    setup.fake.answer(
        "/ilos/main/rg/regular_register_list.acl",
        page(fixture("courses_list.html")),
    );
    let timetable = reads::timetable(&setup.connector, &setup.fake, &AtomicBool::new(false))
        .await
        .unwrap();
    let skipped: Vec<_> = timetable
        .courses
        .iter()
        .filter(|course| course.slots.is_empty())
        .collect();
    assert_eq!(skipped.len(), 1);
    assert!(skipped[0]
        .skipped
        .as_deref()
        .unwrap()
        .contains("읽지 못했습니다"));
    // A course eClass does not let in is skipped with its reason.
    let setup = tests::setup(Some("right"));
    setup.fake.answer(
        &format!("/ilos/cls/st/co/eclass_room2.acl#{OTHER}"),
        page(r#"{"isError":true,"message":"수강 기간이 아닙니다."}"#),
    );
    let timetable = reads::timetable(&setup.connector, &setup.fake, &AtomicBool::new(false))
        .await
        .unwrap();
    assert_eq!(
        timetable.courses[1].skipped.as_deref(),
        Some("강의실에 들어가지 못했습니다: 수강 기간이 아닙니다.")
    );
    assert!(timetable.courses[1].slots.is_empty());
}

#[tokio::test]
async fn reads_need_the_login_and_stop_when_cancelled() {
    let setup = tests::setup(None);
    let error = reads::timetable(&setup.connector, &setup.fake, &AtomicBool::new(false))
        .await
        .unwrap_err();
    assert_eq!(error, client::NO_LOGIN);
    assert!(setup.fake.requests().is_empty());
    let setup = tests::setup(Some("right"));
    let cancelled = AtomicBool::new(true);
    for error in [
        reads::timetable(&setup.connector, &setup.fake, &cancelled)
            .await
            .unwrap_err(),
        reads::materials(&setup.connector, &setup.fake, &cancelled, COURSE)
            .await
            .unwrap_err(),
        reads::syllabus(&setup.connector, &setup.fake, &cancelled, COURSE)
            .await
            .unwrap_err(),
    ] {
        assert_eq!(error, reads::CANCELLED);
    }
    assert!(setup.fake.requests().is_empty());
    // A course key that is not one is never sent.
    assert!(reads::materials(
        &setup.connector,
        &setup.fake,
        &AtomicBool::new(false),
        "A1'); x"
    )
    .await
    .is_err());
    assert!(setup.fake.requests().is_empty());
}

#[tokio::test]
async fn materials_enter_the_course_and_read_its_list() {
    let setup = tests::setup(Some("right"));
    let posts = reads::materials(
        &setup.connector,
        &setup.fake,
        &AtomicBool::new(false),
        COURSE,
    )
    .await
    .unwrap();
    assert_eq!(posts.len(), 3);
    let requests = setup.fake.requests();
    let list = requests
        .iter()
        .find(|request| request.path == "/ilos/cls/st/files/files_list.acl")
        .unwrap();
    assert!(list.form.contains(&("SCH_VALUE".into(), String::new())));
    assert_eq!(
        paths(&setup),
        [
            "/ilos/cls/st/co/eclass_room2.acl",
            "/ilos/cls/st/files/files_list.acl"
        ]
    );
    let empty = reads::materials(
        &setup.connector,
        &setup.fake,
        &AtomicBool::new(false),
        OTHER,
    )
    .await
    .unwrap();
    assert!(empty.is_empty());
}

fn article(external_id: &str, title: &str) -> ArticleInput {
    ArticleInput {
        external_id: external_id.into(),
        canonical_url: "https://eclass.sogang.ac.kr/ilos/main/main_form.acl".into(),
        title: title.into(),
        author: None,
        category: Some("자료구조실습".into()),
        published_at: "2026-10-23".into(),
        modified_at: Some("list:0".into()),
        original: "<p>x</p>".into(),
        unsupported_body: false,
        body_html: "<p>가상의 본문</p>".into(),
        body_text: "가상의 본문".into(),
        resources: Vec::new(),
        etag: None,
        last_modified: None,
    }
}

#[tokio::test]
async fn notifications_lead_to_the_archived_notice_or_the_closest_screen() {
    let setup = tests::setup(Some("right"));
    let today = NaiveDate::from_ymd_opt(2026, 11, 25).unwrap();
    let id = with_store(&setup.store, |s| {
        // Same title in another course, and the course's own notice.
        s.upsert_article(
            SOURCE_ID,
            &article(&format!("{OTHER}-1"), "중간고사 안내"),
            true,
        )?;
        s.upsert_article(
            SOURCE_ID,
            &article(&format!("{COURSE}-9000003"), "중간고사 안내"),
            true,
        )
        .map(|(id, _)| id)
    })
    .unwrap();
    let rows = reads::notifications(
        &setup.connector,
        &setup.fake,
        &AtomicBool::new(false),
        &setup.store,
        today,
    )
    .await
    .unwrap();
    let targets: Vec<_> = rows.iter().map(|row| row.target.clone()).collect();
    assert_eq!(
        targets,
        [
            Target::Notice { document_id: id },
            Target::Tasks,
            Target::Materials,
            Target::Tasks,
            Target::Tasks
        ]
    );
    assert_eq!(rows[0].at.as_deref(), Some("2026-10-23T15:00"));
    assert_eq!(rows[4].at, None);
    assert_eq!(rows[0].kind, "공지사항");
    assert_eq!(paths(&setup), ["/ilos/mp/notification_list.acl"]);
    let list = setup
        .fake
        .requests()
        .into_iter()
        .find(|request| request.path == "/ilos/mp/notification_list.acl")
        .unwrap();
    for field in [("start", "1"), ("display", "20"), ("OPEN_DTM", "")] {
        assert!(
            list.form.contains(&(field.0.into(), field.1.into())),
            "{field:?}"
        );
    }
    // A notice in 휴지통 is not opened from a notification.
    with_store(&setup.store, |s| s.trash_documents(&[id])).unwrap();
    let rows = reads::notifications(
        &setup.connector,
        &setup.fake,
        &AtomicBool::new(false),
        &setup.store,
        today,
    )
    .await
    .unwrap();
    assert_eq!(rows[0].target, Target::Course);
}

#[tokio::test]
async fn a_syllabus_is_sanitized_and_names_its_file() {
    let setup = tests::setup(Some("right"));
    let view = reads::syllabus(
        &setup.connector,
        &setup.fake,
        &AtomicBool::new(false),
        COURSE,
    )
    .await
    .unwrap();
    assert_eq!(view.professor.as_deref(), Some("김교수"));
    assert!(!view.missing);
    for absent in [
        "<script", "<style", "<button", "onclick", "<img", "alert", "plan = 1",
    ] {
        assert!(!view.html.contains(absent), "{absent}: {}", view.html);
    }
    assert!(view.html.contains("<table>") && view.html.contains("가상의 강의 목표 문장입니다."));
    assert!(view.text.contains("강의 개요"));
    assert_eq!(
        view.file.as_ref().map(|file| file.url.as_str()),
        Some("https://eclass.sogang.ac.kr/ilos/co/plan_download.acl?KJKEY=A202631099990101&FILE_SEQ=SYNPLAN01")
    );
    assert_eq!(
        paths(&setup),
        [
            "/ilos/cls/st/co/eclass_room2.acl",
            "/ilos/main/rg/regular_view_pop.acl",
            "/ilos/main/rg/regular_view_plan.acl"
        ]
    );
    let plan = setup
        .fake
        .requests()
        .into_iter()
        .find(|request| request.path == "/ilos/main/rg/regular_view_plan.acl")
        .unwrap();
    assert!(plan.form.contains(&("LSSN_CD".into(), "10999901".into())));
    let missing = reads::syllabus(
        &setup.connector,
        &setup.fake,
        &AtomicBool::new(false),
        OTHER,
    )
    .await
    .unwrap();
    assert!(missing.missing && missing.file.is_none());
}

#[tokio::test]
async fn a_file_is_saved_only_from_eclass_and_only_when_it_is_one() {
    let setup = tests::setup(Some("right"));
    let folder = tempfile::tempdir().unwrap();
    let destination = folder.path().join("slides-01.pdf");
    let url = "https://eclass.sogang.ac.kr/ilos/co/efile_download.acl?FILE_SEQ=SYNMAT01&CONTENT_SEQ=8100001";
    let saved = reads::save_file(
        &setup.connector,
        &setup.fake,
        &AtomicBool::new(false),
        COURSE,
        url,
        &destination,
    )
    .await
    .unwrap();
    assert_eq!(saved.bytes, PDF.len() as u64);
    assert_eq!(std::fs::read(&destination).unwrap(), PDF);
    assert_eq!(
        paths(&setup),
        [
            "/ilos/cls/st/co/eclass_room2.acl",
            "/ilos/co/efile_download.acl",
            "/ilos/co/file_download_v2.acl"
        ]
    );
    let plan = folder.path().join("plan.pdf");
    reads::save_file(
        &setup.connector,
        &setup.fake,
        &AtomicBool::new(false),
        COURSE,
        "https://eclass.sogang.ac.kr/ilos/co/plan_download.acl?KJKEY=A202631099990101&FILE_SEQ=SYNPLAN01",
        &plan,
    )
    .await
    .unwrap();
    assert_eq!(std::fs::read(&plan).unwrap(), PDF);
    setup.fake.clear();
    for refused in [
        "https://elsewhere.example/ilos/co/efile_download.acl?FILE_SEQ=X",
        "https://eclass.sogang.ac.kr/ilos/co/efile_download.acl",
        "https://eclass.sogang.ac.kr/ilos/mp/todo_list.acl?FILE_SEQ=X",
        "https://eclass.sogang.ac.kr/ilos/co/file_download_v2.acl?FILE_SEQ=X",
    ] {
        let target = folder.path().join("refused.pdf");
        assert!(
            reads::save_file(
                &setup.connector,
                &setup.fake,
                &AtomicBool::new(false),
                COURSE,
                refused,
                &target
            )
            .await
            .is_err(),
            "{refused}"
        );
        assert!(!target.exists());
    }
    assert!(
        setup.fake.requests().is_empty(),
        "nothing refused is requested"
    );
    // An error page or bytes that are not the PDF the name says are not written.
    setup
        .fake
        .answer("/ilos/co/file_download_v2.acl", page("<html>오류</html>"));
    let target = folder.path().join("error.pdf");
    assert!(reads::save_file(
        &setup.connector,
        &setup.fake,
        &AtomicBool::new(false),
        COURSE,
        url,
        &target
    )
    .await
    .is_err());
    assert!(!target.exists());
    setup.fake.answer(
        "/ilos/co/file_download_v2.acl",
        Response {
            status: 200,
            mime: Some("application/octet-stream".into()),
            bytes: b"PK not a pdf".to_vec(),
            ..Response::default()
        },
    );
    assert!(reads::save_file(
        &setup.connector,
        &setup.fake,
        &AtomicBool::new(false),
        COURSE,
        url,
        &target
    )
    .await
    .unwrap_err()
    .contains("PDF"));
    assert!(!target.exists());
    // The same bytes under their own name are saved.
    let zip = folder.path().join("예제 코드.zip");
    reads::save_file(
        &setup.connector,
        &setup.fake,
        &AtomicBool::new(false),
        COURSE,
        url,
        &zip,
    )
    .await
    .unwrap();
    assert!(zip.exists());
    assert!(reads::save_file(
        &setup.connector,
        &setup.fake,
        &AtomicBool::new(false),
        COURSE,
        url,
        Path::new("relative.zip")
    )
    .await
    .is_err());
}

#[tokio::test]
async fn a_new_read_cancels_the_one_before_and_a_sync_waits_for_its_turn() {
    let reads = reads::Reads::default();
    assert!(!reads.running());
    reads.cancel();
    let first = reads.begin();
    let second = reads.begin();
    assert!(
        first.flag().load(Ordering::Acquire),
        "the newer read cancels the older"
    );
    assert!(!second.flag().load(Ordering::Acquire));
    drop(first);
    assert!(
        reads.running(),
        "the older read's end leaves the newer registered"
    );
    reads.cancel();
    assert!(second.flag().load(Ordering::Acquire));
    drop(second);
    assert!(!reads.running());
    let setup = tests::setup(Some("right"));
    let turn = setup.connector.session.turn.lock().await;
    let blocked = tokio::time::timeout(std::time::Duration::from_millis(200), run(&setup)).await;
    assert!(blocked.is_err(), "a sync waits while a read holds the turn");
    assert!(setup.fake.requests().is_empty());
    drop(turn);
    run(&setup).await.unwrap();
}
