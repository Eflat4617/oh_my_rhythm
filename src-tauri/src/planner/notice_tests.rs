//! 공지 요건 읽기 commands against the AI 도우미's fake provider on
//! 127.0.0.1 (PHASE4-PLAN B18): a public notice read into a prefilled 계획
//! 세우기 with only the run written; the refusals that send nothing (the AI
//! 도우미 or its switch off, no consent, a Cybercampus course notice, 휴지통,
//! a notice without text); a feed notice read from its excerpt and saying
//! so; the store lock free while the provider answers; the screen's 취소 and
//! the switch turned off mid-read. Nothing reaches a real provider.
use std::sync::Arc;

use ohmydate_store::spend::SpendState;
use rhythm_feed::record::{BodyState, DateKind, Entry, Notice, NoticeDate as FeedDate, Record};
use serde_json::{json, Value};
use tokio::sync::Notify;

use super::capture::cancel;
use super::error::PlannerError;
use super::notice::read;
use crate::archive::model::{ArticleInput, ResourceInput, SourceDefinition};
use crate::assistant::runs::CancelOutcome;
use crate::assistant::tests::{completion, fixture, reply, Answer, Fixture, Provider};
use crate::assistant::{commands as assistant_commands, AbortCause};
use crate::extensions;
use crate::storage::notice_dates::NoticeDate;

/// The planner clock reads 2026-11-13 21:00 in Seoul (a Friday).
const BODY: &str = "2026학년도 교내 창업 경진대회 참가팀을 모집합니다.
접수 기간: 2026. 11. 16.(월) ~ 11. 27.(금) 18:00
결과 발표: 2026. 12. 4.(금)
제출 서류: 사업계획서, 팀원 명단
문의: student@sogang.ac.kr";

fn definition(id: &str, family: &str) -> SourceDefinition {
    SourceDefinition {
        id: id.into(),
        name: format!("공지 {id}"),
        organization: "서강대학교".into(),
        description: "공개 공지".into(),
        url: format!("https://www.sogang.ac.kr/{id}"),
        family: family.into(),
        supported: true,
        group: None,
    }
}

fn article(external_id: &str, title: &str, text: &str) -> ArticleInput {
    ArticleInput {
        external_id: external_id.into(),
        canonical_url: format!("https://www.sogang.ac.kr/ko/detail/{external_id}"),
        title: title.into(),
        author: Some("학생지원팀".into()),
        category: Some("행사".into()),
        published_at: "2026-11-10".into(),
        modified_at: None,
        original: format!("{{\"body\":{text:?}}}"),
        unsupported_body: false,
        body_html: format!("<p>{text}</p>"),
        body_text: text.into(),
        resources: vec![],
        etag: None,
        last_modified: None,
    }
}

/// The fixture's store with a public board (`one`) and two of the
/// Cybercampus family (`cybercampus`, the real one, and `campus`).
fn boards(fixture: &Fixture) {
    fixture
        .store
        .lock()
        .unwrap()
        .catalog(&[
            definition("one", "main"),
            definition("cybercampus", "cybercampus"),
            definition("campus", "cybercampus"),
        ])
        .unwrap();
}

/// Archives `article` on `source`: its dates are found as it is written.
fn archived(fixture: &Fixture, source: &str, article: &ArticleInput) -> i64 {
    fixture
        .store
        .lock()
        .unwrap()
        .upsert_article(source, article, false)
        .unwrap()
        .0
}

fn dates(fixture: &Fixture, id: i64) -> Vec<NoticeDate> {
    fixture.store.lock().unwrap().notice_dates(id).unwrap()
}

/// A notice read of `id` under the request id `read-1`.
async fn reading(
    fixture: &Fixture,
    id: i64,
) -> Result<super::model::PlannerNoticeReading, PlannerError> {
    read(&fixture.assistant, &fixture.store, id, "read-1").await
}

fn answered(output: &Value) -> Answer {
    reply(200, completion(output))
}

/// A `notice_requirements@v1` answer naming `deadline`.
fn answer(deadline: Value) -> Value {
    json!({
        "summary": "교내 창업 경진대회 참가팀 모집. 재학생 팀이 사업계획서를 낸다.",
        "requirements": ["재학생 2–4인 팀", "온라인 접수"],
        "deliverables": ["사업계획서", "팀원 명단"],
        "deadlineCandidate": deadline,
        "notes": ["늦은 제출은 받지 않음"],
    })
}

