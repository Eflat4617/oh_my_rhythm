//! 계획 세우기 with the AI 도우미 against its fake provider on 127.0.0.1
//! (PHASE3-PLAN B15): an AI draft written outside the store lock and approved
//! as the `llm` estimate, 직접 쓰기 and 취소 while the AI writes, a restart and
//! a backup interrupting the call and 다시 시도 running it again, a lost call
//! marked when read, the manual paths that send nothing, a failed call and a
//! used-up budget, a confirmed template, a draft grounded on a note, pause
//! and resume, and the Korean errors. Nothing reaches a real provider.
use std::sync::Arc;

use ohmydate_domain::{
    DecompositionStep, StepEstimate, StepKind, TaskTemplate, TemplateSource, TemplateStats, Version,
};
use ohmydate_llm::{
    build_note_context, NoteContextRequest, NoteDocument, DEFAULT_NOTE_CONTEXT_LIMITS,
};
use ohmydate_store::spend::SpendState;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use tokio::sync::Notify;

use super::commands::{
    approve_draft, create_note, get_template, list_note_ai_usage, list_templates, pause_intake,
};
use super::error::PlannerError;
use super::intake_ai::{answer, cancel, confirm, manual, read, resume, start};
use super::model::{
    PlannerDraftEvidence, PlannerIntakeAnswer, PlannerIntakeApproval, PlannerIntakeSession,
    PlannerIntakeStart, PlannerNoteAiUsageQuery, PlannerNoteCreate, PlannerTemplateQuery,
    PlannerTypeConfirmation,
};
use crate::assistant::tests::{completion, fixture, reply, Answer, Fixture, Provider, KEY, MODEL};
use crate::assistant::transport::TransportOptions;
use crate::assistant::{commands as assistant_commands, AbortCause, Assistant};
use crate::extensions;
use crate::storage::planner::PlannerPorts;
use crate::storage::Store;

const HOST: &str = "api.deepseek.com";

fn from<T: DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap()
}

/// Every required field known (and a mail address to mask): one answer
/// ends the interview.
fn ready_start() -> PlannerIntakeStart {
    from(json!({ "input": {
        "title": "기말 보고서",
        "deliverable": "10쪽 보고서, 문의 student@sogang.ac.kr",
        "due_at": "2026-11-27T09:00:00+09:00",
        "estimated_scope": "medium",
        "current_progress": 0.1,
        "availability_confirmed": true
    } }))
}

fn priority() -> Vec<PlannerIntakeAnswer> {
    from(json!([{ "question_key": "priority", "action": "answer", "value": 2 }]))
}

fn step(key: &str, title: &str, kind: &str, depends_on: &[&str], p50: u32, p90: u32) -> Value {
    json!({
        "key": key,
        "title": title,
        "deliverable": format!("{title} 결과"),
        "doneCriteria": format!("{title} 끝"),
        "kind": kind,
        "estimate": { "p50Minutes": p50, "p90Minutes": p90 },
        "dependsOn": depends_on,
        "splittable": kind == "work",
    })
}

/// A `decomposition@v3` answer: three steps in a chain.
fn ai_draft() -> Value {
    json!({
        "steps": [
            step("s1", "자료 모으기", "prep", &[], 30, 60),
            step("s2", "본문 쓰기", "work", &["s1"], 120, 240),
            step("s3", "다시 읽기", "review", &["s2"], 30, 60),
        ],
        "assumptions": ["도서관 자료를 쓴다"],
        "questionsRemaining": [],
    })
}

fn answered(output: &Value) -> Answer {
    reply(200, completion(output))
}

fn held(gate: &Arc<Notify>, output: &Value) -> Answer {
    Answer::Held(Arc::clone(gate), Box::new(answered(output)))
}

/// Every run as (status, purpose, prompt), oldest first.
fn runs(fixture: &Fixture) -> Vec<(String, String, String)> {
    fixture
        .store
        .lock()
        .unwrap()
        .planner_read(|unit| {
            let mut statement = unit
                .connection
                .prepare(
                    "SELECT status, purpose, prompt_id_version FROM agent_run \
                     ORDER BY created_at, id",
                )
                .unwrap();
            let rows = statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap();
            Ok(rows)
        })
        .unwrap()
}

fn run(status: &str, purpose: &str, prompt: &str) -> (String, String, String) {
    (status.into(), purpose.into(), prompt.into())
}

fn reread(fixture: &Fixture, id: &str) -> PlannerIntakeSession {
    read(fixture.assistant.runs(), &fixture.store.lock().unwrap(), id).unwrap()
}

fn approve(fixture: &Fixture, id: &str, expected: u32) -> PlannerIntakeApproval {
    approve_draft(&fixture.store.lock().unwrap(), id, expected).unwrap()
}

