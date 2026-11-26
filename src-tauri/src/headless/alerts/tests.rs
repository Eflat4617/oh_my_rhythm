//! The server's alerts against a recording relay (B38): new 사이버캠퍼스 notices go once as a
//! device's digest per sensitivity, new 과제·마감 items as one digest, the server's detection
//! and its proposals and the day's overloaded week with a device's words, each under the
//! account's switches; a notice the link lost is asked for again and what the supervisor took
//! never is; what came while the alerts were off is not announced when they turn on.
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use rhythm_device_sync::wire::{PushNotice, PushOutcome};
use serde_json::json;

use super::*;
use crate::headless::{Exchange, RelayError, RelayRequest};
use crate::planner::commands::{create_commitment, create_task, set_task_estimate};
use crate::planner::model::{PlannerCommitmentCreate, PlannerTaskCreate, PlannerTaskEstimateInput};
use crate::planner::plan_tests::{enabled, from, weekdays};
use crate::planner::session_tests::approved;
use crate::storage::personalization::PersonalInterestInput;
use crate::storage::planner::temp_planner_store;
use crate::storage::server_settings::ServerSettings;

/// The supervisor's side of the link: keeps every notice it is asked to send, or does not
/// answer while the link is down.
#[derive(Default)]
struct Phones {
    asked: Mutex<Vec<PushNotice>>,
    down: AtomicBool,
}

impl Phones {
    fn asked(&self) -> Vec<PushNotice> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }
    fn down(&self, down: bool) {
        self.down.store(down, Ordering::Release);
    }
}

impl Relay for Phones {
    fn exchange(&self, _request: RelayRequest) -> Exchange {
        Box::pin(async { Err(RelayError::Unreachable) })
    }

    fn notify(&self, notice: PushNotice) -> super::super::NotifyExchange {
        notice.validate().unwrap();
        let down = self.down.load(Ordering::Acquire);
        if !down {
            self.asked.lock().unwrap().push(notice);
        }
        Box::pin(async move {
            if down {
                Err(RelayError::Interrupted)
            } else {
                Ok(Notified::Queued(PushOutcome {
                    devices: 1,
                    queued: 1,
                    ..PushOutcome::default()
                }))
            }
        })
    }
}

fn alerts(store: Store) -> (Alerts, Arc<Phones>, SharedStore) {
    let store: SharedStore = Arc::new(Mutex::new(store));
    let phones = Arc::new(Phones::default());
    (Alerts::new(store.clone(), phones.clone()), phones, store)
}

fn switches(store: &SharedStore, change: impl FnOnce(&mut ServerSettings)) {
    let store = store.lock().unwrap();
    let mut settings = store.server_settings().unwrap();
    change(&mut settings);
    store.server_save_settings(&settings).unwrap();
}

/// A core's profile with 사이버캠퍼스 on, its first fetch done and the account's alerts on.
fn campus() -> (tempfile::TempDir, Store) {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(&directory.path().join("rhythm.sqlite3")).unwrap();
    store.catalog(&crate::archive::definitions()).unwrap();
    store
        .set_enabled(crate::extensions::CYBERCAMPUS, true)
        .unwrap();
    store.subscribe(CYBERCAMPUS_SOURCE, true).unwrap();
    store.mark_seed_complete(CYBERCAMPUS_SOURCE).unwrap();
    store
        .server_save_settings(&ServerSettings {
            server_alerts: true,
            ..ServerSettings::default()
        })
        .unwrap();
    (directory, store)
}

/// A course notice the core fetched: a document and its revision.
fn notice(store: &SharedStore, id: i64, title: &str) {
    let store = store.lock().unwrap();
    crate::device_sync::records::tests::with_connection(&store, |connection| {
        connection
            .execute(
                "INSERT INTO documents(
                     id,source_id,external_id,canonical_url,title,published_at,historical,
                     body_html,body_text,content_hash
                 ) VALUES(?1,'cybercampus',?2,'https://eclass.sogang.ac.kr/n',?3,
                          '2026-11-20T00:00:00Z',0,'<p>본문</p>','본문',?2)",
                rusqlite::params![id, format!("KJ1:{id}"), title],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO document_revisions(
                     document_id,canonical_url,title,published_at,original,body_html,body_text,content_hash
                 ) VALUES(?1,'https://eclass.sogang.ac.kr/n',?2,'2026-11-20T00:00:00Z',
                          '{}','<p>본문</p>','본문',?3)",
                rusqlite::params![id, title, format!("KJ1:{id}")],
            )
            .unwrap();
    });
}