/// Every run as (status, purpose), oldest first.
fn runs(fixture: &Fixture) -> Vec<(String, String)> {
    fixture
        .store
        .lock()
        .unwrap()
        .planner_read(|unit| {
            let mut statement = unit
                .connection
                .prepare("SELECT status, purpose FROM agent_run ORDER BY created_at, id")
                .unwrap();
            let rows = statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            Ok(rows)
        })
        .unwrap()
}

fn nothing_sent(fixture: &Fixture, provider: &Provider) {
    assert!(provider.seen().is_empty(), "nothing left the process");
    assert!(runs(fixture).is_empty(), "no run was started");
    assert!(fixture.spends().is_empty(), "nothing was reserved");
    assert_eq!(fixture.assistant.runs().len(), 0);
}

/// The structured input the provider received in its `n`th request.
fn sent_input(provider: &Provider, n: usize) -> Value {
    let request: Value = serde_json::from_str(&provider.seen()[n].body).unwrap();
    let messages = request["messages"].as_array().unwrap();
    let user = messages
        .iter()
        .rev()
        .find(|message| message["role"] == "user")
        .unwrap();
    serde_json::from_str(user["content"].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn a_public_notice_becomes_a_prefilled_plan_and_only_the_run_is_written() {
    let provider = Provider::start(vec![answered(&answer(json!("d2")))]).await;
    let fixture = fixture(Some(provider.endpoint()));
    fixture.ready().await;
    boards(&fixture);
    let id = archived(
        &fixture,
        "one",
        &article("n1", "창업 경진대회 참가팀 모집", BODY),
    );
    let found = dates(&fixture, id);
    assert_eq!(found.len(), 3, "{found:?}");

    let reading = reading(&fixture, id).await.unwrap();
    let wire = serde_json::to_value(&reading).unwrap();
    assert_eq!(
        wire["intake"],
        json!({
            "input": {
                "title": "창업 경진대회 참가팀 모집",
                "description": "교내 창업 경진대회 참가팀 모집. 재학생 팀이 사업계획서를 낸다.\n\n- 재학생 2–4인 팀\n- 온라인 접수",
                "deliverable": "- 사업계획서\n- 팀원 명단",
                // 18:00 in Seoul.
                "due_at": "2026-11-27T09:00:00.000Z",
                "due_date": null,
                "estimated_scope": null,
                "current_progress": null,
                "availability_confirmed": null,
                "prerequisites": null,
                "priority": null,
                "max_focus_minutes": null,
                "review_needed": null,
            },
            "origin": { "kind": "notice", "reference": ["one", "n1"] },
        })
    );
    assert_eq!(reading.deadline.state, "picked");
    assert_eq!(reading.deadline.date.as_ref(), Some(&found[1]));
    assert_eq!(
        wire["deadline"]["date"],
        json!({
            "document_id": id, "ordinal": 1, "title": "창업 경진대회 참가팀 모집",
            "day": "2026-11-27", "time": "18:00", "end_day": null, "end_time": null,
            "label": "접수 기간", "kind": "deadline",
        })
    );
    assert_eq!(reading.requirements, ["재학생 2–4인 팀", "온라인 접수"]);
    assert_eq!(reading.deliverables, ["사업계획서", "팀원 명단"]);
    assert_eq!(reading.notes, ["늦은 제출은 받지 않음"]);
    assert!(!reading.truncated && !reading.excerpt_only);

    // One request: the notice masked and fenced, the dates as candidates.
    let seen = provider.seen();
    assert_eq!(seen.len(), 1);
    assert!(!seen[0].body.contains("student@sogang.ac.kr"));
    let input = sent_input(&provider, 0);
    assert!(input["body"]
        .as_str()
        .unwrap()
        .contains("사업계획서, 팀원 명단"));
    assert_eq!(input["bodyTruncated"], json!(false));
    assert_eq!(
        input["candidates"],
        json!([
            { "id": "d1", "date": "2026-11-16", "time": null, "endDate": null, "endTime": null,
              "kind": "start", "label": "접수 기간" },
            { "id": "d2", "date": "2026-11-27", "time": "18:00", "endDate": null, "endTime": null,
              "kind": "deadline", "label": "접수 기간" },
            { "id": "d3", "date": "2026-12-04", "time": null, "endDate": null, "endTime": null,
              "kind": "date", "label": "결과 발표" },
        ])
    );
    assert_eq!(
        runs(&fixture),
        [("succeeded".to_owned(), "notice_requirements".to_owned())]
    );
    let spends = fixture.spends();
    assert_eq!(spends.len(), 1);
    assert_eq!(spends[0].state, SpendState::Settled);
    assert_eq!(spends[0].purpose, "notice_requirements@v1");
    let tasks: i64 = fixture
        .store
        .lock()
        .unwrap()
        .planner_read(|unit| {
            Ok(unit
                .connection
                .query_row("SELECT count(*) FROM task", [], |row| row.get(0))
                .unwrap())
        })
        .unwrap();
    assert_eq!(tasks, 0, "the reading makes no task");
    assert_eq!(
        fixture.assistant.runs().len(),
        0,
        "the read left the registry"
    );
}

#[tokio::test]
async fn a_deadline_not_offered_or_past_leaves_the_due_empty() {
    let provider = Provider::start(vec![
        answered(&answer(json!("d9"))),
        answered(&answer(json!("d1"))),
        answered(&answer(Value::Null)),
    ])
    .await;
    let fixture = fixture(Some(provider.endpoint()));
    fixture.ready().await;
    boards(&fixture);
    let id = archived(
        &fixture,
        "one",
        &article("n1", "창업 경진대회 참가팀 모집", BODY),
    );
    let past = archived(
        &fixture,
        "one",
        &article("n2", "지난 행사", "신청 마감: 2026. 11. 6.(금) 17:00"),
    );
    let past_dates = dates(&fixture, past);
    assert_eq!(past_dates.len(), 1, "{past_dates:?}");

    let refused = reading(&fixture, id).await.unwrap();
    assert_eq!(
        (refused.deadline.state, refused.deadline.date.as_ref()),
        ("refused", None)
    );
    let gone = reading(&fixture, past).await.unwrap();
    assert_eq!(gone.deadline.state, "past");
    assert_eq!(gone.deadline.date.as_ref(), Some(&past_dates[0]));
    let none = reading(&fixture, id).await.unwrap();
    assert_eq!(
        (none.deadline.state, none.deadline.date.as_ref()),
        ("none", None)
    );
    for reading in [refused, gone, none] {
        let input = reading.intake.input;
        assert_eq!((input.due_at, input.due_date), (None, None));
    }
}

#[tokio::test]
async fn without_the_assistant_or_with_its_switch_off_nothing_is_sent() {
    let provider = Provider::start(Vec::new()).await;
    let fixture = fixture(Some(provider.endpoint()));
    boards(&fixture);
    let id = archived(
        &fixture,
        "one",
        &article("n1", "창업 경진대회 참가팀 모집", BODY),
    );
    let expect = |error: PlannerError, message: &str| {
        assert_eq!(error.code, "llm_unavailable");
        assert_eq!(error.message, message);
        assert!(error.issues.is_empty());
    };

    // Fresh: the model is empty (DECISIONS D25).
    expect(
        reading(&fixture, id).await.unwrap_err(),
        "AI 도우미의 주소와 모델을 먼저 저장해 주세요. 지금은 계획 내용을 직접 채워 주세요.",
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
        reading(&fixture, id).await.unwrap_err(),
        "AI 도우미로 공지를 보내는 데 아직 동의하지 않았습니다. 설정 › AI 도우미에서 동의하거나 계획 내용을 직접 채워 주세요.",
    );
    fixture.ready().await;
    let status =
        assistant_commands::save_notice_requirements(&fixture.assistant, &fixture.store, false)
            .unwrap();
    assert!(status.ready && !status.notice_requirements);
    expect(
        reading(&fixture, id).await.unwrap_err(),
        "공지에서 요건 읽기가 꺼져 있습니다. 설정 › AI 도우미에서 켜거나 계획 내용을 직접 채워 주세요.",
    );
    fixture
        .registry
        .set(&fixture.store.lock().unwrap(), extensions::ASSISTANT, false)
        .unwrap();
    expect(
        reading(&fixture, id).await.unwrap_err(),
        "AI 도우미가 꺼져 있습니다. 계획 내용을 직접 채워 주세요.",
    );
    // The planner off refuses as every planner write does.
    fixture
        .registry
        .set(&fixture.store.lock().unwrap(), extensions::PLANNER, false)
        .unwrap();
    let error = reading(&fixture, id).await.unwrap_err();
    assert_eq!(
        (error.code, error.message.as_str()),
        ("forbidden", "계획 확장 기능이 꺼져 있습니다.")
    );
    nothing_sent(&fixture, &provider);
}

#[tokio::test]
async fn the_switch_starts_on_and_waits_for_the_extension() {
    let fixture = fixture(None);
    let status = assistant_commands::status(&fixture.assistant, &fixture.store).unwrap();
    assert!(status.notice_requirements, "on by default");
    let wire = serde_json::to_value(&status).unwrap();
    assert_eq!(wire["notice_requirements"], json!(true));
    let status =
        assistant_commands::save_notice_requirements(&fixture.assistant, &fixture.store, false)
            .unwrap();
    assert!(!status.notice_requirements);
    fixture
        .registry
        .set(&fixture.store.lock().unwrap(), extensions::ASSISTANT, false)
        .unwrap();
    let error =
        assistant_commands::save_notice_requirements(&fixture.assistant, &fixture.store, true)
            .unwrap_err();
    assert_eq!(
        (error.code, error.message.as_str()),
        ("forbidden", "AI 도우미 확장 기능이 꺼져 있습니다.")
    );
    let status = assistant_commands::status(&fixture.assistant, &fixture.store).unwrap();
    assert!(
        !status.notice_requirements,
        "the refused save changed nothing"
    );
}

#[tokio::test]
async fn a_cybercampus_notice_is_refused_before_anything_is_sent() {
    let provider = Provider::start(Vec::new()).await;
    let fixture = fixture(Some(provider.endpoint()));
    fixture.ready().await;
    boards(&fixture);
    let expect = |error: PlannerError| {
        assert_eq!(
            (error.code, error.message.as_str()),
            (
                "forbidden",
                "사이버캠퍼스 강의 공지는 AI 도우미로 보내지 않습니다. 계획 내용을 직접 채워 주세요."
            )
        );
    };
    let id = archived(&fixture, "cybercampus", &article("c1", "과제 안내", BODY));
    assert_eq!(dates(&fixture, id).len(), 3, "it has dates to offer");
    expect(reading(&fixture, id).await.unwrap_err());
    // The course board is refused by its family and by its id alike.
    let other = archived(&fixture, "campus", &article("c2", "과제 안내", BODY));
    expect(reading(&fixture, other).await.unwrap_err());
    fixture
        .store
        .lock()
        .unwrap()
        .planner_write(|unit| {
            unit.connection
                .execute(
                    "UPDATE sources SET family='main' WHERE id='cybercampus'",
                    [],
                )
                .unwrap();
            Ok(())
        })
        .unwrap();
    expect(reading(&fixture, id).await.unwrap_err());
    nothing_sent(&fixture, &provider);
}

#[tokio::test]
async fn a_notice_in_the_trash_gone_or_without_text_is_refused() {
    let provider = Provider::start(vec![answered(&answer(json!("d2")))]).await;
    let fixture = fixture(Some(provider.endpoint()));
    fixture.ready().await;
    boards(&fixture);
    let id = archived(
        &fixture,
        "one",
        &article("n1", "창업 경진대회 참가팀 모집", BODY),
    );
    fixture
        .store
        .lock()
        .unwrap()
        .trash_documents(&[id])
        .unwrap();
    let error = reading(&fixture, id).await.unwrap_err();
    assert_eq!(
        (error.code, error.message.as_str()),
        (
            "illegal_transition",
            "휴지통에 있는 공지는 읽을 수 없습니다. 공지를 되살린 뒤 다시 시도해 주세요."
        )
    );
    let error = reading(&fixture, 9_999).await.unwrap_err();
    assert_eq!(
        (error.code, error.message.as_str()),
        (
            "not_found",
            "공지를 찾을 수 없습니다. 이미 삭제되었을 수 있습니다."
        )
    );
    // A notice of an image only, and one of spaces only.
    let image = ArticleInput {
        body_html: "<p><img src=\"https://www.sogang.ac.kr/file/poster.png\"></p>".into(),
        resources: vec![ResourceInput {
            url: "https://www.sogang.ac.kr/file/poster.png".into(),
            filename: "poster.png".into(),
            kind: "image".into(),
        }],
        ..article("n2", "포스터 공지", "")
    };
    let blank = article("n3", "빈 공지", " \n\t ");
    for notice in [image, blank] {
        let id = archived(&fixture, "one", &notice);
        let error = reading(&fixture, id).await.unwrap_err();
        assert_eq!(error.code, "validation_failed");
        assert_eq!(
            error.message,
            "이 공지에는 AI가 읽을 본문 글이 없습니다. 계획 내용을 직접 채워 주세요."
        );
        assert_eq!(error.issues.len(), 1);
        assert_eq!(error.issues[0].path, "document_id");
    }
    nothing_sent(&fixture, &provider);

    // Restored, the notice is read again.
    fixture
        .store
        .lock()
        .unwrap()
        .restore_documents(&[id])
        .unwrap();
    assert_eq!(
        reading(&fixture, id).await.unwrap().deadline.state,
        "picked"
    );
}

/// A feed record of a notice on the board `one`, due all day on 11-20.
fn feed_notice(external_id: &str, body: &str) -> Notice {
    let article = article(external_id, "장학생 선발 안내", body);
    Notice {
        source_id: "one".into(),
        external_id: article.external_id.clone(),
        revision_hash: rhythm_feed::revision_hash(&rhythm_feed::Revision {
            canonical_url: &article.canonical_url,
            title: &article.title,
            author: article.author.as_deref(),
            category: article.category.as_deref(),
            published_at: &article.published_at,
            body_text: body,
            resources: &[],
        }),
        canonical_url: article.canonical_url.clone(),
        title: article.title.clone(),
        author: article.author.clone(),
        category: article.category.clone(),
        published_at: article.published_at.clone(),
        modified_at: None,
        body_state: BodyState::Normal,
        excerpt: rhythm_feed::excerpt(body),
        body_hash: Some(rhythm_feed::body_hash(body)),
        resources: vec![],
        // The collector found it in the whole body.
        dates: vec![FeedDate {
            day: "2026-11-20".into(),
            time: None,
            end_day: None,
            end_time: None,
            label: "신청 마감".into(),
            kind: DateKind::Deadline,
        }],
        dates_version: 1,
        historical: false,
        first_seen_at: "2026-11-11T01:00:00.000Z".into(),
        revised_at: "2026-11-11T01:00:00.000Z".into(),
    }
}

#[tokio::test]
async fn a_feed_notice_not_yet_opened_is_read_from_its_excerpt_and_says_so() {
    let provider = Provider::start(vec![answered(&answer(json!("d1")))]).await;
    let fixture = fixture(Some(provider.endpoint()));
    fixture.ready().await;
    boards(&fixture);
    let body = format!(
        "2026학년도 2학기 장학생을 선발합니다. 신청서를 내 주세요. {} 끝에 적은 서류 목록",
        "안내 ".repeat(100)
    );
    let notice = feed_notice("f1", &body);
    let id = {
        let store = fixture.store.lock().unwrap();
        store
            .feed_apply_snapshot(
                1,
                &[Entry {
                    seq: 1,
                    record: Some(Record::Notice(Box::new(notice))),
                }],
                &[],
            )
            .unwrap();
        store
            .planner_read(|unit| {
                Ok(unit
                    .connection
                    .query_row(
                        "SELECT id FROM documents WHERE external_id='f1'",
                        [],
                        |row| row.get::<_, i64>(0),
                    )
                    .unwrap())
            })
            .unwrap()
    };
    let reading = reading(&fixture, id).await.unwrap();
    assert!(reading.excerpt_only, "only the feed's excerpt was there");
    assert!(!reading.truncated);
    assert_eq!(reading.deadline.state, "picked");
    assert_eq!(reading.deadline.date.as_ref().unwrap().label, "신청 마감");
    assert_eq!(reading.intake.input.due_date.as_deref(), Some("2026-11-20"));
    assert_eq!(reading.intake.input.due_at, None);
    assert_eq!(
        serde_json::to_value(&reading).unwrap()["excerpt_only"],
        json!(true)
    );
    let input = sent_input(&provider, 0);
    let sent = input["body"].as_str().unwrap();
    assert!(sent.contains("장학생을 선발합니다"));
    assert!(!sent.contains("서류 목록"), "the excerpt ends before it");
    assert_eq!(
        input["candidates"],
        json!([{ "id": "d1", "date": "2026-11-20", "time": null, "endDate": null,
                 "endTime": null, "kind": "deadline", "label": "신청 마감" }])
    );
}

#[tokio::test]
async fn dates_not_found_by_this_extractor_are_found_again_without_writing() {
    let provider = Provider::start(vec![
        answered(&answer(json!("d2"))),
        answered(&answer(json!("d2"))),
    ])
    .await;
    let fixture = fixture(Some(provider.endpoint()));
    fixture.ready().await;
    boards(&fixture);
    let id = archived(
        &fixture,
        "one",
        &article("n1", "창업 경진대회 참가팀 모집", BODY),
    );
    let found = dates(&fixture, id);
    let extraction = |sql: &str| {
        fixture
            .store
            .lock()
            .unwrap()
            .planner_write(|unit| {
                unit.connection.execute(sql, [id]).unwrap();
                Ok(())
            })
            .unwrap();
    };
    // An older extractor's dates, then none at all.
    extraction("UPDATE notice_date_extractions SET version=1 WHERE document_id=?1");
    extraction("DELETE FROM notice_dates WHERE document_id=?1 AND ordinal=1");
    let reading = read(&fixture.assistant, &fixture.store, id, "read-1")
        .await
        .unwrap();
    assert_eq!(reading.deadline.date.as_ref(), Some(&found[1]));
    extraction("DELETE FROM notice_date_extractions WHERE document_id=?1");
    let reading = read(&fixture.assistant, &fixture.store, id, "read-2")
        .await
        .unwrap();
    assert_eq!(reading.deadline.date.as_ref(), Some(&found[1]));
    assert_eq!(
        sent_input(&provider, 0)["candidates"],
        sent_input(&provider, 1)["candidates"]
    );
    assert_eq!(
        sent_input(&provider, 1)["candidates"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert!(dates(&fixture, id).is_empty(), "the reading wrote no dates");
}

#[tokio::test]
async fn a_long_notice_is_read_from_its_beginning_and_says_so() {
    let provider = Provider::start(vec![answered(&answer(Value::Null))]).await;
    let fixture = fixture(Some(provider.endpoint()));
    fixture.ready().await;
    boards(&fixture);
    let long = format!("{BODY}\n{}", "자세한 안내 ".repeat(3_000));
    let id = archived(
        &fixture,
        "one",
        &article("n1", "창업 경진대회 참가팀 모집", &long),
    );
    let reading = reading(&fixture, id).await.unwrap();
    assert!(reading.truncated && !reading.excerpt_only);
    assert_eq!(sent_input(&provider, 0)["bodyTruncated"], json!(true));
}

#[tokio::test]
async fn a_used_up_budget_stops_the_read_before_it_is_sent() {
    let provider = Provider::start(vec![answered(&answer(json!("d2")))]).await;
    let fixture = fixture(Some(provider.endpoint()));
    fixture.ready().await;
    boards(&fixture);
    let id = archived(
        &fixture,
        "one",
        &article("n1", "창업 경진대회 참가팀 모집", BODY),
    );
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
    let error = reading(&fixture, id).await.unwrap_err();
    assert_eq!(error.code, "budget_exceeded");
    assert_eq!(
        error.message,
        "오늘이나 이번 달의 AI 예산을 다 썼습니다. 설정 › AI 도우미에서 예산을 늘리거나 계획 내용을 직접 채워 주세요."
    );
    assert!(provider.seen().is_empty());
    assert_eq!(
        runs(&fixture),
        [(
            "budget_exceeded".to_owned(),
            "notice_requirements".to_owned()
        )]
    );
}

#[tokio::test]
async fn the_request_id_is_checked_first() {
    let provider = Provider::start(Vec::new()).await;
    let fixture = fixture(Some(provider.endpoint()));
    for request_id in ["", "with space", "slash/", &"x".repeat(65)] {
        let error = read(&fixture.assistant, &fixture.store, 1, request_id)
            .await
            .unwrap_err();
        assert_eq!(error.code, "validation_failed");
        assert_eq!(error.issues[0].path, "request_id");
    }
    nothing_sent(&fixture, &provider);
}

#[tokio::test]
async fn the_screens_cancel_stops_a_waiting_read_and_the_store_stays_free() {
    let never = Arc::new(Notify::new());
    let provider = Provider::start(vec![Answer::Held(
        never,
        Box::new(answered(&answer(json!("d2")))),
    )])
    .await;
    let fixture = fixture(Some(provider.endpoint()));
    fixture.ready().await;
    boards(&fixture);
    let id = archived(
        &fixture,
        "one",
        &article("n1", "창업 경진대회 참가팀 모집", BODY),
    );
    let read = reading(&fixture, id);
    tokio::pin!(read);
    tokio::select! {
        _ = &mut read => panic!("the held read ended"),
        () = provider.wait_for(1) => {}
    }
    // The request is on the wire: the store lock is free, other commands
    // read the archive, and the run is pending under the notice's key.
    {
        let store = fixture.store.try_lock().expect("the store lock is free");
        assert_eq!(store.notice_dates(id).unwrap().len(), 3);
    }
    assert_eq!(
        runs(&fixture),
        [("pending".to_owned(), "notice_requirements".to_owned())]
    );
    assert!(fixture.assistant.runs().in_flight("notice:read-1"));
    assert!(!fixture.assistant.runs().in_flight("capture:read-1"));
    // Another read's id stops nothing.
    assert_eq!(
        cancel(&fixture.assistant, "read-2").await.unwrap(),
        CancelOutcome::None
    );

    // 취소 is 말로 적기's: the same command stops a notice read.
    let (outcome, result) = tokio::join!(cancel(&fixture.assistant, "read-1"), &mut read);
    assert_eq!(outcome.unwrap(), CancelOutcome::Cancelled);
    let error = result.unwrap_err();
    assert_eq!(
        (error.code, error.message.as_str()),
        ("llm_unavailable", "읽기를 취소했습니다.")
    );
    assert_eq!(
        runs(&fixture),
        [("cancelled".to_owned(), "notice_requirements".to_owned())]
    );
    assert_eq!(fixture.assistant.runs().len(), 0);
}

#[tokio::test]
async fn turning_the_switch_off_stops_notice_reads_and_nothing_else() {
    let never = Arc::new(Notify::new());
    let provider = Provider::start(vec![Answer::Held(
        never,
        Box::new(answered(&answer(json!("d2")))),
    )])
    .await;
    let fixture = fixture(Some(provider.endpoint()));
    fixture.ready().await;
    boards(&fixture);
    let id = archived(
        &fixture,
        "one",
        &article("n1", "창업 경진대회 참가팀 모집", BODY),
    );
    let note = fixture.assistant.runs().register("capture:other");
    let read = reading(&fixture, id);
    tokio::pin!(read);
    tokio::select! {
        _ = &mut read => panic!("the held read ended"),
        () = provider.wait_for(1) => {}
    }
    let status =
        assistant_commands::save_notice_requirements(&fixture.assistant, &fixture.store, false)
            .unwrap();
    assert!(!status.notice_requirements);
    let error = tokio::time::timeout(std::time::Duration::from_secs(3), &mut read)
        .await
        .expect("the read stops at once")
        .unwrap_err();
    assert_eq!(
        (error.code, error.message.as_str()),
        (
            "llm_unavailable",
            "AI 도우미 설정이 바뀌어 읽기를 멈췄습니다. 다시 시도해 주세요."
        )
    );
    assert!(!note.signal().is_aborted(), "a note's read goes on");
    assert_eq!(note.abort_cause(), None::<AbortCause>);
    assert_eq!(
        runs(&fixture),
        [("cancelled".to_owned(), "notice_requirements".to_owned())]
    );
}