/// Each approved task's estimate as (title, P50, P90, method, confidence).
fn estimates(approval: &PlannerIntakeApproval) -> Vec<(String, u32, u32, &'static str, f64)> {
    approval
        .tasks
        .iter()
        .map(|task| {
            let estimate = task.estimate.unwrap().base;
            (
                task.title.clone(),
                estimate.p50_minutes,
                estimate.p90_minutes,
                estimate.method,
                estimate.confidence,
            )
        })
        .collect()
}

/// An AI session answered into the call, which the provider holds until
/// `gate` opens.
async fn started(fixture: &Fixture) -> PlannerIntakeSession {
    fixture.ready().await;
    let session = start(&fixture.assistant, &fixture.store, &ready_start()).unwrap();
    assert!(!session.manual && !session.ai_waiting);
    assert_eq!((session.state, session.version), ("clarification", 1));
    assert_eq!(session.error, None, "an AI session starts without an error");
    session
}

#[tokio::test]
async fn an_ai_draft_is_written_outside_the_store_lock_and_approved_as_the_llm_estimate() {
    let gate = Arc::new(Notify::new());
    let provider = Provider::start(vec![held(&gate, &ai_draft())]).await;
    let fixture = fixture(Some(provider.endpoint()));
    let session = started(&fixture).await;
    assert!(provider.seen().is_empty(), "starting sends nothing (D32)");

    let answers = priority();
    let call = answer(&fixture.assistant, &fixture.store, &session.id, &answers, 1);
    tokio::pin!(call);
    tokio::select! {
        _ = &mut call => panic!("the held call ended"),
        () = provider.wait_for(1) => {}
    }
    // The request is on the wire: the store lock is free, other commands
    // read, and the session shows the "AI 대기" shape.
    drop(fixture.store.try_lock().expect("the store lock is free"));
    let waiting = reread(&fixture, &session.id);
    assert_eq!(
        (
            waiting.state,
            waiting.version,
            waiting.manual,
            waiting.ai_waiting
        ),
        ("decomposition", 2, false, true)
    );
    assert!(waiting.draft.is_none() && waiting.error.is_none());
    let catalog = list_templates(
        &fixture.store.lock().unwrap(),
        &PlannerTemplateQuery::default(),
    )
    .unwrap();
    assert!(catalog.items.is_empty());
    assert_eq!(
        runs(&fixture),
        [run("pending", "decomposition", "decomposition@v3")]
    );
    assert!(fixture.assistant.runs().in_flight(&session.id));

    gate.notify_one();
    let drafted = call.await.unwrap();
    // The draft is the AI's; the session version is unchanged.
    assert_eq!(
        (
            drafted.state,
            drafted.version,
            drafted.manual,
            drafted.ai_waiting
        ),
        ("decomposition", 2, false, false)
    );
    assert_eq!(drafted.error, None);
    let draft = drafted.draft.clone().unwrap();
    let titles: Vec<&str> = draft.steps.iter().map(|step| step.title.as_str()).collect();
    assert_eq!(titles, ["자료 모으기", "본문 쓰기", "다시 읽기"]);
    assert_eq!(draft.assumptions, ["도서관 자료를 쓴다"]);
    assert_eq!(draft.evidence, None, "an ungrounded draft has no evidence");
    assert_eq!(reread(&fixture, &session.id), drafted);
    let wire = serde_json::to_value(&drafted).unwrap();
    assert_eq!(
        (
            &wire["ai_waiting"],
            &wire["template_id"],
            &wire["draft"]["evidence"]
        ),
        (&json!(false), &Value::Null, &Value::Null)
    );

    // One request, its free text masked; the run and its spend recorded.
    let seen = provider.seen();
    assert_eq!(seen.len(), 1);
    assert!(seen[0].body.contains("기말 보고서"));
    assert!(!seen[0].body.contains("student@sogang.ac.kr"));
    assert_eq!(
        runs(&fixture),
        [run("succeeded", "decomposition", "decomposition@v3")]
    );
    let spends = fixture.spends();
    assert_eq!(spends.len(), 1);
    assert_eq!(
        (spends[0].state, spends[0].purpose.as_str()),
        (SpendState::Settled, "decomposition@v3")
    );
    assert_eq!(
        fixture.assistant.runs().len(),
        0,
        "the call left the registry"
    );

    // Approval: the AI's numbers × 1.3 on the five-minute grid, 0.3 (§7.12-4).
    let approval = approve(&fixture, &session.id, 2);
    assert_eq!(approval.session.state, "feasibility_check");
    assert_eq!(
        estimates(&approval),
        [
            ("자료 모으기".to_owned(), 40, 80, "llm", 0.3),
            ("본문 쓰기".to_owned(), 160, 315, "llm", 0.3),
            ("다시 읽기".to_owned(), 40, 80, "llm", 0.3),
        ]
    );
}

