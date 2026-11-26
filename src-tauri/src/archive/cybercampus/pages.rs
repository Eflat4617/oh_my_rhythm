//! Parsers for the eClass pages the connector reads only when the person asks
//! (DECISIONS U35, `reads.rs`): a course's lecture time, its 강의자료 list,
//! the notification list of all courses and a course's 강의계획서. These routes
//! were identified with reference to rycont/eclass-cli; the parsing here is
//! this app's own. Anything in another form than these is not read: a time,
//! a room or a target is never guessed.
use super::parser::{
    call_arguments, download_url, first_text, key, normalize, text, Meeting, ORIGIN, PAGE_ERROR,
};
use crate::archive::selector;
use scraper::{CaseSensitivity, Html};
use serde::{Deserialize, Serialize};

const WEEKDAYS: &str = "월화수목금토일";
/// Characters that join or separate the parts of a lecture time.
const JOINERS: [char; 6] = [',', '/', '·', '|', ';', '，'];
/// The longest room a timetable row keeps (the planner's location limit).
const ROOM_CHARS: usize = 60;

fn weekday(letter: char) -> Option<u8> {
    WEEKDAYS
        .chars()
        .position(|day| day == letter)
        .map(|index| index as u8 + 1)
}
fn joiner(c: char) -> bool {
    c.is_whitespace() || JOINERS.contains(&c)
}

/// One weekly meeting of a course: its weekdays (ISO, 1 Monday … 7 Sunday,
/// ascending), start and end (`HH:MM`, Korean wall-clock time) and room.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slot {
    pub weekdays: Vec<u8>,
    pub start: String,
    pub end: String,
    pub room: Option<String>,
}
impl Slot {
    /// The meeting a course card states (`parser::meeting`), which names no room.
    pub fn of(meeting: &Meeting) -> Self {
        Self {
            weekdays: meeting.weekdays.clone(),
            start: meeting.start.clone(),
            end: meeting.end.clone(),
            room: None,
        }
    }
}

/// What a course's front page (`/ilos/cls/st/submain/submain_form.acl`) says
/// about its weekly meetings, in `span.lecture_time`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LectureTime {
    Slots(Vec<Slot>),
    /// The page has no lecture time, or an empty one.
    Missing,
    /// It states one in a form not read here (an online course's words, class
    /// periods, a 12-hour clock …).
    Unreadable,
}
pub fn lecture_time(body: &str) -> LectureTime {
    let document = Html::parse_document(body);
    let stated: Vec<String> = document
        .select(selector("span.lecture_time"))
        .map(text)
        .filter(|value| !value.is_empty())
        .collect();
    if stated.is_empty() {
        return LectureTime::Missing;
    }
    match slots(&stated.join(" / ")) {
        Some(slots) => LectureTime::Slots(slots),
        None => LectureTime::Unreadable,
    }
}

