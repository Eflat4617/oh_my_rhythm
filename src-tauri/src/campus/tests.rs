//! 생활 정보's commands over a real store and a fake transport: the only
//! requests are robots.txt and the calendar page, and only from 받기. Nothing
//! here contacts the school.
use super::commands::{
    dorm_menu, events, fetch_calendar, save_settings, status, CALENDAR_OFF, OFF,
};
use super::network::{PAGE_LIMIT, ROBOTS_LIMIT};
use super::{model::*, Fetcher, CANCELLED};
use crate::archive::model::{ArticleInput, SourceDefinition};
use crate::archive::network::{Access, Fetch, FetchError, TOO_LARGE};
use crate::archive::sync::{SharedStore, Transport};
use crate::extensions::{Registry, CAMPUS, NOTICES};
use crate::operation_gate::AdmissionGate;
use crate::storage::temp_store;
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use url::Url;

const PAGE: &str = include_str!("fixtures/academic-calendar.html");
const ROBOTS: &str = "User-agent: *\nAllow: /\nUser-agent: KakaoBot\nAllow: /\n";
const CALENDAR: &str = "/ko/academic-support/calendar";

enum Reply {
    Answer(Result<Fetch, FetchError>),
    /// Waits for cancellation, as the transport does, and reports it.
    UntilCancelled,
    /// The page arrives, but cancellation was asked for meanwhile.
    AfterCancel(&'static str),
}

#[derive(Default)]
struct Fake {
    replies: Mutex<VecDeque<Reply>>,
    requests: Mutex<Vec<String>>,
}

impl Fake {
    fn new(replies: Vec<Reply>) -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(replies.into()),
            requests: Mutex::default(),
        })
    }
    fn routes(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
    fn exhausted(&self) -> bool {
        self.replies.lock().unwrap().is_empty()
    }
}

impl Transport for Fake {
    async fn fetch(
        &self,
        url: &Url,
        validators: Option<(Option<String>, Option<String>)>,
        limit: usize,
        cancel: &AtomicBool,
        access: Access,
    ) -> Result<Fetch, FetchError> {
        assert_eq!(access, Access::Campus);
        assert!(validators.is_none());
        rhythm_sources::campus::validate_url(url).expect("a campus route");
        let route = url[url::Position::BeforePath..url::Position::AfterQuery].to_string();
        assert_eq!(
            limit,
            if route == "/robots.txt" {
                ROBOTS_LIMIT
            } else {
                PAGE_LIMIT
            }
        );
        self.requests.lock().unwrap().push(route);
        let reply = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected extra fetch");
        match reply {
            Reply::Answer(answer) => answer,
            Reply::UntilCancelled => {
                super::cancelled(cancel).await;
                Err("사용자가 동기화를 중단했습니다.".into())
            }
            Reply::AfterCancel(page) => {
                cancel.store(true, Ordering::Release);
                html(page)
            }
        }
    }
}

fn body(bytes: &[u8], mime: Option<&str>) -> Result<Fetch, FetchError> {
    Ok(Fetch::Body {
        bytes: bytes.to_vec(),
        mime: mime.map(str::to_string),
        etag: None,
        last_modified: None,
    })
}
fn html(page: &str) -> Result<Fetch, FetchError> {
    body(page.as_bytes(), Some("text/html"))
}
fn robots() -> Reply {
    Reply::Answer(body(ROBOTS.as_bytes(), Some("text/plain")))
}
fn page(value: &str) -> Reply {
    Reply::Answer(html(value))
}

/// A page of `year` whose tabs offer `offered`, with one row per event.
fn calendar_page(year: i32, offered: &[i32], rows: &[(&str, &str)]) -> String {
    let tabs: String = offered
        .iter()
        .map(|year| format!("<div class=\"text-sm\"><div>{year}학년도</div></div>"))
        .collect();
    let rows: String = rows
        .iter()
        .map(|(date, title)| {
            format!("<div class=\"items-center flex\"><div class=\"min-w-[240px]\">{date}</div><div class=\"w-full\"><p>{title}</p></div></div>")
        })
        .collect();
    format!(
        "<html><body><div class=\"justify-around hidden md:flex\">{tabs}</div>\
         <div class=\"text-[#1E1E1E] font-bold\">{year}학년도 학사 일정</div>\
         <div class=\"hidden md:block\"><div class=\"flex w-full\"><div class=\"min-w-[240px]\"><div>3월</div><div>March</div></div>\
         <div class=\"w-full h-full\">{rows}</div></div></div></body></html>"
    )
}

