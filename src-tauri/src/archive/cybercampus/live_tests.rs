//! Opt-in live check of the eClass login and course list (PHASE4-PLAN §2.8,
//! V1). Ignored, and it also needs RHYTHM_LIVE_CYBERCAMPUS=1, so no ordinary
//! or ignored-test sweep contacts eClass by accident:
//!
//! RHYTHM_LIVE_CYBERCAMPUS=1 cargo test --locked -p rhythm \
//!     archive::cybercampus::live_tests -- --ignored --nocapture
//!
//! The login comes from a file outside the repository, by default
//! ~/.config/omr-live/cybercampus.env under the running user's HOME (mode 600,
//! lines RHYTHM_CYBERCAMPUS_ID=... and RHYTHM_CYBERCAMPUS_PASSWORD=...), and is
//! read only inside this process. The check logs in once through the connector's
//! own client (no retry after a rejection, no second login on an expired
//! session), reads the term form and the course list of at most two terms, and
//! sends at most six requests at least 2.5 s apart. Nothing is written to disk
//! and only structure is printed: text and attribute values are masked
//! (letters X, digits 9); course names, the student ID, cookies and session
//! values never appear.
use super::client::{Http, Method, Reqwest, Response, Session, PAGE_LIMIT};
use super::credentials::{Credentials, Vault};
use super::parser;
use chrono::Datelike;
use scraper::{ElementRef, Html, Node};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    time::{Duration, Instant},
};
use url::Url;

const BUDGET: usize = 6;
const GAP: Duration = Duration::from_millis(2500);
const WEEKDAYS: &str = "월화수목금토일";
/// Fixed interface words whose presence (never the surrounding text) is
/// reported.
const KEYWORDS: [&str; 15] = [
    "학점",
    "교시",
    "강의시간",
    "수업시간",
    "시간",
    "강의실",
    "요일",
    "분반",
    "교수",
    "담당",
    "온라인",
    "원격",
    "학기",
    "이수",
    "구분",
];

/// The connector's real client, limited to a budget of requests and the
/// spacing above. It prints the method, path (never the query), status, type
/// and size.
pub(super) struct Counted {
    pub(super) sent: AtomicUsize,
    pub(super) last: tokio::sync::Mutex<Option<Instant>>,
    pub(super) budget: usize,
}
impl Http for Counted {
    async fn send(
        &self,
        url: &Url,
        method: &Method,
        cookie: Option<String>,
        limit: usize,
        cancel: &AtomicBool,
    ) -> Result<Response, String> {
        let n = self.sent.fetch_add(1, Ordering::SeqCst) + 1;
        let verb = match method {
            Method::Get => "GET",
            Method::Post(_) => "POST",
        };
        if n > self.budget {
            println!(
                "{n}. {verb} {} -> not sent: budget of {} reached",
                url.path(),
                self.budget
            );
            return Err("live check: request budget reached".into());
        }
        {
            let mut last = self.last.lock().await;
            if let Some(at) = *last {
                tokio::time::sleep(GAP.saturating_sub(at.elapsed())).await;
            }
            *last = Some(Instant::now());
        }
        let result = Reqwest.send(url, method, cookie, limit, cancel).await;
        match &result {
            Ok(response) => println!(
                "{n}. {verb} {} -> {} {} {} bytes{}",
                url.path(),
                response.status,
                response.mime.as_deref().unwrap_or("-"),
                response.bytes.len(),
                response
                    .location
                    .as_deref()
                    .and_then(|location| url.join(location).ok())
                    .map(|target| format!(
                        ", location {}{}",
                        target.host_str().unwrap_or(""),
                        target.path()
                    ))
                    .unwrap_or_default()
            ),
            Err(error) => println!("{n}. {verb} {} -> error: {error}", url.path()),
        }
        result
    }
}

