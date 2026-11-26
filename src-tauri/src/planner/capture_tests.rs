//! 말로 적기 commands against the AI 도우미's fake provider on 127.0.0.1
//! (PHASE3-PLAN B14): drafts from an answer with only the run written, the
//! refusals that send nothing (an extension off, no address, key or
//! consent, a zero budget), a used-up budget, the screen's 취소 and the other
//! aborts, and their Korean messages. Nothing reaches a real provider.
use std::sync::Arc;

use ohmydate_app::capture::{CaptureError, CaptureFailure, CaptureKind};
use ohmydate_store::spend::SpendState;
use serde_json::{json, Value};
use tokio::sync::Notify;

use super::capture::{cancel, parse_commitments, parse_tasks};
use super::error::PlannerError;
use super::model::{
    PlannerCaptureInput, PlannerCommitmentDraft, PlannerTaskCapture, PlannerTaskDraft,
};
use crate::assistant::runs::CancelOutcome;
use crate::assistant::tests::{completion, fixture, reply, Answer, Fixture, Provider, MODEL};
use crate::assistant::{commands as assistant_commands, AbortCause, Manual};
use crate::extensions;

/// The planner clock reads 2026-11-13 21:00 in Seoul (a Friday).
fn note(text: &str) -> PlannerCaptureInput {
    PlannerCaptureInput {
        text: text.into(),
        time_zone: None,
    }
}

fn answered(output: &Value) -> Answer {
    reply(200, completion(output))
}

/// A `task_parse@v1` answer: a time, a date only, no date, a date long
/// past, and a leftover.
fn task_answer() -> Value {
    json!({
        "items": [
            {
                "title": "보고서 내기",
                "dueDate": "2026-11-16",
                "dueTime": "14:00",
                "dateWasGuessed": false,
                "meridiemWasGuessed": false
            },
            {
                "title": "발표 준비",
                "dueDate": "2026-11-20",
                "dueTime": null,
                "dateWasGuessed": true,
                "meridiemWasGuessed": false
            },
            {
                "title": "책 읽기",
                "dueDate": null,
                "dueTime": null,
                "dateWasGuessed": false,
                "meridiemWasGuessed": false
            },
            {
                "title": "지난 일",
                "dueDate": "2026-11-01",
                "dueTime": null,
                "dateWasGuessed": false,
                "meridiemWasGuessed": false
            }
        ],
        "leftover": "점심 메뉴"
    })
}

/// A `commitment_parse@v1` answer: a weekly one with no end time, one with
/// no time, and one on a day that does not exist.
fn commitment_answer() -> Value {
    let item = |title: &str, date: &str, start: Value, weekly: Value, until: Value, meridiem| {
        json!({
            "title": title,
            "date": date,
            "startTime": start,
            "endTime": null,
            "endDate": null,
            "weeklyDays": weekly,
            "untilDate": until,
            "dateWasGuessed": false,
            "meridiemWasGuessed": meridiem
        })
    };
    json!({
        "items": [
            item("스터디", "2026-11-16", json!("10:30"), json!(["WE", "MO"]), json!("2026-12-31"), true),
            item("동아리 모임", "2026-11-18", Value::Null, Value::Null, Value::Null, false),
            item("없는 날", "2026-02-30", json!("10:00"), Value::Null, Value::Null, false)
        ],
        "leftover": ""
    })
}

/// Every run as (status, purpose, provider, model), oldest first.
fn runs(fixture: &Fixture) -> Vec<(String, String, String, String)> {
    fixture
        .store
        .lock()
        .unwrap()
        .planner_read(|unit| {
            let mut statement = unit
                .connection
                .prepare(
                    "SELECT status, purpose, provider, model FROM agent_run \
                     ORDER BY created_at, id",
                )
                .unwrap();
            let rows = statement
                .query_map([], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                })
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            Ok(rows)
        })
        .unwrap()
}

fn task_count(fixture: &Fixture) -> i64 {
    fixture
        .store
        .lock()
        .unwrap()
        .planner_read(|unit| {
            Ok(unit
                .connection
                .query_row("SELECT count(*) FROM task", [], |row| row.get(0))
                .unwrap())
        })
        .unwrap()
}

fn status(run: &(String, String, String, String)) -> &str {
    run.0.as_str()
}