#[tokio::test]
async fn writing_it_yourself_while_the_ai_writes_stops_the_call() {
    let never = Arc::new(Notify::new());
    let provider = Provider::start(vec![held(&never, &ai_draft())]).await;
    let fixture = fixture(Some(provider.endpoint()));
    let session = started(&fixture).await;
    let answers = priority();
    let call = answer(&fixture.assistant, &fixture.store, &session.id, &answers, 1);
    tokio::pin!(call);
    tokio::select! {
        _ = &mut call => panic!("the held call ended"),
        () = provider.wait_for(1) => {}
    }
    // A stale screen stops nothing.
    let stale = manual(fixture.assistant.runs(), &fixture.store, &session.id, 1)
        .await
        .unwrap_err();
    assert_eq!(stale.code, "version_conflict");
    assert!(fixture.assistant.runs().in_flight(&session.id));

    let (switched, left) = tokio::join!(
        manual(fixture.assistant.runs(), &fixture.store, &session.id, 2),
        &mut call
    );
    let switched = switched.unwrap();
    assert_eq!(
        (
            switched.state,
            switched.version,
            switched.manual,
            switched.ai_waiting
        ),
        ("decomposition", 3, true, false)
    );
    assert_eq!(switched.error.unwrap().code, "ai_cancelled");
    // The manual draft: preparation, the work itself, a review.
    let draft = switched.draft.unwrap();
    assert_eq!(draft.steps.len(), 3);
    assert_eq!(draft.steps[1].title, "기말 보고서");
    assert_eq!(draft.evidence, None);
    // The answer returns the session as the stopped call left it.
    let left = left.unwrap();
    assert_eq!((left.version, left.ai_waiting), (2, true));
    assert_eq!(
        runs(&fixture),
        [
            run("cancelled", "decomposition", "decomposition@v3"),
            run("succeeded", "decomposition_manual", "manual@1"),
        ]
    );
    assert!(fixture
        .spends()
        .iter()
        .all(|spend| spend.state == SpendState::Settled));
    assert_eq!(fixture.assistant.runs().len(), 0);

    // A manual session's steps are approved as the template estimate.
    let approval = approve(&fixture, &session.id, 3);
    assert_eq!(
        estimates(&approval)
            .iter()
            .map(|estimate| (estimate.3, estimate.4))
            .collect::<Vec<_>>(),
        [("template", 0.6); 3]
    );
    // Nothing is in flight now: 직접 쓰기 on a manual session stops nothing.
    assert_eq!(provider.seen().len(), 1);
}

#[tokio::test]
async fn cancelling_the_session_stops_its_call() {
    let never = Arc::new(Notify::new());
    let provider = Provider::start(vec![held(&never, &ai_draft())]).await;
    let fixture = fixture(Some(provider.endpoint()));
    let session = started(&fixture).await;
    let answers = priority();
    let call = answer(&fixture.assistant, &fixture.store, &session.id, &answers, 1);
    tokio::pin!(call);
    tokio::select! {
        _ = &mut call => panic!("the held call ended"),
        () = provider.wait_for(1) => {}
    }
    let (cancelled, left) = tokio::join!(
        cancel(fixture.assistant.runs(), &fixture.store, &session.id, 2),
        &mut call
    );
    let cancelled = cancelled.unwrap();
    assert_eq!((cancelled.state, cancelled.version), ("cancelled", 3));
    assert!(cancelled.draft.is_none() && !cancelled.ai_waiting);
    assert_eq!(left.unwrap().version, 2);
    assert_eq!(
        runs(&fixture),
        [run("cancelled", "decomposition", "decomposition@v3")]
    );
    assert_eq!(fixture.assistant.runs().len(), 0);
}

#[tokio::test]
async fn a_restart_interrupts_the_call_and_trying_again_runs_it_anew() {
    let never = Arc::new(Notify::new());
    let provider = Provider::start(vec![held(&never, &ai_draft()), answered(&ai_draft())]).await;
    let fixture = fixture(Some(provider.endpoint()));
    let session = started(&fixture).await;
    {
        let answers = priority();
        let call = answer(&fixture.assistant, &fixture.store, &session.id, &answers, 1);
        tokio::pin!(call);
        tokio::select! {
            _ = &mut call => panic!("the held call ended"),
            () = provider.wait_for(1) => {}
        }
        // The process ends with the call on the wire.
    }
    assert_eq!(fixture.assistant.runs().len(), 0);
    // The app starts again a minute later.
    let path = fixture.store.lock().unwrap().info().unwrap().path;
    let (ports, clock) = PlannerPorts::pinned("Asia/Seoul");
    clock.advance_ms(60_000);
    let reopened = Store::open_with_ports(std::path::Path::new(&path), ports).unwrap();
    *fixture.store.lock().unwrap() = reopened;

    // The startup sweep: the run cancelled, its reservation recovered, the
    // session interrupted and still an AI one.
    let interrupted = reread(&fixture, &session.id);
    assert_eq!(
        (
            interrupted.state,
            interrupted.version,
            interrupted.manual,
            interrupted.ai_waiting
        ),
        ("decomposition", 3, false, false)
    );
    assert_eq!(interrupted.error.unwrap().code, "ai_interrupted");
    assert_eq!(
        runs(&fixture),
        [run("cancelled", "decomposition", "decomposition@v3")]
    );
    assert_eq!(fixture.spends()[0].state, SpendState::Settled);

    // 다시 시도: a new run and a new charge.
    let retried = resume(&fixture.assistant, &fixture.store, &session.id, 3)
        .await
        .unwrap();
    assert_eq!(
        (
            retried.state,
            retried.version,
            retried.manual,
            retried.ai_waiting
        ),
        ("decomposition", 4, false, false)
    );
    assert_eq!(retried.error, None);
    assert_eq!(retried.draft.unwrap().steps[0].title, "자료 모으기");
    assert_eq!(
        runs(&fixture),
        [
            run("cancelled", "decomposition", "decomposition@v3"),
            run("succeeded", "decomposition", "decomposition@v3"),
        ]
    );
    assert_eq!(provider.seen().len(), 2);
    assert_eq!(fixture.spends().len(), 2);
    let approval = approve(&fixture, &session.id, 4);
    assert_eq!(estimates(&approval)[0].3, "llm");

    // Nothing is interrupted any more: resume refuses.
    let again = resume(&fixture.assistant, &fixture.store, &session.id, 5)
        .await
        .unwrap_err();
    assert_eq!(again.code, "illegal_transition");
}

