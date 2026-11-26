//! Opt-in live check of the on-demand reads (`reads.rs`; DECISIONS U33, U35).
//! Ignored, and it also needs RHYTHM_LIVE_CYBERCAMPUS_READS=1, so no ordinary
//! or ignored-test sweep contacts eClass by accident (the course-list check in
//! `live_tests.rs` has its own switch):
//!
//! RHYTHM_LIVE_CYBERCAMPUS_READS=1 cargo test --locked -p rhythm \
//!     archive::cybercampus::live_reads -- --ignored --nocapture
//!
//! It logs in once from the login file outside the repository that
//! `live_tests.rs` reads (inside this process, as there; no retry after a
//! rejection and no second login), then runs the connector's own reads: the lecture times of every
//! current course, the 강의자료 of at most two courses, the notification list,
//! the 강의계획서 of at most two courses and one file of each kind, which stays
//! in memory. At most 40 requests, 2.5 s apart. Nothing is written but an empty
//! throwaway database for the notification targets. Only counts and the
//! masked shape of what a parser did not read are printed (letters X, digits
//! 9): no course name, title, person, plan text or file name.
use super::client::{Http, Method, Response, Session};
use super::credentials::Vault;
use super::live_tests::{login_file, mask, skeleton, Counted};
use super::{pages, reads, Connector};
use crate::archive::selector;
use scraper::Html;
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
};
use url::Url;

const BUDGET: usize = 40;
const SUBMAIN: &str = "/ilos/cls/st/submain/submain_form.acl";
const FILES: &str = "/ilos/cls/st/files/files_list.acl";
const NOTIFICATIONS: &str = "/ilos/mp/notification_list.acl";
const PLAN: &str = "/ilos/main/rg/regular_view_plan.acl";

/// Keeps the pages the report looks at, in memory only.
struct Kept<'a> {
    inner: &'a Counted,
    pages: Mutex<Vec<(String, String)>>,
}
impl Kept<'_> {
    fn pages(&self, path: &str) -> Vec<String> {
        self.pages
            .lock()
            .unwrap()
            .iter()
            .filter(|(kept, _)| kept == path)
            .map(|(_, body)| body.clone())
            .collect()
    }
}
impl Http for Kept<'_> {
    async fn send(
        &self,
        url: &Url,
        method: &Method,
        cookie: Option<String>,
        limit: usize,
        cancel: &AtomicBool,
    ) -> Result<Response, String> {
        let result = self.inner.send(url, method, cookie, limit, cancel).await;
        if let Ok(response) = &result {
            if [SUBMAIN, FILES, NOTIFICATIONS, PLAN].contains(&url.path()) {
                self.pages.lock().unwrap().push((
                    url.path().to_owned(),
                    String::from_utf8_lossy(&response.bytes).into_owned(),
                ));
            }
        }
        result
    }
}

fn print_skeleton(body: &str, lines: usize) {
    let document = Html::parse_document(body);
    let mut out = Vec::new();
    skeleton(document.root_element(), 0, &mut out);
    for line in out.into_iter().take(lines) {
        println!("    {line}");
    }
}

fn report_timetable(timetable: &reads::Timetable, http: &Kept<'_>) {
    let from_page = timetable
        .courses
        .iter()
        .filter(|course| !course.slots.is_empty() && !course.from_card)
        .count();
    let from_card = timetable
        .courses
        .iter()
        .filter(|course| course.from_card)
        .count();
    let slots: Vec<_> = timetable
        .courses
        .iter()
        .flat_map(|course| course.slots.iter())
        .collect();
    println!(
        "timetable: {} courses; times from the front page {from_page}, from the card {from_card}, skipped {}; slots {}, with a room {}",
        timetable.courses.len(),
        timetable.courses.iter().filter(|course| course.skipped.is_some()).count(),
        slots.len(),
        slots.iter().filter(|slot| slot.room.is_some()).count()
    );
    // Front pages in the order the courses were entered (refused ones have none).
    let mut pages = http.pages(SUBMAIN).into_iter();
    for (index, course) in timetable.courses.iter().enumerate() {
        let refused = course
            .skipped
            .as_deref()
            .is_some_and(|reason| reason.starts_with("강의실에 들어가지"));
        if refused {
            println!("  course {index}: eClass did not let the read in");
            continue;
        }
        let Some(page) = pages.next() else { break };
        let document = Html::parse_document(&page);
        let shapes: Vec<String> = document
            .select(selector("span.lecture_time"))
            .map(|span| format!("\"{}\"", mask(&span.text().collect::<String>())))
            .collect();
        let state = match pages::lecture_time(&page) {
            pages::LectureTime::Slots(slots) => format!("read, {} slot(s)", slots.len()),
            pages::LectureTime::Missing => "no lecture time".into(),
            pages::LectureTime::Unreadable => "not read".into(),
        };
        println!(
            "  course {index}: span.lecture_time {} {}: {state}{}",
            shapes.len(),
            shapes.join(" "),
            if course.from_card {
                ", the card's time used"
            } else {
                ""
            }
        );
        if shapes.is_empty() {
            let around: Vec<_> = document
                .root_element()
                .descendants()
                .filter_map(scraper::ElementRef::wrap)
                .filter(|element| {
                    element
                        .value()
                        .classes()
                        .any(|class| class.contains("time") || class.contains("lecture"))
                })
                .take(3)
                .collect();
            println!(
                "    elements with 'time' or 'lecture' in a class: {}",
                around.len()
            );
            for element in around {
                let mut out = Vec::new();
                skeleton(element, 2, &mut out);
                for line in out.into_iter().take(12) {
                    println!("    {line}");
                }
            }
        }
    }
}