#[tokio::test]
async fn a_note_becomes_task_drafts_and_only_the_run_and_its_spend_are_written() {
    let provider = Provider::start(vec![answered(&task_answer())]).await;
    let fixture = fixture(Some(provider.endpoint()));
    fixture.ready().await;
    let capture = parse_tasks(
        &fixture.assistant,
        &fixture.store,
        &note(
            "월요일 2시까지 보고서 내기, 금요일까지 발표 준비, 책 읽기. 문의 student@sogang.ac.kr",
        ),
        "read-1",
    )
    .await
    .unwrap();
    let draft =
        |title: &str, due_at: Option<&str>, due_date: Option<&str>, notes: &[&'static str]| {
            PlannerTaskDraft {
                title: title.into(),
                due_at: due_at.map(Into::into),
                due_date: due_date.map(Into::into),
                notes: notes.to_vec(),
            }
        };
    assert_eq!(
        capture,
        PlannerTaskCapture {
            drafts: vec![
                // 14:00 in Seoul.
                draft("보고서 내기", Some("2026-11-16T05:00:00.000Z"), None, &[]),
                // A date only is due all day (DECISIONS D31).
                draft("발표 준비", None, Some("2026-11-20"), &["date_assumed"]),
                draft("책 읽기", None, None, &[]),
                draft("지난 일", None, None, &["due_dropped"]),
            ],
            leftover: "점심 메뉴".into(),
        }
    );
    let wire = serde_json::to_value(&capture).unwrap();
    assert_eq!(
        wire["drafts"][1],
        json!({ "title": "발표 준비", "due_at": null, "due_date": "2026-11-20", "notes": ["date_assumed"] })
    );

    // One request, its note masked: the address never left the process.
    let seen = provider.seen();
    assert_eq!(seen.len(), 1);
    assert!(seen[0].body.contains("보고서 내기"));
    assert!(!seen[0].body.contains("student@sogang.ac.kr"));
    assert_eq!(
        runs(&fixture),
        [(
            "succeeded".into(),
            "task_parse".into(),
            "api.deepseek.com".into(),
            MODEL.into()
        )]
    );
    let spends = fixture.spends();
    assert_eq!(spends.len(), 1);
    assert_eq!(spends[0].state, SpendState::Settled);
    assert_eq!(spends[0].purpose, "task_parse@v1");
    assert_eq!(task_count(&fixture), 0, "the drafts are not tasks");
    assert_eq!(
        fixture.assistant.runs().len(),
        0,
        "the read left the registry"
    );
}

#[tokio::test]
async fn a_note_becomes_appointment_drafts_in_the_zone_it_names() {
    let provider = Provider::start(vec![answered(&commitment_answer())]).await;
    let fixture = fixture(Some(provider.endpoint()));
    fixture.ready().await;
    let capture = parse_commitments(
        &fixture.assistant,
        &fixture.store,
        &PlannerCaptureInput {
            text: "월수 10시 반 스터디 12월까지, 18일 동아리 모임".into(),
            time_zone: Some("Asia/Seoul".into()),
        },
        "read-2",
    )
    .await
    .unwrap();
    assert_eq!(
        capture.drafts,
        [
            PlannerCommitmentDraft {
                title: "스터디".into(),
                time_zone: "Asia/Seoul".into(),
                date: "2026-11-16".into(),
                rrule: Some("FREQ=WEEKLY;BYDAY=MO,WE;UNTIL=20261231".into()),
                start_at: Some("2026-11-16T01:30:00.000Z".into()),
                end_at: Some("2026-11-16T02:30:00.000Z".into()),
                notes: vec!["duration_defaulted", "repeats_weekly", "meridiem_assumed"],
            },
            // No time: the screen asks for one before adding it.
            PlannerCommitmentDraft {
                title: "동아리 모임".into(),
                time_zone: "Asia/Seoul".into(),
                date: "2026-11-18".into(),
                rrule: None,
                start_at: None,
                end_at: None,
                notes: Vec::new(),
            },
        ]
    );
    assert_eq!(capture.leftover, "없는 날 (2026-02-30 10:00)");
    let runs = runs(&fixture);
    assert_eq!(runs.len(), 1);
    assert_eq!(
        (status(&runs[0]), runs[0].1.as_str()),
        ("succeeded", "commitment_parse")
    );
}

/// A task read of a fixed note, expected to fail.
async fn refused(fixture: &Fixture) -> PlannerError {
    parse_tasks(
        &fixture.assistant,
        &fixture.store,
        &note("내일 보고서"),
        "read-1",
    )
    .await
    .unwrap_err()
}