#[tokio::test]
async fn new_notices_go_once_as_a_devices_digest_for_each_sensitivity() {
    let (_directory, store) = campus();
    store
        .personalization_save_interest(&PersonalInterestInput {
            id: None,
            name: "장학".into(),
            aliases: Vec::new(),
            priority: 3,
            polarity: "positive".into(),
        })
        .unwrap();
    let (alerts, phones, store) = alerts(store);
    notice(&store, 1, "장학금 신청 안내");
    notice(&store, 2, "휴강 안내");
    alerts.pass().await.unwrap();
    let asked = phones.asked();
    let by = |word: &str| {
        asked
            .iter()
            .find(|notice| notice.admits.as_deref() == Some(&[word.to_owned()][..]))
            .cloned()
    };
    // Every phone gets the digest its sensitivity admits, in a device's words.
    let all = by("all").unwrap();
    assert_eq!(all.category, "cybercampus");
    assert_eq!(all.title, "새 소식 2건");
    assert_eq!(
        all.body,
        "사이버캠퍼스 · 강의 공지 · 장학금 신청 안내 외 1건의 새 소식이 있습니다."
    );
    assert_eq!(
        all.target.as_deref(),
        Some("notice/cybercampus/KJ1:1"),
        "a tap opens the first"
    );
    let interested = by("interested").unwrap();
    assert_eq!(interested.title, "새 소식이 도착했습니다");
    assert_eq!(
        interested.body,
        "사이버캠퍼스 · 강의 공지 · 장학금 신청 안내"
    );
    let dedupes: HashSet<_> = asked.iter().map(|notice| notice.dedupe.clone()).collect();
    assert_eq!(dedupes.len(), asked.len(), "one key per digest");
    assert!(asked.iter().all(|notice| notice
        .dedupe
        .as_deref()
        .is_some_and(|key| key.starts_with("notice:"))
        && notice.expires_at_ms.is_none()));
    // Taken: never asked for again.
    alerts.pass().await.unwrap();
    assert!(phones.asked().is_empty());

    // A link that does not answer: the next pass asks again.
    notice(&store, 3, "기말 안내");
    phones.down(true);
    alerts.pass().await.unwrap();
    phones.down(false);
    alerts.pass().await.unwrap();
    let asked = phones.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].body, "사이버캠퍼스 · 강의 공지 · 기말 안내");

    // Off: what comes meanwhile is not news once it turns on.
    switches(&store, |settings| settings.server_alerts = false);
    notice(&store, 4, "보강 안내");
    alerts.pass().await.unwrap();
    switches(&store, |settings| settings.server_alerts = true);
    alerts.pass().await.unwrap();
    assert!(phones.asked().is_empty());
}

fn course_task(course: &str, item: &str, label: &str, title: &str) -> CourseTask {
    CourseTask {
        key: (course.into(), "report".into(), item.into()),
        label: label.into(),
        title: title.into(),
        course: "자료구조".into(),
    }
}