struct Fixture {
    _directory: tempfile::TempDir,
    store: SharedStore,
    gate: Arc<AdmissionGate>,
    registry: Registry,
}

impl Fixture {
    fn new() -> Self {
        let (directory, store) = temp_store();
        store.set_enabled(CAMPUS, true).unwrap();
        Self {
            _directory: directory,
            store: Arc::new(Mutex::new(store)),
            gate: Arc::new(AdmissionGate::default()),
            registry: Registry::new(
                crate::archive::sync::Controller::new(),
                crate::studium::controller::Controller::new(),
                Default::default(),
            ),
        }
    }
    fn fetcher(&self) -> &Arc<Fetcher> {
        self.registry.campus()
    }
    async fn fetch(&self, fake: &Fake, year: i32) -> Result<CampusStatus, String> {
        fetch_calendar(&self.store, &self.gate, self.fetcher(), fake, year).await
    }
    fn status(&self) -> CampusStatus {
        status(&self.store.lock().unwrap(), self.fetcher()).unwrap()
    }
    fn events(&self, from: &str, to: &str) -> Vec<(String, String, String)> {
        events(&self.store.lock().unwrap(), from, to)
            .unwrap()
            .into_iter()
            .map(|event| (event.start_day, event.end_day, event.title))
            .collect()
    }
    fn settings(&self, settings: CampusSettings) -> Result<CampusStatus, String> {
        save_settings(&self.store.lock().unwrap(), self.fetcher(), &settings)
    }
    /// The 2031 page read once, through `?tab=` nothing.
    async fn read_2031(&self) {
        let fake = Fake::new(vec![robots(), page(PAGE)]);
        self.fetch(&fake, 2031).await.unwrap();
    }
}

fn years(status: &CampusStatus) -> Vec<(i32, u32, u32)> {
    status
        .calendar
        .years
        .iter()
        .map(|year| (year.year, year.events, year.skipped))
        .collect()
}

#[tokio::test(start_paused = true)]
async fn receiving_reads_robots_then_the_year_and_keeps_its_rows() {
    let fixture = Fixture::new();
    let fake = Fake::new(vec![robots(), page(PAGE)]);
    let status = fixture.fetch(&fake, 2031).await.unwrap();
    assert_eq!(fake.routes(), ["/robots.txt", CALENDAR]);
    assert_eq!(years(&status), [(2031, 20, 2)]);
    assert_eq!(
        status.calendar.offered_years,
        [2032, 2031, 2030, 2029, 2028, 2027]
    );
    assert!(!status.calendar.fetching);
    let last = status.calendar.last.unwrap();
    assert_eq!(
        (last.year, last.result.as_str(), last.error),
        (2031, "ok", None)
    );
    assert_eq!(
        fixture.events("2031-11-01", "2031-11-30"),
        [
            (
                "2031-11-21".into(),
                "2031-11-21".into(),
                "휴학원서 제출 마감".into()
            ),
            (
                "2031-11-21".into(),
                "2031-11-21".into(),
                "스터디 데이(휴강일)".into()
            ),
        ]
    );
    assert_eq!(
        fixture.events("2032-01-01", "2032-01-10"),
        [(
            "2031-12-30".into(),
            "2032-01-02".into(),
            "학기말성적 확인".into()
        )]
    );
    // The next 받기 asks for the year's tab directly.
    let fake = Fake::new(vec![robots(), page(PAGE)]);
    fixture.fetch(&fake, 2031).await.unwrap();
    assert_eq!(fake.routes(), ["/robots.txt", &format!("{CALENDAR}?tab=1")]);
    assert_eq!(
        years(&fixture.status()),
        [(2031, 20, 2)],
        "replaced, not doubled"
    );
}

