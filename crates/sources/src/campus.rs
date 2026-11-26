//! The exact routes of 생활 정보 (`Access::Campus`): the school homepage's
//! 학사 일정 page, which the server renders with one academic year in its
//! HTML, the 학생식당's weekly menu, which the page 생활 정보 › 식당식단표 asks
//! for with one JSON POST a week, and the host's robots.txt. The app sends them
//! only when the user presses 받기 or 식단 받기, or once a day while they turned
//! the menu's automatic 받기 on (PHASE4-PLAN §2.7, the routes the 2026-11-24
//! checks saw); the collector never enables this.
use url::Url;

/// The page without a query: the academic year the server picks.
pub const CALENDAR_URL: &str = "https://www.sogang.ac.kr/ko/academic-support/calendar";
const HOST: &str = "www.sogang.ac.kr";
const CALENDAR_PATH: &str = "/ko/academic-support/calendar";
/// Tabs are the page's academic years, newest first (`tab=0`). Six were
/// listed in 2026; a year is added each year.
pub const MAX_TAB: u8 = 30;
/// The 학생식당's menu: `POST` with a JSON body of one week (`menu_request`).
pub const MENU_URL: &str = "https://www.sogang.ac.kr/api/api/v1/mainKo/menuList";
const MENU_PATH: &str = "/api/api/v1/mainKo/menuList";
/// The page's one restaurant (우정원 BW관 1층), the `configId` it sends.
pub const MENU_CONFIG_ID: u8 = 1;

/// The page of the academic year at `tab`, or the server's pick.
pub fn calendar_url(tab: Option<u8>) -> Result<Url, String> {
    let mut url = Url::parse(CALENDAR_URL).map_err(|_| denied())?;
    if let Some(tab) = tab {
        if tab >= MAX_TAB {
            return Err(denied());
        }
        url.set_query(Some(&format!("tab={tab}")));
    }
    Ok(url)
}

fn denied() -> String {
    "허용된 학사 일정 주소가 아닙니다.".into()
}

fn menu_denied() -> String {
    "허용된 학생식당 식단 요청이 아닙니다.".into()
}

