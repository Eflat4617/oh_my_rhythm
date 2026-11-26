//! Reads the school homepage's 학사 일정 page (`/ko/academic-support/calendar`,
//! Nuxt server rendering; its shape as seen on 2026-11-24 is kept in
//! `fixtures/academic-calendar.html`).
//! The page draws one academic year twice, for wide and narrow screens; only
//! the wide table (`div.hidden.md:block`) is read. A row's date cell is read
//! only in the page's regular forms, `M. D(요)`, `M. D(요)~D(요)` and
//! `M. D(요)~M. D(요)` (the period after the month may be missing), and only
//! when the written weekday is that date's: anything else is skipped and
//! counted, never guessed. The page gives no year: March to December are the
//! academic year's, January and February the next year's.
use crate::archive::selector;
use chrono::{Datelike, NaiveDate, Weekday};
use scraper::{ElementRef, Html, Node};

/// Longest event name kept; a longer cell is skipped.
pub(crate) const MAX_TITLE_CHARS: usize = 200;
/// Rows one page may hold (about 50 a year were seen).
const MAX_ROWS: usize = 1000;
/// Longest event, in days after its first.
const MAX_SPAN_DAYS: i64 = 366;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Event {
    pub start: NaiveDate,
    pub end: NaiveDate,
    pub title: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Page {
    /// The academic year the page shows (`NNNN학년도 학사 일정`).
    pub year: i32,
    /// The academic years its tabs offer, in tab order (newest first).
    pub offered: Vec<i32>,
    /// The rows read, in page order.
    pub events: Vec<Event>,
    /// Rows left out.
    pub skipped: u32,
}

pub(crate) fn parse(html: &str) -> Result<Page, String> {
    let document = Html::parse_document(html);
    let year = document
        .select(selector("div"))
        .filter(|element| is_leaf(*element))
        .find_map(|element| {
            text(element)
                .strip_suffix("학년도 학사 일정")
                .and_then(academic_year)
        })
        .ok_or("학사 일정 페이지에서 학년도를 찾지 못했습니다.")?;
    let mut offered = Vec::new();
    for tab in document.select(selector(r"div.justify-around.hidden.md\:flex > div > div")) {
        if let Some(year) = text(tab).strip_suffix("학년도").and_then(academic_year) {
            if !offered.contains(&year) {
                offered.push(year);
            }
        }
    }
    let rows = table_rows(&document).ok_or("학사 일정 표를 찾지 못했습니다.")?;
    if rows.len() > MAX_ROWS {
        return Err("학사 일정 표의 줄이 너무 많습니다.".into());
    }
    let mut events = Vec::new();
    let mut skipped = 0;
    for row in rows {
        let cells: Vec<_> = element_children(row).collect();
        let event =
            match cells.as_slice() {
                [date, name, ..] => days(&text(*date), year).and_then(|(start, end)| {
                    let title = text(*name);
                    (!title.is_empty() && title.chars().count() <= MAX_TITLE_CHARS)
                        .then_some(Event { start, end, title })
                }),
                _ => None,
            };
        match event {
            Some(event) => events.push(event),
            None => skipped += 1,
        }
    }
    Ok(Page {
        year,
        offered,
        events,
        skipped,
    })
}

/// The wide table's rows: in the first `div.hidden.md:block` that holds month
/// groups (`div.flex.w-full` whose header names a month), each group's
/// `div.w-full.h-full` children. `None` when no such table is found.
fn table_rows(document: &Html) -> Option<Vec<ElementRef<'_>>> {
    document
        .select(selector(r"div.hidden.md\:block"))
        .find_map(|block| {
            let groups: Vec<_> = element_children(block)
                .filter(|group| has_classes(*group, &["flex", "w-full"]))
                .filter(|group| {
                    element_children(*group).next().is_some_and(|header| {
                        header
                            .descendants()
                            .filter_map(ElementRef::wrap)
                            .any(|label| is_leaf(label) && month_label(&text(label)))
                    })
                })
                .collect();
            (!groups.is_empty()).then(|| {
                groups
                    .into_iter()
                    .flat_map(|group| {
                        element_children(group)
                            .filter(|list| has_classes(*list, &["w-full", "h-full"]))
                            .flat_map(element_children)
                    })
                    .collect()
            })
        })
}

/// `3월` or `2032년 1월`.
fn month_label(value: &str) -> bool {
    let month = match value.split_once("년 ") {
        Some((year, month)) => {
            if year.len() != 4 || !year.bytes().all(|byte| byte.is_ascii_digit()) {
                return false;
            }
            month
        }
        None => value,
    };
    month
        .strip_suffix('월')
        .and_then(|month| month.parse::<u32>().ok())
        .is_some_and(|month| (1..=12).contains(&month))
}

fn academic_year(value: &str) -> Option<i32> {
    (value.len() == 4 && value.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| value.parse().ok())
        .flatten()
        .filter(|year| (2000..=2100).contains(year))
}