#[tokio::test(start_paused = true)]
async fn another_year_comes_from_its_tab_and_a_shifted_tab_is_followed_once() {
    let fixture = Fixture::new();
    let year_2032 = calendar_page(2032, &[2032, 2031, 2030], &[("3. 2(화)", "개강")]);
    let fake = Fake::new(vec![robots(), page(PAGE), page(&year_2032)]);
    let status = fixture.fetch(&fake, 2032).await.unwrap();
    assert_eq!(
        fake.routes(),
        ["/robots.txt", CALENDAR, &format!("{CALENDAR}?tab=0")]
    );
    assert_eq!(years(&status), [(2032, 1, 0)]);
    assert_eq!(status.calendar.offered_years, [2032, 2031, 2030]);
    assert_eq!(
        fixture.events("2032-03-01", "2032-03-31"),
        [("2032-03-02".into(), "2032-03-02".into(), "개강".into())]
    );

    // The school added 2033: the remembered tab of 2031 now shows 2032.
    let shifted = calendar_page(2032, &[2033, 2032, 2031], &[("3. 2(화)", "개강")]);
    let year_2031 = PAGE.replace(
        "<div>2032학년도</div>",
        "<div>2033학년도</div><div>2032학년도</div>",
    );
    let fake = Fake::new(vec![robots(), page(&shifted), page(&year_2031)]);
    let status = fixture.fetch(&fake, 2031).await.unwrap();
    assert_eq!(
        fake.routes(),
        [
            "/robots.txt",
            &format!("{CALENDAR}?tab=1"),
            &format!("{CALENDAR}?tab=2")
        ]
    );
    assert_eq!(years(&status), [(2032, 1, 0), (2031, 20, 2)]);

    // Only once: a second page of the wrong year fails the 받기.
    let fake = Fake::new(vec![robots(), page(PAGE), page(PAGE)]);
    let error = fixture.fetch(&fake, 2030).await.unwrap_err();
    assert_eq!(
        error,
        "학교 홈페이지의 학년도 목록을 확인하지 못했습니다. 잠시 뒤 다시 받아 주세요."
    );
    assert!(fake.exhausted());
    assert_eq!(fake.routes().len(), 3);
    assert_eq!(years(&fixture.status()), [(2032, 1, 0), (2031, 20, 2)]);
}

#[tokio::test(start_paused = true)]
async fn a_year_the_page_does_not_offer_fails_and_keeps_every_row() {
    let fixture = Fixture::new();
    fixture.read_2031().await;
    let offered = calendar_page(2031, &[2031, 2030], &[]);
    let fake = Fake::new(vec![robots(), page(&offered)]);
    let error = fixture.fetch(&fake, 2040).await.unwrap_err();
    assert_eq!(error, "학교 홈페이지에 2040학년도 학사 일정이 없습니다.");
    assert_eq!(fake.routes(), ["/robots.txt", CALENDAR]);
    let status = fixture.status();
    assert_eq!(years(&status), [(2031, 20, 2)]);
    assert_eq!(
        status.calendar.offered_years,
        [2031, 2030],
        "what the page offered now"
    );
    let last = status.calendar.last.unwrap();
    assert_eq!((last.year, last.result.as_str()), (2040, "failed"));
    assert_eq!(last.error.as_deref(), Some(error.as_str()));
}

#[tokio::test(start_paused = true)]
async fn robots_refusals_stop_before_the_page() {
    for (reply, message) in [
        (
            Reply::Answer(body(b"User-agent: *\nDisallow: /ko/\n", Some("text/plain"))),
            Some("학교의 수집 정책에서 학사 일정 페이지를 허용하지 않습니다."),
        ),
        (
            Reply::Answer(body(
                b"User-agent: Rhythm\nDisallow: /\n",
                Some("text/plain"),
            )),
            Some("학교의 수집 정책에서 학사 일정 페이지를 허용하지 않습니다."),
        ),
        (Reply::Answer(html("<html>error</html>")), None),
        (Reply::Answer(body(&[0xff], Some("text/plain"))), None),
        (
            Reply::Answer(body(
                b"User-agent: *\nCrawl-delay: 61\n",
                Some("text/plain"),
            )),
            None,
        ),
        (
            Reply::Answer(Ok(Fetch::Redirect(
                Url::parse("https://www.sogang.ac.kr/ko/home").unwrap(),
            ))),
            None,
        ),
        (
            Reply::Answer(Err(FetchError::http(403, "HTTP 403".into()))),
            None,
        ),
    ] {
        let fixture = Fixture::new();
        let fake = Fake::new(vec![reply]);
        let error = fixture.fetch(&fake, 2031).await.unwrap_err();
        if let Some(message) = message {
            assert_eq!(error, message);
        }
        assert_eq!(fake.routes(), ["/robots.txt"], "{error}");
        let status = fixture.status();
        assert_eq!(years(&status), []);
        assert_eq!(
            status.calendar.last.unwrap().error.as_deref(),
            Some(error.as_str())
        );
    }
}

