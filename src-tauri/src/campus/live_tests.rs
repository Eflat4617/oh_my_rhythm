//! Opt-in live check of 학생식당 식단 받기 (B23, DECISIONS U26). Ignored, and
//! it also needs RHYTHM_LIVE_CAMPUS=1, so no ordinary or ignored-test sweep
//! contacts the school by accident:
//!
//! RHYTHM_LIVE_CAMPUS=1 cargo test --locked -p rhythm \
//!     campus::live_tests -- --ignored --nocapture
//!
//! It runs the app's own path on a throwaway profile: the app's transport
//! (`archive::client()`, `Access::Campus`: robots.txt, pinned public DNS, the
//! exact-host chain completion, redirects refused), `fetch_cafeteria` for
//! today's week and the next, the parser and the store. Every request passes
//! through a wrapper that counts it (at most three: robots.txt and two
//! weeks), starts it at least 2.5 s after the previous one and prints its
//! method, path, outcome and size. Only structure is printed: the weeks read,
//! each day's number of corners and of dish lines and the longest line's
//! length, never the dishes or the corners' names.
use super::commands::{cafeteria_menu, fetch_cafeteria};
use crate::archive::network::{Access, Client, Fetch, FetchError};
use crate::archive::sync::Transport;
use crate::extensions::{Registry, CAMPUS};
use crate::operation_gate::AdmissionGate;
use crate::storage::{campus::CampusSettings, temp_store};
use chrono::{Days, NaiveDate};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use url::Url;

const BUDGET: usize = 3;
const GAP: Duration = Duration::from_millis(2500);

struct Counted {
    client: Client,
    sent: AtomicUsize,
    last: tokio::sync::Mutex<Option<Instant>>,
}

impl Counted {
    async fn admit(&self, verb: &str, url: &Url) -> Result<usize, FetchError> {
        let n = self.sent.fetch_add(1, Ordering::SeqCst) + 1;
        if n > BUDGET {
            println!(
                "{n}. {verb} {} -> not sent: budget of {BUDGET} reached",
                url.path()
            );
            return Err("live check: request budget reached".into());
        }
        let mut last = self.last.lock().await;
        if let Some(previous) = *last {
            tokio::time::sleep(GAP.saturating_sub(previous.elapsed())).await;
        }
        *last = Some(Instant::now());
        Ok(n)
    }
    fn report(n: usize, verb: &str, url: &Url, outcome: &Result<Fetch, FetchError>) {
        let what = match outcome {
            Ok(Fetch::Body { bytes, mime, .. }) => {
                format!(
                    "body {} B, {}",
                    bytes.len(),
                    mime.as_deref().unwrap_or("no type")
                )
            }
            Ok(Fetch::Redirect(_)) => "redirect (refused)".into(),
            Ok(Fetch::NotModified) => "not modified".into(),
            Err(error) => format!("error {:?}: {}", error.status, error.message),
        };
        println!("{n}. {verb} {} -> {what}", url.path());
    }
}

impl Transport for Counted {
    async fn fetch(
        &self,
        url: &Url,
        validators: Option<(Option<String>, Option<String>)>,
        limit: usize,
        cancel: &AtomicBool,
        access: Access,
    ) -> Result<Fetch, FetchError> {
        let n = self.admit("GET", url).await?;
        let outcome = self
            .client
            .get(url, validators, limit, cancel, access)
            .await;
        Self::report(n, "GET", url, &outcome);
        outcome
    }
    async fn post(
        &self,
        url: &Url,
        body: &[u8],
        limit: usize,
        cancel: &AtomicBool,
        access: Access,
    ) -> Result<Fetch, FetchError> {
        let n = self.admit("POST", url).await?;
        let outcome = self.client.post(url, body, limit, cancel, access).await;
        Self::report(n, "POST", url, &outcome);
        outcome
    }
}

#[tokio::test]
#[ignore = "live 학생식당 check; needs approval and RHYTHM_LIVE_CAMPUS=1"]
async fn live_cafeteria_weeks_structure() {
    if std::env::var("RHYTHM_LIVE_CAMPUS").as_deref() != Ok("1") {
        println!("skipped: set RHYTHM_LIVE_CAMPUS=1 to contact www.sogang.ac.kr");
        return;
    }
    let (directory, store) = temp_store();
    store.set_enabled(CAMPUS, true).unwrap();
    store
        .campus_save_settings(&CampusSettings {
            academic_calendar: false,
            dorm_menu: false,
            cafeteria_menu: true,
            cafeteria_daily: false,
        })
        .unwrap();
    println!("profile: {} (temporary)", directory.path().display());
    let shared = Arc::new(Mutex::new(store));
    let registry = Registry::new(
        crate::archive::sync::Controller::new(),
        crate::studium::controller::Controller::new(),
        Default::default(),
    );
    let gate = AdmissionGate::default();
    let transport = Counted {
        client: crate::archive::client().unwrap(),
        sent: AtomicUsize::new(0),
        last: tokio::sync::Mutex::new(None),
    };
    let today = chrono::Local::now().date_naive();
    println!("today: {today}");
    let outcome = fetch_cafeteria(&shared, &gate, registry.campus(), &transport, today).await;
    let sent = transport.sent.load(Ordering::SeqCst);
    println!("requests: {sent}");
    assert!(sent <= BUDGET);
    let status = match outcome {
        Ok(status) => status,
        Err(message) => panic!("식단 받기 failed: {message}"),
    };
    let store = shared.lock().unwrap();
    for week in status.cafeteria.weeks.iter().rev() {
        println!(
            "week {}: {} days with dishes, {} corners in all",
            week.monday, week.days, week.items
        );
        let monday = NaiveDate::parse_from_str(&week.monday, "%Y-%m-%d").unwrap();
        let sunday = (monday + Days::new(6)).to_string();
        let menu = cafeteria_menu(&store, &week.monday, &sunday).unwrap();
        let origin = &menu.weeks[0].origin;
        println!(
            "  origin note: {} lines, {} chars, markup {}",
            origin.lines().count(),
            origin.chars().count(),
            origin.contains('<')
        );
        for day in &menu.days {
            let lines: Vec<usize> = day
                .items
                .iter()
                .map(|item| item.menu.lines().count())
                .collect();
            let longest = day
                .items
                .iter()
                .flat_map(|item| item.menu.lines())
                .map(|line| line.chars().count())
                .max()
                .unwrap_or(0);
            let named = day
                .items
                .iter()
                .filter(|item| !item.corner.is_empty())
                .count();
            println!(
                "  {}: {} corners ({} named), dish lines {:?}, longest line {} chars",
                day.day,
                day.items.len(),
                named,
                lines,
                longest
            );
        }
    }
    let last = status.cafeteria.last.unwrap();
    println!("last: {} automatic={}", last.result, last.automatic);
}
