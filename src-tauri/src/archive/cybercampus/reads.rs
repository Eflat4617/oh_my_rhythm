//! What the connector reads from eClass only when the person asks (DECISIONS
//! U35): the lecture times of the current courses (for the 학기 timetable),
//! a course's 강의자료 and one of its files, the notification list of all
//! courses and a course's 강의계획서. These routes were identified with
//! reference to rycont/eclass-cli. Nothing here is stored: each answer goes to
//! the screen that asked, and a file goes where the person picks. One read
//! runs at a time and never beside a sync (`Session::turn`), because entering
//! a course changes what the session's next board requests return. Turning the
//! extension off, maintenance, exit and the person cancel a read in flight.
use super::{
    client::{self, Http, PAGE_LIMIT},
    pages, parser, Connector,
};
use crate::archive::sync::{with_store, SharedStore};
use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use url::Url;

pub const CANCELLED: &str = "사이버캠퍼스에서 읽기를 멈췄습니다.";
pub const BUSY: &str = "사이버캠퍼스 동기화가 끝난 뒤 다시 시도해 주세요.";
const OFF: &str = "사이버캠퍼스 확장 기능을 먼저 켜 주세요.";
const COURSE: &str = "사이버캠퍼스 강좌를 확인해 주세요.";
const NOT_A_FILE: &str = "사이버캠퍼스의 파일 주소가 아니어서 받지 않았습니다.";
/// The largest file a person can save from 강의자료 or a 강의계획서; lecture
/// slides are often larger than an archived notice's attachments (20 MiB).
pub const SAVE_LIMIT: usize = 64 * 1024 * 1024;
/// How long a read waits for the session's turn (a sync just started, or the
/// read it replaced still finishing).
const TURN_WAIT: Duration = Duration::from_secs(5);
const SUBMAIN: &str = "/ilos/cls/st/submain/submain_form.acl";

/// The read in flight. A new read cancels the one before it (the person moved
/// on to another course).
#[derive(Default)]
pub struct Reads {
    current: Mutex<Option<Arc<AtomicBool>>>,
}
impl Reads {
    pub(crate) fn begin(&self) -> Running<'_> {
        let flag = Arc::new(AtomicBool::new(false));
        if let Ok(mut current) = self.current.lock() {
            if let Some(previous) = current.replace(flag.clone()) {
                previous.store(true, Ordering::Release);
            }
        }
        Running { reads: self, flag }
    }
    /// Stops the read in flight, if any.
    pub fn cancel(&self) {
        if let Ok(current) = self.current.lock() {
            if let Some(flag) = current.as_ref() {
                flag.store(true, Ordering::Release);
            }
        }
    }
    #[cfg(test)]
    pub fn running(&self) -> bool {
        self.current.lock().is_ok_and(|current| current.is_some())
    }
}
/// A registered read; dropping it unregisters it unless a newer one replaced it.
pub struct Running<'a> {
    reads: &'a Reads,
    flag: Arc<AtomicBool>,
}
impl Running<'_> {
    pub fn flag(&self) -> &AtomicBool {
        &self.flag
    }
}
impl Drop for Running<'_> {
    fn drop(&mut self) {
        if let Ok(mut current) = self.reads.current.lock() {
            if current
                .as_ref()
                .is_some_and(|flag| Arc::ptr_eq(flag, &self.flag))
            {
                *current = None;
            }
        }
    }
}

fn active(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err(CANCELLED.into())
    } else {
        Ok(())
    }
}
/// The client says a cancelled request stopped a sync; a read says so itself.
fn said(error: String, cancel: &AtomicBool) -> String {
    if cancel.load(Ordering::Acquire) || error == client::CANCELLED {
        CANCELLED.into()
    } else {
        error
    }
}

struct Reader<'a, H: Http> {
    connector: &'a Connector,
    http: &'a H,
    cancel: &'a AtomicBool,
}
impl<H: Http> Reader<'_, H> {
    async fn page(&self, path: &str, form: Option<Vec<(&str, String)>>) -> Result<String, String> {
        active(self.cancel)?;
        let response = self
            .connector
            .session
            .request(
                self.http,
                &self.connector.vault,
                path,
                form,
                PAGE_LIMIT,
                self.cancel,
            )
            .await?;
        super::text(&response)
    }
    /// Enters a course; the session's next course requests read that course.
    async fn enter(&self, course_key: &str) -> Result<Result<(), String>, String> {
        let page = self
            .page(
                "/ilos/cls/st/co/eclass_room2.acl",
                Some(vec![
                    ("KJKEY", course_key.to_owned()),
                    ("returnURI", SUBMAIN.into()),
                ]),
            )
            .await?;
        Ok(parser::entered(&page))
    }
}