fn report_materials(posts: &[pages::MaterialPost]) {
    let files: Vec<_> = posts.iter().flat_map(|post| post.files.iter()).collect();
    let mut weeks: Vec<_> = posts
        .iter()
        .filter_map(|post| post.week.as_deref())
        .collect();
    weeks.dedup();
    println!(
        "  posts {}, files {}, weeks {}, posts with a period {}, files with a size {}, posts without a file {}",
        posts.len(),
        files.len(),
        weeks.len(),
        posts.iter().filter(|post| post.period.is_some()).count(),
        files.iter().filter(|file| file.size.is_some()).count(),
        posts.iter().filter(|post| post.files.is_empty()).count()
    );
    if let Some(week) = weeks.first() {
        println!("  first week heading shape \"{}\"", mask(week));
    }
}

fn report_notifications(rows: &[reads::NotificationRow], http: &Kept<'_>) {
    let mut targets = BTreeMap::new();
    for row in rows {
        let kind = match row.target {
            reads::Target::Notice { .. } => "notice",
            reads::Target::Tasks => "tasks",
            reads::Target::Materials => "materials",
            reads::Target::Syllabus => "syllabus",
            reads::Target::Course => "course",
        };
        *targets.entry(kind).or_insert(0) += 1;
    }
    println!(
        "notifications: rows {}, read {}, with a label {}, time read {}, quoted name {}, targets {targets:?}",
        rows.len(),
        rows.iter().filter(|row| row.read).count(),
        rows.iter().filter(|row| !row.kind.is_empty()).count(),
        rows.iter().filter(|row| row.at.is_some()).count(),
        rows.iter().filter(|row| pages::quoted(&row.title).is_some()).count()
    );
    if let Some(page) = http.pages(NOTIFICATIONS).last() {
        let document = Html::parse_document(page);
        let anchors = document.select(selector("a.notification_content")).count();
        let mut thirds = BTreeMap::new();
        for element in document
            .root_element()
            .descendants()
            .filter_map(scraper::ElementRef::wrap)
        {
            for value in [
                element.value().attr("onclick"),
                element.value().attr("href"),
            ]
            .into_iter()
            .flatten()
            {
                if let Some(arguments) = super::parser::call_arguments(value, "goSubjectPage") {
                    *thirds
                        .entry(format!(
                            "{} arguments, third \"{}\"",
                            arguments.len(),
                            mask(arguments.get(2).copied().unwrap_or(""))
                        ))
                        .or_insert(0) += 1;
                }
            }
        }
        println!("  a.notification_content {anchors}; goSubjectPage calls {thirds:?}");
        let mut days = BTreeMap::new();
        for day in document.select(selector(".notification_day")) {
            *days
                .entry(format!("\"{}\"", mask(&day.text().collect::<String>())))
                .or_insert(0) += 1;
        }
        println!("  time shapes {days:?}");
        if rows.is_empty() {
            print_skeleton(page, 60);
        }
    }
}

fn report_syllabus(view: &reads::SyllabusView) {
    let bucket = match view.text.chars().count() {
        0 => "none",
        1..200 => "under 200",
        200..2000 => "200–2000",
        _ => "2000 or more",
    };
    println!(
        "  professor {}, email {}, file {}, says missing {}, text {bucket} characters, tables {}, rows {}, links {}",
        view.professor.is_some(),
        view.email.is_some(),
        view.file.is_some(),
        view.missing,
        view.html.matches("<table").count(),
        view.html.matches("<tr").count(),
        view.html.matches("<a ").count()
    );
}

/// One file's answer, in memory: its status shape and whether its bytes are what
/// a file of that kind starts with.
async fn check_file(
    connector: &Connector,
    http: &Kept<'_>,
    cancel: &AtomicBool,
    url: &str,
    pdf: bool,
) {
    let Ok(url) = Url::parse(url) else {
        println!("  file address not parsed");
        return;
    };
    let path = format!("{}?{}", url.path(), url.query().unwrap_or(""));
    match connector
        .session
        .request(
            http,
            &connector.vault,
            &path,
            None,
            reads::SAVE_LIMIT,
            cancel,
        )
        .await
    {
        Ok(response) => {
            let magic = if response.bytes.starts_with(b"%PDF-") {
                "PDF"
            } else if response.bytes.starts_with(b"PK") {
                "ZIP (Office or archive)"
            } else if response.bytes.starts_with(b"\xd0\xcf\x11\xe0") {
                "OLE (HWP or old Office)"
            } else {
                "other"
            };
            println!(
                "  file: type {}, size {} KiB, starts as {magic}{}",
                response.mime.as_deref().unwrap_or("-"),
                response.bytes.len() / 1024,
                if pdf {
                    format!(", named .pdf: matches {}", magic == "PDF")
                } else {
                    String::new()
                }
            );
        }
        Err(message) => println!("  file failed: {message}"),
    }
}