fn element_children(element: ElementRef<'_>) -> impl Iterator<Item = ElementRef<'_>> {
    element.children().filter_map(ElementRef::wrap)
}

fn has_classes(element: ElementRef<'_>, names: &[&str]) -> bool {
    names
        .iter()
        .all(|name| element.value().classes().any(|class| class == *name))
}

/// An element with text only (no child element).
fn is_leaf(element: ElementRef<'_>) -> bool {
    element.children().all(|child| !child.value().is_element())
}

/// The element's text with its whitespace collapsed, a space between blocks
/// and nothing from scripts or styles: the page is data, never markup.
fn text(element: ElementRef<'_>) -> String {
    let mut out = String::new();
    for node in element.descendants() {
        match node.value() {
            Node::Text(value) => {
                let hidden = node.ancestors().any(|ancestor| {
                    matches!(ancestor.value(), Node::Element(parent) if matches!(parent.name(), "script" | "style" | "template"))
                });
                if !hidden {
                    out.push_str(value);
                }
            }
            Node::Element(value) if matches!(value.name(), "p" | "br" | "div" | "li") => {
                out.push(' ');
            }
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The first and last day of a date cell of `year`'s page.
fn days(cell: &str, year: i32) -> Option<(NaiveDate, NaiveDate)> {
    let mut cursor = Cursor(cell.trim());
    let (month, day, weekday) = cursor.month_day()?;
    let start = date(year, month, day, weekday, 0)?;
    cursor.spaces();
    if cursor.done() {
        return Some((start, start));
    }
    if !cursor.tilde() {
        return None;
    }
    cursor.spaces();
    let first = cursor.number()?;
    // `~M. D(요)` names its month; `~D(요)` keeps the start's.
    let named = if cursor.eat('.') {
        cursor.spaces();
        Some((first, cursor.number()?))
    } else if cursor.spaces() && cursor.peek().is_some_and(|c| c.is_ascii_digit()) {
        Some((first, cursor.number()?))
    } else {
        None
    };
    let end_weekday = cursor.weekday()?;
    cursor.spaces();
    if !cursor.done() {
        return None;
    }
    // The end follows the start: a named month before the start's is the next
    // year's, and a bare day before the start's is the next month's. The
    // written weekday confirms the reading.
    let end = match named {
        Some((end_month, end_day)) => (0..=1).find_map(|later| {
            date(year, end_month, end_day, end_weekday, later).filter(|end| *end >= start)
        }),
        None => {
            let (end_year, end_month) = if first >= start.day() {
                (start.year(), start.month())
            } else if start.month() == 12 {
                (start.year() + 1, 1)
            } else {
                (start.year(), start.month() + 1)
            };
            NaiveDate::from_ymd_opt(end_year, end_month, first)
                .filter(|end| end.weekday() == end_weekday && *end >= start)
        }
    }?;
    ((end - start).num_days() <= MAX_SPAN_DAYS).then_some((start, end))
}

/// The date of `month`/`day` on `year`'s page (January and February are the
/// next calendar year's), moved `later` years on, when `weekday` is its day.
fn date(year: i32, month: u32, day: u32, weekday: Weekday, later: i32) -> Option<NaiveDate> {
    let calendar_year = if month <= 2 { year + 1 } else { year } + later;
    let date = NaiveDate::from_ymd_opt(calendar_year, month, day)?;
    (date.weekday() == weekday).then_some(date)
}

struct Cursor<'a>(&'a str);

impl Cursor<'_> {
    fn peek(&self) -> Option<char> {
        self.0.chars().next()
    }
    fn done(&self) -> bool {
        self.0.is_empty()
    }
    fn eat(&mut self, expected: char) -> bool {
        match self.0.strip_prefix(expected) {
            Some(rest) => {
                self.0 = rest;
                true
            }
            None => false,
        }
    }
    /// Skips whitespace; whether there was any.
    fn spaces(&mut self) -> bool {
        let rest = self.0.trim_start();
        let skipped = rest.len() != self.0.len();
        self.0 = rest;
        skipped
    }
    fn tilde(&mut self) -> bool {
        self.eat('~') || self.eat('～') || self.eat('∼')
    }
    /// One or two ASCII digits.
    fn number(&mut self) -> Option<u32> {
        let digits = self.0.bytes().take_while(u8::is_ascii_digit).count();
        if !(1..=2).contains(&digits) {
            return None;
        }
        let value = self.0[..digits].parse().ok()?;
        self.0 = &self.0[digits..];
        Some(value)
    }
    /// `(월)` … `(일)`.
    fn weekday(&mut self) -> Option<Weekday> {
        let rest = self.0.strip_prefix('(')?;
        let mut chars = rest.chars();
        let weekday = match chars.next()? {
            '월' => Weekday::Mon,
            '화' => Weekday::Tue,
            '수' => Weekday::Wed,
            '목' => Weekday::Thu,
            '금' => Weekday::Fri,
            '토' => Weekday::Sat,
            '일' => Weekday::Sun,
            _ => return None,
        };
        self.0 = chars.as_str().strip_prefix(')')?;
        Some(weekday)
    }
    /// `M. D(요)`, or `M D(요)` without the period.
    fn month_day(&mut self) -> Option<(u32, u32, Weekday)> {
        let month = self.number()?;
        if self.eat('.') {
            self.spaces();
        } else if !self.spaces() {
            return None;
        }
        let day = self.number()?;
        let weekday = self.weekday()?;
        Some((month, day, weekday))
    }
}

#[cfg(test)]
#[path = "calendar_tests.rs"]
mod tests;