#[tokio::test]
async fn new_tasks_go_as_one_digest_once_the_supervisor_takes_it() {
    let (_directory, store) = campus();
    // A first fetch archives what is there; a later one announces what it brought.
    assert!(tasks_since(&store, None).unwrap().is_empty());
    let (alerts, phones, store) = alerts(store);
    let one = course_task("KJ1", "7000030", "과제", "3주차 보고서");
    alerts.tasks_arrived(vec![one.clone()]);
    alerts.pass().await.unwrap();
    let asked = phones.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(
        (
            asked[0].category.as_str(),
            asked[0].title.as_str(),
            asked[0].body.as_str()
        ),
        ("cybercampus", "새 과제", "자료구조 · 3주차 보고서")
    );
    assert_eq!(asked[0].target.as_deref(), Some("task/KJ1/report/7000030"));
    alerts.pass().await.unwrap();
    assert!(phones.asked().is_empty(), "taken once");

    // Two while the link is down: kept, then one digest.
    phones.down(true);
    alerts.tasks_arrived(vec![
        course_task("KJ1", "7000040", "과제", "4주차 보고서"),
        course_task("KJ1", "7000041", "퀴즈", "중간 점검"),
    ]);
    alerts.pass().await.unwrap();
    phones.down(false);
    alerts.pass().await.unwrap();
    let asked = phones.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].title, "새 과제·마감 2건");
    assert_eq!(
        asked[0].body,
        "자료구조 · 4주차 보고서 외 1건의 새 과제·마감이 있습니다."
    );
    assert_ne!(asked[0].dedupe, None);

    // Off: dropped.
    switches(&store, |settings| settings.server_alerts = false);
    alerts.tasks_arrived(vec![one]);
    alerts.pass().await.unwrap();
    switches(&store, |settings| settings.server_alerts = true);
    alerts.pass().await.unwrap();
    assert!(phones.asked().is_empty());
}

#[test]
fn the_tasks_since_a_fetch_are_those_it_added() {
    let (_directory, store) = campus();
    crate::device_sync::records::tests::with_connection(&store, |connection| {
        connection
            .execute_batch(
                "INSERT INTO cybercampus_courses(course_key,name,year,term) VALUES('KJ1','자료구조',2026,'2');
                 INSERT INTO cybercampus_tasks(course_key,category,item_id,label,title)
                   VALUES('KJ1','report','1','과제','1주차');",
            )
            .unwrap();
    });
    let before = store.server_task_keys().unwrap();
    crate::device_sync::records::tests::with_connection(&store, |connection| {
        connection
            .execute(
                "INSERT INTO cybercampus_tasks(course_key,category,item_id,label,title)
                 VALUES('KJ1','quiz','2','퀴즈','쪽지 시험')",
                [],
            )
            .unwrap();
    });
    assert_eq!(
        tasks_since(&store, Some(&before)).unwrap(),
        [CourseTask {
            key: ("KJ1".into(), "quiz".into(), "2".into()),
            label: "퀴즈".into(),
            title: "쪽지 시험".into(),
            course: "자료구조".into(),
        }]
    );
    assert!(tasks_since(&store, None).unwrap().is_empty());
}

/// [`approved`]'s plan with an appointment over its first work block: detection finds a
/// conflict and a deadline risk (`proactive/replan/tests.rs`).
#[tokio::test]
async fn the_servers_detection_and_its_proposals_follow_the_accounts_switches() {
    let (_directory, store, _clock) = enabled();
    approved(&store);
    create_commitment(
        &store,
        &from::<PlannerCommitmentCreate>(json!({
            "title": "치과",
            "start_at": "2026-11-16T00:40:00.000Z",
            "end_at": "2026-11-16T02:10:00.000Z",
            "time_zone": "Asia/Seoul"
        })),
    )
    .unwrap();
    let (alerts, phones, store) = alerts(store);
    // Off by default: nothing detected, nothing sent.
    alerts.pass().await.unwrap();
    assert!(phones.asked().is_empty());
    {
        let store = store.lock().unwrap();
        switches_now(&store, true);
        assert!(store
            .server_due_replan_alerts(store.planner_now())
            .unwrap()
            .is_empty());
        switches_now(&store, false);
    }

    // Detection on, alerts off: proposals, no push.
    switches(&store, |settings| settings.replan_detection = true);
    alerts.pass().await.unwrap();
    assert!(phones.asked().is_empty());
    let due = {
        let store = store.lock().unwrap();
        switches_now(&store, true);
        let due = store.server_due_replan_alerts(store.planner_now()).unwrap();
        switches_now(&store, false);
        due
    };
    assert_eq!(due.len(), 2, "a conflict and a deadline risk");

    switches(&store, |settings| settings.server_alerts = true);
    alerts.pass().await.unwrap();
    let asked = phones.asked();
    assert_eq!(asked.len(), 2);
    for (notice, alert) in asked.iter().zip(&due) {
        let (title, body) = replan_text(alert);
        assert_eq!(
            (
                notice.category.as_str(),
                notice.title.as_str(),
                &notice.body
            ),
            ("replan", title.as_str(), &body)
        );
        assert_eq!(
            notice.target.as_deref(),
            Some(format!("replan/{}", alert.proposal_id).as_str())
        );
        assert_eq!(
            notice.dedupe.as_deref(),
            Some(format!("replan:{}", alert.proposal_id).as_str())
        );
        assert_eq!(notice.expires_at_ms, Some(alert.expires_at.epoch_ms()));
        assert_eq!(notice.admits, None);
    }
    // Latched: never again.
    alerts.pass().await.unwrap();
    assert!(phones.asked().is_empty());
}