#[tokio::test]
async fn without_the_assistant_nothing_is_sent_and_the_message_says_why() {
    let provider = Provider::start(Vec::new()).await;
    let fixture = fixture(Some(provider.endpoint()));
    let expect = |error: PlannerError, message: &str| {
        assert_eq!(error.code, "llm_unavailable");
        assert_eq!(error.message, message);
        assert!(error.issues.is_empty());
    };

    // Fresh: the model is empty (DECISIONS D25).
    expect(
        refused(&fixture).await,
        "AI 도우미의 주소와 모델을 먼저 저장해 주세요. 지금은 할 일을 직접 적어 주세요.",
    );
    fixture.ready().await;
    assistant_commands::forget_key(&fixture.assistant, &fixture.store)
        .await
        .unwrap();
    expect(
        refused(&fixture).await,
        "AI 도우미의 API 키를 먼저 저장해 주세요. 지금은 할 일을 직접 적어 주세요.",
    );
    fixture.ready().await;
    assistant_commands::set_consent(
        &fixture.assistant,
        &fixture.store,
        false,
        "api.deepseek.com",
    )
    .await
    .unwrap();
    expect(
        refused(&fixture).await,
        "AI 도우미로 메모를 보내는 데 아직 동의하지 않았습니다. 설정 › AI 도우미에서 동의하거나 할 일을 직접 적어 주세요.",
    );
    fixture.ready().await;
    assistant_commands::save_budget(
        &fixture.assistant,
        &fixture.store,
        &crate::assistant::model::AssistantBudgetInput {
            daily_usd: 0.0,
            monthly_usd: 5.0,
        },
    )
    .await
    .unwrap();
    expect(
        refused(&fixture).await,
        "AI 예산이 0달러로 정해져 있어 AI 도우미를 쓰지 않습니다. 할 일을 직접 적어 주세요.",
    );
    fixture
        .registry
        .set(&fixture.store.lock().unwrap(), extensions::ASSISTANT, false)
        .unwrap();
    expect(
        refused(&fixture).await,
        "AI 도우미가 꺼져 있습니다. 할 일을 직접 적어 주세요.",
    );
    // Appointments say so of appointments.
    let error = parse_commitments(
        &fixture.assistant,
        &fixture.store,
        &note("내일 3시 회의"),
        "read-1",
    )
    .await
    .unwrap_err();
    expect(error, "AI 도우미가 꺼져 있습니다. 약속을 직접 적어 주세요.");
    // The planner off refuses as every planner write does.
    fixture
        .registry
        .set(&fixture.store.lock().unwrap(), extensions::PLANNER, false)
        .unwrap();
    let error = refused(&fixture).await;
    assert_eq!(
        (error.code, error.message.as_str()),
        ("forbidden", "계획 확장 기능이 꺼져 있습니다.")
    );

    assert!(provider.seen().is_empty(), "nothing left the process");
    assert!(runs(&fixture).is_empty(), "no run was started");
    assert!(fixture.spends().is_empty(), "nothing was reserved");
    assert_eq!(fixture.assistant.runs().len(), 0);
}

#[tokio::test]
async fn the_note_is_checked_before_anything_else_in_korean() {
    let provider = Provider::start(Vec::new()).await;
    let fixture = fixture(Some(provider.endpoint()));
    for ready in [false, true] {
        if ready {
            fixture.ready().await;
        }
        for (text, zone, path, message) in [
            ("", None, "/text", "메모는 1자에서 500자까지 적어 주세요."),
            (" \n\t ", None, "/text", "메모에 내용을 적어 주세요."),
            (
                "가",
                Some("Mars/Base"),
                "/time_zone",
                "시간대를 확인해 주세요.",
            ),
        ] {
            let error = parse_tasks(
                &fixture.assistant,
                &fixture.store,
                &PlannerCaptureInput {
                    text: text.into(),
                    time_zone: zone.map(Into::into),
                },
                "read-1",
            )
            .await
            .unwrap_err();
            assert_eq!(error.code, "validation_failed", "{text:?}");
            assert_eq!(error.message, message);
            assert_eq!(error.issues.len(), 1);
            assert_eq!(error.issues[0].path, path);
        }
        let long = "가".repeat(501);
        let error = parse_commitments(&fixture.assistant, &fixture.store, &note(&long), "read-1")
            .await
            .unwrap_err();
        assert_eq!(error.message, "메모는 1자에서 500자까지 적어 주세요.");
        for request_id in ["", "with space", "slash/", &"x".repeat(65)] {
            let error = parse_tasks(
                &fixture.assistant,
                &fixture.store,
                &note("내일"),
                request_id,
            )
            .await
            .unwrap_err();
            assert_eq!(error.code, "validation_failed");
            assert_eq!(error.issues[0].path, "request_id");
            let error = cancel(&fixture.assistant, request_id).await.unwrap_err();
            assert_eq!(error.issues[0].path, "request_id");
        }
    }
    assert!(provider.seen().is_empty());
    assert!(runs(&fixture).is_empty());
}