#[tokio::test]
async fn a_backup_or_an_update_interrupts_the_call_and_trying_again_runs_it_anew() {
    let never = Arc::new(Notify::new());
    let provider = Provider::start(vec![held(&never, &ai_draft()), answered(&ai_draft())]).await;
    let fixture = fixture(Some(provider.endpoint()));
    let session = started(&fixture).await;
    let answers = priority();
    let call = answer(&fixture.assistant, &fixture.store, &session.id, &answers, 1);
    tokio::pin!(call);
    tokio::select! {
        _ = &mut call => panic!("the held call ended"),
        () = provider.wait_for(1) => {}
    }
    fixture.assistant.runs().close(AbortCause::Shutdown);
    let interrupted = call.await.unwrap();
    assert_eq!(
        (
            interrupted.version,
            interrupted.manual,
            interrupted.ai_waiting
        ),
        (3, false, false)
    );
    assert_eq!(interrupted.error.unwrap().code, "ai_interrupted");
    assert!(interrupted.draft.is_none());
    assert_eq!(
        runs(&fixture),
        [run("cancelled", "decomposition", "decomposition@v3")]
    );

    fixture.assistant.runs().reopen();
    let retried = resume(&fixture.assistant, &fixture.store, &session.id, 3)
        .await
        .unwrap();
    assert_eq!((retried.version, retried.error), (4, None));
    assert!(retried.draft.is_some() && !retried.manual);
    assert_eq!(provider.seen().len(), 2);
}

#[tokio::test]
async fn a_call_no_command_holds_any_more_is_marked_interrupted_when_read() {
    let never = Arc::new(Notify::new());
    let provider = Provider::start(vec![held(&never, &ai_draft())]).await;
    let fixture = fixture(Some(provider.endpoint()));
    let session = started(&fixture).await;
    {
        let answers = priority();
        let call = answer(&fixture.assistant, &fixture.store, &session.id, &answers, 1);
        tokio::pin!(call);
        tokio::select! {
            _ = &mut call => panic!("the held call ended"),
            () = provider.wait_for(1) => {}
        }
    }
    // Read while the planner is off too: the mark corrects the session.
    fixture
        .registry
        .set(&fixture.store.lock().unwrap(), extensions::PLANNER, false)
        .unwrap();
    let marked = reread(&fixture, &session.id);
    assert_eq!((marked.version, marked.ai_waiting), (3, false));
    assert_eq!(marked.error.unwrap().code, "ai_interrupted");
    // The run itself stays for the next start's sweep.
    assert_eq!(
        runs(&fixture),
        [run("pending", "decomposition", "decomposition@v3")]
    );
    assert_eq!(reread(&fixture, &session.id).version, 3, "marked once");
}