/// Turns the account's alerts on or off in the store a test holds.
fn switches_now(store: &Store, on: bool) {
    let mut settings = store.server_settings().unwrap();
    settings.server_alerts = on;
    store.server_save_settings(&settings).unwrap();
}

#[tokio::test]
async fn the_overloaded_week_goes_out_once_a_day_with_a_devices_words() {
    let (_directory, store, _clock) = temp_planner_store();
    for extension in [crate::extensions::PLANNER, crate::extensions::SEMESTER] {
        store.set_enabled(extension, true).unwrap();
    }
    weekdays(&store);
    // 30 hours due next Friday, against the 20 that week has.
    let made = create_task(
        &store,
        &from::<PlannerTaskCreate>(
            json!({ "title": "기말 보고서", "due_at": "2026-11-20T09:00:00.000Z" }),
        ),
    )
    .unwrap();
    set_task_estimate(
        &store,
        &made.id,
        &from::<PlannerTaskEstimateInput>(json!({ "p50_minutes": 1_800 })),
        made.version,
    )
    .unwrap();
    let (alerts, phones, store) = alerts(store);
    // The check alone, or the alerts alone, send nothing.
    switches(&store, |settings| settings.server_alerts = true);
    alerts.pass().await.unwrap();
    switches(&store, |settings| {
        settings.server_alerts = false;
        settings.overload_check = true;
    });
    alerts.pass().await.unwrap();
    assert!(phones.asked().is_empty());

    switches(&store, |settings| settings.server_alerts = true);
    phones.down(true);
    alerts.pass().await.unwrap();
    phones.down(false);
    alerts.pass().await.unwrap();
    let asked = phones.asked();
    assert_eq!(asked.len(), 1, "asked again after the link lost it");
    assert_eq!(
        (asked[0].category.as_str(), asked[0].title.as_str()),
        ("overload", "과부하 예상 주")
    );
    assert_eq!(
        asked[0].body,
        "다음 주(11월 16일–11월 22일)는 할 일이 쓸 수 있는 시간을 넘습니다.\n\
         할 일 30시간 · 쓸 수 있는 시간 20시간"
    );
    assert_eq!(asked[0].target.as_deref(), Some("overload/2026-11-16"));
    assert_eq!(
        asked[0].dedupe.as_deref(),
        Some("overload:2026-11-16:overloaded")
    );
    alerts.pass().await.unwrap();
    assert!(phones.asked().is_empty(), "the day is done");
}

#[test]
fn a_long_notice_is_cut_to_what_a_push_carries() {
    let long = "가".repeat(MAX_TITLE_CHARS + 10);
    let cut = clip(&long, MAX_TITLE_CHARS);
    assert_eq!(cut.chars().count(), MAX_TITLE_CHARS);
    assert!(cut.ends_with('…'));
    assert_eq!(clip("짧은 제목", MAX_TITLE_CHARS), "짧은 제목");
    let many: Vec<CourseTask> = (0..300)
        .map(|n| course_task("KJ1", &n.to_string(), "과제", &"긴".repeat(300)))
        .collect();
    let digest = task_digest(&many).unwrap();
    digest.validate().unwrap();
}