#[tokio::test(start_paused = true)]
async fn redirects_other_answers_and_oversized_pages_change_nothing() {
    let size = "학사 일정 페이지가 받을 수 있는 크기(4MB)를 넘었습니다.";
    for (reply, message) in [
        (
            Ok(Fetch::Redirect(
                Url::parse("https://www.sogang.ac.kr/ko/academic-support/calendar?tab=0").unwrap(),
            )),
            "학교 홈페이지가 학사 일정 대신 다른 주소로 안내했습니다.",
        ),
        (
            Ok(Fetch::NotModified),
            "학사 일정 페이지의 응답을 확인하지 못했습니다.",
        ),
        (
            body(b"{}", Some("application/json")),
            "학교 홈페이지가 학사 일정 대신 다른 형식의 자료를 보냈습니다.",
        ),
        (
            body(&[0xff, 0xfe], Some("text/html")),
            "학사 일정 페이지의 글자를 읽지 못했습니다.",
        ),
        (body(&vec![b' '; PAGE_LIMIT + 1], Some("text/html")), size),
        (Err(TOO_LARGE.into()), size),
        (
            html("<html><body>점검 중입니다.</body></html>"),
            "학사 일정 페이지에서 학년도를 찾지 못했습니다.",
        ),
        (
            html(&PAGE.replace("hidden md:block", "hidden lg:block")),
            "학사 일정 표를 찾지 못했습니다.",
        ),
        (
            Err(FetchError::http(
                503,
                "학교 서버에 일시적인 오류가 발생했습니다. (HTTP 503)".into(),
            )),
            "학교 서버에 일시적인 오류가 발생했습니다. (HTTP 503)",
        ),
    ] {
        let fixture = Fixture::new();
        fixture.read_2031().await;
        let fake = Fake::new(vec![robots(), Reply::Answer(reply)]);
        assert_eq!(fixture.fetch(&fake, 2031).await.unwrap_err(), message);
        // One page request: the redirect is never followed.
        assert_eq!(fake.routes(), ["/robots.txt", &format!("{CALENDAR}?tab=1")]);
        let status = fixture.status();
        assert_eq!(years(&status), [(2031, 20, 2)], "{message}");
        assert_eq!(fixture.events("2031-03-01", "2031-03-31").len(), 3);
        let last = status.calendar.last.unwrap();
        assert_eq!(
            (last.result.as_str(), last.error.as_deref()),
            ("failed", Some(message))
        );
    }
}

/// Starts a 받기 of 2031 whose page waits for cancellation, and returns once
/// the page is requested.
async fn waiting(fixture: &Fixture) -> tokio::task::JoinHandle<Result<CampusStatus, String>> {
    let fake = Fake::new(vec![robots(), Reply::UntilCancelled]);
    let (store, gate, fetcher, transport) = (
        fixture.store.clone(),
        fixture.gate.clone(),
        fixture.fetcher().clone(),
        fake.clone(),
    );
    let task =
        tokio::spawn(
            async move { fetch_calendar(&store, &gate, &fetcher, &*transport, 2031).await },
        );
    while fake.routes().len() < 2 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(fixture.status().calendar.fetching);
    task
}