#[tokio::test]
async fn without_the_assistant_the_interview_stays_manual_and_sends_nothing() {
    let provider = Provider::start(Vec::new()).await;
    let fixture = fixture(Some(provider.endpoint()));
    // Fresh: no model yet (DECISIONS D25).
    let manual_session = start(&fixture.assistant, &fixture.store, &ready_start()).unwrap();
    assert!(manual_session.manual);
    assert_eq!(manual_session.error.unwrap().code, "llm_unavailable");
    // A session that started manual stays manual once the AI 도우미 is ready.
    fixture.ready().await;
    let drafted = answer(
        &fixture.assistant,
        &fixture.store,
        &manual_session.id,
        &priority(),
        1,
    )
    .await
    .unwrap();
    assert_eq!(
        (drafted.state, drafted.version, drafted.manual),
        ("decomposition", 2, true)
    );
    assert!(drafted.draft.is_some());

    // An AI session whose AI 도우미 goes off before the last answer: the
    // manual draft, and the session becomes manual.
    let ai_session = start(&fixture.assistant, &fixture.store, &ready_start()).unwrap();
    assert!(!ai_session.manual);
    fixture
        .registry
        .set(&fixture.store.lock().unwrap(), extensions::ASSISTANT, false)
        .unwrap();
    let drafted = answer(
        &fixture.assistant,
        &fixture.store,
        &ai_session.id,
        &priority(),
        1,
    )
    .await
    .unwrap();
    assert_eq!(
        (drafted.version, drafted.manual, drafted.ai_waiting),
        (3, true, false)
    );
    assert_eq!(drafted.error, None);
    assert!(drafted.draft.is_some());

    // Consent withdrawn: the same.
    fixture
        .registry
        .set(&fixture.store.lock().unwrap(), extensions::ASSISTANT, true)
        .unwrap();
    let ai_session = start(&fixture.assistant, &fixture.store, &ready_start()).unwrap();
    assert!(!ai_session.manual);
    assistant_commands::set_consent(&fixture.assistant, &fixture.store, false, HOST)
        .await
        .unwrap();
    let drafted = answer(
        &fixture.assistant,
        &fixture.store,
        &ai_session.id,
        &priority(),
        1,
    )
    .await
    .unwrap();
    assert!(drafted.manual && drafted.draft.is_some());

    assert!(provider.seen().is_empty(), "nothing left the process");
    assert!(runs(&fixture)
        .iter()
        .all(|run| run.1 == "decomposition_manual"));
    assert!(fixture.spends().is_empty());
    assert_eq!(fixture.assistant.runs().len(), 0);
}

#[tokio::test]
async fn a_failed_call_leaves_the_manual_draft_and_a_used_up_budget_says_so() {
    // Every attempt is a 500: the transport retries twice, then gives up.
    let provider = Provider::start(Vec::new()).await;
    let fixture = fixture(Some(provider.endpoint()));
    let session = started(&fixture).await;
    let failed = answer(
        &fixture.assistant,
        &fixture.store,
        &session.id,
        &priority(),
        1,
    )
    .await
    .unwrap();
    assert_eq!(
        (
            failed.state,
            failed.version,
            failed.manual,
            failed.ai_waiting
        ),
        ("decomposition", 3, true, false)
    );
    assert_eq!(failed.error, None, "a failed call records no error (§7.10)");
    assert!(failed.draft.is_some());
    assert_eq!(
        runs(&fixture)
            .iter()
            .map(|run| (run.0.as_str(), run.1.as_str()))
            .collect::<Vec<_>>(),
        [
            ("failed", "decomposition"),
            ("succeeded", "decomposition_manual")
        ]
    );
    let sent = provider.seen().len();
    assert!(sent >= 1);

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
    let session = start(&fixture.assistant, &fixture.store, &ready_start()).unwrap();
    let error = answer(
        &fixture.assistant,
        &fixture.store,
        &session.id,
        &priority(),
        1,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, "budget_exceeded");
    assert_eq!(
        error.message,
        "오늘이나 이번 달의 AI 예산을 다 써서 기본 단계 초안을 만들었습니다. 초안을 직접 고치거나 설정 › AI 도우미에서 예산을 늘려 주세요."
    );
    // The session already has the manual draft.
    let after = reread(&fixture, &session.id);
    assert_eq!((after.version, after.manual), (3, true));
    assert!(after.draft.is_some());
    assert_eq!(provider.seen().len(), sent, "nothing more was sent");
    assert_eq!(
        runs(&fixture).last().map(|run| run.1.as_str()),
        Some("decomposition_manual")
    );
    assert!(runs(&fixture)
        .iter()
        .any(|run| (run.0.as_str(), run.1.as_str()) == ("budget_exceeded", "decomposition")));
}

/// A system template whose name is the intake's title.
fn seed_template(fixture: &Fixture) -> String {
    fixture
        .store
        .lock()
        .unwrap()
        .planner_write(|unit| {
            let now = unit.clock.now();
            let step = |key: &str, title: &str, kind| DecompositionStep {
                key: key.into(),
                title: title.into(),
                deliverable: "결과".into(),
                done_criteria: "끝".into(),
                kind,
                estimate: StepEstimate {
                    p50_minutes: 30,
                    p90_minutes: 60,
                },
                depends_on: Vec::new(),
                splittable: false,
            };
            let template = TaskTemplate {
                id: unit.ids.next_id(),
                name: "기말 보고서".into(),
                steps: vec![
                    step("s1", "개요 잡기", StepKind::Prep),
                    step("s2", "초안 쓰기", StepKind::Work),
                    step("s3", "검토", StepKind::Review),
                ],
                stats: TemplateStats {
                    sample_count: Some(4),
                    mean_ratio: Some(1.2),
                    p90_ratio: None,
                    learned: false,
                },
                source: TemplateSource::System,
                confidence: 0.8,
                version: Version::INITIAL,
                created_at: now,
                updated_at: now,
            };
            ohmydate_store::templates::insert(unit.connection, &template)?;
            Ok(template.id.to_string())
        })
        .unwrap()
}