/// One current course and its weekly meetings, or why it has none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimetableCourse {
    pub course_key: String,
    pub name: String,
    pub slots: Vec<pages::Slot>,
    /// The meetings come from the course card (no room), because the course's
    /// front page states none in a form read here.
    pub from_card: bool,
    /// Why the course has no meetings to fill in.
    pub skipped: Option<String>,
}
/// The lecture times of the term the connector reads (the newest with courses).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Timetable {
    pub year: i32,
    pub term: String,
    pub courses: Vec<TimetableCourse>,
}
/// Reads every current course's front page for its lecture time: two requests
/// per course after the term and course list (the sync's own requests).
pub(crate) async fn timetable<H: Http>(
    connector: &Connector,
    http: &H,
    cancel: &AtomicBool,
) -> Result<Timetable, String> {
    let reader = Reader {
        connector,
        http,
        cancel,
    };
    let (term, courses) = super::current_courses(connector, http, cancel)
        .await
        .map_err(|error| said(error, cancel))?;
    let year: i32 = term
        .year
        .parse()
        .map_err(|_| "학기 정보를 확인하지 못했습니다.")?;
    let mut result = Vec::with_capacity(courses.len());
    for course in courses.iter().take(64) {
        active(cancel)?;
        let mut row = TimetableCourse {
            course_key: course.key.clone(),
            name: course.name.clone(),
            slots: Vec::new(),
            from_card: false,
            skipped: None,
        };
        if let Err(refused) = reader
            .enter(&course.key)
            .await
            .map_err(|e| said(e, cancel))?
        {
            row.skipped = Some(refused);
            result.push(row);
            continue;
        }
        let page = reader
            .page(SUBMAIN, None)
            .await
            .map_err(|e| said(e, cancel))?;
        match pages::lecture_time(&page) {
            pages::LectureTime::Slots(slots) => row.slots = slots,
            stated => match &course.meeting {
                Some(meeting) => {
                    row.slots = vec![pages::Slot::of(meeting)];
                    row.from_card = true;
                }
                None => {
                    row.skipped = Some(
                        if stated == pages::LectureTime::Missing {
                            "사이버캠퍼스에 수업 시간이 적혀 있지 않습니다."
                        } else {
                            "수업 시간 표기를 읽지 못했습니다. 온라인 강좌이거나 시간이 정해지지 않은 강좌일 수 있습니다."
                        }
                        .into(),
                    )
                }
            },
        }
        result.push(row);
    }
    Ok(Timetable {
        year,
        term: term.term,
        courses: result,
    })
}

/// A course's 강의자료 posts: entering it and one list request.
pub(crate) async fn materials<H: Http>(
    connector: &Connector,
    http: &H,
    cancel: &AtomicBool,
    course_key: &str,
) -> Result<Vec<pages::MaterialPost>, String> {
    let key = parser::key(course_key).ok_or(COURSE)?;
    let reader = Reader {
        connector,
        http,
        cancel,
    };
    async {
        reader.enter(&key).await??;
        pages::materials(
            &reader
                .page(
                    "/ilos/cls/st/files/files_list.acl",
                    Some(vec![("SCH_VALUE", String::new())]),
                )
                .await?,
        )
    }
    .await
    .map_err(|error| said(error, cancel))
}