#[tokio::test(start_paused = true)]
async fn cancelling_or_turning_it_off_drops_the_answer() {
    let fixture = Fixture::new();
    let task = waiting(&fixture).await;
    // `campus_cancel_fetch`.
    fixture.fetcher().cancel_calendar();
    assert_eq!(task.await.unwrap().unwrap_err(), CANCELLED);

    let task = waiting(&fixture).await;
    {
        let store = fixture.store.lock().unwrap();
        fixture.registry.set(&store, CAMPUS, false).unwrap();
    }
    assert_eq!(task.await.unwrap().unwrap_err(), OFF);
    fixture
        .store
        .lock()
        .unwrap()
        .set_enabled(CAMPUS, true)
        .unwrap();

    let task = waiting(&fixture).await;
    fixture
        .settings(CampusSettings {
            academic_calendar: false,
            dorm_menu: false,
            cafeteria_menu: false,
            cafeteria_daily: false,
        })
        .unwrap();
    assert_eq!(task.await.unwrap().unwrap_err(), CALENDAR_OFF);
    fixture
        .settings(CampusSettings {
            academic_calendar: true,
            dorm_menu: false,
            cafeteria_menu: false,
            cafeteria_daily: false,
        })
        .unwrap();

    // Exit and maintenance cancel the same way (`Registry::stop_all`).
    let task = waiting(&fixture).await;
    fixture.registry.stop_all();
    assert_eq!(task.await.unwrap().unwrap_err(), CANCELLED);

    // A page that arrives after cancellation is dropped too.
    let fake = Fake::new(vec![robots(), Reply::AfterCancel(PAGE)]);
    assert_eq!(fixture.fetch(&fake, 2031).await.unwrap_err(), CANCELLED);
    assert!(fake.exhausted());

    let status = fixture.status();
    assert!(!status.calendar.fetching);
    assert_eq!(years(&status), [], "nothing stored");
    assert_eq!(
        status.calendar.last, None,
        "a cancelled 받기 records nothing"
    );
    // And the next 받기 runs.
    fixture.read_2031().await;
    assert_eq!(years(&fixture.status()), [(2031, 20, 2)]);
}

#[tokio::test(start_paused = true)]
async fn refusals_before_a_request_send_nothing() {
    let fixture = Fixture::new();
    let fake = Fake::new(vec![]);
    for year in [1999, 2101] {
        assert_eq!(
            fixture.fetch(&fake, year).await.unwrap_err(),
            "학년도를 확인해 주세요."
        );
    }
    let held = fixture.fetcher().begin().unwrap();
    assert_eq!(
        fixture.fetch(&fake, 2031).await.unwrap_err(),
        "학사 일정을 이미 받고 있습니다."
    );
    drop(held);
    fixture
        .settings(CampusSettings {
            academic_calendar: false,
            dorm_menu: true,
            cafeteria_menu: false,
            cafeteria_daily: false,
        })
        .unwrap();
    assert_eq!(fixture.fetch(&fake, 2031).await.unwrap_err(), CALENDAR_OFF);
    fixture
        .store
        .lock()
        .unwrap()
        .set_enabled(CAMPUS, false)
        .unwrap();
    assert_eq!(fixture.fetch(&fake, 2031).await.unwrap_err(), OFF);
    fixture
        .store
        .lock()
        .unwrap()
        .set_enabled(CAMPUS, true)
        .unwrap();
    fixture
        .settings(CampusSettings {
            academic_calendar: true,
            dorm_menu: true,
            cafeteria_menu: false,
            cafeteria_daily: false,
        })
        .unwrap();
    let maintenance = fixture.gate.close().unwrap();
    assert!(fixture
        .fetch(&fake, 2031)
        .await
        .unwrap_err()
        .contains("백업, 복원"));
    drop(maintenance);
    assert_eq!(fake.routes(), Vec::<String>::new());
    assert_eq!(fixture.status().calendar.last, None);
}

#[tokio::test(start_paused = true)]
async fn nothing_requests_the_page_on_its_own() {
    // Turning 생활 정보 on, saving its switches, reading its state, rows and
    // menus and reopening the profile start no 받기; only the command does.
    let (directory, store) = temp_store();
    let path = store.info().unwrap().path;
    let fixture = Fixture {
        _directory: directory,
        store: Arc::new(Mutex::new(store)),
        gate: Arc::new(AdmissionGate::default()),
        registry: Registry::new(
            crate::archive::sync::Controller::new(),
            crate::studium::controller::Controller::new(),
            Default::default(),
        ),
    };
    {
        let store = fixture.store.lock().unwrap();
        assert!(!store.enabled(CAMPUS).unwrap(), "off on a new profile");
        fixture.registry.set(&store, CAMPUS, true).unwrap();
    }
    fixture
        .settings(CampusSettings {
            academic_calendar: true,
            dorm_menu: true,
            cafeteria_menu: false,
            cafeteria_daily: false,
        })
        .unwrap();
    let status = fixture.status();
    assert!(status.enabled && !status.calendar.fetching);
    assert_eq!(status.calendar.last, None);
    assert_eq!(fixture.events("2031-03-01", "2031-03-31"), []);
    assert_eq!(
        dorm_menu(&fixture.store.lock().unwrap(), "2026-11-01", "2026-11-30").unwrap(),
        []
    );
    tokio::time::sleep(Duration::from_secs(3600)).await;
    assert!(!fixture.fetcher().running());
    let reopened = crate::storage::Store::open(std::path::Path::new(&path)).unwrap();
    assert_eq!(reopened.campus_calendar_state().unwrap(), (vec![], None));
}