#[tokio::test]
async fn a_used_up_budget_stops_the_read_before_it_is_sent() {
    let provider = Provider::start(vec![answered(&task_answer())]).await;
    let fixture = fixture(Some(provider.endpoint()));
    fixture.ready().await;
    // A ten-micro-dollar day cannot hold the attempt's upper bound.
    assistant_commands::save_budget(
        &fixture.assistant,
        &fixture.store,
        &crate::assistant::model::AssistantBudgetInput {
            daily_usd: 0.00001,
            monthly_usd: 5.0,
        },
    )
    .await
    .unwrap();
    let error = parse_tasks(
        &fixture.assistant,
        &fixture.store,
        &note("내일 보고서"),
        "read-1",
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "budget_exceeded");
    assert_eq!(
        error.message,
        "오늘이나 이번 달의 AI 예산을 다 썼습니다. 설정 › AI 도우미에서 예산을 늘리거나 할 일을 직접 적어 주세요."
    );
    assert!(provider.seen().is_empty());
    let runs = runs(&fixture);
    assert_eq!(runs.len(), 1);
    assert_eq!(status(&runs[0]), "budget_exceeded");
}

#[tokio::test]
async fn the_screens_cancel_stops_a_waiting_read_and_the_store_stays_free() {
    let never = Arc::new(Notify::new());
    let provider = Provider::start(vec![Answer::Held(
        never,
        Box::new(answered(&task_answer())),
    )])
    .await;
    let fixture = fixture(Some(provider.endpoint()));
    fixture.ready().await;
    assert_eq!(
        cancel(&fixture.assistant, "read-1").await.unwrap(),
        CancelOutcome::None,
        "no read yet"
    );
    let input = note("내일 보고서");
    let read = parse_tasks(&fixture.assistant, &fixture.store, &input, "read-1");
    tokio::pin!(read);
    tokio::select! {
        _ = &mut read => panic!("the held read ended"),
        () = provider.wait_for(1) => {}
    }
    // The request is on the wire: the store lock is free and the run is
    // pending.
    drop(fixture.store.try_lock().expect("the store lock is free"));
    assert_eq!(status(&runs(&fixture)[0]), "pending");
    assert!(fixture.assistant.runs().in_flight("capture:read-1"));
    // Another read's id stops nothing.
    assert_eq!(
        cancel(&fixture.assistant, "read-2").await.unwrap(),
        CancelOutcome::None
    );

    let (outcome, result) = tokio::join!(cancel(&fixture.assistant, "read-1"), &mut read);
    assert_eq!(outcome.unwrap(), CancelOutcome::Cancelled);
    let error = result.unwrap_err();
    assert_eq!(
        (error.code, error.message.as_str()),
        ("llm_unavailable", "읽기를 취소했습니다.")
    );
    assert_eq!(status(&runs(&fixture)[0]), "cancelled");
    assert_eq!(fixture.assistant.runs().len(), 0);
    assert!(fixture
        .spends()
        .iter()
        .all(|spend| spend.state != SpendState::Reserved));
}

#[tokio::test]
async fn an_extension_turned_off_or_a_forgotten_key_stops_the_read_and_says_so() {
    for stop in ["extension", "key"] {
        let never = Arc::new(Notify::new());
        let provider = Provider::start(vec![Answer::Held(
            never,
            Box::new(answered(&task_answer())),
        )])
        .await;
        let fixture = fixture(Some(provider.endpoint()));
        fixture.ready().await;
        let input = note("내일 보고서");
        let read = parse_tasks(&fixture.assistant, &fixture.store, &input, "read-1");
        tokio::pin!(read);
        tokio::select! {
            _ = &mut read => panic!("the held read ended"),
            () = provider.wait_for(1) => {}
        }
        let message = if stop == "extension" {
            fixture
                .registry
                .set(&fixture.store.lock().unwrap(), extensions::ASSISTANT, false)
                .unwrap();
            "AI 도우미나 계획 확장 기능이 꺼져 읽기를 멈췄습니다. 할 일을 직접 적어 주세요."
        } else {
            assistant_commands::forget_key(&fixture.assistant, &fixture.store)
                .await
                .unwrap();
            "AI 도우미 설정이 바뀌어 읽기를 멈췄습니다. 다시 시도해 주세요."
        };
        let error = read.await.unwrap_err();
        assert_eq!(
            (error.code, error.message.as_str()),
            ("llm_unavailable", message),
            "{stop}"
        );
        assert_eq!(status(&runs(&fixture)[0]), "cancelled");
    }
}

