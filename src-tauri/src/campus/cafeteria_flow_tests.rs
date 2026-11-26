//! 학생식당 식단 over a real store and a fake transport: robots.txt and one
//! POST a week, only from 식단 받기 or the once-a-day automatic 받기 while it
//! is on. Nothing here contacts the school.
use super::cafeteria::{self, MENU_LIMIT};
use super::commands::{
    cafeteria_menu, daily_cafeteria, fetch_cafeteria, save_settings, status, CAFETERIA_OFF, OFF,
};
use super::network::ROBOTS_LIMIT;
use super::{model::*, Fetcher};
use crate::archive::network::{Access, Fetch, FetchError};
use crate::archive::sync::{SharedStore, Transport};
use crate::extensions::{Registry, CAMPUS};
use crate::operation_gate::AdmissionGate;
use crate::storage::temp_store;
use chrono::NaiveDate;
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use url::Url;

const WEEK: &str = include_str!("fixtures/cafeteria-week.json");
const NEXT_WEEK: &str = include_str!("fixtures/cafeteria-next-week.json");
const ROBOTS: &str = "User-agent: *\nAllow: /\nUser-agent: KakaoBot\nAllow: /\n";
const MENU: &str = "POST /api/api/v1/mainKo/menuList";

enum Reply {
    Answer(Result<Fetch, FetchError>),
    /// Waits for cancellation, as the transport does, and reports it.
    UntilCancelled,
    /// The answer arrives, but cancellation was asked for meanwhile.
    AfterCancel(&'static str),
}

#[derive(Default)]
struct Fake {
    replies: Mutex<VecDeque<Reply>>,
    /// `GET /robots.txt`, or `POST <route> <stDate>`.
    requests: Mutex<Vec<String>>,
}

impl Fake {
    fn new(replies: Vec<Reply>) -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(replies.into()),
            requests: Mutex::default(),
        })
    }
    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
    async fn answer(&self, cancel: &AtomicBool) -> Result<Fetch, FetchError> {
        let reply = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected extra request");
        match reply {
            Reply::Answer(answer) => answer,
            Reply::UntilCancelled => {
                super::cancelled(cancel).await;
                Err("사용자가 동기화를 중단했습니다.".into())
            }
            Reply::AfterCancel(value) => {
                cancel.store(true, Ordering::Release);
                json(value)
            }
        }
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
        assert_eq!(url.as_str(), "https://www.sogang.ac.kr/robots.txt");
        assert_eq!(limit, ROBOTS_LIMIT);
        self.requests.lock().unwrap().push("GET /robots.txt".into());
        self.answer(cancel).await
    }
    async fn post(
        &self,
        url: &Url,
        body: &[u8],
        limit: usize,
        cancel: &AtomicBool,
        access: Access,
    ) -> Result<Fetch, FetchError> {
        assert_eq!(access, Access::Campus);
        rhythm_sources::campus::validate_menu_request(url, body).expect("the menu's request");
        assert_eq!(limit, MENU_LIMIT);
        let body: serde_json::Value = serde_json::from_slice(body).unwrap();
        self.requests.lock().unwrap().push(format!(
            "POST {} {}~{}",
            url.path(),
            body["stDate"].as_str().unwrap(),
            body["enDate"].as_str().unwrap()
        ));
        self.answer(cancel).await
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
fn json(value: &str) -> Result<Fetch, FetchError> {
    body(value.as_bytes(), Some("application/json"))
}
fn robots() -> Reply {
    Reply::Answer(body(ROBOTS.as_bytes(), Some("text/plain")))
}
fn answer(value: &'static str) -> Reply {
    Reply::Answer(json(value))
}
/// The fixture weeks moved to the week of 2031-03-10 and the next.
fn shifted(value: &str, from: &str, to: &str) -> String {
    value.replace(from, to)
}
fn day(value: &str) -> NaiveDate {
    NaiveDate::parse_from_str(value, "%Y-%m-%d").unwrap()
}
/// The two requests of a 받기 on a day of the week of 2031-03-03.
fn requested() -> Vec<String> {
    vec![
        "GET /robots.txt".into(),
        format!("{MENU} 2031.03.03~2031.03.07"),
        format!("{MENU} 2031.03.10~2031.03.14"),
    ]
}

const ON: CampusSettings = CampusSettings {
    academic_calendar: true,
    dorm_menu: false,
    cafeteria_menu: true,
    cafeteria_daily: false,
};
const DAILY: CampusSettings = CampusSettings {
    cafeteria_daily: true,
    ..ON
};

struct Fixture {
    _directory: tempfile::TempDir,
    store: SharedStore,
    gate: Arc<AdmissionGate>,
    registry: Registry,
}

impl Fixture {
    fn new(settings: CampusSettings) -> Self {
        let (directory, store) = temp_store();
        store.set_enabled(CAMPUS, true).unwrap();
        store.campus_save_settings(&settings).unwrap();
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
    async fn fetch(&self, fake: &Fake, today: &str) -> Result<CampusStatus, String> {
        fetch_cafeteria(&self.store, &self.gate, self.fetcher(), fake, day(today)).await
    }
    async fn daily(&self, fake: &Fake, today: &str) -> Result<bool, String> {
        daily_cafeteria(&self.store, &self.gate, self.fetcher(), fake, day(today)).await
    }
    fn status(&self) -> CampusStatus {
        status(&self.store.lock().unwrap(), self.fetcher()).unwrap()
    }
    fn menu(&self, from: &str, to: &str) -> CampusCafeteria {
        cafeteria_menu(&self.store.lock().unwrap(), from, to).unwrap()
    }
    fn settings(&self, settings: CampusSettings) -> Result<CampusStatus, String> {
        save_settings(&self.store.lock().unwrap(), self.fetcher(), &settings)
    }
    /// The week of 2031-03-03 with its menu and the next week not posted yet.
    async fn read(&self) {
        let fake = Fake::new(vec![robots(), answer(WEEK), answer(NEXT_WEEK)]);
        self.fetch(&fake, "2031-03-04").await.unwrap();
    }
}

fn weeks(status: &CampusStatus) -> Vec<(String, u32, u32)> {
    status
        .cafeteria
        .weeks
        .iter()
        .map(|week| (week.monday.clone(), week.days, week.items))
        .collect()
}

#[tokio::test(start_paused = true)]
async fn receiving_reads_robots_then_this_week_and_the_next() {
    let fixture = Fixture::new(ON);
    let fake = Fake::new(vec![robots(), answer(WEEK), answer(NEXT_WEEK)]);
    let status = fixture.fetch(&fake, "2031-03-04").await.unwrap();
    assert_eq!(fake.requests(), requested());
    assert_eq!(
        weeks(&status),
        [("2031-03-10".into(), 0, 0), ("2031-03-03".into(), 5, 24)]
    );
    assert!(!status.cafeteria.fetching);
    let last = status.cafeteria.last.unwrap();
    assert_eq!(
        (last.result.as_str(), last.automatic, last.error),
        ("ok", false, None)
    );
    let menu = fixture.menu("2031-03-03", "2031-03-09");
    assert!(menu.on);
    assert_eq!(menu.weeks.len(), 1);
    assert!(menu.weeks[0].origin.starts_with("· 쌀 : 국내산"));
    let days: Vec<(&str, usize)> = menu
        .days
        .iter()
        .map(|entry| (entry.day.as_str(), entry.items.len()))
        .collect();
    assert_eq!(
        days,
        [
            ("2031-03-03", 5),
            ("2031-03-04", 5),
            ("2031-03-05", 5),
            ("2031-03-06", 5),
            ("2031-03-07", 4)
        ]
    );
    assert_eq!(menu.days[0].items[0].corner, "천원의아침밥");
    assert_eq!(
        menu.days[0].items[0].menu,
        "참치김치찌개\n계란말이*케첩\n콩나물무침(O)\n배추김치"
    );
    // The next week is read with no menu yet: a week, no days.
    let next = fixture.menu("2031-03-10", "2031-03-16");
    assert_eq!(next.weeks.len(), 1);
    assert_eq!(next.days, []);
    // A Sunday reads the week that ends and the coming one; reading again
    // replaces both, now that the coming week is posted.
    let mut posted = WEEK.to_string();
    for (from, to) in [
        ("03", "10"),
        ("04", "11"),
        ("05", "12"),
        ("06", "13"),
        ("07", "14"),
    ] {
        posted = shifted(
            &posted,
            &format!("2031.03.{from}"),
            &format!("2031.03.{to}"),
        );
    }
    let posted: &'static str = Box::leak(posted.into_boxed_str());
    let fake = Fake::new(vec![robots(), answer(WEEK), answer(posted)]);
    let status = fixture.fetch(&fake, "2031-03-09").await.unwrap();
    assert_eq!(fake.requests(), requested());
    assert_eq!(
        weeks(&status),
        [("2031-03-10".into(), 5, 24), ("2031-03-03".into(), 5, 24)],
        "replaced, not doubled"
    );
}

#[tokio::test(start_paused = true)]
async fn failures_are_recorded_and_keep_every_week() {
    let format = "학교 홈페이지의 학생식당 식단 형식을 알아보지 못했습니다.";
    for (replies, message, sent) in [
        (
            vec![Reply::Answer(body(
                b"User-agent: *\nDisallow: /api/\n",
                Some("text/plain"),
            ))],
            "학교의 수집 정책에서 학생식당 식단을 허용하지 않습니다.",
            1,
        ),
        (
            vec![
                robots(),
                answer(WEEK),
                Reply::Answer(Err(FetchError::http(
                    503,
                    "학교 서버에 일시적인 오류가 발생했습니다. (HTTP 503)".into(),
                ))),
            ],
            "학교 서버에 일시적인 오류가 발생했습니다. (HTTP 503)",
            3,
        ),
        (
            vec![
                robots(),
                Reply::Answer(Ok(Fetch::Redirect(
                    Url::parse("https://www.sogang.ac.kr/ko/home").unwrap(),
                ))),
            ],
            "학교 홈페이지가 학생식당 식단 대신 다른 주소로 안내했습니다.",
            2,
        ),
        (
            vec![robots(), Reply::Answer(Ok(Fetch::NotModified))],
            "학생식당 식단 응답을 확인하지 못했습니다.",
            2,
        ),
        (
            vec![
                robots(),
                Reply::Answer(body(b"<html></html>", Some("text/html"))),
            ],
            "학교 홈페이지가 학생식당 식단 대신 다른 형식의 자료를 보냈습니다.",
            2,
        ),
        (
            vec![
                robots(),
                Reply::Answer(body(&vec![b' '; MENU_LIMIT + 1], Some("application/json"))),
            ],
            cafeteria::TOO_LARGE,
            2,
        ),
        (
            vec![
                robots(),
                Reply::Answer(Err(crate::archive::network::TOO_LARGE.into())),
            ],
            cafeteria::TOO_LARGE,
            2,
        ),
        (vec![robots(), answer("점검 중")], format, 2),
        (
            vec![robots(), answer(r#"{"statusCode":1201,"data":null}"#)],
            "학교 홈페이지가 학생식당 식단을 주지 않았습니다. (코드 1201)",
            2,
        ),
        (
            vec![robots(), answer(WEEK), answer(WEEK)],
            "학교 홈페이지가 다른 주의 학생식당 식단을 보냈습니다.",
            3,
        ),
    ] {
        let fixture = Fixture::new(ON);
        fixture.read().await;
        let before = fixture.menu("2031-03-03", "2031-03-16");
        let fake = Fake::new(replies);
        assert_eq!(
            fixture.fetch(&fake, "2031-03-05").await.unwrap_err(),
            message
        );
        assert_eq!(fake.requests(), requested()[..sent], "{message}");
        let status = fixture.status();
        assert_eq!(
            weeks(&status),
            [("2031-03-10".into(), 0, 0), ("2031-03-03".into(), 5, 24)],
            "{message}"
        );
        assert_eq!(fixture.menu("2031-03-03", "2031-03-16").days, before.days);
        let last = status.cafeteria.last.unwrap();
        assert_eq!(
            (last.result.as_str(), last.automatic, last.error.as_deref()),
            ("failed", false, Some(message))
        );
    }
}

/// Starts a 식단 받기 whose first week waits for cancellation, and returns
/// once that week is requested.
async fn waiting(fixture: &Fixture) -> tokio::task::JoinHandle<Result<CampusStatus, String>> {
    let fake = Fake::new(vec![robots(), Reply::UntilCancelled]);
    let (store, gate, fetcher, transport) = (
        fixture.store.clone(),
        fixture.gate.clone(),
        fixture.fetcher().clone(),
        fake.clone(),
    );
    let task = tokio::spawn(async move {
        fetch_cafeteria(&store, &gate, &fetcher, &*transport, day("2031-03-04")).await
    });
    while fake.requests().len() < 2 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(fixture.status().cafeteria.fetching);
    task
}

#[tokio::test(start_paused = true)]
async fn cancelling_or_turning_it_off_drops_the_answer() {
    let fixture = Fixture::new(ON);
    let task = waiting(&fixture).await;
    // `campus_cancel_fetch` is the calendar's: this 받기 runs on.
    fixture.fetcher().cancel_calendar();
    assert!(fixture.status().cafeteria.fetching);
    // `campus_cancel_cafeteria`.
    fixture.fetcher().cancel_cafeteria();
    assert_eq!(task.await.unwrap().unwrap_err(), cafeteria::CANCELLED);

    let task = waiting(&fixture).await;
    fixture
        .settings(CampusSettings {
            cafeteria_menu: false,
            ..ON
        })
        .unwrap();
    assert_eq!(task.await.unwrap().unwrap_err(), CAFETERIA_OFF);
    fixture.settings(ON).unwrap();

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

    // Exit and maintenance cancel the same way (`Registry::stop_all`).
    let task = waiting(&fixture).await;
    fixture.registry.stop_all();
    assert_eq!(task.await.unwrap().unwrap_err(), cafeteria::CANCELLED);

    // An answer that arrives after cancellation is dropped too.
    let fake = Fake::new(vec![robots(), Reply::AfterCancel(WEEK)]);
    assert_eq!(
        fixture.fetch(&fake, "2031-03-04").await.unwrap_err(),
        cafeteria::CANCELLED
    );

    let status = fixture.status();
    assert!(!status.cafeteria.fetching);
    assert_eq!(weeks(&status), [], "nothing stored");
    assert_eq!(
        status.cafeteria.last, None,
        "a cancelled 받기 records nothing"
    );
    // And the next 받기 runs.
    fixture.read().await;
    assert_eq!(weeks(&fixture.status()).len(), 2);
}

#[tokio::test(start_paused = true)]
async fn refusals_before_a_request_send_nothing() {
    let fixture = Fixture::new(ON);
    let fake = Fake::new(vec![]);
    let held = fixture.fetcher().begin_cafeteria().unwrap();
    assert_eq!(
        fixture.fetch(&fake, "2031-03-04").await.unwrap_err(),
        "학생식당 식단을 이미 받고 있습니다."
    );
    assert!(!fixture.daily(&fake, "2031-03-04").await.unwrap());
    drop(held);
    // A 학사 일정 받기 in flight does not hold this one back.
    let calendar = fixture.fetcher().begin().unwrap();
    fixture
        .settings(CampusSettings {
            cafeteria_menu: false,
            ..DAILY
        })
        .unwrap();
    assert_eq!(
        fixture.fetch(&fake, "2031-03-04").await.unwrap_err(),
        CAFETERIA_OFF
    );
    assert!(!fixture.daily(&fake, "2031-03-04").await.unwrap());
    fixture.settings(DAILY).unwrap();
    fixture
        .store
        .lock()
        .unwrap()
        .set_enabled(CAMPUS, false)
        .unwrap();
    assert_eq!(fixture.fetch(&fake, "2031-03-04").await.unwrap_err(), OFF);
    assert!(!fixture.daily(&fake, "2031-03-04").await.unwrap());
    fixture
        .store
        .lock()
        .unwrap()
        .set_enabled(CAMPUS, true)
        .unwrap();
    let maintenance = fixture.gate.close().unwrap();
    assert!(fixture
        .fetch(&fake, "2031-03-04")
        .await
        .unwrap_err()
        .contains("백업, 복원"));
    assert!(!fixture.daily(&fake, "2031-03-04").await.unwrap());
    drop(maintenance);
    drop(calendar);
    assert_eq!(fake.requests(), Vec::<String>::new());
    assert_eq!(fixture.status().cafeteria.last, None);
}

#[tokio::test(start_paused = true)]
async fn the_automatic_read_runs_once_a_day_only_while_on() {
    let fixture = Fixture::new(ON);
    let none = Fake::new(vec![]);
    // 하루 한 번 자동으로 받기 off: nothing.
    assert!(!fixture.daily(&none, "2031-03-04").await.unwrap());
    fixture.settings(DAILY).unwrap();
    let fake = Fake::new(vec![robots(), answer(WEEK), answer(NEXT_WEEK)]);
    assert!(fixture.daily(&fake, "2031-03-04").await.unwrap());
    assert_eq!(fake.requests(), requested());
    let last = fixture.status().cafeteria.last.unwrap();
    assert_eq!((last.result.as_str(), last.automatic), ("ok", true));
    // Once a day: every later wake that day asks nothing.
    for _ in 0..3 {
        assert!(!fixture.daily(&none, "2031-03-04").await.unwrap());
    }
    // The next day, an automatic failure counts as the day's try.
    let fake = Fake::new(vec![Reply::Answer(Err(FetchError::from(
        "학교 서버 주소를 찾을 수 없습니다. 인터넷 연결을 확인해 주세요.",
    )))]);
    assert_eq!(
        fixture.daily(&fake, "2031-03-05").await.unwrap_err(),
        "학교 서버 주소를 찾을 수 없습니다. 인터넷 연결을 확인해 주세요."
    );
    assert!(!fixture.daily(&none, "2031-03-05").await.unwrap());
    let last = fixture.status().cafeteria.last.unwrap();
    assert_eq!((last.result.as_str(), last.automatic), ("failed", true));
    assert_eq!(weeks(&fixture.status()).len(), 2, "the weeks read stay");
    // The person's failed 받기 leaves the day to the automatic one; a menu
    // they received makes it wait for the next day.
    let fake = Fake::new(vec![Reply::Answer(Err(FetchError::http(
        403,
        "공개 자료에 접근할 수 없습니다. (HTTP 403)".into(),
    )))]);
    assert!(fixture.fetch(&fake, "2031-03-06").await.is_err());
    let fake = Fake::new(vec![robots(), answer(WEEK), answer(NEXT_WEEK)]);
    assert!(fixture.daily(&fake, "2031-03-06").await.unwrap());
    let fake = Fake::new(vec![robots(), answer(WEEK), answer(NEXT_WEEK)]);
    fixture.fetch(&fake, "2031-03-07").await.unwrap();
    assert!(!fixture.daily(&none, "2031-03-07").await.unwrap());
    // Turning the automatic 받기 off while it runs drops its answer.
    let fake = Fake::new(vec![robots(), Reply::UntilCancelled]);
    let (store, gate, fetcher, transport) = (
        fixture.store.clone(),
        fixture.gate.clone(),
        fixture.fetcher().clone(),
        fake.clone(),
    );
    let task = tokio::spawn(async move {
        daily_cafeteria(&store, &gate, &fetcher, &*transport, day("2031-03-08")).await
    });
    while fake.requests().len() < 2 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    fixture.settings(ON).unwrap();
    // The switch alone does not stop the request; the person's cancel does.
    fixture.fetcher().cancel_cafeteria();
    assert_eq!(task.await.unwrap().unwrap_err(), cafeteria::CANCELLED);
    assert!(!fixture.daily(&none, "2031-03-08").await.unwrap());
}

#[tokio::test(start_paused = true)]
async fn nothing_requests_the_menu_on_its_own() {
    // Turning the switches on, reading the status and the menu, and waiting
    // start no 받기 while 하루 한 번 자동으로 받기 is off; only the command does.
    let fixture = Fixture::new(CampusSettings {
        cafeteria_menu: false,
        ..ON
    });
    fixture.settings(ON).unwrap();
    let status = fixture.status();
    assert!(!status.cafeteria.fetching);
    assert_eq!(status.cafeteria.last, None);
    assert_eq!(fixture.menu("2031-03-01", "2031-03-31").days, []);
    let none = Fake::new(vec![]);
    for day in ["2031-03-04", "2031-03-05"] {
        assert!(!fixture.daily(&none, day).await.unwrap());
    }
    tokio::time::sleep(Duration::from_secs(3600)).await;
    assert!(!fixture.fetcher().cafeteria_running());
    assert_eq!(none.requests(), Vec::<String>::new());
}

#[tokio::test(start_paused = true)]
async fn the_menu_is_hidden_while_off_and_ranges_are_checked() {
    let fixture = Fixture::new(ON);
    fixture.read().await;
    assert_eq!(fixture.menu("2031-03-01", "2031-03-31").days.len(), 5);
    fixture
        .settings(CampusSettings {
            cafeteria_menu: false,
            ..ON
        })
        .unwrap();
    let off = fixture.menu("2031-03-01", "2031-03-31");
    assert!(!off.on);
    assert_eq!((off.weeks.len(), off.days.len(), off.last), (0, 0, None));
    fixture.settings(ON).unwrap();
    fixture
        .store
        .lock()
        .unwrap()
        .set_enabled(CAMPUS, false)
        .unwrap();
    assert!(!fixture.menu("2031-03-01", "2031-03-31").on);
    let store = fixture.store.lock().unwrap();
    // 62 days at most.
    assert!(cafeteria_menu(&store, "2031-03-01", "2031-05-02").is_ok());
    for (from, to) in [("2031-03-01", "2031-05-03"), ("2031-03-02", "2031-03-01")] {
        assert_eq!(
            cafeteria_menu(&store, from, to).unwrap_err(),
            "달력 범위를 확인해 주세요."
        );
    }
    drop(store);
    // The weeks read stay while it is off.
    fixture
        .store
        .lock()
        .unwrap()
        .set_enabled(CAMPUS, true)
        .unwrap();
    assert_eq!(fixture.menu("2031-03-01", "2031-03-31").days.len(), 5);
}

#[test]
fn the_menu_payload_is_snake_case() {
    let fixture = Fixture::new(ON);
    let value = serde_json::to_value(fixture.menu("2031-03-01", "2031-03-31")).unwrap();
    let mut keys: Vec<_> = value.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    assert_eq!(keys, ["days", "last", "on", "weeks"]);
}

#[tokio::test(start_paused = true)]
async fn corners_left_out_are_counted_on_their_week() {
    let fixture = Fixture::new(ON);
    let long = "가".repeat(cafeteria::MAX_MENU_CHARS + 1);
    let week: &'static str = Box::leak(
        WEEK.replacen("[덮밥] 불고기덮밥*미소장국", &long, 1)
            .into_boxed_str(),
    );
    let fake = Fake::new(vec![robots(), answer(week), answer(NEXT_WEEK)]);
    let status = fixture.fetch(&fake, "2031-03-04").await.unwrap();
    let skipped: Vec<(String, u32, u32)> = status
        .cafeteria
        .weeks
        .iter()
        .map(|week| (week.monday.clone(), week.items, week.skipped))
        .collect();
    assert_eq!(
        skipped,
        [("2031-03-10".into(), 0, 0), ("2031-03-03".into(), 23, 1)]
    );
}