#[tokio::test(start_paused = true)]
async fn the_calendar_is_hidden_while_off_and_ranges_are_checked() {
    let fixture = Fixture::new();
    fixture.read_2031().await;
    assert_eq!(fixture.events("2031-03-01", "2031-03-31").len(), 3);
    fixture
        .settings(CampusSettings {
            academic_calendar: false,
            dorm_menu: false,
            cafeteria_menu: false,
            cafeteria_daily: false,
        })
        .unwrap();
    assert_eq!(fixture.events("2031-03-01", "2031-03-31"), []);
    fixture
        .settings(CampusSettings {
            academic_calendar: true,
            dorm_menu: false,
            cafeteria_menu: false,
            cafeteria_daily: false,
        })
        .unwrap();
    fixture
        .store
        .lock()
        .unwrap()
        .set_enabled(CAMPUS, false)
        .unwrap();
    assert_eq!(fixture.events("2031-03-01", "2031-03-31"), []);
    let store = fixture.store.lock().unwrap();
    assert_eq!(
        events(&store, "2031-03-01", "2032-12-31").unwrap_err(),
        "달력 범위를 확인해 주세요."
    );
    // The switches belong to the extension: off, they cannot be changed.
    assert_eq!(
        save_settings(
            &store,
            fixture.fetcher(),
            &CampusSettings {
                academic_calendar: false,
                dorm_menu: true,
                cafeteria_menu: false,
                cafeteria_daily: false
            }
        )
        .unwrap_err(),
        OFF
    );
    store.set_enabled(CAMPUS, true).unwrap();
    assert_eq!(
        status(&store, fixture.fetcher()).unwrap().settings,
        CampusSettings {
            academic_calendar: true,
            dorm_menu: false,
            cafeteria_menu: false,
            cafeteria_daily: false
        },
        "the refused save changed nothing"
    );
}

fn menu_board() -> SourceDefinition {
    SourceDefinition {
        id: "dorm-menu".into(),
        name: "주간 메뉴".into(),
        organization: "서강대학교 · 벨라르미노 학사".into(),
        description: "공개 공지".into(),
        url: "https://new-cms.sogang.ac.kr/sgdormitory/3951/subview.do".into(),
        family: "k2web".into(),
        supported: true,
        group: None,
    }
}
fn menu_post(external_id: &str, title: &str, published_at: &str) -> ArticleInput {
    ArticleInput {
        external_id: external_id.into(),
        canonical_url: format!(
            "https://new-cms.sogang.ac.kr/bbs/sgdormitory/1648/{external_id}/artclView.do"
        ),
        title: title.into(),
        author: None,
        category: Some("주간 메뉴".into()),
        published_at: published_at.into(),
        modified_at: None,
        original: "{}".into(),
        unsupported_body: false,
        body_html: "<p>식단</p>".into(),
        body_text: "식단".into(),
        resources: vec![],
        etag: None,
        last_modified: None,
    }
}