#[tokio::test]
async fn maintenance_stops_a_read_before_it_is_sent() {
    let provider = Provider::start(vec![answered(&task_answer())]).await;
    let fixture = fixture(Some(provider.endpoint()));
    fixture.ready().await;
    fixture.assistant.runs().close(AbortCause::Shutdown);
    let error = parse_tasks(
        &fixture.assistant,
        &fixture.store,
        &note("내일 보고서"),
        "read-1",
    )
    .await
    .unwrap_err();
    assert_eq!(
        (error.code, error.message.as_str()),
        (
            "llm_unavailable",
            "백업, 복원 또는 업데이트를 하느라 읽기를 멈췄습니다. 끝난 뒤 다시 시도해 주세요."
        )
    );
    assert!(provider.seen().is_empty());
    assert_eq!(status(&runs(&fixture)[0]), "cancelled");
    fixture.assistant.runs().reopen();
    let capture = parse_tasks(
        &fixture.assistant,
        &fixture.store,
        &note("내일 보고서"),
        "read-1",
    )
    .await
    .unwrap();
    assert_eq!(capture.drafts.len(), 4, "reads go on after maintenance");
}

#[tokio::test]
async fn a_provider_failure_or_an_answer_outside_the_schema_asks_for_a_retry_or_a_hand() {
    let unreadable = answered(&json!({ "items": "none" }));
    for (answers, sent) in [
        (vec![reply(401, b"{}".to_vec())], 1),
        // The answer breaks the schema twice: the one repair, then failed.
        (vec![unreadable.clone(), unreadable], 2),
    ] {
        let provider = Provider::start(answers).await;
        let fixture = fixture(Some(provider.endpoint()));
        fixture.ready().await;
        let error = parse_commitments(
            &fixture.assistant,
            &fixture.store,
            &note("내일 회의"),
            "read-1",
        )
        .await
        .unwrap_err();
        assert_eq!(
            (error.code, error.message.as_str()),
            (
                "llm_unavailable",
                "AI가 메모를 읽지 못했습니다. 다시 시도하거나 약속을 직접 적어 주세요."
            )
        );
        assert_eq!(provider.seen().len(), sent);
        assert_eq!(status(&runs(&fixture)[0]), "failed");
    }
}

#[test]
fn every_way_a_read_ends_without_drafts_has_its_korean_message() {
    let unavailable = |failure| CaptureError::Unavailable {
        kind: CaptureKind::Tasks,
        failure,
    };
    let message = |error, cause| PlannerError::capture(CaptureKind::Tasks, error, cause);
    let timed_out = message(unavailable(CaptureFailure::TimedOut), None);
    assert_eq!(timed_out.code, "llm_unavailable");
    assert_eq!(
        timed_out.message,
        "AI가 제시간에 답하지 않았습니다. 다시 시도하거나 할 일을 직접 적어 주세요."
    );
    assert_eq!(
        message(
            unavailable(CaptureFailure::Cancelled),
            Some(AbortCause::UserCancelled)
        )
        .message,
        "읽기를 취소했습니다."
    );
    assert_eq!(
        message(unavailable(CaptureFailure::NoProvider), None).message,
        "AI 도우미 설정을 읽지 못했습니다. 잠시 뒤 다시 시도하거나 할 일을 직접 적어 주세요."
    );
    assert_eq!(
        PlannerError::capture_manual(CaptureKind::Commitments, Manual::NoKeyStore).message,
        "이 기기에는 API 키를 둘 보안 저장소가 없어 AI 도우미를 쓸 수 없습니다. 약속을 직접 적어 주세요."
    );
    assert_eq!(
        PlannerError::capture_manual(CaptureKind::Tasks, Manual::NoAddress).message,
        "AI 도우미의 주소와 모델을 먼저 저장해 주세요. 지금은 할 일을 직접 적어 주세요."
    );
    assert_eq!(
        PlannerError::capture_manual(CaptureKind::Tasks, Manual::PlannerOff).code,
        "forbidden"
    );
}