/// Where a notification leads in the app.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Target {
    /// The archived course notice it announces.
    Notice { document_id: i64 },
    /// 과제·마감: assignments and the other deadline kinds.
    Tasks,
    /// The course's 강의자료.
    Materials,
    /// The course's 강의계획서.
    Syllabus,
    /// The course, where nothing closer is in the app.
    Course,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationRow {
    pub course_key: String,
    pub course: String,
    pub kind: String,
    pub title: String,
    /// As eClass shows it, without a year.
    pub posted: String,
    /// `YYYY-MM-DDTHH:MM` (Korean wall-clock time): the latest such day not
    /// after today; `None` when the shown time is in another form.
    pub at: Option<String>,
    pub read: bool,
    pub target: Target,
}
/// The month and day eClass shows, in the latest year that puts it on or
/// before `today` (the list shows recent notifications without a year), or
/// `오늘`/`어제` and a time. A relative time (`3시간 전`) has no clock time to
/// show, so it stays as eClass wrote it (`None`).
pub(crate) fn posted_at(value: &str, today: NaiveDate) -> Option<String> {
    let value = value.trim();
    for (word, back) in [("오늘", 0), ("어제", 1)] {
        if let Some(rest) = value.strip_prefix(word) {
            let day = today.checked_sub_days(chrono::Days::new(back))?;
            let stamp = parser::month_day(
                &format!("{}월 {}일 {rest}", day.month(), day.day()),
                day.year(),
            )?;
            return (stamp.len() > 10).then_some(stamp);
        }
    }
    for year in [today.year(), today.year() - 1] {
        let stamp = parser::month_day(value, year)?;
        let day = NaiveDate::parse_from_str(stamp.get(..10)?, "%Y-%m-%d").ok()?;
        if day <= today {
            return Some(stamp);
        }
    }
    None
}
pub(crate) fn target(
    store: &crate::storage::Store,
    row: &pages::Notification,
) -> Result<Target, String> {
    let kind = row.kind.as_str();
    if kind.contains("자료") {
        return Ok(Target::Materials);
    }
    if kind.contains("계획서") {
        return Ok(Target::Syllabus);
    }
    if kind.contains("공지") {
        if let Some(name) = pages::quoted(&row.title) {
            if let Some(id) = store.cybercampus_notice_named(&row.course_key, name)? {
                return Ok(Target::Notice { document_id: id });
            }
        }
        return Ok(Target::Course);
    }
    if ["과제", "퀴즈", "시험", "토론", "설문", "팀", "강의", "출석"]
        .iter()
        .any(|word| kind.contains(word))
    {
        return Ok(Target::Tasks);
    }
    Ok(Target::Course)
}
/// The first page (20 rows) of the notification list of all courses: one
/// request. A notice it announces opens in the reader once it is archived.
pub(crate) async fn notifications<H: Http>(
    connector: &Connector,
    http: &H,
    cancel: &AtomicBool,
    store: &SharedStore,
    today: NaiveDate,
) -> Result<Vec<NotificationRow>, String> {
    let reader = Reader {
        connector,
        http,
        cancel,
    };
    let rows = async {
        pages::notifications(
            &reader
                .page(
                    "/ilos/mp/notification_list.acl",
                    Some(vec![
                        ("start", "1".into()),
                        ("display", "20".into()),
                        ("OPEN_DTM", String::new()),
                    ]),
                )
                .await?,
        )
    }
    .await
    .map_err(|error| said(error, cancel))?;
    active(cancel)?;
    with_store(store, |s| {
        rows.into_iter()
            .map(|row| {
                Ok(NotificationRow {
                    target: target(s, &row)?,
                    at: posted_at(&row.posted, today),
                    course_key: row.course_key,
                    course: row.course,
                    kind: row.kind,
                    title: row.title,
                    posted: row.posted,
                    read: row.read,
                })
            })
            .collect()
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyllabusFile {
    pub name: String,
    pub url: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyllabusView {
    pub course_key: String,
    pub professor: Option<String>,
    pub email: Option<String>,
    /// The page sanitized like a notice body, without its images (they would
    /// need another request and are never shown from the network).
    pub html: String,
    pub text: String,
    pub file: Option<SyllabusFile>,
    pub missing: bool,
}
/// The sanitizer's image placeholders (`<img data-resource-url=… alt=…>`) out.
pub(crate) fn without_images(html: &str) -> String {
    let mut result = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.find("<img ") {
        result.push_str(&rest[..start]);
        match rest[start..].find('>') {
            Some(end) => rest = &rest[start + end + 1..],
            None => {
                rest = "";
            }
        }
    }
    result.push_str(rest);
    result
}
/// A course's 강의계획서: entering the course, then the plan's pop-up and its
/// plan page with the fields its key spells (three requests).
pub(crate) async fn syllabus<H: Http>(
    connector: &Connector,
    http: &H,
    cancel: &AtomicBool,
    course_key: &str,
) -> Result<SyllabusView, String> {
    let fields = pages::plan_fields(course_key).ok_or(COURSE)?;
    let reader = Reader {
        connector,
        http,
        cancel,
    };
    let page = async {
        reader.enter(course_key).await??;
        reader
            .page("/ilos/main/rg/regular_view_pop.acl", Some(fields.clone()))
            .await?;
        pages::syllabus(
            &reader
                .page("/ilos/main/rg/regular_view_plan.acl", Some(fields))
                .await?,
        )
    }
    .await
    .map_err(|error| said(error, cancel))?;
    let (html, text, _) =
        crate::archive::parser::sanitize(&page.body_html, &format!("{}/ilos/", parser::ORIGIN))?;
    Ok(SyllabusView {
        course_key: course_key.to_owned(),
        professor: page.professor,
        email: page.email,
        html: without_images(&html),
        text,
        file: page.file.map(|(name, url)| SyllabusFile { name, url }),
        missing: page.missing,
    })
}

/// eClass's own download routes: a 강의자료 or attachment file
/// (`efile_download.acl` with its `FILE_SEQ`) or a 강의계획서 file.
fn downloadable(url: &Url) -> bool {
    client::validate(url).is_ok()
        && url.query().is_some()
        && match url.path() {
            "/ilos/co/efile_download.acl" => url
                .query_pairs()
                .any(|(name, value)| name == "FILE_SEQ" && !value.is_empty()),
            "/ilos/co/plan_download.acl" => true,
            _ => false,
        }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SavedFile {
    pub bytes: u64,
}
/// Downloads one file of the course (entering it first, as a browser does)
/// and writes it at `destination`, which the person picked (the desktop's save
/// dialog, or on Android the document picker's cache path). An error page, an
/// empty answer or a `.pdf` that is not a PDF is not written.
pub(crate) async fn save_file<H: Http>(
    connector: &Connector,
    http: &H,
    cancel: &AtomicBool,
    course_key: &str,
    url: &str,
    destination: &Path,
) -> Result<SavedFile, String> {
    check_file(course_key, url, destination)?;
    let file = file_bytes(connector, http, cancel, course_key, url).await?;
    write_file(file, destination, cancel).await
}

/// What a save asks for, before anything is read: an eClass course, one of
/// its download addresses, and a place the person picked.
pub(crate) fn check_file(course_key: &str, url: &str, destination: &Path) -> Result<(), String> {
    parser::key(course_key).ok_or(COURSE)?;
    Url::parse(url)
        .ok()
        .filter(downloadable)
        .ok_or(NOT_A_FILE)?;
    if !destination.is_absolute() || destination.file_name().is_none() {
        return Err("저장할 위치를 다시 골라 주세요.".into());
    }
    Ok(())
}

/// Writes a file read on eClass (here or on the account's server) where the
/// person picked. A `.pdf` that is not a PDF is not written.
pub(crate) async fn write_file(
    file: Vec<u8>,
    destination: &Path,
    cancel: &AtomicBool,
) -> Result<SavedFile, String> {
    let pdf = destination
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"));
    if pdf && !file.starts_with(b"%PDF-") {
        return Err("PDF 파일 형식 검증에 실패해 저장하지 않았습니다.".into());
    }
    active(cancel)?;
    let bytes = file.len() as u64;
    tokio::fs::write(destination, file)
        .await
        .map_err(|_| "파일을 저장하지 못했습니다. 저장 위치와 남은 공간을 확인해 주세요.")?;
    Ok(SavedFile { bytes })
}

/// Downloads one file of the course (entering it first, as a browser does),
/// at most [`SAVE_LIMIT`]: what [`save_file`] writes, and what a server's
/// core answers a device's read with (the device writes it where its person
/// picked). An error page or an empty answer is no file.
pub(crate) async fn file_bytes<H: Http>(
    connector: &Connector,
    http: &H,
    cancel: &AtomicBool,
    course_key: &str,
    url: &str,
) -> Result<Vec<u8>, String> {
    let key = parser::key(course_key).ok_or(COURSE)?;
    let url = Url::parse(url)
        .ok()
        .filter(downloadable)
        .ok_or(NOT_A_FILE)?;
    let reader = Reader {
        connector,
        http,
        cancel,
    };
    let response = async {
        reader.enter(&key).await??;
        let path = format!("{}?{}", url.path(), url.query().unwrap_or(""));
        connector
            .session
            .request(http, &connector.vault, &path, None, SAVE_LIMIT, cancel)
            .await
    }
    .await
    .map_err(|error| said(error, cancel))?;
    if response.bytes.is_empty()
        || matches!(
            response.mime.as_deref(),
            Some("text/html" | "application/xhtml+xml")
        )
    {
        return Err(
            "파일 대신 오류 페이지를 받아 저장하지 않았습니다. 잠시 후 다시 시도해 주세요.".into(),
        );
    }
    Ok(response.bytes)
}

/// Admits a read: the gate open and the extension on, checked under the store
/// lock that maintenance and the switch take to cancel (so a read admitted
/// just before them is cancelled too), no sync running, and the session's turn.
pub(crate) async fn admit<'a>(
    state: &'a crate::Core,
) -> Result<(Running<'a>, tokio::sync::MutexGuard<'a, ()>), String> {
    let connector = &state.archive.cybercampus;
    let running = {
        let store = state
            .store
            .lock()
            .map_err(|_| "설정 잠금 오류".to_string())?;
        state.operation_gate.ensure_open()?;
        if !store.enabled(crate::extensions::CYBERCAMPUS)? {
            return Err(OFF.into());
        }
        connector.session.reads.begin()
    };
    if state.archive.status()?.running {
        return Err(BUSY.into());
    }
    let turn = tokio::select! {
        turn = tokio::time::timeout(TURN_WAIT, connector.session.turn.lock()) => turn.map_err(|_| BUSY.to_string())?,
        _ = client::wait_cancelled(running.flag()) => return Err(CANCELLED.into()),
    };
    active(running.flag())?;
    Ok((running, turn))
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn cybercampus_read_timetable(
    state: tauri::State<'_, crate::AppState>,
) -> Result<Timetable, String> {
    let _lease = state.operation_gate.shared().await?;
    let (running, _turn) = admit(&state).await?;
    let server = super::server::Here::of(&state);
    if server.through_server().await? {
        return server.timetable(running.flag()).await;
    }
    timetable(&state.archive.cybercampus, &client::Reqwest, running.flag()).await
}
#[cfg(feature = "app")]
#[tauri::command]
pub async fn cybercampus_materials(
    state: tauri::State<'_, crate::AppState>,
    course_key: String,
) -> Result<Vec<pages::MaterialPost>, String> {
    let _lease = state.operation_gate.shared().await?;
    let (running, _turn) = admit(&state).await?;
    let server = super::server::Here::of(&state);
    if server.through_server().await? {
        return server.materials(running.flag(), &course_key).await;
    }
    materials(
        &state.archive.cybercampus,
        &client::Reqwest,
        running.flag(),
        &course_key,
    )
    .await
}
#[cfg(feature = "app")]
#[tauri::command]
pub async fn cybercampus_notifications(
    state: tauri::State<'_, crate::AppState>,
) -> Result<Vec<NotificationRow>, String> {
    let _lease = state.operation_gate.shared().await?;
    let (running, _turn) = admit(&state).await?;
    let server = super::server::Here::of(&state);
    if server.through_server().await? {
        return server.notifications(running.flag()).await;
    }
    // The day in Korea, where eClass's times are.
    let today = (chrono::Utc::now() + chrono::Duration::hours(9)).date_naive();
    notifications(
        &state.archive.cybercampus,
        &client::Reqwest,
        running.flag(),
        &state.store,
        today,
    )
    .await
}
#[cfg(feature = "app")]
#[tauri::command]
pub async fn cybercampus_syllabus(
    state: tauri::State<'_, crate::AppState>,
    course_key: String,
) -> Result<SyllabusView, String> {
    let _lease = state.operation_gate.shared().await?;
    let (running, _turn) = admit(&state).await?;
    let server = super::server::Here::of(&state);
    if server.through_server().await? {
        return server.syllabus(running.flag(), &course_key).await;
    }
    syllabus(
        &state.archive.cybercampus,
        &client::Reqwest,
        running.flag(),
        &course_key,
    )
    .await
}
#[cfg(feature = "app")]
#[tauri::command]
pub async fn cybercampus_save_file(
    state: tauri::State<'_, crate::AppState>,
    course_key: String,
    url: String,
    destination: String,
) -> Result<SavedFile, String> {
    let _lease = state.operation_gate.shared().await?;
    let (running, _turn) = admit(&state).await?;
    let server = super::server::Here::of(&state);
    if server.through_server().await? {
        return server
            .save_file(running.flag(), &course_key, &url, Path::new(&destination))
            .await;
    }
    save_file(
        &state.archive.cybercampus,
        &client::Reqwest,
        running.flag(),
        &course_key,
        &url,
        Path::new(&destination),
    )
    .await
}
/// Stops the read in flight; its command then answers with [`CANCELLED`].
#[cfg(feature = "app")]
#[tauri::command]
pub async fn cybercampus_cancel_read(
    state: tauri::State<'_, crate::AppState>,
) -> Result<(), String> {
    let _lease = state.operation_gate.shared().await?;
    state.archive.cybercampus.session.reads.cancel();
    Ok(())
}