/// Reads the login file without echoing anything from it.
pub(super) fn login_file() -> Result<Credentials, String> {
    let home = std::env::var_os("HOME").ok_or("HOME is not set")?;
    let path = Path::new(&home).join(".config/omr-live/cybercampus.env");
    let metadata = std::fs::metadata(&path)
        .map_err(|_| "login file ~/.config/omr-live/cybercampus.env is missing; nothing sent")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err("login file must be mode 600; nothing sent".into());
        }
    }
    #[cfg(not(unix))]
    let _ = metadata;
    let text = std::fs::read_to_string(&path).map_err(|_| "login file is unreadable")?;
    let unquote = |value: &str| -> String {
        let value = value.trim_end_matches('\r');
        for quote in ['"', '\''] {
            if value.len() >= 2 && value.starts_with(quote) && value.ends_with(quote) {
                return value[1..value.len() - 1].to_owned();
            }
        }
        value.to_owned()
    };
    let (mut id, mut password) = (None, None);
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("RHYTHM_CYBERCAMPUS_ID=") {
            id = Some(unquote(value.trim()));
        } else if let Some(value) = line.strip_prefix("RHYTHM_CYBERCAMPUS_PASSWORD=") {
            password = Some(unquote(value));
        }
    }
    let (Some(id), Some(password)) = (id, password) else {
        return Err("login file lacks one of the two keys; nothing sent".into());
    };
    Credentials::new(&id, &password)
        .map_err(|_| "login file values are malformed; nothing sent".into())
}