/// Weekday letters, each alone or run together, joined by commas, middle dots,
/// slashes or spaces: `월,수`, `월·수`, `월수`.
fn days(value: &str) -> Option<Vec<u8>> {
    let mut result = Vec::new();
    for part in value.split(joiner).filter(|part| !part.is_empty()) {
        for letter in part.chars() {
            let day = weekday(letter)?;
            if result.contains(&day) {
                return None;
            }
            result.push(day);
        }
    }
    result.sort_unstable();
    (!result.is_empty()).then_some(result)
}
/// `H:MM` or `HH:MM` at the start of `value`, as `HH:MM` and the bytes read.
fn clock_prefix(value: &str) -> Option<(String, usize)> {
    let bytes = value.as_bytes();
    let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    if !(1..=2).contains(&digits) || bytes.get(digits) != Some(&b':') {
        return None;
    }
    let minute = value.get(digits + 1..digits + 3)?;
    if !minute.bytes().all(|b| b.is_ascii_digit())
        || bytes.get(digits + 3).is_some_and(u8::is_ascii_digit)
    {
        return None;
    }
    let (hour, minute): (u32, u32) = (value[..digits].parse().ok()?, minute.parse().ok()?);
    (hour < 24 && minute < 60).then(|| (format!("{hour:02}:{minute:02}"), digits + 3))
}
/// `10:30~11:45` at the start of `value` (a tilde or a dash, spaces around
/// it allowed): the start, the end and the bytes read.
fn range(value: &str) -> Option<(String, String, usize)> {
    let (start, used) = clock_prefix(value)?;
    let rest = value[used..].trim_start();
    let dash = rest.chars().next()?;
    if !['~', '～', '∼', '-', '–'].contains(&dash) {
        return None;
    }
    let after = rest[dash.len_utf8()..].trim_start();
    let (end, used) = clock_prefix(after)?;
    let read = value.len() - after.len() + used;
    (start < end).then_some((start, end, read))
}
/// Where the next meeting (weekday letters and then a time range) begins.
fn next_meeting(rest: &str) -> Option<usize> {
    for (index, letter) in rest.char_indices() {
        if weekday(letter).is_none()
            || rest[..index]
                .chars()
                .next_back()
                .is_some_and(|before| !(joiner(before) || [')', ']'].contains(&before)))
        {
            continue;
        }
        let tail = &rest[index..];
        let digit = tail.find(|c: char| c.is_ascii_digit())?;
        if days(&tail[..digit]).is_some() && range(&tail[digit..]).is_some() {
            return Some(index);
        }
    }
    None
}
/// The text after a time range up to the next meeting: a room when it is
/// short, without its separators and one pair of brackets around it.
fn room(value: &str) -> Option<String> {
    let value = value.trim_matches(joiner);
    let value = [('(', ')'), ('[', ']'), ('（', '）')]
        .iter()
        .find_map(|(open, close)| value.strip_prefix(*open)?.strip_suffix(*close))
        .unwrap_or(value);
    let value = normalize(value);
    (!value.is_empty()
        && value.chars().count() <= ROOM_CHARS
        && !value.chars().any(char::is_control))
    .then_some(value)
}
/// `월,수 10:30~11:45 (가상관 101호)`, or several such meetings in a row
/// (`월 09:00~10:15 A101, 수 13:30~14:45 B202`). Meetings with the same
/// times and room are one slot; two meetings of one weekday that overlap are
/// not read.
pub fn slots(value: &str) -> Option<Vec<Slot>> {
    let text = normalize(value);
    // A 12-hour clock would read an afternoon class 12 hours early.
    let twelve_hour = text.contains("오전")
        || text.contains("오후")
        || text
            .split(|c: char| !c.is_ascii_alphabetic())
            .any(|word| word.eq_ignore_ascii_case("am") || word.eq_ignore_ascii_case("pm"));
    if twelve_hour {
        return None;
    }
    let mut rest = text.as_str();
    let mut found: Vec<Slot> = Vec::new();
    while !rest.trim_matches(joiner).is_empty() {
        let digit = rest.find(|c: char| c.is_ascii_digit())?;
        let weekdays = days(&rest[..digit])?;
        let (start, end, read) = range(&rest[digit..])?;
        let after = &rest[digit + read..];
        let next = next_meeting(after).unwrap_or(after.len());
        let slot = Slot {
            weekdays,
            start,
            end,
            room: room(&after[..next]),
        };
        rest = &after[next..];
        if let Some(same) = found
            .iter_mut()
            .find(|seen| seen.start == slot.start && seen.end == slot.end && seen.room == slot.room)
        {
            for day in slot.weekdays {
                if !same.weekdays.contains(&day) {
                    same.weekdays.push(day);
                }
            }
            same.weekdays.sort_unstable();
            continue;
        }
        let clash = found.iter().any(|seen| {
            seen.weekdays.iter().any(|day| slot.weekdays.contains(day))
                && seen.start < slot.end
                && slot.start < seen.end
        });
        if clash {
            return None;
        }
        found.push(slot);
    }
    (!found.is_empty()).then_some(found)
}