/// The exact HTTPS origin, with nothing but a path and a query.
fn school_origin(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some(HOST)
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

/// The menu's URL.
pub fn menu_url() -> Url {
    Url::parse(MENU_URL).expect("static menu URL")
}

/// The body the page sends for the days `first` to `last` (`YYYY.MM.DD`,
/// Monday and Friday of one week): `{"configId":1,"stDate":…,"enDate":…}`.
pub fn menu_request(first: &str, last: &str) -> Result<Vec<u8>, String> {
    let body = format!(r#"{{"configId":{MENU_CONFIG_ID},"stDate":"{first}","enDate":"{last}"}}"#)
        .into_bytes();
    validate_menu_body(&body)?;
    Ok(body)
}

/// A POST this access sends: the menu's route with no query, and a body in
/// exactly `menu_request`'s form, so the route carries nothing else.
pub fn validate_menu_request(url: &Url, body: &[u8]) -> Result<(), String> {
    if !school_origin(url) || url.path() != MENU_PATH || url.query().is_some() {
        return Err(menu_denied());
    }
    validate_menu_body(body)
}

fn validate_menu_body(body: &[u8]) -> Result<(), String> {
    let dates = std::str::from_utf8(body)
        .ok()
        .and_then(|text| text.strip_prefix(r#"{"configId":1,"stDate":""#))
        .and_then(|rest| {
            let (first, rest) = rest.split_at_checked(10)?;
            let rest = rest.strip_prefix(r#"","enDate":""#)?;
            let (last, rest) = rest.split_at_checked(10)?;
            (rest == r#""}"#).then_some((first, last))
        });
    match dates {
        Some((first, last)) if menu_day(first) && menu_day(last) && first <= last => Ok(()),
        _ => Err(menu_denied()),
    }
}

/// `YYYY.MM.DD` with a month 01–12 and a day 01–31; the order of two of them
/// is their text's.
fn menu_day(value: &str) -> bool {
    let bytes = value.as_bytes();
    let digits = |range: std::ops::Range<usize>| bytes[range].iter().all(u8::is_ascii_digit);
    if bytes.len() != 10 || bytes[4] != b'.' || bytes[7] != b'.' {
        return false;
    }
    if !digits(0..4) || !digits(5..7) || !digits(8..10) {
        return false;
    }
    let month = &value[5..7];
    let day = &value[8..10];
    ("01"..="12").contains(&month) && ("01"..="31").contains(&day)
}

pub fn validate_url(url: &Url) -> Result<(), String> {
    if !school_origin(url) {
        return Err(denied());
    }
    match (url.path(), url.query()) {
        ("/robots.txt" | CALENDAR_PATH, None) => Ok(()),
        (CALENDAR_PATH, Some(query)) => {
            let tab = query.strip_prefix("tab=").ok_or_else(denied)?;
            // One canonical decimal: no sign, padding or second parameter.
            let canonical = !tab.is_empty()
                && tab.bytes().all(|byte| byte.is_ascii_digit())
                && (tab == "0" || !tab.starts_with('0'));
            match tab.parse::<u8>() {
                Ok(value) if canonical && value < MAX_TAB => Ok(()),
                _ => Err(denied()),
            }
        }
        _ => Err(denied()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{validate, validate_post, Access};

    #[test]
    fn only_the_calendar_page_and_robots_are_campus_routes() {
        for value in [
            "https://www.sogang.ac.kr/robots.txt",
            "https://www.sogang.ac.kr/ko/academic-support/calendar",
            "https://www.sogang.ac.kr:443/ko/academic-support/calendar?tab=1",
            "https://www.sogang.ac.kr/ko/academic-support/calendar?tab=0",
            "https://www.sogang.ac.kr/ko/academic-support/calendar?tab=29",
        ] {
            let url = Url::parse(value).unwrap();
            assert!(validate_url(&url).is_ok(), "{value}");
            assert!(validate(&url, Access::Campus).is_ok(), "{value}");
        }
        for value in [
            "http://www.sogang.ac.kr/ko/academic-support/calendar",
            "https://www.sogang.ac.kr:8443/ko/academic-support/calendar",
            "https://sogang.ac.kr/ko/academic-support/calendar",
            "https://new-cms.sogang.ac.kr/ko/academic-support/calendar",
            "https://user@www.sogang.ac.kr/ko/academic-support/calendar",
            "https://www.sogang.ac.kr/ko/academic-support/calendar#top",
            "https://www.sogang.ac.kr/ko/academic-support/calendar/",
            "https://www.sogang.ac.kr/ko/academic-support/calendar/extra",
            "https://www.sogang.ac.kr/en/academic-support/calendar",
            "https://www.sogang.ac.kr/ko/academic-support/calend%61r",
            "https://www.sogang.ac.kr/ko/academic-support/calendar?",
            "https://www.sogang.ac.kr/ko/academic-support/calendar?tab=",
            "https://www.sogang.ac.kr/ko/academic-support/calendar?tab=30",
            "https://www.sogang.ac.kr/ko/academic-support/calendar?tab=01",
            "https://www.sogang.ac.kr/ko/academic-support/calendar?tab=-1",
            "https://www.sogang.ac.kr/ko/academic-support/calendar?tab=%31",
            "https://www.sogang.ac.kr/ko/academic-support/calendar?tab=1&tab=2",
            "https://www.sogang.ac.kr/ko/academic-support/calendar?tab=1&x=1",
            "https://www.sogang.ac.kr/ko/academic-support/calendar?year=2026",
            "https://www.sogang.ac.kr/robots.txt?x=1",
            // The rest of the homepage, the restaurant menu and the main
            // boards' API stay outside this access.
            "https://www.sogang.ac.kr/",
            "https://www.sogang.ac.kr/ko/home",
            "https://www.sogang.ac.kr/ko/menu-life-info",
            // The menu is a POST: never a GET, and only with its body.
            "https://www.sogang.ac.kr/api/api/v1/mainKo/menuList",
            "https://www.sogang.ac.kr/_nuxt/index.e8a0dec7.js",
            "https://www.sogang.ac.kr/api/api/v1/mainKo/BbsData/boardList?pageNum=1&pageSize=50&bbsConfigFk=1",
            "https://www.sogang.ac.kr/dataview/board/2/d843c754-711a-4de1-8b84-86371fb562de.jpg",
            "https://outlook.office365.com/owa/calendar/a/b/calendar.ics",
        ] {
            let url = Url::parse(value).unwrap();
            assert!(validate_url(&url).is_err(), "{value}");
            assert!(validate(&url, Access::Campus).is_err(), "{value}");
        }
    }

    #[test]
    fn campus_routes_do_not_widen_automatic_or_embedded_access() {
        for tab in [None, Some(0), Some(5)] {
            let url = calendar_url(tab).unwrap();
            assert!(validate(&url, Access::Source).is_err(), "{url}");
            assert!(validate(&url, Access::EmbeddedImage).is_err(), "{url}");
        }
    }

    #[test]
    fn the_menu_is_one_exact_post_of_one_week() {
        let url = menu_url();
        let body = menu_request("2031.03.03", "2031.03.07").unwrap();
        assert_eq!(
            body,
            br#"{"configId":1,"stDate":"2031.03.03","enDate":"2031.03.07"}"#
        );
        assert!(validate_menu_request(&url, &body).is_ok());
        assert!(validate_post(&url, &body, Access::Campus).is_ok());
        // Only this access posts, and never to another route or with another body.
        for access in [Access::Source, Access::EmbeddedImage] {
            assert!(validate_post(&url, &body, access).is_err(), "{access:?}");
        }
        for value in [
            "http://www.sogang.ac.kr/api/api/v1/mainKo/menuList",
            "https://sogang.ac.kr/api/api/v1/mainKo/menuList",
            "https://www.sogang.ac.kr:8443/api/api/v1/mainKo/menuList",
            "https://user@www.sogang.ac.kr/api/api/v1/mainKo/menuList",
            "https://www.sogang.ac.kr/api/api/v1/mainKo/menuList?configId=1",
            "https://www.sogang.ac.kr/api/api/v1/mainKo/menuList#x",
            "https://www.sogang.ac.kr/api/api/v1/mainKo/menuList/",
            "https://www.sogang.ac.kr/api/api/v1/mainKo/BbsData/boardList",
            "https://www.sogang.ac.kr/api/api/v1/mainKo/cradle/update",
            "https://www.sogang.ac.kr/ko/academic-support/calendar",
            "https://www.sogang.ac.kr/robots.txt",
        ] {
            let other = Url::parse(value).unwrap();
            assert!(validate_menu_request(&other, &body).is_err(), "{value}");
            assert!(
                validate_post(&other, &body, Access::Campus).is_err(),
                "{value}"
            );
        }
        for other in [
            &b""[..],
            br#"{"configId":2,"stDate":"2031.03.03","enDate":"2031.03.07"}"#,
            br#"{"configId":1,"stDate":"2031.03.07","enDate":"2031.03.03"}"#,
            br#"{"configId":1,"stDate":"2031-03-03","enDate":"2031-03-07"}"#,
            br#"{"configId":1,"stDate":"2031.13.03","enDate":"2031.13.07"}"#,
            br#"{"configId":1,"stDate":"2031.03.00","enDate":"2031.03.07"}"#,
            br#"{"configId":1,"stDate":"2031.03.03","enDate":"2031.03.07","x":1}"#,
            br#"{"configId":1, "stDate":"2031.03.03","enDate":"2031.03.07"}"#,
            br#"{"stDate":"2031.03.03","enDate":"2031.03.07","configId":1}"#,
            br#"{"configId":1,"stDate":"2031.03.03","enDate":"2031.03.07"} "#,
        ] {
            assert!(
                validate_menu_request(&url, other).is_err(),
                "{}",
                String::from_utf8_lossy(other)
            );
        }
        assert!(menu_request("2031.3.3", "2031.03.07").is_err());
        assert!(menu_request("2031.03.03\",\"x", "2031.03.07").is_err());
    }

    #[test]
    fn page_urls_are_built_from_a_bounded_tab() {
        assert_eq!(calendar_url(None).unwrap().as_str(), CALENDAR_URL);
        assert_eq!(
            calendar_url(Some(2)).unwrap().as_str(),
            "https://www.sogang.ac.kr/ko/academic-support/calendar?tab=2"
        );
        assert!(calendar_url(Some(MAX_TAB)).is_err());
        for tab in [None, Some(0), Some(MAX_TAB - 1)] {
            assert!(validate_url(&calendar_url(tab).unwrap()).is_ok());
        }
    }
}
