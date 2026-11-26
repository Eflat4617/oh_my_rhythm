//! Reads the 학생식당's weekly menu, the JSON the school homepage's
//! 생활 정보 › 식당식단표 asks for with one POST a week (its shape as seen on
//! 2026-11-24 is kept in `fixtures/cafeteria-week.json`). A week answers one entry
//! per weekday; a day the school posted no menu for (a week not posted yet, a
//! holiday) has `menuInfo: null`, and a corner with no dish that day has the
//! one-character menu `*`. Dishes are kept as plain text lines, never markup;
//! a corner's name or dishes too long to be the school's are skipped and
//! counted, never shortened. The answer has no price, allergy or meal field,
//! so nothing of the kind is stored.
use chrono::{Datelike, Days, NaiveDate};
use scraper::{ElementRef, Html};
use serde::Deserialize;
use std::collections::HashSet;

pub(crate) const CANCELLED: &str = "학생식당 식단 받기를 취소했습니다.";
/// A week's answer was 4,507 bytes on 2026-11-24; this leaves fifty times that.
pub(crate) const MENU_LIMIT: usize = 256 * 1024;
pub(crate) const TOO_LARGE: &str = "학생식당 식단 응답이 받을 수 있는 크기(256KB)를 넘었습니다.";
const FORMAT: &str = "학교 홈페이지의 학생식당 식단 형식을 알아보지 못했습니다.";
/// Entries a week may hold: its days.
const MAX_DAYS: usize = 7;
/// Corners a day may hold (five were seen).
const MAX_CORNERS: usize = 30;
pub(crate) const MAX_CORNER_CHARS: usize = 40;
pub(crate) const MAX_MENU_CHARS: usize = 1000;
/// Longer, the week's origin note is left out.
const MAX_ORIGIN_CHARS: usize = 4000;

/// A week read: its dishes by day in the school's order, and its origin note.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Week {
    pub monday: NaiveDate,
    pub items: Vec<Item>,
    /// Plain text lines; empty when none came or it was too long.
    pub origin: String,
    /// Corners left out: a name or dishes too long.
    pub skipped: u32,
}

/// One corner's dishes on a day.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Item {
    pub day: NaiveDate,
    /// The corner's name on one line; may be empty.
    pub corner: String,
    /// The dishes, one per line as the school wrote them.
    pub menu: String,
}

#[derive(Deserialize)]
struct Reply {
    #[serde(rename = "statusCode")]
    status_code: Option<serde_json::Value>,
    data: Option<Data>,
}

#[derive(Deserialize)]
struct Data {
    origin: Option<String>,
    #[serde(rename = "menuList")]
    menu_list: Option<Vec<Entry>>,
}

#[derive(Deserialize)]
struct Entry {
    #[serde(rename = "menuDate")]
    menu_date: String,
    #[serde(rename = "menuInfo")]
    menu_info: Option<Vec<Corner>>,
}

#[derive(Deserialize)]
struct Corner {
    category: Option<String>,
    menu: Option<String>,
}

/// The Monday of the week a day falls in.
pub(crate) fn monday_of(day: NaiveDate) -> NaiveDate {
    day - Days::new(u64::from(day.weekday().num_days_from_monday()))
}

/// The weeks one 받기 reads: the week `today` falls in and the next one,
/// which the school posts before it starts.
pub(crate) fn weeks(today: NaiveDate) -> [NaiveDate; 2] {
    let monday = monday_of(today);
    [monday, monday + Days::new(7)]
}

/// The request of a week: Monday to Friday, as the page sends it.
pub(crate) fn request(monday: NaiveDate) -> Result<Vec<u8>, String> {
    let day = |date: NaiveDate| date.format("%Y.%m.%d").to_string();
    rhythm_sources::campus::menu_request(&day(monday), &day(monday + Days::new(4)))
}

pub(crate) fn parse(bytes: &[u8], monday: NaiveDate) -> Result<Week, String> {
    let reply: Reply = serde_json::from_slice(bytes).map_err(|_| FORMAT)?;
    match reply.status_code {
        Some(serde_json::Value::Number(code)) if code.as_i64() == Some(200) => {}
        Some(serde_json::Value::Number(code)) => {
            return Err(format!(
                "학교 홈페이지가 학생식당 식단을 주지 않았습니다. (코드 {code})"
            ))
        }
        _ => return Err(FORMAT.into()),
    }
    let data = reply.data.ok_or(FORMAT)?;
    let entries = data.menu_list.ok_or(FORMAT)?;
    if entries.len() > MAX_DAYS {
        return Err(FORMAT.into());
    }
    let last = monday + Days::new(6);
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    let mut skipped = 0;
    for entry in entries {
        let day = NaiveDate::parse_from_str(&entry.menu_date, "%Y.%m.%d")
            .ok()
            .filter(|day| day.format("%Y.%m.%d").to_string() == entry.menu_date)
            .ok_or(FORMAT)?;
        if day < monday || day > last {
            return Err("학교 홈페이지가 다른 주의 학생식당 식단을 보냈습니다.".into());
        }
        if !seen.insert(day) {
            return Err(FORMAT.into());
        }
        let Some(corners) = entry.menu_info else {
            continue;
        };
        if corners.len() > MAX_CORNERS {
            return Err(FORMAT.into());
        }
        for corner in corners {
            let menu = text_lines(corner.menu.as_deref().unwrap_or(""));
            // The school's mark for a corner with no dish that day.
            if menu.is_empty() || menu == "*" {
                continue;
            }
            let name = text_lines(corner.category.as_deref().unwrap_or("")).replace('\n', " ");
            if name.chars().count() > MAX_CORNER_CHARS || menu.chars().count() > MAX_MENU_CHARS {
                skipped += 1;
                continue;
            }
            items.push(Item {
                day,
                corner: name,
                menu,
            });
        }
    }
    // By day, each day's corners in the school's order.
    items.sort_by_key(|item| item.day);
    let origin = text_lines(data.origin.as_deref().unwrap_or(""));
    Ok(Week {
        monday,
        items,
        origin: if origin.chars().count() > MAX_ORIGIN_CHARS {
            String::new()
        } else {
            origin
        },
        skipped,
    })
}

/// An HTML fragment's text as trimmed lines: a line break, `<br>` or a block
/// ends a line, runs of spaces become one, control characters and empty
/// lines go, and scripts and styles are never read.
pub(crate) fn text_lines(html: &str) -> String {
    let fragment = Html::parse_fragment(html);
    let mut text = String::new();
    collect(fragment.root_element(), &mut text);
    text.lines()
        .map(|line| {
            line.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .filter(|character| !character.is_control())
                .collect::<String>()
        })
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn collect(element: ElementRef<'_>, text: &mut String) {
    for child in element.children() {
        if let Some(value) = child.value().as_text() {
            text.push_str(&value.replace('\r', "\n"));
        } else if let Some(child) = ElementRef::wrap(child) {
            match child.value().name() {
                "script" | "style" | "template" => {}
                "br" => text.push('\n'),
                "p" | "div" | "li" | "tr" | "ul" | "ol" | "table" | "h1" | "h2" | "h3" | "h4"
                | "h5" | "h6" => {
                    text.push('\n');
                    collect(child, text);
                    text.push('\n');
                }
                _ => collect(child, text),
            }
        }
    }
}

#[cfg(test)]
#[path = "cafeteria_tests.rs"]
mod tests;
