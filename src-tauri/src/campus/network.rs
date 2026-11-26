//! The one 받기 of an academic year: robots.txt, then the page of the year's
//! tab (`Access::Campus`, `crates/sources/src/campus.rs`), with no request
//! before the person presses 받기 and none after the year is found. And the
//! 학생식당's 식단 받기: robots.txt, then one POST for each week.
use super::cafeteria::{self, MENU_LIMIT};
use super::calendar::{self, Page};
use crate::archive::{
    network::{Access, Fetch, FetchError, TOO_LARGE},
    sync::{robots::Robots, Transport},
};
use chrono::NaiveDate;
use rhythm_sources::campus::{calendar_url, menu_url, MAX_TAB};
use std::{
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

/// The page's size limit. The page was 976,986 bytes on 2026-11-24, 93% of
/// the 1 MiB other school pages get, and nearly all of it is inline CSS and
/// the site menu (the events are about 30 KB), so the next site update could
/// push it over and make 받기 fail with nothing to do about it. 4 MiB leaves
/// four times the observed size, stays far below the transport's 20 MiB
/// ceiling, and the page is read once per press, off the store lock.
pub(crate) const PAGE_LIMIT: usize = 4 * 1024 * 1024;
/// What robots.txt is read with (`Robots::load`).
#[cfg(test)]
pub(crate) const ROBOTS_LIMIT: usize = 64 * 1024;

/// Why a 받기 ended without the year, and the years the page offered when it
/// was read that far.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Failure {
    pub message: String,
    pub offered: Option<Vec<i32>>,
}

impl From<FetchError> for Failure {
    fn from(error: FetchError) -> Self {
        Self {
            message: if error.message == TOO_LARGE {
                "학사 일정 페이지가 받을 수 있는 크기(4MB)를 넘었습니다.".into()
            } else {
                error.message
            },
            offered: None,
        }
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self {
            message,
            offered: None,
        }
    }
}

/// Reads `year`'s page: the tab remembered for it (or the server's pick when
/// none is), then, when the page shows another year but offers this one, that
/// tab once more. At most three requests: robots.txt and two pages.
pub(crate) async fn read_year<T: Transport>(
    transport: &T,
    year: i32,
    tab: Option<u8>,
    cancel: &AtomicBool,
) -> Result<Page, Failure> {
    let mut session = Session::new(transport, cancel).await?;
    let page = calendar::parse(&session.page(tab, cancel).await?)?;
    if page.year == year {
        return Ok(page);
    }
    let offered = page
        .offered
        .iter()
        .position(|offered| *offered == year)
        .and_then(|index| u8::try_from(index).ok())
        .filter(|index| *index < MAX_TAB && Some(*index) != tab);
    let Some(index) = offered else {
        return Err(Failure {
            message: format!("학교 홈페이지에 {year}학년도 학사 일정이 없습니다."),
            offered: Some(page.offered),
        });
    };
    let second = calendar::parse(&session.page(Some(index), cancel).await?)?;
    if second.year == year {
        Ok(second)
    } else {
        Err(Failure {
            message: "학교 홈페이지의 학년도 목록을 확인하지 못했습니다. 잠시 뒤 다시 받아 주세요."
                .into(),
            offered: Some(second.offered),
        })
    }
}

/// Reads the 학생식당's menu of each week (by its Monday): robots.txt, then
/// one request a week, so a 받기 of this week and the next makes three.
pub(crate) async fn read_menu<T: Transport>(
    transport: &T,
    mondays: &[NaiveDate],
    cancel: &AtomicBool,
) -> Result<Vec<cafeteria::Week>, String> {
    let mut session = Session::new(transport, cancel).await?;
    let mut weeks = Vec::with_capacity(mondays.len());
    for monday in mondays {
        let bytes = session.menu(*monday, cancel).await.map_err(|error| {
            if error.message == TOO_LARGE {
                cafeteria::TOO_LARGE.to_string()
            } else {
                error.message
            }
        })?;
        weeks.push(cafeteria::parse(&bytes, *monday)?);
    }
    Ok(weeks)
}