/// One file of a 강의자료 post.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialFile {
    pub name: String,
    /// The size as the page states it (`1.6MB`).
    pub size: Option<String>,
    /// Its `/ilos/co/efile_download.acl?FILE_SEQ=…` address on eClass.
    pub url: String,
}
/// One post of a course's 강의자료 (`/ilos/cls/st/files/files_list.acl`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaterialPost {
    /// The week heading the post is under (`1 주`) and its dates as stated.
    pub week: Option<String>,
    pub period: Option<String>,
    pub title: String,
    pub files: Vec<MaterialFile>,
}
/// The posts in page order. Week headings are `span.font_headline4` with a
/// `div.week_period` after them; each post is a `div.file_target_title`
/// followed by its `a.file_down` links and their `span.file_size`. A link
/// that is not eClass's own download route is left out.
pub fn materials(body: &str) -> Result<Vec<MaterialPost>, String> {
    let document = Html::parse_document(body);
    let mut week: Option<String> = None;
    let mut period: Option<String> = None;
    let mut posts: Vec<MaterialPost> = Vec::new();
    for element in document.select(selector(
        "span.font_headline4, div.week_period, div.file_target_title, a.file_down[href], span.file_size",
    )) {
        let value = element.value();
        let has = |class: &str| value.has_class(class, CaseSensitivity::CaseSensitive);
        if value.name() == "span" && has("font_headline4") {
            week = Some(text(element)).filter(|value| !value.is_empty());
            period = None;
        } else if has("week_period") {
            period = Some(text(element))
                .map(|value| {
                    value
                        .trim_matches(|c: char| c == '(' || c == ')' || c.is_whitespace())
                        .to_owned()
                })
                .filter(|value| !value.is_empty());
        } else if has("file_target_title") {
            let title = text(element);
            if !title.is_empty() {
                posts.push(MaterialPost {
                    week: week.clone(),
                    period: period.clone(),
                    title,
                    files: Vec::new(),
                });
            }
        } else if value.name() == "a" {
            let (Some(post), Some(url)) = (
                posts.last_mut(),
                download_url(value.attr("href").unwrap_or("")),
            ) else {
                continue;
            };
            let name = text(element);
            if !name.is_empty() && !post.files.iter().any(|file| file.url == url) {
                post.files.push(MaterialFile {
                    name,
                    size: None,
                    url,
                });
            }
        } else if let Some(file) = posts.last_mut().and_then(|post| post.files.last_mut()) {
            if file.size.is_none() {
                file.size = Some(text(element)).filter(|value| !value.is_empty());
            }
        }
    }
    if posts.is_empty() && !body.contains("없습니다") {
        return Err(PAGE_ERROR.into());
    }
    Ok(posts)
}

/// One row of the notification list of all courses
/// (`/ilos/mp/notification_list.acl`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notification {
    pub course_key: String,
    /// The notification's own number (not the notice's or assignment's).
    pub item: String,
    /// Its label without brackets, such as `공지사항` or `과제`.
    pub kind: String,
    pub title: String,
    /// The course as the row names it (`자료구조실습(01)`).
    pub course: String,
    /// As shown, without a year (`10월 23일 15:00`).
    pub posted: String,
    pub read: bool,
}
/// Rows are `a.notification_content` (`read` once opened) whose handler
/// calls `goSubjectPage('<course>','<number>',…)`, with the label in
/// `span.font_subtitle4` inside `.notification_text`, the course in
/// `.notification_subject` and the time in `.notification_day span`.
pub fn notifications(body: &str) -> Result<Vec<Notification>, String> {
    let document = Html::parse_document(body);
    let mut result = Vec::new();
    for row in document.select(selector("a.notification_content")) {
        let value = row.value();
        let handler = [value.attr("onclick"), value.attr("href")]
            .into_iter()
            .flatten()
            .find(|handler| handler.contains("goSubjectPage("))
            .unwrap_or("");
        let Some(arguments) = call_arguments(handler, "goSubjectPage") else {
            continue;
        };
        let (Some(course_key), Some(item)) = (
            arguments.first().and_then(|value| key(value)),
            arguments.get(1).and_then(|value| key(value)),
        ) else {
            continue;
        };
        let Some(line) = row.select(selector(".notification_text")).next() else {
            continue;
        };
        let kind = first_text(line, "span.font_subtitle4")
            .map(|label| {
                label
                    .trim_matches(|c| c == '[' || c == ']')
                    .trim()
                    .to_owned()
            })
            .unwrap_or_default();
        let full = text(line);
        let title = normalize(full.strip_prefix(&format!("[{kind}]")).unwrap_or(&full));
        if title.is_empty() {
            continue;
        }
        result.push(Notification {
            course_key,
            item,
            kind,
            title,
            course: first_text(row, ".notification_subject").unwrap_or_default(),
            posted: first_text(row, ".notification_day span")
                .or_else(|| first_text(row, ".notification_day"))
                .unwrap_or_default(),
            read: value.has_class("read", CaseSensitivity::CaseSensitive),
        });
    }
    if result.is_empty() && body.contains("goSubjectPage(") {
        return Err(PAGE_ERROR.into());
    }
    Ok(result)
}
/// The quoted name in a notification title (`새로운 공지사항이 있습니다. "중간고사 안내"`).
pub fn quoted(title: &str) -> Option<&str> {
    for (open, close) in [('"', '"'), ('“', '”'), ('\'', '\'')] {
        if let (Some(start), Some(end)) = (title.find(open), title.rfind(close)) {
            let start = start + open.len_utf8();
            if start < end {
                let name = title[start..end].trim();
                if !name.is_empty() {
                    return Some(name);
                }
            }
        }
    }
    None
}