#[tokio::test(start_paused = true)]
async fn the_dorm_menu_shows_the_weeks_of_the_range_while_its_switch_is_on() {
    let fixture = Fixture::new();
    let ids: Vec<i64> = {
        let store = fixture.store.lock().unwrap();
        store.catalog(&[menu_board()]).unwrap();
        [
            ("374772", "11월 9일~11월 15일 식단", "2026-11-02"),
            ("374700", "11월 2일 ~ 11월 8일 식단", "2026-10-27"),
            ("297271", "식당 이용 시간 안내", "2026-07-10"),
            ("380000", "12월 28일~1월 3일 식단", "2026-12-24"),
            ("380100", "1월 4일~10일 식단", "2026-12-31"),
        ]
        .iter()
        .map(|(id, title, published)| {
            store
                .upsert_article("dorm-menu", &menu_post(id, title, published), false)
                .unwrap()
                .0
        })
        .collect()
    };
    let read = |from: &str, to: &str| -> Vec<(i64, String, String)> {
        dorm_menu(&fixture.store.lock().unwrap(), from, to)
            .unwrap()
            .into_iter()
            .map(|menu| (menu.document_id, menu.start_day, menu.end_day))
            .collect()
    };
    assert_eq!(
        read("2026-11-10", "2026-11-10"),
        [],
        "기숙사 식단 starts off"
    );
    fixture
        .settings(CampusSettings {
            academic_calendar: true,
            dorm_menu: true,
            cafeteria_menu: false,
            cafeteria_daily: false,
        })
        .unwrap();
    assert_eq!(
        read("2026-11-10", "2026-11-10"),
        [(ids[0], "2026-11-09".into(), "2026-11-15".into())]
    );
    assert_eq!(
        read("2026-11-01", "2026-11-30"),
        [
            (ids[1], "2026-11-02".into(), "2026-11-08".into()),
            (ids[0], "2026-11-09".into(), "2026-11-15".into()),
        ],
        "first week first; the notice about opening hours is no week"
    );
    assert_eq!(
        read("2027-01-01", "2027-01-31"),
        [
            (ids[3], "2026-12-28".into(), "2027-01-03".into()),
            (ids[4], "2027-01-04".into(), "2027-01-10".into()),
        ]
    );
    let menu = &dorm_menu(&fixture.store.lock().unwrap(), "2026-11-09", "2026-11-09").unwrap()[0];
    assert_eq!(menu.title, "11월 9일~11월 15일 식단");
    assert_eq!(menu.published_at, "2026-11-02");
    // The feed being off is shown, not hidden: the posts already here stay.
    let status = fixture.status();
    assert!(!status.notices_enabled);
    fixture
        .store
        .lock()
        .unwrap()
        .set_enabled(NOTICES, true)
        .unwrap();
    assert!(fixture.status().notices_enabled);
    assert_eq!(read("2026-11-10", "2026-11-10").len(), 1);
    fixture
        .store
        .lock()
        .unwrap()
        .set_enabled(CAMPUS, false)
        .unwrap();
    assert_eq!(read("2026-11-10", "2026-11-10"), []);
    for (from, to) in [
        ("2026-11-01", "2027-01-03"),
        ("2026-11-02", "2026-11-01"),
        ("2026-11", "2026-11-30"),
    ] {
        assert_eq!(
            dorm_menu(&fixture.store.lock().unwrap(), from, to).unwrap_err(),
            "달력 범위를 확인해 주세요.",
            "{from} {to}"
        );
    }
}

#[test]
fn the_status_payload_is_snake_case() {
    let fixture = Fixture::new();
    let value = serde_json::to_value(fixture.status()).unwrap();
    let keys = |value: &serde_json::Value| -> Vec<String> {
        let mut keys: Vec<_> = value.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        keys
    };
    assert_eq!(
        keys(&value),
        [
            "cafeteria",
            "calendar",
            "enabled",
            "notices_enabled",
            "settings"
        ]
    );
    assert_eq!(
        keys(&value["settings"]),
        [
            "academic_calendar",
            "cafeteria_daily",
            "cafeteria_menu",
            "dorm_menu"
        ]
    );
    assert_eq!(
        keys(&value["calendar"]),
        ["fetching", "last", "offered_years", "years"]
    );
    assert_eq!(keys(&value["cafeteria"]), ["fetching", "last", "weeks"]);
    // Input is checked: an unknown switch is refused, and so is a missing one.
    let all = serde_json::json!({
        "academic_calendar": true, "dorm_menu": false,
        "cafeteria_menu": true, "cafeteria_daily": false
    });
    assert!(serde_json::from_value::<CampusSettings>(all.clone()).is_ok());
    let mut unknown = all.clone();
    unknown["lunch"] = true.into();
    assert!(serde_json::from_value::<CampusSettings>(unknown).is_err());
    assert!(serde_json::from_value::<CampusSettings>(serde_json::json!({
        "academic_calendar": true, "dorm_menu": false
    }))
    .is_err());
}