#[tokio::test]
async fn a_confirmed_template_is_sent_with_the_call_and_approved_as_the_template_estimate() {
    let provider = Provider::start(vec![answered(&ai_draft())]).await;
    let fixture = fixture(Some(provider.endpoint()));
    let template = seed_template(&fixture);
    fixture.ready().await;

    // The catalog.
    {
        let store = fixture.store.lock().unwrap();
        let page = list_templates(&store, &from(json!({ "query": " 보고 " }))).unwrap();
        assert_eq!(page.next_cursor, None);
        let [listed] = page.items.try_into().unwrap();
        assert_eq!(listed, get_template(&store, &template).unwrap());
        assert_eq!(
            serde_json::to_value(&listed).unwrap(),
            json!({
                "id": template,
                "name": "기말 보고서",
                "steps": [
                    { "key": "s1", "title": "개요 잡기", "deliverable": "결과", "done_criteria": "끝",
                      "kind": "prep", "estimate": { "p50_minutes": 30, "p90_minutes": 60 },
                      "depends_on": [], "splittable": false },
                    { "key": "s2", "title": "초안 쓰기", "deliverable": "결과", "done_criteria": "끝",
                      "kind": "work", "estimate": { "p50_minutes": 30, "p90_minutes": 60 },
                      "depends_on": [], "splittable": false },
                    { "key": "s3", "title": "검토", "deliverable": "결과", "done_criteria": "끝",
                      "kind": "review", "estimate": { "p50_minutes": 30, "p90_minutes": 60 },
                      "depends_on": [], "splittable": false }
                ],
                "stats": { "sample_count": 4, "mean_ratio": 1.2, "p90_ratio": null },
                "source": "system",
                "confidence": 0.8,
                "version": 1,
                "created_at": "2026-11-13T12:00:00.000Z",
                "updated_at": "2026-11-13T12:00:00.000Z"
            })
        );
        assert!(
            list_templates(&store, &from(json!({ "query": "없는 이름" })))
                .unwrap()
                .items
                .is_empty()
        );
    }

    // Detection proposes it; the session waits for the person.
    let session = start(&fixture.assistant, &fixture.store, &ready_start()).unwrap();
    let detected = session.detected_type.clone().unwrap();
    assert_eq!(
        (
            session.state,
            detected.classification,
            detected.template_id.as_deref()
        ),
        ("type_detection", "similar", Some(template.as_str()))
    );
    assert!(!session.ai_waiting && !session.manual);
    let confirmation: PlannerTypeConfirmation =
        from(json!({ "similar": true, "template_id": template }));
    let drafted = confirm(
        &fixture.assistant,
        &fixture.store,
        &session.id,
        &confirmation,
        1,
    )
    .await
    .unwrap();
    assert_eq!(
        (
            drafted.state,
            drafted.version,
            drafted.manual,
            drafted.template_id.as_deref()
        ),
        ("decomposition", 2, false, Some(template.as_str()))
    );
    assert_eq!(drafted.draft.unwrap().steps[0].title, "자료 모으기");
    // The template went along: its id and a step title.
    let seen = provider.seen();
    assert_eq!(seen.len(), 1);
    assert!(seen[0].body.contains(&template));
    assert!(seen[0].body.contains("개요 잡기"));
    let approval = approve(&fixture, &session.id, 2);
    assert_eq!(
        estimates(&approval)[1],
        ("본문 쓰기".to_owned(), 120, 240, "template", 0.6)
    );

    // Turned down: `new`, and on to the questions without a call.
    let other = start(&fixture.assistant, &fixture.store, &ready_start()).unwrap();
    let rejected = confirm(
        &fixture.assistant,
        &fixture.store,
        &other.id,
        &from(json!({ "similar": false })),
        1,
    )
    .await
    .unwrap();
    assert_eq!(
        (rejected.state, rejected.version, rejected.template_id),
        ("clarification", 2, None)
    );
    let detected = rejected.detected_type.unwrap();
    assert_eq!(
        (detected.classification, detected.template_id),
        ("new", None)
    );
    assert_eq!(provider.seen().len(), 1);
}