fn normalize(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}
/// Letters become X and digits 9; punctuation and spacing stay.
pub(super) fn mask(value: &str) -> String {
    normalize(value)
        .chars()
        .take(100)
        .map(|c| {
            if c.is_ascii_digit() {
                '9'
            } else if c.is_alphabetic() {
                'X'
            } else {
                c
            }
        })
        .collect()
}
/// A weekday letter followed by a number, as in a class time like 월1,2.
fn weekday_number(value: &str) -> bool {
    let chars: Vec<char> = value.chars().collect();
    chars.iter().enumerate().any(|(index, c)| {
        WEEKDAYS.contains(*c)
            && chars[index + 1..]
                .iter()
                .find(|c| !c.is_whitespace())
                .is_some_and(|c| c.is_ascii_digit())
    })
}
fn clock(value: &str) -> bool {
    let b = value.as_bytes();
    (1..b.len().saturating_sub(2)).any(|i| {
        b[i] == b':'
            && b[i - 1].is_ascii_digit()
            && b[i + 1].is_ascii_digit()
            && b[i + 2].is_ascii_digit()
    })
}
/// A room-like code: K201, 관 301, 301호.
fn room(value: &str) -> bool {
    let chars: Vec<char> = value.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        if !chars[index].is_ascii_digit() {
            index += 1;
            continue;
        }
        let run = chars[index..]
            .iter()
            .take_while(|c| c.is_ascii_digit())
            .count();
        if (3..=4).contains(&run) {
            let mut before = index;
            while before > 0 && chars[before - 1] == ' ' {
                before -= 1;
            }
            let after = chars.get(index + run).copied();
            if (before > 0 && (chars[before - 1].is_ascii_uppercase() || chars[before - 1] == '관'))
                || after == Some('호')
            {
                return true;
            }
        }
        index += run;
    }
    false
}
fn flags(value: &str) -> String {
    let mut found = Vec::new();
    if weekday_number(value) {
        found.push("weekday+number".to_owned());
    }
    if clock(value) {
        found.push("hh:mm".into());
    }
    if room(value) {
        found.push("room-like".into());
    }
    for word in KEYWORDS {
        if value.contains(word) {
            found.push(format!("has '{word}'"));
        }
    }
    if found.is_empty() {
        String::new()
    } else {
        format!("  <{}>", found.join(", "))
    }
}
/// Function names of an inline handler and the masked shape of its arguments.
fn handler(value: &str) -> String {
    let mut parts = Vec::new();
    let mut rest = value;
    while let Some(open) = rest.find('(') {
        let name: String = rest[..open]
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '.')
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let close = rest[open..]
            .find(')')
            .map_or(rest.len(), |close| open + close);
        if !name.is_empty() {
            parts.push(format!("{name}({})", mask(&rest[open + 1..close])));
        }
        rest = &rest[(close + 1).min(rest.len())..];
    }
    parts.join("; ")
}
pub(super) fn skeleton(element: ElementRef<'_>, depth: usize, out: &mut Vec<String>) {
    if out.len() >= 80 {
        return;
    }
    let value = element.value();
    let mut line = format!("{}<{}", "  ".repeat(depth), value.name());
    for class in value.classes() {
        line.push('.');
        line.push_str(class);
    }
    for (name, attribute) in value.attrs() {
        match name {
            "class" | "style" => {}
            "onclick" | "href" if attribute.contains('(') => {
                line.push_str(&format!(" {name}=[{}]", handler(attribute)));
            }
            _ => line.push_str(&format!(
                " {name}=\"{}\"{}",
                mask(attribute),
                flags(attribute)
            )),
        }
    }
    line.push('>');
    out.push(line);
    for child in element.children() {
        match child.value() {
            Node::Element(_) => {
                if let Some(child) = ElementRef::wrap(child) {
                    skeleton(child, depth + 1, out);
                }
            }
            Node::Text(text) => {
                let text = normalize(text);
                if !text.is_empty() {
                    out.push(format!(
                        "{}\"{}\"{}",
                        "  ".repeat(depth + 1),
                        mask(&text),
                        flags(&text)
                    ));
                }
            }
            _ => {}
        }
    }
}
/// The nearest list item or table row around a course entry link.
fn course_item(anchor: ElementRef<'_>) -> ElementRef<'_> {
    let mut current = anchor;
    while let Some(parent) = current.parent().and_then(ElementRef::wrap) {
        current = parent;
        if ["li", "tr"].contains(&current.value().name()) {
            break;
        }
    }
    current
}

fn report_terms(body: &str, terms: &[parser::Term]) {
    let current = chrono::Local::now().year();
    println!("terms: {} codes in YearInfo (form YYYY^T)", terms.len());
    for term in terms.iter().take(8) {
        let offset = term.year.parse::<i32>().map_or(0, |year| year - current);
        println!("  this-year{offset:+}^{}", term.term);
    }
    // Interface labels near the term choice, with only fixed words kept.
    let document = Html::parse_document(body);
    let mut labels = BTreeMap::new();
    for node in document.root_element().descendants() {
        if let Node::Text(text) = node.value() {
            let text = normalize(text);
            if text.contains("학기") && text.chars().count() <= 40 {
                let shape: String = text
                    .replace("학기", "\u{1}")
                    .replace("여름", "\u{2}")
                    .replace("겨울", "\u{3}")
                    .replace("계절", "\u{4}")
                    .replace("정규", "\u{5}")
                    .chars()
                    .map(|c| {
                        if c.is_ascii_digit() {
                            c
                        } else if c.is_alphabetic() {
                            'X'
                        } else {
                            c
                        }
                    })
                    .collect::<String>()
                    .replace('\u{1}', "학기")
                    .replace('\u{2}', "여름")
                    .replace('\u{3}', "겨울")
                    .replace('\u{4}', "계절")
                    .replace('\u{5}', "정규");
                // Long digit runs (a year, an ID) are masked; term numbers stay.
                let mut masked = String::new();
                let mut run = String::new();
                for c in shape.chars().chain(std::iter::once('\0')) {
                    if c.is_ascii_digit() {
                        run.push(c);
                        continue;
                    }
                    if run.len() > 2 {
                        masked.push_str(&"9".repeat(run.len()));
                    } else {
                        masked.push_str(&run);
                    }
                    run.clear();
                    if c != '\0' {
                        masked.push(c);
                    }
                }
                *labels.entry(masked).or_insert(0) += 1;
            }
        }
    }
    println!("term form text nodes containing '학기' (fixed words kept, other letters X, runs of 3+ digits 9):");
    for (shape, count) in labels.iter().take(20) {
        println!("  {count} × \"{shape}\"");
    }
}

fn report_courses(body: &str) {
    let courses = parser::courses(body);
    let document = Html::parse_document(body);
    let anchors: Vec<_> = document
        .select(crate::archive::selector("a[onclick*=\"eclassRoom(\"]"))
        .collect();
    println!(
        "courses: parser found {}, with a meeting {}, entry links {}, ul.lecture_list > li {}",
        courses.len(),
        courses
            .iter()
            .filter(|course| course.meeting.is_some())
            .count(),
        anchors.len(),
        document
            .select(crate::archive::selector("ul.lecture_list > li"))
            .count()
    );
    for (index, course) in courses.iter().enumerate().take(12) {
        println!(
            "  course {index}: key {} name length {}",
            mask(&course.key),
            course.name.chars().count()
        );
    }
    let mut items = Vec::new();
    for anchor in &anchors {
        let item = course_item(*anchor);
        if !items
            .iter()
            .any(|seen: &ElementRef<'_>| seen.id() == item.id())
        {
            items.push(item);
        }
    }
    if let Some(first) = items.first() {
        let mut out = Vec::new();
        skeleton(*first, 0, &mut out);
        println!("first course item, masked:");
        for line in out {
            println!("  {line}");
        }
    }
    // Every text node and title in every course item: masked shapes with flags.
    let mut shapes: BTreeMap<String, usize> = BTreeMap::new();
    let mut totals: BTreeMap<String, usize> = BTreeMap::new();
    for item in &items {
        let mut values: Vec<String> = item
            .descendants()
            .filter_map(|node| match node.value() {
                Node::Text(text) => Some(normalize(text)),
                _ => None,
            })
            .filter(|text| !text.is_empty())
            .collect();
        values.extend(
            item.descendants()
                .filter_map(ElementRef::wrap)
                .filter_map(|element| element.value().attr("title").map(normalize)),
        );
        for value in values {
            let found = flags(&value);
            for flag in found
                .trim()
                .trim_start_matches('<')
                .trim_end_matches('>')
                .split(", ")
            {
                if !flag.is_empty() {
                    *totals.entry(flag.to_owned()).or_insert(0) += 1;
                }
            }
            *shapes
                .entry(format!("\"{}\"{found}", mask(&value)))
                .or_insert(0) += 1;
        }
    }
    println!(
        "course item values over {} items (masked shape × count):",
        items.len()
    );
    for (shape, count) in shapes.iter().take(40) {
        println!("  {count} × {shape}");
    }
    println!("flag totals: {totals:?}");
    // Other structure on the page: table headers, handler names, eClass paths.
    let headers: Vec<String> = document
        .select(crate::archive::selector("th"))
        .map(|th| {
            format!(
                "\"{}\"{}",
                mask(&th.text().collect::<String>()),
                flags(&th.text().collect::<String>())
            )
        })
        .collect();
    println!(
        "table headers: {}",
        if headers.is_empty() {
            "none".into()
        } else {
            headers.join(" | ")
        }
    );
    let mut handlers = BTreeMap::new();
    let mut paths = BTreeMap::new();
    for element in document
        .root_element()
        .descendants()
        .filter_map(ElementRef::wrap)
    {
        if let Some(onclick) = element.value().attr("onclick") {
            for part in handler(onclick).split("; ") {
                let name = part.split('(').next().unwrap_or("").to_owned();
                if !name.is_empty() {
                    *handlers.entry(name).or_insert(0) += 1;
                }
            }
        }
        if let Some(href) = element.value().attr("href") {
            if href.starts_with('/') {
                *paths
                    .entry(href.split(['?', '#']).next().unwrap_or("").to_owned())
                    .or_insert(0) += 1;
            }
        }
    }
    println!("onclick functions: {handlers:?}");
    println!("same-site link paths (query dropped): {paths:?}");
}

#[tokio::test]
#[ignore = "live eClass check; needs the user's login file, approval and RHYTHM_LIVE_CYBERCAMPUS=1"]
async fn live_login_and_course_list_structure() {
    if std::env::var("RHYTHM_LIVE_CYBERCAMPUS").as_deref() != Ok("1") {
        println!("skipped: set RHYTHM_LIVE_CYBERCAMPUS=1 to run the live eClass check");
        return;
    }
    let credentials = match login_file() {
        Ok(credentials) => credentials,
        Err(message) => panic!("{message}"),
    };
    let http = Counted {
        sent: AtomicUsize::new(0),
        last: tokio::sync::Mutex::new(None),
        budget: BUDGET,
    };
    let session = Session::default();
    // Empty: an expired session cannot log in a second time.
    let vault = Vault::memory();
    let cancel = AtomicBool::new(false);
    if let Err(message) = session.login(&http, &credentials, &cancel).await {
        drop(credentials);
        println!(
            "login failed: {message} (eClass rejected the login: {}); not retried",
            session.rejected()
        );
        println!(
            "requests sent: {}",
            http.sent.load(Ordering::SeqCst).min(BUDGET)
        );
        return;
    }
    drop(credentials);
    println!("login: accepted");
    let form = match session
        .request(
            &http,
            &vault,
            "/ilos/main/rg/regular_register_list_form.acl",
            None,
            PAGE_LIMIT,
            &cancel,
        )
        .await
    {
        Ok(response) => String::from_utf8_lossy(&response.bytes).into_owned(),
        Err(message) => {
            println!("term form failed: {message}");
            return;
        }
    };
    let terms = parser::terms(&form);
    report_terms(&form, &terms);
    for (index, term) in terms.iter().take(2).enumerate() {
        let page = match session
            .request(
                &http,
                &vault,
                "/ilos/main/rg/regular_register_list.acl",
                Some(vec![
                    ("YEAR", term.year.clone()),
                    ("TERM", term.term.clone()),
                    ("SCH_VALUE", String::new()),
                ]),
                PAGE_LIMIT,
                &cancel,
            )
            .await
        {
            Ok(response) => String::from_utf8_lossy(&response.bytes).into_owned(),
            Err(message) => {
                println!("course list failed: {message}");
                break;
            }
        };
        println!("course list of term #{index} (code ^{}):", term.term);
        report_courses(&page);
        if !parser::courses(&page).is_empty() {
            break;
        }
    }
    println!(
        "requests sent: {}",
        http.sent.load(Ordering::SeqCst).min(BUDGET)
    );
}

/// The masking that keeps names, IDs and keys out of the live report.
#[test]
fn live_report_masks_values_and_flags_times() {
    assert_eq!(
        mask("자료구조실습 (홍길동) A202631099990101"),
        "XXXXXX (XXX) X999999999999999"
    );
    assert_eq!(mask("  월1,2  수3 "), "X9,9 X9");
    assert!(weekday_number("월1,2 수3") && weekday_number("화 10:30"));
    assert!(!weekday_number("월요일") && !weekday_number("수학"));
    assert!(clock("10:30-11:45") && !clock("1:3"));
    assert!(
        room("K201")
            && room("가브리엘관 301")
            && room("301호")
            && !room("2026")
            && !room("A202631099990101")
    );
    assert_eq!(
        handler("event.stopPropagation(); applyFlag('1','A2026','2'); return false;"),
        "event.stopPropagation(); applyFlag('9','X9999','9')"
    );
    assert_eq!(flags("3학점"), "  <has '학점'>");
}