struct Session<'a, T> {
    transport: &'a T,
    policy: Robots,
    last: Instant,
}

impl<'a, T: Transport> Session<'a, T> {
    async fn new(transport: &'a T, cancel: &AtomicBool) -> Result<Self, FetchError> {
        let url = calendar_url(None)?;
        let policy = Robots::load(transport, &url, cancel, Access::Campus).await?;
        Ok(Self {
            transport,
            policy,
            last: Instant::now(),
        })
    }

    /// Waits out the robots delay since the last request.
    async fn pace(&mut self, cancel: &AtomicBool) -> Result<(), FetchError> {
        // The transport paces each server too; this honors a robots delay.
        let delay = Duration::from_secs_f64(self.policy.delay).saturating_sub(self.last.elapsed());
        tokio::select! {
            _ = tokio::time::sleep(delay) => {},
            // A 식단 받기 cancelled here answers with its own message at the
            // commit boundary (`commands::read_cafeteria`).
            _ = super::cancelled(cancel) => return Err(super::CANCELLED.into()),
        }
        self.last = Instant::now();
        Ok(())
    }

    async fn menu(
        &mut self,
        monday: NaiveDate,
        cancel: &AtomicBool,
    ) -> Result<Vec<u8>, FetchError> {
        let url = menu_url();
        if !self.policy.permits(&url) {
            return Err("학교의 수집 정책에서 학생식당 식단을 허용하지 않습니다.".into());
        }
        let body = cafeteria::request(monday)?;
        self.pace(cancel).await?;
        match self
            .transport
            .post(&url, &body, MENU_LIMIT, cancel, Access::Campus)
            .await?
        {
            Fetch::Body { bytes, mime, .. } => {
                if bytes.len() > MENU_LIMIT {
                    return Err(TOO_LARGE.into());
                }
                if !matches!(mime.as_deref(), None | Some("application/json")) {
                    return Err(
                        "학교 홈페이지가 학생식당 식단 대신 다른 형식의 자료를 보냈습니다.".into(),
                    );
                }
                Ok(bytes)
            }
            Fetch::Redirect(_) => {
                Err("학교 홈페이지가 학생식당 식단 대신 다른 주소로 안내했습니다.".into())
            }
            Fetch::NotModified => Err("학생식당 식단 응답을 확인하지 못했습니다.".into()),
        }
    }

    async fn page(&mut self, tab: Option<u8>, cancel: &AtomicBool) -> Result<String, FetchError> {
        let url = calendar_url(tab)?;
        if !self.policy.permits(&url) {
            return Err("학교의 수집 정책에서 학사 일정 페이지를 허용하지 않습니다.".into());
        }
        self.pace(cancel).await?;
        match self
            .transport
            .fetch(&url, None, PAGE_LIMIT, cancel, Access::Campus)
            .await?
        {
            Fetch::Body { bytes, mime, .. } => {
                if bytes.len() > PAGE_LIMIT {
                    return Err(TOO_LARGE.into());
                }
                if !matches!(
                    mime.as_deref(),
                    None | Some("text/html" | "application/xhtml+xml")
                ) {
                    return Err(
                        "학교 홈페이지가 학사 일정 대신 다른 형식의 자료를 보냈습니다.".into(),
                    );
                }
                String::from_utf8(bytes)
                    .map_err(|_| "학사 일정 페이지의 글자를 읽지 못했습니다.".into())
            }
            // Never followed: the page answered directly when it was checked.
            Fetch::Redirect(_) => {
                Err("학교 홈페이지가 학사 일정 대신 다른 주소로 안내했습니다.".into())
            }
            Fetch::NotModified => Err("학사 일정 페이지의 응답을 확인하지 못했습니다.".into()),
        }
    }
}