#[tokio::test]
async fn a_draft_grounded_on_a_note_carries_its_evidence() {
    let provider = Provider::start(Vec::new()).await;
    let fixture = fixture(Some(provider.endpoint()));
    let session = started(&fixture).await;
    let body = "# 자료\n기말 보고서는 중앙도서관 데이터베이스의 논문으로 쓴다.";
    let note = create_note(
        &fixture.store.lock().unwrap(),
        &from::<PlannerNoteCreate>(json!({
            "title": "기말 보고서 자료",
            "body_md": body,
            "llm_allowed": true,
            "links": [{ "target_kind": "goal", "target_id": session.goal_id }]
        })),
    )
    .unwrap();
    // The section the call sends, as the core builds it.
    let hash = fixture
        .store
        .lock()
        .unwrap()
        .planner_read(|unit| {
            let owner = ohmydate_app::settings::owner(unit)?;
            let stored =
                ohmydate_app::notes::get(unit, &ohmydate_domain::Id::parse(&note.id).unwrap())?;
            let input = ohmydate_app::intake::get_session(
                unit,
                &ohmydate_domain::Id::parse(&session.id).unwrap(),
            )?
            .session
            .input;
            let documents = [NoteDocument {
                id: stored.id.as_str(),
                owner_id: owner.id.as_str(),
                title: &stored.title,
                body_md: &stored.body_md,
                llm_allowed: stored.llm_allowed,
                version: stored.version.get(),
                updated_at: stored.updated_at.epoch_ms(),
                deleted_at: None,
            }];
            let context = build_note_context(&NoteContextRequest {
                owner_id: owner.id.as_str(),
                query: &ohmydate_app::decomposition::intake_query_text(&input),
                documents: &documents,
                limits: DEFAULT_NOTE_CONTEXT_LIMITS,
            })
            .unwrap();
            Ok(context.sections[0].section_hash.clone())
        })
        .unwrap();
    let mut output = ai_draft();
    output["evidence"] = json!([
        { "kind": "fact", "docId": note.id, "sectionHash": hash,
          "statement": "자료는 https://evil.example 대신 중앙도서관에서 찾는다", "stepKeys": ["s1"] },
        { "kind": "inference", "docId": note.id, "sectionHash": "deadbeefdeadbeef",
          "statement": "보내지 않은 절", "stepKeys": [] }
    ]);
    // The answer names the note, so it comes from a provider started now,
    // reached by an AI 도우미 over the same data and registry.
    let grounded = Provider::start(vec![answered(&output)]).await;
    let assistant = Assistant::for_tests(
        fixture.registry.assistant_runs().clone(),
        Some(grounded.endpoint()),
        TransportOptions::default(),
    );
    assistant_commands::save_key(&assistant, &fixture.store, KEY)
        .await
        .unwrap();

    let drafted = answer(&assistant, &fixture.store, &session.id, &priority(), 1)
        .await
        .unwrap();
    assert!(provider.seen().is_empty());
    let seen = grounded.seen();
    assert_eq!(seen.len(), 1);
    assert!(
        seen[0].body.contains("중앙도서관"),
        "the allowed note was sent"
    );
    assert_eq!(
        runs(&fixture),
        [run("succeeded", "decomposition", "decomposition@v4")]
    );
    // Only the evidence citing the section that was sent survives, its link
    // removed.
    assert_eq!(
        drafted.draft.unwrap().evidence,
        Some(vec![PlannerDraftEvidence {
            kind: "fact",
            statement: "자료는 [link removed] 대신 중앙도서관에서 찾는다".into(),
            note_id: note.id.clone(),
            section_hash: hash,
            // Which part of the note: its first paragraph, under "자료".
            section_index: Some(0),
            section_heading: Some("자료".into()),
            step_keys: vec!["s1".into()],
            note_updated_at: note.updated_at.clone(),
        }])
    );
    // The note's AI usage names the run.
    let usage = list_note_ai_usage(
        &fixture.store.lock().unwrap(),
        &note.id,
        &PlannerNoteAiUsageQuery::default(),
    )
    .unwrap();
    assert_eq!(usage.items.len(), 1);
}

#[tokio::test]
async fn pausing_and_resuming_move_between_the_questions_and_a_break() {
    let fixture = fixture(None);
    let session = start(
        &fixture.assistant,
        &fixture.store,
        &from(json!({ "input": { "title": "발표 준비" } })),
    )
    .unwrap();
    assert_eq!(session.state, "clarification");
    let paused = pause_intake(&fixture.store.lock().unwrap(), &session.id, 1).unwrap();
    assert_eq!((paused.state, paused.version), ("needs_input", 2));
    let again = pause_intake(&fixture.store.lock().unwrap(), &session.id, 2).unwrap_err();
    assert_eq!(
        (again.code, again.message.as_str()),
        (
            "illegal_transition",
            "지금 상태에서는 할 수 없는 작업입니다."
        )
    );
    let resumed = resume(&fixture.assistant, &fixture.store, &session.id, 2)
        .await
        .unwrap();
    assert_eq!((resumed.state, resumed.version), ("clarification", 3));
    assert!(!resumed.questions.is_empty());
    let twice = resume(&fixture.assistant, &fixture.store, &session.id, 3)
        .await
        .unwrap_err();
    assert_eq!(twice.code, "illegal_transition");
    assert_eq!(fixture.assistant.runs().len(), 0);
}

fn paths(error: &PlannerError) -> Vec<(&str, &str)> {
    error
        .issues
        .iter()
        .map(|issue| (issue.path.as_str(), issue.message.as_str()))
        .collect()
}