/// The form fields `regular_view_pop.acl` and `regular_view_plan.acl` take,
/// from the parts of a course key: its organization letter, year, term,
/// eight-character course code and section (`A` `2026` `3` `10999901` `01`).
pub fn plan_fields(course_key: &str) -> Option<Vec<(&'static str, String)>> {
    let key = key(course_key)?;
    let bytes = key.as_bytes();
    if key.len() < 16
        || !bytes[0].is_ascii_alphabetic()
        || !bytes[1..6].iter().all(u8::is_ascii_digit)
        || !bytes[6..].iter().all(u8::is_ascii_alphanumeric)
    {
        return None;
    }
    let (organization, year, term) = (&key[..1], &key[1..5], &key[5..6]);
    Some(vec![
        ("KJKEY", key.clone()),
        ("ORG_SECT", organization.into()),
        ("YEAR", year.into()),
        ("TERM", term.into()),
        ("LEDG_YEAR", year.into()),
        ("LEDG_SESSN", term.into()),
        ("LSSN_CD", key[6..14].into()),
        ("SUBJT_NO", key[14..].into()),
    ])
}

/// The 강의계획서 page of a course (`/ilos/main/rg/regular_view_plan.acl`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Syllabus {
    pub professor: Option<String>,
    pub email: Option<String>,
    /// The attached plan's name and its `/ilos/co/plan_download.acl` address.
    pub file: Option<(String, String)>,
    /// The page's body, still to be sanitized before anything shows it.
    pub body_html: String,
    /// The page says there is no plan (`자료가 없습니다`).
    pub missing: bool,
}
pub fn syllabus(body: &str) -> Result<Syllabus, String> {
    let document = Html::parse_document(body);
    let root = document.root_element();
    let professor = first_text(root, "p.font_subtitle2.gray80").filter(|name| name.len() <= 200);
    let email = first_text(root, "p.font_caption2.gray50")
        .filter(|email| email.contains('@') && email.len() <= 200 && !email.contains(' '));
    let file = root
        .select(selector("a[href*=\"plan_download.acl\"]"))
        .find_map(|link| {
            let href: String = link
                .value()
                .attr("href")?
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            let url = url::Url::parse(ORIGIN).ok()?.join(&href).ok()?;
            let name = text(link);
            (url.origin().ascii_serialization() == ORIGIN
                && url.path() == "/ilos/co/plan_download.acl"
                && url.query().is_some()
                && !name.is_empty())
            .then(|| (name, url.to_string()))
        });
    let body_html = root
        .select(selector("body"))
        .next()
        .map(|body| body.inner_html())
        .unwrap_or_else(|| root.inner_html());
    let missing = file.is_none() && body.contains("자료가 없습니다");
    if professor.is_none() && file.is_none() && !missing && text(root).is_empty() {
        return Err(PAGE_ERROR.into());
    }
    Ok(Syllabus {
        professor,
        email,
        file,
        body_html,
        missing,
    })
}