#[tokio::test]
#[ignore = "live eClass check; needs the user's login file, approval and RHYTHM_LIVE_CYBERCAMPUS_READS=1"]
async fn live_reads_structure() {
    if std::env::var("RHYTHM_LIVE_CYBERCAMPUS_READS").as_deref() != Ok("1") {
        println!("skipped: set RHYTHM_LIVE_CYBERCAMPUS_READS=1 to run the live eClass reads");
        return;
    }
    let credentials = login_file().unwrap_or_else(|message| panic!("{message}"));
    let counted = Counted {
        sent: AtomicUsize::new(0),
        last: tokio::sync::Mutex::new(None),
        budget: BUDGET,
    };
    let http = Kept {
        inner: &counted,
        pages: Mutex::new(Vec::new()),
    };
    // The vault stays empty: an expired session cannot log in a second time.
    let connector = Connector {
        session: Session::default(),
        vault: Vault::memory(),
        server: std::sync::Arc::default(),
    };
    let cancel = AtomicBool::new(false);
    if let Err(message) = connector.session.login(&http, &credentials, &cancel).await {
        drop(credentials);
        println!(
            "login failed: {message} (eClass rejected the login: {}); not retried",
            connector.session.rejected()
        );
        return;
    }
    drop(credentials);
    println!("login: accepted");
    let sent = || counted.sent.load(Ordering::SeqCst).min(BUDGET);

    let timetable = match reads::timetable(&connector, &http, &cancel).await {
        Ok(timetable) => timetable,
        Err(message) => {
            println!("timetable failed: {message}");
            for page in http.pages(SUBMAIN).iter().take(1) {
                print_skeleton(page, 60);
            }
            println!("requests sent: {}", sent());
            return;
        }
    };
    report_timetable(&timetable, &http);
    let keys: Vec<String> = timetable
        .courses
        .iter()
        .filter(|course| {
            !course
                .skipped
                .as_deref()
                .is_some_and(|reason| reason.starts_with("강의실에 들어가지"))
        })
        .map(|course| course.course_key.clone())
        .collect();

    println!("materials:");
    for (index, key) in keys.iter().take(2).enumerate() {
        match reads::materials(&connector, &http, &cancel, key).await {
            Ok(posts) => {
                println!(" course {index}:");
                report_materials(&posts);
                if let Some(file) = posts.iter().flat_map(|post| post.files.iter()).next() {
                    // Still in this course, as the person's 저장 would be.
                    check_file(
                        &connector,
                        &http,
                        &cancel,
                        &file.url,
                        file.name.to_ascii_lowercase().ends_with(".pdf"),
                    )
                    .await;
                    break;
                }
            }
            Err(message) => {
                println!(" course {index} failed: {message}");
                if let Some(page) = http.pages(FILES).last() {
                    print_skeleton(page, 60);
                }
            }
        }
    }

    let directory = tempfile::tempdir().unwrap();
    let store = crate::storage::Store::open(&directory.path().join("rhythm.sqlite3")).unwrap();
    store.catalog(&crate::archive::definitions()).unwrap();
    let store = Arc::new(std::sync::Mutex::new(store));
    let today = (chrono::Utc::now() + chrono::Duration::hours(9)).date_naive();
    match reads::notifications(&connector, &http, &cancel, &store, today).await {
        Ok(rows) => report_notifications(&rows, &http),
        Err(message) => {
            println!("notifications failed: {message}");
            if let Some(page) = http.pages(NOTIFICATIONS).last() {
                print_skeleton(page, 60);
            }
        }
    }

    println!("syllabus:");
    for (index, key) in keys.iter().take(2).enumerate() {
        match reads::syllabus(&connector, &http, &cancel, key).await {
            Ok(view) => {
                println!(" course {index}:");
                report_syllabus(&view);
                if !view.missing && view.file.is_none() && view.professor.is_none() {
                    if let Some(page) = http.pages(PLAN).last() {
                        print_skeleton(page, 80);
                    }
                }
                if let Some(file) = &view.file {
                    check_file(&connector, &http, &cancel, &file.url, true).await;
                    break;
                }
            }
            Err(message) => {
                println!(" course {index} failed: {message}");
                if let Some(page) = http.pages(PLAN).last() {
                    print_skeleton(page, 80);
                }
            }
        }
    }
    println!("requests sent: {}", sent());
}