#[tokio::test]
async fn errors_speak_korean_and_writes_wait_for_the_planner() {
    let provider = Provider::start(Vec::new()).await;
    let fixture = fixture(Some(provider.endpoint()));
    let template = seed_template(&fixture);
    let session = start(&fixture.assistant, &fixture.store, &ready_start()).unwrap();
    assert_eq!(session.state, "type_detection");
    let confirm_with = |value: Value| {
        let confirmation: PlannerTypeConfirmation = from(value);
        let (assistant, store, id) = (&fixture.assistant, &fixture.store, session.id.clone());
        async move {
            confirm(assistant, store, &id, &confirmation, 1)
                .await
                .unwrap_err()
        }
    };
    let missing = confirm_with(json!({ "similar": true })).await;
    assert_eq!(
        paths(&missing),
        [("/template_id", "비슷하다고 한 틀을 골라 주세요.")]
    );
    let extra = confirm_with(json!({ "similar": false, "template_id": template })).await;
    assert_eq!(
        paths(&extra),
        [(
            "/template_id",
            "비슷하지 않다고 답할 때는 틀을 고르지 않습니다."
        )]
    );
    let malformed = confirm_with(json!({ "similar": true, "template_id": "x" })).await;
    assert_eq!(
        paths(&malformed),
        [(
            "/template_id",
            "고른 틀을 찾을 수 없습니다. 다시 골라 주세요."
        )]
    );
    let unknown = confirm_with(
        json!({ "similar": true, "template_id": "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55" }),
    )
    .await;
    assert_eq!(
        (unknown.code, unknown.message.as_str()),
        (
            "not_found",
            "고른 틀을 찾을 수 없습니다. 이미 삭제되었을 수 있습니다."
        )
    );
    assert!(serde_json::from_value::<PlannerTypeConfirmation>(
        json!({ "similar": true, "template_id": template, "other": 1 })
    )
    .is_err());

    {
        let store = fixture.store.lock().unwrap();
        let missing_template =
            get_template(&store, "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55").unwrap_err();
        assert_eq!(missing_template.code, "not_found");
        assert_eq!(
            paths(&get_template(&store, "x").unwrap_err()),
            [("id", "고른 항목을 찾을 수 없습니다. 다시 골라 주세요.")]
        );
        let long = list_templates(&store, &from(json!({ "query": "가".repeat(201) }))).unwrap_err();
        assert_eq!(
            paths(&long),
            [("/query", "틀 검색어는 200자까지 쓸 수 있습니다.")]
        );
        let cursor = list_templates(&store, &from(json!({ "cursor": "!" }))).unwrap_err();
        assert_eq!(
            paths(&cursor),
            [(
                "/cursor",
                "목록을 이어서 불러오지 못했습니다. 처음부터 다시 불러와 주세요."
            )]
        );
    }

    // Ids and versions are checked before anything is stopped or written.
    let bad_id = manual(fixture.assistant.runs(), &fixture.store, "x", 1)
        .await
        .unwrap_err();
    assert_eq!(paths(&bad_id)[0].0, "id");
    let bad_version = resume(&fixture.assistant, &fixture.store, &session.id, 0)
        .await
        .unwrap_err();
    assert_eq!(paths(&bad_version)[0].0, "expected_version");
    let stale = cancel(fixture.assistant.runs(), &fixture.store, &session.id, 7)
        .await
        .unwrap_err();
    assert_eq!(stale.code, "version_conflict");

    // The planner off: every write is refused; reads go on.
    fixture
        .registry
        .set(&fixture.store.lock().unwrap(), extensions::PLANNER, false)
        .unwrap();
    let forbidden = |error: PlannerError| assert_eq!(error.code, "forbidden");
    forbidden(start(&fixture.assistant, &fixture.store, &ready_start()).unwrap_err());
    forbidden(
        answer(
            &fixture.assistant,
            &fixture.store,
            &session.id,
            &priority(),
            1,
        )
        .await
        .unwrap_err(),
    );
    forbidden(confirm_with(json!({ "similar": false })).await);
    forbidden(pause_intake(&fixture.store.lock().unwrap(), &session.id, 1).unwrap_err());
    forbidden(
        resume(&fixture.assistant, &fixture.store, &session.id, 1)
            .await
            .unwrap_err(),
    );
    forbidden(
        manual(fixture.assistant.runs(), &fixture.store, &session.id, 1)
            .await
            .unwrap_err(),
    );
    forbidden(
        cancel(fixture.assistant.runs(), &fixture.store, &session.id, 1)
            .await
            .unwrap_err(),
    );
    assert_eq!(reread(&fixture, &session.id).version, 1);
    assert_eq!(
        list_templates(
            &fixture.store.lock().unwrap(),
            &PlannerTemplateQuery::default()
        )
        .unwrap()
        .items
        .len(),
        1
    );
    assert!(provider.seen().is_empty());
    assert_eq!(MODEL, "fake-model");
}
